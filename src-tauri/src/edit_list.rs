// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
//! The change of a command at many ranges, as one file in the session's spill
//! folder, and the layer that reads the text through it.
//!
//! A list holds ascending, non-overlapping records of fixed size (where the change
//! starts in both frames, how many bytes it removes and inserts, and where those
//! texts are), the inserted and the removed texts, and checkpoints: one wherever
//! either frame passes another interval of bytes, each with the newlines before it
//! in both frames and the records before it. The removed text is copied when the
//! list is built, so an inverse layer never reads an older table. The file is
//! read and written a block at a time and removed with its last `Arc`.
//!
//! A lone `\r` break that a change leaves directly before a `\n` break would be
//! read back as one CRLF, a line short, so the builder rewrites it to the insert
//! separator in the same list (with `\n`, the run of `\r` bytes before it too).
//! The rewrites are records like any other.
//!
//! The layer is an `OriginalSource` over the table below it, as a replace-all's
//! `Layer` is: the forward layer turns the text before the change into the text
//! after it, the inverse layer the other way.

use crate::line_rule::BreakCounter;
use crate::piece_table::{fill_at, OriginalSource};
use crate::replace_layer::{Dir, Table};
use crate::spill::{SpillBuilder, SpillCtx, SpillFile};
use crate::step_map::{ChangeMap, Spans};
use crate::windowed::AppliedEdit;
use std::cell::RefCell;
use std::fs::{self, File, OpenOptions};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
/// Bytes of one record in a list file.
pub const RECORD_BYTES: u64 = 48;
/// Bytes of one checkpoint in a list file.
pub const CHECKPOINT_BYTES: u64 = 40;
/// File-name prefix and suffix of a list file; `cleanup_tmp` removes them.
pub const FILE_PREFIX: &str = "el-";
pub const FILE_SUFFIX: &str = ".bin";
const MAGIC: &[u8; 8] = b"NPEL0001";
const HEADER_BYTES: u64 = 128;
/// Records read at a time while a layer or a pass walks them.
const BATCH: u64 = 512;
/// Bytes copied or filled at a time, and of the texts a layer keeps read.
const BLOCK: usize = 64 * 1024;
const NO_OFFSET: u64 = u64::MAX;

static NEXT_FILE: AtomicU64 = AtomicU64::new(0);
/// Most checkpoints a list of these lengths holds.
#[cfg(test)]
pub fn ck_max(pre_len: u64, post_len: u64, interval: u64) -> u64 {
  (pre_len + post_len) / interval.max(1) + 2
}
/// Counters of what the file reads ask while a session's lock is held by an
/// install, for tests.
#[cfg(test)]
pub mod probe {
  use std::cell::Cell;
  #[derive(Clone, Copy, Debug)]
  pub enum Kind {
    /// A record of a change list or an edit list.
    List,
    /// The checkpoints of an edit list.
    Checkpoint,
    /// A section of a step's change.
    Section,
  }
  thread_local! {
    static HELD: Cell<bool> = const { Cell::new(false) };
    static COUNTS: Cell<[u64; 3]> = const { Cell::new([0; 3]) };
  }
  /// Count the reads that follow, until `hold(false)`.
  pub fn hold(on: bool) {
    HELD.with(|h| h.set(on));
  }
  pub fn count(kind: Kind) {
    if HELD.with(|h| h.get()) {
      COUNTS.with(|c| {
        let mut v = c.get();
        v[kind as usize] += 1;
        c.set(v);
      });
    }
  }
  /// Records, checkpoint loads and sections read while held.
  pub fn reads() -> [u64; 3] {
    COUNTS.with(|c| c.get())
  }
  pub fn reset() {
    COUNTS.with(|c| c.set([0; 3]));
  }
}

fn read_file(path: &Path, offset: u64, len: usize) -> Result<Vec<u8>, String> {
  let file = File::open(path).map_err(|e| e.to_string())?;
  let mut buf = vec![0u8; len];
  fill_at(&file, offset, &mut buf)?;
  Ok(buf)
}

fn word(raw: &[u8], at: usize) -> u64 {
  let mut bytes = [0u8; 8];
  bytes.copy_from_slice(&raw[at..at + 8]);
  u64::from_le_bytes(bytes)
}
/// One change of a list: where it starts in the text before (`pre`) and after
/// (`post`), the bytes it removes and inserts, and where those texts are in the
/// file.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rec {
  pub pre: u64,
  pub post: u64,
  pub rem: u64,
  pub ins: u64,
  pub rem_at: u64,
  pub ins_at: u64,
}

impl Rec {
  fn encode(&self, out: &mut Vec<u8>) {
    for v in [
      self.pre,
      self.post,
      self.rem,
      self.ins,
      self.rem_at,
      self.ins_at,
    ] {
      out.extend_from_slice(&v.to_le_bytes());
    }
  }
  fn decode(raw: &[u8]) -> Rec {
    Rec {
      pre: word(raw, 0),
      post: word(raw, 8),
      rem: word(raw, 16),
      ins: word(raw, 24),
      rem_at: word(raw, 32),
      ins_at: word(raw, 40),
    }
  }
}
/// A checkpoint: both frames' offset and newlines before it, and the records
/// before it. Never inside a record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Ck {
  pub pre: u64,
  pub pre_nl: u64,
  pub post: u64,
  pub post_nl: u64,
  pub rec: u64,
}

impl Ck {
  fn encode(&self, out: &mut Vec<u8>) {
    for v in [self.pre, self.pre_nl, self.post, self.post_nl, self.rec] {
      out.extend_from_slice(&v.to_le_bytes());
    }
  }
  fn decode(raw: &[u8]) -> Ck {
    Ck {
      pre: word(raw, 0),
      pre_nl: word(raw, 8),
      post: word(raw, 16),
      post_nl: word(raw, 24),
      rec: word(raw, 32),
    }
  }
}
/// A finished list. The file is removed when the last holder drops it.
pub struct EditList {
  path: PathBuf,
  recs: u64,
  rec_start: u64,
  ck_start: u64,
  ck_count: u64,
  pre_len: u64,
  post_len: u64,
  pre_newlines: u64,
  post_newlines: u64,
  first: u64,
}

impl Drop for EditList {
  fn drop(&mut self) {
    let _ = fs::remove_file(&self.path);
  }
}

impl EditList {
  /// Where the list lives.
  #[cfg(test)]
  pub fn path(&self) -> &Path {
    &self.path
  }
  /// Records in the list.
  #[cfg(test)]
  pub fn records(&self) -> u64 {
    self.recs
  }
  /// Length of the text before the change, and after it.
  pub fn pre_len(&self) -> u64 {
    self.pre_len
  }
  #[cfg(test)]
  pub fn post_len(&self) -> u64 {
    self.post_len
  }
  /// Where the first change starts, the same in both frames.
  pub fn first_offset(&self) -> u64 {
    self.first
  }
  /// Bytes of the texts (inserted and removed) the file holds.
  #[cfg(test)]
  pub fn text_bytes(&self) -> u64 {
    self.rec_start - HEADER_BYTES
  }
  /// Checkpoints in the file.
  #[cfg(test)]
  pub fn ck_count(&self) -> u64 {
    self.ck_count
  }
  /// `n` records from record `from`.
  pub fn batch(&self, from: u64, n: u64) -> Result<Vec<Rec>, String> {
    #[cfg(test)]
    probe::count(probe::Kind::List);
    let n = n.min(self.recs.saturating_sub(from));
    let raw = read_file(
      &self.path,
      self.rec_start + from * RECORD_BYTES,
      (n * RECORD_BYTES) as usize,
    )?;
    Ok(
      raw
        .chunks_exact(RECORD_BYTES as usize)
        .map(Rec::decode)
        .collect(),
    )
  }
  /// Append `[at, at + len)` of the texts to `out`.
  pub fn text(&self, at: u64, len: u64, out: &mut Vec<u8>) -> Result<(), String> {
    if len == 0 {
      return Ok(());
    }
    out.extend_from_slice(&read_file(&self.path, at, len as usize)?);
    Ok(())
  }
  /// The checkpoints, read from the file: resident only while a layer of the list
  /// is in the table.
  pub fn load_cks(&self) -> Result<Arc<Vec<Ck>>, String> {
    #[cfg(test)]
    probe::count(probe::Kind::Checkpoint);
    let raw = read_file(
      &self.path,
      self.ck_start,
      (self.ck_count * CHECKPOINT_BYTES) as usize,
    )?;
    Ok(Arc::new(
      raw
        .chunks_exact(CHECKPOINT_BYTES as usize)
        .map(Ck::decode)
        .collect(),
    ))
  }
}
/// The layer of a list over the table below it.
pub struct EditLayer {
  id: u64,
  dir: Dir,
  under: Table,
  list: Arc<EditList>,
  cks: Arc<Vec<Ck>>,
  /// The records and the text a read looked at last, for the next one to find
  /// them: reads in order cost one block, not a file open per record.
  cache: RefCell<Cache>,
}
#[derive(Default)]
struct Cache {
  recs_from: u64,
  recs: Vec<Rec>,
  text_from: u64,
  text: Vec<u8>,
}

impl EditLayer {
  pub fn new(id: u64, dir: Dir, under: Table, list: Arc<EditList>, cks: Arc<Vec<Ck>>) -> Self {
    EditLayer {
      id,
      dir,
      under,
      list,
      cks,
      cache: RefCell::new(Cache::default()),
    }
  }
  pub fn id(&self) -> u64 {
    self.id
  }
  pub fn dir(&self) -> Dir {
    self.dir
  }
  pub fn under(&self) -> &Table {
    &self.under
  }
  pub fn into_under(self) -> Table {
    self.under
  }
  /// Checkpoints held in memory.
  #[cfg(test)]
  pub fn checkpoint_count(&self) -> usize {
    self.cks.len()
  }
  /// `(len, newlines, checkpoints)` of the output frame, in the shape
  /// `OriginalIndex` takes. Checkpoints at or past the end, or repeating an
  /// offset, are left out.
  pub fn out_index(&self) -> (u64, u64, Vec<(u64, u64)>) {
    let list = &*self.list;
    let (len, newlines) = match self.dir {
      Dir::Forward => (list.post_len, list.post_newlines),
      Dir::Inverse => (list.pre_len, list.pre_newlines),
    };
    let mut out: Vec<(u64, u64)> = Vec::with_capacity(self.cks.len());
    for ck in self.cks.iter() {
      let (off, nl) = match self.dir {
        Dir::Forward => (ck.post, ck.post_nl),
        Dir::Inverse => (ck.pre, ck.pre_nl),
      };
      let fresh = out.last().map_or(true, |&(prev, _)| off > prev);
      if fresh && (off < len || out.is_empty()) {
        out.push((off, nl));
      }
    }
    (len, newlines, out)
  }
  fn out_len(&self) -> u64 {
    match self.dir {
      Dir::Forward => self.list.post_len,
      Dir::Inverse => self.list.pre_len,
    }
  }
  /// Where record `r`'s output starts, and how long it is.
  fn out_of(&self, r: &Rec) -> (u64, u64) {
    match self.dir {
      Dir::Forward => (r.post, r.ins),
      Dir::Inverse => (r.pre, r.rem),
    }
  }
  /// Append the unchanged text `[from, to)` of the output frame, through the
  /// shift of the gap it lies in.
  fn gap(&self, from: u64, to: u64, shift: i128, out: &mut Vec<u8>) -> Result<(), String> {
    let (a, b) = match self.dir {
      Dir::Forward => (from as i128 - shift, to as i128 - shift),
      Dir::Inverse => (from as i128 + shift, to as i128 + shift),
    };
    if a < 0 || b < a {
      return Err("gap outside the text below".to_string());
    }
    self.under.read_into(a as u64, (b - a) as usize, out)
  }
  /// Record `i`, from the block the last read left, or from the file.
  fn rec_at(&self, i: u64) -> Result<Rec, String> {
    let mut cache = self.cache.borrow_mut();
    let held = i >= cache.recs_from && i - cache.recs_from < cache.recs.len() as u64;
    if !held {
      let from = i / BATCH * BATCH;
      cache.recs = self.list.batch(from, BATCH)?;
      cache.recs_from = from;
    }
    let at = (i - cache.recs_from) as usize;
    cache
      .recs
      .get(at)
      .copied()
      .ok_or_else(|| "record out of range".to_string())
  }
  /// Append `[at, at + len)` of the texts, from the block the last read left, or
  /// from the file.
  fn text_into(&self, at: u64, len: u64, out: &mut Vec<u8>) -> Result<(), String> {
    if len >= BLOCK as u64 {
      return self.list.text(at, len, out);
    }
    let mut cache = self.cache.borrow_mut();
    let held = at >= cache.text_from && at + len <= cache.text_from + cache.text.len() as u64;
    if !held {
      let end = (at + BLOCK as u64).min(self.list.rec_start).max(at + len);
      cache.text.clear();
      let mut block = Vec::new();
      self.list.text(at, end - at, &mut block)?;
      cache.text = block;
      cache.text_from = at;
    }
    let from = (at - cache.text_from) as usize;
    out.extend_from_slice(&cache.text[from..from + len as usize]);
    Ok(())
  }
  fn read_span(&self, offset: u64, len: usize, out: &mut Vec<u8>) -> Result<(), String> {
    let list = &*self.list;
    let key = |c: &Ck| match self.dir {
      Dir::Forward => c.post,
      Dir::Inverse => c.pre,
    };
    let k = self
      .cks
      .partition_point(|c| key(c) <= offset)
      .saturating_sub(1);
    let first = self.cks.get(k).map_or(0, |c| c.rec);
    let last = self.cks.get(k + 1).map_or(list.recs, |c| c.rec);
    let (mut lo, mut hi) = (first, last);
    while lo < hi {
      let mid = lo + (hi - lo) / 2;
      let (start, n) = self.out_of(&self.rec_at(mid)?);
      if start + n > offset {
        hi = mid;
      } else {
        lo = mid + 1;
      }
    }
    let end = offset + len as u64;
    let (mut j, mut cur) = (lo, offset);
    while cur < end {
      if j >= list.recs {
        let shift = list.post_len as i128 - list.pre_len as i128;
        self.gap(cur, end, shift, out)?;
        break;
      }
      let rec = self.rec_at(j)?;
      let (start, n) = self.out_of(&rec);
      if cur < start {
        let stop = start.min(end);
        self.gap(cur, stop, rec.post as i128 - rec.pre as i128, out)?;
        cur = stop;
        continue;
      }
      let hit_end = start + n;
      let to = hit_end.min(end);
      if to > cur {
        let at = match self.dir {
          Dir::Forward => rec.ins_at,
          Dir::Inverse => rec.rem_at,
        };
        self.text_into(at + (cur - start), to - cur, out)?;
      }
      cur = to;
      if cur == hit_end {
        j += 1;
      }
    }
    Ok(())
  }
}

impl OriginalSource for EditLayer {
  fn read_into(&self, offset: u64, len: usize, out: &mut Vec<u8>) -> Result<(), String> {
    if len == 0 {
      return Ok(());
    }
    if offset as u128 + len as u128 > self.out_len() as u128 {
      return Err("read past layer end".to_string());
    }
    let at = out.len();
    let read = self.read_span(offset, len, out);
    if read.is_err() {
      out.truncate(at);
    }
    read
  }
}
/// Ends of the new carets of a command, in order, kept in memory or in a file of
/// 8-byte records once they pass `limit`.
pub struct Tape {
  limit: usize,
  ctx: Option<SpillCtx>,
  mem: Vec<u64>,
  file: Option<SpillBuilder>,
  count: u64,
}
/// What a `Tape` holds when it is done.
pub enum Tapes {
  Mem(Vec<u64>),
  File(Arc<SpillFile>, u64),
}

impl Tape {
  pub fn new(limit: usize, ctx: Option<SpillCtx>) -> Self {
    Tape {
      limit,
      ctx,
      mem: Vec::new(),
      file: None,
      count: 0,
    }
  }
  pub fn push(&mut self, at: u64) -> Result<(), String> {
    if self.file.is_none() && self.mem.len() >= self.limit {
      let ctx = self.ctx.as_ref().ok_or_else(crate::windowed::no_folder)?;
      let mut file = ctx.builder()?;
      self.flush_to(&mut file)?;
      self.file = Some(file);
    }
    self.mem.push(at);
    self.count += 1;
    if self.file.is_some() && self.mem.len() >= BLOCK / 8 {
      if let Some(mut file) = self.file.take() {
        self.flush_to(&mut file)?;
        self.file = Some(file);
      }
    }
    Ok(())
  }
  fn flush_to(&mut self, file: &mut SpillBuilder) -> Result<(), String> {
    let mut bytes = Vec::with_capacity(self.mem.len() * 8);
    for v in &self.mem {
      bytes.extend_from_slice(&v.to_le_bytes());
    }
    self.mem.clear();
    file.write_all(&bytes).map_err(|e| e.to_string())
  }
  pub fn finish(mut self) -> Result<Tapes, String> {
    match self.file.take() {
      None => Ok(Tapes::Mem(std::mem::take(&mut self.mem))),
      Some(mut file) => {
        self.flush_to(&mut file)?;
        Ok(Tapes::File(file.finish()?, self.count))
      }
    }
  }
}

impl Tapes {
  pub fn len(&self) -> u64 {
    match self {
      Tapes::Mem(v) => v.len() as u64,
      Tapes::File(_, n) => *n,
    }
  }
  /// `n` ends from index `from`.
  pub fn block(&self, from: u64, n: u64) -> Result<Vec<u64>, String> {
    let n = n.min(self.len().saturating_sub(from));
    match self {
      Tapes::Mem(v) => Ok(v[from as usize..(from + n) as usize].to_vec()),
      Tapes::File(file, _) => {
        let mut raw = Vec::with_capacity(n as usize * 8);
        file.read_into(from * 8, n as usize * 8, &mut raw)?;
        Ok(raw.chunks_exact(8).map(|c| word(c, 0)).collect())
      }
    }
  }
}
/// One side of a pass's line count: its break counter and the checkpoints placed
/// while a final `\r` waited for the frame's next byte (each is short of that `\r`
/// until the byte is known).
struct Frame {
  breaks: BreakCounter,
  waiting: Vec<usize>,
}

impl Frame {
  fn new() -> Self {
    Frame {
      breaks: BreakCounter::new(),
      waiting: Vec::new(),
    }
  }
}
/// Items of the held run a pass keeps in memory; older ones are written to a file
/// of the pass's own, so that a run of `\r` with a change between every two does
/// not take memory by its length.
const HELD_MEM: usize = 256;
/// Bytes of one held item in that file.
const HELD_BYTES: usize = 32;
/// What the pass holds back: the kept `\r` bytes that end the text so far, and the
/// deletions between them, until the next byte shows whether a `\n` follows.
#[derive(Clone, Copy)]
enum Held {
  /// `len` kept `\r` bytes from `pre` of the text before the change.
  Cr { pre: u64, len: u64 },
  /// A change with nothing inserted, its removed text already in the file; or a
  /// mark of a range with no change, with both lengths 0.
  Del {
    pre: u64,
    rem: u64,
    rem_at: u64,
    tag: bool,
  },
}
/// The held items in order: the newest in memory, the older ones in a file, read
/// back a block at a time when the run is settled.
struct HeldQueue {
  base: PathBuf,
  limit: usize,
  mem: Vec<Held>,
  writer: Option<File>,
  reader: Option<File>,
  path: Option<PathBuf>,
  /// Items in the file.
  spilled: u64,
  total: u64,
  /// Where, among all the items, the last run of `\r` is.
  last_cr: Option<u64>,
  /// Files made, for names.
  files: u64,
  /// Items handed out by `pop_front`, and the block being read.
  yielded: u64,
  block: Vec<Held>,
  at: usize,
}

impl HeldQueue {
  fn new(base: PathBuf, limit: usize) -> Self {
    HeldQueue {
      base,
      limit,
      mem: Vec::new(),
      writer: None,
      reader: None,
      path: None,
      spilled: 0,
      total: 0,
      last_cr: None,
      files: 0,
      yielded: 0,
      block: Vec::new(),
      at: 0,
    }
  }
  fn is_empty(&self) -> bool {
    self.total == 0
  }
  /// This queue, leaving an empty one in its place while it is settled.
  fn take(&mut self) -> HeldQueue {
    let fresh = HeldQueue::new(self.base.clone(), self.limit);
    std::mem::replace(self, fresh)
  }
  fn push(&mut self, item: Held) -> Result<(), String> {
    if matches!(item, Held::Cr { .. }) {
      self.last_cr = Some(self.total);
    }
    self.mem.push(item);
    self.total += 1;
    if self.mem.len() > self.limit {
      self.spill()?;
    }
    Ok(())
  }
  /// `len` kept `\r` bytes from `pre`, joined to the run before when they follow it.
  fn push_cr(&mut self, pre: u64, len: u64) -> Result<(), String> {
    if let Some(Held::Cr { pre: p, len: l }) = self.mem.last_mut() {
      if *p + *l == pre {
        *l += len;
        return Ok(());
      }
    }
    self.push(Held::Cr { pre, len })
  }
  /// Write the older half of the items in memory to the file.
  fn spill(&mut self) -> Result<(), String> {
    let n = (self.mem.len() - 1).min((self.limit / 2).max(1));
    if self.writer.is_none() {
      let mut name = self.base.file_name().unwrap_or_default().to_os_string();
      name.push(format!("-{}{FILE_SUFFIX}", self.files));
      self.files += 1;
      let path = self.base.with_file_name(name);
      let file = OpenOptions::new()
        .append(true)
        .create_new(true)
        .open(&path)
        .map_err(|e| e.to_string())?;
      self.path = Some(path);
      self.writer = Some(file);
    }
    let mut bytes = Vec::with_capacity(n * HELD_BYTES);
    for item in &self.mem[..n] {
      let (kind, tag, a, b, c) = match *item {
        Held::Cr { pre, len } => (0u8, 0u8, pre, len, 0),
        Held::Del {
          pre,
          rem,
          rem_at,
          tag,
        } => (1, u8::from(tag), pre, rem, rem_at),
      };
      bytes.extend_from_slice(&[kind, tag, 0, 0, 0, 0, 0, 0]);
      for v in [a, b, c] {
        bytes.extend_from_slice(&v.to_le_bytes());
      }
    }
    if let Some(file) = &mut self.writer {
      file.write_all(&bytes).map_err(|e| e.to_string())?;
    }
    self.mem.drain(..n);
    self.spilled += n as u64;
    Ok(())
  }
  /// The next item in order and its place among all of them.
  fn pop_front(&mut self) -> Result<Option<(u64, Held)>, String> {
    if self.yielded >= self.total {
      return Ok(None);
    }
    let idx = self.yielded;
    self.yielded += 1;
    if idx >= self.spilled {
      return Ok(Some((idx, self.mem[(idx - self.spilled) as usize])));
    }
    if self.at >= self.block.len() {
      let n = (self.spilled - idx).min(1024) as usize;
      let path = self
        .path
        .as_ref()
        .ok_or_else(|| "the held items are gone".to_string())?;
      let reader = match self.reader.take() {
        Some(reader) => reader,
        None => File::open(path).map_err(|e| e.to_string())?,
      };
      let mut raw = vec![0u8; n * HELD_BYTES];
      fill_at(&reader, idx * HELD_BYTES as u64, &mut raw)?;
      self.reader = Some(reader);
      self.block = raw
        .chunks_exact(HELD_BYTES)
        .map(|rec| {
          let (a, b, c) = (word(rec, 8), word(rec, 16), word(rec, 24));
          if rec[0] == 0 {
            Held::Cr { pre: a, len: b }
          } else {
            Held::Del {
              pre: a,
              rem: b,
              rem_at: c,
              tag: rec[1] != 0,
            }
          }
        })
        .collect();
      self.at = 0;
    }
    let item = self.block[self.at];
    self.at += 1;
    Ok(Some((idx, item)))
  }
}

impl Drop for HeldQueue {
  fn drop(&mut self) {
    // Close the handles first: Windows will not remove an open file.
    self.writer.take();
    self.reader.take();
    if let Some(path) = &self.path {
      let _ = fs::remove_file(path);
    }
  }
}
/// The change being streamed in.
struct Open {
  pre_from: u64,
  post_from: u64,
  ins_at: u64,
  ins_len: u64,
  rem_at: u64,
  rem_len: u64,
  tag: bool,
  resolved: bool,
  head: Vec<u8>,
}
/// A change as the pass emitted it, for the view that shows part of the text.
#[derive(Clone, Debug)]
pub struct Emitted {
  pub pre: u64,
  pub rem: u64,
  pub ins: u64,
  /// The inserted text when it fits `head_max`, else empty.
  pub head: Vec<u8>,
  /// A rewrite of a lone `\r` to the insert separator.
  pub rewrite: bool,
}
/// Edits a `Watch` makes room for at a time: they are held as the edits the view
/// gets, so the list grows by this much and is never copied to be converted.
const WATCH_BLOCK: usize = 1024;
/// The changes that touch the bytes `[lo, hi]` of the text before, as a pass finds
/// them, as the edits the view applies.
pub struct Watch {
  lo: u64,
  hi: u64,
  head_max: usize,
  /// Bytes the changes held may be charged, and what they are charged.
  budget: u64,
  held: u64,
  /// Changes inside `[lo, hi]`, ascending.
  pub edits: Vec<AppliedEdit>,
  /// The changes inside `[lo, hi]` were charged more than the budget: none are held.
  pub overflow: bool,
  /// A change inside `[lo, hi]` that is not text: the first one's error.
  pub failed: Option<String>,
  /// A change reaches over the edge of `[lo, hi]`.
  pub crossed: bool,
  /// Bytes the changes that end before `lo` add.
  pub shift_before: i64,
}

impl Watch {
  pub fn new(lo: u64, hi: u64, head_max: usize, budget: u64) -> Self {
    Watch {
      lo,
      hi,
      head_max,
      budget,
      held: 0,
      edits: Vec::new(),
      overflow: false,
      failed: None,
      crossed: false,
      shift_before: 0,
    }
  }
  pub(crate) fn note(&mut self, pre: u64, rem: u64, ins: u64, head: &[u8], rewrite: bool) {
    let end = pre + rem;
    if end < self.lo {
      self.shift_before += ins as i64 - rem as i64;
    } else if pre > self.hi {
    } else if pre >= self.lo && end <= self.hi {
      if self.overflow {
        return;
      }
      // The text of a long insertion is not kept.
      let kept: &[u8] = if ins as usize <= self.head_max {
        head
      } else {
        &[]
      };
      let cost = (std::mem::size_of::<Emitted>() + kept.len()) as u64;
      if self.held + cost > self.budget {
        self.overflow = true;
        self.edits = Vec::new();
        return;
      }
      self.held += cost;
      // After a change that is not text, the rest are only charged.
      if self.failed.is_some() {
        return;
      }
      let emitted = Emitted {
        pre,
        rem,
        ins,
        head: kept.to_vec(),
        rewrite,
      };
      match crate::windowed::applied_of(&emitted) {
        Ok(edit) => {
          if self.edits.len() == self.edits.capacity() {
            self.edits.reserve_exact(WATCH_BLOCK);
          }
          self.edits.push(edit);
        }
        Err(e) => {
          self.failed = Some(e);
          self.edits = Vec::new();
        }
      }
    } else {
      self.crossed = true;
    }
  }
}
/// What a pass made.
pub struct Built {
  /// The list, none when the pass changed nothing.
  pub list: Option<EditList>,
  pub cks: Arc<Vec<Ck>>,
  /// The change of the text as sections, as CodeMirror holds it.
  pub change: ChangeMap,
  pub tape: Option<Tapes>,
  pub watch: Option<Watch>,
}
/// Writes a list as a pass streams the text before the change in order: the text
/// kept between changes (`gap`) and each change (`begin_rec`, `ins`, `rem`,
/// `end_rec`, the inserted text first). A change emitted is final: the pass holds
/// back only what a following byte can still turn into a rewrite.
pub struct Builder<'a> {
  path: PathBuf,
  recs_path: PathBuf,
  file: Option<BufWriter<File>>,
  recs: Option<BufWriter<File>>,
  reader: File,
  text_end: u64,
  interval: u64,
  crlf: bool,
  junctions: bool,
  nrecs: u64,
  /// Where the next byte of the text before the change comes from.
  pre_pos: u64,
  cur_pre: u64,
  cur_post: u64,
  last_pre: u64,
  last_post: u64,
  pre: Frame,
  post: Frame,
  cks: Vec<Ck>,
  held: HeldQueue,
  open: Option<Open>,
  first: u64,
  tape: Option<Tape>,
  spans: Spans<'a>,
  watch: Option<Watch>,
  done: bool,
}

impl<'a> Builder<'a> {
  /// Start a list in `dir`. `junctions` makes it rewrite a lone `\r` a change
  /// would join to a `\n` to `insert_sep`; a list that only recomposes finished
  /// ones does not.
  pub fn create(
    dir: &Path,
    ctx: Option<&'a SpillCtx>,
    interval: u64,
    insert_sep: &str,
    junctions: bool,
  ) -> Result<Builder<'a>, String> {
    let crlf = match insert_sep {
      "\n" => false,
      "\r\n" => true,
      _ => return Err("invalid insert separator".to_string()),
    };
    fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    let nanos = SystemTime::now()
      .duration_since(UNIX_EPOCH)
      .map(|d| d.as_nanos())
      .unwrap_or(0);
    let stem = format!(
      "{FILE_PREFIX}{}-{}-{nanos}",
      std::process::id(),
      NEXT_FILE.fetch_add(1, Ordering::Relaxed)
    );
    let path = dir.join(format!("{stem}{FILE_SUFFIX}"));
    let recs_path = dir.join(format!("{stem}-recs{FILE_SUFFIX}"));
    let file = OpenOptions::new()
      .read(true)
      .write(true)
      .create_new(true)
      .open(&path)
      .map_err(|e| e.to_string())?;
    // Its own handle: a clone shares the writer's file position, which a
    // Windows positioned read moves.
    let reader = match File::open(&path) {
      Ok(reader) => reader,
      Err(e) => {
        drop(file);
        let _ = fs::remove_file(&path);
        return Err(e.to_string());
      }
    };
    let recs = match OpenOptions::new()
      .write(true)
      .create_new(true)
      .open(&recs_path)
    {
      Ok(recs) => recs,
      Err(e) => {
        drop(file);
        let _ = fs::remove_file(&path);
        return Err(e.to_string());
      }
    };
    let held_base = dir.join(format!("{stem}-held"));
    let mut builder = Builder {
      path,
      recs_path,
      file: Some(BufWriter::new(file)),
      recs: Some(BufWriter::new(recs)),
      reader,
      text_end: 0,
      interval: interval.max(1),
      crlf,
      junctions,
      nrecs: 0,
      pre_pos: 0,
      cur_pre: 0,
      cur_post: 0,
      last_pre: 0,
      last_post: 0,
      pre: Frame::new(),
      post: Frame::new(),
      cks: vec![Ck {
        pre: 0,
        pre_nl: 0,
        post: 0,
        post_nl: 0,
        rec: 0,
      }],
      held: HeldQueue::new(held_base, HELD_MEM),
      open: None,
      first: NO_OFFSET,
      tape: None,
      spans: Spans::new(ctx),
      watch: None,
      done: false,
    };
    builder.put(&[0u8; HEADER_BYTES as usize])?;
    Ok(builder)
  }
  /// Collect the new carets' ends of the changes begun with `tag`.
  pub fn with_tape(mut self, tape: Tape) -> Self {
    self.tape = Some(tape);
    self
  }
  /// Watch the bytes `[lo, hi]`.
  pub fn with_watch(mut self, watch: Watch) -> Self {
    self.watch = Some(watch);
    self
  }
  fn put(&mut self, bytes: &[u8]) -> Result<(), String> {
    let file = self
      .file
      .as_mut()
      .ok_or_else(|| "the list is finished".to_string())?;
    file.write_all(bytes).map_err(|e| e.to_string())?;
    self.text_end += bytes.len() as u64;
    Ok(())
  }
  /// `n` copies of `byte` into the texts.
  fn put_fill(&mut self, byte: u8, n: u64) -> Result<(), String> {
    let block = [byte; 4096];
    let mut left = n;
    while left > 0 {
      let take = left.min(block.len() as u64) as usize;
      self.put(&block[..take])?;
      left -= take as u64;
    }
    Ok(())
  }
  /// Feed `bytes` to the counter of one frame; the first of them settles a `\r`
  /// that ended the frame before.
  fn feed(&mut self, pre: bool, bytes: &[u8]) {
    let Some(&first) = bytes.first() else {
      return;
    };
    let frame = if pre { &mut self.pre } else { &mut self.post };
    if frame.breaks.pending_cr() && first != b'\n' {
      for &at in &frame.waiting {
        if pre {
          self.cks[at].pre_nl += 1;
        } else {
          self.cks[at].post_nl += 1;
        }
      }
    }
    frame.waiting.clear();
    frame.breaks.feed(bytes);
  }
  /// Feed one byte value `n` times to a frame.
  fn feed_fill(&mut self, pre: bool, byte: u8, n: u64) {
    let block = [byte; 4096];
    let mut left = n;
    while left > 0 {
      let take = left.min(block.len() as u64) as usize;
      self.feed(pre, &block[..take]);
      left -= take as u64;
    }
  }
  fn place(&mut self) {
    let at = self.cks.len();
    self.cks.push(Ck {
      pre: self.cur_pre,
      pre_nl: self.pre.breaks.count(),
      post: self.cur_post,
      post_nl: self.post.breaks.count(),
      rec: self.nrecs,
    });
    if self.pre.breaks.pending_cr() {
      self.pre.waiting.push(at);
    }
    if self.post.breaks.pending_cr() {
      self.post.waiting.push(at);
    }
    self.last_pre = self.cur_pre;
    self.last_post = self.cur_post;
  }
  /// Bytes either frame may still advance before a checkpoint is due.
  fn room(&self) -> u64 {
    let used = (self.cur_pre - self.last_pre).max(self.cur_post - self.last_post);
    debug_assert!(
      used < self.interval,
      "a checkpoint is due and was not placed"
    );
    self.interval - used
  }
  fn due(&self) -> bool {
    (self.cur_pre - self.last_pre).max(self.cur_post - self.last_post) >= self.interval
  }
  /// The same bytes in both frames, with a checkpoint wherever one is due.
  fn plain(&mut self, mut bytes: &[u8]) {
    while !bytes.is_empty() {
      if self.due() {
        self.place();
      }
      let take = self.room().min(bytes.len() as u64) as usize;
      self.feed(true, &bytes[..take]);
      self.feed(false, &bytes[..take]);
      self.cur_pre += take as u64;
      self.cur_post += take as u64;
      bytes = &bytes[take..];
    }
  }
  /// `n` kept `\r` bytes that nothing rewrites now, in both frames.
  fn plain_cr(&mut self, n: u64) {
    let mut left = n;
    while left > 0 {
      if self.due() {
        self.place();
      }
      let take = self.room().min(left);
      self.feed_fill(true, b'\r', take);
      self.feed_fill(false, b'\r', take);
      self.cur_pre += take;
      self.cur_post += take;
      left -= take;
    }
  }
  /// `bytes` of one frame only (text a change inserts or removes), with a
  /// checkpoint wherever one is due, inside a long text too.
  fn advance(&mut self, pre: bool, mut bytes: &[u8]) {
    while !bytes.is_empty() {
      if self.due() {
        self.place();
      }
      let take = self.room().min(bytes.len() as u64) as usize;
      self.feed(pre, &bytes[..take]);
      if pre {
        self.cur_pre += take as u64;
      } else {
        self.cur_post += take as u64;
      }
      bytes = &bytes[take..];
    }
  }
  /// `n` bytes of `byte` in one frame, as `advance` does.
  fn advance_fill(&mut self, pre: bool, byte: u8, n: u64) {
    let mut left = n;
    while left > 0 {
      if self.due() {
        self.place();
      }
      let take = self.room().min(left);
      self.feed_fill(pre, byte, take);
      if pre {
        self.cur_pre += take;
      } else {
        self.cur_post += take;
      }
      left -= take;
    }
  }
  /// Write a record of what the pass has fed so far.
  fn write_rec(&mut self, rec: Rec, rewrite: bool, head: &[u8]) -> Result<(), String> {
    let mut raw = Vec::with_capacity(RECORD_BYTES as usize);
    rec.encode(&mut raw);
    self
      .recs
      .as_mut()
      .ok_or_else(|| "the list is finished".to_string())?
      .write_all(&raw)
      .map_err(|e| e.to_string())?;
    self.nrecs += 1;
    if self.first == NO_OFFSET {
      self.first = rec.pre;
    }
    self.spans.push(rec.pre, rec.pre + rec.rem, rec.ins)?;
    if let Some(watch) = &mut self.watch {
      watch.note(rec.pre, rec.rem, rec.ins, head, rewrite);
    }
    Ok(())
  }
  /// A kept run of text from the text before the change, in blocks, `first` for
  /// the block that opens it. Text after a change that a `\n` starts joins a kept
  /// `\r` before it (see the module doc).
  pub fn gap(&mut self, bytes: &[u8], first: bool) -> Result<(), String> {
    if bytes.is_empty() {
      return Ok(());
    }
    let start = self.pre_pos;
    self.pre_pos += bytes.len() as u64;
    if !self.junctions {
      self.plain(bytes);
      return Ok(());
    }
    if !self.held.is_empty() {
      if first && bytes[0] == b'\n' {
        self.junction()?;
      } else if bytes[0] != b'\r' {
        self.flush_held()?;
      }
    }
    let tail = bytes.iter().rev().take_while(|&&b| b == b'\r').count();
    let body = bytes.len() - tail;
    if body > 0 {
      self.flush_held()?;
      self.plain(&bytes[..body]);
    }
    if tail > 0 {
      let pre = start + body as u64;
      self.held.push_cr(pre, tail as u64)?;
    }
    Ok(())
  }
  /// Begin a change at the current place of the text before it. `tag` asks for
  /// the end of its inserted text in the tape.
  pub fn begin_rec(&mut self, tag: bool) {
    let mut open = Open {
      pre_from: self.pre_pos,
      post_from: 0,
      ins_at: self.text_end,
      ins_len: 0,
      rem_at: NO_OFFSET,
      rem_len: 0,
      tag,
      resolved: false,
      head: Vec::new(),
    };
    if self.held.is_empty() {
      if self.due() {
        self.place();
      }
      open.post_from = self.cur_post;
      open.resolved = true;
    }
    self.open = Some(open);
  }
  /// Inserted text of the open change, in blocks, before any removed text.
  pub fn ins(&mut self, bytes: &[u8]) -> Result<(), String> {
    let Some(&first) = bytes.first() else {
      return Ok(());
    };
    if !self.open.as_ref().is_some_and(|o| o.resolved) {
      if !self.held.is_empty() {
        if self.junctions && first == b'\n' {
          self.junction()?;
        } else {
          self.flush_held()?;
        }
      }
      // The rewrites above wrote their texts first.
      let (post, at) = (self.cur_post, self.text_end);
      if let Some(open) = &mut self.open {
        open.post_from = post;
        open.ins_at = at;
        open.resolved = true;
      }
    }
    self.put(bytes)?;
    self.advance(false, bytes);
    if let Some(open) = &mut self.open {
      open.ins_len += bytes.len() as u64;
      let room = (self.watch.as_ref().map_or(0, |w| w.head_max)).saturating_sub(open.head.len());
      open.head.extend_from_slice(&bytes[..bytes.len().min(room)]);
    }
    Ok(())
  }
  /// Removed text of the open change, in blocks.
  pub fn rem(&mut self, bytes: &[u8]) -> Result<(), String> {
    if bytes.is_empty() {
      return Ok(());
    }
    let at = self.text_end;
    self.put(bytes)?;
    let resolved = match &mut self.open {
      Some(open) => {
        if open.rem_at == NO_OFFSET {
          open.rem_at = at;
        }
        open.rem_len += bytes.len() as u64;
        open.resolved
      }
      None => return Err("no change is open".to_string()),
    };
    if resolved {
      self.advance(true, bytes);
    }
    Ok(())
  }
  /// Close the open change.
  pub fn end_rec(&mut self) -> Result<(), String> {
    let open = self
      .open
      .take()
      .ok_or_else(|| "no change is open".to_string())?;
    self.pre_pos += open.rem_len;
    if !open.resolved {
      self.held.push(Held::Del {
        pre: open.pre_from,
        rem: open.rem_len,
        rem_at: open.rem_at,
        tag: open.tag,
      })?;
      return Ok(());
    }
    if open.rem_len > 0 || open.ins_len > 0 {
      let rem_at = if open.rem_at == NO_OFFSET {
        open.ins_at + open.ins_len
      } else {
        open.rem_at
      };
      let rec = Rec {
        pre: open.pre_from,
        post: open.post_from,
        rem: open.rem_len,
        ins: open.ins_len,
        rem_at,
        ins_at: open.ins_at,
      };
      self.write_rec(rec, false, &open.head)?;
    }
    if open.tag {
      let at = self.cur_post;
      if let Some(tape) = &mut self.tape {
        tape.push(at)?;
      }
    }
    Ok(())
  }
  /// Read back a removed text of a change the pass held.
  fn read_back(
    &mut self,
    at: u64,
    len: u64,
    f: &mut dyn FnMut(&mut Self, &[u8]),
  ) -> Result<(), String> {
    if let Some(file) = self.file.as_mut() {
      file.flush().map_err(|e| e.to_string())?;
    }
    let mut done = 0u64;
    while done < len {
      let take = (len - done).min(BLOCK as u64) as usize;
      let mut buf = vec![0u8; take];
      fill_at(&self.reader, at + done, &mut buf)?;
      f(self, &buf);
      done += take as u64;
    }
    Ok(())
  }
  /// Emit a held deletion.
  fn emit_del(&mut self, pre: u64, rem: u64, rem_at: u64, tag: bool) -> Result<(), String> {
    if rem > 0 {
      let rec = Rec {
        pre: self.cur_pre,
        post: self.cur_post,
        rem,
        ins: 0,
        rem_at,
        ins_at: rem_at,
      };
      debug_assert_eq!(rec.pre, pre);
      self.read_back(rem_at, rem, &mut |b, bytes| {
        b.advance(true, bytes);
      })?;
      self.write_rec(rec, false, &[])?;
    }
    if tag {
      let at = self.cur_post;
      if let Some(tape) = &mut self.tape {
        tape.push(at)?;
      }
    }
    Ok(())
  }
  /// The held bytes are not rewritten.
  fn flush_held(&mut self) -> Result<(), String> {
    let mut items = self.held.take();
    while let Some((_, item)) = items.pop_front()? {
      match item {
        Held::Cr { len, .. } => self.plain_cr(len),
        Held::Del {
          pre,
          rem,
          rem_at,
          tag,
        } => self.emit_del(pre, rem, rem_at, tag)?,
      }
    }
    Ok(())
  }
  /// A rewrite record of `len` kept `\r` bytes: `\r\n` for the one, `\n` for each
  /// of a run.
  fn rewrite(&mut self, len: u64) -> Result<(), String> {
    let (rem, ins) = if self.crlf { (1, 2) } else { (len, len) };
    let ins_at = self.text_end;
    if self.crlf {
      self.put(b"\r\n")?;
    } else {
      self.put_fill(b'\n', len)?;
    }
    let rem_at = self.text_end;
    self.put_fill(b'\r', rem)?;
    let rec = Rec {
      pre: self.cur_pre,
      post: self.cur_post,
      rem,
      ins,
      rem_at,
      ins_at,
    };
    self.advance_fill(true, b'\r', rem);
    if self.crlf {
      self.advance(false, b"\r\n");
    } else {
      self.advance_fill(false, b'\n', ins);
    }
    let head: Vec<u8> = if self.crlf {
      b"\r\n".to_vec()
    } else {
      vec![b'\n'; len.min(4096) as usize]
    };
    self.write_rec(rec, true, &head)
  }
  /// The held bytes end directly before a `\n`: rewrite the last `\r` (for `\n`,
  /// the whole run) to the insert separator.
  fn junction(&mut self) -> Result<(), String> {
    let mut items = self.held.take();
    let last = items.last_cr;
    while let Some((k, item)) = items.pop_front()? {
      match item {
        Held::Cr { len, .. } => {
          if !self.crlf {
            self.rewrite(len)?;
          } else if Some(k) == last {
            self.plain_cr(len - 1);
            self.rewrite(1)?;
          } else {
            self.plain_cr(len);
          }
        }
        Held::Del {
          pre,
          rem,
          rem_at,
          tag,
        } => self.emit_del(pre, rem, rem_at, tag)?,
      }
    }
    Ok(())
  }
  /// Seal the list. `pre_len` is the length of the text the pass was given and
  /// must match what was fed in. A pass that changed nothing has no list, unless
  /// `keep_empty` asks for one.
  pub fn finish(mut self, pre_len: u64, keep_empty: bool) -> Result<Built, String> {
    self.flush_held()?;
    if self.open.is_some() {
      return Err("a change is open".to_string());
    }
    if self.cur_pre != pre_len {
      return Err("pass did not cover the content".to_string());
    }
    // A `\r` that ends a frame ends the text, so it is a break.
    for (pre, frame) in [(true, &self.pre), (false, &self.post)] {
      if frame.breaks.pending_cr() {
        for &at in &frame.waiting {
          if pre {
            self.cks[at].pre_nl += 1;
          } else {
            self.cks[at].post_nl += 1;
          }
        }
      }
    }
    let pre_newlines = self.pre.breaks.finish();
    let post_newlines = self.post.breaks.finish();
    let change = std::mem::replace(&mut self.spans, Spans::new(None)).finish(pre_len)?;
    let tape = match self.tape.take() {
      Some(tape) => Some(tape.finish()?),
      None => None,
    };
    let watch = self.watch.take();
    let cks = Arc::new(std::mem::take(&mut self.cks));
    if self.nrecs == 0 && !keep_empty {
      return Ok(Built {
        list: None,
        cks,
        change,
        tape,
        watch,
      });
    }
    let rec_start = self.text_end;
    let mut recs = self
      .recs
      .take()
      .ok_or_else(|| "the list is finished".to_string())?;
    recs.flush().map_err(|e| e.to_string())?;
    drop(recs);
    let mut out = self
      .file
      .take()
      .ok_or_else(|| "the list is finished".to_string())?;
    let mut src = File::open(&self.recs_path).map_err(|e| e.to_string())?;
    let mut buf = vec![0u8; BLOCK];
    loop {
      let n = src.read(&mut buf).map_err(|e| e.to_string())?;
      if n == 0 {
        break;
      }
      out.write_all(&buf[..n]).map_err(|e| e.to_string())?;
    }
    let ck_start = rec_start + self.nrecs * RECORD_BYTES;
    let mut raw = Vec::with_capacity(cks.len() * CHECKPOINT_BYTES as usize);
    for ck in cks.iter() {
      ck.encode(&mut raw);
    }
    out.write_all(&raw).map_err(|e| e.to_string())?;
    let mut file = out.into_inner().map_err(|e| e.to_string())?;
    let mut header = Vec::with_capacity(HEADER_BYTES as usize);
    header.extend_from_slice(MAGIC);
    for v in [
      self.nrecs,
      rec_start,
      ck_start,
      cks.len() as u64,
      pre_len,
      self.cur_post,
      pre_newlines,
      post_newlines,
      self.first,
    ] {
      header.extend_from_slice(&v.to_le_bytes());
    }
    header.resize(HEADER_BYTES as usize, 0);
    file.seek(SeekFrom::Start(0)).map_err(|e| e.to_string())?;
    file.write_all(&header).map_err(|e| e.to_string())?;
    file.flush().map_err(|e| e.to_string())?;
    drop(file);
    let _ = fs::remove_file(&self.recs_path);
    self.done = true;
    Ok(Built {
      list: Some(EditList {
        path: self.path.clone(),
        recs: self.nrecs,
        rec_start,
        ck_start,
        ck_count: cks.len() as u64,
        pre_len,
        post_len: self.cur_post,
        pre_newlines,
        post_newlines,
        first: self.first,
      }),
      cks,
      change,
      tape,
      watch,
    })
  }
}

impl Drop for Builder<'_> {
  fn drop(&mut self) {
    // Close the handles first: Windows will not remove an open file.
    self.file.take();
    self.recs.take();
    let _ = fs::remove_file(&self.recs_path);
    if !self.done {
      let _ = fs::remove_file(&self.path);
    }
  }
}
/// A cursor over the records of a list.
struct Cursor<'a> {
  list: &'a EditList,
  next: u64,
  batch: Vec<Rec>,
  from: u64,
}

impl<'a> Cursor<'a> {
  fn new(list: &'a EditList) -> Self {
    Cursor {
      list,
      next: 0,
      batch: Vec::new(),
      from: 0,
    }
  }
  fn peek(&mut self) -> Result<Option<Rec>, String> {
    if self.next >= self.list.recs {
      return Ok(None);
    }
    if self.next < self.from || self.next >= self.from + self.batch.len() as u64 {
      self.from = self.next;
      self.batch = self.list.batch(self.next, BATCH)?;
    }
    Ok(self.batch.get((self.next - self.from) as usize).copied())
  }
  fn advance(&mut self) {
    self.next += 1;
  }
  /// Go to record `i`; the batch held stays when it holds it.
  fn seek(&mut self, i: u64) {
    self.next = i;
  }
}
/// The texts of a list, read a block at a time for texts that follow one another.
struct Texts<'a> {
  list: &'a EditList,
  from: u64,
  buf: Vec<u8>,
}

impl<'a> Texts<'a> {
  fn new(list: &'a EditList) -> Self {
    Texts {
      list,
      from: 0,
      buf: Vec::new(),
    }
  }
  /// `[at, at + len)` of the texts to `f`, a block at a time.
  fn stream(
    &mut self,
    at: u64,
    len: u64,
    f: &mut dyn FnMut(&[u8]) -> Result<(), String>,
  ) -> Result<(), String> {
    if len >= BLOCK as u64 {
      let mut block = Vec::new();
      let mut done = 0;
      while done < len {
        let take = (len - done).min(BLOCK as u64);
        block.clear();
        self.list.text(at + done, take, &mut block)?;
        f(&block)?;
        done += take;
      }
      return Ok(());
    }
    if at < self.from || at + len > self.from + self.buf.len() as u64 {
      let end = (at + BLOCK as u64).min(self.list.rec_start).max(at + len);
      self.buf.clear();
      self.list.text(at, end - at, &mut self.buf)?;
      self.from = at;
    }
    let from = (at - self.from) as usize;
    f(&self.buf[from..from + len as usize])
  }
}
/// Stream `[from, to)` of the middle text (what `old` makes and `new` changes) to
/// `f` in blocks.
fn stream_mid(
  mid: &mut dyn FnMut(u64, u64) -> Result<Vec<u8>, String>,
  from: u64,
  to: u64,
  f: &mut dyn FnMut(&[u8]) -> Result<(), String>,
) -> Result<(), String> {
  let mut at = from;
  while at < to {
    let stop = (at + BLOCK as u64).min(to);
    f(&mid(at, stop)?)?;
    at = stop;
  }
  Ok(())
}
/// Feed `builder` the change that `old` then `new` make of the text before `old`:
/// one change for every run of changes that touch or overlap in the text between
/// them. `mid(a, b)` reads that text, which is what `old` made. The builder
/// must not make junction rewrites: both lists already have theirs.
pub fn compose(
  old: &EditList,
  new: &EditList,
  mid: &mut dyn FnMut(u64, u64) -> Result<Vec<u8>, String>,
  builder: &mut Builder,
) -> Result<(), String> {
  if old.post_len != new.pre_len {
    return Err("lists do not follow".to_string());
  }
  let (mut oc, mut nc) = (Cursor::new(old), Cursor::new(new));
  let (mut old_texts, mut new_texts) = (Texts::new(old), Texts::new(new));
  let mut at = 0u64;
  loop {
    let (o, n) = (oc.peek()?, nc.peek()?);
    let start = match (o, n) {
      (None, None) => break,
      (Some(o), None) => o.post,
      (None, Some(n)) => n.pre,
      (Some(o), Some(n)) => o.post.min(n.pre),
    };
    let mut first = true;
    stream_mid(mid, at, start, &mut |bytes| {
      builder.gap(bytes, first)?;
      first = false;
      Ok(())
    })?;
    // The run of changes that touch.
    let (oa, na) = (oc.next, nc.next);
    let mut end = start;
    loop {
      if let Some(o) = oc.peek()? {
        if o.post <= end {
          end = end.max(o.post + o.ins);
          oc.advance();
          continue;
        }
      }
      if let Some(n) = nc.peek()? {
        if n.pre <= end {
          end = end.max(n.pre + n.rem);
          nc.advance();
          continue;
        }
      }
      break;
    }
    let (ob, nb) = (oc.next, nc.next);
    builder.begin_rec(false);
    // The text after: what `new` leaves of the middle text, with what it inserts.
    let mut x = start;
    nc.seek(na);
    while nc.next < nb {
      let Some(r) = nc.peek()? else {
        break;
      };
      stream_mid(mid, x, r.pre, &mut |bytes| builder.ins(bytes))?;
      new_texts.stream(r.ins_at, r.ins, &mut |bytes| builder.ins(bytes))?;
      x = r.pre + r.rem;
      nc.advance();
    }
    stream_mid(mid, x, end, &mut |bytes| builder.ins(bytes))?;
    // The text before: what `old` removed, with what it kept.
    let mut y = start;
    oc.seek(oa);
    while oc.next < ob {
      let Some(r) = oc.peek()? else {
        break;
      };
      stream_mid(mid, y, r.post, &mut |bytes| builder.rem(bytes))?;
      old_texts.stream(r.rem_at, r.rem, &mut |bytes| builder.rem(bytes))?;
      y = r.post + r.ins;
      oc.advance();
    }
    stream_mid(mid, y, end, &mut |bytes| builder.rem(bytes))?;
    builder.end_rec()?;
    at = end;
  }
  let mut first = true;
  stream_mid(mid, at, old.post_len, &mut |bytes| {
    builder.gap(bytes, first)?;
    first = false;
    Ok(())
  })?;
  Ok(())
}

#[cfg(test)]
pub mod watching {
  use super::Watch;
  /// What a change a watch is told of is: in the window `[100, 1000]`, text or not
  /// text, or over the edge.
  #[derive(Clone, Copy, Debug)]
  pub enum Seen {
    Good,
    Bad,
    Cross,
  }
  /// A watch told of `seen` in turn; its budget takes three good changes.
  pub fn watched(seen: &[Seen]) -> Watch {
    let mut watch = Watch::new(100, 1000, 16, 200);
    for item in seen {
      match item {
        Seen::Good => watch.note(110, 0, 1, b"a", false),
        Seen::Bad => watch.note(120, 0, 1, &[0xff], false),
        Seen::Cross => watch.note(990, 20, 0, b"", false),
      }
    }
    watch
  }
}
#[cfg(test)]
mod tests {
  use super::*;
  use crate::piece_table::PieceTable;
  use crate::replace_layer::{self, Src};
  use tempfile::tempdir;
  /// The markers of `bytes` and its checkpoints every `interval` bytes.
  fn index_of(bytes: &[u8], interval: u64) -> (u64, Vec<(u64, u64)>) {
    let mut cks = vec![(0, 0)];
    let mut counter = BreakCounter::new();
    let mut next = interval;
    for (i, &b) in bytes.iter().enumerate() {
      if i as u64 == next {
        cks.push((next, counter.count_before_next(b)));
        next += interval;
      }
      counter.step(b);
    }
    (counter.finish(), cks)
  }
  /// A table over a file holding `bytes`.
  fn table_of(dir: &Path, bytes: &[u8], interval: u64) -> Table {
    let path = dir.join(format!(
      "in-{}.txt",
      NEXT_FILE.fetch_add(1, Ordering::Relaxed)
    ));
    fs::write(&path, bytes).unwrap();
    let (newlines, cks) = index_of(bytes, interval);
    PieceTable::new(crate::piece_table::OriginalIndex::new(
      Src::File(File::open(&path).unwrap()),
      bytes.len() as u64,
      newlines,
      cks,
    ))
  }
  /// Offsets at which each line of `flat` starts, by the line rule.
  fn starts(flat: &[u8]) -> Vec<u64> {
    let mut starts = vec![0u64];
    for i in 0..flat.len() {
      if flat[i] == b'\n' || (flat[i] == b'\r' && flat.get(i + 1) != Some(&b'\n')) {
        starts.push(i as u64 + 1);
      }
    }
    starts
  }
  /// What a run does, as a flat model: every range replaced by `text` (its breaks
  /// already written with `sep`), then each kept `\r` that a change left directly
  /// before a `\n` rewritten to `sep` (with `\n`, the run of `\r` before it too).
  /// Returns the text and the end of each range's inserted text in it.
  fn model(pre: &[u8], ranges: &[(u64, u64)], text: &[u8], sep: &str) -> (Vec<u8>, Vec<u64>) {
    // The text after as bytes with where each came from: a kept byte's place in
    // `pre`, or none.
    let mut post: Vec<(u8, Option<u64>)> = Vec::new();
    let mut ends: Vec<usize> = Vec::new();
    let mut at = 0u64;
    for &(from, to) in ranges {
      for q in at..from {
        post.push((pre[q as usize], Some(q)));
      }
      post.extend(text.iter().map(|&b| (b, None)));
      ends.push(post.len());
      at = to;
    }
    for q in at..pre.len() as u64 {
      post.push((pre[q as usize], Some(q)));
    }
    let mut as_cr_lf = vec![false; post.len()];
    let mut rewrite = vec![false; post.len()];
    for i in 0..post.len().saturating_sub(1) {
      let (a, b) = (post[i], post[i + 1]);
      let joins = a.0 == b'\r'
        && a.1.is_some()
        && b.0 == b'\n'
        && !matches!((a.1, b.1), (Some(p), Some(q)) if q == p + 1);
      if joins {
        rewrite[i] = true;
        if sep == "\n" {
          let mut j = i;
          as_cr_lf[j] = true;
          while j > 0 && post[j - 1].0 == b'\r' {
            j -= 1;
            as_cr_lf[j] = true;
          }
        }
      }
    }
    let mut out = Vec::new();
    let mut moved = vec![0usize; post.len() + 1];
    for (i, &(b, _)) in post.iter().enumerate() {
      moved[i] = out.len();
      if sep == "\n" && as_cr_lf[i] {
        out.push(b'\n');
      } else if sep == "\r\n" && rewrite[i] {
        out.extend_from_slice(b"\r\n");
      } else {
        out.push(b);
      }
    }
    moved[post.len()] = out.len();
    (out, ends.iter().map(|&e| moved[e] as u64).collect())
  }
  /// Drive a builder as a run does.
  fn build(
    table: &Table,
    ranges: &[(u64, u64)],
    text: &[u8],
    sep: &str,
    interval: u64,
    chunk: u64,
    dir: &Path,
  ) -> Built {
    let mut b = Builder::create(dir, None, interval, sep, true)
      .unwrap()
      .with_tape(Tape::new(1 << 20, None));
    let len = table.len();
    let mut at = 0u64;
    let blocks = |from: u64, to: u64, f: &mut dyn FnMut(&[u8], bool)| {
      let (mut x, mut first) = (from, true);
      while x < to {
        let stop = (x + chunk).min(to);
        f(&table.read(x, stop).unwrap(), first);
        first = false;
        x = stop;
      }
    };
    for &(from, to) in ranges {
      blocks(at, from, &mut |bytes, first| b.gap(bytes, first).unwrap());
      b.begin_rec(true);
      b.ins(text).unwrap();
      let mut rem = Vec::new();
      blocks(from, to, &mut |bytes, _| rem.push(bytes.to_vec()));
      for bytes in rem {
        b.rem(&bytes).unwrap();
      }
      b.end_rec().unwrap();
      at = to;
    }
    blocks(at, len, &mut |bytes, first| b.gap(bytes, first).unwrap());
    b.finish(len, false).unwrap()
  }
  struct Lcg(u64);
  impl Lcg {
    fn next(&mut self, n: u64) -> u64 {
      self.0 = self
        .0
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
      (self.0 >> 33) % n
    }
  }
  /// A random text of the tokens `a`, `\r`, `\n` and `\r\n`, and the offsets a
  /// range may start or end at (not inside a `\r\n`).
  fn random_text(rng: &mut Lcg, tokens: u64) -> (Vec<u8>, Vec<u64>) {
    let mut bytes = Vec::new();
    let mut legal = vec![0u64];
    for _ in 0..tokens {
      match rng.next(4) {
        0 => bytes.push(b'a'),
        1 => bytes.push(b'\r'),
        2 => bytes.push(b'\n'),
        _ => bytes.extend_from_slice(b"\r\n"),
      }
      if bytes.ends_with(b"\r\n") && bytes.len() >= 2 && bytes[bytes.len() - 2] == b'\r' {
        // A `\r\n` token: the offset between its bytes is not legal. A `\r` token
        // followed by an `\n` token reads as one pair, so it is not legal either;
        // the model takes the text as bytes.
      }
      legal.push(bytes.len() as u64);
    }
    // No offset between a `\r` and the `\n` after it.
    legal.retain(|&at| {
      !(at > 0
        && at < bytes.len() as u64
        && bytes[at as usize - 1] == b'\r'
        && bytes[at as usize] == b'\n')
    });
    legal.dedup();
    (bytes, legal)
  }
  fn random_ranges(rng: &mut Lcg, legal: &[u64], most: u64) -> Vec<(u64, u64)> {
    let n = rng.next(most + 1);
    let mut picks: Vec<u64> = (0..n * 2)
      .map(|_| legal[rng.next(legal.len() as u64) as usize])
      .collect();
    picks.sort_unstable();
    let mut out = Vec::new();
    for pair in picks.chunks(2) {
      if let [a, b] = pair {
        out.push((*a, *b));
      }
    }
    out
  }
  /// The text of a table, and the table through the inverse of `list`.
  fn read_all(table: &Table, what: &str) -> Vec<u8> {
    table
      .read(0, table.len())
      .unwrap_or_else(|e| panic!("{what}: {e}"))
  }
  fn check_lines(table: &Table, flat: &[u8], what: &str) {
    let starts = starts(flat);
    let lines = if flat.is_empty() {
      0
    } else {
      starts.len() as u64
    };
    assert_eq!(table.line_count(), lines, "{what}: line count");
    for (i, &start) in starts.iter().enumerate() {
      if flat.is_empty() {
        break;
      }
      assert_eq!(
        table.line_to_offset(i as u64).unwrap(),
        start,
        "{what}: line {i}"
      );
    }
    for offset in 0..=flat.len() as u64 {
      if flat.is_empty() {
        break;
      }
      // An offset inside a `\r\n` belongs to the line of its `\r`.
      let want = starts.partition_point(|&s| s <= offset) as u64 - 1;
      assert_eq!(
        table.offset_to_line(offset).unwrap(),
        want,
        "{what}: offset {offset}"
      );
    }
  }
  #[test]
  fn a_run_over_random_text_is_the_flat_model_in_both_layers_and_in_its_line_index() {
    let mut rng = Lcg(7);
    let texts: [&[u8]; 6] = [b"", b"x", b"\n", b"x\ny", b"\nx", b"\n\nxy"];
    let dir = tempdir().unwrap();
    for case in 0..1500 {
      let tokens = rng.next(7);
      let (pre, legal) = random_text(&mut rng, tokens);
      let ranges = random_ranges(&mut rng, &legal, 3);
      let interval = 1 + rng.next(6);
      let chunk = 1 + rng.next(5);
      for sep in ["\n", "\r\n"] {
        for raw in texts {
          let text: Vec<u8> = String::from_utf8(raw.to_vec())
            .unwrap()
            .replace('\n', sep)
            .into_bytes();
          let what = format!("case {case} {pre:?} {ranges:?} {text:?} {sep:?} interval {interval}");
          let (post, ends) = model(&pre, &ranges, &text, sep);
          let table = table_of(dir.path(), &pre, interval);
          let built = build(&table, &ranges, &text, sep, interval, chunk, dir.path());
          let tape = built.tape.as_ref().unwrap();
          assert_eq!(tape.block(0, 1 << 20).unwrap(), ends, "{what}: carets");
          let changed =
            ranges.iter().any(|&(a, b)| a != b) || !text.is_empty() && !ranges.is_empty();
          if built.list.is_none() {
            assert!(!changed && post == pre, "{what}: no list but a change");
            continue;
          }
          let list = Arc::new(built.list.unwrap());
          assert_eq!(
            (list.pre_len(), list.post_len()),
            (pre.len() as u64, post.len() as u64),
            "{what}"
          );
          assert!(
            list.ck_count() <= ck_max(list.pre_len(), list.post_len(), interval),
            "{what}: checkpoints"
          );
          let forward =
            replace_layer::stack_edits(1, Dir::Forward, table, list.clone(), built.cks.clone());
          assert_eq!(
            read_all(&forward, &format!("{what} fwd")),
            post,
            "{what}: the forward layer"
          );
          check_lines(&forward, &post, &what);
          let back =
            replace_layer::stack_edits(2, Dir::Inverse, forward, list.clone(), built.cks.clone());
          assert_eq!(
            read_all(&back, &format!("{what} inv")),
            pre,
            "{what}: the inverse layer"
          );
          check_lines(&back, &pre, &what);
          // The step's change spans the two lengths.
          let sections = built.change.sections().unwrap();
          let old: u64 = sections.iter().map(|&(len, _)| len).sum();
          let new: u64 = sections
            .iter()
            .map(|&(len, ins)| if ins < 0 { len } else { ins as u64 })
            .sum();
          assert_eq!(
            (old, new),
            (pre.len() as u64, post.len() as u64),
            "{what}: change"
          );
        }
      }
    }
  }
  /// The offsets a range may start or end at in `bytes`: not inside a `\r\n`.
  fn legal_in(bytes: &[u8]) -> Vec<u64> {
    (0..=bytes.len() as u64)
      .filter(|&at| {
        !(at > 0
          && (at as usize) < bytes.len()
          && bytes[at as usize - 1] == b'\r'
          && bytes[at as usize] == b'\n')
      })
      .collect()
  }
  #[test]
  fn the_list_of_two_runs_composed_is_one_list_of_both_in_both_layers() {
    let mut rng = Lcg(11);
    let dir = tempdir().unwrap();
    let texts: [&[u8]; 4] = [b"", b"x", b"\n", b"x\ny"];
    for case in 0..800 {
      let tokens = rng.next(7);
      let (pre, legal) = random_text(&mut rng, tokens);
      let first = random_ranges(&mut rng, &legal, 3);
      let sep = if rng.next(2) == 0 { "\n" } else { "\r\n" };
      let one = String::from_utf8(texts[rng.next(4) as usize].to_vec())
        .unwrap()
        .replace('\n', sep)
        .into_bytes();
      let two = String::from_utf8(texts[rng.next(4) as usize].to_vec())
        .unwrap()
        .replace('\n', sep)
        .into_bytes();
      let interval = 1 + rng.next(6);
      let what =
        format!("case {case} {pre:?} {first:?} {one:?} {two:?} {sep:?} interval {interval}");
      let table = table_of(dir.path(), &pre, interval);
      let built = build(&table, &first, &one, sep, interval, 3, dir.path());
      let Some(list) = built.list else {
        continue;
      };
      let list = Arc::new(list);
      let (post1, _) = model(&pre, &first, &one, sep);
      let forward = replace_layer::stack_edits(1, Dir::Forward, table, list.clone(), built.cks);
      let ranges = random_ranges(&mut rng, &legal_in(&post1), 3);
      let second = build(&forward, &ranges, &two, sep, interval, 3, dir.path());
      let Some(second_list) = second.list else {
        continue;
      };
      let second_list = Arc::new(second_list);
      let (post2, _) = model(&post1, &ranges, &two, sep);
      let mut composed = Builder::create(dir.path(), None, interval, sep, false).unwrap();
      compose(
        &list,
        &second_list,
        &mut |a, b| forward.read(a, b),
        &mut composed,
      )
      .unwrap();
      let made = composed.finish(pre.len() as u64, true).unwrap();
      let joined = Arc::new(made.list.unwrap());
      let base = table_of(dir.path(), &pre, interval);
      let top = replace_layer::stack_edits(3, Dir::Forward, base, joined.clone(), made.cks.clone());
      assert_eq!(read_all(&top, &what), post2, "{what}: the composed list");
      check_lines(&top, &post2, &what);
      assert!(
        joined.ck_count() <= ck_max(joined.pre_len(), joined.post_len(), interval),
        "{what}"
      );
      let back = replace_layer::stack_edits(4, Dir::Inverse, top, joined, made.cks);
      assert_eq!(read_all(&back, &what), pre, "{what}: its inverse");
    }
  }
  #[test]
  fn a_list_goes_with_its_last_holder_and_an_abandoned_pass_leaves_nothing() {
    let dir = tempdir().unwrap();
    let table = table_of(dir.path(), b"abc\ndef", 4);
    let before = fs::read_dir(dir.path()).unwrap().count();
    let built = build(&table, &[(1, 2)], b"X", "\n", 4, 3, dir.path());
    let list = Arc::new(built.list.unwrap());
    assert_eq!(
      fs::read_dir(dir.path()).unwrap().count(),
      before + 1,
      "one file"
    );
    let path = list.path().to_path_buf();
    let second = list.clone();
    drop(list);
    assert!(path.exists(), "a second holder keeps it alive");
    drop(second);
    assert!(!path.exists());
    // A pass dropped before it finished takes its files with it, even after
    // it held a change back.
    let mut b = Builder::create(dir.path(), None, 4, "\n", true).unwrap();
    b.gap(b"a\r", true).unwrap();
    b.begin_rec(false);
    b.rem(b"x").unwrap();
    b.end_rec().unwrap();
    assert!(fs::read_dir(dir.path()).unwrap().count() > before);
    drop(b);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), before);
    // A pass that changed nothing has no list.
    let none = build(&table, &[(2, 2)], b"", "\n", 4, 3, dir.path());
    assert!(none.list.is_none());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), before);
  }
  #[test]
  fn the_checkpoints_of_a_list_are_read_from_its_file_and_bounded() {
    let dir = tempdir().unwrap();
    let pre: Vec<u8> = (0..400)
      .map(|i| if i % 9 == 8 { b'\n' } else { b'a' })
      .collect();
    let table = table_of(dir.path(), &pre, 16);
    let built = build(
      &table,
      &[(5, 7), (200, 200)],
      b"xyz\r\nw",
      "\r\n",
      16,
      50,
      dir.path(),
    );
    let list = built.list.unwrap();
    let held = built.cks;
    assert_eq!(list.ck_count(), held.len() as u64);
    assert_eq!(*list.load_cks().unwrap(), *held);
    assert!(held.len() as u64 <= ck_max(list.pre_len(), list.post_len(), 16));
    assert!(held.len() > 4);
    // Ascending in both frames and in records.
    for pair in held.windows(2) {
      assert!(pair[0].pre <= pair[1].pre && pair[0].post <= pair[1].post);
      assert!(pair[0].rec <= pair[1].rec);
    }
  }

  /// A pass over `ranges` with the carets and the changes of a command kept in
  /// files past a block, as `run_core` makes one.
  fn build_bounded(
    table: &Table,
    ranges: &[(u64, u64)],
    text: &[u8],
    sep: &str,
    dir: &Path,
    ctx: &SpillCtx,
  ) -> Built {
    let mut b = Builder::create(dir, Some(ctx), 4096, sep, true)
      .unwrap()
      .with_tape(Tape::new(256, Some(ctx.clone())));
    let len = table.len();
    let mut at = 0u64;
    let chunk = 512u64;
    let feed = |from: u64, to: u64, f: &mut dyn FnMut(&[u8], bool)| {
      let (mut x, mut first) = (from, true);
      while x < to {
        let stop = (x + chunk).min(to);
        f(&table.read(x, stop).unwrap(), first);
        first = false;
        x = stop;
      }
    };
    for &(from, to) in ranges {
      feed(at, from, &mut |bytes, first| b.gap(bytes, first).unwrap());
      b.begin_rec(true);
      b.ins(text).unwrap();
      let mut blocks = Vec::new();
      feed(from, to, &mut |bytes, _| blocks.push(bytes.to_vec()));
      for bytes in blocks {
        b.rem(&bytes).unwrap();
      }
      b.end_rec().unwrap();
      at = to;
    }
    feed(at, len, &mut |bytes, first| b.gap(bytes, first).unwrap());
    b.finish(len, false).unwrap()
  }
  /// A text of `a`, then `n` lone `\r` with a byte between each pair, then a `\n`
  /// and the ranges a command has in it: `0` deletes each byte between, `1` has a
  /// caret between every two `\r` and deletes the byte before the `\n`, `2` has a
  /// caret between every two `\r` typing a break.
  fn one_run_of_cr(n: u64, shape: u8) -> (Vec<u8>, Vec<(u64, u64)>, &'static [u8]) {
    let mut pre = b"a".to_vec();
    let mut ranges = Vec::new();
    match shape {
      0 => {
        for i in 0..n {
          pre.extend_from_slice(b"\rx");
          ranges.push((2 + 2 * i, 3 + 2 * i));
        }
        pre.push(b'\n');
        (pre, ranges, b"")
      }
      _ => {
        pre.extend(std::iter::repeat_n(b'\r', n as usize));
        for i in 1..n {
          ranges.push((1 + i, 1 + i));
        }
        if shape == 1 {
          pre.push(b'x');
          ranges.push((1 + n, 2 + n));
        }
        pre.push(b'\n');
        (pre, ranges, if shape == 1 { b"" } else { b"\n" })
      }
    }
  }
  /// The most memory a pass holds over what it started with, and whether it made
  /// exactly the text and the carets of the flat model.
  fn pass_over_one_run(n: u64, shape: u8, sep: &str) -> i64 {
    let dir = tempdir().unwrap();
    let ctx = SpillCtx {
      dir: dir.path().join("spill"),
      min: 64 * 1024,
      interval: 4096,
      chunk: 4096,
    };
    let (pre, ranges, raw) = one_run_of_cr(n, shape);
    let text: Vec<u8> = String::from_utf8(raw.to_vec())
      .unwrap()
      .replace('\n', sep)
      .into_bytes();
    let table = table_of(dir.path(), &pre, 4096);
    let before = crate::test_alloc::live();
    crate::test_alloc::reset_peak();
    let built = build_bounded(&table, &ranges, &text, sep, dir.path(), &ctx);
    let peak = crate::test_alloc::peak() - before;
    // No file is left that the pass made but the list.
    let held_files = fs::read_dir(dir.path())
      .unwrap()
      .flatten()
      .filter(|e| e.file_name().to_string_lossy().contains("-held"))
      .count();
    assert_eq!(held_files, 0, "the held items' file went with the pass");
    let (post, ends) = model(&pre, &ranges, &text, sep);
    let list = Arc::new(
      built
        .list
        .unwrap_or_else(|| panic!("a list: shape {shape} {sep:?} n {n} text {text:?}")),
    );
    let carets = built.tape.unwrap().block(0, ranges.len() as u64).unwrap();
    assert_eq!(carets, ends, "shape {shape} {sep:?}: carets");
    let layer = replace_layer::stack_edits(1, Dir::Forward, table, list, built.cks);
    assert_eq!(
      layer.read(0, layer.len()).unwrap(),
      post,
      "shape {shape} {sep:?} n {n}: the text"
    );
    assert_eq!(layer.line_count(), starts(&post).len() as u64);
    peak
  }
  #[test]
  fn a_run_of_lone_cr_with_a_change_between_every_pair_is_rewritten_in_bounded_memory() {
    for sep in ["\n", "\r\n"] {
      for shape in [0u8, 1, 2] {
        let small = pass_over_one_run(10_000, shape, sep);
        let large = pass_over_one_run(40_000, shape, sep);
        assert!(
          large <= small + 128 * 1024,
          "shape {shape} {sep:?}: {large} bytes against {small}"
        );
        assert!(large < 1024 * 1024, "shape {shape} {sep:?}: {large}");
      }
    }
  }
  /// Every step between neighbouring checkpoints, from the start to the end, is at
  /// most `interval` bytes in both frames.
  fn assert_segments(cks: &[Ck], pre_len: u64, post_len: u64, interval: u64, what: &str) {
    let mut last = (0u64, 0u64);
    for ck in cks
      .iter()
      .skip(1)
      .map(|c| (c.pre, c.post))
      .chain([(pre_len, post_len)])
    {
      assert!(
        ck.0 - last.0 <= interval && ck.1 - last.1 <= interval,
        "{what}: a segment of {} and {} bytes after ({}, {})",
        ck.0 - last.0,
        ck.1 - last.1,
        last.0,
        last.1
      );
      last = ck;
    }
  }
  /// The pass over `a`, `n` lone `\r`, and then `xb` or `x\n`, deleting the `x`:
  /// the run is held, then rewritten (before the `\n`) or let go (before the `b`).
  /// Returns the peaks of the pass, of line lookups over the layer, and of a join
  /// with a second change in the middle of the run, and the checkpoints the list
  /// holds.
  fn one_long_run(n: u64, rewritten: bool, sep: &str, check_text: bool) -> ([i64; 3], u64) {
    const INTERVAL: u64 = 4096;
    let dir = tempdir().unwrap();
    let ctx = SpillCtx {
      dir: dir.path().join("spill"),
      min: 64 * 1024,
      interval: INTERVAL,
      chunk: 4096,
    };
    let mut pre = b"a".to_vec();
    pre.extend(std::iter::repeat_n(b'\r', n as usize));
    pre.extend_from_slice(if rewritten { b"x\n" } else { b"xb" });
    let ranges = [(1 + n, 2 + n)];
    let what = format!("n {n} rewritten {rewritten} {sep:?}");
    let table = table_of(dir.path(), &pre, INTERVAL);
    let mut peaks = [0i64; 3];
    let mut measure = |slot: usize, f: &mut dyn FnMut()| {
      let before = crate::test_alloc::live();
      crate::test_alloc::reset_peak();
      f();
      peaks[slot] = crate::test_alloc::peak() - before;
    };
    let mut built = None;
    measure(0, &mut || {
      built = Some(build_bounded(&table, &ranges, b"", sep, dir.path(), &ctx));
    });
    let built = built.unwrap();
    let list = Arc::new(built.list.unwrap());
    let (pre_len, post_len) = (list.pre_len(), list.post_len());
    assert!(
      list.ck_count() <= ck_max(pre_len, post_len, INTERVAL),
      "{what}"
    );
    assert_segments(&built.cks, pre_len, post_len, INTERVAL, &what);
    let forward =
      replace_layer::stack_edits(1, Dir::Forward, table, list.clone(), built.cks.clone());
    let lines = forward.line_count();
    measure(1, &mut || {
      assert_eq!(
        forward.line_to_offset(lines / 2).unwrap(),
        lines / 2 + 1,
        "{what}: {lines} lines"
      );
      assert_eq!(forward.line_to_offset(1).unwrap(), 2);
      assert_eq!(forward.offset_to_line(n / 2 + 5).unwrap(), n / 2 + 4);
    });
    if check_text {
      let (post, _) = model(&pre, &ranges, b"", sep);
      assert_eq!(
        forward.read(0, forward.len()).unwrap(),
        post,
        "{what}: the text"
      );
      assert_eq!(post_len, post.len() as u64, "{what}");
      let crlf = post.windows(2).any(|w| w == b"\r\n");
      assert_eq!(crlf, rewritten && sep == "\r\n", "{what}: the rewrite");
      assert_eq!(post.contains(&b'\r'), !(rewritten && sep == "\n"), "{what}");
    }
    // A second change in the middle of the run, joined to the first.
    let mid = 1 + n / 2;
    let second = build_bounded(&forward, &[(mid, mid)], b"z", sep, dir.path(), &ctx);
    let second_list = Arc::new(second.list.unwrap());
    measure(2, &mut || {
      let mut joined = Builder::create(dir.path(), None, INTERVAL, sep, false).unwrap();
      compose(
        &list,
        &second_list,
        &mut |a, b| forward.read(a, b),
        &mut joined,
      )
      .unwrap();
      let made = joined.finish(list.pre_len(), true).unwrap();
      let composed = made.list.unwrap();
      assert!(
        composed.ck_count() <= ck_max(composed.pre_len(), composed.post_len(), INTERVAL),
        "{what}: joined"
      );
      assert_segments(
        &made.cks,
        composed.pre_len(),
        composed.post_len(),
        INTERVAL,
        &what,
      );
    });
    (peaks, ck_max(pre_len, post_len, INTERVAL))
  }
  #[test]
  fn a_multi_mebibyte_run_of_lone_cr_has_checkpoints_inside_it_held_then_rewritten_or_not() {
    // A run that is short, whose segments are checked first.
    for sep in ["\n", "\r\n"] {
      for rewritten in [true, false] {
        one_long_run(32 << 10, rewritten, sep, true);
      }
    }
    for sep in ["\n", "\r\n"] {
      for rewritten in [true, false] {
        let (small, small_cks) = one_long_run(2 << 20, rewritten, sep, true);
        let (large, large_cks) = one_long_run(8 << 20, rewritten, sep, false);
        // What follows the length is the checkpoints a list and a layer hold.
        let slack = 64 * 1024 + 200 * (large_cks - small_cks) as i64;
        for (slot, what) in ["pass", "line lookups", "join"].iter().enumerate() {
          assert!(
            large[slot] <= small[slot] + slack,
            "{what} {sep:?} rewritten {rewritten}: {} against {}",
            large[slot],
            small[slot]
          );
          assert!(large[slot] < 2 * 1024 * 1024, "{what}: {}", large[slot]);
        }
      }
    }
  }
  #[test]
  fn a_change_that_is_not_text_is_kept_apart_from_the_edge_and_the_budget() {
    use super::watching::{
      watched, Seen,
      Seen::{Bad, Cross, Good},
    };
    // (what the watch is told, crossed, overflow, an error held)
    let cases: [(&[Seen], bool, bool, bool); 7] = [
      (&[Bad, Cross], true, false, true),
      (&[Cross, Bad], true, false, true),
      (&[Good, Good, Good, Good, Bad], false, true, false),
      (&[Bad, Good, Good, Good, Good], false, true, true),
      (&[Bad], false, false, true),
      (&[Bad, Bad], false, false, true),
      (&[Good, Good, Good], false, false, false),
    ];
    for (seen, crossed, overflow, failed) in cases {
      let watch = watched(seen);
      let what = format!("{seen:?}");
      assert_eq!(watch.crossed, crossed, "{what}: crossed");
      assert_eq!(watch.overflow, overflow, "{what}: overflow");
      assert_eq!(watch.failed.is_some(), failed, "{what}: failed");
      if overflow || failed {
        assert!(watch.edits.is_empty(), "{what}: edits");
      }
    }
  }
  #[test]
  fn the_held_items_are_kept_in_order_with_the_newest_in_memory_and_the_rest_in_a_file() {
    let dir = tempdir().unwrap();
    let mut queue = HeldQueue::new(dir.path().join("held"), 16);
    let mut want = Vec::new();
    for i in 0..1000u64 {
      if i % 3 == 0 {
        queue
          .push(Held::Del {
            pre: i,
            rem: i + 1,
            rem_at: i + 2,
            tag: i % 2 == 0,
          })
          .unwrap();
        want.push((i, 1u8));
      } else {
        queue.push_cr(i * 10, 1).unwrap();
        want.push((i * 10, 0u8));
      }
      assert!(queue.mem.len() <= 17, "{}", queue.mem.len());
    }
    assert!(queue.spilled > 900);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    assert_eq!(queue.last_cr, Some(998));
    let mut got = Vec::new();
    while let Some((k, item)) = queue.pop_front().unwrap() {
      assert_eq!(k as usize, got.len());
      got.push(match item {
        Held::Del { pre, .. } => (pre, 1u8),
        Held::Cr { pre, .. } => (pre, 0u8),
      });
    }
    assert_eq!(got, want);
    drop(queue);
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
  }
}
