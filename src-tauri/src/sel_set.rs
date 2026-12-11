// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
//! The selection of a session as CodeMirror's `EditorSelection` holds it, over
//! global byte offsets: ranges sorted and merged by `EditorSelection.create`, a
//! main one, and `SelectionRange.map` through a change of the text.
//!
//! A set of up to `Layout::inline` ranges lives in memory. A larger one is one
//! file in the session's spill folder, a fixed-size record per range, held by an
//! `Arc` so that the journal and the session share it and the last holder removes
//! it. Every change of a filed set streams the old file into a new one a block at
//! a time, so memory stays two blocks whatever the count.

use crate::spill::{SpillBuilder, SpillCtx, SpillFile};
use std::io::Write;
use std::sync::Arc;
/// Bytes of one range in a set file.
pub const RANGE_BYTES: usize = 32;
/// Ranges a set holds in memory; a set with more is a file.
pub const INLINE_RANGES: usize = 256;
/// Ranges read or written at a time.
pub const CHUNK_RANGES: usize = 4096;
/// Blocks of a file the session's own set keeps read.
pub const MEM_CHUNKS: usize = 2;
/// Raised by a feeder to stop reading when its ranges are out of order.
const OUT_OF_ORDER: &str = "selection ranges out of order";
/// Runs merged at once when more ranges are out of order than memory holds.
const FAN_IN: usize = 8;
/// Bytes of one range of a sort run: the record, the main flag in its flags, and
/// the order the range arrived in.
const RUN_BYTES: usize = RANGE_BYTES + 8;
/// A replacement that takes the main range away and names no other.
pub const MAIN_REMOVED: &str = "main-removed";
/// Called before every read of a set file, so the caller can step aside.
pub type Pause<'a> = &'a mut dyn FnMut();
/// Maps a position through a change, with an association (-1 or 1).
pub type MapPos<'a> = &'a mut dyn FnMut(u64, i8) -> Result<u64, String>;
/// How big a set may get in memory, and the blocks of its file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Layout {
  pub inline: usize,
  pub chunk: usize,
  pub mem_chunks: usize,
}

impl Layout {
  pub const STANDARD: Layout = Layout {
    inline: INLINE_RANGES,
    chunk: CHUNK_RANGES,
    mem_chunks: MEM_CHUNKS,
  };
}

impl Default for Layout {
  fn default() -> Self {
    Layout::STANDARD
  }
}
/// One range, with the fields of CodeMirror's `SelectionRange`: `from` and `to` as
/// it holds them (a mapped range inside a replaced text can have `from > to`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SelRange {
  pub from: u64,
  pub to: u64,
  pub inverted: bool,
  pub assoc: i8,
  pub bidi: Option<u8>,
  pub undirectional: bool,
  pub goal: Option<f64>,
}

impl SelRange {
  pub fn empty(&self) -> bool {
    self.from == self.to
  }
  pub fn anchor(&self) -> u64 {
    if self.inverted {
      self.to
    } else {
      self.from
    }
  }
  pub fn head(&self) -> u64 {
    if self.inverted {
      self.from
    } else {
      self.to
    }
  }
  /// `EditorSelection.range`.
  pub fn range(anchor: u64, head: u64, goal: Option<f64>, bidi: Option<u8>, assoc: i8) -> SelRange {
    let mut assoc = assoc;
    if assoc == 0 && anchor != head {
      assoc = if head < anchor { 1 } else { -1 };
    }
    SelRange {
      from: anchor.min(head),
      to: anchor.max(head),
      inverted: head < anchor,
      assoc: assoc.signum(),
      bidi: bidi.map(|b| b.min(6)),
      undirectional: false,
      goal,
    }
  }
  /// `EditorSelection.cursor`.
  pub fn cursor(pos: u64, assoc: i8, bidi: Option<u8>, goal: Option<f64>) -> SelRange {
    SelRange {
      from: pos,
      to: pos,
      inverted: false,
      assoc: assoc.signum(),
      bidi: bidi.map(|b| b.min(6)),
      undirectional: false,
      goal,
    }
  }
  /// `EditorSelection.undirectionalRange`: its flags are the one flag, so the
  /// bidi level reads 0.
  #[cfg(test)]
  pub fn undirectional_range(from: u64, to: u64) -> SelRange {
    SelRange {
      from,
      to,
      inverted: false,
      assoc: 0,
      bidi: Some(0),
      undirectional: true,
      goal: None,
    }
  }
  /// `SelectionRange.map`: an empty range maps its position with `assoc`;
  /// otherwise `from` maps with 1 and `to` with -1. The flags and the goal stay.
  pub fn map(&self, assoc: i8, map: MapPos) -> Result<SelRange, String> {
    let (from, to) = if self.empty() {
      let at = map(self.from, assoc)?;
      (at, at)
    } else {
      (map(self.from, 1)?, map(self.to, -1)?)
    };
    Ok(SelRange { from, to, ..*self })
  }
  fn encode(&self, out: &mut Vec<u8>) {
    out.extend_from_slice(&self.from.to_le_bytes());
    out.extend_from_slice(&self.to.to_le_bytes());
    out.extend_from_slice(&self.goal.unwrap_or(0.0).to_bits().to_le_bytes());
    out.push(
      u8::from(self.inverted)
        | (u8::from(self.undirectional) << 1)
        | (u8::from(self.goal.is_some()) << 2),
    );
    out.push(self.assoc as u8);
    out.push(self.bidi.unwrap_or(7));
    out.extend_from_slice(&[0; RANGE_BYTES - 27]);
  }
  fn decode(rec: &[u8]) -> SelRange {
    let word = |at: usize| {
      let mut bytes = [0u8; 8];
      bytes.copy_from_slice(&rec[at..at + 8]);
      u64::from_le_bytes(bytes)
    };
    let flags = rec[24];
    SelRange {
      from: word(0),
      to: word(8),
      inverted: flags & 1 != 0,
      assoc: rec[25] as i8,
      bidi: (rec[26] != 7).then_some(rec[26]),
      undirectional: flags & 2 != 0,
      goal: (flags & 4 != 0).then(|| f64::from_bits(word(16))),
    }
  }
}

fn write_block(file: &mut SpillBuilder, block: &[SelRange]) -> Result<(), String> {
  let mut bytes = Vec::with_capacity(block.len() * RANGE_BYTES);
  for range in block {
    range.encode(&mut bytes);
  }
  file.write_all(&bytes).map_err(|e| e.to_string())
}
/// `n` records from record `at` of `file`.
fn read_records(file: &SpillFile, at: u64, n: u64, pause: Pause) -> Result<Vec<SelRange>, String> {
  pause();
  let len = n as usize * RANGE_BYTES;
  let mut bytes = Vec::with_capacity(len);
  file.read_into(at * RANGE_BYTES as u64, len, &mut bytes)?;
  Ok(
    bytes
      .chunks_exact(RANGE_BYTES)
      .map(SelRange::decode)
      .collect(),
  )
}

enum Store {
  Inline(Vec<SelRange>),
  Filed { file: Arc<SpillFile>, count: u64 },
}
/// A selection: at least one range, sorted, a main index.
pub struct SelSet {
  layout: Layout,
  main: u64,
  /// `from` of the first range and `to` of the last.
  first: u64,
  last: u64,
  /// Some range has `from > to`, as `SelectionRange.map` leaves one that lay inside
  /// a replaced text: the ranges are then not in order by their ends, and a search
  /// by position reads every one.
  crossed: bool,
  store: Store,
  /// Blocks of the file read lately, by block index. A clone keeps none.
  cache: Vec<(u64, Vec<SelRange>)>,
}

impl Clone for SelSet {
  fn clone(&self) -> Self {
    SelSet {
      layout: self.layout,
      main: self.main,
      first: self.first,
      last: self.last,
      crossed: self.crossed,
      store: match &self.store {
        Store::Inline(ranges) => Store::Inline(ranges.clone()),
        Store::Filed { file, count } => Store::Filed {
          file: file.clone(),
          count: *count,
        },
      },
      cache: Vec::new(),
    }
  }
}

impl std::fmt::Debug for SelSet {
  fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
    f.debug_struct("SelSet")
      .field("len", &self.len())
      .field("main", &self.main)
      .field("filed", &!self.is_inline())
      .finish()
  }
}

impl SelSet {
  /// One caret at 0, held in memory.
  pub fn caret(layout: Layout) -> SelSet {
    SelSet {
      layout,
      main: 0,
      first: 0,
      last: 0,
      crossed: false,
      store: Store::Inline(vec![SelRange::cursor(0, 0, None, None)]),
      cache: Vec::new(),
    }
  }
  pub fn layout(&self) -> Layout {
    self.layout
  }
  pub fn len(&self) -> u64 {
    match &self.store {
      Store::Inline(ranges) => ranges.len() as u64,
      Store::Filed { count, .. } => *count,
    }
  }
  /// Index of the main range.
  pub fn main(&self) -> u64 {
    self.main
  }
  pub fn is_inline(&self) -> bool {
    matches!(self.store, Store::Inline(_))
  }
  /// Hand the read cache to the caller, who reads without the session.
  pub fn take_cache(&mut self) -> Vec<(u64, Vec<SelRange>)> {
    std::mem::take(&mut self.cache)
  }
  pub fn put_cache(&mut self, cache: Vec<(u64, Vec<SelRange>)>) {
    self.cache = cache;
  }
  /// Ranges of this set's file held read.
  #[cfg(test)]
  pub fn cached_records(&self) -> usize {
    self.cache.iter().map(|(_, block)| block.len()).sum()
  }
  /// Holders of this set's file, none for a set in memory.
  #[cfg(test)]
  pub fn holders(&self) -> usize {
    match &self.store {
      Store::Inline(_) => 0,
      Store::Filed { file, .. } => Arc::strong_count(file),
    }
  }
  #[cfg(test)]
  pub fn file_path(&self) -> Option<std::path::PathBuf> {
    match &self.store {
      Store::Inline(_) => None,
      Store::Filed { file, .. } => Some(file.path().to_path_buf()),
    }
  }
  fn block(&mut self, index: u64, pause: Pause) -> Result<Vec<SelRange>, String> {
    if let Some((_, block)) = self.cache.iter().find(|(at, _)| *at == index) {
      return Ok(block.clone());
    }
    let Store::Filed { file, count } = &self.store else {
      return Err("not a filed set".to_string());
    };
    let chunk = self.layout.chunk.max(1) as u64;
    let from = index * chunk;
    let block = read_records(file, from, (*count - from).min(chunk), pause)?;
    if self.layout.mem_chunks > 0 {
      if self.cache.len() >= self.layout.mem_chunks {
        self.cache.remove(0);
      }
      self.cache.push((index, block.clone()));
    }
    Ok(block)
  }
  /// Range `index`.
  pub fn record(&mut self, index: u64, pause: Pause) -> Result<SelRange, String> {
    if index >= self.len() {
      return Err("selection range out of bounds".to_string());
    }
    let chunk = self.layout.chunk.max(1) as u64;
    match &self.store {
      Store::Inline(ranges) => Ok(ranges[index as usize]),
      Store::Filed { file, .. } => {
        if let Some((at, block)) = self.cache.iter().find(|(at, _)| *at == index / chunk) {
          return Ok(block[(index - at * chunk) as usize]);
        }
        Ok(read_records(file, index, 1, pause)?[0])
      }
    }
  }
  /// The main range.
  pub fn main_range(&mut self, pause: Pause) -> Result<SelRange, String> {
    self.record(self.main, pause)
  }
  /// First index past `pred` holding, for a predicate that holds for a prefix.
  fn partition(&mut self, pred: impl Fn(&SelRange) -> bool, pause: Pause) -> Result<u64, String> {
    let (mut low, mut high) = (0, self.len());
    while low < high {
      let mid = low + (high - low) / 2;
      if pred(&self.record(mid, pause)?) {
        low = mid + 1;
      } else {
        high = mid;
      }
    }
    Ok(low)
  }
  /// The ranges that touch `[lo, hi]`: one end at or after `lo` and the other at
  /// or before `hi`. In a set in order that is a block of indices, found by
  /// binary search without reading the rest; a set that holds crossed ranges is
  /// read through, a block at a time.
  pub fn touching(&mut self, lo: u64, hi: u64, pause: Pause) -> Result<Found, String> {
    let len = self.len();
    if self.crossed {
      let mut found = Vec::new();
      let mut after = len;
      let mut scan = Scan::new(0, len);
      while let Some((i, range)) = scan.next(self, pause)? {
        if range.from.min(range.to) > hi {
          after = after.min(i);
        } else if range.from.max(range.to) >= lo {
          found.push((i, range));
        }
      }
      return Ok(if found.is_empty() {
        Found::Block(after, after)
      } else {
        Found::Scattered(found)
      });
    }
    if self.last < lo {
      return Ok(Found::Block(len, len));
    }
    if self.first > hi {
      return Ok(Found::Block(0, 0));
    }
    let a = self.partition(|r| r.to < lo, pause)?;
    let b = self.partition(|r| r.from <= hi, pause)?;
    Ok(Found::Block(a, b.max(a)))
  }
  /// The ranges `found` names.
  pub fn found_ranges(&mut self, found: &Found, pause: Pause) -> Result<Vec<SelRange>, String> {
    match found {
      Found::Block(a, b) => self.collect(*a, *b, pause),
      Found::Scattered(list) => Ok(list.iter().map(|(_, range)| *range).collect()),
    }
  }
  /// The ranges `[a, b)`.
  pub fn collect(&mut self, a: u64, b: u64, pause: Pause) -> Result<Vec<SelRange>, String> {
    let mut scan = Scan::new(a, b.min(self.len()));
    let mut out = Vec::new();
    while let Some((_, range)) = scan.next(self, pause)? {
      out.push(range);
    }
    Ok(out)
  }
  /// Every range, in memory.
  #[cfg(test)]
  pub fn ranges(&mut self) -> Vec<SelRange> {
    let len = self.len();
    self.collect(0, len, &mut || {}).unwrap()
  }
  /// `EditorSelection.create(ranges, main)`.
  pub fn from_ranges(
    layout: Layout,
    ctx: Option<&SpillCtx>,
    ranges: &[SelRange],
    main: usize,
  ) -> Result<SelSet, String> {
    create(layout, ctx, &mut || {}, &mut |sink, _| {
      for (i, range) in ranges.iter().enumerate() {
        sink.put(*range, i == main)?;
      }
      Ok(())
    })
  }
  /// `EditorSelection.map(change, assoc)`, `map` being the position mapping.
  pub fn mapped(
    &mut self,
    assoc: i8,
    map: MapPos,
    ctx: Option<&SpillCtx>,
    pause: Pause,
  ) -> Result<SelSet, String> {
    let (layout, main, len) = (self.layout, self.main, self.len());
    create(layout, ctx, pause, &mut |sink, pause| {
      let mut scan = Scan::new(0, len);
      while let Some((i, range)) = scan.next(self, pause)? {
        sink.put(range.map(assoc, map)?, i == main)?;
      }
      Ok(())
    })
  }
  /// This set with the ranges `[a, b)` replaced by `new`, then created as
  /// `EditorSelection.create` does. `main_in` is the index in `new` of the main
  /// range; without it the main range stays, and one that is replaced is an error.
  pub fn replaced(
    &mut self,
    found: &Found,
    new: &[SelRange],
    main_in: Option<usize>,
    ctx: Option<&SpillCtx>,
    pause: Pause,
  ) -> Result<SelSet, String> {
    let (layout, main, len) = (self.layout, self.main, self.len());
    if main_in.is_none() && found.contains(main) {
      return Err(MAIN_REMOVED.to_string());
    }
    if main_in.is_some_and(|k| k >= new.len()) {
      return Err("selection range out of bounds".to_string());
    }
    create(layout, ctx, pause, &mut |sink, pause| {
      let keeps = |i: u64| main_in.is_none() && i == main;
      match found {
        Found::Block(a, b) => {
          let mut before = Scan::new(0, *a);
          while let Some((i, range)) = before.next(self, pause)? {
            sink.put(range, keeps(i))?;
          }
          for (k, range) in new.iter().enumerate() {
            sink.put(*range, main_in == Some(k))?;
          }
          let mut after = Scan::new(*b, len);
          while let Some((i, range)) = after.next(self, pause)? {
            sink.put(range, keeps(i))?;
          }
        }
        Found::Scattered(list) => {
          // The k-th new range takes the place of the k-th replaced one, so that
          // the ranges between them keep theirs; any more follow the last replaced
          // one, and any replaced one left over is dropped.
          let (mut next, mut k) = (0, 0);
          let mut scan = Scan::new(0, len);
          while let Some((i, range)) = scan.next(self, pause)? {
            if list.get(next).is_some_and(|(at, _)| *at == i) {
              next += 1;
              let take = if next == list.len() { new.len() } else { k + 1 };
              while k < take.min(new.len()) {
                sink.put(new[k], main_in == Some(k))?;
                k += 1;
              }
            } else {
              sink.put(range, keeps(i))?;
            }
          }
        }
      }
      Ok(())
    })
  }
}
/// Where the ranges that touch some bytes are.
#[derive(Debug, PartialEq)]
pub enum Found {
  /// The indices `[a, b)`.
  Block(u64, u64),
  /// Each index and its range, ascending: a set that holds crossed ranges.
  Scattered(Vec<(u64, SelRange)>),
}

impl Found {
  pub fn contains(&self, index: u64) -> bool {
    match self {
      Found::Block(a, b) => (*a..*b).contains(&index),
      Found::Scattered(list) => list.iter().any(|(at, _)| *at == index),
    }
  }
  /// The place of `index` among the ranges found.
  pub fn position(&self, index: u64) -> Option<u64> {
    match self {
      Found::Block(a, b) => (*a..*b).contains(&index).then(|| index - a),
      Found::Scattered(list) => list
        .iter()
        .position(|(at, _)| *at == index)
        .map(|p| p as u64),
    }
  }
}
/// Reads the ranges of a set from one index to another, a block at a time.
pub struct Scan {
  next: u64,
  end: u64,
  block: Vec<SelRange>,
  block_at: u64,
}

impl Scan {
  pub fn new(start: u64, end: u64) -> Scan {
    Scan {
      next: start,
      end,
      block: Vec::new(),
      block_at: 0,
    }
  }
  /// The next range and its index, without taking it.
  pub fn peek(
    &mut self,
    set: &mut SelSet,
    pause: Pause,
  ) -> Result<Option<(u64, SelRange)>, String> {
    if self.next >= self.end {
      return Ok(None);
    }
    if let Store::Inline(ranges) = &set.store {
      return Ok(Some((self.next, ranges[self.next as usize])));
    }
    let chunk = set.layout.chunk.max(1) as u64;
    let held = self.next >= self.block_at && self.next - self.block_at < self.block.len() as u64;
    if !held {
      self.block_at = self.next / chunk * chunk;
      self.block = set.block(self.next / chunk, pause)?;
    }
    Ok(Some((
      self.next,
      self.block[(self.next - self.block_at) as usize],
    )))
  }
  pub fn next(
    &mut self,
    set: &mut SelSet,
    pause: Pause,
  ) -> Result<Option<(u64, SelRange)>, String> {
    let found = self.peek(set, pause)?;
    if found.is_some() {
      self.next += 1;
    }
    Ok(found)
  }
}
/// Receives the ranges a selection is made of, in the order of the feeder.
pub trait Sink {
  fn put(&mut self, range: SelRange, main: bool) -> Result<(), String>;
}
/// Writes a set: in memory until it passes `Layout::inline`, then a file, a
/// block at a time.
pub struct Writer<'a> {
  layout: Layout,
  ctx: Option<&'a SpillCtx>,
  mem: Vec<SelRange>,
  file: Option<SpillBuilder>,
  count: u64,
  main: Option<u64>,
  first: u64,
  last: u64,
  crossed: bool,
}

impl<'a> Writer<'a> {
  pub fn new(layout: Layout, ctx: Option<&'a SpillCtx>) -> Writer<'a> {
    Writer {
      layout,
      ctx,
      mem: Vec::new(),
      file: None,
      count: 0,
      main: None,
      first: 0,
      last: 0,
      crossed: false,
    }
  }
  pub fn push(&mut self, range: SelRange, main: bool) -> Result<(), String> {
    if self.file.is_none() && self.mem.len() >= self.layout.inline {
      let ctx = self.ctx.ok_or_else(crate::windowed::no_folder)?;
      let mut file = ctx.builder()?;
      write_block(&mut file, &self.mem)?;
      self.mem.clear();
      self.file = Some(file);
    }
    if self.count == 0 {
      self.first = range.from;
    }
    self.last = range.to;
    self.crossed |= range.from > range.to;
    if main && self.main.is_none() {
      self.main = Some(self.count);
    }
    self.count += 1;
    self.mem.push(range);
    if let Some(file) = &mut self.file {
      if self.mem.len() >= self.layout.chunk.max(1) {
        write_block(file, &self.mem)?;
        self.mem.clear();
      }
    }
    Ok(())
  }
  pub fn finish(mut self) -> Result<SelSet, String> {
    if self.count == 0 {
      return Err("a selection needs a range".to_string());
    }
    let store = match self.file.take() {
      None => Store::Inline(std::mem::take(&mut self.mem)),
      Some(mut file) => {
        write_block(&mut file, &self.mem)?;
        Store::Filed {
          file: file.finish()?,
          count: self.count,
        }
      }
    };
    Ok(SelSet {
      layout: self.layout,
      main: self.main.unwrap_or(0),
      first: self.first,
      last: self.last,
      crossed: self.crossed,
      store,
      cache: Vec::new(),
    })
  }
}
/// The ranges as they come, when they are in order and apart: what
/// `EditorSelection.create` keeps as it is.
struct AsIs<'a> {
  out: Writer<'a>,
  pos: u64,
}

impl Sink for AsIs<'_> {
  fn put(&mut self, range: SelRange, main: bool) -> Result<(), String> {
    let apart = if range.empty() {
      range.from > self.pos
    } else {
      range.from >= self.pos
    };
    if !apart {
      return Err(OUT_OF_ORDER.to_string());
    }
    self.pos = range.to;
    self.out.push(range, main)
  }
}
/// A range with whether it is the main one and the order it arrived in.
type Item = (SelRange, bool, u64);
/// The sorted runs of one level of the external sort, back to back in one file:
/// every run holds the same number of ranges but the last, which may hold fewer, so
/// where each begins follows from the run length and no list of them is kept.
struct Run {
  file: Arc<SpillFile>,
  count: u64,
}
/// Writes the runs of a level, a block at a time.
struct RunWriter {
  file: SpillBuilder,
  bytes: Vec<u8>,
  count: u64,
  block: usize,
}

impl RunWriter {
  fn new(ctx: Option<&SpillCtx>, chunk: usize) -> Result<RunWriter, String> {
    let ctx = ctx.ok_or_else(crate::windowed::no_folder)?;
    Ok(RunWriter {
      file: ctx.builder()?,
      bytes: Vec::new(),
      count: 0,
      block: chunk.max(1) * RUN_BYTES,
    })
  }
  fn push(&mut self, (range, main, seq): &Item) -> Result<(), String> {
    let at = self.bytes.len();
    range.encode(&mut self.bytes);
    if *main {
      self.bytes[at + 24] |= 8;
    }
    self.bytes.extend_from_slice(&seq.to_le_bytes());
    self.count += 1;
    if self.bytes.len() >= self.block {
      self.flush()?;
    }
    Ok(())
  }
  fn flush(&mut self) -> Result<(), String> {
    self
      .file
      .write_all(&self.bytes)
      .map_err(|e| e.to_string())?;
    self.bytes.clear();
    Ok(())
  }
  fn finish(mut self) -> Result<Run, String> {
    self.flush()?;
    Ok(Run {
      file: self.file.finish()?,
      count: self.count,
    })
  }
}
/// Reads the run `[next, end)` of a level file a block at a time.
struct RunReader {
  file: Arc<SpillFile>,
  next: u64,
  end: u64,
  block: Vec<Item>,
  at: usize,
  chunk: u64,
}

impl RunReader {
  fn new(file: Arc<SpillFile>, (next, end): (u64, u64), chunk: usize) -> RunReader {
    RunReader {
      file,
      next,
      end,
      block: Vec::new(),
      at: 0,
      chunk: chunk.max(1) as u64,
    }
  }
  fn head(&mut self, pause: Pause) -> Result<Option<Item>, String> {
    if self.at >= self.block.len() && self.next < self.end {
      pause();
      let n = (self.end - self.next).min(self.chunk);
      let mut bytes = Vec::with_capacity(n as usize * RUN_BYTES);
      self.file.read_into(
        self.next * RUN_BYTES as u64,
        n as usize * RUN_BYTES,
        &mut bytes,
      )?;
      self.block = bytes
        .chunks_exact(RUN_BYTES)
        .map(|rec| {
          let mut seq = [0u8; 8];
          seq.copy_from_slice(&rec[RANGE_BYTES..]);
          (
            SelRange::decode(&rec[..RANGE_BYTES]),
            rec[24] & 8 != 0,
            u64::from_le_bytes(seq),
          )
        })
        .collect();
      self.at = 0;
      self.next += n;
    }
    Ok(self.block.get(self.at).copied())
  }
}
/// The runs merged into one order, by start and then by arrival, to `f`.
fn merge_runs(
  readers: &mut [RunReader],
  pause: Pause,
  f: &mut dyn FnMut(Item) -> Result<(), String>,
) -> Result<(), String> {
  loop {
    let mut best: Option<(usize, (u64, u64))> = None;
    for (i, reader) in readers.iter_mut().enumerate() {
      if let Some((range, _, seq)) = reader.head(pause)? {
        let key = (range.from, seq);
        if best.map_or(true, |(_, held)| key < held) {
          best = Some((i, key));
        }
      }
    }
    let Some((i, _)) = best else {
      return Ok(());
    };
    let Some(item) = readers[i].head(pause)? else {
      return Ok(());
    };
    readers[i].at += 1;
    f(item)?;
  }
}
/// `EditorSelection.normalized`: the ranges sorted by start, a stable sort, and
/// each one that overlaps the one before merged into it. The sort is external:
/// sorted runs of `cap` ranges are written back to back to one file, and each
/// level merges its runs `FAN_IN` at a time into the next level's file, so a pass
/// holds at most two files of its own (the level it reads and the one it writes,
/// or the last level and the result) and a few blocks of memory, whatever the
/// count. The files go when the pass ends.
struct Normal<'a> {
  out: Writer<'a>,
  ctx: Option<&'a SpillCtx>,
  chunk: usize,
  cap: usize,
  buf: Vec<Item>,
  /// The first level, while the runs are still being cut.
  level: Option<RunWriter>,
  seq: u64,
  /// The last range of the sorted prefix, which a later one may still merge into.
  tail: Option<(SelRange, bool)>,
}

impl Normal<'_> {
  fn emit(&mut self, range: SelRange, main: bool) -> Result<(), String> {
    let Some((prev, prev_main)) = self.tail.take() else {
      self.tail = Some((range, main));
      return Ok(());
    };
    let overlaps = if range.empty() {
      range.from <= prev.to
    } else {
      range.from < prev.to
    };
    if overlaps {
      let (from, to) = (prev.from, range.to.max(prev.to));
      let merged = if range.anchor() > range.head() {
        SelRange::range(to, from, None, None, 0)
      } else {
        SelRange::range(from, to, None, None, 0)
      };
      self.tail = Some((merged, prev_main || main));
    } else {
      self.out.push(prev, prev_main)?;
      self.tail = Some((range, main));
    }
    Ok(())
  }
  /// The buffer, sorted, as the next run of the first level.
  fn flush_run(&mut self) -> Result<(), String> {
    self.buf.sort_by_key(|(range, _, seq)| (range.from, *seq));
    if self.level.is_none() {
      self.level = Some(RunWriter::new(self.ctx, self.chunk)?);
    }
    if let Some(level) = &mut self.level {
      for item in &self.buf {
        level.push(item)?;
      }
    }
    self.buf.clear();
    Ok(())
  }
  /// The runs of `file`, `run` ranges each, merged `FAN_IN` at a time into a file
  /// of runs `FAN_IN` times as long. The file read goes when this returns.
  fn merge_level(&self, file: Run, run: u64, pause: Pause) -> Result<Run, String> {
    let mut writer = RunWriter::new(self.ctx, self.chunk)?;
    let group = run * FAN_IN as u64;
    let mut at = 0;
    while at < file.count {
      let mut readers: Vec<RunReader> = (0..FAN_IN as u64)
        .map(|k| (at + k * run, (at + (k + 1) * run).min(file.count)))
        .filter(|(from, to)| from < to)
        .map(|ends| RunReader::new(file.file.clone(), ends, self.chunk))
        .collect();
      merge_runs(&mut readers, pause, &mut |item| writer.push(&item))?;
      at += group;
    }
    writer.finish()
  }
  fn finish(mut self, pause: Pause) -> Result<SelSet, String> {
    if self.level.is_none() {
      self.buf.sort_by_key(|(range, _, seq)| (range.from, *seq));
      for (range, main, _) in std::mem::take(&mut self.buf) {
        self.emit(range, main)?;
      }
    } else {
      if !self.buf.is_empty() {
        self.flush_run()?;
      }
      let first = match self.level.take() {
        Some(writer) => writer.finish()?,
        None => return Err("no sort runs".to_string()),
      };
      let (mut file, mut run) = (first, self.cap as u64);
      while file.count.div_ceil(run) > FAN_IN as u64 {
        file = self.merge_level(file, run, pause)?;
        run *= FAN_IN as u64;
      }
      let mut readers: Vec<RunReader> = (0..file.count.div_ceil(run))
        .map(|k| (k * run, ((k + 1) * run).min(file.count)))
        .map(|ends| RunReader::new(file.file.clone(), ends, self.chunk))
        .collect();
      merge_runs(&mut readers, pause, &mut |(range, main, _)| {
        self.emit(range, main)
      })?;
    }
    if let Some((range, main)) = self.tail.take() {
      self.out.push(range, main)?;
    }
    self.out.finish()
  }
}

impl Sink for Normal<'_> {
  fn put(&mut self, range: SelRange, main: bool) -> Result<(), String> {
    if self.buf.len() >= self.cap {
      self.flush_run()?;
    }
    self.buf.push((range, main, self.seq));
    self.seq += 1;
    Ok(())
  }
}
/// `EditorSelection.create` over what `feed` puts in: the ranges as they are when
/// they are in order and apart; otherwise sorted and merged, for which `feed` is
/// called a second time. `pause` runs before every read of a file.
pub fn create(
  layout: Layout,
  ctx: Option<&SpillCtx>,
  pause: Pause,
  feed: &mut dyn FnMut(&mut dyn Sink, Pause) -> Result<(), String>,
) -> Result<SelSet, String> {
  let mut as_is = AsIs {
    out: Writer::new(layout, ctx),
    pos: 0,
  };
  match feed(&mut as_is, &mut *pause) {
    Ok(()) => return as_is.out.finish(),
    Err(e) if e == OUT_OF_ORDER => {}
    Err(e) => return Err(e),
  }
  drop(as_is);
  let mut normal = Normal {
    out: Writer::new(layout, ctx),
    ctx,
    chunk: layout.chunk,
    cap: layout.inline.max(layout.chunk).max(1),
    buf: Vec::new(),
    level: None,
    seq: 0,
    tail: None,
  };
  feed(&mut normal, &mut *pause)?;
  normal.finish(pause)
}

#[cfg(test)]
mod tests {
  use super::*;
  use crate::spill::stats;
  use tempfile::tempdir;
  /// Bytes of one range of a sort run.
  const RUN_BYTES_FOR_TEST: usize = super::RUN_BYTES;
  /// The standard sizes, or the given ones, with one folder to spill to.
  pub struct Rig {
    pub dir: tempfile::TempDir,
    pub ctx: SpillCtx,
  }

  impl Rig {
    pub fn new() -> Rig {
      let dir = tempdir().unwrap();
      let ctx = SpillCtx::new(dir.path().join("spills"), None);
      Rig { dir, ctx }
    }
    pub fn files(&self) -> usize {
      std::fs::read_dir(self.dir.path().join("spills")).map_or(0, |e| e.count())
    }
  }

  fn cursor(at: u64) -> SelRange {
    SelRange::cursor(at, 0, None, None)
  }
  fn span(anchor: u64, head: u64) -> SelRange {
    SelRange::range(anchor, head, None, None, 0)
  }
  fn layouts() -> Vec<Layout> {
    let mut all = vec![];
    for inline in [0, 1000] {
      for chunk in [1, 2, 4096] {
        all.push(Layout {
          inline,
          chunk,
          mem_chunks: 2,
        });
      }
    }
    all
  }
  fn made(rig: &Rig, layout: Layout, ranges: &[SelRange], main: usize) -> SelSet {
    SelSet::from_ranges(layout, Some(&rig.ctx), ranges, main).unwrap()
  }
  // --- recorded: what CodeMirror's `EditorSelection` does -----------------------

  #[derive(serde::Deserialize, Clone)]
  #[serde(rename_all = "camelCase")]
  struct FixSpec {
    kind: String,
    anchor: Option<u64>,
    head: Option<u64>,
    from: Option<u64>,
    to: Option<u64>,
    assoc: Option<i8>,
    bidi: Option<u8>,
    goal: Option<f64>,
  }
  #[derive(serde::Deserialize)]
  struct FixOut {
    from: u64,
    to: u64,
    anchor: u64,
    head: u64,
    assoc: i8,
    bidi: Option<u8>,
    undirectional: bool,
    goal: Option<f64>,
  }
  #[derive(serde::Deserialize)]
  struct FixSet {
    ranges: Vec<FixOut>,
    main: u64,
  }
  #[derive(serde::Deserialize)]
  struct FixChange {
    from: u64,
    to: u64,
    insert: String,
  }
  #[derive(serde::Deserialize)]
  #[serde(rename_all = "camelCase")]
  struct FixCase {
    name: String,
    ranges: Vec<FixSpec>,
    main: usize,
    doc_length: u64,
    changes: Vec<FixChange>,
    assoc: i8,
    out: FixSet,
  }
  #[derive(serde::Deserialize)]
  struct Fixture {
    create: Vec<FixCase>,
    map: Vec<FixCase>,
  }
  fn fixture() -> Fixture {
    serde_json::from_str(include_str!(
      "../../src/lib/util/__fixtures__/cm-selection.json"
    ))
    .unwrap()
  }
  fn range_of(spec: &FixSpec) -> SelRange {
    match spec.kind.as_str() {
      "undirectional" => SelRange::undirectional_range(spec.from.unwrap(), spec.to.unwrap()),
      _ => SelRange::range(
        spec.anchor.unwrap(),
        spec.head.unwrap(),
        spec.goal,
        spec.bidi,
        spec.assoc.unwrap_or(0),
      ),
    }
  }
  fn same(got: &mut SelSet, want: &FixSet, what: &str) {
    let ranges = got.ranges();
    assert_eq!(ranges.len(), want.ranges.len(), "{what}: count");
    for (i, (r, w)) in ranges.iter().zip(&want.ranges).enumerate() {
      let at = format!("{what}: range {i}");
      assert_eq!((r.from, r.to), (w.from, w.to), "{at}");
      assert_eq!((r.anchor(), r.head()), (w.anchor, w.head), "{at}: ends");
      assert_eq!(r.assoc, w.assoc, "{at}: assoc");
      assert_eq!(r.bidi, w.bidi, "{at}: bidi");
      assert_eq!(r.undirectional, w.undirectional, "{at}: undirectional");
      assert_eq!(r.goal, w.goal, "{at}: goal");
    }
    assert_eq!(got.main(), want.main, "{what}: main");
  }

  #[test]
  fn create_matches_what_codemirror_recorded() {
    let fix = fixture();
    assert!(fix.create.len() >= 30, "{}", fix.create.len());
    let rig = Rig::new();
    for case in &fix.create {
      let ranges: Vec<SelRange> = case.ranges.iter().map(range_of).collect();
      for layout in layouts() {
        let what = format!("{} {layout:?}", case.name);
        let mut set = made(&rig, layout, &ranges, case.main);
        same(&mut set, &case.out, &what);
      }
    }
  }
  #[test]
  fn map_matches_what_codemirror_recorded() {
    let fix = fixture();
    assert!(fix.map.len() >= 30, "{}", fix.map.len());
    let rig = Rig::new();
    for case in &fix.map {
      let ranges: Vec<SelRange> = case.ranges.iter().map(range_of).collect();
      let spans: Vec<(u64, u64, u64)> = case
        .changes
        .iter()
        .map(|c| (c.from, c.to, c.insert.len() as u64))
        .collect();
      let change = crate::step_map::ChangeMap::of_edits(&spans, case.doc_length, None).unwrap();
      for layout in layouts() {
        let what = format!("{} {layout:?}", case.name);
        let mut set = made(&rig, layout, &ranges, case.main);
        let mut mapper = change.mapper(false);
        stats::reset();
        let before = rig.files();
        let mut peak = before;
        let mut got = set
          .mapped(
            case.assoc,
            &mut |p, a| mapper.map(p, a),
            Some(&rig.ctx),
            &mut || {
              peak = peak.max(rig.files());
            },
          )
          .unwrap();
        if case.name.contains("more crossed ranges than a block") {
          // More out of order than a block holds: sorted through run files, of
          // which the pass never holds more than two at once.
          let made = stats::get().created;
          assert!(made >= 2, "{what}: {made} files");
          assert!(peak <= before + 2, "{what}: {peak} files, {before} before");
        }
        same(&mut got, &case.out, &what);
        // The same through the one-shot mapping.
        let mut got = set
          .mapped(
            case.assoc,
            &mut |p, a| change.map_pos(p, a, false),
            Some(&rig.ctx),
            &mut || {},
          )
          .unwrap();
        same(&mut got, &case.out, &what);
      }
    }
  }
  // --- the set ------------------------------------------------------------------

  #[test]
  fn a_set_past_the_inline_limit_is_one_file_that_reads_back_equal() {
    let rig = Rig::new();
    let layout = Layout {
      inline: 4,
      chunk: 3,
      mem_chunks: 2,
    };
    let few: Vec<SelRange> = (0..4).map(|i| cursor(i * 10)).collect();
    let many: Vec<SelRange> = (0..11).map(|i| span(i * 10, i * 10 + 3)).collect();
    let mut inline = made(&rig, layout, &few, 2);
    assert!(inline.is_inline());
    assert_eq!(rig.files(), 0);
    let mut filed = made(&rig, layout, &many, 7);
    assert!(!filed.is_inline());
    assert_eq!(rig.files(), 1, "one file, whatever the count");
    assert_eq!(filed.ranges(), many);
    assert_eq!(filed.main(), 7);
    assert_eq!(inline.ranges(), few);
    // Every record keeps its flags.
    let flagged = [
      SelRange::range(9, 3, Some(12.5), Some(2), 0),
      SelRange::undirectional_range(20, 30),
      SelRange::cursor(40, -1, Some(0), None),
      SelRange::cursor(50, 1, None, Some(0.0)),
      SelRange::range(60, 70, None, None, 1),
    ];
    let mut set = made(&rig, layout, &flagged, 3);
    assert!(!set.is_inline());
    assert_eq!(set.ranges(), flagged);
    // A lookup is a binary search over the records.
    assert_eq!(
      set.touching(25, 45, &mut || {}).unwrap(),
      Found::Block(1, 3)
    );
    assert_eq!(set.touching(0, 5, &mut || {}).unwrap(), Found::Block(0, 1));
    assert_eq!(
      set.touching(100, 200, &mut || {}).unwrap(),
      Found::Block(5, 5)
    );
    drop(filed);
    drop(set);
    assert_eq!(rig.files(), 0, "the last holder removes the file");
  }
  #[test]
  fn without_a_folder_a_set_past_the_limit_fails_and_leaves_the_set_as_it_was() {
    let layout = Layout {
      inline: 2,
      chunk: 2,
      mem_chunks: 2,
    };
    let few = [cursor(1), cursor(5)];
    let mut set = SelSet::from_ranges(layout, None, &few, 1).unwrap();
    let many: Vec<SelRange> = (0..5).map(|i| cursor(i * 3)).collect();
    assert!(SelSet::from_ranges(layout, None, &many, 0).is_err());
    let moved = set
      .mapped(-1, &mut |p, _| Ok(p + 1), None, &mut || {})
      .unwrap();
    assert_eq!(moved.len(), 2);
    assert_eq!(set.ranges(), few);
  }
  #[test]
  fn a_pass_over_a_filed_set_reads_and_writes_two_blocks_at_most() {
    let rig = Rig::new();
    let layout = Layout {
      inline: 4,
      chunk: 8,
      mem_chunks: 2,
    };
    let ranges: Vec<SelRange> = (0..100).map(|i| span(i * 10, i * 10 + 4)).collect();
    let mut set = made(&rig, layout, &ranges, 40);
    stats::reset();
    let mut reads = 0;
    let mut moved = set
      .mapped(-1, &mut |p, _| Ok(p + 2), Some(&rig.ctx), &mut || {
        reads += 1
      })
      .unwrap();
    let s = stats::get();
    let block = layout.chunk * RANGE_BYTES;
    assert!(s.max_read <= 2 * block, "{} > {}", s.max_read, 2 * block);
    assert!(s.max_buf <= 2 * block, "{} > {}", s.max_buf, 2 * block);
    assert!(s.max_write <= 2 * block, "{} > {}", s.max_write, 2 * block);
    assert!(reads >= 100 / 8, "{reads} reads");
    assert_eq!(s.created, 1, "one file for the result");
    assert_eq!(moved.len(), 100);
    assert_eq!(moved.main(), 40);
    assert_eq!(moved.ranges()[99], span(992, 996));
    assert!(set.cached_records() <= layout.mem_chunks * layout.chunk);
    assert!(moved.cached_records() <= layout.mem_chunks * layout.chunk);
  }
  #[test]
  fn ranges_that_cross_over_in_one_replaced_text_are_sorted_at_any_count_in_bounded_memory() {
    let rig = Rig::new();
    // Every range lies inside the one replaced text, so each maps to ends that
    // cross, all with the same start: far more out of order than a block holds.
    let count = 9000u64;
    let many: Vec<SelRange> = (0..count).map(|i| span(i * 2, i * 2 + 1)).collect();
    let change =
      crate::step_map::ChangeMap::of_edits(&[(0, count * 2, 2)], count * 2, None).unwrap();
    for layout in [
      Layout::STANDARD,
      Layout {
        inline: 0,
        chunk: 64,
        mem_chunks: 2,
      },
      Layout {
        inline: 3,
        chunk: 700,
        mem_chunks: 1,
      },
    ] {
      let mut set = made(&rig, layout, &many, 3);
      let before = rig.files();
      stats::reset();
      let mut mapper = change.mapper(false);
      // The files in the folder at every read: the sort never holds more than two
      // of its own, however many runs it cuts.
      let mut peak = before;
      let mut out = set
        .mapped(
          -1,
          &mut |p, a| mapper.map(p, a),
          Some(&rig.ctx),
          &mut || {
            peak = peak.max(rig.files());
          },
        )
        .unwrap();
      let s = stats::get();
      assert!(
        s.created >= 2,
        "{layout:?}: the runs were files: {}",
        s.created
      );
      assert!(peak > before, "{layout:?}: the sort used files");
      assert!(
        peak <= before + 2,
        "{layout:?}: {peak} files, {before} before"
      );
      assert_eq!(rig.files(), before + 1, "{layout:?}: only the result stays");
      let block = layout.chunk.max(1) * RUN_BYTES_FOR_TEST;
      assert!(
        s.max_read <= 2 * block,
        "{layout:?}: {} > {}",
        s.max_read,
        2 * block
      );
      assert!(
        s.max_write <= 2 * block,
        "{layout:?}: {} > {}",
        s.max_write,
        2 * block
      );
      assert_eq!(out.len(), count);
      let all = out.ranges();
      assert_eq!((all[0].from, all[0].to), (0, 0));
      assert!(all[1..].iter().all(|r| (r.from, r.to) == (2, 0)));
      // The stable sort keeps the main range where the order of arrival puts it.
      assert_eq!(out.main(), 3, "{layout:?}");
    }
  }
  /// The indices a search found.
  fn indices(found: &Found) -> Vec<u64> {
    match found {
      Found::Block(a, b) => (*a..*b).collect(),
      Found::Scattered(list) => list.iter().map(|(at, _)| *at).collect(),
    }
  }
  fn crossed(from: u64, to: u64) -> SelRange {
    SelRange {
      from,
      to,
      inverted: false,
      assoc: -1,
      bidi: None,
      undirectional: false,
      goal: None,
    }
  }
  #[test]
  fn the_ranges_that_touch_some_bytes_are_found_in_sets_with_crossed_ranges_too() {
    let rig = Rig::new();
    // Ranges as `SelectionRange.map` leaves them inside replaced text: the start
    // lies after the end, and the ends are not in order across the set.
    let held = [
      crossed(12, 3),
      cursor(13),
      crossed(20, 14),
      span(25, 26),
      crossed(31, 28),
      cursor(33),
      span(35, 38),
      cursor(40),
    ];
    let plain: Vec<SelRange> = (0..9).map(|i| span(i * 5, i * 5 + 3)).collect();
    for layout in layouts() {
      for (ranges, is_crossed) in [(&held[..], true), (&plain[..], false)] {
        let mut set = made(&rig, layout, ranges, 2);
        assert_eq!(set.len(), ranges.len() as u64, "{layout:?}");
        for lo in 0..45 {
          for hi in lo..45 {
            let want: Vec<u64> = ranges
              .iter()
              .enumerate()
              .filter(|(_, r)| r.from.min(r.to) <= hi && r.from.max(r.to) >= lo)
              .map(|(i, _)| i as u64)
              .collect();
            let found = set.touching(lo, hi, &mut || {}).unwrap();
            assert_eq!(
              indices(&found),
              want,
              "{layout:?} crossed {is_crossed} [{lo}, {hi}]"
            );
            let got = set.found_ranges(&found, &mut || {}).unwrap();
            let held: Vec<SelRange> = want.iter().map(|&i| ranges[i as usize]).collect();
            assert_eq!(got, held, "{layout:?} [{lo}, {hi}]");
            if !is_crossed {
              assert!(
                matches!(found, Found::Block(..)),
                "a set in order is searched as a block"
              );
            }
          }
        }
      }
    }
  }
  #[test]
  fn replacing_ranges_found_apart_puts_the_new_ones_where_the_first_stood() {
    let rig = Rig::new();
    for layout in layouts() {
      let ranges = [crossed(12, 3), cursor(13), crossed(20, 14), span(25, 26)];
      let mut set = made(&rig, layout, &ranges, 3);
      let found = set.touching(10, 15, &mut || {}).unwrap();
      assert_eq!(indices(&found), vec![0, 1, 2]);
      // The main range is not among them: it stays.
      let mut out = set
        .replaced(&found, &[cursor(11)], None, Some(&rig.ctx), &mut || {})
        .unwrap();
      assert_eq!(
        (out.ranges(), out.main()),
        (vec![cursor(11), span(25, 26)], 1)
      );
      // Naming one of the new ranges makes it the main.
      let mut out = set
        .replaced(
          &found,
          &[cursor(11), cursor(14)],
          Some(1),
          Some(&rig.ctx),
          &mut || {},
        )
        .unwrap();
      assert_eq!(out.ranges(), vec![cursor(11), cursor(14), span(25, 26)]);
      assert_eq!(out.main(), 1);
      // A found main range needs another.
      let mut set = made(&rig, layout, &ranges, 1);
      let found = set.touching(10, 15, &mut || {}).unwrap();
      assert_eq!(
        set
          .replaced(&found, &[cursor(11)], None, Some(&rig.ctx), &mut || {})
          .unwrap_err(),
        MAIN_REMOVED
      );
    }
  }
  #[test]
  fn ranges_found_apart_are_replaced_slot_by_slot_so_those_between_them_keep_theirs() {
    let rig = Rig::new();
    for layout in layouts() {
      // The crossed range and the last one touch bytes 10 to 16; the caret between
      // them does not.
      let ranges = [crossed(14, 2), cursor(9), span(15, 16)];
      let at = |main: usize| made(&rig, layout, &ranges, main);
      let mut set = at(0);
      let found = set.touching(10, 16, &mut || {}).unwrap();
      assert_eq!(indices(&found), vec![0, 2], "{layout:?}");
      // Written back as read, the set and its main index are as they were.
      let given = [ranges[0], ranges[2]];
      let mut same = set
        .replaced(&found, &given, Some(0), Some(&rig.ctx), &mut || {})
        .unwrap();
      assert_eq!(
        (same.ranges(), same.main()),
        (ranges.to_vec(), 0),
        "{layout:?}"
      );
      // The same with the main range elsewhere.
      let mut other = at(1);
      let mut back = other
        .replaced(&found, &given, Some(1), Some(&rig.ctx), &mut || {})
        .unwrap();
      assert_eq!(
        (back.ranges(), back.main()),
        (ranges.to_vec(), 2),
        "{layout:?}"
      );
      // More given than touched: the extra ones follow the last touched slot.
      let more = [cursor(2), cursor(12), cursor(13)];
      let mut out = at(1)
        .replaced(&found, &more, None, Some(&rig.ctx), &mut || {})
        .unwrap();
      assert_eq!(
        (out.ranges(), out.main()),
        (vec![cursor(2), cursor(9), cursor(12), cursor(13)], 1),
        "{layout:?}"
      );
      // Fewer given: the first slot takes it, the rest are dropped.
      let mut out = at(1)
        .replaced(&found, &more[..1], None, Some(&rig.ctx), &mut || {})
        .unwrap();
      assert_eq!(
        (out.ranges(), out.main()),
        (vec![cursor(2), cursor(9)], 1),
        "{layout:?}"
      );
      // None given: both are dropped.
      let mut out = at(1)
        .replaced(&found, &[], None, Some(&rig.ctx), &mut || {})
        .unwrap();
      assert_eq!(
        (out.ranges(), out.main()),
        (vec![cursor(9)], 0),
        "{layout:?}"
      );
    }
  }
  #[test]
  fn a_clone_shares_the_file_and_keeps_no_cache() {
    let rig = Rig::new();
    let layout = Layout {
      inline: 2,
      chunk: 4,
      mem_chunks: 2,
    };
    let ranges: Vec<SelRange> = (0..20).map(|i| cursor(i * 5)).collect();
    let mut set = made(&rig, layout, &ranges, 0);
    set.collect(0, 20, &mut || {}).unwrap();
    assert!(set.cached_records() > 0);
    assert!(set.cached_records() <= layout.mem_chunks * layout.chunk);
    let held = set.clone();
    assert_eq!(held.cached_records(), 0, "a held set keeps no cache");
    assert_eq!(held.holders(), 2);
    assert_eq!(rig.files(), 1);
    drop(set);
    assert_eq!(rig.files(), 1, "kept while a holder is left");
    drop(held);
    assert_eq!(rig.files(), 0);
  }
  #[test]
  fn a_change_writes_one_file_not_one_per_block() {
    let rig = Rig::new();
    let layout = Layout {
      inline: 2,
      chunk: 2,
      mem_chunks: 1,
    };
    let ranges: Vec<SelRange> = (0..21).map(|i| cursor(i * 5)).collect();
    let mut set = made(&rig, layout, &ranges, 3);
    let before = rig.files();
    let mut moved = set
      .mapped(-1, &mut |p, _| Ok(p + 1), Some(&rig.ctx), &mut || {})
      .unwrap();
    assert_eq!(rig.files(), before + 1);
    assert_eq!(moved.ranges()[20], cursor(101));
    let replaced = moved
      .replaced(
        &Found::Block(2, 5),
        &[cursor(8)],
        Some(0),
        Some(&rig.ctx),
        &mut || {},
      )
      .unwrap();
    assert_eq!(rig.files(), before + 2);
    assert_eq!(replaced.len(), 19);
    assert_eq!(replaced.main(), 2);
  }
  #[test]
  fn replacing_ranges_merges_and_keeps_the_main_range() {
    let rig = Rig::new();
    for layout in layouts() {
      let ranges: Vec<SelRange> = (0..6).map(|i| span(i * 10, i * 10 + 4)).collect();
      let mut set = made(&rig, layout, &ranges, 4);
      // The main range stays when it is not among the replaced.
      let mut out = set
        .replaced(
          &Found::Block(1, 3),
          &[span(11, 36)],
          None,
          Some(&rig.ctx),
          &mut || {},
        )
        .unwrap();
      let what = format!("{layout:?}");
      assert_eq!(
        out.ranges(),
        vec![span(0, 4), span(11, 36), span(40, 44), span(50, 54)],
        "{what}"
      );
      assert_eq!(out.main(), 2, "{what}");
      // The main range replaced without naming another is an error.
      assert_eq!(
        set
          .replaced(&Found::Block(3, 5), &[], None, Some(&rig.ctx), &mut || {})
          .unwrap_err(),
        MAIN_REMOVED
      );
      // Naming one makes it the main.
      let named = set
        .replaced(
          &Found::Block(3, 5),
          &[cursor(35), cursor(44)],
          Some(1),
          Some(&rig.ctx),
          &mut || {},
        )
        .unwrap();
      assert_eq!(named.main(), 4, "{what}");
      assert_eq!(named.len(), 6, "{what}");
    }
  }
  /// The most memory a sort of `n` ranges takes beyond what it started with.
  fn sort_peak(n: u64) -> i64 {
    let rig = Rig::new();
    let before = crate::test_alloc::live();
    crate::test_alloc::reset_peak();
    let set = create(
      Layout::STANDARD,
      Some(&rig.ctx),
      &mut || {},
      &mut |sink, _| {
        for i in 0..n {
          sink.put(cursor(i * 6), i + 1 == n)?;
        }
        Ok(())
      },
    )
    .unwrap();
    assert_eq!(set.len(), n);
    crate::test_alloc::peak() - before
  }
  #[test]
  fn the_sort_of_a_set_starting_at_zero_holds_the_same_memory_whatever_the_count() {
    // From two merge levels on, a pass holds the same eight blocks.
    let (small, large) = (sort_peak(400_000), sort_peak(1_600_000));
    assert!(large <= small + 64 * 1024, "{large} against {small}");
    assert!(large < 4 * 1024 * 1024, "{large}");
  }
}
