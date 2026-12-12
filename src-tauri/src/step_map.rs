// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
//! The change of one undo step, as CodeMirror's `ChangeDesc` holds it: sections
//! of old text that stay or become new text, over byte lengths. It carries what
//! the history needs to put a selection back, `composeDesc`, `invertedDesc` and
//! `mapPos`, and `SelectionRange.map` on top.
//!
//! A change of many sections (an indent over a million lines) is written to a
//! spill file past an in-memory limit and read back in blocks, so a step costs
//! memory for a block, not for its line count.

use crate::spill::{SpillBuilder, SpillCtx, SpillFile};
use std::io::Write;
use std::sync::Arc;
/// One section: `len` bytes of the old text become `ins` bytes, or stay as they
/// are when `ins` is -1.
pub type Sec = (u64, i64);
/// Bytes of a section in a spill file.
const REC: usize = 16;
/// Sections read or written at a time for a spill file.
const BLOCK: usize = 4096;
/// Where the sections of a change are kept.
enum Store {
  Mem(Vec<Sec>),
  File { file: Arc<SpillFile>, count: u64 },
}
/// The change of one undo step, from the text before the step to the text after
/// it. Cloning shares the sections.
#[derive(Clone)]
pub struct ChangeMap(Arc<Store>);
/// Reads the sections of a change in order, inverted when asked: an inverted
/// change swaps the old and the new length of every section that changes.
struct Cursor<'a> {
  store: &'a Store,
  inverted: bool,
  index: u64,
  block: Vec<Sec>,
  at: usize,
}

impl<'a> Cursor<'a> {
  fn new(map: &'a ChangeMap, inverted: bool) -> Self {
    Cursor {
      store: &map.0,
      inverted,
      index: 0,
      block: Vec::new(),
      at: 0,
    }
  }
  fn next(&mut self) -> Result<Option<Sec>, String> {
    let sec = match self.store {
      Store::Mem(secs) => {
        let sec = secs.get(self.index as usize).copied();
        self.index += 1;
        sec
      }
      Store::File { file, count } => {
        if self.at == self.block.len() {
          self.block.clear();
          self.at = 0;
          let n = (*count - self.index).min(BLOCK as u64) as usize;
          if n > 0 {
            #[cfg(test)]
            crate::edit_list::probe::count(crate::edit_list::probe::Kind::Section);
            let mut bytes = Vec::with_capacity(n * REC);
            file.read_into(self.index * REC as u64, n * REC, &mut bytes)?;
            for rec in bytes.chunks_exact(REC) {
              let (len, ins) = rec.split_at(8);
              self.block.push((
                u64::from_le_bytes(len.try_into().map_err(|_| "bad section")?),
                i64::from_le_bytes(ins.try_into().map_err(|_| "bad section")?),
              ));
            }
            self.index += n as u64;
          }
        }
        let sec = self.block.get(self.at).copied();
        self.at += 1;
        sec
      }
    };
    Ok(sec.map(|(len, ins)| {
      if self.inverted && ins >= 0 {
        (ins as u64, len as i64)
      } else {
        (len, ins)
      }
    }))
  }
}
/// Builds the sections of a change one by one, joining neighbours the way
/// CodeMirror's `addSection` does.
pub struct Writer<'a> {
  ctx: Option<&'a SpillCtx>,
  limit: usize,
  mem: Vec<Sec>,
  file: Option<SpillBuilder>,
  count: u64,
  last: Option<Sec>,
  /// Sections pushed, not joined to the one before.
  pushed: u64,
}

impl<'a> Writer<'a> {
  /// Without a spill context everything stays in memory.
  pub fn new(ctx: Option<&'a SpillCtx>) -> Self {
    Writer {
      ctx,
      limit: ctx.map_or(usize::MAX, |c| (c.min as usize / REC).max(1)),
      mem: Vec::new(),
      file: None,
      count: 0,
      last: None,
      pushed: 0,
    }
  }
  /// `addSection(sections, len, ins, forceJoin)`.
  pub fn add(&mut self, len: u64, ins: i64, force_join: bool) -> Result<(), String> {
    if len == 0 && ins <= 0 {
      return Ok(());
    }
    if let Some(last) = &mut self.last {
      if ins <= 0 && ins == last.1 {
        last.0 += len;
        return Ok(());
      }
      if len == 0 && last.0 == 0 {
        last.1 += ins;
        return Ok(());
      }
      if force_join {
        last.0 += len;
        last.1 += ins;
        return Ok(());
      }
    }
    if let Some(done) = self.last.replace((len, ins)) {
      self.put(done)?;
    }
    self.pushed += 1;
    Ok(())
  }
  /// A section as it is, joined to nothing: `invertedDesc` keeps the sections it
  /// swaps as they are.
  fn push_raw(&mut self, sec: Sec) -> Result<(), String> {
    if let Some(done) = self.last.replace(sec) {
      self.put(done)?;
    }
    self.pushed += 1;
    Ok(())
  }
  fn put(&mut self, sec: Sec) -> Result<(), String> {
    self.count += 1;
    if self.file.is_none() && self.mem.len() >= self.limit {
      if let Some(ctx) = self.ctx {
        let mut file = ctx.builder()?;
        write_block(&mut file, &self.mem)?;
        self.mem.clear();
        self.file = Some(file);
      }
    }
    self.mem.push(sec);
    if let Some(file) = &mut self.file {
      if self.mem.len() >= BLOCK {
        write_block(file, &self.mem)?;
        self.mem.clear();
      }
    }
    Ok(())
  }
  pub fn finish(mut self) -> Result<ChangeMap, String> {
    if let Some(last) = self.last.take() {
      self.put(last)?;
    }
    let store = match self.file.take() {
      None => Store::Mem(std::mem::take(&mut self.mem)),
      Some(mut file) => {
        write_block(&mut file, &self.mem)?;
        Store::File {
          file: file.finish()?,
          count: self.count,
        }
      }
    };
    Ok(ChangeMap(Arc::new(store)))
  }
}

fn write_block(file: &mut SpillBuilder, secs: &[Sec]) -> Result<(), String> {
  let mut bytes = Vec::with_capacity(secs.len() * REC);
  for (len, ins) in secs {
    bytes.extend_from_slice(&len.to_le_bytes());
    bytes.extend_from_slice(&ins.to_le_bytes());
  }
  file.write_all(&bytes).map_err(|e| e.to_string())
}
/// The state of one side of a composition, as CodeMirror's `SectionIter`.
struct Iter<'a> {
  cursor: Cursor<'a>,
  len: u64,
  ins: i64,
  off: u64,
}

impl<'a> Iter<'a> {
  fn new(map: &'a ChangeMap) -> Result<Self, String> {
    let mut it = Iter {
      cursor: Cursor::new(map, false),
      len: 0,
      ins: -2,
      off: 0,
    };
    it.next()?;
    Ok(it)
  }
  fn next(&mut self) -> Result<(), String> {
    match self.cursor.next()? {
      Some((len, ins)) => {
        self.len = len;
        self.ins = ins;
      }
      None => {
        self.len = 0;
        self.ins = -2;
      }
    }
    self.off = 0;
    Ok(())
  }
  fn done(&self) -> bool {
    self.ins == -2
  }
  fn len2(&self) -> u64 {
    if self.ins < 0 {
      self.len
    } else {
      self.ins as u64
    }
  }
  fn forward(&mut self, len: u64) -> Result<(), String> {
    if len == self.len {
      self.next()
    } else {
      self.len -= len;
      self.off += len;
      Ok(())
    }
  }
  fn forward2(&mut self, len: u64) -> Result<(), String> {
    if self.ins == -1 {
      self.forward(len)
    } else if len as i64 == self.ins {
      self.next()
    } else {
      self.ins -= len as i64;
      self.off += len;
      Ok(())
    }
  }
}

impl ChangeMap {
  /// The change that replaces each `(start, end, inserted_len)` of `edits`, in
  /// ascending order and not overlapping, in a text of `doc_len` bytes
  /// (`ChangeSet.of`).
  pub fn of_edits(
    edits: &[(u64, u64, u64)],
    doc_len: u64,
    ctx: Option<&SpillCtx>,
  ) -> Result<ChangeMap, String> {
    let mut writer = Writer::new(ctx);
    let mut pos = 0u64;
    for &(from, to, ins) in edits {
      if from > to || from < pos || to > doc_len {
        return Err("edits overlap".to_string());
      }
      if from == to && ins == 0 {
        continue;
      }
      if from > pos {
        writer.add(from - pos, -1, false)?;
      }
      writer.add(to - from, ins as i64, false)?;
      pos = to;
    }
    if pos < doc_len {
      writer.add(doc_len - pos, -1, false)?;
    }
    writer.finish()
  }
  /// The change of `self` followed by `other` (`composeDesc`). With `join_at`, an
  /// insertion of `other` at that offset of the text between the two is joined to
  /// a deletion of `self` just before it, as one replacement.
  pub fn compose(
    &self,
    other: &ChangeMap,
    join_at: Option<u64>,
    ctx: Option<&SpillCtx>,
  ) -> Result<ChangeMap, String> {
    let mut out = Writer::new(ctx);
    let mut a = Iter::new(self)?;
    let mut b = Iter::new(other)?;
    let mut b_at = 0u64;
    let mut open = false;
    loop {
      if a.done() && b.done() {
        return out.finish();
      }
      if a.ins == 0 {
        out.add(a.len, 0, open)?;
        a.next()?;
      } else if b.len == 0 && !b.done() {
        let joins = join_at == Some(b_at) && out.last.is_some_and(|(len, ins)| len > 0 && ins == 0);
        out.add(0, b.ins, open || joins)?;
        b.next()?;
      } else if a.done() || b.done() {
        return Err("Mismatched change set lengths".to_string());
      } else {
        let len = a.len2().min(b.len);
        let before = out.pushed;
        if a.ins == -1 {
          let ins_b = if b.ins == -1 {
            -1
          } else if b.off > 0 {
            0
          } else {
            b.ins
          };
          out.add(len, ins_b, open)?;
        } else if b.ins == -1 {
          out.add(if a.off > 0 { 0 } else { a.len }, len as i64, open)?;
        } else {
          out.add(
            if a.off > 0 { 0 } else { a.len },
            if b.off > 0 { 0 } else { b.ins },
            open,
          )?;
        }
        open = (a.ins > len as i64 || (b.ins >= 0 && b.len > len)) && (open || out.pushed > before);
        a.forward2(len)?;
        b.forward(len)?;
        b_at += len;
      }
    }
  }
  /// The sections of the inverse of this change, written out (`invertedDesc`).
  pub fn inverted(&self, ctx: Option<&SpillCtx>) -> Result<ChangeMap, String> {
    let mut out = Writer::new(ctx);
    let mut cursor = Cursor::new(self, true);
    while let Some(sec) = cursor.next()? {
      out.push_raw(sec)?;
    }
    out.finish()
  }
  /// `mapPos`: `pos` through this change, or through its inverse. `assoc` below
  /// zero keeps a position before text inserted at it.
  #[cfg(test)]
  pub fn map_pos(&self, pos: u64, assoc: i8, inverted: bool) -> Result<u64, String> {
    let (mut pos_a, mut pos_b) = (0u64, 0u64);
    let mut cursor = Cursor::new(self, inverted);
    while let Some((len, ins)) = cursor.next()? {
      let end_a = pos_a + len;
      if ins < 0 {
        if end_a > pos {
          return Ok(pos_b + (pos - pos_a));
        }
        pos_b += len;
      } else {
        let ins = ins as u64;
        if end_a > pos || (end_a == pos && assoc < 0 && len == 0) {
          return Ok(if pos == pos_a || assoc < 0 {
            pos_b
          } else {
            pos_b + ins
          });
        }
        pos_b += ins;
      }
      pos_a = end_a;
    }
    Ok(pos_b)
  }
  /// `SelectionRange.map`: the two ends of a selection through this change, or
  /// through its inverse.
  #[cfg(test)]
  pub fn map_selection(
    &self,
    anchor: u64,
    head: u64,
    assoc: i8,
    inverted: bool,
  ) -> Result<(u64, u64), String> {
    map_selection_with(anchor, head, assoc, |pos, assoc| {
      self.map_pos(pos, assoc, inverted)
    })
  }
  /// The sections, in memory.
  #[cfg(test)]
  pub fn sections(&self) -> Result<Vec<Sec>, String> {
    let mut cursor = Cursor::new(self, false);
    let mut out = Vec::new();
    while let Some(sec) = cursor.next()? {
      out.push(sec);
    }
    Ok(out)
  }
  /// A change of these sections, in memory.
  #[cfg(test)]
  pub fn from_sections(sections: &[Sec]) -> ChangeMap {
    ChangeMap(Arc::new(Store::Mem(sections.to_vec())))
  }
  /// Whether the sections are in a spill file.
  pub fn spilled(&self) -> bool {
    matches!(*self.0, Store::File { .. })
  }
  /// Where the sections are, when in a spill file.
  #[cfg(test)]
  pub fn file_path(&self) -> Option<std::path::PathBuf> {
    match &*self.0 {
      Store::Mem(_) => None,
      Store::File { file, .. } => Some(file.path().to_path_buf()),
    }
  }
  /// A mapper of positions through this change, or through its inverse, for
  /// queries that do not go back: a run of them reads the sections once.
  pub fn mapper(&self, inverted: bool) -> Mapper<'_> {
    Mapper {
      map: self,
      inverted,
      cursor: Cursor::new(self, inverted),
      cur: None,
      pos_a: 0,
      pos_b: 0,
      last: 0,
    }
  }
}
/// `ChangeMap::map_pos` for positions asked in ascending order: the sections
/// already passed are not read again. A position below the one before it starts
/// over.
pub struct Mapper<'a> {
  map: &'a ChangeMap,
  inverted: bool,
  cursor: Cursor<'a>,
  /// The section the last query stopped in.
  cur: Option<Sec>,
  pos_a: u64,
  pos_b: u64,
  last: u64,
}

impl Mapper<'_> {
  pub fn map(&mut self, pos: u64, assoc: i8) -> Result<u64, String> {
    if pos < self.last {
      self.cursor = Cursor::new(self.map, self.inverted);
      self.cur = None;
      self.pos_a = 0;
      self.pos_b = 0;
    }
    self.last = pos;
    loop {
      let sec = match self.cur {
        Some(sec) => Some(sec),
        None => {
          self.cur = self.cursor.next()?;
          self.cur
        }
      };
      let Some((len, ins)) = sec else {
        return Ok(self.pos_b);
      };
      let end_a = self.pos_a + len;
      if ins < 0 {
        if end_a > pos {
          return Ok(self.pos_b + (pos - self.pos_a));
        }
        self.pos_b += len;
      } else {
        let ins = ins as u64;
        if end_a > pos || (end_a == pos && assoc < 0 && len == 0) {
          return Ok(if pos == self.pos_a || assoc < 0 {
            self.pos_b
          } else {
            self.pos_b + ins
          });
        }
        self.pos_b += ins;
      }
      self.pos_a = end_a;
      self.cur = None;
    }
  }
}
/// `SelectionRange.map` over any mapping of a position: an empty range maps its
/// position with `assoc`; otherwise the lower end maps with +1 and the upper with
/// -1, and each end keeps its role.
#[cfg(test)]
pub fn map_selection_with(
  anchor: u64,
  head: u64,
  assoc: i8,
  mut map: impl FnMut(u64, i8) -> Result<u64, String>,
) -> Result<(u64, u64), String> {
  if anchor == head {
    let at = map(anchor, assoc)?;
    return Ok((at, at));
  }
  let from = map(anchor.min(head), 1)?;
  let to = map(anchor.max(head), -1)?;
  Ok(if anchor < head {
    (from, to)
  } else {
    (to, from)
  })
}
/// The change that replaces each `(from, to, inserted_len)` pushed, in ascending
/// order and not overlapping, built as they come (`ChangeSet.of`): for a command
/// at many ranges, whose edits are not held in memory.
pub struct Spans<'a> {
  writer: Writer<'a>,
  pos: u64,
}

impl<'a> Spans<'a> {
  pub fn new(ctx: Option<&'a SpillCtx>) -> Self {
    Spans {
      writer: Writer::new(ctx),
      pos: 0,
    }
  }
  pub fn push(&mut self, from: u64, to: u64, ins: u64) -> Result<(), String> {
    if from > to || from < self.pos {
      return Err("edits overlap".to_string());
    }
    if from == to && ins == 0 {
      return Ok(());
    }
    if from > self.pos {
      self.writer.add(from - self.pos, -1, false)?;
    }
    self.writer.add(to - from, ins as i64, false)?;
    self.pos = to;
    Ok(())
  }
  /// The change over a text of `doc_len` bytes.
  pub fn finish(mut self, doc_len: u64) -> Result<ChangeMap, String> {
    if self.pos > doc_len {
      return Err("edits overlap".to_string());
    }
    if self.pos < doc_len {
      self.writer.add(doc_len - self.pos, -1, false)?;
    }
    self.writer.finish()
  }
}
/// The change of an indent or outdent pass, built as its edits are found: the
/// text it works on starts at `start` and each edit is given at its offset in the
/// text before the pass. Offsets only grow.
pub struct ChangeBuilder<'a> {
  writer: Writer<'a>,
  ctx: Option<&'a SpillCtx>,
  start: u64,
  pos: u64,
}

impl<'a> ChangeBuilder<'a> {
  pub fn new(start: u64, ctx: Option<&'a SpillCtx>) -> Self {
    ChangeBuilder {
      writer: Writer::new(ctx),
      ctx,
      start,
      pos: start,
    }
  }
  /// `len` bytes at `at` become `ins` bytes.
  pub fn replace(&mut self, at: u64, len: u64, ins: u64) -> Result<(), String> {
    if at < self.pos {
      return Err("edits out of order".to_string());
    }
    self.writer.add(at - self.pos, -1, false)?;
    self.writer.add(len, ins as i64, false)?;
    self.pos = at + len;
    Ok(())
  }
  /// The change over a text of `doc_len` bytes. With `rewrite`, the byte before
  /// the pass becomes that many bytes (a lone `\r` made a separator).
  pub fn finish(self, rewrite: Option<u64>, doc_len: u64) -> Result<ChangeMap, String> {
    let pass = self.writer.finish()?;
    let mut out = Writer::new(self.ctx);
    out.add(self.start - u64::from(rewrite.is_some()), -1, false)?;
    if let Some(ins) = rewrite {
      out.add(1, ins as i64, false)?;
    }
    let mut cursor = Cursor::new(&pass, false);
    while let Some((len, ins)) = cursor.next()? {
      out.add(len, ins, false)?;
    }
    out.add(doc_len - self.pos, -1, false)?;
    out.finish()
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  use tempfile::tempdir;

  fn of(edits: &[(u64, u64, u64)], len: u64) -> ChangeMap {
    ChangeMap::of_edits(edits, len, None).unwrap()
  }

  #[test]
  fn a_change_set_joins_sections_as_codemirror_does() {
    // Two insertions in a row are one section; so are two deletions.
    assert_eq!(
      of(&[(2, 2, 1), (2, 2, 2)], 4).sections().unwrap(),
      vec![(2, -1), (0, 3), (2, -1)]
    );
    assert_eq!(
      of(&[(1, 2, 0), (2, 3, 0)], 4).sections().unwrap(),
      vec![(1, -1), (2, 0), (1, -1)]
    );
    // Two replacements that touch stay two sections.
    assert_eq!(
      of(&[(0, 2, 1), (2, 4, 1)], 4).sections().unwrap(),
      vec![(2, 1), (2, 1)]
    );
    assert_eq!(of(&[], 3).sections().unwrap(), vec![(3, -1)]);
    assert!(of(&[], 0).sections().unwrap().is_empty());
  }

  #[test]
  fn overlapping_edits_are_refused() {
    assert!(ChangeMap::of_edits(&[(2, 4, 0), (3, 5, 0)], 6, None).is_err());
  }

  #[test]
  fn positions_map_as_codemirror_does() {
    // abc[def]ghi -> abcXYghi
    let map = of(&[(3, 6, 2)], 9);
    for (pos, assoc, want) in [
      (2, -1, 2),
      (3, 1, 3),
      (3, -1, 3),
      (4, -1, 3),
      (4, 1, 5),
      (6, -1, 5),
      (6, 1, 5),
      (7, -1, 6),
      (9, 1, 8),
    ] {
      assert_eq!(
        map.map_pos(pos, assoc, false).unwrap(),
        want,
        "{pos} {assoc}"
      );
    }
    // An insertion at the position: the association decides.
    let ins = of(&[(3, 3, 2)], 9);
    assert_eq!(ins.map_pos(3, -1, false).unwrap(), 3);
    assert_eq!(ins.map_pos(3, 1, false).unwrap(), 5);
    // The inverse maps back.
    assert_eq!(ins.map_pos(5, 1, true).unwrap(), 3);
    assert_eq!(map.map_pos(5, 1, true).unwrap(), 6);
  }

  #[test]
  fn a_range_maps_its_ends_with_opposite_associations() {
    // Typing over the selection [3, 6) puts the range around the new text.
    let map = of(&[(3, 6, 2)], 9);
    assert_eq!(map.map_selection(3, 6, 1, false).unwrap(), (3, 5));
    assert_eq!(map.map_selection(6, 3, 1, false).unwrap(), (5, 3));
    // A caret takes the association given.
    let ins = of(&[(3, 3, 2)], 9);
    assert_eq!(ins.map_selection(3, 3, 1, false).unwrap(), (5, 5));
    assert_eq!(ins.map_selection(3, 3, -1, false).unwrap(), (3, 3));
    // A range ending where text is inserted stays before it.
    assert_eq!(ins.map_selection(1, 3, 1, false).unwrap(), (1, 3));
  }

  #[test]
  fn composition_matches_the_sequential_mapping() {
    // Type "x" at 2, then delete [4, 6) of the result.
    let a = of(&[(2, 2, 1)], 8);
    let b = of(&[(4, 6, 0)], 9);
    let both = a.compose(&b, None, None).unwrap();
    for pos in 0..=8 {
      for assoc in [-1, 1] {
        let step = b
          .map_pos(a.map_pos(pos, assoc, false).unwrap(), assoc, false)
          .unwrap();
        assert_eq!(
          both.map_pos(pos, assoc, false).unwrap(),
          step,
          "{pos} {assoc}"
        );
      }
    }
    // Mismatched lengths are refused.
    assert!(a.compose(&of(&[(1, 2, 0)], 20), None, None).is_err());
  }

  #[test]
  fn a_replacement_that_spans_several_sections_composes_as_one() {
    // One insertion, then a replacement of the whole text with three bytes.
    let a = of(&[(0, 0, 1)], 8);
    let b = of(&[(0, 9, 3)], 9);
    let both = a.compose(&b, None, None).unwrap();
    assert_eq!(both.sections().unwrap(), vec![(8, 3)]);
    // The same through two insertions and a replacement across both.
    let a = of(&[(2, 2, 1), (5, 5, 1)], 8);
    let b = of(&[(1, 9, 3)], 10);
    let both = a.compose(&b, None, None).unwrap();
    for pos in 0..=8 {
      for assoc in [-1, 1] {
        let step = b
          .map_pos(a.map_pos(pos, assoc, false).unwrap(), assoc, false)
          .unwrap();
        assert_eq!(
          both.map_pos(pos, assoc, false).unwrap(),
          step,
          "{pos} {assoc}"
        );
      }
    }
  }

  #[test]
  fn typing_after_a_deletion_joins_it_when_asked() {
    // [3, 6) deleted, then "ab" typed where it was.
    let delete = of(&[(3, 6, 0)], 9);
    let typed = of(&[(3, 3, 2)], 6);
    let apart = delete.compose(&typed, None, None).unwrap();
    assert_eq!(
      apart.sections().unwrap(),
      vec![(3, -1), (3, 0), (0, 2), (3, -1)]
    );
    let joined = delete.compose(&typed, Some(3), None).unwrap();
    assert_eq!(joined.sections().unwrap(), vec![(3, -1), (3, 2), (3, -1)]);
    // The two give a selected range different ends after redo.
    assert_eq!(joined.map_selection(3, 6, 1, false).unwrap(), (3, 5));
    assert_eq!(apart.map_selection(3, 6, 1, false).unwrap(), (3, 3));
  }

  #[test]
  fn a_change_spilled_to_a_file_maps_and_composes_like_one_in_memory() {
    let dir = tempdir().unwrap();
    let ctx = SpillCtx::new(dir.path().join("spills"), Some(64));
    // 300 lines of 4 bytes, each indented by two.
    let mut edits = Vec::new();
    for line in 0..300u64 {
      edits.push((line * 4, line * 4, 2));
    }
    let mem = ChangeMap::of_edits(&edits, 1200, None).unwrap();
    let file = ChangeMap::of_edits(&edits, 1200, Some(&ctx)).unwrap();
    assert!(!mem.spilled());
    assert!(file.spilled());
    assert_eq!(file.sections().unwrap(), mem.sections().unwrap());
    for (pos, inverted) in [
      (0, false),
      (1, false),
      (4, false),
      (1199, false),
      (1200, false),
    ]
    .into_iter()
    .chain([
      (0, true),
      (2, true),
      (3, true),
      (6, true),
      (1799, true),
      (1800, true),
    ]) {
      for assoc in [-1, 1] {
        assert_eq!(
          file.map_pos(pos, assoc, inverted).unwrap(),
          mem.map_pos(pos, assoc, inverted).unwrap(),
          "{pos} {assoc} {inverted}"
        );
      }
    }
    let tail = ChangeMap::of_edits(&[(10, 12, 0)], 1800, Some(&ctx)).unwrap();
    let a = file.compose(&tail, None, Some(&ctx)).unwrap();
    let b = mem.compose(&tail, None, None).unwrap();
    assert!(a.spilled());
    assert_eq!(a.sections().unwrap(), b.sections().unwrap());
    let left = std::fs::read_dir(dir.path().join("spills"))
      .unwrap()
      .count();
    drop((file, a));
    let after = std::fs::read_dir(dir.path().join("spills"))
      .unwrap()
      .count();
    assert!(after < left, "the files go with their owners");
  }

  #[test]
  fn a_mapper_gives_what_map_pos_gives_whatever_the_order_of_the_queries() {
    let dir = tempdir().unwrap();
    let ctx = SpillCtx::new(dir.path().join("spills"), Some(64));
    let mut edits = Vec::new();
    for line in 0..40u64 {
      edits.push((line * 5, line * 5 + (line % 3), line % 4));
    }
    let mem = ChangeMap::of_edits(&edits, 200, None).unwrap();
    let file = ChangeMap::of_edits(&edits, 200, Some(&ctx)).unwrap();
    assert!(file.spilled() && !mem.spilled());
    assert!(file.file_path().is_some());
    for map in [&mem, &file] {
      for inverted in [false, true] {
        let top = if inverted { 200 + 40 } else { 200 };
        // Ascending, as a pass over a sorted set asks, with both associations.
        let mut mapper = map.mapper(inverted);
        for pos in 0..=top {
          for assoc in [-1, 1] {
            assert_eq!(
              mapper.map(pos, assoc).unwrap(),
              map.map_pos(pos, assoc, inverted).unwrap(),
              "{pos} {assoc} {inverted}"
            );
          }
        }
        // A position below the one before it starts over.
        assert_eq!(
          mapper.map(3, 1).unwrap(),
          map.map_pos(3, 1, inverted).unwrap()
        );
        assert_eq!(
          mapper.map(top, -1).unwrap(),
          map.map_pos(top, -1, inverted).unwrap()
        );
      }
    }
  }

  #[derive(serde::Deserialize)]
  struct FixChange {
    from: u64,
    to: u64,
    insert: String,
  }
  #[derive(serde::Deserialize)]
  #[serde(rename_all = "camelCase")]
  struct FixRow {
    kind: String,
    joined: bool,
    changes: Vec<FixChange>,
    tx_sections: Vec<i64>,
    step_sections: Option<Vec<i64>>,
    lines: Vec<String>,
  }
  #[derive(serde::Deserialize)]
  struct FixCase {
    name: String,
    input: String,
    rows: Vec<FixRow>,
  }
  fn pairs(flat: &[i64]) -> Vec<Sec> {
    flat.chunks(2).map(|p| (p[0] as u64, p[1])).collect()
  }

  #[test]
  fn the_port_matches_the_sections_codemirror_recorded() {
    let cases: Vec<FixCase> = serde_json::from_str(include_str!(
      "../../src/lib/util/__fixtures__/cm-history.json"
    ))
    .unwrap();
    let mut compared = 0;
    for case in &cases {
      let mut len = case.input.len() as u64;
      let mut step: Option<ChangeMap> = None;
      for (i, row) in case.rows.iter().enumerate() {
        let what = format!("{} row {i}", case.name);
        if row.kind == "undo" || row.kind == "redo" {
          break;
        }
        if row.kind != "select" {
          // The change of the transaction, as the edits of the journal give it.
          let tx = ChangeMap::from_sections(&pairs(&row.tx_sections));
          let edits: Vec<(u64, u64, u64)> = row
            .changes
            .iter()
            .map(|c| (c.from, c.to, c.insert.len() as u64))
            .collect();
          assert_eq!(
            of(&edits, len).sections().unwrap(),
            tx.sections().unwrap(),
            "{what}: of_edits"
          );
          // The change of the step: composed on the one before when it joined.
          step = Some(match (&step, row.joined) {
            (Some(prev), true) => prev.compose(&tx, None, None).unwrap(),
            _ => tx,
          });
          let want = pairs(row.step_sections.as_ref().unwrap());
          assert_eq!(step.as_ref().unwrap().sections().unwrap(), want, "{what}");
          compared += 1;
        }
        len = row.lines.iter().map(|l| l.len() as u64 + 1).sum::<u64>() - 1;
      }
    }
    assert!(compared >= 20, "{compared}");
  }

  #[test]
  fn a_pass_builds_the_change_of_its_edits() {
    // Two lines of "ab\n" indented: the pass starts at byte 3, the second line.
    let mut pass = ChangeBuilder::new(3, None);
    pass.replace(3, 0, 2).unwrap();
    let built = pass.finish(None, 9).unwrap();
    assert_eq!(built.sections().unwrap(), vec![(3, -1), (0, 2), (6, -1)]);
    assert_eq!(
      built.sections().unwrap(),
      of(&[(3, 3, 2)], 9).sections().unwrap()
    );
    // A rewrite of the byte before the pass, and an out-of-order edit.
    let mut pass = ChangeBuilder::new(3, None);
    pass.replace(3, 0, 2).unwrap();
    assert_eq!(
      pass.finish(Some(2), 9).unwrap().sections().unwrap(),
      of(&[(2, 3, 2), (3, 3, 2)], 9).sections().unwrap()
    );
    let mut pass = ChangeBuilder::new(3, None);
    pass.replace(5, 1, 0).unwrap();
    assert!(pass.replace(4, 0, 1).is_err());
  }
}
