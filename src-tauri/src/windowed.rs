// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
//! Session-based windowed editing commands on top of the byte-coordinate piece
//! table. A `windowed_open` streams the file once to build a sparse line
//! checkpoint index and validate its UTF-8, then keeps a `PieceTable<File>` alive
//! in managed state under an incrementing session id. The frontend reads sliding
//! line windows
//! (`windowed_read`), applies batched global-coordinate edits (`windowed_apply`),
//! streams the result back to disk (`windowed_save`), and releases the session
//! (`windowed_close`). Byte coordinates and split-style line counting match the
//! piece table and `large_file`.

use crate::clipboard_store::{self, ClipOutcome, ClipWriter, PinReader, SystemText, Written};
use crate::convert::{self, ConvertStore, EncodeWriter, Encoder, TmpFile};
use crate::edit_list::{self, Builder as ListBuilder, Built, Ck as EditCk, EditList, Tape, Watch};
use crate::large_file::preview_at;
use crate::line_rule::BreakCounter;
use crate::note_store::{CheckpointIndex, LINE_RULE};
use crate::piece_table::{OriginalIndex, OriginalSource, PieceTable};
use crate::range_edit::{Fingerprint, FINGERPRINT_MISMATCH};
use crate::replace_layer::{self, Builder, ChangeList, Dir, Src, Table};
use crate::sel_set::{self, Found, Layout, SelRange, SelSet};
use crate::spill::{self, SpillBuilder, SpillCtx, SpillFile, SpillRef};
use crate::step_map::{ChangeBuilder, ChangeMap};
use crate::windowed_scan::{scan_backward, scan_forward, Event, Flow, ScanStop};
use serde::{Deserialize, Serialize};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager, State};
/// One-pass scan / streaming-copy buffer (1 MiB): the same size the range-edit
/// path uses, keeping syscall overhead low without holding much of the file.
pub(crate) const SCAN_BUF: usize = 1024 * 1024;
/// Byte distance between sparse line-index checkpoints (1 MiB). Bounds the
/// forward scan any single original-buffer newline query costs, and sets the
/// checkpoint memory to `16 * ceil(file_len / CHECKPOINT_INTERVAL)` bytes — for a
/// 240 MB file, ~240 entries (< 4 KiB), versus ~40 MB for a dense per-line index.
/// 1 MiB matches `SCAN_BUF`, so a checkpoint segment is at most one scan buffer.
pub(crate) const CHECKPOINT_INTERVAL: u64 = 1024 * 1024;
/// Protocol error string returned when a file is not valid UTF-8. The frontend
/// keys its "can't open" message off this exact value, not off prose.
pub(crate) const NOT_UTF8: &str = "not-utf8";
/// Prefix of the error of a read of a clip that the system failed. The frontend
/// tells it from a write failure by this prefix, not by prose.
pub(crate) const CLIP_READ: &str = "clip-read: ";
/// `e`, a failed read of a clip, with the `CLIP_READ` prefix.
pub(crate) fn clip_read_error(e: &std::io::Error) -> String {
  format!("{CLIP_READ}{e}")
}
/// Protocol error string returned by every command whose session id is not (or is
/// no longer) live. A single constant so the frontend can match one value.
const UNKNOWN_SESSION: &str = "unknown-session";
/// Bytes a search or replace-all pass reads per chunk (256 KiB), the same as the
/// viewer's search. The session lock is held for one chunk at a time.
pub(crate) const SCAN_CHUNK: usize = 256 * 1024;
/// Protocol error strings returned when there is nothing left to undo / redo. The
/// frontend keys silent no-ops off these exact values.
const NOTHING_TO_UNDO: &str = "nothing-to-undo";
const NOTHING_TO_REDO: &str = "nothing-to-redo";
/// A replace-all token the session does not hold.
const UNKNOWN_TOKEN: &str = "unknown-token";
/// Protocol error string returned by `windowed_open` / `windowed_reopen` for a
/// file at or above `LARGE_EDIT_MAX`. A single constant so the frontend can key
/// its "too large to edit" message off one exact value.
const TOO_LARGE: &str = "too-large";
/// Ceiling above which windowed editing is refused (512 MiB), enforced here as
/// an invariant rather than only as a disabled button. The frontend carries its
/// own copy of this same threshold as `LARGE_EDIT_MAX` in
/// `documentWindow.svelte.ts`; the two values must be kept in agreement. Do not
/// change this without updating that one.
pub(crate) const LARGE_EDIT_MAX: u64 = 512 * 1024 * 1024;
/// Per-region size (4 KiB) for the sampled digest `windowed_reopen`'s fast path
/// checks alongside the fingerprint (see `sample_digest`). At the 512 MiB
/// ceiling there are ~512 checkpoints, so ~512 regions of this size is ~2 MiB
/// total — well under a full-file hash, and the whole point of the fast path.
const SAMPLE_BLOCK: u64 = 4096;
/// FNV-1a 64-bit, implemented inline rather than reaching for
/// `std::collections::hash_map::DefaultHasher`: `DefaultHasher`'s docs
/// explicitly do not guarantee its output is stable across Rust versions or
/// even between runs of the same program. This digest is persisted to disk
/// across app runs (it rides along with a session's fingerprint), so a
/// `DefaultHasher`-based digest could silently stop matching after nothing
/// more than a toolchain upgrade — every restore would fall back to a full
/// rescan with no visible cause. FNV-1a is a fixed algorithm, not a language
/// feature, so its output is stable forever; the whole implementation is the
/// five lines below.
struct Fnv1a(u64);

impl Fnv1a {
  const OFFSET_BASIS: u64 = 0xcbf29ce484222325;
  const PRIME: u64 = 0x100000001b3;

  fn new() -> Self {
    Fnv1a(Self::OFFSET_BASIS)
  }

  fn write(&mut self, bytes: &[u8]) {
    for &b in bytes {
      self.0 ^= b as u64;
      self.0 = self.0.wrapping_mul(Self::PRIME);
    }
  }

  fn write_u64(&mut self, n: u64) {
    self.write(&n.to_le_bytes());
  }
}
/// Compute the sampled digest `windowed_reopen`'s fast path requires to match
/// (alongside the fingerprint) before trusting a persisted `CheckpointIndex`
/// verbatim. Hashes a small fixed set of regions rather than the whole file:
/// the file's last `SAMPLE_BLOCK` bytes, plus one `SAMPLE_BLOCK` region at
/// each checkpoint offset (which already includes offset 0, so "the first
/// block" falls out of that for free). Sampling exactly the checkpoint
/// offsets is the point: those are the positions whose correctness the fast
/// path is trusting when it skips the scan. Each region's own `(offset, len)`
/// is hashed along with its bytes, so a change that shifts content between
/// regions cannot land on the same digest by coincidence. Region starts are
/// deduplicated before hashing so overlap (a small file, or a checkpoint that
/// lands inside the last block) never changes what gets hashed between calls.
///
/// This is deliberately not a full-file hash — reading a bounded few MB
/// instead of the whole file is the reason `windowed_reopen`'s fast path
/// exists. A same-size edit that avoids every sampled region entirely (and
/// also preserves mtime) is invisible to this digest; see
/// `reopen_cannot_detect_content_change_outside_every_sampled_region` for that
/// residual, deliberately narrow limit.
fn sample_digest(path: &Path, total_bytes: u64, checkpoints: &[(u64, u64)]) -> Result<u64, String> {
  let mut starts: Vec<u64> = checkpoints.iter().map(|&(o, _)| o).collect();
  if total_bytes > 0 {
    starts.push(total_bytes.saturating_sub(SAMPLE_BLOCK));
  }
  starts.sort_unstable();
  starts.dedup();

  let mut file = File::open(path).map_err(|e| e.to_string())?;
  let mut hasher = Fnv1a::new();
  let mut buf = vec![0u8; SAMPLE_BLOCK as usize];
  for start in starts {
    if start >= total_bytes {
      continue;
    }
    let len = SAMPLE_BLOCK.min(total_bytes - start) as usize;
    file
      .seek(SeekFrom::Start(start))
      .map_err(|e| e.to_string())?;
    file
      .read_exact(&mut buf[..len])
      .map_err(|e| e.to_string())?;
    hasher.write_u64(start);
    hasher.write_u64(len as u64);
    hasher.write(&buf[..len]);
  }
  Ok(hasher.0)
}
/// Maximum number of undo groups kept per session; the oldest is dropped once the
/// stack grows past it.
// ponytail: the journal is bounded by group count, not bytes. Removed content past
// `SPILL_MIN` sits in a spill file on disk, so a group costs memory only for what
// is below it; switch to a byte budget on disk if the files ever pile up.
const UNDO_LIMIT: usize = 512;
/// Layers a table may be stacked on. Whatever would put another over them first
/// streams the text into one file, so a read never walks more of them.
pub(crate) const LAYER_LIMIT: usize = 8;
/// Bytes read per step when a cascade looks backwards for the start of a run of
/// `\r`.
const CASCADE_READ: u64 = 64 * 1024;
/// One reversible replace in global byte coordinates: replace `[start, end)` with
/// `text`. Stored inverses undo a forward apply; applied in the frame current when
/// each is reached (see `Session::apply` / `apply_inverse_group`).
struct InverseEdit {
  start: u64,
  end: u64,
  removed: Removed,
  /// Copied from the forward edit: an offset at `start` stays put when the
  /// frontend maps it through this edit.
  keep_start: bool,
  /// For a run of break bytes rewritten in place: the byte the range holds
  /// once this edit is applied, with `removed` empty. The run itself is never
  /// copied into the journal.
  fill: Option<u8>,
}
/// The content an inverse edit puts back: a string, or a run of a spill file
/// when it was longer than the spill threshold.
enum Removed {
  Inline(String),
  Spill(SpillRef),
}

impl Removed {
  fn len(&self) -> u64 {
    match self {
      Removed::Inline(text) => text.len() as u64,
      Removed::Spill(run) => run.len,
    }
  }
  fn is_spill(&self) -> bool {
    matches!(self, Removed::Spill(_))
  }
}
/// The content under `[start, end)` of `table`, for the journal.
fn take_removed(
  table: &Table,
  start: u64,
  end: u64,
  spill: Option<&SpillCtx>,
) -> Result<Removed, String> {
  if let Some(ctx) = spill {
    if end - start > ctx.min {
      return spill::spill_range(table, start, end, ctx).map(Removed::Spill);
    }
  }
  let bytes = table.read(start, end)?;
  String::from_utf8(bytes)
    .map(Removed::Inline)
    .map_err(|_| NOT_UTF8.to_string())
}
/// One replace of `[start, end)` by a run of a spill file (`Session::replace_with_spill`).
struct SpillSwap {
  start: u64,
  end: u64,
  inserted: SpillRef,
  /// The rewrite of the lone `\r` just before `start`, if the new content opens
  /// on a `\n`.
  pre: Option<Edit>,
  /// The content under `[start, end)`, when the caller has taken it already.
  removed: Option<Removed>,
}
/// The inverse edits of one coalesced undo step, in the order the forward edits
/// were applied. Undone by reverse-order sequential application, which walks the
/// document back through each intermediate state in its own coordinate frame.
type EditGroup = Vec<InverseEdit>;
/// A replace-all in the journal: only its change list, never a file handle or an
/// older piece table (a save can overwrite the file such a table reads).
/// `layer_id` names the forward layer this entry installed while that layer may
/// still be the table's top, unedited layer, so undoing it can simply take the
/// layer off.
struct ReplaceEntry {
  list: Arc<ChangeList>,
  layer_id: Option<u64>,
  /// Where the first hit starts, taken while the pass found it.
  first_offset: u64,
}
/// A change at many ranges in the journal: only its edit list. `layer_id` names
/// the forward layer of the list while it may still be the table's top, unedited
/// layer, as for a replace-all.
struct RunEntry {
  list: Arc<EditList>,
  layer_id: Option<u64>,
  /// Where the first change starts, taken while the pass built the list.
  first_offset: u64,
}
/// One undo step: a coalesced group of typing edits, or a replace-all. A typing
/// edit never coalesces into a replace-all.
enum JournalEntry {
  Edits(EditGroup),
  Replace(ReplaceEntry),
  Run(RunEntry),
}
/// A selection of the editor, as the journal records it: the two ends and
/// whether the range is undirectional.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq, Eq)]
pub struct StepSel {
  pub anchor: Pos,
  pub head: Pos,
  #[serde(default)]
  pub undirectional: bool,
}
/// A selection the journal holds: the set the session had, in byte offsets of
/// the text it is valid in, and the main range as the editor gave it, which
/// stands in for the main range of the set once the set is used. A set mapped
/// through a step holds no such range.
#[derive(Clone, Debug)]
struct HeldSet {
  set: SelSet,
  main_sel: Option<StepSel>,
}
/// What the command being run tells the journal about the step it opens or joins:
/// the selection held before it, and how it joins the step before it.
#[derive(Clone, Debug, Default)]
struct Pending {
  start: Option<StepSel>,
  /// Part of an input composition after its first change: joins the step before
  /// it even when that one holds a selection after it.
  compose: bool,
  /// Typed text that enters as one replacement with the delete before it.
  fuse: bool,
}
/// A journal entry with the content states around it: undoing it returns the
/// session to `before`, redoing it to `after`. Coalesced typing moves `after`.
///
/// `sel_start` is, on the undo stack, the selection held before the step's first
/// change, and, on the redo stack, the one a redo installs. `sel_after` is the
/// first selection held after the step's last change, set by `note_selection`: a
/// step that has one takes no later change. Both are sets. `change` is the
/// step's change of the text, of an `Edits` entry that records a selection.
struct Step {
  entry: JournalEntry,
  before: u64,
  after: u64,
  sel_start: Option<HeldSet>,
  sel_after: Option<HeldSet>,
  change: Option<ChangeMap>,
}

impl Step {
  /// A step that records no selection.
  fn plain(entry: JournalEntry, before: u64, after: u64) -> Self {
    Step {
      entry,
      before,
      after,
      sel_start: None,
      sel_after: None,
      change: None,
    }
  }
}
/// A live editing session: the piece table over the file, the path it was opened
/// from (updated on save-as), the file's fingerprint at open / last save, the
/// checkpoint index that produced the table's `OriginalIndex` plus the sampled
/// digest computed against it (kept alongside so the frontend can read them
/// back out for persistence — see `windowed_index`), and the global-coordinate
/// undo/redo journal.
///
/// `index`, `digest` and `fingerprint` always describe the file at `path` (what
/// `windowed_index` returns and a snapshot persists), whatever layers the table
/// is stacked on.
struct Session {
  table: Table,
  /// Declared right after `table`: the file the table reads is deleted only once
  /// the table has let go of it.
  conv: Option<Converted>,
  path: PathBuf,
  fingerprint: Fingerprint,
  index: CheckpointIndex,
  digest: u64,
  /// Undo entries, oldest first; each undoes one coalesced edit step or one
  /// replace-all.
  undo_stack: Vec<Step>,
  /// Redo entries, populated by undo and cleared by any fresh apply.
  redo_stack: Vec<Step>,
  /// Bumped by every change of the content: apply, undo, redo, replace-all and
  /// the save that retargets the session. A scan records it when it starts and
  /// checks it at every chunk.
  generation: u64,
  /// Id of the content state the session is in. Every change that is not an
  /// undo or redo takes a fresh id, so an id names one content for good.
  state_id: u64,
  /// The `state_id` that was last written to disk (or opened).
  saved_state_id: u64,
  /// The next unused state id.
  next_state_id: u64,
  /// Set by a save: the next edit opens an undo step of its own, so undoing it
  /// can land exactly on the saved state.
  seal_group: bool,
  /// True while a replace-all pass runs. The commands that read or change the
  /// session wait for it to clear (see `WindowedState::lock_idle`).
  busy: bool,
  /// Set around a journaled command, for the step its change opens or joins.
  pending: Option<Pending>,
  /// The change a pass has built for the step its change opens or joins, in place
  /// of the one made from the edits.
  pending_change: Option<ChangeMap>,
  /// The selection: valid for the current text at every moment the lock is free.
  sel: SelSet,
  /// Bumped by every write of `sel`; a pass that read it checks it before it
  /// installs.
  sel_generation: u64,
  /// The mapping of `sel` through the last change of the text, when the command
  /// that made it has to finish it with the lock released.
  remap: Option<Remap>,
  /// Change lists of replace-alls (done, undone or redone) whose offsets the
  /// frontend may still map, by token, with the direction of the change that
  /// produced the token. Holding the `Arc` keeps the list and its file alive
  /// after the journal and the layers have dropped theirs.
  replace_tokens: HashMap<u64, (Arc<ChangeList>, Dir)>,
  next_token: u64,
}

impl Session {
  fn new(
    table: Table,
    path: PathBuf,
    fingerprint: Fingerprint,
    index: CheckpointIndex,
    digest: u64,
  ) -> Self {
    Session {
      table,
      conv: None,
      path,
      fingerprint,
      index,
      digest,
      undo_stack: Vec::new(),
      redo_stack: Vec::new(),
      generation: 0,
      state_id: 0,
      saved_state_id: 0,
      next_state_id: 1,
      seal_group: false,
      busy: false,
      pending: None,
      pending_change: None,
      sel: SelSet::caret(Layout::STANDARD),
      sel_generation: 0,
      remap: None,
      replace_tokens: HashMap::new(),
      next_token: 1,
    }
  }
  /// Register a change list under a fresh token, mapping offsets in `dir`.
  fn register_token(&mut self, list: Arc<ChangeList>, dir: Dir) -> u64 {
    let token = self.next_token;
    self.next_token += 1;
    self.replace_tokens.insert(token, (list, dir));
    token
  }
  /// Map `offsets` through the replace-all behind `token`.
  fn map_replace(&self, token: u64, offsets: &[u64]) -> Result<Vec<u64>, String> {
    let (list, dir) = self
      .replace_tokens
      .get(&token)
      .ok_or_else(|| UNKNOWN_TOKEN.to_string())?;
    offsets.iter().map(|&o| list.map_offset(*dir, o)).collect()
  }
  /// Whether the content equals what was last saved.
  fn clean(&self) -> bool {
    self.state_id == self.saved_state_id
  }
  /// Take the selection out for its own mapping, leaving one caret at 0, which is
  /// valid in any text. Done under the lock before the first write to the text.
  fn take_sel(&mut self) -> SelSet {
    take_sel_fields(&mut self.sel, &mut self.remap, &mut self.sel_generation)
  }
  fn set_sel(&mut self, set: SelSet) {
    self.sel = set;
    self.sel_generation += 1;
  }
  /// Give back the selection `taken` out before a change of the text that `how`
  /// describes. A set in memory and a change in memory are mapped here, which
  /// reads nothing; any other is left to the command's pass (`finish_sel`); with
  /// no change built the caret at 0 stays.
  fn settle_sel(&mut self, mut taken: SelSet, how: Option<How>) {
    match how {
      Some(How::Change(change, inverted)) if taken.is_inline() && !change.spilled() => {
        let mut mapper = change.mapper(inverted);
        if let Ok(mapped) = taken.mapped(-1, &mut |p, a| mapper.map(p, a), None, &mut || {}) {
          self.set_sel(mapped);
        }
      }
      Some(how) => {
        self.remap = Some(Remap {
          set: taken,
          how,
          generation: self.generation,
          sel_generation: self.sel_generation,
        });
      }
      None => {}
    }
  }
  /// The selection before a step, when the command gave the editor's main range.
  fn held_start(&self, before: &SelSet) -> Option<HeldSet> {
    let main_sel = self.pending.as_ref()?.start.clone()?;
    Some(HeldSet {
      set: before.clone(),
      main_sel: Some(main_sel),
    })
  }
}
/// What a pass made ready for an undo or a redo that puts a layer on the table,
/// so that the install only swaps handles.
#[derive(Default)]
struct Prep {
  /// The text in one file, when the layer would make the table too deep.
  flat: Option<Arc<SpillFile>>,
  /// The checkpoints of an edit list a layer of it needs.
  cks: Option<Arc<Vec<EditCk>>>,
}
#[cfg(test)]
thread_local! {
  /// Makes the next undo or redo of a replace-all fail just before its layer is
  /// taken off or put on, which is before the first write to the text.
  static FAIL_BEFORE_LAYER: Cell<bool> = const { Cell::new(false) };
  /// Makes the next undo of a replace-all fail right after its layer was taken
  /// off or put on.
  static FAIL_AFTER_TAKE_BACK: Cell<bool> = const { Cell::new(false) };
}
/// Arm the failure after the layer of the next replace-all undo. For tests.
#[cfg(test)]
fn arm_failure_after_take_back() {
  FAIL_AFTER_TAKE_BACK.with(|f| f.set(true));
}
/// The failure `FAIL_AFTER_TAKE_BACK` asks for, once.
#[cfg(test)]
fn injected_failure_after_take_back() -> Result<(), String> {
  if FAIL_AFTER_TAKE_BACK.with(|f| f.replace(false)) {
    return Err("injected failure after the layer".to_string());
  }
  Ok(())
}
/// The failure `FAIL_BEFORE_LAYER` asks for, once.
#[cfg(test)]
fn injected_layer_failure() -> Result<(), String> {
  if FAIL_BEFORE_LAYER.with(|f| f.replace(false)) {
    return Err("injected failure before the layer".to_string());
  }
  Ok(())
}
/// `Session::take_sel` over the fields it touches, for a caller that holds others.
fn take_sel_fields(sel: &mut SelSet, remap: &mut Option<Remap>, generation: &mut u64) -> SelSet {
  let caret = SelSet::caret(sel.layout());
  // A mapping left over from an earlier change is for text that is gone.
  *remap = None;
  *generation += 1;
  std::mem::replace(sel, caret)
}
/// How a change of the text moves the positions of a selection.
enum How {
  /// A change of one step, or its inverse.
  Change(ChangeMap, bool),
  /// The change list of a replace-all, in a direction.
  List(Arc<ChangeList>, Dir),
}
/// The selection a change of the text took out, to be mapped through it and put
/// back, if the session still holds the content and the selection it left.
struct Remap {
  set: SelSet,
  how: How,
  generation: u64,
  sel_generation: u64,
}
/// A session over a conversion file (a paste that made a document too big to hold
/// as one, or a file restored from one): the table reads the UTF-8 file `tmp`, and
/// a save writes the text in `encoding` to the session's path.
struct Converted {
  tmp: TmpFile,
  /// The session's path is a file to write back to. Not so while the document has
  /// no target: it can only be saved to another path.
  in_place: bool,
  encoding: String,
  bom: bool,
}
/// What a session over a conversion file writes, as the frontend sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ConvState {
  pub encoding: String,
  pub bom: bool,
  pub in_place: bool,
}

impl Converted {
  fn state(&self) -> ConvState {
    ConvState {
      encoding: self.encoding.clone(),
      bom: self.bom,
      in_place: self.in_place,
    }
  }
}
/// A session's checkpoint index plus the fingerprint and sampled digest it was
/// built against, for the frontend to persist and later hand back to
/// `windowed_reopen`. `digest` crosses the IPC boundary as a decimal string,
/// not a raw JSON number: Tauri's frontend parses command responses with
/// `JSON.parse`, which decodes every number as an IEEE-754 `f64`. FNV-1a's
/// full 64-bit range exceeds `f64`'s 53-bit integer precision the large
/// majority of the time, so a `u64` digest silently rounds the instant JS
/// touches it — the rounded value is what would get persisted and handed back
/// to `windowed_reopen`, permanently defeating the fast path it was supposed
/// to enable. A decimal string round-trips exactly; `windowed_reopen` parses
/// it back into a `u64` (see `parse_digest`).
#[derive(Serialize)]
pub struct IndexSnapshot {
  pub index: CheckpointIndex,
  pub fingerprint: Fingerprint,
  pub digest: String,
}
/// Result of reopening a file for windowed editing from a previously persisted
/// checkpoint index (see `windowed_reopen`). `rescanned` is true when the
/// supplied fingerprint no longer matched the file on disk (or the supplied
/// index failed validation), so a full scan rebuilt the index instead of
/// trusting the caller's copy — the frontend uses this to distinguish an
/// instant reopen from one that just paid the scan cost the fingerprint match
/// was supposed to avoid.
#[derive(Serialize)]
pub struct ReopenResult {
  pub session_id: u64,
  pub total_bytes: u64,
  pub total_lines: u64,
  pub fingerprint: Fingerprint,
  pub rescanned: bool,
}
/// Managed state holding every open windowed-editing session, keyed by an
/// incrementing id.
// ponytail: one global lock guards all sessions, and save/rebase does file I/O
// while holding it. Sessions are per-document and edits are user-paced, so this
// never contends in practice; shard per session id if that ever changes.
#[derive(Default)]
pub struct WindowedState {
  /// Folder for change lists and spill files; without one, nothing spills.
  tmp_dir: Option<PathBuf>,
  /// Overrides the size past which removed content spills (debug builds).
  spill_min: Option<u64>,
  sessions: Mutex<HashMap<u64, Session>>,
  /// Signalled when a replace-all pass ends and its session is idle again.
  idle: Condvar,
  next_id: AtomicU64,
  /// Cancel flags of the running result-list searches, by search id.
  searches: Mutex<HashMap<String, Arc<AtomicBool>>>,
}
/// The folder inside the app data dir that holds change lists and spill files.
pub fn windowed_tmp_dir(app_data: &Path) -> PathBuf {
  app_data.join(replace_layer::TMP_DIR)
}

impl WindowedState {
  /// State whose sessions keep change lists and spill files in `tmp_dir`.
  pub fn new(tmp_dir: Option<PathBuf>) -> Self {
    WindowedState {
      tmp_dir,
      spill_min: spill::min_from_env(),
      ..Default::default()
    }
  }
  /// The folder clips are written to, if there is one.
  pub(crate) fn clip_dir(&self) -> Option<PathBuf> {
    self.tmp_dir.clone()
  }
  /// The folder a replace-all writes its change list to. Without one, the same
  /// error as an app data dir that cannot be resolved.
  fn replace_tmp_dir(&self) -> Result<PathBuf, String> {
    self
      .tmp_dir
      .clone()
      .ok_or_else(|| tauri::Error::UnknownPath.to_string())
  }
  /// Where removed content spills to, if there is a folder for it.
  fn spill_ctx(&self) -> Option<SpillCtx> {
    self
      .tmp_dir
      .as_ref()
      .map(|dir| SpillCtx::new(dir.clone(), self.spill_min))
  }
  /// The sessions map locked, once session `id` is not running a replace-all.
  /// An unknown session is `UNKNOWN_SESSION`. Commands that touch a session wait
  /// here, so none can land between two chunks of a pass; they are all
  /// `#[tauri::command(async)]`, so the wait never blocks the main thread.
  fn lock_idle(&self, id: u64) -> Result<MutexGuard<'_, HashMap<u64, Session>>, String> {
    let mut map = self.sessions.lock().unwrap();
    loop {
      let busy = map
        .get(&id)
        .ok_or_else(|| UNKNOWN_SESSION.to_string())?
        .busy;
      if !busy {
        return Ok(map);
      }
      map = self.idle.wait(map).unwrap();
    }
  }
}
/// Clears a session's busy flag and wakes the commands waiting on it, however
/// the pass ends.
struct BusyGuard<'a> {
  state: &'a WindowedState,
  id: u64,
}

impl Drop for BusyGuard<'_> {
  fn drop(&mut self) {
    let mut map = self
      .state
      .sessions
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(session) = map.get_mut(&self.id) {
      session.busy = false;
    }
    self.state.idle.notify_all();
  }
}
/// What a journaled command tells the journal about the step its change opens or
/// joins, until the command returns, however it ends.
struct PendingGuard<'a> {
  state: &'a WindowedState,
  id: u64,
}

impl Drop for PendingGuard<'_> {
  fn drop(&mut self) {
    let mut map = self
      .state
      .sessions
      .lock()
      .unwrap_or_else(|poisoned| poisoned.into_inner());
    if let Some(session) = map.get_mut(&self.id) {
      session.pending = None;
    }
  }
}

impl WindowedState {
  /// Set `pending` on session `id` for the command that holds the guard.
  fn hold_pending(&self, id: u64, pending: Pending) -> Result<PendingGuard<'_>, String> {
    let mut map = self.lock_idle(id)?;
    map
      .get_mut(&id)
      .ok_or_else(|| UNKNOWN_SESSION.to_string())?
      .pending = Some(pending);
    Ok(PendingGuard { state: self, id })
  }
  /// `hold_pending` for a command that only gives the selection before it.
  fn hold_start(&self, id: u64, start: Option<StepSel>) -> Result<PendingGuard<'_>, String> {
    self.hold_pending(
      id,
      Pending {
        start,
        ..Pending::default()
      },
    )
  }
}
/// Result of opening a file for windowed editing.
#[derive(Serialize)]
pub struct OpenResult {
  pub session_id: u64,
  pub total_bytes: u64,
  pub total_lines: u64,
  pub fingerprint: Fingerprint,
}
/// A read-back window: its text plus the byte range it covers and the current
/// global document statistics. Where a line is cut, its text holds one U+FFFC
/// per `holes` entry in place of the bytes not loaded.
#[derive(Serialize, PartialEq, Debug)]
pub struct WindowResult {
  pub text: String,
  pub start_offset: u64,
  pub end_offset: u64,
  pub start_line: u64,
  pub total_lines: u64,
  pub total_bytes: u64,
  /// The window does not start the file and the byte before it is a `\r`
  /// (a window starts at a line start, so that `\r` is a break of its own).
  pub prev_lone_cr: bool,
  /// The window does not end the file and the byte at its end is a `\n`.
  pub next_is_lf: bool,
  /// The parts of lines not loaded, in document order.
  pub holes: Vec<Hole>,
}
/// A part of a line a window does not hold, drawn as one U+FFFC in its text.
#[derive(Serialize, PartialEq, Debug, Clone)]
pub struct Hole {
  /// The line, counted from the window's first line.
  pub line: u64,
  /// UTF-16 index of the placeholder in that line's text.
  pub at: u64,
  /// UTF-8 bytes not loaded.
  pub bytes: u64,
  /// UTF-16 length of the bytes not loaded.
  pub units: u64,
  /// The line's share was cut by the window's budget, not only by the line cap.
  pub budget: bool,
  /// The line lay in the `view` of the request.
  pub in_view: bool,
}
/// Current global document statistics after a mutating command.
#[derive(Serialize, Debug)]
pub struct DocStats {
  pub total_bytes: u64,
  pub total_lines: u64,
  /// True when the content equals what was last saved.
  pub clean: bool,
  /// The session's content generation after this result; a result with a lower
  /// one than another already seen is stale.
  pub generation: u64,
}
/// Result of a successful save: the rewritten file's fingerprint plus the current
/// document statistics (unchanged by the write, but returned for symmetry).
#[derive(Debug, Serialize)]
pub struct SaveResult {
  pub fingerprint: Fingerprint,
  pub total_bytes: u64,
  pub total_lines: u64,
  pub clean: bool,
  pub generation: u64,
  /// What the session writes now: none once it is a plain UTF-8 file again (or
  /// never was a converted one).
  pub conv: Option<ConvState>,
}
/// A single replace expressed in global byte coordinates of the pre-apply
/// document: replace `[start, end)` with `text`.
///
/// `keep_start` marks the rewrite of a lone `\r` that an edit would otherwise
/// join to a `\n`: an offset at `start` is kept at `start`. `cascade` (always
/// with `keep_start`, over exactly one `\r`) also rewrites, for a `\n` text, the
/// run of `\r` bytes directly before it once the batch is applied.
#[derive(serde::Deserialize)]
pub struct Edit {
  pub start: u64,
  pub end: u64,
  pub text: String,
  #[serde(default)]
  pub keep_start: bool,
  #[serde(default)]
  pub cascade: bool,
}
/// One global-byte edit an undo/redo just applied: replace `[start, end)` with
/// `text`, in the document frame current when the frontend receives it. A
/// `fill` edit rewrites a run of break bytes to that byte (`"\r"` or `"\n"`)
/// in place, with `text` empty and the document text unchanged.
#[derive(Serialize, Debug)]
pub struct AppliedEdit {
  pub start: u64,
  pub end: u64,
  pub text: String,
  pub keep_start: bool,
  pub fill: Option<String>,
  /// For text put back from a spill file: its length in bytes, with `text` empty.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub len: Option<u64>,
}
/// Result of a successful undo/redo: the edits just applied (in application order),
/// the 0-based line of the first edit's start (for a jump-to-change window reload),
/// and the current document statistics. For a replace-all there are no edits:
/// `reload_only` is set and `first_line` is the line of its first hit. A group
/// that moved a spill file also sets `reload_only`, with the edits listed (the
/// spilled text left out) and no token.
#[derive(Serialize, Debug)]
pub struct UndoResult {
  pub edits: Vec<AppliedEdit>,
  pub first_line: u64,
  pub total_bytes: u64,
  pub total_lines: u64,
  /// True for a replace-all undone or redone, or a group that moved a spill
  /// file: the frontend reloads its window instead of mirroring edits.
  pub reload_only: bool,
  pub clean: bool,
  pub generation: u64,
  /// For a `reload_only` result: the token of the replace-all's change list, to
  /// map offsets with `windowed_map_replace` until `windowed_release_replace`.
  pub token: Option<u64>,
  /// With a `track` argument: its two ends after this change.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub tracked: Option<[Pos; 2]>,
  /// The selection the step put back, when it recorded one: what the editor
  /// holds after the undo or redo.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub restored: Option<StepSel>,
  /// For a result that only reloads: where the first change starts, whose line
  /// the caller finds with the lock released.
  #[serde(skip)]
  pub first_offset: Option<u64>,
}
/// Modification time in milliseconds since the Unix epoch, degrading to 0 when the
/// filesystem does not expose one (mirrors the range-edit fingerprint semantics).
// ponytail: duplicated from range_edit rather than widening its private helpers to
// pub, keeping that module's surface untouched; fold together if a third caller
// appears.
fn mtime_ms(meta: &fs::Metadata) -> u64 {
  meta
    .modified()
    .ok()
    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
    .map(|d| d.as_millis() as u64)
    .unwrap_or(0)
}
/// Read a file's fingerprint (size + mtime) from its metadata.
pub(crate) fn fingerprint_of(path: &Path) -> Result<Fingerprint, String> {
  let meta = fs::metadata(path).map_err(|e| e.to_string())?;
  Ok(Fingerprint {
    size: meta.len(),
    mtime_ms: mtime_ms(&meta),
  })
}
/// A scan pass's `(total_bytes, checkpoints, total_newlines)` result, counted
/// by the line rule (see `line_rule`).
type ScanResult = (u64, Vec<(u64, u64)>, u64);
/// Single streaming pass over `reader`: builds the sparse line-checkpoint index
/// and validates the whole stream as UTF-8, carrying an incomplete trailing
/// multi-byte sequence across buffer boundaries. Returns `(total_bytes,
/// checkpoints, total_newlines)`, where `checkpoints` is seeded with `(0, 0)` and
/// carries one `(offset, newlines_before_offset)` entry per `CHECKPOINT_INTERVAL`
/// bytes (see `OriginalIndex`). Any invalid byte, or a stream that ends
/// mid-character, returns the `NOT_UTF8` protocol error.
fn scan_reader<R: Read>(reader: R, buf_size: usize) -> Result<ScanResult, String> {
  scan_reader_at(reader, buf_size, CHECKPOINT_INTERVAL)
}
/// `scan_reader` with the checkpoint spacing given, so tests can use a small one.
fn scan_reader_at<R: Read>(
  mut reader: R,
  buf_size: usize,
  interval: u64,
) -> Result<ScanResult, String> {
  let mut checkpoints: Vec<(u64, u64)> = vec![(0, 0)];
  let mut last_checkpoint: u64 = 0;
  let mut breaks = BreakCounter::new();
  let mut buf = vec![0u8; buf_size.max(1)];
  let mut pos: u64 = 0;
  // Incomplete trailing UTF-8 sequence carried from the previous chunk (<= 3 B).
  let mut carry: Vec<u8> = Vec::new();
  loop {
    let n = reader.read(&mut buf).map_err(|e| e.to_string())?;
    if n == 0 {
      break;
    }
    let chunk = &buf[..n];
    // Break scan runs on the raw chunk: a carried byte is always a UTF-8
    // lead or continuation byte, never 0x0A or 0x0D, so it cannot hide a line
    // break.
    for (i, &b) in chunk.iter().enumerate() {
      let abs = pos + i as u64;
      // Record a checkpoint when this byte opens a new interval; the count is
      // the markers strictly before `abs`, which this byte settles for a `\r`
      // just before it.
      if abs - last_checkpoint >= interval {
        checkpoints.push((abs, breaks.count_before_next(b)));
        last_checkpoint = abs;
      }
      breaks.step(b);
    }
    // Validate carry + chunk together so a character split across the boundary
    // is judged whole. Only prepend the carry (an allocation) when there is one.
    let mut combined: Vec<u8>;
    let slice: &[u8] = if carry.is_empty() {
      chunk
    } else {
      combined = std::mem::take(&mut carry);
      combined.extend_from_slice(chunk);
      &combined
    };
    match std::str::from_utf8(slice) {
      Ok(_) => {}
      Err(e) => {
        if e.error_len().is_some() {
          // A genuinely invalid byte mid-slice: reject the file.
          return Err(NOT_UTF8.to_string());
        }
        // Unexpected end of input: the tail is a valid prefix of a
        // character; carry it forward to complete against the next chunk.
        carry = slice[e.valid_up_to()..].to_vec();
      }
    }
    pos += n as u64;
  }
  // A file ending mid-character is not valid UTF-8.
  if !carry.is_empty() {
    return Err(NOT_UTF8.to_string());
  }
  Ok((pos, checkpoints, breaks.finish()))
}
/// Scan a file on disk (see `scan_reader`) using the 1 MiB streaming buffer.
fn scan_file(path: &Path) -> Result<ScanResult, String> {
  let file = File::open(path).map_err(|e| e.to_string())?;
  scan_reader(file, SCAN_BUF)
}
/// Build a fresh piece table over `path` after (re)scanning it. Returns the
/// table, its total byte length, the file's fingerprint, the checkpoint index
/// the scan produced (see `CheckpointIndex`), and the sampled digest computed
/// against that index (see `sample_digest`).
fn build_table(path: &Path) -> Result<(Table, u64, Fingerprint, CheckpointIndex, u64), String> {
  let (total_bytes, checkpoints, total_newlines) = scan_file(path)?;
  let fingerprint = fingerprint_of(path)?;
  let digest = sample_digest(path, total_bytes, &checkpoints)?;
  let file = File::open(path).map_err(|e| e.to_string())?;
  let index = OriginalIndex::new(
    Src::File(file),
    total_bytes,
    total_newlines,
    checkpoints.clone(),
  );
  let table = PieceTable::new(index);
  let checkpoint_index = CheckpointIndex {
    checkpoints,
    total_newlines,
    line_rule: LINE_RULE,
  };
  Ok((table, total_bytes, fingerprint, checkpoint_index, digest))
}
/// Refuse a file at or above `LARGE_EDIT_MAX` before any scan or session is
/// built for it, turning the ceiling into an invariant rather than only a
/// disabled button. `windowed_save` deliberately does not call this: a session
/// already open past the ceiling may still be saved.
fn enforce_size_ceiling(len: u64) -> Result<(), String> {
  if len >= LARGE_EDIT_MAX {
    return Err(TOO_LARGE.to_string());
  }
  Ok(())
}
/// Validate a persisted `CheckpointIndex` against the file's actual current
/// size before `windowed_reopen` trusts it verbatim: a malformed index would
/// silently produce wrong line numbers, which is worse than a slow rescan.
/// Rejects an index counted under another line rule (`line_rule` differs from
/// `LINE_RULE`, as in a snapshot written before the field existed), an empty
/// index for a non-empty file, a first checkpoint other than the required
/// `(0, 0)` seed, non-ascending offsets, any offset at or past
/// the file's current length (the lone `(0, 0)` seed of an empty file is the
/// one exception, since offset 0 there does not reach past anything), a gap
/// between consecutive checkpoints other than exactly `CHECKPOINT_INTERVAL`
/// (the spacing every real scan produces — see `scan_reader`),
/// and a final gap to EOF wider than one interval. That spacing check is what
/// stops a single `(0, 0)` entry claimed for a huge file from validating: with
/// no bound on the gap, `OriginalIndex::load_segment` would read that whole
/// gap into memory in one go, which is exactly the unbounded-memory-use this
/// sparse index exists to avoid — see the project's decoupled-from-file-size
/// memory principle. It also rejects a `total_newlines` smaller than the last
/// checkpoint's own `newlines_before`: the count can only grow (or stay flat)
/// from one checkpoint to the next, so a smaller total is internally
/// inconsistent and cannot have come from a real scan. It also rejects a
/// `newlines_before` that decreases from one checkpoint to the next, for the
/// same reason — and doing so is free insurance against a real panic: with a
/// non-monotonic sequence trusted verbatim, `OriginalIndex::newline_pos`'s
/// `ordinal - checkpoints[seg].1 - 1` can underflow (a debug-build panic, a
/// wrapped-to-huge index in release) the moment a query lands in the segment
/// whose checkpoint claims more newlines than a later one. This is a free
/// check (no extra read), not a complete one — see below for what it does not
/// catch.
///
/// Two residual limitations, deliberately not closed here (closing either
/// means hashing the whole file, the cost the sampled digest exists to
/// avoid): the sampled digest only reads a bounded few MB near the start, the
/// end, and each checkpoint offset, so a same-size edit placed strictly
/// between those regions is invisible to it (see
/// `reopen_cannot_detect_content_change_outside_every_sampled_region`); and
/// the digest hashes each region's offset, length, and bytes, but never any
/// `newlines_before` value, so a tampered *interior* checkpoint's newline
/// count (or a `total_newlines` that is merely too large, not too small) is
/// trusted just as this check would pass it — verifying that fully needs a
/// scan, the cost this whole index exists to avoid. The consequence there is
/// not corruption and not merely wrong line numbering either: most reads land
/// on the underflow above, so `newline_pos` returns an "out of range" error,
/// `windowed_read` fails, and `WindowedEditor`'s `onMount` bails before
/// creating the view — the tab shows an error banner, repeating on every
/// restart until the file changes on disk or the snapshot is deleted. No
/// corruption, but a stuck tab rather than mislabeled text.
fn valid_checkpoint_index(index: &CheckpointIndex, total_bytes: u64) -> bool {
  // Counts made under another line rule are wrong for this one.
  if index.line_rule != LINE_RULE {
    return false;
  }
  if index.checkpoints.is_empty() {
    return total_bytes == 0;
  }
  if index.checkpoints[0] != (0, 0) {
    return false;
  }
  let mut prev_offset = 0u64;
  let mut prev_newlines_before = 0u64;
  let mut last_newlines_before = 0u64;
  for (i, &(offset, newlines_before)) in index.checkpoints.iter().enumerate() {
    if i > 0 {
      if offset <= prev_offset {
        return false;
      }
      if offset - prev_offset != CHECKPOINT_INTERVAL {
        return false;
      }
      if newlines_before < prev_newlines_before {
        return false;
      }
    }
    if offset >= total_bytes && !(offset == 0 && total_bytes == 0) {
      return false;
    }
    prev_offset = offset;
    prev_newlines_before = newlines_before;
    last_newlines_before = newlines_before;
  }
  if total_bytes - prev_offset > CHECKPOINT_INTERVAL {
    return false;
  }
  if index.total_newlines < last_newlines_before {
    return false;
  }
  true
}
/// Document byte offset at which `line` begins, extended over the piece table's
/// own `line_to_offset` so a line index equal to the line count maps to the end
/// of the document (the exclusive end of the last line's window).
fn line_offset<O: OriginalSource>(table: &PieceTable<O>, line: u64) -> Result<u64, String> {
  if line >= table.line_count() {
    Ok(table.len())
  } else {
    table.line_to_offset(line)
  }
}

impl Session {
  /// Apply a forward batch (see `windowed_apply` docs for the batch contract),
  /// recording its inverse into the journal. The inverse of the whole batch is
  /// built in post-apply coordinates *before* mutating: for edits sorted by
  /// ascending start, a running length delta places each replacement's inverse
  /// at the offset the text ends up at. `new_group` false (with a non-empty undo
  /// stack and an empty redo stack) coalesces the inverse into the last group;
  /// otherwise it opens a new group. Any apply clears the redo stack. Removed
  /// content past the spill threshold is written to spill files before the table
  /// is touched, so a failure there leaves the table as it was.
  fn apply(
    &mut self,
    edits: Vec<Edit>,
    new_group: bool,
    spill: Option<&SpillCtx>,
  ) -> Result<DocStats, String> {
    self.apply_prepared(edits, new_group, spill, None)
  }
  /// `apply`, with the content under one edit (`prepared`: its index in `edits`)
  /// already taken, so a removal that spills was copied without holding the
  /// session.
  fn apply_prepared(
    &mut self,
    edits: Vec<Edit>,
    new_group: bool,
    spill: Option<&SpillCtx>,
    mut prepared: Option<(usize, Removed)>,
  ) -> Result<DocStats, String> {
    let len = self.table.len();
    for edit in &edits {
      if edit.start > edit.end || edit.end > len {
        return Err("edit out of range".to_string());
      }
      if edit.cascade && !self.is_cr_rewrite(edit)? {
        return Err("cascade edit is not a rewrite of one CR".to_string());
      }
    }
    // Empty batches carry no reversible effect; skip journaling entirely.
    if edits.is_empty() {
      return Ok(self.stats());
    }
    let change = self.change_of(
      || {
        let mut spans: Vec<(u64, u64, u64)> = edits
          .iter()
          .map(|e| (e.start, e.end, e.text.len() as u64))
          .collect();
        spans.sort_by_key(|&(start, end, _)| (start, end));
        spans
      },
      spill,
    );
    let join_at = self.fuse_at(&edits);
    // Build the inverse group in post-apply coordinates before any mutation.
    // `removed` is the text currently under each edit (valid UTF-8 by the
    // caller's boundary contract); `pstart` tracks where the replacement lands
    // once every lower-offset edit's length change has shifted it.
    // Edits are ordered by `(start, end)`, so an insertion and a rewrite that
    // begin at the same byte come out in exactly reverse orders in the two
    // passes below: the rewrite is applied first and the text lands before it.
    let mut ascending: Vec<(usize, &Edit)> = edits.iter().enumerate().collect();
    ascending.sort_by_key(|(_, a)| (a.start, a.end));
    let mut inverses: EditGroup = Vec::with_capacity(ascending.len());
    let mut cumshift: i64 = 0;
    for (index, edit) in &ascending {
      let removed = match prepared.take() {
        Some((at, removed)) if at == *index => removed,
        other => {
          prepared = other;
          take_removed(&self.table, edit.start, edit.end, spill)?
        }
      };
      let text_len = edit.text.len() as u64;
      let pstart = (edit.start as i64 + cumshift) as u64;
      inverses.push(InverseEdit {
        start: pstart,
        end: pstart + text_len,
        removed,
        keep_start: edit.keep_start,
        fill: None,
      });
      cumshift += text_len as i64 - (edit.end - edit.start) as i64;
    }
    // The selection leaves before the first write; a failure after it leaves a caret at 0.
    let taken = self.take_sel();
    // Apply back-to-front so a lower-offset edit's coordinates stay valid.
    let mut ordered: Vec<&Edit> = edits.iter().collect();
    ordered.sort_by_key(|b| std::cmp::Reverse((b.start, b.end)));
    for edit in ordered {
      self.table.delete(edit.start, edit.end)?;
      self.table.insert(edit.start, edit.text.as_bytes())?;
    }
    // Each LF rewrite also turns the `\r` run before it into `\n`, read from
    // the bytes the batch left, as a second step of the same undo group.
    for edit in &edits {
      if edit.cascade && edit.text == "\n" {
        if let Some(fill) = self.cascade_run(edit, &edits)? {
          inverses.push(fill);
        }
      }
    }
    let how = change.clone().map(|change| How::Change(change, false));
    let stats = self.record_group(inverses, new_group, change, join_at, spill, &taken);
    self.settle_sel(taken, how);
    Ok(stats)
  }
  /// Whether the change of the step being recorded is to be kept: a command told
  /// the journal the selection before it, or the step it may join keeps one.
  fn tracks_change(&self) -> bool {
    self.pending.as_ref().is_some_and(|p| p.start.is_some())
      || self
        .undo_stack
        .last()
        .is_some_and(|step| step.change.is_some())
  }
  /// The change a command's edits make of the text, `spans` being its replaces
  /// `(start, end, inserted bytes)` in ascending order; the one a pass built when
  /// there is one. None when the step keeps no change, or the change cannot be
  /// made: the step then keeps no selection either.
  fn change_of(
    &mut self,
    spans: impl FnOnce() -> Vec<(u64, u64, u64)>,
    spill: Option<&SpillCtx>,
  ) -> Option<ChangeMap> {
    let built = self.pending_change.take();
    if !self.tracks_change() {
      return None;
    }
    built.or_else(|| ChangeMap::of_edits(&spans(), self.table.len(), spill).ok())
  }
  /// Where, in the text between a delete and the typing after it, the typing is
  /// inserted, when `fuse` asks for it to join the delete.
  fn fuse_at(&self, edits: &[Edit]) -> Option<u64> {
    if !self.pending.as_ref().is_some_and(|p| p.fuse) {
      return None;
    }
    edits
      .iter()
      .filter(|e| e.start == e.end && !e.text.is_empty())
      .map(|e| e.start)
      .min()
  }
  /// Journal the inverse group of a change just made: the generation moves, the
  /// content takes a fresh state id, the redo stack goes. `new_group` false (with
  /// a non-empty undo stack, an empty redo stack and no save since) coalesces the
  /// group into the last one, unless that step holds a selection after it and the
  /// change does not compose.
  fn record_group(
    &mut self,
    inverses: EditGroup,
    new_group: bool,
    change: Option<ChangeMap>,
    join_at: Option<u64>,
    spill: Option<&SpillCtx>,
    sel_before: &SelSet,
  ) -> DocStats {
    self.generation += 1;
    let before = self.state_id;
    let after = self.take_state_id();
    let compose = self.pending.as_ref().is_some_and(|p| p.compose);
    let start = self.held_start(sel_before);
    // Only a group of typing edits can take more; a replace-all stays alone, and
    // so does a first edit after a save.
    let coalesce = !new_group
      && !self.seal_group
      && matches!(
        self.undo_stack.last(),
        Some(Step {
          entry: JournalEntry::Edits(_),
          sel_after,
          ..
        }) if compose || sel_after.is_none()
      )
      && self.redo_stack.is_empty();
    self.redo_stack.clear();
    self.seal_group = false;
    match self.undo_stack.last_mut() {
      Some(Step {
        entry: JournalEntry::Edits(group),
        after: top_after,
        sel_start,
        sel_after,
        change: top_change,
        ..
      }) if coalesce => {
        group.extend(inverses);
        *top_after = after;
        *sel_after = None;
        if let Some(prev) = top_change.take() {
          match change.map(|next| prev.compose(&next, join_at, spill)) {
            Some(Ok(joined)) => *top_change = Some(joined),
            _ => *sel_start = None,
          }
        }
      }
      _ => {
        let (sel_start, change) = match (start, change) {
          (Some(start), Some(change)) => (Some(start), Some(change)),
          _ => (None, None),
        };
        self.push_undo(Step {
          sel_start,
          change,
          ..Step::plain(JournalEntry::Edits(inverses), before, after)
        });
      }
    }
    self.state_id = after;
    self.stats()
  }
  /// Replace `[swap.start, swap.end)` with a run of a spill file, one undo step,
  /// plus the rewrite of a lone `\r` just before it (`swap.pre`, a `keep_start`
  /// edit of that one byte that ends at `swap.start`). The removed content is
  /// `swap.removed` when the caller took it, else taken here. The table, the
  /// journal and the state id stay as they were when any step fails.
  fn replace_with_spill(
    &mut self,
    swap: SpillSwap,
    new_group: bool,
    spill: Option<&SpillCtx>,
  ) -> Result<DocStats, String> {
    let SpillSwap {
      start,
      end,
      inserted,
      pre,
      removed,
    } = swap;
    if start > end || end > self.table.len() {
      return Err("edit out of range".to_string());
    }
    if let Some(pre) = &pre {
      if pre.end != start || !self.is_cr_rewrite(pre)? {
        return Err("rewrite edit is not a rewrite of the CR before the range".to_string());
      }
    }
    let removed = match removed {
      Some(removed) => removed,
      None => take_removed(&self.table, start, end, spill)?,
    };
    let change = self.change_of(
      || {
        let mut spans = Vec::with_capacity(2);
        if let Some(pre) = &pre {
          spans.push((pre.start, pre.end, pre.text.len() as u64));
        }
        spans.push((start, end, inserted.len));
        spans
      },
      spill,
    );
    let mut inverses: EditGroup = Vec::with_capacity(3);
    let mut shift = 0u64;
    if let Some(pre) = &pre {
      inverses.push(InverseEdit {
        start: pre.start,
        end: pre.start + pre.text.len() as u64,
        removed: Removed::Inline("\r".to_string()),
        keep_start: true,
        fill: None,
      });
      shift = pre.text.len() as u64 - 1;
    }
    inverses.push(InverseEdit {
      start: start + shift,
      end: start + shift + inserted.len,
      removed,
      keep_start: false,
      fill: None,
    });
    let snapshot = self.table.snapshot()?;
    let taken = self.take_sel();
    let done = self.swap_spill(start, end, &inserted, pre.as_ref(), &mut inverses);
    if let Err(e) = done {
      self.table.restore(snapshot);
      return Err(e);
    }
    let how = change.clone().map(|change| How::Change(change, false));
    let stats = self.record_group(inverses, new_group, change, None, spill, &taken);
    self.settle_sel(taken, how);
    Ok(stats)
  }
  /// The table steps of `replace_with_spill`, which it undoes on failure.
  fn swap_spill(
    &mut self,
    start: u64,
    end: u64,
    inserted: &SpillRef,
    pre: Option<&Edit>,
    inverses: &mut EditGroup,
  ) -> Result<(), String> {
    self.table.delete(start, end)?;
    if inserted.len > 0 {
      self.table.insert_spill(start, inserted)?;
    }
    if let Some(pre) = pre {
      self.table.delete(pre.start, pre.end)?;
      self.table.insert(pre.start, pre.text.as_bytes())?;
      if pre.text == "\n" {
        if let Some(fill) = self.cascade_run(pre, std::slice::from_ref(pre))? {
          inverses.push(fill);
        }
      }
    }
    Ok(())
  }
  /// Whether `edit` rewrites exactly one `\r` to a line separator.
  fn is_cr_rewrite(&self, edit: &Edit) -> Result<bool, String> {
    if edit.end != edit.start + 1 || (edit.text != "\n" && edit.text != "\r\n") {
      return Ok(false);
    }
    Ok(self.table.read(edit.start, edit.end)? == b"\r")
  }
  /// After a batch with the LF rewrite `rewrite`: turn the maximal run of `\r`
  /// bytes directly before the rewritten byte into `\n` (each would otherwise
  /// be joined to the `\n` after it), and return the inverse of that step. The
  /// run is found by reading backwards from the byte's place after the batch.
  fn cascade_run(&mut self, rewrite: &Edit, batch: &[Edit]) -> Result<Option<InverseEdit>, String> {
    // Where the rewritten byte sits now: every other edit that ends at or
    // before it moved it, an insertion at its own start included.
    let mut at = rewrite.start as i64;
    for other in batch {
      if !std::ptr::eq(other, rewrite) && other.end <= rewrite.start {
        at += other.text.len() as i64 - (other.end - other.start) as i64;
      }
    }
    let end = at as u64;
    let mut start = end;
    while start > 0 {
      let from = start.saturating_sub(CASCADE_READ);
      let chunk = self.table.read(from, start)?;
      match chunk.iter().rposition(|&b| b != b'\r') {
        Some(i) => {
          start = from + i as u64 + 1;
          break;
        }
        None => start = from,
      }
    }
    if start == end {
      return Ok(None);
    }
    self.table.delete(start, end)?;
    self.table.insert_fill(start, b'\n', end - start)?;
    Ok(Some(InverseEdit {
      start,
      end,
      removed: Removed::Inline(String::new()),
      keep_start: false,
      fill: Some(b'\r'),
    }))
  }
  /// Document statistics plus the clean flag and generation, for a result.
  fn stats(&self) -> DocStats {
    DocStats {
      total_bytes: self.table.len(),
      total_lines: self.table.line_count(),
      clean: self.clean(),
      generation: self.generation,
    }
  }
  /// A state id nothing has used yet.
  fn take_state_id(&mut self) -> u64 {
    let id = self.next_state_id;
    self.next_state_id += 1;
    id
  }
  /// Push an undo entry, dropping the oldest past `UNDO_LIMIT`. Dropping a
  /// replace-all entry does not delete its change list while a layer in the
  /// table still reads it: the list is shared and goes with its last holder.
  fn push_undo(&mut self, entry: Step) {
    self.undo_stack.push(entry);
    if self.undo_stack.len() > UNDO_LIMIT {
      self.undo_stack.remove(0);
    }
  }
  /// Apply the newest undo entry, moving its opposite onto the redo stack. A
  /// typing group leaves the stacks, the generation and the state id untouched
  /// when it fails. Errors with `NOTHING_TO_UNDO` when the stack is empty.
  fn undo(&mut self, spill: Option<&SpillCtx>) -> Result<UndoResult, String> {
    self.undo_with(spill, &mut Prep::default())
  }
  /// `undo`, with what a pass made ready for a layer it puts on the table.
  fn undo_with(&mut self, spill: Option<&SpillCtx>, prep: &mut Prep) -> Result<UndoResult, String> {
    let Some(top) = self.undo_stack.last() else {
      return Err(NOTHING_TO_UNDO.to_string());
    };
    if let JournalEntry::Edits(group) = &top.entry {
      let (before, after) = (top.before, top.after);
      let change = top.change.clone();
      // The selection leaves just before the first write to the text.
      let mut held = None;
      let (applied, opposite) = apply_group_atomic(&mut self.table, group, spill, &mut || {
        if held.is_none() {
          held = Some(take_sel_fields(
            &mut self.sel,
            &mut self.remap,
            &mut self.sel_generation,
          ));
        }
      })?;
      let spilled = group.iter().chain(&opposite).any(|e| e.removed.is_spill());
      let taken = held.unwrap_or_else(|| self.take_sel());
      self.undo_stack.pop();
      self.redo_stack.push(Step {
        change: change.clone(),
        ..Step::plain(JournalEntry::Edits(opposite), before, after)
      });
      self.generation += 1;
      self.state_id = before;
      self.settle_sel(taken, change.map(|change| How::Change(change, true)));
      return Ok(self.outcome(applied, spilled));
    }
    if let JournalEntry::Run(entry) = &top.entry {
      let (list, first_offset) = (entry.list.clone(), entry.first_offset);
      let removable = self.removable(entry.layer_id);
      let cks = if removable {
        None
      } else {
        Some(Self::cks_of(&list, prep)?)
      };
      #[cfg(test)]
      injected_layer_failure()?;
      let Some(step) = self.undo_stack.pop() else {
        return Err(NOTHING_TO_UNDO.to_string());
      };
      let (before, after, change) = (step.before, step.after, step.change.clone());
      let taken = self.take_sel();
      match cks {
        None => self.take_off_layer()?,
        Some(cks) => {
          self.apply_flat(prep);
          self.stack_edit_layer(Dir::Inverse, list.clone(), cks);
        }
      }
      self.state_id = before;
      let result = self.run_outcome(first_offset);
      self.settle_sel(
        taken,
        change.clone().map(|change| How::Change(change, true)),
      );
      self.redo_stack.push(Step {
        change,
        ..Step::plain(
          JournalEntry::Run(RunEntry {
            list,
            layer_id: None,
            first_offset,
          }),
          before,
          after,
        )
      });
      return Ok(result);
    }
    let step = self
      .undo_stack
      .pop()
      .ok_or_else(|| NOTHING_TO_UNDO.to_string())?;
    let (before, after) = (step.before, step.after);
    let JournalEntry::Replace(entry) = step.entry else {
      return Err("journal entry is not a replace-all".to_string());
    };
    let taken = self.take_back_replace(&entry, prep)?;
    #[cfg(test)]
    injected_failure_after_take_back()?;
    self.state_id = before;
    let mut result = self.reload_outcome(entry.first_offset);
    result.token = Some(self.register_token(entry.list.clone(), Dir::Inverse));
    self.settle_sel(taken, Some(How::List(entry.list.clone(), Dir::Inverse)));
    self.redo_stack.push(Step::plain(
      JournalEntry::Replace(ReplaceEntry {
        list: entry.list,
        layer_id: None,
        first_offset: entry.first_offset,
      }),
      before,
      after,
    ));
    Ok(result)
  }
  /// Apply the newest redo entry, moving its opposite back onto the undo stack,
  /// with the same failure rule as `undo`. Errors with `NOTHING_TO_REDO` when
  /// the stack is empty.
  fn redo(&mut self, spill: Option<&SpillCtx>) -> Result<UndoResult, String> {
    self.redo_with(spill, &mut Prep::default())
  }
  /// `redo`, with what a pass made ready for a layer it puts on the table.
  fn redo_with(&mut self, spill: Option<&SpillCtx>, prep: &mut Prep) -> Result<UndoResult, String> {
    let Some(top) = self.redo_stack.last() else {
      return Err(NOTHING_TO_REDO.to_string());
    };
    if let JournalEntry::Edits(group) = &top.entry {
      let (before, after) = (top.before, top.after);
      let change = top.change.clone();
      let mut held = None;
      let (applied, opposite) = apply_group_atomic(&mut self.table, group, spill, &mut || {
        if held.is_none() {
          held = Some(take_sel_fields(
            &mut self.sel,
            &mut self.remap,
            &mut self.sel_generation,
          ));
        }
      })?;
      let spilled = group.iter().chain(&opposite).any(|e| e.removed.is_spill());
      let taken = held.unwrap_or_else(|| self.take_sel());
      self.redo_stack.pop();
      self.undo_stack.push(Step {
        change: change.clone(),
        ..Step::plain(JournalEntry::Edits(opposite), before, after)
      });
      self.generation += 1;
      self.state_id = after;
      self.settle_sel(taken, change.map(|change| How::Change(change, false)));
      return Ok(self.outcome(applied, spilled));
    }
    if let JournalEntry::Run(entry) = &top.entry {
      let (list, first_offset) = (entry.list.clone(), entry.first_offset);
      let cks = Self::cks_of(&list, prep)?;
      #[cfg(test)]
      injected_layer_failure()?;
      let Some(step) = self.redo_stack.pop() else {
        return Err(NOTHING_TO_REDO.to_string());
      };
      let (before, after, change) = (step.before, step.after, step.change.clone());
      let taken = self.take_sel();
      self.apply_flat(prep);
      let layer_id = self.stack_edit_layer(Dir::Forward, list.clone(), cks);
      self.state_id = after;
      let result = self.run_outcome(first_offset);
      self.settle_sel(
        taken,
        change.clone().map(|change| How::Change(change, false)),
      );
      self.undo_stack.push(Step {
        change,
        ..Step::plain(
          JournalEntry::Run(RunEntry {
            list,
            layer_id: Some(layer_id),
            first_offset,
          }),
          before,
          after,
        )
      });
      return Ok(result);
    }
    let step = self
      .redo_stack
      .pop()
      .ok_or_else(|| NOTHING_TO_REDO.to_string())?;
    let (before, after) = (step.before, step.after);
    let JournalEntry::Replace(entry) = step.entry else {
      return Err("journal entry is not a replace-all".to_string());
    };
    #[cfg(test)]
    injected_layer_failure()?;
    let taken = self.take_sel();
    self.apply_flat(prep);
    let layer_id = self.stack_layer(Dir::Forward, entry.list.clone());
    self.state_id = after;
    let mut result = self.reload_outcome(entry.first_offset);
    result.token = Some(self.register_token(entry.list.clone(), Dir::Forward));
    self.settle_sel(taken, Some(How::List(entry.list.clone(), Dir::Forward)));
    self.undo_stack.push(Step::plain(
      JournalEntry::Replace(ReplaceEntry {
        list: entry.list,
        layer_id: Some(layer_id),
        first_offset: entry.first_offset,
      }),
      before,
      after,
    ));
    Ok(result)
  }
  /// Whether the layer `layer_id` names is the table's top, unedited layer, so
  /// that undoing its step can take it off.
  fn removable(&self, layer_id: Option<u64>) -> bool {
    layer_id.is_some_and(|id| replace_layer::top_forward_layer(&self.table) == Some(id))
  }
  /// The checkpoints of `list` a layer of it needs: what the pass loaded, or, for
  /// a call that came without a pass, read now.
  fn cks_of(list: &EditList, prep: &mut Prep) -> Result<Arc<Vec<EditCk>>, String> {
    match prep.cks.take() {
      Some(cks) => Ok(cks),
      None => list.load_cks(),
    }
  }
  /// Put the text a pass streamed into one file in place of the table, which
  /// holds the same text: a layer then goes over a table of one piece.
  fn apply_flat(&mut self, prep: &mut Prep) {
    if let Some(flat) = prep.flat.take() {
      self.table = replace_layer::flat_table(flat);
    }
  }
  /// Take the top layer off the table.
  fn take_off_layer(&mut self) -> Result<(), String> {
    let table = std::mem::replace(&mut self.table, replace_layer::placeholder());
    self.table = replace_layer::unstack(table)?;
    self.generation += 1;
    Ok(())
  }
  /// Put the layer of an edit list over the table, returning its id. Content
  /// changes, so the generation moves.
  fn stack_edit_layer(&mut self, dir: Dir, list: Arc<EditList>, cks: Arc<Vec<EditCk>>) -> u64 {
    let id = replace_layer::next_layer_id();
    let under = std::mem::replace(&mut self.table, replace_layer::placeholder());
    self.table = replace_layer::stack_edits(id, dir, under, list, cks);
    self.generation += 1;
    id
  }
  /// Put a layer over the table, returning its id. Content changes, so the
  /// generation moves.
  fn stack_layer(&mut self, dir: Dir, list: Arc<ChangeList>) -> u64 {
    let id = replace_layer::next_layer_id();
    let under = std::mem::replace(&mut self.table, replace_layer::placeholder());
    self.table = replace_layer::stack(id, dir, under, list);
    self.generation += 1;
    id
  }
  /// Install a finished replace-all: a forward layer over the current content,
  /// one undo entry, redo cleared. `flat` is the text in one file when the layer
  /// would be too deep.
  fn install_replace(&mut self, list: Arc<ChangeList>, flat: Option<Arc<SpillFile>>) {
    let taken = self.take_sel();
    self.apply_flat(&mut Prep { flat, cks: None });
    let first_offset = list.first_hit_offset();
    let layer_id = self.stack_layer(Dir::Forward, list.clone());
    self.redo_stack.clear();
    let before = self.state_id;
    let after = self.take_state_id();
    let sel_start = self.held_start(&taken);
    self.push_undo(Step {
      sel_start,
      ..Step::plain(
        JournalEntry::Replace(ReplaceEntry {
          list: list.clone(),
          layer_id: Some(layer_id),
          first_offset,
        }),
        before,
        after,
      )
    });
    self.state_id = after;
    self.seal_group = false;
    self.settle_sel(taken, Some(How::List(list, Dir::Forward)));
  }
  /// Revert the replace-all `entry` records. Undo is last-in-first-out: every
  /// later edit is already undone, so the content is exactly what the replace
  /// produced, and the change list's positions hold. When nothing at all changed
  /// since (no edit, no save) the layer it installed is still the unedited top
  /// of the table and is simply taken off; otherwise the inverse layer puts the
  /// original text back over whatever the table is now.
  fn take_back_replace(&mut self, entry: &ReplaceEntry, prep: &mut Prep) -> Result<SelSet, String> {
    let removable = self.removable(entry.layer_id);
    #[cfg(test)]
    injected_layer_failure()?;
    let taken = self.take_sel();
    if removable {
      self.take_off_layer()?;
    } else {
      self.apply_flat(prep);
      self.stack_layer(Dir::Inverse, entry.list.clone());
    }
    Ok(taken)
  }
  /// The result of a replace-all undone or redone: nothing to mirror, the
  /// window is reloaded at the first hit, whose line the caller finds with the
  /// lock released.
  fn reload_outcome(&self, first_offset: u64) -> UndoResult {
    UndoResult {
      edits: Vec::new(),
      first_line: 0,
      total_bytes: self.table.len(),
      total_lines: self.table.line_count(),
      reload_only: true,
      clean: self.clean(),
      generation: self.generation,
      token: None,
      tracked: None,
      restored: None,
      first_offset: Some(first_offset),
    }
  }
  /// The result of a run undone or redone: the same as a replace-all's.
  fn run_outcome(&self, first_offset: u64) -> UndoResult {
    self.reload_outcome(first_offset)
  }
  /// Package applied edits into an `UndoResult`, resolving the jump-to-change
  /// line against the post-operation table: from the first applied edit's start,
  /// or for a group that moved a spill file (`spilled`) from the lowest start.
  fn outcome(&self, applied: Vec<AppliedEdit>, spilled: bool) -> UndoResult {
    let first_start = if spilled {
      applied.iter().map(|e| e.start).min()
    } else {
      applied.first().map(|e| e.start)
    }
    .unwrap_or(0);
    let first_line = self
      .table
      .offset_to_line(first_start.min(self.table.len()))
      .unwrap_or(0);
    UndoResult {
      edits: applied,
      first_line,
      total_bytes: self.table.len(),
      total_lines: self.table.line_count(),
      reload_only: spilled,
      clean: self.clean(),
      generation: self.generation,
      token: None,
      tracked: None,
      restored: None,
      first_offset: None,
    }
  }
}
/// Apply one group's inverse edits in reverse storage order, each in the
/// coordinate frame current when it is reached, and return `(applied, opposite)`:
/// the edits as applied (application order, for the frontend) and the opposite
/// group that redoes them. The opposite is collected in application order, so
/// reverse-applying it replays through the same frames.
fn apply_inverse_group(
  table: &mut Table,
  group: &EditGroup,
  spill: Option<&SpillCtx>,
  before_write: &mut dyn FnMut(),
) -> Result<(Vec<AppliedEdit>, EditGroup), String> {
  let mut applied: Vec<AppliedEdit> = Vec::with_capacity(group.len());
  let mut opposite: EditGroup = Vec::with_capacity(group.len());
  for inv in group.iter().rev() {
    if let Some(byte) = inv.fill {
      // A run of break bytes rewritten to the other break byte: the range
      // keeps its length and is never read or copied.
      let other = if byte == b'\r' { b'\n' } else { b'\r' };
      before_write();
      table.delete(inv.start, inv.end)?;
      table.insert_fill(inv.start, byte, inv.end - inv.start)?;
      opposite.push(InverseEdit {
        start: inv.start,
        end: inv.end,
        removed: Removed::Inline(String::new()),
        keep_start: inv.keep_start,
        fill: Some(other),
      });
      applied.push(AppliedEdit {
        start: inv.start,
        end: inv.end,
        text: String::new(),
        keep_start: inv.keep_start,
        fill: Some((byte as char).to_string()),
        len: None,
      });
      continue;
    }
    let removed = take_removed(table, inv.start, inv.end, spill)?;
    opposite.push(InverseEdit {
      start: inv.start,
      end: inv.start + inv.removed.len(),
      removed,
      keep_start: inv.keep_start,
      fill: None,
    });
    before_write();
    table.delete(inv.start, inv.end)?;
    let (text, len) = match &inv.removed {
      Removed::Inline(text) => {
        table.insert(inv.start, text.as_bytes())?;
        (text.clone(), None)
      }
      Removed::Spill(run) => {
        table.insert_spill(inv.start, run)?;
        (String::new(), Some(run.len))
      }
    };
    applied.push(AppliedEdit {
      start: inv.start,
      end: inv.end,
      text,
      keep_start: inv.keep_start,
      fill: None,
      len,
    });
  }
  Ok((applied, opposite))
}
/// `apply_inverse_group`, all or nothing: a failure part-way puts the table back
/// as it was before the first step. `before_write` runs before each write.
fn apply_group_atomic(
  table: &mut Table,
  group: &EditGroup,
  spill: Option<&SpillCtx>,
  before_write: &mut dyn FnMut(),
) -> Result<(Vec<AppliedEdit>, EditGroup), String> {
  let snapshot = table.snapshot()?;
  apply_inverse_group(table, group, spill, before_write).inspect_err(|_| table.restore(snapshot))
}
/// Core of `windowed_open`, kept free of the `tauri::State` type so it is
/// directly unit-testable: stat + ceiling check, scan, and package a fresh
/// session under a new id from `next_id`.
fn open_new_session(
  next_id: &AtomicU64,
  path: PathBuf,
) -> Result<(u64, Session, OpenResult), String> {
  let meta = fs::metadata(&path).map_err(|e| e.to_string())?;
  enforce_size_ceiling(meta.len())?;
  let (table, total_bytes, fingerprint, index, digest) = build_table(&path)?;
  let total_lines = table.line_count();
  let session_id = next_id.fetch_add(1, Ordering::Relaxed);
  let session = Session::new(table, path, fingerprint.clone(), index, digest);
  let result = OpenResult {
    session_id,
    total_bytes,
    total_lines,
    fingerprint,
  };
  Ok((session_id, session, result))
}
/// Open `path` for windowed editing: scan once (line index + UTF-8 validation),
/// register a session, and report the initial statistics and fingerprint.
/// Refuses a file at or above `LARGE_EDIT_MAX` with the `TOO_LARGE` error.
#[tauri::command(async)]
pub fn windowed_open(state: State<WindowedState>, path: String) -> Result<OpenResult, String> {
  // Starting a new editing session is the removed feature; every other command
  // works on a session that already exists, which only a full session opened.
  crate::edition::require_full("large-file editing")?;
  let path = PathBuf::from(path);
  let (session_id, session, result) = open_new_session(&state.next_id, path)?;
  state.sessions.lock().unwrap().insert(session_id, session);
  Ok(result)
}
/// Core of `windowed_reopen`, kept free of the `tauri::State` type so it is
/// directly unit-testable. Stats the file and requires all
/// three of: the current fingerprint matching `fingerprint`, the supplied
/// `index` passing `valid_checkpoint_index`, and a freshly sampled digest over
/// the *supplied* checkpoints matching `digest` (see `sample_digest`) — the
/// fingerprint alone cannot rule out a same-size, same-mtime content change,
/// which is exactly what the digest is for. Only when all three hold does this
/// build the session directly from the supplied `index` with no scan and no
/// UTF-8 revalidation. Otherwise falls back to a full `build_table` rescan
/// (same `NOT_UTF8` failure mode as `windowed_open`); the frontend's own
/// `LargeFileView` index build already drives the visible status-bar
/// indicator during that slow path (see `windowed_reopen`'s doc), so this
/// rescan reports no progress of its own. `digest` is `None` when the caller
/// could not parse what it was handed back (see `parse_digest`); that never
/// matches, so it falls back to the rescan the same way a genuine mismatch
/// would, rather than panicking on malformed input.
fn reopen_session(
  next_id: &AtomicU64,
  path: PathBuf,
  index: CheckpointIndex,
  fingerprint: Fingerprint,
  digest: Option<u64>,
) -> Result<(u64, Session, ReopenResult), String> {
  let meta = fs::metadata(&path).map_err(|e| e.to_string())?;
  enforce_size_ceiling(meta.len())?;
  let current = Fingerprint {
    size: meta.len(),
    mtime_ms: mtime_ms(&meta),
  };
  let trusted = current == fingerprint
    && valid_checkpoint_index(&index, meta.len())
    && digest
      .and_then(|d| {
        sample_digest(&path, meta.len(), &index.checkpoints)
          .ok()
          .map(|computed| computed == d)
      })
      .unwrap_or(false);
  let (table, total_bytes, out_fingerprint, out_index, out_digest, rescanned) = if trusted {
    let file = File::open(&path).map_err(|e| e.to_string())?;
    let original = OriginalIndex::new(
      Src::File(file),
      meta.len(),
      index.total_newlines,
      index.checkpoints.clone(),
    );
    let table = PieceTable::new(original);
    // `trusted` is only true when `digest` matched, which requires it to have
    // been `Some` in the first place.
    let digest = digest.expect("trusted requires a matching digest");
    (table, meta.len(), current, index, digest, false)
  } else {
    let (table, total_bytes, out_fingerprint, built_index, built_digest) = build_table(&path)?;
    (
      table,
      total_bytes,
      out_fingerprint,
      built_index,
      built_digest,
      true,
    )
  };
  let total_lines = table.line_count();
  let session_id = next_id.fetch_add(1, Ordering::Relaxed);
  let session = Session::new(table, path, out_fingerprint.clone(), out_index, out_digest);
  let result = ReopenResult {
    session_id,
    total_bytes,
    total_lines,
    fingerprint: out_fingerprint,
    rescanned,
  };
  Ok((session_id, session, result))
}
/// Parse a digest handed back across the IPC boundary as a decimal string
/// (see `IndexSnapshot`). `None` on anything malformed — the caller treats
/// that as "does not match", falling back to the rescan rather than trusting
/// a value that could not have come from `sample_digest` in the first place.
fn parse_digest(digest: &str) -> Option<u64> {
  digest.parse::<u64>().ok()
}
/// Reopen `path` for windowed editing from a previously persisted
/// `CheckpointIndex`, `Fingerprint`, and sampled `digest` (see
/// `windowed_index`). See `reopen_session` for the fast-path / fallback
/// contract. Refuses a file at or above `LARGE_EDIT_MAX` with the `TOO_LARGE`
/// error, same as `windowed_open`.
#[tauri::command(async)]
pub fn windowed_reopen(
  state: State<WindowedState>,
  path: String,
  index: CheckpointIndex,
  fingerprint: Fingerprint,
  digest: String,
) -> Result<ReopenResult, String> {
  let path = PathBuf::from(path);
  let digest = parse_digest(&digest);
  // The fallback rescan reports no progress of its own: `LargeFileView`'s own
  // index build (started independently in its `onMount`) already drives the
  // status-bar indexing indicator the user sees during a slow-path reopen —
  // see the class doc on `DocumentWindowState` and `beginWindowedRestore`.
  let (session_id, session, result) =
    reopen_session(&state.next_id, path, index, fingerprint, digest)?;
  state.sessions.lock().unwrap().insert(session_id, session);
  Ok(result)
}
/// The fingerprint of a target as the conversion found it. A target that is gone
/// gets an all-zero one, which no save's `expected` check can match: the first
/// in-place save fails with `FINGERPRINT_MISMATCH`, as for any file that vanished,
/// and a save to another path works. Any other failure to stat is an error.
fn target_fingerprint(target: &Path) -> Result<Fingerprint, String> {
  match fs::metadata(target) {
    Ok(meta) => Ok(Fingerprint {
      size: meta.len(),
      mtime_ms: mtime_ms(&meta),
    }),
    Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Fingerprint {
      size: 0,
      mtime_ms: 0,
    }),
    Err(e) => Err(e.to_string()),
  }
}
/// Core of `windowed_open_converted` and `windowed_reopen_converted`: a session
/// over the conversion file `tmp`, which goes with the session. With a `target` the
/// session saves to it (its fingerprint is the target's now); without one it can
/// only be saved to another path. `dirty` leaves it unsaved. The file is deleted
/// if no session comes of it.
fn open_converted_session(
  next_id: &AtomicU64,
  tmp: TmpFile,
  target: Option<PathBuf>,
  encoding: String,
  bom: bool,
  dirty: bool,
) -> Result<(u64, Session, OpenResult), String> {
  if !crate::encoding::is_supported_label(&encoding) {
    return Err(format!("unsupported encoding: {encoding}"));
  }
  let meta = fs::metadata(tmp.path()).map_err(|e| e.to_string())?;
  enforce_size_ceiling(meta.len())?;
  let (table, total_bytes, tmp_fingerprint, index, digest) = build_table(tmp.path())?;
  let total_lines = table.line_count();
  let (path, fingerprint, in_place) = match target {
    Some(target) => {
      let fingerprint = target_fingerprint(&target)?;
      (target, fingerprint, true)
    }
    None => (tmp.path().to_path_buf(), tmp_fingerprint, false),
  };
  let session_id = next_id.fetch_add(1, Ordering::Relaxed);
  let mut session = Session::new(table, path, fingerprint.clone(), index, digest);
  session.conv = Some(Converted {
    tmp,
    in_place,
    encoding,
    bom,
  });
  if dirty {
    session.state_id = session.take_state_id();
  }
  let result = OpenResult {
    session_id,
    total_bytes,
    total_lines,
    fingerprint,
  };
  Ok((session_id, session, result))
}
/// Open the finished conversion `convert_id` for windowed editing: a document that
/// outgrew the editor, or a paste into a large file. The session saves to `target`
/// (none: the document has none yet, and a save needs another path) in `encoding`
/// (with a byte order mark when `with_bom`). `dirty` leaves it unsaved. The
/// conversion file is the session's now and goes when the session does.
#[tauri::command(async)]
pub fn windowed_open_converted(
  state: State<WindowedState>,
  converts: State<ConvertStore>,
  convert_id: String,
  target: Option<String>,
  encoding: String,
  with_bom: bool,
  dirty: bool,
) -> Result<OpenResult, String> {
  crate::edition::require_full("large-file editing")?;
  let tmp = converts.take(&convert_id)?;
  let (session_id, session, result) = open_converted_session(
    &state.next_id,
    tmp,
    target.map(PathBuf::from),
    encoding,
    with_bom,
    dirty,
  )?;
  state.sessions.lock().unwrap().insert(session_id, session);
  Ok(result)
}
/// `windowed_open_converted` for a file the app had open already (the file at
/// `target`, decoded to `convert_id` by `convert_from_file`): never unsaved, and
/// not refused in the free edition, like `windowed_reopen`.
#[tauri::command(async)]
pub fn windowed_reopen_converted(
  state: State<WindowedState>,
  converts: State<ConvertStore>,
  convert_id: String,
  target: String,
  encoding: String,
  with_bom: bool,
) -> Result<OpenResult, String> {
  let tmp = converts.take(&convert_id)?;
  let (session_id, session, result) = open_converted_session(
    &state.next_id,
    tmp,
    Some(PathBuf::from(target)),
    encoding,
    with_bom,
    false,
  )?;
  state.sessions.lock().unwrap().insert(session_id, session);
  Ok(result)
}
/// Core of `windowed_set_encoding`: waits for a running replace-all, then changes
/// what later saves write.
fn set_encoding_core(
  state: &WindowedState,
  session_id: u64,
  encoding: &str,
  bom: bool,
) -> Result<ConvState, String> {
  if !crate::encoding::is_supported_label(encoding) {
    return Err(format!("unsupported encoding: {encoding}"));
  }
  let mut map = state.lock_idle(session_id)?;
  let session = map
    .get_mut(&session_id)
    .ok_or_else(|| UNKNOWN_SESSION.to_string())?;
  let conv = session
    .conv
    .as_mut()
    .ok_or_else(|| NOT_CONVERTED.to_string())?;
  conv.encoding = encoding.to_string();
  conv.bom = bom;
  Ok(conv.state())
}
/// Change the encoding a converted session saves in. `not-converted` for any other
/// session.
#[tauri::command(async)]
pub fn windowed_set_encoding(
  state: State<WindowedState>,
  session_id: u64,
  encoding: String,
  with_bom: bool,
) -> Result<ConvState, String> {
  set_encoding_core(&state, session_id, &encoding, with_bom)
}
/// Read a session's current checkpoint index, fingerprint, and sampled digest,
/// for the frontend to persist (see `windowed_reopen`).
#[tauri::command]
pub fn windowed_index(
  state: State<WindowedState>,
  session_id: u64,
) -> Result<IndexSnapshot, String> {
  let started = Instant::now();
  log::info!("windowed_index enter: session {session_id}");
  let map = state.sessions.lock().unwrap();
  let session = map
    .get(&session_id)
    .ok_or_else(|| UNKNOWN_SESSION.to_string())?;
  let snapshot = IndexSnapshot {
    index: session.index.clone(),
    fingerprint: session.fingerprint.clone(),
    digest: session.digest.to_string(),
  };
  log::info!(
    "windowed_index exit: session {session_id}, {:?}",
    started.elapsed()
  );
  Ok(snapshot)
}
/// What a session holds now, for a window that takes over a tab: whether it has
/// unsaved changes and its size.
#[derive(Serialize, Debug, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct SessionStats {
  pub dirty: bool,
  pub total_bytes: u64,
  pub total_lines: u64,
}
/// Core of `windowed_stats`.
fn stats_core(state: &WindowedState, session_id: u64) -> Result<SessionStats, String> {
  let map = state.lock_idle(session_id)?;
  let session = map
    .get(&session_id)
    .ok_or_else(|| UNKNOWN_SESSION.to_string())?;
  let stats = session.stats();
  Ok(SessionStats {
    dirty: !stats.clean,
    total_bytes: stats.total_bytes,
    total_lines: stats.total_lines,
  })
}
/// A session's dirty flag and totals, waiting for a running replace-all as every
/// read does.
#[tauri::command(async)]
pub fn windowed_stats(
  state: State<WindowedState>,
  session_id: u64,
) -> Result<SessionStats, String> {
  stats_core(&state, session_id)
}
/// Read the line window `[start_line, end_line)` (0-based, end exclusive) of a
/// session, clamping to the current line range. Returns the window text plus the
/// byte range it spans and the current global statistics. The content must be
/// valid UTF-8 (the file was validated at open and inserts come from JS strings);
/// a decode failure is a defensive error rather than a lossy substitution.
/// `focus`, `also`, `lead` and `view` say which lines matter most when a line is
/// cut, and `keep` which part of a line to show again (see `read_window_result`).
#[allow(clippy::too_many_arguments)]
#[tauri::command(async)]
pub fn windowed_read(
  state: State<WindowedState>,
  session_id: u64,
  start_line: u64,
  end_line: u64,
  focus: Option<Pos>,
  also: Option<Pos>,
  lead: Option<u64>,
  view: Option<[u64; 2]>,
  keep: Option<Vec<Keep>>,
) -> Result<WindowResult, String> {
  let map = state.lock_idle(session_id)?;
  let session = map
    .get(&session_id)
    .ok_or_else(|| UNKNOWN_SESSION.to_string())?;
  let request = WindowRequest {
    focus,
    also,
    lead,
    view,
    keep: keep.unwrap_or_default(),
  };
  read_window_result(&session.table, start_line, end_line, &request, SCAN_CHUNK)
}
/// The most of one line's content a window holds (1 MiB), plus up to 3 bytes
/// where a cut is moved to a character boundary.
const LINE_CAP_BYTES: u64 = 1024 * 1024;
/// The most content the lines other than the focus line hold together (2 MiB).
const WINDOW_BUDGET_BYTES: u64 = 2 * 1024 * 1024;
/// The most one read of loaded content asks for: a capped line, its alignment
/// bytes and its break.
const READ_MAX: u64 = LINE_CAP_BYTES + 5;
/// Protocol error string of a `keep` entry that does not set exactly one of
/// `start` and `end`.
const BAD_KEEP: &str = "bad-keep";
/// Stands for the bytes of a line a window does not hold.
const PLACEHOLDER: &str = "\u{FFFC}";
/// A part of a line the next read shows again: from byte `start` of the line's
/// content, or up to byte `end`. Exactly one is set.
#[derive(Deserialize, Clone, Copy, Debug)]
pub struct Keep {
  /// The global line.
  pub line: u64,
  pub start: Option<u64>,
  pub end: Option<u64>,
}
/// What a window read is made for: the lines whose text matters most.
#[derive(Default, Debug)]
struct WindowRequest {
  focus: Option<Pos>,
  also: Option<Pos>,
  lead: Option<u64>,
  view: Option<[u64; 2]>,
  keep: Vec<Keep>,
}
/// The lines of a window a read is made for, counted from its first line.
#[derive(Default, Debug)]
struct Lines {
  focus: Option<usize>,
  /// A line other than the focus line.
  also: Option<usize>,
  /// A line other than the focus line; the line of `also` ranks before it.
  lead: Option<usize>,
  /// `[first, end)`, not empty.
  view: Option<(usize, usize)>,
}

impl Lines {
  /// The line the others are ranked by distance from.
  fn centre(&self) -> usize {
    self
      .focus
      .or(self.also)
      .or(self.view.map(|(first, end)| first + (end - first - 1) / 2))
      .unwrap_or(0)
  }
  fn group(&self, line: usize) -> u8 {
    if self.focus == Some(line) {
      0
    } else if self.also == Some(line) {
      1
    } else if self.lead == Some(line) {
      2
    } else if self
      .view
      .is_some_and(|(first, end)| line >= first && line < end)
    {
      3
    } else {
      4
    }
  }
}
/// The lines of a window of `count` lines in the order they are given their
/// share: the focus line, the line of `also`, the `lead` line, the lines of
/// `view`, the others; within a group by distance from the centre, the later
/// line first on a tie.
fn priority_order(count: usize, lines: &Lines) -> Vec<usize> {
  let centre = lines.centre();
  let mut order: Vec<usize> = (0..count).collect();
  order.sort_by_key(|&i| (lines.group(i), i.abs_diff(centre), std::cmp::Reverse(i)));
  order
}
/// How many bytes of each line (of content length `lens`) a window holds. The
/// focus line takes at most the line cap; every other line also takes only what
/// is left of the budget.
fn allocate(lens: &[u64], lines: &Lines) -> Vec<u64> {
  let mut given = vec![0u64; lens.len()];
  let mut left = WINDOW_BUDGET_BYTES;
  for i in priority_order(lens.len(), lines) {
    let want = lens[i].min(LINE_CAP_BYTES);
    if lines.focus == Some(i) {
      given[i] = want;
    } else {
      let share = want.min(left);
      left -= share;
      given[i] = share;
    }
  }
  given
}
/// Where the segment of a cut line is put, in bytes of the line's content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
  /// Around one byte.
  Centre(u64),
  /// Around two bytes that both stay inside: `lo <= hi`.
  Span(u64, u64),
  /// From a byte on.
  Start(u64),
  /// Up to a byte.
  End(u64),
}
/// The left cut of a segment of `a` bytes (`0 < a < len`) of a line of `len`
/// bytes, before it is moved to a character boundary, and the end it is
/// anchored to: `Some` for a segment that reaches an end it was given or the end
/// of the line, whose right cut is that end, `None` otherwise (its right cut is
/// the left cut after alignment plus `a`).
fn raw_cuts(len: u64, a: u64, place: Place) -> (u64, Option<u64>) {
  let reach = |left: i64| -> (u64, Option<u64>) {
    if left <= 0 {
      (0, None)
    } else if left as u64 + a >= len {
      (len - a, Some(len))
    } else {
      (left as u64, None)
    }
  };
  let half = (a / 2) as i64;
  match place {
    Place::Centre(c) => reach(c.min(len) as i64 - half),
    Place::Span(lo, hi) => {
      let (lo, hi) = (lo.min(len) as i64, hi.min(len) as i64);
      // The left cut may move down by 3 bytes; the far end must still fit.
      let centred = lo + (hi - lo) / 2 - half;
      reach(centred.max(hi + 3 - a as i64))
    }
    Place::Start(start) => reach(start.min(len) as i64),
    Place::End(end) => {
      let end = end.min(len);
      if end < a {
        (0, None)
      } else {
        (end - a, Some(end))
      }
    }
  }
}
/// One line of a window: where its content starts, and the lengths of its
/// content and of its break (0 for the last line of the text).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct LineSpan {
  start: u64,
  len: u64,
  brk: u64,
}
/// The lines of the text `[from, to)` by the line rule, found in reads of at
/// most `chunk` bytes. The text ends at a line start, or, with `last_line`, is
/// followed by a last line without a break (possibly an empty one).
fn scan_lines(
  table: &Table,
  from: u64,
  to: u64,
  last_line: bool,
  chunk: usize,
) -> Result<Vec<LineSpan>, String> {
  let chunk = chunk.max(1) as u64;
  let mut spans = Vec::new();
  let mut line_start = from;
  // A `\r` whose next byte, which makes it a break of its own or not, is unseen.
  let mut pending_cr: Option<u64> = None;
  let mut at = from;
  while at < to {
    let upto = (at + chunk).min(to);
    for (i, &b) in table.read(at, upto)?.iter().enumerate() {
      let o = at + i as u64;
      if let Some(cr) = pending_cr.take() {
        if b == b'\n' {
          spans.push(LineSpan {
            start: line_start,
            len: cr - line_start,
            brk: 2,
          });
          line_start = o + 1;
          continue;
        }
        spans.push(LineSpan {
          start: line_start,
          len: cr - line_start,
          brk: 1,
        });
        line_start = cr + 1;
      }
      if b == b'\n' {
        spans.push(LineSpan {
          start: line_start,
          len: o - line_start,
          brk: 1,
        });
        line_start = o + 1;
      } else if b == b'\r' {
        pending_cr = Some(o);
      }
    }
    at = upto;
  }
  // A window ends at a line start, so a `\r` that ends it is a break.
  if let Some(cr) = pending_cr {
    spans.push(LineSpan {
      start: line_start,
      len: cr - line_start,
      brk: 1,
    });
    line_start = cr + 1;
  }
  if last_line {
    spans.push(LineSpan {
      start: line_start,
      len: to - line_start,
      brk: 0,
    });
  } else if line_start != to {
    return Err(LINE_MISMATCH.to_string());
  }
  Ok(spans)
}
/// Protocol error string of a window whose bytes do not hold the lines the table
/// counts.
const LINE_MISMATCH: &str = "line-count-mismatch";
/// UTF-16 units in `[from, to)`, counted in reads of at most `chunk` bytes.
fn units_between(table: &Table, from: u64, to: u64, chunk: usize) -> Result<u64, String> {
  let chunk = chunk.max(1) as u64;
  let (mut at, mut units) = (from, 0u64);
  while at < to {
    let upto = (at + chunk).min(to);
    units += utf16_units(&table.read(at, upto)?);
    at = upto;
  }
  Ok(units)
}
/// `at`, moved down to the start of the character it lies in; `floor` and `end`
/// bound the line's content.
fn align_down(table: &Table, floor: u64, end: u64, at: u64) -> Result<u64, String> {
  if at <= floor || at >= end {
    return Ok(at.clamp(floor, end));
  }
  let lo = at.saturating_sub(3).max(floor);
  let bytes = table.read(lo, at + 1)?;
  let mut i = (at - lo) as usize;
  while i > 0 && (0x80..0xC0).contains(&bytes[i]) {
    i -= 1;
  }
  Ok(lo + i as u64)
}
/// The text and holes of a window being put together. Loaded bytes that follow
/// each other are read together.
struct Assembly {
  bytes: Vec<u8>,
  holes: Vec<Hole>,
  run: Option<(u64, u64)>,
}

impl Assembly {
  fn loaded(&mut self, table: &Table, from: u64, to: u64) -> Result<(), String> {
    if from >= to {
      return Ok(());
    }
    if let Some(run) = self.run.as_mut() {
      if run.1 == from {
        run.1 = to;
        return Ok(());
      }
    }
    self.flush(table)?;
    self.run = Some((from, to));
    Ok(())
  }
  fn flush(&mut self, table: &Table) -> Result<(), String> {
    if let Some((mut at, to)) = self.run.take() {
      while at < to {
        let upto = (at + READ_MAX).min(to);
        self.bytes.extend_from_slice(&table.read(at, upto)?);
        at = upto;
      }
    }
    Ok(())
  }
  fn placeholder(&mut self, hole: Hole) {
    self.bytes.extend_from_slice(PLACEHOLDER.as_bytes());
    self.holes.push(hole);
  }
}
/// The window `[start_line, end_line)` of `table`, clamped to its line range.
/// A line longer than its share is cut (see `allocate` and `raw_cuts`): its text
/// holds a placeholder for each part left out, with a `Hole` to match. `chunk`
/// bounds the reads that scan a line or count its units.
fn read_window_result(
  table: &Table,
  start_line: u64,
  end_line: u64,
  req: &WindowRequest,
  chunk: usize,
) -> Result<WindowResult, String> {
  if req
    .keep
    .iter()
    .any(|k| k.start.is_some() == k.end.is_some())
  {
    return Err(BAD_KEEP.to_string());
  }
  let total_lines = table.line_count();
  let total_bytes = table.len();
  let start_line = start_line.min(total_lines);
  let end_line = end_line.clamp(start_line, total_lines);
  let start_offset = line_offset(table, start_line)?;
  let end_offset = line_offset(table, end_line)?;
  let prev_lone_cr = start_offset > 0 && table.read(start_offset - 1, start_offset)? == b"\r";
  let next_is_lf = end_offset < total_bytes && table.read(end_offset, end_offset + 1)? == b"\n";
  let result = |text: String, holes: Vec<Hole>| WindowResult {
    text,
    start_offset,
    end_offset,
    start_line,
    total_lines,
    total_bytes,
    prev_lone_cr,
    next_is_lf,
    holes,
  };
  if start_line == end_line {
    return Ok(result(String::new(), Vec::new()));
  }
  let spans = scan_lines(
    table,
    start_offset,
    end_offset,
    end_line == total_lines,
    chunk,
  )?;
  if spans.len() as u64 != end_line - start_line {
    return Err(LINE_MISMATCH.to_string());
  }
  let local =
    |line: u64| (line >= start_line && line < end_line).then(|| (line - start_line) as usize);
  let focus = req.focus.and_then(|p| local(p.line).map(|i| (i, p)));
  let also = req.also.and_then(|p| local(p.line).map(|i| (i, p)));
  let focus_line = focus.map(|f| f.0);
  let also_line = also.map(|a| a.0).filter(|&i| Some(i) != focus_line);
  let lines = Lines {
    focus: focus_line,
    also: also_line,
    lead: req.lead.and_then(local).filter(|&i| Some(i) != focus_line),
    view: req.view.and_then(|[first, end]| {
      let (first, end) = (first.max(start_line), end.min(end_line));
      (first < end).then(|| ((first - start_line) as usize, (end - start_line) as usize))
    }),
  };
  let lens: Vec<u64> = spans.iter().map(|s| s.len).collect();
  let shares = allocate(&lens, &lines);
  let centre = lines.centre();
  let mut keeps: HashMap<usize, &Keep> = HashMap::new();
  for k in &req.keep {
    if let Some(i) = local(k.line) {
      keeps.insert(i, k);
    }
  }
  let byte_of = |i: usize, pos: &Pos| -> Result<u64, String> {
    let s = &spans[i];
    let at = pos_to_offset_chunked(table, pos, chunk)?;
    Ok(at.saturating_sub(s.start).min(s.len))
  };
  let mut asm = Assembly {
    bytes: Vec::new(),
    holes: Vec::new(),
    run: None,
  };
  for (i, s) in spans.iter().enumerate() {
    let share = shares[i];
    let content_end = s.start + s.len;
    if share >= s.len {
      asm.loaded(table, s.start, content_end + s.brk)?;
      continue;
    }
    let (left, right) = if share == 0 {
      (s.start, s.start)
    } else {
      let place = if let Some((_, fp)) = focus.filter(|f| f.0 == i) {
        let at = byte_of(i, &fp)?;
        match also.filter(|a| a.0 == i) {
          Some((_, ap)) => {
            let other = byte_of(i, &ap)?;
            let (lo, hi) = (at.min(other), at.max(other));
            if share >= 3 && hi - lo <= share - 3 {
              Place::Span(lo, hi)
            } else {
              Place::Centre(at)
            }
          }
          None => Place::Centre(at),
        }
      } else if let Some((_, ap)) = also.filter(|a| a.0 == i) {
        Place::Centre(byte_of(i, &ap)?)
      } else if let Some(k) = keeps.get(&i) {
        match k.start {
          Some(start) => Place::Start(start),
          None => Place::End(k.end.unwrap_or(s.len)),
        }
      } else if i < centre {
        Place::End(s.len)
      } else {
        Place::Start(0)
      };
      let (cut, anchor) = raw_cuts(s.len, share, place);
      let l = align_down(table, s.start, content_end, s.start + cut)?;
      let r = match anchor {
        Some(end) => align_down(table, s.start, content_end, s.start + end)?,
        None => align_down(table, s.start, content_end, l + share)?,
      };
      if r > l {
        (l, r)
      } else {
        (s.start, s.start)
      }
    };
    let flags = (
      share < s.len.min(LINE_CAP_BYTES),
      lines.view.is_some_and(|(first, end)| i >= first && i < end),
    );
    let hole = |at: u64, bytes: u64, units: u64| Hole {
      line: i as u64,
      at,
      bytes,
      units,
      budget: flags.0,
      in_view: flags.1,
    };
    asm.flush(table)?;
    if left > s.start {
      let units = units_between(table, s.start, left, chunk)?;
      asm.placeholder(hole(0, left - s.start, units));
    }
    let mut at = u64::from(left > s.start);
    if right > left {
      let segment = table.read(left, right)?;
      at += utf16_units(&segment);
      asm.bytes.extend_from_slice(&segment);
    }
    if right < content_end {
      let units = units_between(table, right, content_end, chunk)?;
      asm.placeholder(hole(at, content_end - right, units));
    }
    asm.loaded(table, content_end, content_end + s.brk)?;
  }
  asm.flush(table)?;
  let text = String::from_utf8(asm.bytes).map_err(|_| NOT_UTF8.to_string())?;
  Ok(result(text, asm.holes))
}
/// The window `[start_line, end_line)` of `table` as it was before lines were
/// cut: every line whole.
#[cfg(test)]
fn read_window_whole(
  table: &Table,
  start_line: u64,
  end_line: u64,
) -> Result<WindowResult, String> {
  let total_lines = table.line_count();
  let total_bytes = table.len();
  let start_line = start_line.min(total_lines);
  let end_line = end_line.clamp(start_line, total_lines);
  let start_offset = line_offset(table, start_line)?;
  let end_offset = line_offset(table, end_line)?;
  let bytes = table.read(start_offset, end_offset)?;
  let text = String::from_utf8(bytes).map_err(|_| NOT_UTF8.to_string())?;
  let prev_lone_cr = start_offset > 0 && table.read(start_offset - 1, start_offset)? == b"\r";
  let next_is_lf = end_offset < total_bytes && table.read(end_offset, end_offset + 1)? == b"\n";
  Ok(WindowResult {
    text,
    start_offset,
    end_offset,
    start_line,
    total_lines,
    total_bytes,
    prev_lone_cr,
    next_is_lf,
    holes: Vec::new(),
  })
}
/// Core of `windowed_apply`: waits for a running replace-all, then applies.
fn apply_core(
  state: &WindowedState,
  session_id: u64,
  edits: Vec<Edit>,
  new_group: bool,
) -> Result<DocStats, String> {
  let mut map = state.lock_idle(session_id)?;
  let session = map
    .get_mut(&session_id)
    .ok_or_else(|| UNKNOWN_SESSION.to_string())?;
  let stats = session.apply(edits, new_group, state.spill_ctx().as_ref())?;
  settle_after(state, map, session_id, &mut || {});
  Ok(stats)
}
/// Core of `windowed_undo`: waits for a running replace-all, then undoes.
fn undo_core(state: &WindowedState, session_id: u64) -> Result<UndoResult, String> {
  let mut map = state.lock_idle(session_id)?;
  let session = map
    .get_mut(&session_id)
    .ok_or_else(|| UNKNOWN_SESSION.to_string())?;
  if session.history_plan(false).is_some() {
    drop(map);
    return history_pass(
      state,
      session_id,
      false,
      SCAN_CHUNK,
      CHECKPOINT_INTERVAL,
      &mut |_| {},
    );
  }
  let result = session.undo(state.spill_ctx().as_ref())?;
  settle_after(state, map, session_id, &mut || {});
  Ok(result)
}
/// Core of `windowed_redo`: waits for a running replace-all, then redoes.
fn redo_core(state: &WindowedState, session_id: u64) -> Result<UndoResult, String> {
  let mut map = state.lock_idle(session_id)?;
  let session = map
    .get_mut(&session_id)
    .ok_or_else(|| UNKNOWN_SESSION.to_string())?;
  if session.history_plan(true).is_some() {
    drop(map);
    return history_pass(
      state,
      session_id,
      true,
      SCAN_CHUNK,
      CHECKPOINT_INTERVAL,
      &mut |_| {},
    );
  }
  let result = session.redo(state.spill_ctx().as_ref())?;
  settle_after(state, map, session_id, &mut || {});
  Ok(result)
}
/// Apply a batch of global-coordinate replaces to a session. The caller guarantees
/// the edits are mutually non-overlapping and all expressed in the same pre-apply
/// coordinate space; applying them by descending `start` keeps every earlier
/// edit's coordinates valid. All bounds are validated before any mutation, so an
/// out-of-range edit rejects the whole batch and leaves the session untouched.
/// `new_group` controls undo coalescing (see `Session::apply`).
///
/// `sel_before` is the selection held before the edit, which an undo of its step
/// puts back. `compose` marks an edit of an input composition after its first,
/// which joins the step before it even when a selection was held after that one;
/// `fuse` marks the first text typed after a delete of a selection too large for
/// a window, which enters as one replacement with that delete.
#[tauri::command(async)]
pub fn windowed_apply(
  state: State<WindowedState>,
  session_id: u64,
  edits: Vec<Edit>,
  new_group: bool,
  sel_before: Option<StepSel>,
  compose: Option<bool>,
  fuse: Option<bool>,
) -> Result<DocStats, String> {
  let _pending = state.hold_pending(
    session_id,
    Pending {
      start: sel_before,
      compose: compose.unwrap_or(false),
      fuse: fuse.unwrap_or(false),
    },
  )?;
  apply_core(&state, session_id, edits, new_group)
}
/// Core of `windowed_note_selection`: `sel` is the first selection held after the
/// change of the newest undo step, when that step has none yet.
fn note_selection_core(state: &WindowedState, session_id: u64, sel: StepSel) -> Result<(), String> {
  let mut map = state.lock_idle(session_id)?;
  let session = map
    .get_mut(&session_id)
    .ok_or_else(|| UNKNOWN_SESSION.to_string())?;
  let current = session.sel.clone();
  if let Some(top) = session.undo_stack.last_mut() {
    if top.sel_after.is_none() {
      top.sel_after = Some(HeldSet {
        set: current,
        main_sel: Some(sel),
      });
    }
  }
  Ok(())
}
/// Record the selection the user moved away from after the newest undo step's
/// change: an undo of that step then redoes to it, and the step takes no later
/// change.
#[tauri::command(async)]
pub fn windowed_note_selection(
  state: State<WindowedState>,
  session_id: u64,
  sel: StepSel,
) -> Result<(), String> {
  note_selection_core(&state, session_id, sel)
}
/// `windowed_sel_replace` with a `sel_generation` other than the session's: the
/// selection moved since it was read, and nothing is changed.
pub(crate) const SEL_CHANGED: &str = "sel-changed";
/// A range of the selection as the core holds it: `from` and `to` as
/// CodeMirror's `SelectionRange` has them (`from` can lie after `to` in a range
/// that lay inside a replaced text), whether the anchor is the upper one, and the
/// flags and goal column. Never derived from an anchor and a head, so any range
/// the core can hold comes back as it went.
#[derive(Serialize, Deserialize, Clone, Debug, PartialEq)]
pub struct WireRange {
  pub from: Pos,
  pub to: Pos,
  #[serde(default)]
  pub inverted: bool,
  #[serde(default)]
  pub assoc: i8,
  #[serde(default)]
  pub bidi: Option<u8>,
  #[serde(default)]
  pub undirectional: bool,
  #[serde(default)]
  pub goal: Option<f64>,
  /// In an answer: `from`, or `to`, lies outside the lines asked for.
  #[serde(default)]
  pub from_outside: bool,
  #[serde(default)]
  pub to_outside: bool,
}
/// What `windowed_sel_in` answers.
#[derive(Serialize, Debug)]
pub struct SelIn {
  pub ranges: Vec<WireRange>,
  /// Ranges in the whole set.
  pub count: u64,
  /// Index of the main range in the whole set.
  pub main: u64,
  /// Index in `ranges` of the main range, when it is among them.
  pub main_in: Option<u64>,
  pub sel_generation: u64,
}
/// What the commands that write the selection answer.
#[derive(Serialize, Debug)]
pub struct SelState {
  pub count: u64,
  pub main: u64,
  pub sel_generation: u64,
}
/// The byte offsets `[lo, hi]` of lines `start_line..=end_line`: the first byte of
/// the first, and the end of the last before its break.
fn lines_span<D: Doc + ?Sized>(
  doc: &D,
  start_line: u64,
  end_line: u64,
) -> Result<(u64, u64), String> {
  if start_line > end_line {
    return Err("bad line range".to_string());
  }
  let lo = doc_line_offset(doc, start_line)?;
  let hi = if end_line + 1 >= doc.lines()? {
    doc.size()?
  } else {
    let next = doc.line_start(end_line + 1)?;
    let back = if next >= 2 && doc.read(next - 2, next)? == b"\r\n" {
      2
    } else {
      1
    };
    next - back
  };
  Ok((lo, hi.max(lo)))
}
/// Core of `windowed_sel_in`: the session is busy; the lines are found and the
/// set is searched with the lock released.
fn sel_in_core(
  state: &WindowedState,
  session_id: u64,
  start_line: u64,
  end_line: u64,
  chunk: usize,
  between: &mut dyn FnMut(usize),
) -> Result<SelIn, String> {
  let (generation, _busy) = begin_pass(state, state.lock_idle(session_id)?, session_id)?;
  let (mut set, sel_generation) = {
    let mut map = state.sessions.lock().unwrap();
    let session = map
      .get_mut(&session_id)
      .ok_or_else(|| UNKNOWN_SESSION.to_string())?;
    let cache = session.sel.take_cache();
    let mut set = session.sel.clone();
    set.put_cache(cache);
    (set, session.sel_generation)
  };
  let doc = Unlocked::new(state, session_id, generation, between);
  let mut pause = || doc.pause();
  let (lo, hi) = lines_span(&doc, start_line, end_line)?;
  let located = set.touching(lo, hi, &mut pause)?;
  let found = set.found_ranges(&located, &mut pause)?;
  let mut ranges = Vec::with_capacity(found.len());
  for range in &found {
    ranges.push(WireRange {
      from: pos_chunked(&doc, range.from, chunk)?,
      to: pos_chunked(&doc, range.to, chunk)?,
      inverted: range.inverted,
      assoc: range.assoc,
      bidi: range.bidi,
      undirectional: range.undirectional,
      goal: range.goal,
      from_outside: range.from < lo || range.from > hi,
      to_outside: range.to < lo || range.to > hi,
    });
  }
  let main = set.main();
  let answer = SelIn {
    ranges,
    count: set.len(),
    main,
    main_in: located.position(main),
    sel_generation,
  };
  let mut map = state.sessions.lock().unwrap();
  if let Some(session) = map.get_mut(&session_id) {
    if session.sel_generation == sel_generation {
      session.sel.put_cache(set.take_cache());
    }
  }
  Ok(answer)
}
/// The ranges the lines `start_line..=end_line` of `session_id` hold: those that
/// touch them, with the flags of the ends that lie outside, the count of the whole
/// set, and the main index. Async, as it reads the set a block at a time.
#[tauri::command(async)]
pub fn windowed_sel_in(
  state: State<WindowedState>,
  session_id: u64,
  start_line: u64,
  end_line: u64,
) -> Result<SelIn, String> {
  sel_in_core(
    &state,
    session_id,
    start_line,
    end_line,
    SCAN_CHUNK,
    &mut |_| {},
  )
}
/// Core of `windowed_sel_replace`: the session is busy; the ends are located and
/// the set rewritten with the lock released, and installed if the selection is the
/// one `sel_generation` names.
#[allow(clippy::too_many_arguments)]
fn sel_replace_core(
  state: &WindowedState,
  session_id: u64,
  start_line: u64,
  end_line: u64,
  ranges: &[WireRange],
  main_in: Option<u64>,
  sel_generation: u64,
  chunk: usize,
  between: &mut dyn FnMut(usize),
) -> Result<SelState, String> {
  let (generation, _busy) = begin_pass(state, state.lock_idle(session_id)?, session_id)?;
  let mut set = {
    let map = state.sessions.lock().unwrap();
    let session = map
      .get(&session_id)
      .ok_or_else(|| UNKNOWN_SESSION.to_string())?;
    if session.sel_generation != sel_generation {
      return Err(SEL_CHANGED.to_string());
    }
    session.sel.clone()
  };
  let doc = Unlocked::new(state, session_id, generation, between);
  let mut pause = || doc.pause();
  let (lo, hi) = lines_span(&doc, start_line, end_line)?;
  let mut new = Vec::with_capacity(ranges.len());
  for wire in ranges {
    let range = SelRange {
      from: pos_to_offset_chunked(&doc, &wire.from, chunk)?,
      to: pos_to_offset_chunked(&doc, &wire.to, chunk)?,
      inverted: wire.inverted,
      assoc: wire.assoc,
      bidi: wire.bidi,
      undirectional: wire.undirectional,
      goal: wire.goal,
    };
    if range.from.min(range.to) > hi || range.from.max(range.to) < lo {
      return Err("a range outside the lines".to_string());
    }
    new.push(range);
  }
  let found = set.touching(lo, hi, &mut pause)?;
  let ctx = state.spill_ctx();
  let next = set.replaced(
    &found,
    &new,
    main_in.map(|at| at as usize),
    ctx.as_ref(),
    &mut pause,
  )?;
  let (count, main) = (next.len(), next.main());
  install(state, session_id, generation, |s| {
    if s.sel_generation != sel_generation {
      return Err(SEL_CHANGED.to_string());
    }
    s.set_sel(next);
    Ok(SelState {
      count,
      main,
      sel_generation: s.sel_generation,
    })
  })
}
/// Replace the ranges that touch lines `start_line..=end_line` by `ranges` (each
/// must touch them; an end may lie outside), merge as CodeMirror does, and make
/// the range `main_in` of `ranges` the main one; without it the main range stays,
/// and one that is replaced is an error. `SEL_CHANGED` when `sel_generation` is not
/// the session's: nothing is changed then.
#[tauri::command(async)]
pub fn windowed_sel_replace(
  state: State<WindowedState>,
  session_id: u64,
  start_line: u64,
  end_line: u64,
  ranges: Vec<WireRange>,
  main_in: Option<u64>,
  sel_generation: u64,
) -> Result<SelState, String> {
  sel_replace_core(
    &state,
    session_id,
    start_line,
    end_line,
    &ranges,
    main_in,
    sel_generation,
    SCAN_CHUNK,
    &mut |_| {},
  )
}
/// Core of `windowed_sel_set_one`.
fn sel_set_one_core(
  state: &WindowedState,
  session_id: u64,
  range: &WireRange,
  chunk: usize,
) -> Result<SelState, String> {
  let mut map = state.lock_idle(session_id)?;
  let session = map
    .get_mut(&session_id)
    .ok_or_else(|| UNKNOWN_SESSION.to_string())?;
  let one = SelRange {
    from: pos_to_offset_chunked(&session.table, &range.from, chunk)?,
    to: pos_to_offset_chunked(&session.table, &range.to, chunk)?,
    inverted: range.inverted,
    assoc: range.assoc,
    bidi: range.bidi,
    undirectional: range.undirectional,
    goal: range.goal,
  };
  let set = SelSet::from_ranges(session.sel.layout(), state.spill_ctx().as_ref(), &[one], 0)?;
  session.set_sel(set);
  Ok(SelState {
    count: 1,
    main: 0,
    sel_generation: session.sel_generation,
  })
}
/// Make `range` the whole selection.
#[tauri::command(async)]
pub fn windowed_sel_set_one(
  state: State<WindowedState>,
  session_id: u64,
  range: WireRange,
) -> Result<SelState, String> {
  sel_set_one_core(&state, session_id, &range, SCAN_CHUNK)
}
/// Undo the newest edit group: apply its inverse into the piece table and move it
/// to the redo stack. Returns the applied global-byte edits (for the frontend to
/// mirror into its window) plus the jump-to-change line and fresh statistics. An
/// empty undo stack returns the `NOTHING_TO_UNDO` protocol error for a silent skip.
/// A step that recorded the selection before it returns it as `restored`. Without
/// one, `track` (a selection's two ends) is returned mapped through the change.
#[tauri::command(async)]
pub fn windowed_undo(
  state: State<WindowedState>,
  session_id: u64,
  track: Option<[Pos; 2]>,
) -> Result<UndoResult, String> {
  history_core(
    &state,
    session_id,
    false,
    track.as_ref(),
    SCAN_CHUNK,
    CHECKPOINT_INTERVAL,
    &mut |_| {},
  )
}
/// Redo the newest undone group (inverse of `windowed_undo`). An empty redo stack
/// returns the `NOTHING_TO_REDO` protocol error for a silent skip.
#[tauri::command(async)]
pub fn windowed_redo(
  state: State<WindowedState>,
  session_id: u64,
  track: Option<[Pos; 2]>,
) -> Result<UndoResult, String> {
  history_core(
    &state,
    session_id,
    true,
    track.as_ref(),
    SCAN_CHUNK,
    CHECKPOINT_INTERVAL,
    &mut |_| {},
  )
}
/// A save of a session over a conversion file that has no path of its own to go
/// to.
const NO_TARGET: &str = "no-target";
/// `windowed_set_encoding` on a session that is not over a conversion file.
const NOT_CONVERTED: &str = "not-converted";
/// Stream a session's document into a staged file (exclusive, so a colliding
/// staged name fails loudly), fsync it, then put it in `target`'s place.
/// Discards the staged file on any failure before the swap, so a failed save
/// never leaves a partial file behind. With `encoded` (an encoding and whether it
/// has a byte order mark) the text is written in that encoding, `buf` bytes at a
/// time.
///
/// Staging goes through `fs_ops` rather than straight to a sibling temp so this
/// writer answers a sandboxed destination folder the same way an ordinary save
/// does — a large file the user opened by hand is otherwise unsavable.
fn write_document(
  session: &Session,
  label: &str,
  target: &Path,
  buf: usize,
  encoded: Option<(&str, bool)>,
) -> Result<(), String> {
  crate::fs_ops::replace_with(target, label, true, None, |out| {
    match encoded {
      None => session.table.write_all(out, buf)?,
      Some((encoding, bom)) => {
        let mut writer = EncodeWriter::new(&mut *out, Encoder::new(encoding, bom)?);
        session.table.write_all(&mut writer, buf)?;
        writer.finish()?;
      }
    }
    // fsync the data before the swap so a crash cannot leave a truncated file.
    // ponytail: file-level fsync only, no parent-dir fsync, unlike the
    // atomic-write path in fs_ops.
    out.sync_all().map_err(|e| e.to_string())
  })
}
/// The text of `table` in a new conversion file in the folder of `beside`.
fn copy_to_tmp(table: &Table, beside: &Path, buf: usize) -> Result<TmpFile, String> {
  let dir = beside.parent().ok_or_else(no_folder)?;
  let (mut file, tmp) = TmpFile::create(dir).map_err(|e| e.to_string())?;
  table.write_all(&mut file, buf)?;
  file.sync_all().map_err(|e| e.to_string())?;
  Ok(tmp)
}
/// Save a session to disk, then rebase it onto the written file. When `expected`
/// is supplied it is compared against the session file's current on-disk
/// fingerprint (out-of-band edit detection, same semantics as range-edit); a
/// mismatch returns the `FINGERPRINT_MISMATCH` protocol error and writes nothing.
/// `path_override` writes to a different path (save-as); the session then tracks
/// that path. After a successful write the session is rebased by rescanning the
/// output (new file handle, line index, fingerprint; pieces reset to a single
/// original run).
///
/// A session over a conversion file writes the encoding it was given: the text is
/// checked first and `unmappable` leaves everything as it was. Written as plain
/// UTF-8 it is rebased on the target like any session, and the conversion file is
/// deleted; in any other encoding the target cannot be read back, so the session
/// is rebased on a fresh conversion file of the same text.
fn save_session(
  session: &mut Session,
  expected: Option<Fingerprint>,
  path_override: Option<PathBuf>,
) -> Result<SaveResult, String> {
  save_session_with(session, expected, path_override, SCAN_BUF)
}
fn save_session_with(
  session: &mut Session,
  expected: Option<Fingerprint>,
  path_override: Option<PathBuf>,
  buf: usize,
) -> Result<SaveResult, String> {
  if path_override.is_none() && session.conv.as_ref().is_some_and(|c| !c.in_place) {
    return Err(NO_TARGET.to_string());
  }
  let target = path_override.unwrap_or_else(|| session.path.clone());
  if let Some(exp) = expected {
    // `expected` means "the file I'm about to overwrite should still look
    // like this", so the fingerprint check must run against `target`, the
    // file this call is about to overwrite — not `session.path`, which with
    // `path_override` set is a different file entirely. A target that does
    // not exist (or cannot be stat'd) counts as a mismatch rather than
    // surfacing a raw I/O error: it no longer looks like what was expected.
    let matches = fingerprint_of(&target)
      .map(|current| current == exp)
      .unwrap_or(false);
    if !matches {
      return Err(FINGERPRINT_MISMATCH.to_string());
    }
  }
  // What a converted session writes, found out before anything is written.
  let mut written: Option<(String, bool)> = None;
  let mut next: Option<TmpFile> = None;
  if let Some(conv) = &session.conv {
    convert::precheck(&conv.encoding, conv.bom, |mut out| {
      session.table.write_all(&mut out, buf)
    })?;
    if !convert::is_plain_utf8(&conv.encoding, conv.bom) {
      written = Some((conv.encoding.clone(), conv.bom));
      next = Some(copy_to_tmp(&session.table, conv.tmp.path(), buf)?);
    }
  }
  // The staged file lives in the destination directory so the final rename
  // stays on one filesystem (and is therefore atomic). The nanosecond label
  // keeps staged names distinct across runs; staging exclusively turns any
  // residual collision into an error.
  let nanos = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .map(|d| d.as_nanos())
    .unwrap_or(0);
  let encoded = written.as_ref().map(|(label, bom)| (label.as_str(), *bom));
  write_document(
    session,
    &format!(".windowed-{nanos}"),
    &target,
    buf,
    encoded,
  )?;
  // Rebase onto the freshly written file: rescan for line index + fingerprint and
  // reset the piece table to a single original run over the new bytes.
  // ponytail: full O(size) rescan on every save. Fine at these file sizes; if it
  // ever dominates, carry the new line index forward from the in-memory pieces
  // instead of rereading the whole file.
  let base = next.as_ref().map_or(target.as_path(), |tmp| tmp.path());
  let (table, total_bytes, mut fingerprint, index, digest) = build_table(base)?;
  if next.is_some() {
    fingerprint = fingerprint_of(&target)?;
  }
  let total_lines = table.line_count();
  // The old table, layers included, is dropped here: the saved file now holds
  // the flattened content, and a change list goes once no journal entry refers
  // to it either.
  session.table = table;
  // Only now, with the old table gone, can the old conversion file be deleted.
  session.conv = match (written, next) {
    (Some((encoding, bom)), Some(tmp)) => Some(Converted {
      tmp,
      in_place: true,
      encoding,
      bom,
    }),
    _ => None,
  };
  session.path = target;
  session.fingerprint = fingerprint.clone();
  session.index = index;
  session.digest = digest;
  session.generation += 1;
  session.saved_state_id = session.state_id;
  session.seal_group = true;
  Ok(SaveResult {
    fingerprint,
    total_bytes,
    total_lines,
    clean: true,
    generation: session.generation,
    conv: session.conv.as_ref().map(Converted::state),
  })
}
/// Core of `windowed_save`: waits for a running replace-all, then saves.
fn save_core(
  state: &WindowedState,
  session_id: u64,
  expected: Option<Fingerprint>,
  path_override: Option<PathBuf>,
) -> Result<SaveResult, String> {
  let mut map = state.lock_idle(session_id)?;
  let session = map
    .get_mut(&session_id)
    .ok_or_else(|| UNKNOWN_SESSION.to_string())?;
  save_session(session, expected, path_override)
}

#[tauri::command(async)]
pub fn windowed_save(
  state: State<WindowedState>,
  session_id: u64,
  expected: Option<Fingerprint>,
  path_override: Option<String>,
) -> Result<SaveResult, String> {
  let started = Instant::now();
  log::info!("windowed_save enter: session {session_id}");
  let result = save_core(
    &state,
    session_id,
    expected,
    path_override.map(PathBuf::from),
  );
  log::info!(
    "windowed_save exit: session {session_id}, ok={}, {:?}",
    result.is_ok(),
    started.elapsed()
  );
  result
}
/// Core of `windowed_set_path`: waits for a running replace-all, then points the
/// session at `path`. The file's bytes are the same, so its index, digest and
/// fingerprint stay valid.
fn set_path_core(state: &WindowedState, session_id: u64, path: PathBuf) -> Result<(), String> {
  let mut map = state.lock_idle(session_id)?;
  let session = map
    .get_mut(&session_id)
    .ok_or_else(|| UNKNOWN_SESSION.to_string())?;
  session.path = path;
  Ok(())
}
/// The file a session edits was renamed or moved: later saves and conflict
/// checks go to `path`. Nothing is read or written.
#[tauri::command(async)]
pub fn windowed_set_path(
  state: State<WindowedState>,
  session_id: u64,
  path: String,
) -> Result<(), String> {
  set_path_core(&state, session_id, PathBuf::from(path))
}
/// Core of `windowed_close`: waits for a running replace-all, then drops the
/// session. Its layers and journal go with it, and with them every change-list
/// file nothing else reads; the user's file is never touched.
fn close_core(state: &WindowedState, session_id: u64) {
  if let Ok(mut map) = state.lock_idle(session_id) {
    map.remove(&session_id);
  }
}
/// Release a session and its resources. No-op if the id is unknown or already
/// closed. Remaining sessions are dropped when the app exits; no explicit cleanup
/// is needed there.
#[tauri::command(async)]
pub fn windowed_close(state: State<WindowedState>, session_id: u64) {
  close_core(&state, session_id);
}
/// Core of `windowed_map_replace`.
fn map_replace_core(
  state: &WindowedState,
  session_id: u64,
  token: u64,
  offsets: &[u64],
) -> Result<Vec<u64>, String> {
  let map = state.lock_idle(session_id)?;
  let session = map
    .get(&session_id)
    .ok_or_else(|| UNKNOWN_SESSION.to_string())?;
  session.map_replace(token, offsets)
}
/// Map global byte `offsets` through the replace-all behind `token` (from an
/// undo, redo or replace-all result): the offsets of the content before the
/// change become offsets of the content after it.
#[tauri::command(async)]
pub fn windowed_map_replace(
  state: State<WindowedState>,
  session_id: u64,
  token: u64,
  offsets: Vec<u64>,
) -> Result<Vec<u64>, String> {
  map_replace_core(&state, session_id, token, &offsets)
}
/// Core of `windowed_release_replace`. A token or session already gone is not
/// an error.
fn release_replace_core(state: &WindowedState, session_id: u64, token: u64) {
  if let Ok(mut map) = state.lock_idle(session_id) {
    if let Some(session) = map.get_mut(&session_id) {
      session.replace_tokens.remove(&token);
    }
  }
}
/// Drop a replace-all token.
#[tauri::command(async)]
pub fn windowed_release_replace(state: State<WindowedState>, session_id: u64, token: u64) {
  release_replace_core(&state, session_id, token);
}
/// Core of `windowed_offset_line`.
fn offset_line_core(state: &WindowedState, session_id: u64, offset: u64) -> Result<u64, String> {
  let map = state.lock_idle(session_id)?;
  let session = map
    .get(&session_id)
    .ok_or_else(|| UNKNOWN_SESSION.to_string())?;
  session.table.offset_to_line(offset)
}
/// The 0-based line holding global byte `offset`, by the line rule (`line_rule`).
#[tauri::command(async)]
pub fn windowed_offset_line(
  state: State<WindowedState>,
  session_id: u64,
  offset: u64,
) -> Result<u64, String> {
  offset_line_core(&state, session_id, offset)
}
/// The UTF-16 length of the last line of a text of `len` bytes: the units after
/// its last break marker (`line_rule`), counted from the end in reads of at most
/// `chunk` bytes. A chunk edge may fall inside a character, which `utf16_units`
/// counts all the same; a `\r` at a chunk's last byte is a marker unless the
/// byte after it, the first of the chunk scanned before, is `\n`.
fn last_line_col(
  len: u64,
  chunk: usize,
  read: &mut dyn FnMut(u64, u64) -> Result<Vec<u8>, String>,
) -> Result<u64, String> {
  let chunk = chunk.max(1) as u64;
  let mut col = 0u64;
  let mut hi = len;
  let mut next: Option<u8> = None;
  while hi > 0 {
    let lo = hi.saturating_sub(chunk);
    let bytes = read(lo, hi)?;
    for i in (0..bytes.len()).rev() {
      let after = bytes.get(i + 1).copied().or(next);
      if bytes[i] == b'\n' || (bytes[i] == b'\r' && after != Some(b'\n')) {
        return Ok(col + utf16_units(&bytes[i + 1..]));
      }
    }
    col += utf16_units(&bytes);
    next = bytes.first().copied();
    hi = lo;
  }
  Ok(col)
}
/// The end of the text as a position: the last line and its length, which
/// `pos_to_offset` maps back to `table.len()`.
fn end_pos<O: OriginalSource>(table: &PieceTable<O>, chunk: usize) -> Result<Pos, String> {
  let len = table.len();
  if len == 0 {
    return Ok(Pos { line: 0, col: 0 });
  }
  let col = last_line_col(len, chunk, &mut |start, end| table.read(start, end))?;
  Ok(Pos {
    line: table.line_count() - 1,
    col,
  })
}
/// Core of `windowed_end_pos`.
fn end_pos_core(state: &WindowedState, session_id: u64) -> Result<Pos, String> {
  let map = state.lock_idle(session_id)?;
  let session = map
    .get(&session_id)
    .ok_or_else(|| UNKNOWN_SESSION.to_string())?;
  end_pos(&session.table, SCAN_CHUNK)
}
/// The position at the end of the file, for a selection that runs to it. The
/// last line is read in chunks, never as a whole.
#[tauri::command(async)]
pub fn windowed_end_pos(state: State<WindowedState>, session_id: u64) -> Result<Pos, String> {
  end_pos_core(&state, session_id)
}
/// Core of `windowed_offset_pos`.
fn offset_pos_core(
  state: &WindowedState,
  session_id: u64,
  offset: u64,
  chunk: usize,
) -> Result<Pos, String> {
  let map = state.lock_idle(session_id)?;
  let session = map
    .get(&session_id)
    .ok_or_else(|| UNKNOWN_SESSION.to_string())?;
  let table = &session.table;
  let len = table.len();
  if offset > len {
    return Err(OFFSET_OUT_OF_RANGE.to_string());
  }
  // An offset inside a CRLF is the start of its break.
  let inside_crlf = offset > 0 && offset < len && table.read(offset - 1, offset + 1)? == b"\r\n";
  pos_chunked(table, offset - u64::from(inside_crlf), chunk)
}
/// Protocol error string of an offset past the end of the document.
const OFFSET_OUT_OF_RANGE: &str = "offset-out-of-range";
/// The line and UTF-16 column of global byte `offset`, read in chunks: a very
/// long line is never read whole. An offset inside a CRLF gives the start of the
/// break.
#[tauri::command(async)]
pub fn windowed_offset_pos(
  state: State<WindowedState>,
  session_id: u64,
  offset: u64,
) -> Result<Pos, String> {
  offset_pos_core(&state, session_id, offset, SCAN_CHUNK)
}
/// Core of `windowed_pos_offset`.
fn pos_offset_core(
  state: &WindowedState,
  session_id: u64,
  pos: &Pos,
  chunk: usize,
) -> Result<u64, String> {
  let map = state.lock_idle(session_id)?;
  let session = map
    .get(&session_id)
    .ok_or_else(|| UNKNOWN_SESSION.to_string())?;
  pos_to_offset_chunked(&session.table, pos, chunk)
}
/// The global byte offset of a line and UTF-16 column, read in chunks (see
/// `locate_pos`).
#[tauri::command(async)]
pub fn windowed_pos_offset(
  state: State<WindowedState>,
  session_id: u64,
  pos: Pos,
) -> Result<u64, String> {
  pos_offset_core(&state, session_id, &pos, SCAN_CHUNK)
}
/// Reads session content one chunk at a time. Each read takes the sessions lock
/// for that chunk only and refuses once the content has changed since the scan
/// began, so a hit with an older generation's offsets is never reported.
struct SessionReader<'a> {
  state: &'a WindowedState,
  id: u64,
  generation: u64,
}

impl SessionReader<'_> {
  fn read(&self, offset: u64, len: usize) -> Result<Vec<u8>, ScanStop> {
    let map = self.state.sessions.lock().unwrap();
    let session = map
      .get(&self.id)
      .ok_or_else(|| ScanStop::Failed(UNKNOWN_SESSION.to_string()))?;
    if session.generation != self.generation {
      return Err(ScanStop::Stale);
    }
    session
      .table
      .read(offset, offset + len as u64)
      .map_err(ScanStop::Failed)
  }
}
/// A position as a 0-based line and a column counted in UTF-16 code units, the
/// unit CodeMirror uses.
#[derive(Serialize, Deserialize, Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pos {
  pub line: u64,
  pub col: u64,
}
/// A match found by Find Next / Previous.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct FindHit {
  pub start: Pos,
  pub end: Pos,
  pub start_offset: u64,
  pub end_offset: u64,
}
/// Byte offset of `line` / `col` (UTF-16 units, line break excluded). A column
/// past the end of the line lands at its end.
#[cfg(test)]
fn pos_to_offset<O: OriginalSource>(
  table: &PieceTable<O>,
  line: u64,
  col: u64,
) -> Result<u64, String> {
  if table.line_count() == 0 {
    return Ok(0);
  }
  let line = line.min(table.line_count() - 1);
  let start = table.line_to_offset(line)?;
  let end = line_offset(table, line + 1)?;
  let bytes = table.read(start, end)?;
  let text = std::str::from_utf8(&bytes).map_err(|_| NOT_UTF8.to_string())?;
  let text = text.strip_suffix('\n').unwrap_or(text);
  let text = text.strip_suffix('\r').unwrap_or(text);
  let mut units = 0u64;
  for (i, ch) in text.char_indices() {
    if units >= col {
      return Ok(start + i as u64);
    }
    units += ch.len_utf16() as u64;
  }
  Ok(start + text.len() as u64)
}
/// Line and UTF-16 column of byte `offset`.
#[cfg(test)]
fn offset_to_pos<O: OriginalSource>(table: &PieceTable<O>, offset: u64) -> Result<Pos, String> {
  if table.len() == 0 {
    return Ok(Pos { line: 0, col: 0 });
  }
  let line = table.offset_to_line(offset)?;
  let start = table.line_to_offset(line)?;
  let bytes = table.read(start, offset)?;
  let col = String::from_utf8_lossy(&bytes).encode_utf16().count() as u64;
  Ok(Pos { line, col })
}
/// Why one attempt at a find did not produce an answer.
enum FindFailure {
  /// The content changed under the scan: try again.
  Stale,
  Failed(String),
}

impl From<ScanStop> for FindFailure {
  fn from(stop: ScanStop) -> Self {
    match stop {
      ScanStop::Stale => FindFailure::Stale,
      ScanStop::Cancelled => FindFailure::Failed("cancelled".to_string()),
      ScanStop::Failed(e) => FindFailure::Failed(e),
    }
  }
}
/// One scan for the next (or previous) hit from `line` / `col`, wrapping.
/// `between` runs before every chunk read; tests use it to land an edit mid-scan.
#[allow(clippy::too_many_arguments)]
fn find_once(
  state: &WindowedState,
  session_id: u64,
  needle: &[u8],
  case_sensitive: bool,
  line: u64,
  col: u64,
  backward: bool,
  chunk: usize,
  between: &mut dyn FnMut(usize),
) -> Result<Option<FindHit>, FindFailure> {
  let (generation, len, from) = {
    let map = state.lock_idle(session_id).map_err(FindFailure::Failed)?;
    let session = map
      .get(&session_id)
      .ok_or_else(|| FindFailure::Failed(UNKNOWN_SESSION.to_string()))?;
    (
      session.generation,
      session.table.len(),
      pos_to_offset_chunked(&session.table, &Pos { line, col }, chunk)
        .map_err(FindFailure::Failed)?,
    )
  };
  let m = needle.len() as u64;
  let reader = SessionReader {
    state,
    id: session_id,
    generation,
  };
  let mut chunks = 0usize;
  let mut read = |offset: u64, n: usize| {
    between(chunks);
    chunks += 1;
    reader.read(offset, n)
  };
  let found = if backward {
    match scan_backward(0, from, needle, case_sensitive, chunk, &mut read)? {
      Some(off) => Some(off),
      None => scan_backward(
        from.saturating_sub(m - 1),
        len,
        needle,
        case_sensitive,
        chunk,
        &mut read,
      )?,
    }
  } else {
    let mut first: Option<u64> = None;
    for (start, limit) in [(from, len), (0, len.min(from + m - 1))] {
      scan_forward(
        start,
        limit,
        needle,
        case_sensitive,
        chunk,
        &mut read,
        &mut |event| {
          if let Event::Hit { off, .. } = event {
            first = Some(off);
            return Ok(Flow::Stop);
          }
          Ok(Flow::Continue)
        },
      )?;
      if first.is_some() {
        break;
      }
    }
    first
  };
  let Some(offset) = found else {
    return Ok(None);
  };
  let map = state.sessions.lock().unwrap();
  let session = map
    .get(&session_id)
    .ok_or_else(|| FindFailure::Failed(UNKNOWN_SESSION.to_string()))?;
  if session.generation != generation {
    return Err(FindFailure::Stale);
  }
  Ok(Some(FindHit {
    start: pos_chunked(&session.table, offset, chunk).map_err(FindFailure::Failed)?,
    end: pos_chunked(&session.table, offset + m, chunk).map_err(FindFailure::Failed)?,
    start_offset: offset,
    end_offset: offset + m,
  }))
}
/// Core of `windowed_find`: restarted once when an edit lands mid-scan.
#[allow(clippy::too_many_arguments)]
fn find_core(
  state: &WindowedState,
  session_id: u64,
  query: &str,
  case_sensitive: bool,
  line: u64,
  col: u64,
  backward: bool,
  chunk: usize,
  between: &mut dyn FnMut(usize),
) -> Result<Option<FindHit>, String> {
  if query.is_empty() {
    return Err("empty-query".to_string());
  }
  for _ in 0..2 {
    match find_once(
      state,
      session_id,
      query.as_bytes(),
      case_sensitive,
      line,
      col,
      backward,
      chunk,
      between,
    ) {
      Ok(hit) => return Ok(hit),
      Err(FindFailure::Stale) => continue,
      Err(FindFailure::Failed(e)) => return Err(e),
    }
  }
  Err("stale".to_string())
}
/// Find the next hit of `query` after the line / column given (or the previous
/// one before it, `backward`), over the session's current content, edits
/// included. Wraps around the end. `None` when the query does not occur.
#[tauri::command(async)]
pub fn windowed_find(
  state: State<WindowedState>,
  session_id: u64,
  query: String,
  case_sensitive: bool,
  line: u64,
  col: u64,
  backward: bool,
) -> Result<Option<FindHit>, String> {
  find_core(
    &state,
    session_id,
    &query,
    case_sensitive,
    line,
    col,
    backward,
    SCAN_CHUNK,
    &mut |_| {},
  )
}
/// How far CodeMirror's bracket scan goes before it gives up on a try, in
/// UTF-16 units.
const BRACKET_SCAN_LIMIT: u64 = 10_000;
/// The brackets CodeMirror matches with no language: the opening ones sit at the
/// even places.
const BRACKETS: &[u8; 6] = b"()[]{}";
/// What one try of the bracket scan came to.
enum BracketScan {
  /// The scan stopped short of a partner at the distance limit: the next try.
  Null,
  /// No piece was left before a partner: the command stops with no move.
  NoPartner,
  /// The byte offset of the partner.
  Partner(u64),
}
/// The session's bytes through a window of at most `chunk` bytes that follows
/// the scan, so a very long line is never held whole.
struct ScanBytes<'a, 'b> {
  reader: &'a SessionReader<'a>,
  len: u64,
  chunk: u64,
  between: &'b mut dyn FnMut(usize),
  reads: usize,
  start: u64,
  buf: Vec<u8>,
}

impl ScanBytes<'_, '_> {
  /// The byte at `at`, which is below the end. A read starts at `at` going
  /// `forward` and ends after it going backward.
  fn at(&mut self, at: u64, forward: bool) -> Result<u8, ScanStop> {
    if at < self.start || at >= self.start + self.buf.len() as u64 {
      let (from, to) = if forward {
        (at, (at + self.chunk).min(self.len))
      } else {
        ((at + 1).saturating_sub(self.chunk), at + 1)
      };
      (self.between)(self.reads);
      self.reads += 1;
      self.buf = self.reader.read(from, (to - from) as usize)?;
      self.start = from;
    }
    Ok(self.buf[(at - self.start) as usize])
  }
}
/// The UTF-16 units one byte adds to a piece: one per byte that is no
/// continuation byte, two for the lead of a four-byte character.
fn bracket_units(byte: u8) -> u64 {
  if (0x80..0xC0).contains(&byte) {
    0
  } else if byte >= 0xF0 {
    2
  } else {
    1
  }
}
/// One try of CodeMirror's plain bracket scan (`matchPlainBrackets`) from the
/// bracket at byte `start`, `forward` or backward. The pieces are the ones its
/// `iterRange` yields: the content of the start line from the bracket to the
/// line's edge, then each line's break (one unit, whatever its bytes) and its
/// content when it is not empty. The distance of the pieces before one decides
/// whether it is looked at, and one that is looked at is scanned whole.
fn bracket_scan(bytes: &mut ScanBytes, start: u64, forward: bool) -> Result<BracketScan, ScanStop> {
  let len = bytes.len;
  let mut pos = if forward { start } else { start + 1 };
  let mut distance = 0u64;
  let mut depth = 0i64;
  loop {
    if (forward && pos >= len) || (!forward && pos == 0) {
      return Ok(BracketScan::NoPartner);
    }
    if distance > BRACKET_SCAN_LIMIT {
      return Ok(BracketScan::Null);
    }
    let first = bytes.at(if forward { pos } else { pos - 1 }, forward)?;
    if first == b'\n' || first == b'\r' {
      // A break is one piece: a CRLF is one unit, so is a lone CR.
      if forward {
        pos += 1;
        if first == b'\r' && pos < len && bytes.at(pos, true)? == b'\n' {
          pos += 1;
        }
      } else {
        pos -= 1;
        if first == b'\n' && pos > 0 && bytes.at(pos - 1, false)? == b'\r' {
          pos -= 1;
        }
      }
      distance += 1;
      continue;
    }
    while (forward && pos < len) || (!forward && pos > 0) {
      let at = if forward { pos } else { pos - 1 };
      let b = bytes.at(at, forward)?;
      if b == b'\n' || b == b'\r' {
        break;
      }
      if forward {
        pos += 1;
      } else {
        pos -= 1;
      }
      if let Some(i) = BRACKETS.iter().position(|&c| c == b) {
        if (i % 2 == 0) == forward {
          depth += 1;
        } else if depth == 1 {
          return Ok(BracketScan::Partner(at));
        } else {
          depth -= 1;
        }
      }
      distance += bracket_units(b);
    }
  }
}
/// Whether `byte` is a bracket of the kind a try in this direction starts on:
/// an opening one going forward, a closing one going backward.
fn bracket_starts(byte: u8, forward: bool) -> bool {
  BRACKETS
    .iter()
    .position(|&c| c == byte)
    .is_some_and(|i| (i % 2 == 0) == forward)
}
/// The byte offsets of the new head and of the partner bracket for the caret at
/// byte `head` in CodeMirror's Go to Bracket, or None for no move: its four
/// tries in order (backward at the head, forward at the head, forward one before
/// it, backward one after it), the first that is not null deciding. The new head
/// is the end of the partner when the try started at the head, else its start.
fn bracket_target(bytes: &mut ScanBytes, head: u64) -> Result<Option<(u64, u64)>, ScanStop> {
  let len = bytes.len;
  // The byte the try starts on, its direction, and whether the head ends up
  // after the partner.
  let tries = [
    (head > 0, head.wrapping_sub(1), false, false),
    (head < len, head, true, true),
    (head > 0, head.wrapping_sub(1), true, false),
    (head < len, head, false, true),
  ];
  for (allowed, start, forward, after) in tries {
    if !allowed || !bracket_starts(bytes.at(start, forward)?, forward) {
      continue;
    }
    match bracket_scan(bytes, start, forward)? {
      BracketScan::Null => {}
      BracketScan::NoPartner => return Ok(None),
      BracketScan::Partner(at) => return Ok(Some((at + u64::from(after), at))),
    }
  }
  Ok(None)
}
/// What Go to Bracket found: where the caret goes and where the partner bracket
/// itself is.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct BracketHit {
  pub head: Pos,
  pub at: Pos,
}
/// One bracket scan for the caret at `head`. `between` runs before every chunk
/// read; tests use it to land an edit mid-scan.
fn bracket_once(
  state: &WindowedState,
  session_id: u64,
  head: &Pos,
  chunk: usize,
  between: &mut dyn FnMut(usize),
) -> Result<Option<BracketHit>, FindFailure> {
  let (generation, len, at) = {
    let map = state.lock_idle(session_id).map_err(FindFailure::Failed)?;
    let session = map
      .get(&session_id)
      .ok_or_else(|| FindFailure::Failed(UNKNOWN_SESSION.to_string()))?;
    (
      session.generation,
      session.table.len(),
      pos_to_offset_chunked(&session.table, head, chunk).map_err(FindFailure::Failed)?,
    )
  };
  let reader = SessionReader {
    state,
    id: session_id,
    generation,
  };
  let mut bytes = ScanBytes {
    reader: &reader,
    len,
    chunk: chunk.max(1) as u64,
    between,
    reads: 0,
    start: 0,
    buf: Vec::new(),
  };
  let Some(found) = bracket_target(&mut bytes, at)? else {
    return Ok(None);
  };
  let map = state.sessions.lock().unwrap();
  let session = map
    .get(&session_id)
    .ok_or_else(|| FindFailure::Failed(UNKNOWN_SESSION.to_string()))?;
  if session.generation != generation {
    return Err(FindFailure::Stale);
  }
  let (new_head, partner) = found;
  Ok(Some(BracketHit {
    head: pos_chunked(&session.table, new_head, chunk).map_err(FindFailure::Failed)?,
    at: pos_chunked(&session.table, partner, chunk).map_err(FindFailure::Failed)?,
  }))
}
/// Core of `windowed_bracket`: restarted once when an edit lands mid-scan.
fn bracket_core(
  state: &WindowedState,
  session_id: u64,
  head: &Pos,
  chunk: usize,
  between: &mut dyn FnMut(usize),
) -> Result<Option<BracketHit>, String> {
  for _ in 0..2 {
    match bracket_once(state, session_id, head, chunk, between) {
      Ok(found) => return Ok(found),
      Err(FindFailure::Stale) => continue,
      Err(FindFailure::Failed(e)) => return Err(e),
    }
  }
  Err("stale".to_string())
}
/// Where CodeMirror's Go to Bracket moves the caret at `head`, over the
/// session's current content, edits included: the position of the new head and
/// of the partner bracket's first character, or None when it does not move. The
/// scan is the one CodeMirror runs with no
/// language, and reads the content in chunks, never a line whole.
#[tauri::command(async)]
pub fn windowed_bracket(
  state: State<WindowedState>,
  session_id: u64,
  head: Pos,
) -> Result<Option<BracketHit>, String> {
  bracket_core(&state, session_id, &head, SCAN_CHUNK, &mut |_| {})
}
/// One result row of the whole-file search. `col` counts UTF-16 units from the
/// start of the line, CodeMirror's unit.
#[derive(Debug, PartialEq, Eq)]
struct ResultHit {
  offset: u64,
  line: u64,
  col: u64,
  preview: String,
}
/// UTF-16 code units in `bytes` of UTF-8 text, counted without decoding so a
/// slice may start or end inside a character: every lead byte is one unit, or
/// two for a four-byte character, and continuation bytes add nothing.
fn utf16_units(bytes: &[u8]) -> u64 {
  bytes
    .iter()
    .map(|&b| match b {
      0x80..=0xBF => 0,
      0xF0..=0xFF => 2,
      _ => 1,
    })
    .sum()
}
/// The column after `bytes`, given the column before them: counting restarts
/// after the last break. A final `\r` is one unit until the next byte shows it
/// is a break (see `resolve_col`).
fn advance_col(col: u64, bytes: &[u8]) -> u64 {
  let last_break = (0..bytes.len()).rposition(|i| {
    bytes[i] == b'\n' || (bytes[i] == b'\r' && bytes.get(i + 1).is_some_and(|&n| n != b'\n'))
  });
  match last_break {
    Some(at) => utf16_units(&bytes[at + 1..]),
    None => col + utf16_units(bytes),
  }
}
/// The column before a byte `next`, given the column after the bytes before it
/// and whether they end in a `\r` still counted as a unit: that `\r` was a
/// break unless `next` is `\n`.
fn resolve_col(col: u64, pending_cr: bool, next: u8) -> u64 {
  if pending_cr && next != b'\n' {
    0
  } else {
    col
  }
}
/// How a whole-file search ended.
#[derive(Debug, PartialEq, Eq)]
enum SearchEnd {
  Done {
    hits: u64,
    truncated: bool,
  },
  /// An edit landed: the hits reported so far are out of date.
  Stale,
  Cancelled,
  Failed,
}
/// Whole-file search for the results list. Streams every hit through `emit`
/// with its 0-based line and a preview, stopping at `max_results`.
#[allow(clippy::too_many_arguments)]
fn search_core(
  state: &WindowedState,
  session_id: u64,
  query: &str,
  case_sensitive: bool,
  max_results: u32,
  cancel: &AtomicBool,
  chunk: usize,
  emit: &mut dyn FnMut(ResultHit),
  between: &mut dyn FnMut(usize),
) -> SearchEnd {
  if query.is_empty() {
    return SearchEnd::Failed;
  }
  let (generation, len) = match state.lock_idle(session_id) {
    Ok(map) => match map.get(&session_id) {
      Some(session) => (session.generation, session.table.len()),
      None => return SearchEnd::Failed,
    },
    Err(_) => return SearchEnd::Failed,
  };
  let needle = query.as_bytes();
  let reader = SessionReader {
    state,
    id: session_id,
    generation,
  };
  let mut chunks = 0usize;
  let mut read = |offset: u64, n: usize| {
    if cancel.load(Ordering::Relaxed) {
      return Err(ScanStop::Cancelled);
    }
    between(chunks);
    chunks += 1;
    reader.read(offset, n)
  };
  let mut hits = 0u64;
  let mut truncated = false;
  let mut breaks = BreakCounter::new();
  let mut col = 0u64;
  let result = scan_forward(
    0,
    len,
    needle,
    case_sensitive,
    chunk,
    &mut read,
    &mut |event| {
      match event {
        Event::Gap { bytes } => {
          if let Some(&first) = bytes.first() {
            col = resolve_col(col, breaks.pending_cr(), first);
          }
          col = advance_col(col, bytes);
          breaks.feed(bytes);
        }
        Event::Hit { off, buf, idx } => {
          let first = buf[idx];
          col = resolve_col(col, breaks.pending_cr(), first);
          emit(ResultHit {
            offset: off,
            line: breaks.count_before_next(first),
            col,
            preview: preview_at(buf, idx),
          });
          hits += 1;
          col = advance_col(col, needle);
          breaks.feed(needle);
          if hits >= max_results as u64 {
            truncated = true;
            return Ok(Flow::Stop);
          }
        }
      }
      if cancel.load(Ordering::Relaxed) {
        return Err(ScanStop::Cancelled);
      }
      Ok(Flow::Continue)
    },
  );
  match result {
    Ok(()) => SearchEnd::Done { hits, truncated },
    Err(ScanStop::Stale) => SearchEnd::Stale,
    Err(ScanStop::Cancelled) => SearchEnd::Cancelled,
    Err(ScanStop::Failed(e)) => {
      log::warn!("windowed search failed: {e}");
      SearchEnd::Failed
    }
  }
}

#[derive(Clone, Serialize)]
struct SearchHitPayload {
  search_id: String,
  offset: u64,
  line: u64,
  col: u64,
  preview: String,
}

#[derive(Clone, Serialize)]
struct SearchDonePayload {
  search_id: String,
  hits: u64,
  truncated: bool,
  /// An edit landed during the scan; the hits sent are out of date.
  stale: bool,
  /// The scan failed instead of finishing; `hits` is then meaningless.
  error: bool,
}
/// Start a whole-file search of the session's current content for the results
/// list, emitting `windowed-search-hit` per match and a final
/// `windowed-search-done`. A change to the content ends it as stale; the
/// frontend starts a fresh one once the edits settle.
#[tauri::command(async)]
pub fn windowed_search(
  app: AppHandle,
  state: State<WindowedState>,
  session_id: u64,
  query: String,
  case_sensitive: bool,
  max_results: u32,
  search_id: String,
) -> Result<(), String> {
  if query.is_empty() {
    return Err("query must not be empty".to_string());
  }
  let cancel = Arc::new(AtomicBool::new(false));
  state
    .searches
    .lock()
    .unwrap()
    .insert(search_id.clone(), cancel.clone());
  std::thread::spawn(move || {
    let state = app.state::<WindowedState>();
    let emit_id = search_id.clone();
    let end = search_core(
      &state,
      session_id,
      &query,
      case_sensitive,
      max_results,
      &cancel,
      SCAN_CHUNK,
      &mut |hit| {
        let _ = app.emit(
          "windowed-search-hit",
          SearchHitPayload {
            search_id: emit_id.clone(),
            offset: hit.offset,
            line: hit.line,
            col: hit.col,
            preview: hit.preview,
          },
        );
      },
      &mut |_| {},
    );
    let (hits, truncated, stale, error) = match end {
      SearchEnd::Done { hits, truncated } => (hits, truncated, false, false),
      SearchEnd::Stale => (0, false, true, false),
      SearchEnd::Cancelled => (0, false, false, false),
      SearchEnd::Failed => (0, false, false, true),
    };
    let _ = app.emit(
      "windowed-search-done",
      SearchDonePayload {
        search_id: search_id.clone(),
        hits,
        truncated,
        stale,
        error,
      },
    );
    state.searches.lock().unwrap().remove(&search_id);
  });
  Ok(())
}
/// Signal a running search to stop. No-op if the id is unknown or already done.
#[tauri::command]
pub fn windowed_search_cancel(state: State<WindowedState>, search_id: String) {
  if let Some(flag) = state.searches.lock().unwrap().get(&search_id) {
    flag.store(true, Ordering::Relaxed);
  }
}
/// What a finished replace-all reports.
#[derive(Serialize, Debug)]
pub struct ReplaceAllOutcome {
  pub count: u64,
  pub total_bytes: u64,
  pub total_lines: u64,
  pub clean: bool,
  pub generation: u64,
  /// The token of the change list when at least one hit was replaced (see
  /// `UndoResult::token`).
  pub token: Option<u64>,
  /// With a `track` argument: its two ends after the replace.
  #[serde(skip_serializing_if = "Option::is_none")]
  pub tracked: Option<[Pos; 2]>,
}
/// Core of `windowed_replace_all`. One streaming pass over the current content
/// finds every leftmost non-overlapping hit and writes the change list to
/// `tmp_dir`; the session's table then becomes a forward layer over the table it
/// had, with one undo entry. The session is busy for the whole pass, so no
/// other command lands between two chunks. `between` runs before every chunk.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
fn replace_all_core(
  state: &WindowedState,
  tmp_dir: &Path,
  session_id: u64,
  query: &str,
  case_sensitive: bool,
  replacement: &str,
  insert_sep: &str,
  chunk: usize,
  interval: u64,
  between: &mut dyn FnMut(usize),
) -> Result<ReplaceAllOutcome, String> {
  replace_all_tracked_core(
    state,
    tmp_dir,
    session_id,
    query,
    case_sensitive,
    replacement,
    insert_sep,
    chunk,
    interval,
    between,
    None,
  )
}
/// `replace_all_core` that also maps a `track` selection through the replace: its
/// ends are converted before the pass and the result after the install, both with
/// the session's lock released, and the install maps them in between.
#[allow(clippy::too_many_arguments)]
fn replace_all_tracked_core(
  state: &WindowedState,
  tmp_dir: &Path,
  session_id: u64,
  query: &str,
  case_sensitive: bool,
  replacement: &str,
  insert_sep: &str,
  chunk: usize,
  interval: u64,
  between: &mut dyn FnMut(usize),
  track: Option<&[Pos; 2]>,
) -> Result<ReplaceAllOutcome, String> {
  if query.is_empty() {
    return Err("empty-query".to_string());
  }
  let (generation, len) = {
    let mut map = state.lock_idle(session_id)?;
    let session = map
      .get_mut(&session_id)
      .ok_or_else(|| UNKNOWN_SESSION.to_string())?;
    session.busy = true;
    (session.generation, session.table.len())
  };
  let _busy = BusyGuard {
    state,
    id: session_id,
  };
  let ends = match track {
    Some(track) => {
      let doc = Unlocked::new(state, session_id, generation, &mut *between);
      Some(track_offsets(&doc, track, chunk)?)
    }
    None => None,
  };
  let needle = query.as_bytes();
  let mut builder = Builder::create(
    tmp_dir,
    needle,
    replacement.as_bytes(),
    interval,
    insert_sep,
  )?;
  let reader = SessionReader {
    state,
    id: session_id,
    generation,
  };
  let mut chunks = 0usize;
  let mut read = |offset: u64, n: usize| {
    between(chunks);
    chunks += 1;
    reader.read(offset, n)
  };
  scan_forward(
    0,
    len,
    needle,
    case_sensitive,
    chunk,
    &mut read,
    &mut |event| {
      match event {
        Event::Gap { bytes } => builder.gap(bytes),
        Event::Hit { buf, idx, .. } => builder
          .hit(&buf[idx..idx + needle.len()])
          .map_err(ScanStop::Failed)?,
      }
      Ok(Flow::Continue)
    },
  )
  .map_err(|stop| match stop {
    // Nothing else can change a busy session, so a changed generation is a bug.
    ScanStop::Stale => "replace-all aborted: the content changed during the pass".to_string(),
    ScanStop::Cancelled => "cancelled".to_string(),
    ScanStop::Failed(e) => e,
  })?;
  let list = builder.finish(len)?;
  let count = list.hits();
  // A table that would get too deep is streamed into one file first, with the
  // lock released; the change list and the partial file go if that fails.
  let flat = if count > 0 {
    let deep = {
      let map = state.sessions.lock().unwrap();
      map
        .get(&session_id)
        .ok_or_else(|| UNKNOWN_SESSION.to_string())?
        .table_depth()
        >= LAYER_LIMIT
    };
    if deep {
      let doc = Unlocked::new(state, session_id, generation, &mut *between);
      let flat = flatten(&doc, state.pass_ctx(chunk, interval).as_ref())?;
      doc.pause();
      Some(flat)
    } else {
      None
    }
  } else {
    None
  };
  let (mut outcome, mapped) = {
    let mut map = state.sessions.lock().unwrap();
    let session = map
      .get_mut(&session_id)
      .ok_or_else(|| UNKNOWN_SESSION.to_string())?;
    let mut token = None;
    let mut mapped = ends;
    if count > 0 {
      if session.generation != generation {
        return Err("replace-all aborted: the content changed during the pass".to_string());
      }
      let list = Arc::new(list);
      session.install_replace(list.clone(), flat);
      token = Some(session.register_token(list.clone(), Dir::Forward));
      if let Some(ends) = ends {
        mapped = Some(map_selection(ends, |p, assoc| {
          list.map_offset_assoc(Dir::Forward, p, assoc)
        })?);
      }
    }
    let outcome = ReplaceAllOutcome {
      count,
      total_bytes: session.table.len(),
      total_lines: session.table.line_count(),
      clean: session.clean(),
      generation: session.generation,
      token,
      tracked: None,
    };
    (outcome, mapped)
  };
  let mut reads = 0;
  finish_sel(state, session_id, &mut || {
    between(reads);
    reads += 1;
  });
  if let Some(mapped) = mapped {
    let doc = Unlocked::new(state, session_id, outcome.generation, between);
    outcome.tracked = Some(tracked_pos(&doc, mapped, chunk)?);
  }
  Ok(outcome)
}
/// Replace every occurrence of `query` in the session's current content with
/// `replacement`, as one undoable step. A lone `\r` the pass leaves directly
/// before a `\n` is rewritten to `insert_sep` (`"\n"` or `"\r\n"`) in the same
/// step. Memory stays independent of the file size and the hit count: see
/// `replace_layer`. With `track` (a selection's two ends) the result carries
/// them, mapped through the replace.
#[allow(clippy::too_many_arguments)]
#[tauri::command(async)]
pub fn windowed_replace_all(
  state: State<WindowedState>,
  session_id: u64,
  query: String,
  case_sensitive: bool,
  replacement: String,
  insert_sep: String,
  track: Option<[Pos; 2]>,
  sel_before: Option<StepSel>,
) -> Result<ReplaceAllOutcome, String> {
  let tmp_dir = state.replace_tmp_dir()?;
  let _pending = state.hold_start(session_id, sel_before)?;
  replace_all_tracked_core(
    &state,
    &tmp_dir,
    session_id,
    &query,
    case_sensitive,
    &replacement,
    &insert_sep,
    SCAN_CHUNK,
    CHECKPOINT_INTERVAL,
    &mut |_| {},
    track.as_ref(),
  )
}
/// A document the position conversions read: a table, or a session read block
/// by block with its lock released between two blocks.
trait Doc {
  fn size(&self) -> Result<u64, String>;
  fn lines(&self) -> Result<u64, String>;
  fn line_start(&self, line: u64) -> Result<u64, String>;
  fn line_of(&self, offset: u64) -> Result<u64, String>;
  fn read(&self, start: u64, end: u64) -> Result<Vec<u8>, String>;
  fn spill_cover(&self, start: u64, end: u64) -> Option<SpillRef>;
}

impl<O: OriginalSource> Doc for PieceTable<O> {
  fn size(&self) -> Result<u64, String> {
    Ok(self.len())
  }
  fn lines(&self) -> Result<u64, String> {
    Ok(self.line_count())
  }
  fn line_start(&self, line: u64) -> Result<u64, String> {
    self.line_to_offset(line)
  }
  fn line_of(&self, offset: u64) -> Result<u64, String> {
    self.offset_to_line(offset)
  }
  fn read(&self, start: u64, end: u64) -> Result<Vec<u8>, String> {
    PieceTable::read(self, start, end)
  }
  fn spill_cover(&self, start: u64, end: u64) -> Option<SpillRef> {
    PieceTable::spill_cover(self, start, end)
  }
}
/// Where a byte offset sits: its line, that line's first byte and the UTF-16
/// column.
struct Located {
  offset: u64,
  line: u64,
  line_start: u64,
  col: u64,
}
/// The line start of `line`, or the end of the document for the line after the
/// last.
fn doc_line_offset<D: Doc + ?Sized>(doc: &D, line: u64) -> Result<u64, String> {
  if line >= doc.lines()? {
    doc.size()
  } else {
    doc.line_start(line)
  }
}
/// The place of byte `offset`, with the column counted from the line start in
/// reads of at most `chunk` bytes, so a very long line is never read whole.
fn locate_offset<D: Doc + ?Sized>(doc: &D, offset: u64, chunk: usize) -> Result<Located, String> {
  if doc.size()? == 0 {
    return Ok(Located {
      offset: 0,
      line: 0,
      line_start: 0,
      col: 0,
    });
  }
  let line = doc.line_of(offset)?;
  let line_start = doc.line_start(line)?;
  let chunk = chunk.max(1) as u64;
  let (mut at, mut col) = (line_start, 0u64);
  while at < offset {
    let to = (at + chunk).min(offset);
    col += utf16_units(&doc.read(at, to)?);
    at = to;
  }
  Ok(Located {
    offset,
    line,
    line_start,
    col,
  })
}
/// Line and UTF-16 column of byte `offset` (see `locate_offset`).
fn pos_chunked<D: Doc + ?Sized>(doc: &D, offset: u64, chunk: usize) -> Result<Pos, String> {
  let at = locate_offset(doc, offset, chunk)?;
  Ok(Pos {
    line: at.line,
    col: at.col,
  })
}
/// The place of `pos`: its line clamped to the last, then forward from the line
/// start in reads of at most `chunk` bytes by UTF-16 units. A column past the end
/// stops at the line end, before its break, so never inside a CRLF; one inside a
/// surrogate pair lands after the pair.
fn locate_pos<D: Doc + ?Sized>(doc: &D, pos: &Pos, chunk: usize) -> Result<Located, String> {
  let lines = doc.lines()?;
  if lines == 0 {
    return Ok(Located {
      offset: 0,
      line: 0,
      line_start: 0,
      col: 0,
    });
  }
  let line = pos.line.min(lines - 1);
  let line_start = doc.line_start(line)?;
  let len = doc.size()?;
  let chunk = chunk.max(1) as u64;
  let (mut at, mut units) = (line_start, 0u64);
  while at < len {
    let to = (at + chunk).min(len);
    for (i, &b) in doc.read(at, to)?.iter().enumerate() {
      if b == b'\n' || b == b'\r' || (!(0x80..0xC0).contains(&b) && units >= pos.col) {
        return Ok(Located {
          offset: at + i as u64,
          line,
          line_start,
          col: units,
        });
      }
      if !(0x80..0xC0).contains(&b) {
        units += if b >= 0xF0 { 2 } else { 1 };
      }
    }
    at = to;
  }
  Ok(Located {
    offset: len,
    line,
    line_start,
    col: units,
  })
}
/// Byte offset of `pos` (see `locate_pos`).
fn pos_to_offset_chunked<D: Doc + ?Sized>(doc: &D, pos: &Pos, chunk: usize) -> Result<u64, String> {
  Ok(locate_pos(doc, pos, chunk)?.offset)
}
/// Protocol error string of a pass whose session changed under it.
const PASS_CHANGED: &str = "pass aborted: the content changed during the pass";
/// What a pass reports when there is no folder to spill to and the content is too
/// big to hold: the same as a replace-all without one.
pub(crate) fn no_folder() -> String {
  tauri::Error::UnknownPath.to_string()
}
/// A session read block by block: each read takes the lock for that block only,
/// and `between` runs before it.
struct Unlocked<'a> {
  state: &'a WindowedState,
  id: u64,
  generation: Cell<u64>,
  between: RefCell<&'a mut dyn FnMut(usize)>,
  reads: Cell<usize>,
}

impl<'a> Unlocked<'a> {
  fn new(
    state: &'a WindowedState,
    id: u64,
    generation: u64,
    between: &'a mut dyn FnMut(usize),
  ) -> Self {
    Unlocked {
      state,
      id,
      generation: Cell::new(generation),
      between: RefCell::new(between),
      reads: Cell::new(0),
    }
  }
  /// The generation the content has after this pass changed it.
  fn moved_to(&self, generation: u64) {
    self.generation.set(generation);
  }
  /// Counts a block read and gives `between` the chance to run before it.
  fn pause(&self) {
    let n = self.reads.get();
    self.reads.set(n + 1);
    (*self.between.borrow_mut())(n);
  }
  fn with_table<R>(&self, f: impl FnOnce(&Table) -> Result<R, String>) -> Result<R, String> {
    let map = self.state.sessions.lock().unwrap();
    let session = map
      .get(&self.id)
      .ok_or_else(|| UNKNOWN_SESSION.to_string())?;
    if session.generation != self.generation.get() {
      return Err(PASS_CHANGED.to_string());
    }
    f(&session.table)
  }
}

impl Doc for Unlocked<'_> {
  fn size(&self) -> Result<u64, String> {
    self.with_table(|t| Ok(t.len()))
  }
  fn lines(&self) -> Result<u64, String> {
    self.with_table(|t| Ok(t.line_count()))
  }
  fn line_start(&self, line: u64) -> Result<u64, String> {
    self.with_table(|t| t.line_to_offset(line))
  }
  fn line_of(&self, offset: u64) -> Result<u64, String> {
    self.with_table(|t| t.offset_to_line(offset))
  }
  fn read(&self, start: u64, end: u64) -> Result<Vec<u8>, String> {
    if start >= end {
      return Ok(Vec::new());
    }
    self.pause();
    let reader = SessionReader {
      state: self.state,
      id: self.id,
      generation: self.generation.get(),
    };
    reader
      .read(start, (end - start) as usize)
      .map_err(|stop| match stop {
        ScanStop::Stale => PASS_CHANGED.to_string(),
        ScanStop::Cancelled => "cancelled".to_string(),
        ScanStop::Failed(e) => e,
      })
  }
  fn spill_cover(&self, start: u64, end: u64) -> Option<SpillRef> {
    self
      .with_table(|t| Ok(t.spill_cover(start, end)))
      .ok()
      .flatten()
  }
}
/// Phase one of a pass: with the session idle, mark it busy and note its
/// generation. The guard clears the mark however the pass ends.
fn begin_pass<'a>(
  state: &'a WindowedState,
  mut map: MutexGuard<'_, HashMap<u64, Session>>,
  id: u64,
) -> Result<(u64, BusyGuard<'a>), String> {
  let session = map
    .get_mut(&id)
    .ok_or_else(|| UNKNOWN_SESSION.to_string())?;
  session.busy = true;
  Ok((session.generation, BusyGuard { state, id }))
}
/// Phase two of a pass: `f` on the session, if its content is still the one the
/// pass read. Keep `f` proportional to the number of edits.
fn install<R>(
  state: &WindowedState,
  id: u64,
  generation: u64,
  f: impl FnOnce(&mut Session) -> Result<R, String>,
) -> Result<R, String> {
  let mut map = state.sessions.lock().unwrap();
  let session = map
    .get_mut(&id)
    .ok_or_else(|| UNKNOWN_SESSION.to_string())?;
  if session.generation != generation {
    return Err(PASS_CHANGED.to_string());
  }
  #[cfg(test)]
  let _held = InstallHold::new();
  f(session)
}
/// Counts, for tests, the reads of lists and changes while an install holds the
/// lock.
#[cfg(test)]
struct InstallHold;

#[cfg(test)]
impl InstallHold {
  fn new() -> Self {
    edit_list::probe::hold(true);
    InstallHold
  }
}

#[cfg(test)]
impl Drop for InstallHold {
  fn drop(&mut self) {
    edit_list::probe::hold(false);
  }
}
/// Finish the mapping of the session's selection that the change of the text just
/// made left pending, with the session busy and its lock released: the set is
/// read and written a block at a time, and installed only if neither the content
/// nor the selection moved. A mapping that fails or goes stale leaves the caret
/// at 0 the change put there; it is not an error of the command.
fn finish_sel(state: &WindowedState, id: u64, pause: &mut dyn FnMut()) {
  let job = {
    let mut map = state.sessions.lock().unwrap();
    map.get_mut(&id).and_then(|s| s.remap.take())
  };
  let Some(Remap {
    mut set,
    how,
    generation,
    sel_generation,
  }) = job
  else {
    return;
  };
  let ctx = state.spill_ctx();
  pause();
  let mapped = match &how {
    How::Change(change, inverted) => {
      let mut mapper = change.mapper(*inverted);
      set.mapped(-1, &mut |p, a| mapper.map(p, a), ctx.as_ref(), pause)
    }
    How::List(list, dir) => set.mapped(
      -1,
      &mut |p, a| list.map_offset_assoc(*dir, p, a),
      ctx.as_ref(),
      pause,
    ),
  };
  let Ok(mapped) = mapped else {
    return;
  };
  let mut map = state.sessions.lock().unwrap();
  if let Some(s) = map.get_mut(&id) {
    if s.generation == generation && s.sel_generation == sel_generation {
      s.set_sel(mapped);
    }
  }
}
/// `finish_sel` for a command that holds the lock and is not a pass: the session
/// is marked busy for the mapping, when there is one.
fn settle_after(
  state: &WindowedState,
  map: MutexGuard<'_, HashMap<u64, Session>>,
  id: u64,
  pause: &mut dyn FnMut(),
) {
  if !map.get(&id).is_some_and(|s| s.remap.is_some()) {
    return;
  }
  if let Ok((_, _busy)) = begin_pass(state, map, id) {
    finish_sel(state, id, pause);
  }
}
impl WindowedState {
  /// The spill context of a pass reading `chunk` bytes at a time.
  fn pass_ctx(&self, chunk: usize, interval: u64) -> Option<SpillCtx> {
    self.spill_ctx().map(|ctx| SpillCtx {
      interval,
      chunk,
      ..ctx
    })
  }
}
/// `"\n"` and `"\r\n"` are the only separators.
fn check_sep(insert_sep: &str) -> Result<(), String> {
  if insert_sep == "\n" || insert_sep == "\r\n" {
    Ok(())
  } else {
    Err("invalid insert separator".to_string())
  }
}
/// The content under `[start, end)` as a removal that spills, when it is longer
/// than `ctx.min`: the run that already holds it, or a new file copied block by
/// block.
fn spill_removed<D: Doc + ?Sized>(
  doc: &D,
  start: u64,
  end: u64,
  ctx: &SpillCtx,
) -> Result<Removed, String> {
  if let Some(found) = doc.spill_cover(start, end) {
    return Ok(Removed::Spill(found));
  }
  spill::spill_range_with(&mut |a, b| doc.read(a, b), start, end, ctx).map(Removed::Spill)
}
/// `[start, end)` as the removal a pass hands to the journal: `None` to read it
/// under the lock when short, a spill when long, an error when long and there is
/// no folder.
fn plan_removed<D: Doc + ?Sized>(
  doc: &D,
  start: u64,
  end: u64,
  ctx: Option<&SpillCtx>,
) -> Result<Option<Removed>, String> {
  match ctx {
    Some(ctx) if end - start > ctx.min => spill_removed(doc, start, end, ctx).map(Some),
    None if end - start > spill::SPILL_MIN => Err(no_folder()),
    _ => Ok(None),
  }
}
/// New text collected by a pass: in memory while it stays within the spill
/// threshold, then in a spill file, written in blocks.
struct Sink<'a> {
  ctx: Option<&'a SpillCtx>,
  limit: u64,
  chunk: usize,
  mem: Vec<u8>,
  file: Option<SpillBuilder>,
  written: u64,
  /// The first byte pushed.
  first: Option<u8>,
}
/// What a `Sink` collected.
enum Made {
  Text(String),
  Run(SpillRef),
}

impl<'a> Sink<'a> {
  fn new(ctx: Option<&'a SpillCtx>, chunk: usize) -> Self {
    Sink {
      ctx,
      limit: ctx.map_or(spill::SPILL_MIN, |c| c.min),
      chunk: chunk.max(1),
      mem: Vec::new(),
      file: None,
      written: 0,
      first: None,
    }
  }
  fn push(&mut self, bytes: &[u8]) -> Result<(), String> {
    let Some(&first) = bytes.first() else {
      return Ok(());
    };
    self.first.get_or_insert(first);
    self.written += bytes.len() as u64;
    self.mem.extend_from_slice(bytes);
    if self.file.is_none() {
      if self.written > self.limit {
        self.file = Some(self.ctx.ok_or_else(no_folder)?.builder()?);
        self.flush()?;
      }
    } else if self.mem.len() >= self.chunk {
      self.flush()?;
    }
    Ok(())
  }
  /// `n` copies of `byte`.
  fn fill(&mut self, byte: u8, n: u64) -> Result<(), String> {
    let block = [byte; 4096];
    let mut left = n;
    while left > 0 {
      let take = left.min(block.len() as u64) as usize;
      self.push(&block[..take])?;
      left -= take as u64;
    }
    Ok(())
  }
  fn flush(&mut self) -> Result<(), String> {
    if let Some(file) = &mut self.file {
      for part in self.mem.chunks(self.chunk) {
        file.write_all(part).map_err(|e| e.to_string())?;
      }
      self.mem.clear();
    }
    Ok(())
  }
  fn finish(mut self) -> Result<Made, String> {
    self.flush()?;
    match self.file.take() {
      None => String::from_utf8(std::mem::take(&mut self.mem))
        .map(Made::Text)
        .map_err(|_| NOT_UTF8.to_string()),
      Some(file) => Ok(Made::Run(SpillRef {
        file: file.finish()?,
        start: 0,
        len: self.written,
      })),
    }
  }
}
/// Inserted text as an edit the frontend maps offsets through: the text itself
/// when short, else only its length.
fn applied_text(start: u64, end: u64, text: &str, keep_start: bool) -> AppliedEdit {
  if text.len() > INLINE_EDIT_MAX {
    return applied_len(start, end, text.len() as u64, keep_start);
  }
  AppliedEdit {
    start,
    end,
    text: text.to_string(),
    keep_start,
    fill: None,
    len: None,
  }
}
/// An edit whose new text is `len` bytes long and not sent.
fn applied_len(start: u64, end: u64, len: u64, keep_start: bool) -> AppliedEdit {
  AppliedEdit {
    start,
    end,
    text: String::new(),
    keep_start,
    fill: None,
    len: Some(len),
  }
}
/// The longest text an `AppliedEdit` of a pass carries.
const INLINE_EDIT_MAX: usize = 1024;
/// What `windowed_replace_range` and `windowed_enter` report: the edits that
/// were made (in the order they apply, each in the frame the one before it left),
/// the cursor after the inserted text, and the document statistics.
#[derive(Serialize, Debug)]
pub struct RangeResult {
  pub edits: Vec<AppliedEdit>,
  pub cursor: Pos,
  pub total_bytes: u64,
  pub total_lines: u64,
  pub clean: bool,
  pub generation: u64,
}
/// What `windowed_indent_range` reports: the edits (exact for the lines of
/// `map_lines`, one each for everything before and after them), the two ends of
/// the selection after the change, and the document statistics.
#[derive(Serialize, Debug)]
pub struct IndentResult {
  pub edits: Vec<AppliedEdit>,
  pub anchor: Pos,
  pub head: Pos,
  pub total_bytes: u64,
  pub total_lines: u64,
  pub clean: bool,
  pub generation: u64,
}
/// The part of a lone `\r` rewrite every command shares: whether the byte before
/// `start` is a lone `\r` that the first byte of the new content, `first`, would
/// join to a `\n`.
fn needs_rewrite<D: Doc + ?Sized>(doc: &D, start: u64, first: Option<u8>) -> Result<bool, String> {
  if start == 0 || first != Some(b'\n') {
    return Ok(false);
  }
  Ok(doc.read(start - 1, start)? == b"\r")
}
/// The rewrite edit of that byte to the separator.
fn rewrite_edit(start: u64, insert_sep: &str) -> Edit {
  Edit {
    start: start - 1,
    end: start,
    text: insert_sep.to_string(),
    keep_start: true,
    cascade: true,
  }
}
/// Core of `windowed_replace_range`. Three phases: the session is marked busy; the
/// ends are located and a long removal copied to a spill, in blocks, with the
/// lock released between them; the change is installed under a short lock if the
/// content is still the one that was read; the cursor is located in the result.
/// `between` runs before every block read.
#[allow(clippy::too_many_arguments)]
fn replace_range_core(
  state: &WindowedState,
  session_id: u64,
  anchor: &Pos,
  head: &Pos,
  text: &str,
  insert_sep: &str,
  new_group: bool,
  chunk: usize,
  interval: u64,
  between: &mut dyn FnMut(usize),
) -> Result<RangeResult, String> {
  check_sep(insert_sep)?;
  let ctx = state.pass_ctx(chunk, interval);
  let (generation, _busy) = begin_pass(state, state.lock_idle(session_id)?, session_id)?;
  let doc = Unlocked::new(state, session_id, generation, between);
  let (a, b) = (
    locate_pos(&doc, anchor, chunk)?,
    locate_pos(&doc, head, chunk)?,
  );
  let (start, end) = (a.offset.min(b.offset), a.offset.max(b.offset));
  if start == end && text.is_empty() {
    let stats = install(state, session_id, generation, |s| Ok(s.stats()))?;
    return range_result(&doc, Vec::new(), start, stats, chunk);
  }
  if ctx.is_none() && text.len() as u64 > spill::SPILL_MIN {
    return Err(no_folder());
  }
  let removed = plan_removed(&doc, start, end, ctx.as_ref())?;
  let first = match text.as_bytes().first() {
    Some(&byte) => Some(byte),
    None if end < doc.size()? => doc.read(end, end + 1)?.first().copied(),
    None => None,
  };
  let rewrite = needs_rewrite(&doc, start, first)?;
  let mut edits = vec![Edit {
    start,
    end,
    text: text.to_string(),
    keep_start: false,
    cascade: false,
  }];
  let mut applied = vec![applied_text(start, end, text, false)];
  let mut cursor = start + text.len() as u64;
  if rewrite {
    edits.push(rewrite_edit(start, insert_sep));
    applied.push(applied_text(start - 1, start, insert_sep, true));
    cursor += insert_sep.len() as u64 - 1;
  }
  let stats = install(state, session_id, generation, |s| {
    s.apply_prepared(
      edits,
      new_group,
      ctx.as_ref(),
      removed.map(|removed| (0, removed)),
    )
  })?;
  finish_sel(state, session_id, &mut || doc.pause());
  range_result(&doc, applied, cursor, stats, chunk)
}
/// The result of a range command, with `cursor` located in the content as it is
/// after the change (phase three).
fn range_result(
  doc: &Unlocked,
  edits: Vec<AppliedEdit>,
  cursor: u64,
  stats: DocStats,
  chunk: usize,
) -> Result<RangeResult, String> {
  doc.moved_to(stats.generation);
  Ok(RangeResult {
    edits,
    cursor: pos_chunked(doc, cursor, chunk)?,
    total_bytes: stats.total_bytes,
    total_lines: stats.total_lines,
    clean: stats.clean,
    generation: stats.generation,
  })
}
/// Whether `seq`, one whole multi-byte character, is JavaScript `\s`: not
/// U+0085, and not `char::is_whitespace`.
fn is_wide_space(seq: &[u8]) -> bool {
  matches!(
    seq,
    [0xC2, 0xA0]
      | [0xE1, 0x9A, 0x80]
      | [0xE2, 0x80, 0x80..=0x8A | 0xA8 | 0xA9 | 0xAF]
      | [0xE2, 0x81, 0x9F]
      | [0xE3, 0x80, 0x80]
      | [0xEF, 0xBB, 0xBF]
  )
}
/// What `Prefix::feed` made of a byte.
enum Fed {
  /// Part of the leading whitespace (or the start of a character that may be).
  Space,
  /// Not whitespace: `Prefix::held` holds the bytes of the character it is in.
  Stop,
}
/// The whitespace a line opens with, taken byte by byte, so the line may arrive
/// in blocks of any size. Columns use tab size 4.
struct Prefix {
  /// Columns of the whitespace.
  cols: u64,
  /// UTF-16 units of the whitespace.
  units: u64,
  /// Bytes of the whitespace.
  bytes: u64,
  /// Plain spaces before anything else.
  spaces: u64,
  only_spaces: bool,
  held: [u8; 3],
  held_len: usize,
}

impl Prefix {
  fn new() -> Self {
    Prefix {
      cols: 0,
      units: 0,
      bytes: 0,
      spaces: 0,
      only_spaces: true,
      held: [0; 3],
      held_len: 0,
    }
  }
  fn take(&mut self, bytes: u64, cols: u64) {
    self.cols += cols;
    self.units += 1;
    self.bytes += bytes;
  }
  fn feed(&mut self, b: u8) -> Fed {
    if self.held_len == 0 {
      match b {
        b' ' => {
          self.take(1, 1);
          if self.only_spaces {
            self.spaces += 1;
          }
        }
        b'\t' => {
          self.take(1, 4 - self.cols % 4);
          self.only_spaces = false;
        }
        0x0B | 0x0C => {
          self.take(1, 1);
          self.only_spaces = false;
        }
        0xC2 | 0xE1 | 0xE2 | 0xE3 | 0xEF => {
          self.held[0] = b;
          self.held_len = 1;
        }
        _ => {
          self.held[0] = b;
          self.held_len = 1;
          return Fed::Stop;
        }
      }
      return Fed::Space;
    }
    self.held[self.held_len] = b;
    self.held_len += 1;
    let need = if self.held[0] == 0xC2 { 2 } else { 3 };
    if self.held_len < need {
      return Fed::Space;
    }
    if !is_wide_space(&self.held[..need]) {
      return Fed::Stop;
    }
    self.take(need as u64, 1);
    self.only_spaces = false;
    self.held_len = 0;
    Fed::Space
  }
}
/// The whitespace the line starting at `start` opens with, and whether the line
/// is nothing else. Reads at most `chunk` bytes at a time and stops at the first
/// character that is not whitespace.
fn leading_space<D: Doc + ?Sized>(
  doc: &D,
  start: u64,
  chunk: usize,
) -> Result<(Prefix, bool), String> {
  let len = doc.size()?;
  let chunk = chunk.max(1) as u64;
  let mut prefix = Prefix::new();
  let mut at = start;
  while at < len {
    let to = (at + chunk).min(len);
    for &b in &doc.read(at, to)? {
      if b == b'\n' || b == b'\r' {
        return Ok((prefix, true));
      }
      if let Fed::Stop = prefix.feed(b) {
        return Ok((prefix, false));
      }
    }
    at = to;
  }
  Ok((prefix, true))
}
/// UTF-16 units before byte `upto` of the document, a line break of any kind one
/// unit: the position CodeMirror gives the text there.
fn utf16_before<D: Doc + ?Sized>(doc: &D, upto: u64, chunk: usize) -> Result<u64, String> {
  let chunk = chunk.max(1) as u64;
  let (mut at, mut total, mut after_cr) = (0u64, 0u64, false);
  while at < upto {
    let to = (at + chunk).min(upto);
    let bytes = doc.read(at, to)?;
    let mut joined = bytes.windows(2).filter(|w| *w == b"\r\n").count() as u64;
    if after_cr && bytes.first() == Some(&b'\n') {
      joined += 1;
    }
    total += utf16_units(&bytes) - joined;
    after_cr = bytes.last() == Some(&b'\r');
    at = to;
  }
  Ok(total)
}
/// `insertNewlineAndIndent` moves the start to the line start when `P + col <= w`
/// (CodeMirror cuts the line text at the absolute position of the start): `w` is
/// the whitespace the line opens with, `col` the start's column, `P` the line's
/// position in the document. `B / 3 <= P <= B` for its byte offset `B`, so `P` is
/// counted only between those bounds.
fn snaps_to_line_start<D: Doc + ?Sized>(
  doc: &D,
  from: &Located,
  w: u64,
  chunk: usize,
) -> Result<bool, String> {
  let (b, col) = (from.line_start, from.col);
  if w < b.div_ceil(3) + col {
    return Ok(false);
  }
  if w >= b + col {
    return Ok(true);
  }
  Ok(utf16_before(doc, b, chunk)? + col <= w)
}
/// Core of `windowed_enter`: what `insertNewlineAndIndent` does with no language,
/// for a selection from `anchor` to `head`, in the three phases of
/// `replace_range_core`.
#[allow(clippy::too_many_arguments)]
fn enter_core(
  state: &WindowedState,
  session_id: u64,
  anchor: &Pos,
  head: &Pos,
  insert_sep: &str,
  new_group: bool,
  chunk: usize,
  interval: u64,
  between: &mut dyn FnMut(usize),
) -> Result<RangeResult, String> {
  check_sep(insert_sep)?;
  let ctx = state.pass_ctx(chunk, interval);
  let (generation, _busy) = begin_pass(state, state.lock_idle(session_id)?, session_id)?;
  let doc = Unlocked::new(state, session_id, generation, between);
  let (a, b) = (
    locate_pos(&doc, anchor, chunk)?,
    locate_pos(&doc, head, chunk)?,
  );
  let (from, to) = if a.offset <= b.offset { (a, b) } else { (b, a) };
  // At byte 0 the empty syntax tree gives indentation 0.
  let (cols, snap) = if from.offset == 0 {
    (0, false)
  } else {
    let (lead, blank) = leading_space(&doc, from.line_start, chunk)?;
    let in_range = from.col > 0 && from.col < 100;
    let snap = in_range && (blank || snaps_to_line_start(&doc, &from, lead.units, chunk)?);
    (lead.cols, snap)
  };
  let start = if snap { from.line_start } else { from.offset };
  let end = to.offset;
  let removed = plan_removed(&doc, start, end, ctx.as_ref())?;
  let mut sink = Sink::new(ctx.as_ref(), chunk);
  sink.push(insert_sep.as_bytes())?;
  sink.fill(b' ', cols)?;
  let made = sink.finish()?;
  let rewrite = needs_rewrite(&doc, start, insert_sep.as_bytes().first().copied())?;
  let pre = rewrite.then(|| rewrite_edit(start, insert_sep));
  let mut applied = vec![made.applied(start, end)];
  let mut cursor = start + insert_sep.len() as u64 + cols;
  if rewrite {
    applied.push(applied_text(start - 1, start, insert_sep, true));
    cursor += insert_sep.len() as u64 - 1;
  }
  let stats = install(state, session_id, generation, |s| {
    made.install(s, start, end, pre, removed, new_group, ctx.as_ref())
  })?;
  finish_sel(state, session_id, &mut || doc.pause());
  range_result(&doc, applied, cursor, stats, chunk)
}

impl Made {
  /// The edit of putting this over `[start, end)`.
  fn applied(&self, start: u64, end: u64) -> AppliedEdit {
    match self {
      Made::Text(text) => applied_text(start, end, text, false),
      Made::Run(run) => applied_len(start, end, run.len, false),
    }
  }
  /// Replace `[start, end)` of `session` with this, plus the rewrite `pre` of the
  /// CR before it, as one undo step.
  #[allow(clippy::too_many_arguments)]
  fn install(
    self,
    session: &mut Session,
    start: u64,
    end: u64,
    pre: Option<Edit>,
    removed: Option<Removed>,
    new_group: bool,
    ctx: Option<&SpillCtx>,
  ) -> Result<DocStats, String> {
    match self {
      Made::Text(text) => {
        let mut edits = vec![Edit {
          start,
          end,
          text,
          keep_start: false,
          cascade: false,
        }];
        edits.extend(pre);
        session.apply_prepared(edits, new_group, ctx, removed.map(|removed| (0, removed)))
      }
      Made::Run(inserted) => session.replace_with_spill(
        SpillSwap {
          start,
          end,
          inserted,
          pre,
          removed,
        },
        new_group,
        ctx,
      ),
    }
  }
}
/// How a line ended.
#[derive(Clone, Copy)]
enum Ending {
  Lf,
  Crlf,
  /// A lone `\r`, held back until the output after it shows whether a `\n`
  /// would join it.
  Cr,
}
/// What an edit of the indent pass inserted.
#[derive(Clone, Copy)]
enum Put {
  Spaces(u64),
  Sep,
}
/// The streaming core of `windowed_indent_range`: takes the lines of a range in
/// blocks and writes them, indented or outdented, to a `Sink`. A lone `\r` that
/// an emptied line would leave before a `\n` is written as the insert separator
/// (the whole run of them for `\n`), as `junctionRewrites` does. Every edit goes
/// through `edit`, ascending, which maps the offsets in `targets` as
/// `mapPos(pos, 1)` does.
struct Engine<'a> {
  outdent: bool,
  sep: &'a str,
  sink: Sink<'a>,
  /// Lines in the range, and how many have ended.
  total: u64,
  done: u64,
  line_start: u64,
  prefix: Prefix,
  in_prefix: bool,
  cr_at: Option<u64>,
  /// Lone `\r` line ends held back, and the offset of the last.
  pending: u64,
  pending_last: u64,
  changed: bool,
  /// Bytes the edits so far added.
  delta: i64,
  targets: [(u64, Option<u64>); 2],
  region: (u64, u64),
  window: (u64, u64),
  /// Edits inside the window, ascending.
  in_window: Vec<AppliedEdit>,
  /// Net growth of the edits before and after the window.
  before: Option<i64>,
  after: Option<i64>,
  /// The change of the text the edits make, when the step keeps one; None once
  /// it could not be built.
  change: Option<ChangeBuilder<'a>>,
}

impl<'a> Engine<'a> {
  #[allow(clippy::too_many_arguments)]
  fn new(
    outdent: bool,
    sep: &'a str,
    sink: Sink<'a>,
    total: u64,
    region: (u64, u64),
    window: (u64, u64),
    targets: [u64; 2],
    change: Option<ChangeBuilder<'a>>,
  ) -> Self {
    Engine {
      outdent,
      sep,
      sink,
      total,
      done: 0,
      line_start: region.0,
      prefix: Prefix::new(),
      in_prefix: false,
      cr_at: None,
      pending: 0,
      pending_last: 0,
      changed: false,
      delta: 0,
      targets: [(targets[0], None), (targets[1], None)],
      region,
      window,
      in_window: Vec::new(),
      before: None,
      after: None,
      change,
    }
  }
  fn begin_line(&mut self, start: u64) -> Result<(), String> {
    self.line_start = start;
    self.prefix = Prefix::new();
    self.in_prefix = self.outdent;
    if !self.outdent {
      self.changed = true;
      self.edit(start, 0, 2, Put::Spaces(2));
      self.put_text(b"  ")?;
    }
    Ok(())
  }
  /// Text of the current line (never empty), after the `\r` line ends before it.
  fn put_text(&mut self, bytes: &[u8]) -> Result<(), String> {
    self.flush_pending()?;
    self.sink.push(bytes)
  }
  fn flush_pending(&mut self) -> Result<(), String> {
    let n = std::mem::take(&mut self.pending);
    self.sink.fill(b'\r', n)
  }
  /// A `\n` follows the held `\r` line ends directly: write them as the
  /// separator. For `\n` that is every one of them, else only the last.
  fn join_pending(&mut self) -> Result<(), String> {
    let n = std::mem::take(&mut self.pending);
    if n == 0 {
      return Ok(());
    }
    self.changed = true;
    if self.sep == "\n" {
      return self.sink.fill(b'\n', n);
    }
    self.sink.fill(b'\r', n - 1)?;
    self.sink.push(b"\r\n")?;
    self.edit(self.pending_last, 1, 2, Put::Sep);
    Ok(())
  }
  fn end_line(&mut self, ending: Ending, at: u64, next: u64) -> Result<(), String> {
    match ending {
      Ending::Lf => {
        self.join_pending()?;
        self.sink.push(b"\n")?;
      }
      Ending::Crlf => {
        self.flush_pending()?;
        self.sink.push(b"\r\n")?;
      }
      Ending::Cr => {
        self.pending += 1;
        self.pending_last = at;
      }
    }
    self.done += 1;
    if self.done < self.total {
      self.begin_line(next)?;
    }
    Ok(())
  }
  /// The leading whitespace of an outdented line is complete: write what
  /// replaces it. `lf` when the line ends in `\n`.
  fn end_prefix(&mut self, lf: bool) -> Result<(), String> {
    self.in_prefix = false;
    if self.prefix.bytes == 0 {
      return Ok(());
    }
    // `indentLess`: the whitespace becomes the spaces of its width less two, and
    // the plain spaces it opens with, up to that many, stay as they are.
    let spaces = self.prefix.cols.saturating_sub(2);
    let keep = self.prefix.spaces.min(spaces);
    let (at, len) = (self.line_start + keep, self.prefix.bytes - keep);
    self.changed = true;
    if lf && spaces == 0 {
      self.join_pending()?;
    }
    self.edit(at, len, spaces - keep, Put::Spaces(spaces - keep));
    if spaces > 0 {
      self.flush_pending()?;
      self.sink.fill(b' ', spaces)?;
    }
    Ok(())
  }
  /// One edit of the pass: `[at, at + len)` becomes `ins` bytes.
  fn edit(&mut self, at: u64, len: u64, ins: u64, put: Put) {
    if let Some(change) = &mut self.change {
      if change.replace(at, len, ins).is_err() {
        self.change = None;
      }
    }
    let delta = self.delta;
    for target in &mut self.targets {
      let p = target.0;
      if target.1.is_some() || p > at + len {
        continue;
      }
      let moved = (at as i64 + delta) as u64;
      target.1 = Some(if p < at {
        (p as i64 + delta) as u64
      } else if len == 0 || p > at {
        moved + ins
      } else {
        moved
      });
    }
    self.delta += ins as i64 - len as i64;
    let (w0, w1) = self.window;
    let growth = ins as i64 - len as i64;
    if at >= w1 {
      *self.after.get_or_insert(0) += growth;
    } else if at < w0 {
      *self.before.get_or_insert(0) += growth;
    } else {
      self.in_window.push(match put {
        Put::Spaces(n) if n <= INLINE_EDIT_MAX as u64 => {
          applied_text(at, at + len, &" ".repeat(n as usize), false)
        }
        Put::Spaces(n) => applied_len(at, at + len, n, false),
        Put::Sep => applied_text(at, at + len, self.sep, true),
      });
    }
  }
  /// Take the bytes `bytes`, which start at document offset `base`.
  fn feed(&mut self, bytes: &[u8], base: u64) -> Result<(), String> {
    let mut i = 0usize;
    while i < bytes.len() && self.done < self.total {
      let abs = base + i as u64;
      if let Some(cr) = self.cr_at.take() {
        if bytes[i] == b'\n' {
          self.end_line(Ending::Crlf, cr, abs + 1)?;
          i += 1;
          continue;
        }
        self.end_line(Ending::Cr, cr, abs)?;
        if self.done >= self.total {
          break;
        }
      }
      if self.in_prefix {
        let b = bytes[i];
        if b == b'\n' {
          self.end_prefix(true)?;
          self.end_line(Ending::Lf, abs, abs + 1)?;
        } else if b == b'\r' {
          self.end_prefix(false)?;
          self.cr_at = Some(abs);
        } else if let Fed::Stop = self.prefix.feed(b) {
          self.end_prefix(false)?;
          let held = self.prefix.held;
          self.put_text(&held[..self.prefix.held_len])?;
        }
        i += 1;
        continue;
      }
      let rest = &bytes[i..];
      let n = rest
        .iter()
        .position(|&b| b == b'\n' || b == b'\r')
        .unwrap_or(rest.len());
      if n > 0 {
        self.put_text(&rest[..n])?;
      }
      i += n;
      if i < bytes.len() {
        let abs = base + i as u64;
        if bytes[i] == b'\n' {
          self.end_line(Ending::Lf, abs, abs + 1)?;
        } else {
          self.cr_at = Some(abs);
        }
        i += 1;
      }
    }
    Ok(())
  }
  /// The range is read: close the last line, which has no line end of its own at
  /// the end of the document.
  fn finish(&mut self) -> Result<(), String> {
    if let Some(cr) = self.cr_at.take() {
      self.end_line(Ending::Cr, cr, cr + 1)?;
    }
    if self.done < self.total {
      if self.in_prefix {
        self.end_prefix(false)?;
      }
      self.done += 1;
    }
    self.flush_pending()?;
    let delta = self.delta;
    for target in &mut self.targets {
      if target.1.is_none() {
        target.1 = Some((target.0 as i64 + delta) as u64);
      }
    }
    Ok(())
  }
  /// The pieces a finished pass hands on: the sink, whether anything changed, the
  /// edits for the frontend and where the two ends went. The edits are the ones
  /// after the window as one, those in it one by one, those before it as one, from
  /// the highest start down so each still sits where its coordinates say.
  fn into_parts(self) -> Parts<'a> {
    let (r0, r1) = self.region;
    let (w0, w1) = self.window;
    let mut edits = Vec::with_capacity(self.in_window.len() + 2);
    if let Some(growth) = self.after {
      let start = w1.max(r0);
      edits.push(applied_len(
        start,
        r1,
        ((r1 - start) as i64 + growth) as u64,
        true,
      ));
    }
    edits.extend(self.in_window.into_iter().rev());
    if let Some(growth) = self.before {
      edits.push(applied_len(
        r0,
        w0,
        ((w0 - r0) as i64 + growth) as u64,
        false,
      ));
    }
    Parts {
      sink: self.sink,
      changed: self.changed,
      change: self.change,
      edits,
      ends: [
        self.targets[0].1.unwrap_or(0),
        self.targets[1].1.unwrap_or(0),
      ],
    }
  }
}
/// What `Engine::into_parts` hands on.
struct Parts<'a> {
  sink: Sink<'a>,
  changed: bool,
  change: Option<ChangeBuilder<'a>>,
  edits: Vec<AppliedEdit>,
  ends: [u64; 2],
}
/// Core of `windowed_indent_range`: `indentMore` or `indentLess` on the lines of
/// the selection from `anchor` to `head` (`changeBySelectedLine`), the new lines
/// written to a `Sink` as they are read, in the three phases of
/// `replace_range_core`. `map_lines` is the window the frontend shows.
#[allow(clippy::too_many_arguments)]
fn indent_range_core(
  state: &WindowedState,
  session_id: u64,
  anchor: &Pos,
  head: &Pos,
  outdent: bool,
  insert_sep: &str,
  map_lines: (u64, u64),
  new_group: bool,
  chunk: usize,
  interval: u64,
  between: &mut dyn FnMut(usize),
) -> Result<IndentResult, String> {
  check_sep(insert_sep)?;
  let ctx = state.pass_ctx(chunk, interval);
  let idle = state.lock_idle(session_id)?;
  let tracked = idle
    .get(&session_id)
    .is_some_and(|session| session.tracks_change());
  let (generation, _busy) = begin_pass(state, idle, session_id)?;
  let doc = Unlocked::new(state, session_id, generation, between);
  let (a, b) = (
    locate_pos(&doc, anchor, chunk)?,
    locate_pos(&doc, head, chunk)?,
  );
  let (from, to) = if a.offset <= b.offset {
    (&a, &b)
  } else {
    (&b, &a)
  };
  // A range that ends at the start of a line leaves that line alone.
  let skip_last = from.offset != to.offset && to.offset == to.line_start;
  let last_line = if skip_last { to.line - 1 } else { to.line };
  let region = (from.line_start, doc_line_offset(&doc, last_line + 1)?);
  if ctx.is_none() && region.1 - region.0 > spill::SPILL_MIN {
    return Err(no_folder());
  }
  let window = (
    doc_line_offset(&doc, map_lines.0)?,
    doc_line_offset(&doc, map_lines.1.max(map_lines.0))?,
  );
  let mut engine = Engine::new(
    outdent,
    insert_sep,
    Sink::new(ctx.as_ref(), chunk),
    last_line - from.line + 1,
    region,
    window,
    [a.offset, b.offset],
    tracked.then(|| ChangeBuilder::new(region.0, ctx.as_ref())),
  );
  engine.begin_line(region.0)?;
  let mut at = region.0;
  while at < region.1 {
    let to = (at + chunk.max(1) as u64).min(region.1);
    engine.feed(&doc.read(at, to)?, at)?;
    at = to;
  }
  engine.finish()?;
  let Parts {
    sink,
    changed,
    change,
    mut edits,
    ends,
  } = engine.into_parts();
  if !changed {
    // Nothing to do: no journal entry, no new generation.
    let stats = install(state, session_id, generation, |s| Ok(s.stats()))?;
    return indent_result(&doc, Vec::new(), [a.offset, b.offset], stats, chunk);
  }
  let first = match sink.first {
    Some(byte) => Some(byte),
    None if region.1 < doc.size()? => doc.read(region.1, region.1 + 1)?.first().copied(),
    None => None,
  };
  let rewrite = needs_rewrite(&doc, region.0, first)?;
  let removed = plan_removed(&doc, region.0, region.1, ctx.as_ref())?;
  let mut shift = 0;
  if rewrite {
    edits.push(applied_text(region.0 - 1, region.0, insert_sep, true));
    shift = insert_sep.len() as u64 - 1;
  }
  let made = sink.finish()?;
  let pre = rewrite.then(|| rewrite_edit(region.0, insert_sep));
  // The change CodeMirror records: a section per line, where the one edit of the
  // journal covers the whole region.
  let change = match change {
    Some(change) => change
      .finish(rewrite.then_some(insert_sep.len() as u64), doc.size()?)
      .ok(),
    None => None,
  };
  let stats = install(state, session_id, generation, |s| {
    s.pending_change = change;
    let done = made.install(s, region.0, region.1, pre, removed, new_group, ctx.as_ref());
    s.pending_change = None;
    done
  })?;
  finish_sel(state, session_id, &mut || doc.pause());
  indent_result(
    &doc,
    edits,
    [ends[0] + shift, ends[1] + shift],
    stats,
    chunk,
  )
}
/// The result of an indent command, with the two ends located in the content as
/// it is now (phase three).
fn indent_result(
  doc: &Unlocked,
  edits: Vec<AppliedEdit>,
  ends: [u64; 2],
  stats: DocStats,
  chunk: usize,
) -> Result<IndentResult, String> {
  doc.moved_to(stats.generation);
  Ok(IndentResult {
    edits,
    anchor: pos_chunked(doc, ends[0], chunk)?,
    head: pos_chunked(doc, ends[1], chunk)?,
    total_bytes: stats.total_bytes,
    total_lines: stats.total_lines,
    clean: stats.clean,
    generation: stats.generation,
  })
}
/// Core of `windowed_reindent_first`: `indentSelection` with no language, where
/// only byte 0 has an indentation (0), empties the whitespace line 0 opens with
/// and moves the two ends through the removal, when the selection starts on
/// that line. The whitespace is scanned in blocks and removed as one step (a
/// long run spills), in the three phases of `replace_range_core`. With nothing
/// to remove nothing changes and no step is made.
#[allow(clippy::too_many_arguments)]
fn reindent_first_core(
  state: &WindowedState,
  session_id: u64,
  anchor: &Pos,
  head: &Pos,
  new_group: bool,
  chunk: usize,
  interval: u64,
  between: &mut dyn FnMut(usize),
) -> Result<IndentResult, String> {
  let ctx = state.pass_ctx(chunk, interval);
  let (generation, _busy) = begin_pass(state, state.lock_idle(session_id)?, session_id)?;
  let doc = Unlocked::new(state, session_id, generation, between);
  // Only a selection that starts on line 0 covers it.
  let covers = anchor.line.min(head.line) == 0;
  let lead = if covers {
    leading_space(&doc, 0, chunk)?.0
  } else {
    Prefix::new()
  };
  let end = lead.bytes;
  if end == 0 {
    let stats = install(state, session_id, generation, |s| Ok(s.stats()))?;
    return Ok(reindent_result(Vec::new(), *anchor, *head, stats));
  }
  let removed = plan_removed(&doc, 0, end, ctx.as_ref())?;
  let edits = vec![Edit {
    start: 0,
    end,
    text: String::new(),
    keep_start: false,
    cascade: false,
  }];
  let stats = install(state, session_id, generation, |s| {
    s.apply_prepared(edits, new_group, ctx.as_ref(), removed.map(|r| (0, r)))
  })?;
  finish_sel(state, session_id, &mut || doc.pause());
  // The columns of line 0 move left by the units removed, none below 0.
  let moved = |p: &Pos| Pos {
    line: p.line,
    col: if p.line == 0 {
      p.col.saturating_sub(lead.units)
    } else {
      p.col
    },
  };
  Ok(reindent_result(
    vec![applied_text(0, end, "", false)],
    moved(anchor),
    moved(head),
    stats,
  ))
}
/// What `windowed_reindent_first` reports.
fn reindent_result(
  edits: Vec<AppliedEdit>,
  anchor: Pos,
  head: Pos,
  stats: DocStats,
) -> IndentResult {
  IndentResult {
    edits,
    anchor,
    head,
    total_bytes: stats.total_bytes,
    total_lines: stats.total_lines,
    clean: stats.clean,
    generation: stats.generation,
  }
}
/// Replace the text between two positions (either order) with `text`, whose line
/// breaks are `insert_sep` already, as one undoable step. The ends are converted
/// and a long removal copied to a spill with the session's lock released between
/// blocks, so other sessions keep working. A lone `\r` the change would leave
/// directly before a `\n` is rewritten to `insert_sep` in the same step, as
/// `windowed_apply` does for an edit. Without a temp folder a removal longer than
/// the spill threshold is refused.
#[allow(clippy::too_many_arguments)]
#[tauri::command(async)]
pub fn windowed_replace_range(
  state: State<WindowedState>,
  session_id: u64,
  anchor: Pos,
  head: Pos,
  text: String,
  insert_sep: String,
  new_group: bool,
  sel_before: Option<StepSel>,
) -> Result<RangeResult, String> {
  let _pending = state.hold_start(session_id, sel_before)?;
  replace_range_core(
    &state,
    session_id,
    &anchor,
    &head,
    &text,
    &insert_sep,
    new_group,
    SCAN_CHUNK,
    CHECKPOINT_INTERVAL,
    &mut |_| {},
  )
}
/// The clipboard holds our clip: the paste is one of that clip, not of text.
const OURS: &str = "ours";
/// Writes pasted text to a `Sink` with every line break turned into the insert
/// separator: `\r\n`, a lone `\r` and `\n` are one break each.
struct SepWriter<'a, 'b> {
  sink: &'a mut Sink<'b>,
  sep: &'a [u8],
  /// The last break was a `\r`, whose `\n` may open the next piece.
  after_cr: bool,
  out: Vec<u8>,
  /// Bytes taken so far.
  fed: u64,
}

impl<'a, 'b> SepWriter<'a, 'b> {
  fn new(sink: &'a mut Sink<'b>, sep: &'a str) -> Self {
    SepWriter {
      sink,
      sep: sep.as_bytes(),
      after_cr: false,
      out: Vec::new(),
      fed: 0,
    }
  }
  fn push(&mut self, bytes: &[u8]) -> Result<(), String> {
    self.fed += bytes.len() as u64;
    self.out.clear();
    let mut i = 0;
    while i < bytes.len() {
      if self.after_cr {
        self.after_cr = false;
        if bytes[i] == b'\n' {
          i += 1;
          continue;
        }
      }
      let n = bytes[i..]
        .iter()
        .position(|&b| b == b'\r' || b == b'\n')
        .unwrap_or(bytes.len() - i);
      self.out.extend_from_slice(&bytes[i..i + n]);
      i += n;
      if i < bytes.len() {
        self.out.extend_from_slice(self.sep);
        self.after_cr = bytes[i] == b'\r';
        i += 1;
      }
    }
    self.sink.push(&self.out)
  }
  /// The text is over; a line-wise paste ends in a break of its own.
  fn finish(&mut self, linewise: bool) -> Result<(), String> {
    if linewise {
      self.sink.push(self.sep)?;
    }
    Ok(())
  }
}
/// Core of the pastes: `source` is poured into a `Sink` in `chunk` sized reads, its
/// line breaks turned into `insert_sep`, and put over the selection from `anchor`
/// to `head` (or, `linewise`, above the line of the caret `head`), in the three
/// phases of `replace_range_core`. A source with no bytes changes nothing.
#[allow(clippy::too_many_arguments)]
fn paste_core(
  state: &WindowedState,
  session_id: u64,
  anchor: &Pos,
  head: &Pos,
  linewise: bool,
  source: &mut dyn Read,
  insert_sep: &str,
  new_group: bool,
  chunk: usize,
  interval: u64,
  between: &mut dyn FnMut(usize),
) -> Result<RangeResult, String> {
  check_sep(insert_sep)?;
  let ctx = state.pass_ctx(chunk, interval);
  let (generation, _busy) = begin_pass(state, state.lock_idle(session_id)?, session_id)?;
  let doc = Unlocked::new(state, session_id, generation, between);
  let (a, b) = (
    locate_pos(&doc, anchor, chunk)?,
    locate_pos(&doc, head, chunk)?,
  );
  let (start, end) = if linewise {
    if a.offset != b.offset {
      return Err("a line-wise paste needs a caret".to_string());
    }
    (b.line_start, b.line_start)
  } else {
    (a.offset.min(b.offset), a.offset.max(b.offset))
  };
  let removed = plan_removed(&doc, start, end, ctx.as_ref())?;
  let mut sink = Sink::new(ctx.as_ref(), chunk);
  let fed = {
    let mut text = SepWriter::new(&mut sink, insert_sep);
    let mut buf = vec![0u8; chunk.max(1)];
    loop {
      match source.read(&mut buf) {
        Ok(0) => break,
        Ok(n) => text.push(&buf[..n])?,
        Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
        Err(e) => return Err(clip_read_error(&e)),
      }
    }
    text.finish(linewise)?;
    text.fed
  };
  if fed == 0 {
    let stats = install(state, session_id, generation, |s| Ok(s.stats()))?;
    return range_result(&doc, Vec::new(), b.offset, stats, chunk);
  }
  let rewrite = needs_rewrite(&doc, start, sink.first)?;
  let made = sink.finish()?;
  let inserted = match &made {
    Made::Text(text) => text.len() as u64,
    Made::Run(run) => run.len,
  };
  let pre = rewrite.then(|| rewrite_edit(start, insert_sep));
  let mut applied = vec![made.applied(start, end)];
  let mut cursor = if linewise {
    b.offset + inserted
  } else {
    start + inserted
  };
  if rewrite {
    applied.push(applied_text(start - 1, start, insert_sep, true));
    cursor += insert_sep.len() as u64 - 1;
  }
  let stats = install(state, session_id, generation, |s| {
    made.install(s, start, end, pre, removed, new_group, ctx.as_ref())
  })?;
  finish_sel(state, session_id, &mut || doc.pause());
  range_result(&doc, applied, cursor, stats, chunk)
}
/// Core of `windowed_paste_clip`: the pinned clip is found first, so a pin that is
/// gone touches nothing; then `paste_core`.
#[allow(clippy::too_many_arguments)]
fn paste_clip_core(
  state: &WindowedState,
  session_id: u64,
  anchor: &Pos,
  head: &Pos,
  open: &dyn Fn() -> Result<Arc<File>, String>,
  linewise: bool,
  insert_sep: &str,
  new_group: bool,
  chunk: usize,
  interval: u64,
  between: &mut dyn FnMut(usize),
) -> Result<RangeResult, String> {
  let mut clip = PinReader::new(open()?);
  paste_core(
    state, session_id, anchor, head, linewise, &mut clip, insert_sep, new_group, chunk, interval,
    between,
  )
}
/// Core of `windowed_paste_system`: the text another app put on the clipboard is
/// pasted like a clip is; `system` finds it. A clipboard that holds our clip is
/// `OURS`, and no text changes nothing.
#[allow(clippy::too_many_arguments)]
fn paste_system_core(
  state: &WindowedState,
  session_id: u64,
  anchor: &Pos,
  head: &Pos,
  system: &dyn Fn() -> Result<SystemText, String>,
  insert_sep: &str,
  new_group: bool,
  chunk: usize,
  interval: u64,
  between: &mut dyn FnMut(usize),
) -> Result<RangeResult, String> {
  let text = match system()? {
    SystemText::Ours => return Err(OURS.to_string()),
    SystemText::Text(text) => text.unwrap_or_default(),
  };
  paste_core(
    state,
    session_id,
    anchor,
    head,
    false,
    &mut text.as_bytes(),
    insert_sep,
    new_group,
    chunk,
    interval,
    between,
  )
}
/// Paste the pinned clip (`clip_pin`) over the selection from `anchor` to `head`
/// (or, `linewise`, above the line of the caret), its text streamed from the clip
/// file and never held in memory, as one undoable step. The clip is the one the
/// pin was made for, whatever the clipboard holds now. `pin-gone` when the pin was
/// released or ran out: nothing is changed then.
#[allow(clippy::too_many_arguments)]
#[tauri::command(async)]
pub fn windowed_paste_clip(
  state: State<WindowedState>,
  session_id: u64,
  anchor: Pos,
  head: Pos,
  pin: u64,
  linewise: bool,
  insert_sep: String,
  new_group: bool,
  sel_before: Option<StepSel>,
) -> Result<RangeResult, String> {
  let _pending = state.hold_start(session_id, sel_before)?;
  paste_clip_core(
    &state,
    session_id,
    &anchor,
    &head,
    &|| clipboard_store::pinned(pin),
    linewise,
    &insert_sep,
    new_group,
    SCAN_CHUNK,
    CHECKPOINT_INTERVAL,
    &mut |_| {},
  )
}
/// Paste the text another app put on the clipboard over the selection from
/// `anchor` to `head`, as `windowed_paste_clip` does a clip. It is read behind the
/// clipboard's read gate; `ours` when the clipboard turns out to hold our clip
/// (paste that instead), and nothing changes when there is no text.
#[allow(clippy::too_many_arguments)]
#[tauri::command(async)]
pub fn windowed_paste_system(
  app: AppHandle,
  state: State<WindowedState>,
  session_id: u64,
  anchor: Pos,
  head: Pos,
  insert_sep: String,
  new_group: bool,
  sel_before: Option<StepSel>,
) -> Result<RangeResult, String> {
  let _pending = state.hold_start(session_id, sel_before)?;
  paste_system_core(
    &state,
    session_id,
    &anchor,
    &head,
    &|| clipboard_store::system_text(&app),
    &insert_sep,
    new_group,
    SCAN_CHUNK,
    CHECKPOINT_INTERVAL,
    &mut |_| {},
  )
}
/// The most bytes `clip_read_chunk` returns.
const CLIP_CHUNK: usize = 1024 * 1024;
/// A piece of a clip: its text with every line break written `\n`, and where the
/// next piece starts.
#[derive(Serialize, Debug, PartialEq, Eq)]
pub struct ClipChunk {
  pub text: String,
  pub next: u64,
}
/// Core of `clip_read_chunk`: up to `max` bytes of the clip from `offset`, cut
/// where a character ends. A `\r` that ends the piece takes the `\n` after it along
/// with it.
fn read_chunk_core(
  open: &dyn Fn() -> Result<Arc<File>, String>,
  offset: u64,
  max: usize,
) -> Result<ClipChunk, String> {
  read_chunk_with(open, &clipboard_store::read_at, offset, max)
}
/// A positional read of a clip file, `clipboard_store::read_at`.
type ReadAt = dyn Fn(&File, &mut [u8], u64) -> std::io::Result<usize>;
/// `read_chunk_core` reading with `read_at`.
fn read_chunk_with(
  open: &dyn Fn() -> Result<Arc<File>, String>,
  read_at: &ReadAt,
  offset: u64,
  max: usize,
) -> Result<ClipChunk, String> {
  let file = open()?;
  let mut buf = vec![0u8; max.max(4)];
  let mut len = 0;
  while len < buf.len() {
    match read_at(&file, &mut buf[len..], offset + len as u64) {
      Ok(0) => break,
      Ok(n) => len += n,
      Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
      Err(e) => return Err(clip_read_error(&e)),
    }
  }
  let whole = match std::str::from_utf8(&buf[..len]) {
    Ok(_) => len,
    Err(e) if e.error_len().is_none() => e.valid_up_to(),
    Err(_) => return Err(NOT_UTF8.to_string()),
  };
  let mut next = offset + whole as u64;
  if whole == len && buf[..whole].last() == Some(&b'\r') {
    let mut after = [0u8; 1];
    let peeked = read_at(&file, &mut after, next).map_err(|e| clip_read_error(&e))?;
    if peeked == 1 && after[0] == b'\n' {
      next += 1;
    }
  }
  let mut text = Vec::with_capacity(whole);
  let mut i = 0;
  while i < whole {
    match buf[i] {
      b'\r' => {
        text.push(b'\n');
        if buf.get(i + 1) == Some(&b'\n') && i + 1 < whole {
          i += 1;
        }
      }
      byte => text.push(byte),
    }
    i += 1;
  }
  let text = String::from_utf8(text).map_err(|_| NOT_UTF8.to_string())?;
  Ok(ClipChunk { text, next })
}
/// The next piece of the pinned clip (`clip_pin`) from byte `offset` on, for a paste
/// that goes through the page: at most 1 MiB, never half a character, line breaks
/// written `\n`. `pin-gone` when the pin was released or ran out.
#[tauri::command(async)]
pub fn clip_read_chunk(pin: u64, offset: u64) -> Result<ClipChunk, String> {
  read_chunk_core(&|| clipboard_store::pinned(pin), offset, CLIP_CHUNK)
}
/// Enter over a selection from `anchor` to `head`: what CodeMirror's
/// `insertNewlineAndIndent` does with no language (see `enter_core`).
#[tauri::command(async)]
pub fn windowed_enter(
  state: State<WindowedState>,
  session_id: u64,
  anchor: Pos,
  head: Pos,
  insert_sep: String,
  new_group: bool,
  sel_before: Option<StepSel>,
) -> Result<RangeResult, String> {
  let _pending = state.hold_start(session_id, sel_before)?;
  enter_core(
    &state,
    session_id,
    &anchor,
    &head,
    &insert_sep,
    new_group,
    SCAN_CHUNK,
    CHECKPOINT_INTERVAL,
    &mut |_| {},
  )
}
/// Tab or Shift+Tab over a selection from `anchor` to `head`: CodeMirror's
/// `indentMore` or `indentLess` on every line it touches (see
/// `indent_range_core`). `map_lines` is the line range the frontend shows.
#[allow(clippy::too_many_arguments)]
#[tauri::command(async)]
pub fn windowed_indent_range(
  state: State<WindowedState>,
  session_id: u64,
  anchor: Pos,
  head: Pos,
  outdent: bool,
  insert_sep: String,
  map_lines: (u64, u64),
  new_group: bool,
  sel_before: Option<StepSel>,
) -> Result<IndentResult, String> {
  let _pending = state.hold_start(session_id, sel_before)?;
  indent_range_core(
    &state,
    session_id,
    &anchor,
    &head,
    outdent,
    &insert_sep,
    map_lines,
    new_group,
    SCAN_CHUNK,
    CHECKPOINT_INTERVAL,
    &mut |_| {},
  )
}
/// Re-indent over a selection from `anchor` to `head` when the window cannot do
/// it: CodeMirror's `indentSelection` with no language, which only empties the
/// whitespace the file's first line opens with (see `reindent_first_core`).
#[tauri::command(async)]
pub fn windowed_reindent_first(
  state: State<WindowedState>,
  session_id: u64,
  anchor: Pos,
  head: Pos,
  new_group: bool,
  sel_before: Option<StepSel>,
) -> Result<IndentResult, String> {
  let _pending = state.hold_start(session_id, sel_before)?;
  reindent_first_core(
    &state,
    session_id,
    &anchor,
    &head,
    new_group,
    SCAN_CHUNK,
    CHECKPOINT_INTERVAL,
    &mut |_| {},
  )
}
/// Core of `clip_copy_session`: the text between two positions (either order) is
/// written to a clip file, block by block, with the lock released between the
/// blocks. The session is busy meanwhile and idle again when this returns, so the
/// clip goes to the system clipboard without holding anything up. Without a temp
/// folder nothing is read.
#[allow(clippy::too_many_arguments)]
fn clip_copy_session_core(
  state: &WindowedState,
  session_id: u64,
  anchor: &Pos,
  head: &Pos,
  linewise: bool,
  chunk: usize,
  interval: u64,
  between: &mut dyn FnMut(usize),
) -> Result<Written, String> {
  let dir = state.pass_ctx(chunk, interval).ok_or_else(no_folder)?.dir;
  let (generation, _busy) = begin_pass(state, state.lock_idle(session_id)?, session_id)?;
  let doc = Unlocked::new(state, session_id, generation, between);
  let (a, b) = (
    locate_pos(&doc, anchor, chunk)?,
    locate_pos(&doc, head, chunk)?,
  );
  let (start, end) = (a.offset.min(b.offset), a.offset.max(b.offset));
  let mut writer = ClipWriter::create(&dir, linewise)?;
  let mut at = start;
  while at < end {
    let to = (at + chunk.max(1) as u64).min(end);
    writer.push(&doc.read(at, to)?)?;
    at = to;
  }
  // The session is busy, so nothing can have changed it; make sure.
  install(state, session_id, generation, |_| Ok(()))?;
  writer.finish()
}
/// Copy the text between two positions (either order) to the system clipboard
/// through a clip file, so it is never held in memory. `linewise` marks a copy of
/// whole lines with no selection. `OfferFailed` also covers every error.
/// `reservation` is the one the window made for this copy; it is released when the
/// copy ends, however it ends.
#[tauri::command(async)]
pub fn clip_copy_session(
  app: AppHandle,
  state: State<WindowedState>,
  session_id: u64,
  anchor: Pos,
  head: Pos,
  linewise: bool,
  reservation: Option<u64>,
) -> ClipOutcome {
  let _release = clipboard_store::ReleaseOnDrop(reservation);
  clipboard_store::copy(&app, || {
    clip_copy_session_core(
      &state,
      session_id,
      &anchor,
      &head,
      linewise,
      SCAN_CHUNK,
      CHECKPOINT_INTERVAL,
      &mut |_| {},
    )
  })
}
/// Where CodeMirror's `ChangeDesc.mapPos(pos, assoc)` puts `pos` after `[start,
/// end)` became `ins` bytes.
fn map_pos(pos: u64, assoc: i8, start: u64, end: u64, ins: u64) -> u64 {
  if pos < start {
    pos
  } else if end > pos {
    if pos == start || assoc < 0 {
      start
    } else {
      start + ins
    }
  } else if end == pos && assoc < 0 && start == end {
    start
  } else {
    pos - (end - start) + ins
  }
}
/// `pos` after edits that apply one after another, each in the frame the one
/// before it left. A `fill` edit moves nothing.
fn map_through_edits(pos: u64, assoc: i8, edits: &[AppliedEdit]) -> u64 {
  edits.iter().fold(pos, |pos, e| {
    if e.fill.is_some() {
      return pos;
    }
    map_pos(
      pos,
      assoc,
      e.start,
      e.end,
      e.len.unwrap_or(e.text.len() as u64),
    )
  })
}
/// A selection's two ends (anchor, head) after a change, as `SelectionRange.map`
/// maps them: a cursor with assoc -1; otherwise the lower end with assoc 1 and the
/// upper with assoc -1, each end keeping its role.
fn map_selection(
  ends: [u64; 2],
  mut map: impl FnMut(u64, i8) -> Result<u64, String>,
) -> Result<[u64; 2], String> {
  let [anchor, head] = ends;
  if anchor == head {
    let at = map(anchor, -1)?;
    return Ok([at, at]);
  }
  let (low, high) = (map(anchor.min(head), 1)?, map(anchor.max(head), -1)?);
  Ok(if anchor < head {
    [low, high]
  } else {
    [high, low]
  })
}
/// The offsets of a tracked selection, found without holding the lock.
fn track_offsets<D: Doc + ?Sized>(
  doc: &D,
  track: &[Pos; 2],
  chunk: usize,
) -> Result<[u64; 2], String> {
  Ok([
    pos_to_offset_chunked(doc, &track[0], chunk)?,
    pos_to_offset_chunked(doc, &track[1], chunk)?,
  ])
}
/// The positions of a tracked selection's ends in the content as it is now.
fn tracked_pos<D: Doc + ?Sized>(doc: &D, ends: [u64; 2], chunk: usize) -> Result<[Pos; 2], String> {
  Ok([
    pos_chunked(doc, ends[0], chunk)?,
    pos_chunked(doc, ends[1], chunk)?,
  ])
}
/// Core of `windowed_undo` / `windowed_redo`: a step that recorded a selection is
/// undone or redone by `history_mapped_core`; any other by `track`, when there is
/// one (`history_tracked_core`), or on its own.
fn history_core(
  state: &WindowedState,
  session_id: u64,
  redo: bool,
  track: Option<&[Pos; 2]>,
  chunk: usize,
  interval: u64,
  between: &mut dyn FnMut(usize),
) -> Result<UndoResult, String> {
  let records = {
    let map = state.lock_idle(session_id)?;
    map
      .get(&session_id)
      .ok_or_else(|| UNKNOWN_SESSION.to_string())?
      .peek_history(redo)
      .is_some()
  };
  if records {
    return history_mapped_core(state, session_id, redo, chunk, interval, between);
  }
  match track {
    Some(track) => history_tracked_core(state, session_id, redo, track, chunk, interval, between),
    None => history_plain_core(state, session_id, redo, chunk, interval, between),
  }
}
/// Core of `windowed_undo` / `windowed_redo` for a step with no selection and no
/// `track`: a typing group is undone or redone under a short lock; a replace-all
/// or a run goes through a pass, which makes ready what its layer needs with the
/// lock released.
fn history_plain_core(
  state: &WindowedState,
  session_id: u64,
  redo: bool,
  chunk: usize,
  interval: u64,
  between: &mut dyn FnMut(usize),
) -> Result<UndoResult, String> {
  let layered = {
    let map = state.lock_idle(session_id)?;
    map
      .get(&session_id)
      .ok_or_else(|| UNKNOWN_SESSION.to_string())?
      .history_plan(redo)
      .is_some()
  };
  if !layered {
    return if redo {
      redo_core(state, session_id)
    } else {
      undo_core(state, session_id)
    };
  }
  history_pass(state, session_id, redo, chunk, interval, between)
}
/// The pass of a plain undo or redo of a layered step.
fn history_pass(
  state: &WindowedState,
  session_id: u64,
  redo: bool,
  chunk: usize,
  interval: u64,
  between: &mut dyn FnMut(usize),
) -> Result<UndoResult, String> {
  let ctx = state.pass_ctx(chunk, interval);
  let (generation, _busy) = begin_pass(state, state.lock_idle(session_id)?, session_id)?;
  let doc = Unlocked::new(state, session_id, generation, between);
  let mut prep = prepare_history(state, &doc, session_id, redo, ctx.as_ref())?;
  let mut result = install(state, session_id, generation, |s| {
    if redo {
      s.redo_with(ctx.as_ref(), &mut prep)
    } else {
      s.undo_with(ctx.as_ref(), &mut prep)
    }
  })?;
  finish_sel(state, session_id, &mut || doc.pause());
  settle_first_line(&doc, &mut result)?;
  Ok(result)
}
/// The line of the first change of a result that only reloads, found with the
/// lock released.
fn settle_first_line(doc: &Unlocked, result: &mut UndoResult) -> Result<(), String> {
  let Some(offset) = result.first_offset.take() else {
    return Ok(());
  };
  doc.moved_to(result.generation);
  let len = doc.size()?;
  result.first_line = doc.line_of(offset.min(len)).unwrap_or(0);
  Ok(())
}
/// The text of the session in one spill file, streamed with the lock released.
fn flatten(doc: &Unlocked, ctx: Option<&SpillCtx>) -> Result<Arc<SpillFile>, String> {
  let ctx = ctx.ok_or_else(no_folder)?;
  let len = doc.size()?;
  Ok(spill::spill_range_with(&mut |a, b| doc.read(a, b), 0, len, ctx)?.file)
}
/// What the step an undo or a redo is about to take puts on the table.
struct Plan {
  /// A layer goes over the table.
  stacks: bool,
  /// Layers the table has.
  depth: usize,
  /// The list of a run.
  run: Option<Arc<EditList>>,
}

impl Session {
  /// Layers the table is stacked on.
  fn table_depth(&self) -> usize {
    replace_layer::depth(&self.table)
  }
  /// What an undo, or a redo, of the newest step does to the table; none for a
  /// typing group and for no step.
  fn history_plan(&self, redo: bool) -> Option<Plan> {
    let top = if redo {
      self.redo_stack.last()
    } else {
      self.undo_stack.last()
    }?;
    let (layer_id, run) = match &top.entry {
      JournalEntry::Edits(_) => return None,
      JournalEntry::Replace(entry) => (entry.layer_id, None),
      JournalEntry::Run(entry) => (entry.layer_id, Some(entry.list.clone())),
    };
    Some(Plan {
      stacks: redo || !self.removable(layer_id),
      depth: self.table_depth(),
      run,
    })
  }
}
/// Phase one of a history pass, after `begin_pass`: what the layer an undo or a
/// redo puts on the table needs, found with the lock released: the checkpoints of
/// a run's list and, for a table that would get too deep, its text in one file. A
/// failure here leaves the session as it was.
fn prepare_history(
  state: &WindowedState,
  doc: &Unlocked,
  session_id: u64,
  redo: bool,
  ctx: Option<&SpillCtx>,
) -> Result<Prep, String> {
  let plan = {
    let map = state.sessions.lock().unwrap();
    map
      .get(&session_id)
      .ok_or_else(|| UNKNOWN_SESSION.to_string())?
      .history_plan(redo)
  };
  let mut prep = Prep::default();
  let Some(plan) = plan else {
    return Ok(prep);
  };
  if !plan.stacks {
    return Ok(prep);
  }
  if let Some(list) = &plan.run {
    doc.pause();
    prep.cks = Some(list.load_cks()?);
  }
  if plan.depth >= LAYER_LIMIT {
    prep.flat = Some(flatten(doc, ctx)?);
  }
  // The last look before the install: a pass that went stale is refused there.
  doc.pause();
  Ok(prep)
}
/// What `history_mapped_core` takes from the step it is about to undo or redo.
struct Peek {
  /// The selection of the step: before it on the undo stack, the one a redo
  /// installs on the redo stack.
  start: HeldSet,
  after: Option<HeldSet>,
  map: StepMap,
}
/// How a step moves a position.
enum StepMap {
  Change(ChangeMap),
  List(Arc<ChangeList>),
}

impl StepMap {
  /// `f` with the mapping of positions through the step, or back through it.
  fn with_map<R>(
    &self,
    back: bool,
    f: impl FnOnce(&mut dyn FnMut(u64, i8) -> Result<u64, String>) -> R,
  ) -> R {
    match self {
      StepMap::Change(change) => {
        let mut mapper = change.mapper(back);
        f(&mut |p, a| mapper.map(p, a))
      }
      StepMap::List(list) => {
        let dir = if back { Dir::Inverse } else { Dir::Forward };
        f(&mut |p, a| list.map_offset_assoc(dir, p, a))
      }
    }
  }
}

impl Session {
  /// What the newest step of the undo stack, or of the redo stack, records of
  /// its selection; none for a step that records none.
  fn peek_history(&self, redo: bool) -> Option<Peek> {
    let top = if redo {
      self.redo_stack.last()
    } else {
      self.undo_stack.last()
    }?;
    let map = match &top.entry {
      JournalEntry::Edits(_) => StepMap::Change(top.change.clone()?),
      JournalEntry::Replace(entry) => StepMap::List(entry.list.clone()),
      JournalEntry::Run(_) => StepMap::Change(top.change.clone()?),
    };
    Some(Peek {
      start: top.sel_start.clone()?,
      after: top.sel_after.clone(),
      map,
    })
  }
}
/// The set `held` stands for in the text as it is now: the main range as the
/// editor gave it, located in the text, in place of the main range of the set.
fn resolve_held<D: Doc + ?Sized>(
  doc: &D,
  held: &HeldSet,
  chunk: usize,
  ctx: Option<&SpillCtx>,
  pause: &mut dyn FnMut(),
) -> Result<SelSet, String> {
  let mut set = held.set.clone();
  let Some(sel) = &held.main_sel else {
    return Ok(set);
  };
  let mut range = SelRange::range(
    pos_to_offset_chunked(doc, &sel.anchor, chunk)?,
    pos_to_offset_chunked(doc, &sel.head, chunk)?,
    None,
    None,
    0,
  );
  range.undirectional = sel.undirectional;
  let main = set.main();
  // The editor's pair has no association or goal column: when it is the main
  // range the set holds, that range keeps the ones it has, as CodeMirror's
  // history keeps the selection it was given.
  let held_main = set.main_range(&mut || {})?;
  if (held_main.anchor(), held_main.head()) == (range.anchor(), range.head())
    && held_main.undirectional == range.undirectional
  {
    range = held_main;
  }
  set.replaced(&Found::Block(main, main + 1), &[range], Some(0), ctx, pause)
}
/// The main range of `set` as the editor takes it, located in the text as it is
/// now.
fn main_step_sel<D: Doc + ?Sized>(
  doc: &D,
  set: &mut SelSet,
  chunk: usize,
  pause: &mut dyn FnMut(),
) -> Result<StepSel, String> {
  let range = set.main_range(pause)?;
  Ok(StepSel {
    anchor: pos_chunked(doc, range.anchor(), chunk)?,
    head: pos_chunked(doc, range.head(), chunk)?,
    undirectional: range.undirectional,
  })
}
/// Core of `windowed_undo` / `windowed_redo` for a step that recorded a selection,
/// as CodeMirror's history puts it back: an undo returns the selection held before
/// the step and fixes the one a redo will install (the first held after the step,
/// else the one before it mapped forward through the step); a redo returns that
/// one and rebuilds the selection before the step by mapping it back. The
/// selections are sets, mapped with `EditorSelection.map`. The session is busy;
/// the step is undone or redone under a short lock, which leaves one caret at 0 as
/// the session's selection; the sets are located and mapped with the lock
/// released, and installed if the content and the selection are as they were left.
/// When any of that fails the caret stays, the step keeps no selection, and the
/// result has no `restored`: the text change stands.
fn history_mapped_core(
  state: &WindowedState,
  session_id: u64,
  redo: bool,
  chunk: usize,
  interval: u64,
  between: &mut dyn FnMut(usize),
) -> Result<UndoResult, String> {
  let ctx = state.pass_ctx(chunk, interval);
  let (generation, _busy) = begin_pass(state, state.lock_idle(session_id)?, session_id)?;
  let doc = Unlocked::new(state, session_id, generation, between);
  let mut prep = prepare_history(state, &doc, session_id, redo, ctx.as_ref())?;
  let (mut result, peek, sel_generation) = install(state, session_id, generation, |s| {
    let peek = s
      .peek_history(redo)
      .ok_or_else(|| "the step records no selection".to_string())?;
    let result = if redo {
      s.redo_with(ctx.as_ref(), &mut prep)
    } else {
      s.undo_with(ctx.as_ref(), &mut prep)
    }?;
    // The selection is one caret at 0 until the sets are installed, however the
    // change was mapped.
    s.remap = None;
    let layout = s.sel.layout();
    s.set_sel(SelSet::caret(layout));
    Ok((result, peek, s.sel_generation))
  })?;
  doc.moved_to(result.generation);
  settle_first_line(&doc, &mut result)?;
  let made = (|| -> Result<(StepSel, SelSet, HeldSet), String> {
    let mut pause = || doc.pause();
    let mut start = resolve_held(&doc, &peek.start, chunk, ctx.as_ref(), &mut pause)?;
    let restored = main_step_sel(&doc, &mut start, chunk, &mut pause)?;
    let next = match (redo, peek.after.clone()) {
      (false, Some(after)) => after,
      _ => HeldSet {
        set: peek
          .map
          .with_map(redo, |map| start.mapped(1, map, ctx.as_ref(), &mut pause))?,
        main_sel: None,
      },
    };
    Ok((restored, start, next))
  })();
  if let Ok((restored, start, next)) = made {
    let installed = install(state, session_id, result.generation, |s| {
      if s.sel_generation != sel_generation {
        return Err(PASS_CHANGED.to_string());
      }
      s.set_sel(start);
      let moved = if redo {
        s.undo_stack.last_mut()
      } else {
        s.redo_stack.last_mut()
      };
      if let Some(step) = moved {
        step.sel_start = Some(next);
        step.sel_after = None;
      }
      Ok(())
    });
    if installed.is_ok() {
      result.restored = Some(restored);
    }
  }
  Ok(result)
}
/// What maps a tracked selection through an undone or redone step.
enum TrackMap {
  /// The edits the result lists.
  Edits,
  /// The change list of a replace-all.
  List(Arc<ChangeList>, Dir),
  /// The change of a run, or its inverse.
  Change(ChangeMap, bool),
}

impl Session {
  /// The change of the run step the last undo (or redo) moved, if it was one.
  fn moved_run_change(&self, redo: bool) -> Option<ChangeMap> {
    let moved = if redo {
      self.undo_stack.last()
    } else {
      self.redo_stack.last()
    }?;
    match moved.entry {
      JournalEntry::Run(_) => moved.change.clone(),
      _ => None,
    }
  }
}
/// Core of `windowed_undo` / `windowed_redo` with a `track` selection: the
/// session is busy; the selection is converted with the lock released; the step
/// is undone or redone under a short lock and the selection mapped through what
/// it did; the result is converted back with the lock released.
fn history_tracked_core(
  state: &WindowedState,
  session_id: u64,
  redo: bool,
  track: &[Pos; 2],
  chunk: usize,
  interval: u64,
  between: &mut dyn FnMut(usize),
) -> Result<UndoResult, String> {
  let ctx = state.pass_ctx(chunk, interval);
  let (generation, _busy) = begin_pass(state, state.lock_idle(session_id)?, session_id)?;
  let doc = Unlocked::new(state, session_id, generation, between);
  let ends = track_offsets(&doc, track, chunk)?;
  let mut prep = prepare_history(state, &doc, session_id, redo, ctx.as_ref())?;
  let (mut result, how) = install(state, session_id, generation, |s| {
    let result = if redo {
      s.redo_with(ctx.as_ref(), &mut prep)
    } else {
      s.undo_with(ctx.as_ref(), &mut prep)
    }?;
    // What maps the selection is found here; the mapping itself reads the
    // list or the sections of the step, so it waits for the lock to go.
    let how = match result.token {
      Some(token) => {
        let (list, dir) = s
          .replace_tokens
          .get(&token)
          .ok_or_else(|| UNKNOWN_TOKEN.to_string())?;
        TrackMap::List(list.clone(), *dir)
      }
      None => match s.moved_run_change(redo) {
        Some(change) => TrackMap::Change(change, !redo),
        None => TrackMap::Edits,
      },
    };
    Ok((result, how))
  })?;
  finish_sel(state, session_id, &mut || doc.pause());
  doc.moved_to(result.generation);
  settle_first_line(&doc, &mut result)?;
  let mapped = match &how {
    TrackMap::List(list, dir) => {
      map_selection(ends, |p, assoc| list.map_offset_assoc(*dir, p, assoc))?
    }
    TrackMap::Change(change, inverted) => {
      let mut mapper = change.mapper(*inverted);
      map_selection(ends, |p, assoc| mapper.map(p, assoc))?
    }
    TrackMap::Edits => map_selection(ends, |p, assoc| {
      Ok(map_through_edits(p, assoc, &result.edits))
    })?,
  };
  result.tracked = Some(tracked_pos(&doc, mapped, chunk)?);
  Ok(result)
}
/// What `windowed_run` reports: the statistics, the selection after it, the
/// changes (and rewrites) that touch the lines of the window as edits to apply
/// back to front, the net change of the line count before the window, and, with
/// no edits, whether a change crossed the window's edge so the window must be
/// read again.
#[derive(Serialize, Debug)]
pub struct RunResult {
  pub stats: DocStats,
  pub sel: SelState,
  pub edits: Vec<AppliedEdit>,
  pub lines_before: i64,
  pub reload_only: bool,
}
/// The step a run may join: its list, the change it made and its layer.
struct JoinPlan {
  list: Arc<EditList>,
  change: ChangeMap,
  layer_id: u64,
}
/// What a run's pass made, to install.
struct RunInstall {
  list: Arc<EditList>,
  cks: Arc<Vec<EditCk>>,
  change: ChangeMap,
  set: SelSet,
  /// The layer of the step the run joins.
  join: Option<u64>,
  flat: Option<Arc<SpillFile>>,
}

impl Session {
  /// The step a run with these flags joins, if it can: the U1 rules, a run on top
  /// whose layer is still the table's top, unedited one.
  fn run_join(&self, new_group: bool, compose: bool) -> Option<JoinPlan> {
    if new_group || self.seal_group || !self.redo_stack.is_empty() {
      return None;
    }
    let top = self.undo_stack.last()?;
    let JournalEntry::Run(run) = &top.entry else {
      return None;
    };
    if !(compose || top.sel_after.is_none()) {
      return None;
    }
    let layer_id = run.layer_id?;
    if replace_layer::top_forward_layer(&self.table) != Some(layer_id) {
      return None;
    }
    Some(JoinPlan {
      list: run.list.clone(),
      change: top.change.clone()?,
      layer_id,
    })
  }
  /// Record the selection held before a selection change that is not a change of
  /// the text, as the step the newest one takes no later change after.
  fn note_selection_before(&mut self) {
    let current = self.sel.clone();
    if let Some(top) = self.undo_stack.last_mut() {
      if top.sel_after.is_none() {
        top.sel_after = Some(HeldSet {
          set: current,
          main_sel: None,
        });
      }
    }
  }
  /// Install the result of a run's pass: the layer, the step (recorded, or joined
  /// into the one on top) and the selection. Only handles are swapped.
  fn install_run(&mut self, run: RunInstall) -> Result<(DocStats, SelState), String> {
    let RunInstall {
      list,
      cks,
      change,
      set,
      join,
      flat,
    } = run;
    let (count, main) = (set.len(), set.main());
    let taken = self.take_sel();
    if join.is_some() {
      self.take_off_layer()?;
    } else {
      self.apply_flat(&mut Prep { flat, cks: None });
    }
    let id = self.stack_edit_layer(Dir::Forward, list.clone(), cks);
    let before = self.state_id;
    let after = self.take_state_id();
    self.redo_stack.clear();
    self.seal_group = false;
    match (join, self.undo_stack.last_mut()) {
      (Some(_), Some(top)) => {
        top.entry = JournalEntry::Run(RunEntry {
          first_offset: list.first_offset(),
          list,
          layer_id: Some(id),
        });
        top.after = after;
        top.sel_after = None;
        top.change = Some(change);
      }
      _ => self.push_undo(Step {
        sel_start: Some(HeldSet {
          set: taken,
          main_sel: None,
        }),
        change: Some(change),
        ..Step::plain(
          JournalEntry::Run(RunEntry {
            first_offset: list.first_offset(),
            list,
            layer_id: Some(id),
          }),
          before,
          after,
        )
      }),
    }
    self.state_id = after;
    self.set_sel(set);
    Ok((
      self.stats(),
      SelState {
        count,
        main,
        sel_generation: self.sel_generation,
      },
    ))
  }
}
/// The text a command inserts, as the argument holds it.
fn run_text<'a>(command: &str, args: &'a serde_json::Value) -> Result<&'a str, String> {
  match command {
    "replace_selection" => args
      .get("text")
      .and_then(|v| v.as_str())
      .ok_or_else(|| "bad-args".to_string()),
    _ => Err("unknown-command".to_string()),
  }
}
/// Bytes of the text `feed_text` converts at a time.
const TEXT_BLOCK: usize = 64 * 1024;
/// `text` to `f` in blocks, every break (`\n`, `\r\n` or a lone `\r`) written as
/// `insert_sep`, so that no copy of the text is made.
fn feed_text(
  text: &str,
  insert_sep: &str,
  f: &mut dyn FnMut(&[u8]) -> Result<(), String>,
) -> Result<(), String> {
  let bytes = text.as_bytes();
  let mut out: Vec<u8> = Vec::with_capacity(2 * TEXT_BLOCK + 2);
  let mut at = 0;
  while at < bytes.len() {
    let end = (at + TEXT_BLOCK).min(bytes.len());
    out.clear();
    while at < end {
      let plain = bytes[at..end]
        .iter()
        .position(|&b| b == b'\r' || b == b'\n')
        .unwrap_or(end - at);
      out.extend_from_slice(&bytes[at..at + plain]);
      at += plain;
      if at < end {
        // A `\r\n` that straddles the block's end takes its `\n` with it.
        if bytes[at] == b'\r' && bytes.get(at + 1) == Some(&b'\n') {
          at += 1;
        }
        out.extend_from_slice(insert_sep.as_bytes());
        at += 1;
      }
    }
    f(&out)?;
  }
  Ok(())
}
/// Reads of the text that follow one another, served from the block of `chunk`
/// bytes the last one took, so that a pass over carets a few bytes apart costs a
/// block read for each block, not one for each caret.
struct Ahead<'a, 'b> {
  doc: &'a Unlocked<'b>,
  chunk: u64,
  len: u64,
  held: RefCell<(u64, Vec<u8>)>,
}

impl<'a, 'b> Ahead<'a, 'b> {
  fn new(doc: &'a Unlocked<'b>, chunk: usize, len: u64) -> Self {
    Ahead {
      doc,
      chunk: chunk.max(1) as u64,
      len,
      held: RefCell::new((0, Vec::new())),
    }
  }
  fn read(&self, a: u64, b: u64) -> Result<Vec<u8>, String> {
    if a >= b {
      return Ok(Vec::new());
    }
    {
      let held = self.held.borrow();
      if a >= held.0 && b <= held.0 + held.1.len() as u64 {
        return Ok(held.1[(a - held.0) as usize..(b - held.0) as usize].to_vec());
      }
    }
    let end = (a + self.chunk).min(self.len).max(b);
    let bytes = self.doc.read(a, end)?;
    let out = bytes[..(b - a) as usize].to_vec();
    *self.held.borrow_mut() = (a, bytes);
    Ok(out)
  }
}
/// What `stream_doc` hands each block to, told whether the block opens the run.
type Feed<'a> = dyn FnMut(&[u8], bool) -> Result<(), String> + 'a;
/// Read `[from, to)` of the text in blocks of `chunk` to `f`, which is told
/// whether the block opens the run.
fn stream_doc(ahead: &Ahead, from: u64, to: u64, f: &mut Feed) -> Result<(), String> {
  let (mut at, mut first) = (from, true);
  while at < to {
    let stop = (at + ahead.chunk).min(to);
    f(&ahead.read(at, stop)?, first)?;
    first = false;
    at = stop;
  }
  Ok(())
}
/// A change a run's pass emitted, as an edit for the view.
pub(crate) fn applied_of(e: &edit_list::Emitted) -> Result<AppliedEdit, String> {
  if e.ins as usize <= INLINE_EDIT_MAX {
    let text = std::str::from_utf8(&e.head).map_err(|_| NOT_UTF8.to_string())?;
    Ok(applied_text(e.pre, e.pre + e.rem, text, e.rewrite))
  } else {
    Ok(applied_len(e.pre, e.pre + e.rem, e.ins, e.rewrite))
  }
}
/// The edits a run's watch held, back to front, or none when the view must reload:
/// a change crossed the window's edge or the changes took more than the budget. A
/// change that is not text is an error only when neither happened.
fn watched_edits(watch: Watch) -> Result<Option<Vec<AppliedEdit>>, String> {
  if watch.crossed || watch.overflow {
    return Ok(None);
  }
  if let Some(e) = watch.failed {
    return Err(e);
  }
  let mut edits = watch.edits;
  edits.reverse();
  Ok(Some(edits))
}
/// Core of `windowed_run`: the command runs at every range of the selection. The
/// stale `sel_generation` and the bad separator are refused before anything
/// starts. The session is busy; the set and the text are read a block at a time
/// with the lock released, and the list, the result selection and, for a step
/// that is joined, the composed list are built then; the install swaps handles,
/// if the content and the selection are as the pass found them.
#[allow(clippy::too_many_arguments)]
fn run_core(
  state: &WindowedState,
  session_id: u64,
  command: &str,
  args: &serde_json::Value,
  insert_sep: &str,
  sel_generation: u64,
  window_lines: (u64, u64),
  new_group: bool,
  compose: bool,
  chunk: usize,
  interval: u64,
  between: &mut dyn FnMut(usize),
) -> Result<RunResult, String> {
  check_sep(insert_sep)?;
  let text = run_text(command, args)?;
  let dir = state.replace_tmp_dir()?;
  let (generation, _busy, mut set, join, deep) = {
    let mut map = state.lock_idle(session_id)?;
    let (set, join, deep) = {
      let session = map
        .get_mut(&session_id)
        .ok_or_else(|| UNKNOWN_SESSION.to_string())?;
      if session.sel_generation != sel_generation {
        return Err(SEL_CHANGED.to_string());
      }
      (
        session.sel.clone(),
        session.run_join(new_group, compose),
        session.table_depth() >= LAYER_LIMIT,
      )
    };
    let (generation, busy) = begin_pass(state, map, session_id)?;
    (generation, busy, set, join, deep)
  };
  let ctx = state.pass_ctx(chunk, interval);
  let doc = Unlocked::new(state, session_id, generation, between);
  let len = doc.size()?;
  let (lo, hi) = lines_span(&doc, window_lines.0, window_lines.1)?;
  let pre_line = if len == 0 {
    0
  } else {
    doc.line_of(lo.min(len))?
  };
  let ahead = Ahead::new(&doc, chunk, len);
  let mut builder = ListBuilder::create(&dir, ctx.as_ref(), interval, insert_sep, true)?
    .with_tape(Tape::new(set.layout().inline, ctx.clone()))
    .with_watch(Watch::new(lo, hi, INLINE_EDIT_MAX, WINDOW_BUDGET_BYTES));
  {
    let mut pause = || doc.pause();
    let mut scan = sel_set::Scan::new(0, set.len());
    let mut at = 0u64;
    while let Some((_, range)) = scan.next(&mut set, &mut pause)? {
      if range.from > range.to || range.from < at || range.to > len {
        return Err("selection ranges out of order".to_string());
      }
      stream_doc(&ahead, at, range.from, &mut |bytes, first| {
        builder.gap(bytes, first)
      })?;
      builder.begin_rec(true);
      feed_text(text, insert_sep, &mut |bytes| builder.ins(bytes))?;
      stream_doc(&ahead, range.from, range.to, &mut |bytes, _| {
        builder.rem(bytes)
      })?;
      builder.end_rec()?;
      at = range.to;
    }
    stream_doc(&ahead, at, len, &mut |bytes, first| {
      builder.gap(bytes, first)
    })?;
  }
  let Built {
    list,
    cks,
    change,
    tape,
    watch,
  } = builder.finish(len, false)?;
  let tape = tape.ok_or_else(|| "the pass made no carets".to_string())?;
  let (main, layout) = (set.main(), set.layout());
  let new_set = {
    let mut pause = || doc.pause();
    sel_set::create(layout, ctx.as_ref(), &mut pause, &mut |sink, _| {
      let mut at = 0u64;
      while at < tape.len() {
        let block = tape.block(at, 4096)?;
        for (k, &pos) in block.iter().enumerate() {
          sink.put(SelRange::cursor(pos, -1, None, None), at + k as u64 == main)?;
        }
        at += block.len() as u64;
      }
      Ok(())
    })?
  };
  let Some(list) = list else {
    // Nothing changed: the selection moves, and the step on top takes no later
    // change, as after any selection change.
    doc.pause();
    let (stats, sel) = install(state, session_id, generation, |s| {
      if s.sel_generation != sel_generation {
        return Err(PASS_CHANGED.to_string());
      }
      s.note_selection_before();
      let (count, main) = (new_set.len(), new_set.main());
      s.set_sel(new_set);
      Ok((
        s.stats(),
        SelState {
          count,
          main,
          sel_generation: s.sel_generation,
        },
      ))
    })?;
    return Ok(RunResult {
      stats,
      sel,
      edits: Vec::new(),
      lines_before: 0,
      reload_only: false,
    });
  };
  let new_list = Arc::new(list);
  let (list, cks, change, join_id, flat) = match join {
    Some(plan) => {
      let mut composed = ListBuilder::create(&dir, ctx.as_ref(), interval, insert_sep, false)?;
      let mid = Ahead::new(&doc, chunk, len);
      edit_list::compose(
        &plan.list,
        &new_list,
        &mut |a, b| mid.read(a, b),
        &mut composed,
      )?;
      let made = composed.finish(plan.list.pre_len(), true)?;
      let list = made
        .list
        .ok_or_else(|| "the composed list is missing".to_string())?;
      // CodeMirror joins the inverses (the newer one first) and maps through the
      // inverse of that, which orders an insertion and a deletion that meet by the
      // inverses, not by the changes.
      let change = change
        .inverted(ctx.as_ref())?
        .compose(&plan.change.inverted(ctx.as_ref())?, None, ctx.as_ref())?
        .inverted(ctx.as_ref())?;
      (Arc::new(list), made.cks, change, Some(plan.layer_id), None)
    }
    None => {
      let flat = if deep {
        Some(flatten(&doc, ctx.as_ref())?)
      } else {
        None
      };
      (new_list, cks, change, None, flat)
    }
  };
  // The last look before the install: a pass that went stale is refused there.
  doc.pause();
  let (stats, sel) = install(state, session_id, generation, |s| {
    if s.sel_generation != sel_generation {
      return Err(PASS_CHANGED.to_string());
    }
    s.install_run(RunInstall {
      list,
      cks,
      change,
      set: new_set,
      join: join_id,
      flat,
    })
  })?;
  doc.moved_to(stats.generation);
  let watch = watch.ok_or_else(|| "the pass watched nothing".to_string())?;
  let shift_before = watch.shift_before;
  let (edits, lines_before, reload_only) = match watched_edits(watch)? {
    None => (Vec::new(), 0, true),
    Some(edits) => {
      let size = doc.size()?;
      let post_lo = (lo as i64 + shift_before).max(0) as u64;
      let post_line = if size == 0 {
        0
      } else {
        doc.line_of(post_lo.min(size))?
      };
      (edits, post_line as i64 - pre_line as i64, false)
    }
  };
  Ok(RunResult {
    stats,
    sel,
    edits,
    lines_before,
    reload_only,
  })
}
/// Run `command` at every range of the selection as one step of the undo history:
/// `replace_selection` (args `{ text }`) replaces each range by `text`, as
/// CodeMirror's `replaceSelection` does. `sel_generation` is the selection the
/// caller read; any other is refused with `SEL_CHANGED`, nothing changed, and one that
/// moves while the pass runs fails the install with `PASS_CHANGED`.
/// `window_lines` names the lines the view has loaded, whose part of the change
/// comes back as edits, unless those take more than `WINDOW_BUDGET_BYTES`: then
/// `reload_only` is set and there are none. `new_group` and `compose` say how the step joins the one
/// on top.
#[allow(clippy::too_many_arguments)]
#[tauri::command(async)]
pub fn windowed_run(
  state: State<WindowedState>,
  session_id: u64,
  command: String,
  args: serde_json::Value,
  insert_sep: String,
  sel_generation: u64,
  window_lines: (u64, u64),
  new_group: bool,
  compose: bool,
) -> Result<RunResult, String> {
  run_core(
    &state,
    session_id,
    &command,
    &args,
    &insert_sep,
    sel_generation,
    window_lines,
    new_group,
    compose,
    SCAN_CHUNK,
    CHECKPOINT_INTERVAL,
    &mut |_| {},
  )
}

#[cfg(test)]
mod tests {
  use super::*;
  use std::io::{Cursor, Write};
  use tempfile::tempdir;
  /// Force `path`'s mtime back to `fingerprint`'s, so a rewritten file keeps a
  /// colliding size+mtime fingerprint and a test can isolate what the sampled
  /// digest adds on top of it.
  ///
  /// The handle must be opened for writing. Unix `futimens` accepts a read-only
  /// descriptor, but Windows `SetFileTime` needs `FILE_WRITE_ATTRIBUTES`, so
  /// `File::open` there fails with `PermissionDenied` — which only a real
  /// Windows test run shows, since Windows-target checks on the dev host stop
  /// at `cargo check`.
  fn pin_mtime(path: &Path, fingerprint: &Fingerprint) {
    let secs = fingerprint.mtime_ms / 1000;
    let nanos = ((fingerprint.mtime_ms % 1000) * 1_000_000) as u32;
    let pinned = std::time::UNIX_EPOCH + std::time::Duration::new(secs, nanos);
    fs::OpenOptions::new()
      .write(true)
      .open(path)
      .unwrap()
      .set_modified(pinned)
      .unwrap();
    assert_eq!(
      &fingerprint_of(path).unwrap(),
      fingerprint,
      "size and mtime must collide for this test to isolate the digest's effect"
    );
  }
  /// Naive reference: replace the byte ranges of `edits` (each in pre-apply
  /// coordinates, non-overlapping) against a plain buffer, back to front.
  fn ref_apply(content: &[u8], edits: &[(u64, u64, &str)]) -> Vec<u8> {
    let mut v = content.to_vec();
    let mut ordered: Vec<&(u64, u64, &str)> = edits.iter().collect();
    ordered.sort_by_key(|b| std::cmp::Reverse(b.0));
    for &(start, end, text) in ordered {
      v.splice(start as usize..end as usize, text.bytes());
    }
    v
  }
  /// A `Session` built directly over a file path, bypassing managed state, for
  /// exercising the table + save helpers without a Tauri runtime.
  fn open_session(path: &Path) -> Session {
    let (table, _, fingerprint, index, digest) = build_table(path).unwrap();
    Session::new(table, path.to_path_buf(), fingerprint, index, digest)
  }
  /// Build a global-byte `Edit` from a triple, for the journal tests.
  fn edit(start: u64, end: u64, text: &str) -> Edit {
    Edit {
      start,
      end,
      text: text.to_string(),
      keep_start: false,
      cascade: false,
    }
  }
  /// Full document bytes of a session (for comparing against a reference model).
  fn whole(session: &Session) -> Vec<u8> {
    session.table.read(0, session.table.len()).unwrap()
  }
  /// Read a session window and return its text as bytes.
  fn read_window(session: &Session, start_line: u64, end_line: u64) -> Vec<u8> {
    let table = &session.table;
    let total_lines = table.line_count();
    let start_line = start_line.min(total_lines);
    let end_line = end_line.clamp(start_line, total_lines);
    let a = line_offset(table, start_line).unwrap();
    let b = line_offset(table, end_line).unwrap();
    table.read(a, b).unwrap()
  }
  /// Apply a batch to a session table the same way `windowed_apply` does.
  fn apply(session: &mut Session, edits: &[(u64, u64, &str)]) -> Result<(), String> {
    let len = session.table.len();
    for &(start, end, _) in edits {
      if start > end || end > len {
        return Err("edit out of range".to_string());
      }
    }
    let mut ordered: Vec<&(u64, u64, &str)> = edits.iter().collect();
    ordered.sort_by_key(|b| std::cmp::Reverse(b.0));
    for &(start, end, text) in ordered {
      session.table.delete(start, end)?;
      session.table.insert(start, text.as_bytes())?;
    }
    Ok(())
  }
  /// Save a session to its own path via the production `save_session`, and
  /// unwrap the result. For tests that only care about the write, not the
  /// guard or save-as behaviour.
  fn save(session: &mut Session) {
    save_session(session, None, None).unwrap();
  }

  #[test]
  fn scan_builds_line_starts_and_validates() {
    // Small buffer forces multi-chunk scanning. Interval is 1 MiB, so this
    // tiny input yields only the seed checkpoint; the two newlines are the
    // essential assertion.
    let (bytes, checkpoints, newlines) = scan_reader(Cursor::new("a\nbb\nccc"), 3).unwrap();
    assert_eq!(bytes, 8);
    assert_eq!(newlines, 2);
    assert_eq!(checkpoints, vec![(0, 0)]);
  }

  #[test]
  fn scan_empty_file_has_empty_index() {
    let (bytes, checkpoints, newlines) = scan_reader(Cursor::new(""), 4).unwrap();
    assert_eq!(bytes, 0);
    assert_eq!(newlines, 0);
    assert_eq!(checkpoints, vec![(0, 0)]);
  }

  #[test]
  fn scan_records_checkpoints_at_interval() {
    // Drives `scan_reader` itself over a buffer spanning three
    // `CHECKPOINT_INTERVAL` boundaries (I, 2I, 3I). Newlines are placed on
    // both sides of each boundary so an off-by-one in the "strictly before"
    // rule (counting a newline at the boundary offset itself into that same
    // checkpoint) is caught.
    let interval = CHECKPOINT_INTERVAL;
    let total_len = 3 * interval + 2000;
    let mut content = vec![b'a'; total_len as usize];
    // Newline offsets, chosen relative to each boundary:
    let nl_offsets: [u64; 8] = [
      10,                 // well before I
      interval - 1,       // last byte before I
      interval,           // exactly at I: belongs to the *next* interval
      interval + 1000,    // just after I
      2 * interval - 2,   // just before 2I
      2 * interval + 50,  // just after 2I
      3 * interval - 100, // just before 3I
      3 * interval + 3,   // just after 3I
    ];
    for &off in &nl_offsets {
      content[off as usize] = b'\n';
    }
    let (bytes, checkpoints, newlines) = scan_reader(Cursor::new(content), SCAN_BUF).unwrap();
    assert_eq!(bytes, total_len);
    assert_eq!(newlines, 8);
    // Each checkpoint's count is the newlines strictly before its offset:
    // I sees only the two newlines before it (10, I-1); the newline at I
    // itself lands in the 2I bucket, and the newline at 2I lands in 3I's.
    assert_eq!(
      checkpoints,
      vec![(0, 0), (interval, 2), (2 * interval, 5), (3 * interval, 7)]
    );
  }

  #[test]
  fn scan_accepts_multibyte_char_split_across_buffer() {
    // "aa中bb": with buf_size 4 the 3-byte '中' (E4 B8 AD) straddles the first
    // buffer boundary, exercising the carry path.
    let (bytes, checkpoints, newlines) = scan_reader(Cursor::new("aa中bb"), 4).unwrap();
    assert_eq!(bytes, 7);
    assert_eq!(newlines, 0);
    assert_eq!(checkpoints, vec![(0, 0)]);
  }

  #[test]
  fn scan_rejects_invalid_byte() {
    let err = scan_reader(Cursor::new([0x61u8, 0xFF, 0x62]), 8).unwrap_err();
    assert_eq!(err, NOT_UTF8);
  }

  #[test]
  fn scan_rejects_truncated_char_at_eof() {
    // A lead byte with no continuation before EOF is not valid UTF-8.
    let err = scan_reader(Cursor::new([0x61u8, 0xE4]), 8).unwrap_err();
    assert_eq!(err, NOT_UTF8);
  }

  #[test]
  fn open_read_apply_save_roundtrip() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("doc.txt");
    let content = "line0\nline1\nline2\nline3\n";
    fs::write(&path, content).unwrap();
    let mut session = open_session(&path);
    // Read a middle window: lines [1, 3) -> "line1\nline2\n".
    assert_eq!(read_window(&session, 1, 3), b"line1\nline2\n");
    // Batch of two non-overlapping edits in pre-apply coordinates:
    // replace "line0" (0..5) with "HEAD" and "line2" (12..17) with "MIDDLE".
    let edits = [(0u64, 5u64, "HEAD"), (12u64, 17u64, "MIDDLE")];
    apply(&mut session, &edits).unwrap();
    let expected = ref_apply(content.as_bytes(), &edits);
    assert_eq!(
      read_window(&session, 0, session.table.line_count()),
      expected
    );

    save(&mut session);
    // On-disk bytes match the naive splice result exactly.
    assert_eq!(fs::read(&path).unwrap(), expected);
  }

  #[test]
  fn crlf_bytes_are_preserved() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("crlf.txt");
    let content = b"alpha\r\nbeta\r\ngamma\r\n";
    fs::write(&path, content).unwrap();
    let mut session = open_session(&path);
    // Reading a window returns the CRLF bytes verbatim.
    let win = read_window(&session, 0, 1);
    assert_eq!(win, b"alpha\r\n");
    // Replace "beta" (bytes 7..11) with "BB"; untouched CRLFs stay byte-exact.
    let edits = [(7u64, 11u64, "BB")];
    apply(&mut session, &edits).unwrap();
    save(&mut session);
    assert_eq!(fs::read(&path).unwrap(), b"alpha\r\nBB\r\ngamma\r\n");
  }

  #[test]
  fn save_rejects_mismatched_fingerprint() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("guard.txt");
    fs::write(&path, b"original").unwrap();
    let mut session = open_session(&path);
    let stale = session.fingerprint.clone();
    // An external write changes size and mtime after the session was opened.
    fs::write(&path, b"changed on disk!!").unwrap();
    assert_ne!(fingerprint_of(&path).unwrap(), stale);
    // Replace the whole (8-byte) session document with "EDIT".
    apply(&mut session, &[(0, 8, "EDIT")]).unwrap();
    // A stale expected fingerprint rejects the save and writes nothing: the
    // external content is still on disk.
    let err = save_session(&mut session, Some(stale), None).unwrap_err();
    assert_eq!(err, FINGERPRINT_MISMATCH);
    assert_eq!(fs::read(&path).unwrap(), b"changed on disk!!");
    // With expected = None the save writes through.
    save_session(&mut session, None, None).unwrap();
    assert_eq!(fs::read(&path).unwrap(), b"EDIT");
  }

  #[test]
  fn save_as_checks_destination_not_source() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("source.txt");
    let dest = dir.path().join("dest.txt");
    fs::write(&source, b"source content").unwrap();
    fs::write(&dest, b"dest content").unwrap();
    let mut session = open_session(&source);
    let dest_fingerprint = fingerprint_of(&dest).unwrap();
    // `expected` matches the destination (not the source): the save-as succeeds.
    save_session(&mut session, Some(dest_fingerprint), Some(dest.clone())).unwrap();
    assert_eq!(fs::read(&dest).unwrap(), b"source content");
  }

  #[test]
  fn save_as_rejects_source_fingerprint_for_stale_destination() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("source.txt");
    let dest = dir.path().join("dest.txt");
    fs::write(&source, b"source content").unwrap();
    let mut session = open_session(&source);
    let source_fingerprint = session.fingerprint.clone();
    fs::write(&dest, b"an unrelated, differently-sized destination").unwrap();
    assert_ne!(fingerprint_of(&dest).unwrap(), source_fingerprint);
    // The source's own fingerprint still matches the source, but the check
    // must run against `dest` (the file about to be overwritten), so this is
    // rejected even though `expected` is perfectly valid for `session.path`.
    let err = save_session(&mut session, Some(source_fingerprint), Some(dest.clone())).unwrap_err();
    assert_eq!(err, FINGERPRINT_MISMATCH);
    assert_eq!(
      fs::read(&dest).unwrap(),
      b"an unrelated, differently-sized destination"
    );
  }

  #[test]
  fn save_as_with_expected_rejects_missing_destination() {
    let dir = tempdir().unwrap();
    let source = dir.path().join("source.txt");
    let dest = dir.path().join("brand-new.txt");
    fs::write(&source, b"source content").unwrap();
    let mut session = open_session(&source);
    let some_fingerprint = session.fingerprint.clone();
    assert!(!dest.exists());
    // A destination that does not exist yet cannot match any `expected`
    // fingerprint: this is a mismatch, not a raw I/O error.
    let err = save_session(&mut session, Some(some_fingerprint), Some(dest.clone())).unwrap_err();
    assert_eq!(err, FINGERPRINT_MISMATCH);
    assert!(!dest.exists());
    // With expected = None (today's only save-as path) a brand-new destination
    // still saves through untouched.
    save_session(&mut session, None, Some(dest.clone())).unwrap();
    assert_eq!(fs::read(&dest).unwrap(), b"source content");
  }

  #[test]
  fn out_of_range_batch_is_rejected_atomically() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("bounds.txt");
    fs::write(&path, b"abcdef").unwrap();
    let mut session = open_session(&path);
    let before = read_window(&session, 0, session.table.line_count());
    // Second edit reaches past EOF: the whole batch must be refused and the
    // table left untouched.
    let edits = [(0u64, 2u64, "XY"), (4u64, 99u64, "ZZ")];
    assert!(apply(&mut session, &edits).is_err());
    assert_eq!(read_window(&session, 0, session.table.line_count()), before);
    assert_eq!(before, b"abcdef");
  }

  #[test]
  fn save_then_apply_and_save_again() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("rebase.txt");
    let content = "one\ntwo\nthree\n";
    fs::write(&path, content).unwrap();
    let mut session = open_session(&path);
    // First round: insert a line, save (rebasing the session onto the output).
    let e1 = [(4u64, 4u64, "TWO-AND-A-HALF\n")];
    apply(&mut session, &e1).unwrap();
    let after1 = ref_apply(content.as_bytes(), &e1);
    save(&mut session);
    assert_eq!(fs::read(&path).unwrap(), after1);
    // Second round runs on the rebased session: coordinates are against the
    // freshly written file. Replace "three" in the new content.
    let idx = after1.windows(5).position(|w| w == b"three").unwrap() as u64;
    let e2 = [(idx, idx + 5, "3")];
    apply(&mut session, &e2).unwrap();
    let after2 = ref_apply(&after1, &e2);
    save(&mut session);
    assert_eq!(fs::read(&path).unwrap(), after2);
  }

  #[test]
  fn failed_save_leaves_no_temp_behind() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("f.txt");
    fs::write(&path, b"content").unwrap();
    let session = open_session(&path);
    // A destination whose parent does not exist forces staging to fail before
    // any swap, exercising the cleanup path.
    let unreachable = dir.path().join("missing-subdir").join("x.txt");
    assert!(write_document(&session, ".windowed-test", &unreachable, SCAN_BUF, None).is_err());
    // Nothing was written over the original, and no temp leaked into the dir.
    assert_eq!(fs::read(&path).unwrap(), b"content");
    let leftovers: Vec<_> = fs::read_dir(dir.path())
      .unwrap()
      .filter_map(|e| e.ok())
      .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
      .collect();
    assert!(leftovers.is_empty());
  }

  #[test]
  fn large_multibyte_document_roundtrips_byte_for_byte() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("big.txt");
    // A few MiB of multi-byte content so the streaming save crosses several
    // 1 MiB copy buffers and the scan crosses several boundaries.
    let mut content = String::new();
    for i in 0..80_000 {
      content.push_str(&format!("行{i} café 日本語\n"));
    }
    fs::write(&path, &content).unwrap();
    let mut session = open_session(&path);
    // Insert at the very start and near the end (non-overlapping, pre-apply).
    let len = content.len() as u64;
    let edits = [(0u64, 0u64, "HEAD\n"), (len, len, "TAIL\n")];
    apply(&mut session, &edits).unwrap();
    let expected = ref_apply(content.as_bytes(), &edits);
    save(&mut session);
    assert_eq!(fs::read(&path).unwrap(), expected);
  }
  /// The third writer used to finish with a plain rename, which detaches every
  /// link the user had on the file it replaced. These three hold it to the same
  /// rule as the other two.
  #[test]
  fn saving_keeps_a_symlink_pointing_at_its_target() {
    let dir = tempdir().unwrap();
    let real = dir.path().join("real.log");
    fs::write(&real, "one\ntwo\n").unwrap();
    let link = dir.path().join("link.log");
    if !crate::fs_ops::linktest::symlink(&real, &link) {
      return; // this platform will not make one for us
    }
    let mut session = open_session(&link);

    apply(&mut session, &[(0u64, 3u64, "ONE")]).unwrap();
    save_session(&mut session, None, None).unwrap();

    assert!(
      fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink(),
      "the save must not put a plain file where the link was"
    );
    assert_eq!(fs::read(&real).unwrap(), b"ONE\ntwo\n");
    assert!(
      !fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .any(|e| e.file_name().to_string_lossy().ends_with(".tmp")),
      "no staged file may be left behind"
    );
  }

  #[test]
  fn saving_keeps_a_hard_link_shared() {
    let dir = tempdir().unwrap();
    let a = dir.path().join("a.log");
    fs::write(&a, "one\ntwo\n").unwrap();
    let b = dir.path().join("b.log");
    fs::hard_link(&a, &b).unwrap();
    let mut session = open_session(&a);

    apply(&mut session, &[(0u64, 3u64, "ONE")]).unwrap();
    save_session(&mut session, None, None).unwrap();

    assert_eq!(
      crate::fs_ops::linktest::links(&a),
      2,
      "the two names must still share one file"
    );
    assert_eq!(
      fs::read(&b).unwrap(),
      b"ONE\ntwo\n",
      "the other name sees it"
    );
    assert!(
      !fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .any(|e| e.file_name().to_string_lossy().ends_with(".tmp")),
      "no staged file may be left behind"
    );
  }

  #[test]
  fn saving_through_a_symlink_onto_a_shared_file_keeps_both() {
    // The link resolves to a file another name holds too. Replacing that file
    // would drop the other name, so the shared answer has to win.
    let dir = tempdir().unwrap();
    let real = dir.path().join("real.log");
    fs::write(&real, "one\ntwo\n").unwrap();
    let other = dir.path().join("other.log");
    fs::hard_link(&real, &other).unwrap();
    let link = dir.path().join("link.log");
    if !crate::fs_ops::linktest::symlink(&real, &link) {
      return;
    }
    let mut session = open_session(&link);

    apply(&mut session, &[(0u64, 3u64, "ONE")]).unwrap();
    save_session(&mut session, None, None).unwrap();

    assert_eq!(
      crate::fs_ops::linktest::links(&real),
      2,
      "the other name must survive"
    );
    assert_eq!(fs::read(&other).unwrap(), b"ONE\ntwo\n");
    assert!(fs::symlink_metadata(&link)
      .unwrap()
      .file_type()
      .is_symlink());
    assert!(
      !fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .any(|e| e.file_name().to_string_lossy().ends_with(".tmp")),
      "no staged file may be left behind"
    );
  }

  #[test]
  fn save_as_writes_new_path_and_retargets_session() {
    let dir = tempdir().unwrap();
    let orig_path = dir.path().join("orig.txt");
    let orig_content = "one\ntwo\nthree\n";
    fs::write(&orig_path, orig_content).unwrap();
    let mut session = open_session(&orig_path);

    apply(&mut session, &[(4u64, 7u64, "TWO")]).unwrap();
    let expected1 = ref_apply(orig_content.as_bytes(), &[(4u64, 7u64, "TWO")]);

    let new_path = dir.path().join("saved-as.txt");
    save_session(&mut session, None, Some(new_path.clone())).unwrap();
    // New path holds the edited bytes; the original file is untouched.
    assert_eq!(fs::read(&new_path).unwrap(), expected1);
    assert_eq!(fs::read(&orig_path).unwrap(), orig_content.as_bytes());
    // The session now tracks the new path: a further edit + plain save
    // (no override, no expected) writes to the new path, not the original.
    apply(&mut session, &[(0u64, 0u64, "HEAD\n")]).unwrap();
    let expected2 = ref_apply(&expected1, &[(0u64, 0u64, "HEAD\n")]);
    save_session(&mut session, None, None).unwrap();

    assert_eq!(fs::read(&new_path).unwrap(), expected2);
    assert_eq!(fs::read(&orig_path).unwrap(), orig_content.as_bytes());
  }

  #[test]
  fn save_as_respects_fingerprint_guard_on_original_path() {
    let dir = tempdir().unwrap();
    let orig_path = dir.path().join("orig.txt");
    fs::write(&orig_path, b"original").unwrap();
    let mut session = open_session(&orig_path);
    let stale = session.fingerprint.clone();
    // External edit to the *original* path after the session was opened.
    fs::write(&orig_path, b"changed on disk!!").unwrap();
    assert_ne!(fingerprint_of(&orig_path).unwrap(), stale);

    apply(&mut session, &[(0, 8, "EDIT")]).unwrap();
    let new_path = dir.path().join("saved-as.txt");

    let err = save_session(&mut session, Some(stale), Some(new_path.clone())).unwrap_err();
    assert_eq!(err, FINGERPRINT_MISMATCH);
    // Nothing landed at the new path, and the original keeps the external edit.
    assert!(!new_path.exists());
    assert_eq!(fs::read(&orig_path).unwrap(), b"changed on disk!!");
  }

  #[test]
  fn failed_rename_after_temp_created_leaves_no_temp_behind() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("f.txt");
    fs::write(&path, b"content").unwrap();
    let mut session = open_session(&path);
    // Target is an existing *non-empty* directory: create_new on the temp
    // (a sibling file inside `dir`) succeeds, but the final rename over a
    // non-empty directory fails, exercising the "temp created, then
    // cleaned up on failure" branch rather than the create_new failure one.
    let target_dir = dir.path().join("target-is-a-dir");
    fs::create_dir(&target_dir).unwrap();
    fs::write(target_dir.join("occupant.txt"), b"keep").unwrap();

    assert!(write_document(&session, ".windowed-test", &target_dir, SCAN_BUF, None).is_err());
    // No temp leaked in the parent dir, and the occupied directory is intact.
    assert!(!dir
      .path()
      .join(".target-is-a-dir.windowed-test.tmp")
      .exists());
    let leftovers: Vec<_> = fs::read_dir(dir.path())
      .unwrap()
      .filter_map(|e| e.ok())
      .filter(|e| e.file_name().to_string_lossy().ends_with(".tmp"))
      .collect();
    assert!(leftovers.is_empty());
    assert!(target_dir.join("occupant.txt").exists());
    // The session can still save normally to a writable path.
    save(&mut session);
    assert_eq!(fs::read(&path).unwrap(), b"content");
  }
  /// Build a session over freshly-written `content` in a fresh temp dir.
  fn session_with(dir: &tempfile::TempDir, content: &[u8]) -> Session {
    let path = dir.path().join("journal.txt");
    fs::write(&path, content).unwrap();
    open_session(&path)
  }

  #[test]
  fn undo_reverts_insert_delete_replace_and_multibyte() {
    let dir = tempdir().unwrap();
    // Insert.
    let mut s = session_with(&dir, b"abc");
    s.apply(vec![edit(1, 1, "XY")], true, None).unwrap();
    assert_eq!(whole(&s), b"aXYbc");
    s.undo(None).unwrap();
    assert_eq!(whole(&s), b"abc");
    // Delete.
    s.apply(vec![edit(0, 2, "")], true, None).unwrap();
    assert_eq!(whole(&s), b"c");
    s.undo(None).unwrap();
    assert_eq!(whole(&s), b"abc");
    // Replace, multi-byte on both sides.
    let mut m = session_with(&dir, "café中".as_bytes());
    let before = whole(&m);
    // Replace "fé中" (bytes 2..8, "f"=1 "é"=2 "中"=3) with "日本" (6 bytes).
    m.apply(vec![edit(2, 8, "日本")], true, None).unwrap();
    assert_eq!(whole(&m), "ca日本".as_bytes());
    m.undo(None).unwrap();
    assert_eq!(whole(&m), before);
  }

  #[test]
  fn undo_redo_roundtrip_matches_reference() {
    let dir = tempdir().unwrap();
    let mut s = session_with(&dir, b"one\ntwo\nthree\n");
    let mut reference = b"one\ntwo\nthree\n".to_vec();
    let mut states = vec![reference.clone()];
    // Three separate groups (new_group = true each), recording every state.
    for e in [edit(0, 3, "ONE"), edit(4, 7, "TWO"), edit(0, 0, "H\n")] {
      let removed = &reference[e.start as usize..e.end as usize];
      let mut next = reference.clone();
      next.splice(
        e.start as usize..e.end as usize,
        e.text.bytes().collect::<Vec<_>>(),
      );
      let _ = removed;
      s.apply(vec![e], true, None).unwrap();
      reference = next;
      states.push(reference.clone());
      assert_eq!(whole(&s), reference);
    }
    // Undo back to the start, matching each recorded prior state.
    for expected in states.iter().rev().skip(1) {
      s.undo(None).unwrap();
      assert_eq!(whole(&s), *expected);
    }
    // Redo forward again, matching each recorded later state.
    for expected in states.iter().skip(1) {
      s.redo(None).unwrap();
      assert_eq!(whole(&s), *expected);
    }
  }

  #[test]
  fn undo_redo_handles_multi_edit_batch() {
    let dir = tempdir().unwrap();
    let mut s = session_with(&dir, b"0123456789");
    // Two non-overlapping edits in one batch (one shared pre-apply frame).
    s.apply(vec![edit(1, 3, "AB"), edit(6, 8, "CDE")], true, None)
      .unwrap();
    assert_eq!(whole(&s), b"0AB345CDE89");
    s.undo(None).unwrap();
    assert_eq!(whole(&s), b"0123456789");
    s.redo(None).unwrap();
    assert_eq!(whole(&s), b"0AB345CDE89");
  }

  #[test]
  fn coalesce_groups_by_new_group_flag() {
    let dir = tempdir().unwrap();
    // Coalesced: two applies join one group, so a single undo reverts both.
    let mut s = session_with(&dir, b"");
    s.apply(vec![edit(0, 0, "a")], true, None).unwrap();
    s.apply(vec![edit(1, 1, "b")], false, None).unwrap();
    assert_eq!(whole(&s), b"ab");
    assert_eq!(s.undo_stack.len(), 1);
    s.undo(None).unwrap();
    assert_eq!(whole(&s), b"");
    // A single redo restores the whole coalesced step.
    s.redo(None).unwrap();
    assert_eq!(whole(&s), b"ab");
    // Separate groups: two applies with new_group = true need two undos.
    let mut t = session_with(&dir, b"");
    t.apply(vec![edit(0, 0, "a")], true, None).unwrap();
    t.apply(vec![edit(1, 1, "b")], true, None).unwrap();
    assert_eq!(t.undo_stack.len(), 2);
    t.undo(None).unwrap();
    assert_eq!(whole(&t), b"a");
    t.undo(None).unwrap();
    assert_eq!(whole(&t), b"");
  }

  #[test]
  fn coalesce_overlapping_multibyte_edits_roundtrip() {
    let dir = tempdir().unwrap();
    // Original text contains multi-byte characters (Chinese).
    let original = "你好世界".as_bytes().to_vec();
    let mut s = session_with(&dir, &original);
    // Insert "哈" right after "你好" (byte offset 6, start of a new group).
    s.apply(vec![edit(6, 6, "哈")], true, None).unwrap();
    let after_insert1 = whole(&s);
    assert_eq!(after_insert1, "你好哈世界".as_bytes());
    // Insert "囉" right after "哈" (coalesced into the same group).
    s.apply(vec![edit(9, 9, "囉")], false, None).unwrap();
    let after_insert2 = whole(&s);
    assert_eq!(after_insert2, "你好哈囉世界".as_bytes());
    // Backspace: delete "囉" again, same position, overlapping the prior
    // insert's range (still coalesced into the same group).
    s.apply(vec![edit(9, 12, "")], false, None).unwrap();
    let after_backspace = whole(&s);
    assert_eq!(after_backspace, "你好哈世界".as_bytes());
    // Whole coalesced group: only one undo step recorded.
    assert_eq!(s.undo_stack.len(), 1);
    // One undo restores the original document, whole-file byte compare.
    s.undo(None).unwrap();
    assert_eq!(whole(&s), original);
    // One redo restores the post-backspace state, whole-file byte compare.
    s.redo(None).unwrap();
    assert_eq!(whole(&s), after_backspace);
    // Undo again returns to the original.
    s.undo(None).unwrap();
    assert_eq!(whole(&s), original);
  }

  #[test]
  fn apply_clears_redo_stack() {
    let dir = tempdir().unwrap();
    let mut s = session_with(&dir, b"abc");
    s.apply(vec![edit(0, 0, "X")], true, None).unwrap();
    s.undo(None).unwrap();
    assert_eq!(s.redo_stack.len(), 1);
    // A fresh edit invalidates the redo history.
    s.apply(vec![edit(0, 0, "Y")], true, None).unwrap();
    assert!(s.redo_stack.is_empty());
    assert_eq!(s.redo(None).unwrap_err(), NOTHING_TO_REDO);
  }

  #[test]
  fn undo_correct_after_save_and_rebase() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("saved.txt");
    fs::write(&path, b"hello world\n").unwrap();
    let mut s = open_session(&path);
    // Edit, then save (rebases the piece table onto the written file).
    s.apply(vec![edit(0, 5, "GOODBYE")], true, None).unwrap();
    save(&mut s);
    assert_eq!(fs::read(&path).unwrap(), b"GOODBYE world\n");
    // The journal survives the rebase: undo still restores the original, and a
    // second save writes it back to disk byte-for-byte.
    s.undo(None).unwrap();
    assert_eq!(whole(&s), b"hello world\n");
    save(&mut s);
    assert_eq!(fs::read(&path).unwrap(), b"hello world\n");
  }

  #[test]
  fn journal_evicts_oldest_past_limit() {
    let dir = tempdir().unwrap();
    let mut s = session_with(&dir, b"");
    // One more group than the cap; the oldest must be dropped.
    for i in 0..(UNDO_LIMIT + 1) {
      let at = s.table.len();
      s.apply(vec![edit(at, at, "x")], true, None).unwrap();
      let _ = i;
    }
    assert_eq!(s.undo_stack.len(), UNDO_LIMIT);
    // Exactly UNDO_LIMIT undos succeed; the evicted group is gone.
    for _ in 0..UNDO_LIMIT {
      s.undo(None).unwrap();
    }
    assert_eq!(s.undo(None).unwrap_err(), NOTHING_TO_UNDO);
    // The first inserted 'x' was evicted, so one char remains.
    assert_eq!(whole(&s), b"x");
  }

  #[test]
  fn empty_stacks_return_protocol_errors() {
    let dir = tempdir().unwrap();
    let mut s = session_with(&dir, b"abc");
    assert_eq!(s.undo(None).unwrap_err(), NOTHING_TO_UNDO);
    assert_eq!(s.redo(None).unwrap_err(), NOTHING_TO_REDO);
  }
  // --- the clean flag ----------------------------------------------------------

  #[test]
  fn a_freshly_opened_session_is_clean() {
    let dir = tempdir().unwrap();
    let s = session_with(&dir, b"abc");
    assert!(s.clean());
  }

  #[test]
  fn an_empty_batch_keeps_the_session_clean() {
    let dir = tempdir().unwrap();
    let mut s = session_with(&dir, b"abc");
    let stats = s.apply(Vec::new(), true, None).unwrap();
    assert!(stats.clean);
    assert_eq!(stats.generation, 0);
    s.apply(vec![edit(0, 0, "X")], true, None).unwrap();
    save(&mut s);
    assert!(s.apply(Vec::new(), true, None).unwrap().clean);
  }

  #[test]
  fn an_edit_is_dirty_and_undoing_every_edit_is_clean_again() {
    let dir = tempdir().unwrap();
    let mut s = session_with(&dir, b"abc");
    assert!(!s.apply(vec![edit(0, 0, "X")], true, None).unwrap().clean);
    assert!(!s.apply(vec![edit(1, 1, "Y")], true, None).unwrap().clean);
    assert!(!s.undo(None).unwrap().clean);
    assert!(s.undo(None).unwrap().clean);
    assert!(!s.redo(None).unwrap().clean);
    assert!(!s.redo(None).unwrap().clean);
    assert!(!s.undo(None).unwrap().clean);
    assert!(s.undo(None).unwrap().clean);
  }

  #[test]
  fn undoing_past_a_save_is_dirty_and_redoing_back_to_it_is_clean() {
    let dir = tempdir().unwrap();
    let mut s = session_with(&dir, b"abc");
    s.apply(vec![edit(0, 0, "X")], true, None).unwrap();
    save(&mut s);
    assert!(s.clean());
    assert!(!s.undo(None).unwrap().clean);
    assert!(s.redo(None).unwrap().clean);
  }

  #[test]
  fn typing_that_would_coalesce_after_a_save_still_undoes_to_the_saved_state() {
    let dir = tempdir().unwrap();
    let mut s = session_with(&dir, b"");
    s.apply(vec![edit(0, 0, "a")], true, None).unwrap();
    save(&mut s);
    // Not a new group by the caller's rule, yet it must not join the saved one.
    assert!(!s.apply(vec![edit(1, 1, "b")], false, None).unwrap().clean);
    assert_eq!(s.undo_stack.len(), 2);
    assert!(s.undo(None).unwrap().clean);
    assert_eq!(whole(&s), b"a");
    // The next typing after that coalesces again.
    s.apply(vec![edit(1, 1, "c")], false, None).unwrap();
    s.apply(vec![edit(2, 2, "d")], false, None).unwrap();
    assert_eq!(s.undo_stack.len(), 2);
    assert!(s.undo(None).unwrap().clean);
    assert_eq!(whole(&s), b"a");
  }

  #[test]
  fn typing_after_undoing_past_a_save_is_never_clean_before_the_next_save() {
    let dir = tempdir().unwrap();
    let mut s = session_with(&dir, b"");
    s.apply(vec![edit(0, 0, "a")], true, None).unwrap();
    save(&mut s);
    assert!(!s.undo(None).unwrap().clean);
    assert!(!s.apply(vec![edit(0, 0, "z")], false, None).unwrap().clean);
    assert!(!s.undo(None).unwrap().clean);
    assert!(!s.redo(None).unwrap().clean);
    // The saved content ("a") is no state this session can reach again.
    assert_eq!(whole(&s), b"z");
    save(&mut s);
    assert!(s.clean());
  }

  #[test]
  fn undoing_all_of_more_than_the_journal_keeps_is_still_dirty() {
    let dir = tempdir().unwrap();
    let mut s = session_with(&dir, b"");
    for _ in 0..(UNDO_LIMIT + 1) {
      let at = s.table.len();
      s.apply(vec![edit(at, at, "x")], true, None).unwrap();
    }
    let mut last = true;
    for _ in 0..UNDO_LIMIT {
      last = s.undo(None).unwrap().clean;
    }
    assert!(!last, "the evicted step's edit is still in the document");
    assert_eq!(whole(&s), b"x");
    assert!(!s.clean());
  }

  #[test]
  fn save_as_makes_the_session_clean() {
    let dir = tempdir().unwrap();
    let mut s = session_with(&dir, b"abc");
    s.apply(vec![edit(0, 0, "X")], true, None).unwrap();
    assert!(!s.clean());
    let saved = save_session(&mut s, None, Some(dir.path().join("other.txt"))).unwrap();
    assert!(saved.clean);
    assert!(s.clean());
    assert!(!s.undo(None).unwrap().clean);
    assert!(s.redo(None).unwrap().clean);
  }

  #[test]
  fn results_carry_a_generation_that_only_grows() {
    let dir = tempdir().unwrap();
    let mut s = session_with(&dir, b"abc");
    let a = s
      .apply(vec![edit(0, 0, "X")], true, None)
      .unwrap()
      .generation;
    let b = s
      .apply(vec![edit(1, 1, "Y")], false, None)
      .unwrap()
      .generation;
    let c = s.undo(None).unwrap().generation;
    let d = s.redo(None).unwrap().generation;
    let e = save_session(&mut s, None, None).unwrap().generation;
    assert!(a < b && b < c && c < d && d < e, "{a} {b} {c} {d} {e}");
  }

  #[test]
  fn undo_result_reports_edits_and_first_line() {
    let dir = tempdir().unwrap();
    let mut s = session_with(&dir, b"L0\nL1\nL2\n");
    // Insert on line 1 (byte 3).
    s.apply(vec![edit(3, 3, "X")], true, None).unwrap();
    let r = s.undo(None).unwrap();
    // The undo removes the inserted "X": one edit deleting [3,4).
    assert_eq!(r.edits.len(), 1);
    assert_eq!(r.edits[0].start, 3);
    assert_eq!(r.edits[0].end, 4);
    assert_eq!(r.edits[0].text, "");
    assert_eq!(r.first_line, 1);
    assert_eq!(r.total_bytes, 9);
  }

  #[test]
  fn reopen_trusts_supplied_index_without_rescanning() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("trust.txt");
    fs::write(&path, "one\ntwo\nthree\n").unwrap();
    let fingerprint = fingerprint_of(&path).unwrap();
    let (_, _, _, real_index, digest) = build_table(&path).unwrap();
    // Deliberately wrong-but-well-formed index: the real file has 3 newlines
    // (4 lines); this claims 40. The checkpoint *offsets* (what the digest is
    // sampled against) are left correct, so only trusting the index verbatim
    // (no rescan) could let the wrong `total_newlines` survive into the
    // rebuilt session.
    let bogus = CheckpointIndex {
      checkpoints: real_index.checkpoints,
      total_newlines: 40,
      line_rule: LINE_RULE,
    };
    let next_id = AtomicU64::new(0);
    let (_, session, result) =
      reopen_session(&next_id, path, bogus, fingerprint, Some(digest)).unwrap();
    assert!(
      !result.rescanned,
      "a matching fingerprint and digest must skip the scan entirely"
    );
    assert_eq!(session.table.line_count(), 41);
  }

  #[test]
  fn reopen_rescans_an_index_counted_under_another_line_rule() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("rule.txt");
    // Breaks at bytes 1, 4 and 6: four lines, where `\n` alone gives two.
    let content = b"a\rb\r\nc\r";
    fs::write(&path, content).unwrap();
    let fingerprint = fingerprint_of(&path).unwrap();
    let (_, _, _, real_index, digest) = build_table(&path).unwrap();
    assert_eq!(real_index.line_rule, LINE_RULE);
    assert_eq!(real_index.total_newlines, 3);
    // Only the rule differs from the real index: the checkpoints, fingerprint
    // and digest all match, yet the index is not trusted.
    let counted_before = CheckpointIndex {
      line_rule: 0,
      ..real_index.clone()
    };
    assert!(!valid_checkpoint_index(
      &counted_before,
      content.len() as u64
    ));
    // An index saved before the field existed reads back with rule 0.
    let json = r#"{"checkpoints":[[0,0]],"total_newlines":1}"#;
    let saved: CheckpointIndex = serde_json::from_str(json).unwrap();
    assert_eq!(saved.line_rule, 0);
    assert!(!valid_checkpoint_index(&saved, content.len() as u64));
    let next_id = AtomicU64::new(0);
    let (_, session, result) = reopen_session(
      &next_id,
      path.clone(),
      counted_before,
      fingerprint.clone(),
      Some(digest),
    )
    .unwrap();
    assert!(result.rescanned);
    assert_eq!(session.table.line_count(), 4);
    // A fresh index goes through JSON the way the frontend hands it back, and
    // is trusted.
    let json = serde_json::to_string(&real_index).unwrap();
    assert!(json.contains(r#""line_rule":1"#), "{json}");
    let handed_back: CheckpointIndex = serde_json::from_str(&json).unwrap();
    assert!(valid_checkpoint_index(&handed_back, content.len() as u64));
    let (_, session, result) =
      reopen_session(&next_id, path, handed_back, fingerprint, Some(digest)).unwrap();
    assert!(!result.rescanned);
    assert_eq!(session.table.line_count(), 4);
  }

  #[test]
  fn reopen_with_stale_fingerprint_rescans_and_rebuilds_correct_index() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("stale.txt");
    fs::write(&path, "a\nb\n").unwrap();
    let stale = fingerprint_of(&path).unwrap();
    // The file changes size after the fingerprint was captured (and before
    // reopen), so the supplied fingerprint no longer matches.
    fs::write(&path, "one\ntwo\nthree\nfour\n").unwrap();
    assert_ne!(fingerprint_of(&path).unwrap(), stale);
    let bogus = CheckpointIndex {
      checkpoints: vec![(0, 0)],
      total_newlines: 999,
      line_rule: LINE_RULE,
    };
    let next_id = AtomicU64::new(0);
    // The fingerprint mismatch alone forces the fallback, so the digest value
    // supplied here is irrelevant; `None` stands in for "whatever was
    // persisted" (or failed to parse).
    let (_, session, result) = reopen_session(&next_id, path, bogus, stale, None).unwrap();
    assert!(result.rescanned);
    // The rescan produces the correct index for the *new* content, not the
    // bogus supplied one.
    assert_eq!(session.table.line_count(), 5);
    assert_eq!(whole(&session), b"one\ntwo\nthree\nfour\n");
  }

  #[test]
  fn reopen_detects_same_size_content_change_inside_sampled_region() {
    // A same-size, same-mtime content change is exactly what the sampled
    // digest exists to catch when it lands where the digest actually reads:
    // this whole tiny file lives inside checkpoint 0's sampled block, so the
    // change is visible even though the fingerprint alone would miss it (see
    // `reopen_cannot_detect_content_change_outside_every_sampled_region` for
    // the region this guard does *not* cover). The mtime collision is forced
    // deterministically via `set_modified` rather than relying on racing the
    // clock.
    let dir = tempdir().unwrap();
    let path = dir.path().join("collide.txt");
    fs::write(&path, "aaa\nbbbb").unwrap(); // 1 newline, 8 bytes.
    let fingerprint = fingerprint_of(&path).unwrap();
    let (_, _, _, real_index, real_digest) = build_table(&path).unwrap();
    assert_eq!(real_index.total_newlines, 1);
    // Same byte length, but the newline is gone: 0 newlines, still 8 bytes.
    fs::write(&path, "aaabbbbb").unwrap();
    pin_mtime(&path, &fingerprint);

    let next_id = AtomicU64::new(0);
    let (_, session, result) = reopen_session(
      &next_id,
      path.clone(),
      real_index,
      fingerprint,
      Some(real_digest),
    )
    .unwrap();
    // The digest mismatch (computed over the same checkpoint offsets, which
    // cover this whole small file) forces a rescan despite the matching
    // fingerprint, and the rescan finds the real, correct content.
    assert!(result.rescanned);
    assert_eq!(session.table.line_count(), 1);
    assert_eq!(whole(&session), b"aaabbbbb");
  }

  #[test]
  fn reopen_cannot_detect_content_change_outside_every_sampled_region() {
    // Residual, deliberately narrow limitation: the sampled digest only reads
    // near the start, near the end, and near each checkpoint offset. An
    // adversarial same-size edit placed strictly between those regions, with
    // the mtime also restored, is invisible to both the fingerprint and the
    // digest. Closing this fully would mean hashing the whole file, which is
    // the cost this feature exists to avoid — this test pins the boundary
    // rather than pretending it does not exist.
    let dir = tempdir().unwrap();
    let path = dir.path().join("blindspot.txt");
    // Two checkpoint intervals (checkpoints at 0 and at 1 MiB); all-ASCII, no
    // newlines, so the newline-count math stays easy to reason about.
    let size = 2 * CHECKPOINT_INTERVAL as usize;
    fs::write(&path, vec![b'a'; size]).unwrap();
    let fingerprint = fingerprint_of(&path).unwrap();
    let (_, _, _, real_index, real_digest) = build_table(&path).unwrap();
    assert_eq!(
      real_index.checkpoints,
      vec![(0, 0), (CHECKPOINT_INTERVAL, 0)]
    );
    assert_eq!(real_index.total_newlines, 0);
    // A byte roughly in the middle of the second interval: past the first
    // checkpoint's sampled block, past the second checkpoint's sampled block,
    // and well before the last-block sample near EOF.
    let target = CHECKPOINT_INTERVAL + CHECKPOINT_INTERVAL / 2;
    {
      let mut file = fs::OpenOptions::new().write(true).open(&path).unwrap();
      file.seek(SeekFrom::Start(target)).unwrap();
      file.write_all(b"\n").unwrap(); // Same size; adds a newline outside every sample.
    }
    pin_mtime(&path, &fingerprint);

    let next_id = AtomicU64::new(0);
    let (_, session, result) = reopen_session(
      &next_id,
      path.clone(),
      real_index,
      fingerprint,
      Some(real_digest),
    )
    .unwrap();
    // Trusted despite the real content now containing a newline the stale
    // index does not know about: the pinned residual blind spot.
    assert!(!result.rescanned);
    assert_eq!(session.table.line_count(), 1); // Stale: still thinks 0 newlines.
    let (_, _, _, fresh_index, _) = build_table(&path).unwrap();
    assert_eq!(fresh_index.total_newlines, 1); // A real scan would find it.
  }

  #[test]
  fn sample_digest_is_deterministic() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("det.txt");
    fs::write(&path, "hello\nworld\n").unwrap();
    let checkpoints = vec![(0, 0)];
    let d1 = sample_digest(&path, 12, &checkpoints).unwrap();
    let d2 = sample_digest(&path, 12, &checkpoints).unwrap();
    assert_eq!(d1, d2);
  }

  #[test]
  fn sample_digest_handles_file_smaller_than_one_block() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("small.txt");
    fs::write(&path, "tiny").unwrap(); // 4 bytes, well under SAMPLE_BLOCK.
    let checkpoints = vec![(0, 0)];
    let d1 = sample_digest(&path, 4, &checkpoints).unwrap();
    let d2 = sample_digest(&path, 4, &checkpoints).unwrap();
    assert_eq!(d1, d2);
  }

  #[test]
  fn sample_digest_mixes_in_start_and_len_not_just_bytes() {
    // Whole file is one repeated byte, so any region sampled reads identical
    // content regardless of where it starts. Two single-checkpoint calls that
    // land on different offsets therefore read the exact same raw bytes at
    // both their checkpoint region and the (always-included) last-block
    // region; only hashing each region's own `(start, len)` alongside its
    // bytes (see `sample_digest`) can tell these two checkpoint choices apart.
    // Without that mixing, content shifted between regions could collide.
    let dir = tempdir().unwrap();
    let path = dir.path().join("repeat.txt");
    let total_bytes = 2 * SAMPLE_BLOCK;
    fs::write(&path, vec![b'a'; total_bytes as usize]).unwrap();
    let d_a = sample_digest(&path, total_bytes, &[(0, 0)]).unwrap();
    let d_b = sample_digest(&path, total_bytes, &[(1000, 0)]).unwrap();
    assert_ne!(d_a, d_b);
  }

  #[test]
  fn sample_digest_dedups_overlapping_start_offsets() {
    // Two checkpoints that land on the same offset (0) as each other and as
    // the last-block region (the file is smaller than `SAMPLE_BLOCK`, so the
    // last-block start is also 0): without `starts.dedup()` this one region
    // would be hashed three times instead of once, producing a different
    // digest than the single-checkpoint equivalent below.
    let dir = tempdir().unwrap();
    let path = dir.path().join("overlap.txt");
    fs::write(&path, b"hello world").unwrap();
    let total_bytes = 11;
    let with_dup = sample_digest(&path, total_bytes, &[(0, 0), (0, 5)]).unwrap();
    let without_dup = sample_digest(&path, total_bytes, &[(0, 0)]).unwrap();
    assert_eq!(with_dup, without_dup);
  }

  #[test]
  fn sample_digest_handles_empty_file() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("empty.txt");
    fs::write(&path, b"").unwrap();
    let checkpoints = vec![(0, 0)];
    let d1 = sample_digest(&path, 0, &checkpoints).unwrap();
    let d2 = sample_digest(&path, 0, &checkpoints).unwrap();
    assert_eq!(d1, d2);
  }

  #[test]
  fn index_snapshot_serializes_digest_as_a_json_string_not_a_number() {
    // This is the exact wire shape `windowed_index` hands the frontend. A
    // JSON *number* here would decode in JS as an `f64`, silently rounding a
    // digest this large; a JSON *string* round-trips it exactly.
    let snapshot = IndexSnapshot {
      index: CheckpointIndex {
        checkpoints: vec![(0, 0)],
        total_newlines: 0,
        line_rule: LINE_RULE,
      },
      fingerprint: Fingerprint {
        size: 0,
        mtime_ms: 0,
      },
      digest: 8_614_438_812_897_467_614u64.to_string(),
    };
    let json = serde_json::to_value(&snapshot).unwrap();
    assert!(
      json["digest"].is_string(),
      "digest must serialize as a JSON string, not a number"
    );
  }

  #[test]
  fn digest_does_not_survive_an_f64_ipc_round_trip_but_a_decimal_string_does() {
    // A real, previously observed FNV-1a output: 64 significant bits, well
    // past `f64`'s 53-bit integer precision. This is the exact regression F1
    // fixes — a raw `u64` handed to JS as a JSON number gets silently rounded
    // the instant JS parses it, and the rounded value is what would get
    // persisted and handed back to `windowed_reopen`, permanently defeating
    // the fast path.
    let digest: u64 = 8_614_438_812_897_467_614;
    // What `response.json()` on the JS side does to a raw `u64` embedded as a
    // JSON number: decode as `f64`, the only numeric type JSON has.
    let via_f64 = digest as f64 as u64;
    assert_ne!(
      via_f64, digest,
      "this digest must not survive an f64 round-trip, or the regression this \
       test exists to catch is not actually being exercised"
    );
    // What actually crosses the boundary now (see `IndexSnapshot::digest` and
    // `parse_digest`): a decimal string, parsed back into a `u64` with no
    // intermediate float at all.
    let via_string = digest.to_string().parse::<u64>().unwrap();
    assert_eq!(
      via_string, digest,
      "the string wire format must round-trip the digest exactly"
    );
  }

  #[test]
  fn parse_digest_rejects_malformed_input_instead_of_panicking() {
    assert_eq!(parse_digest("12345"), Some(12345));
    assert_eq!(parse_digest("not-a-number"), None);
    assert_eq!(parse_digest(""), None);
    // A raw f64-rounded value (as would arrive from a pre-fix frontend, or a
    // corrupted snapshot) is still a well-formed decimal string, so it parses
    // — it just won't match the real digest, which `reopen_session` already
    // handles as an ordinary mismatch (see `reopen_with_stale_fingerprint_*`).
    assert_eq!(
      parse_digest("8614438812897467000"),
      Some(8_614_438_812_897_467_000)
    );
  }

  #[test]
  fn reopen_rejects_empty_index_for_nonempty_file() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("nonempty.txt");
    fs::write(&path, "a\nb\nc\n").unwrap();
    let fingerprint = fingerprint_of(&path).unwrap();
    let empty = CheckpointIndex {
      checkpoints: Vec::new(),
      total_newlines: 0,
      line_rule: LINE_RULE,
    };
    // The digest matching what `sample_digest` actually computes over the
    // supplied (empty) checkpoint list, so a digest mismatch cannot be what
    // forces the rescan below — only `valid_checkpoint_index` rejecting the
    // empty index for a non-empty file can be.
    let digest = sample_digest(&path, 6, &empty.checkpoints).unwrap();
    let next_id = AtomicU64::new(0);
    let (_, session, result) =
      reopen_session(&next_id, path, empty, fingerprint, Some(digest)).unwrap();
    // Rejected despite the matching fingerprint and digest: falls back to a
    // full, correct scan rather than producing a corrupt (line-count-0)
    // session.
    assert!(result.rescanned);
    assert_eq!(session.table.line_count(), 4);
  }

  #[test]
  fn reopen_rejects_non_monotonic_offsets() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("nonmono.txt");
    fs::write(&path, "a\nb\nc\n").unwrap();
    let fingerprint = fingerprint_of(&path).unwrap();
    let bad = CheckpointIndex {
      checkpoints: vec![(0, 0), (3, 1), (2, 2)],
      total_newlines: 3,
      line_rule: LINE_RULE,
    };
    // Matches what `sample_digest` computes over these exact (bad) offsets, so
    // a digest mismatch cannot be what forces the rescan below. These offsets
    // (3, 2) are not 1-MiB-interval multiples, so the interval-spacing check
    // rejects the very first pair (0, 3) before the loop ever reaches the
    // non-ascending pair (3, 2) — it is that spacing check, not the ascending-
    // offset guard, that forces the rescan here. The ascending guard has its
    // own dedicated coverage using 1-MiB-multiple offsets (see
    // `valid_checkpoint_index_rejects_non_ascending_offsets_at_interval_spacing`),
    // where spacing cannot absorb the rejection.
    let digest = sample_digest(&path, 6, &bad.checkpoints).unwrap();
    let next_id = AtomicU64::new(0);
    let (_, session, result) =
      reopen_session(&next_id, path, bad, fingerprint, Some(digest)).unwrap();
    assert!(result.rescanned);
    assert_eq!(session.table.line_count(), 4);
  }

  #[test]
  fn reopen_rejects_offset_past_eof() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("pasteof.txt");
    fs::write(&path, "a\nb\nc\n").unwrap(); // 6 bytes.
    let fingerprint = fingerprint_of(&path).unwrap();
    let bad = CheckpointIndex {
      checkpoints: vec![(0, 0), (100, 3)],
      total_newlines: 3,
      line_rule: LINE_RULE,
    };
    // Matches what `sample_digest` computes over these exact (bad) offsets
    // (the offset past EOF is simply skipped, same as `sample_digest` does),
    // so a digest mismatch cannot be what forces the rescan below. This offset
    // (100) is not a 1-MiB-interval multiple either, so the interval-spacing
    // check rejects it before the loop ever reaches the past-EOF check — it
    // is that spacing check, not the past-EOF guard, that forces the rescan
    // here. The past-EOF guard has its own dedicated coverage using a 1-MiB-
    // multiple offset (see `valid_checkpoint_index_rejects_checkpoint_at_eof`),
    // where spacing cannot absorb the rejection.
    let digest = sample_digest(&path, 6, &bad.checkpoints).unwrap();
    let next_id = AtomicU64::new(0);
    let (_, session, result) =
      reopen_session(&next_id, path, bad, fingerprint, Some(digest)).unwrap();
    assert!(result.rescanned);
    assert_eq!(session.table.line_count(), 4);
  }

  #[test]
  fn valid_checkpoint_index_rejects_non_ascending_offsets_at_interval_spacing() {
    // Every offset here is an exact multiple of `CHECKPOINT_INTERVAL`, so the
    // interval-spacing check cannot short-circuit this the way it does in
    // `reopen_rejects_non_monotonic_offsets` above — only the ascending-offset
    // guard rejects it. Without that guard, `offset - prev_offset` (5 -
    // CHECKPOINT_INTERVAL) underflows and panics — see
    // `valid_checkpoint_index`'s doc comment and its "attempt to subtract with
    // overflow" note.
    let index = CheckpointIndex {
      checkpoints: vec![(0, 0), (CHECKPOINT_INTERVAL, 0), (5, 0)],
      total_newlines: 0,
      line_rule: LINE_RULE,
    };
    assert!(!valid_checkpoint_index(&index, 3 * CHECKPOINT_INTERVAL));
  }

  #[test]
  fn valid_checkpoint_index_rejects_non_zero_first_checkpoint() {
    // Both offsets are exact multiples of `CHECKPOINT_INTERVAL` apart, so the
    // interval-spacing check cannot short-circuit this — only the seed guard
    // (`checkpoints[0] == (0, 0)`) rejects it. Without that guard this index
    // validates (ascending, correctly spaced, in range), and a query for an
    // offset before the first checkpoint's offset then panics inside
    // `PieceTable::seg_of_offset`'s `partition_point(...) - 1`.
    let index = CheckpointIndex {
      checkpoints: vec![(5, 0), (CHECKPOINT_INTERVAL + 5, 1)],
      total_newlines: 1,
      line_rule: LINE_RULE,
    };
    assert!(!valid_checkpoint_index(&index, 2 * CHECKPOINT_INTERVAL));
  }

  #[test]
  fn valid_checkpoint_index_rejects_checkpoint_at_eof() {
    // The offset is an exact multiple of `CHECKPOINT_INTERVAL`, so the
    // interval-spacing check cannot short-circuit this — only the past-EOF
    // guard rejects it. Without that guard this index validates into a
    // degenerate zero-length final segment: the last checkpoint sits exactly
    // at EOF, with nothing left after it.
    let index = CheckpointIndex {
      checkpoints: vec![(0, 0), (CHECKPOINT_INTERVAL, 0)],
      total_newlines: 0,
      line_rule: LINE_RULE,
    };
    assert!(!valid_checkpoint_index(&index, CHECKPOINT_INTERVAL));
  }

  #[test]
  fn reopen_rejects_undersized_checkpoint_spacing() {
    // A single `(0, 0)` checkpoint claimed for a file several intervals large:
    // every existing check (ascending offsets, in-range, matching fingerprint
    // and digest) would pass this. Only the spacing check added for F3 rejects
    // it — without it, `OriginalIndex::load_segment` would read the entire gap
    // between the checkpoint and EOF into memory in one go.
    let dir = tempdir().unwrap();
    let path = dir.path().join("undersized.txt");
    let size = 5 * CHECKPOINT_INTERVAL as usize;
    fs::write(&path, vec![b'a'; size]).unwrap();
    let fingerprint = fingerprint_of(&path).unwrap();
    let bad = CheckpointIndex {
      checkpoints: vec![(0, 0)],
      total_newlines: 0,
      line_rule: LINE_RULE,
    };
    let digest = sample_digest(&path, size as u64, &bad.checkpoints).unwrap();
    let next_id = AtomicU64::new(0);
    let (_, session, result) =
      reopen_session(&next_id, path, bad, fingerprint, Some(digest)).unwrap();
    assert!(result.rescanned);
    assert_eq!(session.table.line_count(), 1);
  }

  #[test]
  fn reopen_rejects_undersized_interior_checkpoint_spacing() {
    // Unlike `reopen_rejects_undersized_checkpoint_spacing` (a lone `(0, 0)`
    // for a file several intervals large, which the *final*-gap check alone
    // already rejects), this pins the *interior* spacing check specifically:
    // a second checkpoint placed 3 intervals past the first, for a file whose
    // *final* gap (past that second checkpoint) is legitimately small. If the
    // interior spacing check were ever deleted, this index would validate —
    // and `OriginalIndex::load_segment` would then read the entire 3 MiB
    // interior gap into memory in one go, the unbounded-memory-use this
    // sparse index exists to avoid.
    let dir = tempdir().unwrap();
    let path = dir.path().join("interior_gap.txt");
    let size = 3 * CHECKPOINT_INTERVAL + 10;
    fs::write(&path, vec![b'a'; size as usize]).unwrap();
    let fingerprint = fingerprint_of(&path).unwrap();
    let bad = CheckpointIndex {
      checkpoints: vec![(0, 0), (3 * CHECKPOINT_INTERVAL, 0)],
      total_newlines: 0,
      line_rule: LINE_RULE,
    };
    let digest = sample_digest(&path, size, &bad.checkpoints).unwrap();
    let next_id = AtomicU64::new(0);
    let (_, session, result) =
      reopen_session(&next_id, path, bad, fingerprint, Some(digest)).unwrap();
    assert!(result.rescanned);
    assert_eq!(session.table.line_count(), 1);
  }

  #[test]
  fn reopen_rejects_non_monotonic_newline_counts() {
    // A second checkpoint claiming fewer newlines-before than the first: the
    // count can only grow (or stay flat) between checkpoints, so this is
    // internally inconsistent and cannot have come from a real scan. Without
    // this check, `OriginalIndex::newline_pos`'s
    // `ordinal - checkpoints[seg].1 - 1` would underflow the moment a query
    // for an ordinal below the first checkpoint's claimed count landed in the
    // second checkpoint's segment.
    let dir = tempdir().unwrap();
    let path = dir.path().join("nonmono_newlines.txt");
    let size = 3 * CHECKPOINT_INTERVAL;
    fs::write(&path, vec![b'a'; size as usize]).unwrap();
    let fingerprint = fingerprint_of(&path).unwrap();
    let bad = CheckpointIndex {
      checkpoints: vec![
        (0, 0),
        (CHECKPOINT_INTERVAL, 5),
        (2 * CHECKPOINT_INTERVAL, 2),
      ],
      total_newlines: 5,
      line_rule: LINE_RULE,
    };
    let digest = sample_digest(&path, size, &bad.checkpoints).unwrap();
    let next_id = AtomicU64::new(0);
    let (_, session, result) =
      reopen_session(&next_id, path, bad, fingerprint, Some(digest)).unwrap();
    assert!(result.rescanned);
    assert_eq!(session.table.line_count(), 1);
  }

  #[test]
  fn reopen_rejects_total_newlines_below_last_checkpoint() {
    // A real index whose last checkpoint carries `newlines_before: 1`, but the
    // supplied `total_newlines` claims 0 — internally inconsistent, since the
    // count can only grow (or stay flat) after a checkpoint, never shrink.
    // Every other check (offsets, spacing, fingerprint, digest — the digest
    // never covers `newlines_before`/`total_newlines`) would pass this, so
    // only the F3(b) consistency check added to `valid_checkpoint_index`
    // rejects it.
    let dir = tempdir().unwrap();
    let path = dir.path().join("badtotal.txt");
    let size = 2 * CHECKPOINT_INTERVAL as usize;
    let mut content = vec![b'a'; size];
    content[100] = b'\n'; // One newline, before the single non-seed checkpoint.
    fs::write(&path, &content).unwrap();
    let fingerprint = fingerprint_of(&path).unwrap();
    let (_, _, _, real_index, _) = build_table(&path).unwrap();
    assert_eq!(
      real_index.checkpoints,
      vec![(0, 0), (CHECKPOINT_INTERVAL, 1)]
    );
    assert_eq!(real_index.total_newlines, 1);
    let bad = CheckpointIndex {
      checkpoints: real_index.checkpoints.clone(),
      total_newlines: 0,
      line_rule: LINE_RULE,
    };
    // Same checkpoint offsets/bytes as the real index, so the digest still
    // matches: only the tampered `total_newlines` differs.
    let digest = sample_digest(&path, size as u64, &bad.checkpoints).unwrap();
    let next_id = AtomicU64::new(0);
    let (_, session, result) =
      reopen_session(&next_id, path, bad, fingerprint, Some(digest)).unwrap();
    assert!(result.rescanned);
    assert_eq!(session.table.line_count(), 2);
  }

  #[test]
  fn reopen_rescan_rejects_non_utf8() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("invalid.bin");
    fs::write(&path, [0x61u8, 0xFF, 0x62]).unwrap();
    // A fingerprint that never matches forces the fallback rescan path.
    let mismatched = Fingerprint {
      size: 999,
      mtime_ms: 0,
    };
    let placeholder = CheckpointIndex {
      checkpoints: vec![(0, 0)],
      total_newlines: 0,
      line_rule: LINE_RULE,
    };
    let next_id = AtomicU64::new(0);
    let err = match reopen_session(&next_id, path, placeholder, mismatched, None) {
      Err(e) => e,
      Ok(_) => panic!("expected NOT_UTF8"),
    };
    assert_eq!(err, NOT_UTF8);
  }

  #[test]
  fn reopen_and_open_both_refuse_file_at_ceiling() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("huge.txt");
    // A sparse file (no real bytes written) is enough to exercise the
    // metadata-length ceiling check, which runs before any scan.
    File::create(&path)
      .unwrap()
      .set_len(LARGE_EDIT_MAX)
      .unwrap();
    let next_id = AtomicU64::new(0);

    let open_err = match open_new_session(&next_id, path.clone()) {
      Err(e) => e,
      Ok(_) => panic!("expected TOO_LARGE"),
    };
    assert_eq!(open_err, TOO_LARGE);

    let index = CheckpointIndex {
      checkpoints: vec![(0, 0)],
      total_newlines: 0,
      line_rule: LINE_RULE,
    };
    let fingerprint = Fingerprint {
      size: LARGE_EDIT_MAX,
      mtime_ms: 0,
    };
    let reopen_err = match reopen_session(&next_id, path, index, fingerprint, None) {
      Err(e) => e,
      Ok(_) => panic!("expected TOO_LARGE"),
    };
    assert_eq!(reopen_err, TOO_LARGE);
  }

  #[test]
  fn open_edit_save_index_reopen_roundtrip_reads_same_lines() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("roundtrip.txt");
    fs::write(&path, "line0\nline1\nline2\nline3\n").unwrap();

    let next_id = AtomicU64::new(0);
    let (session_id, mut session, _) = open_new_session(&next_id, path.clone()).unwrap();
    apply(&mut session, &[(0u64, 5u64, "HEAD")]).unwrap();
    save(&mut session);
    let _ = session_id;
    // Persist exactly what `windowed_index` would hand the frontend.
    let index = session.index.clone();
    let fingerprint = session.fingerprint.clone();
    let digest = session.digest;
    assert_eq!(fingerprint_of(&path).unwrap(), fingerprint);

    let (_, reopened, result) =
      reopen_session(&next_id, path, index, fingerprint, Some(digest)).unwrap();
    assert!(!result.rescanned);
    assert_eq!(
      read_window(&reopened, 0, reopened.table.line_count()),
      b"HEAD\nline1\nline2\nline3\n"
    );
  }
}
/// Search, find and replace-all over a session's edited content.
#[cfg(test)]
mod replace_tests {
  use super::*;
  use crate::large_file::find_sub;
  use crate::replace_layer::{layer_depth, list_paths, resident_units};
  use std::io::Cursor;
  use std::sync::mpsc;
  use std::time::{Duration, Instant};
  use tempfile::{tempdir, TempDir};

  const ID: u64 = 1;

  struct Fixture {
    dir: TempDir,
    path: PathBuf,
    tmp: PathBuf,
    state: WindowedState,
  }

  fn fixture(content: &[u8]) -> Fixture {
    let dir = tempdir().unwrap();
    let path = dir.path().join("doc.txt");
    fs::write(&path, content).unwrap();
    let (table, _, fingerprint, index, digest) = build_table(&path).unwrap();
    let state = WindowedState::default();
    state.sessions.lock().unwrap().insert(
      ID,
      Session::new(table, path.clone(), fingerprint, index, digest),
    );
    let tmp = dir.path().join(replace_layer::TMP_DIR);
    Fixture {
      dir,
      path,
      tmp,
      state,
    }
  }

  fn ed(start: u64, end: u64, text: &str) -> Edit {
    Edit {
      start,
      end,
      text: text.to_string(),
      keep_start: false,
      cascade: false,
    }
  }

  impl Fixture {
    fn with<R>(&self, f: impl FnOnce(&mut Session) -> R) -> R {
      let mut map = self.state.sessions.lock().unwrap();
      f(map.get_mut(&ID).unwrap())
    }

    fn whole(&self) -> Vec<u8> {
      self.with(|s| s.table.read(0, s.table.len()).unwrap())
    }

    fn edit(&self, edits: Vec<Edit>, new_group: bool) {
      self.with(|s| s.apply(edits, new_group, None).unwrap());
    }

    fn replace_with(
      &self,
      q: &str,
      case: bool,
      r: &str,
      chunk: usize,
      interval: u64,
    ) -> ReplaceAllOutcome {
      self.replace_with_sep(q, case, r, "\n", chunk, interval)
    }

    fn replace_with_sep(
      &self,
      q: &str,
      case: bool,
      r: &str,
      insert_sep: &str,
      chunk: usize,
      interval: u64,
    ) -> ReplaceAllOutcome {
      replace_all_core(
        &self.state,
        &self.tmp,
        ID,
        q,
        case,
        r,
        insert_sep,
        chunk,
        interval,
        &mut |_| {},
      )
      .unwrap()
    }

    fn replace(&self, q: &str, r: &str) -> ReplaceAllOutcome {
      self.replace_with(q, true, r, SCAN_CHUNK, CHECKPOINT_INTERVAL)
    }

    fn undo(&self) -> UndoResult {
      self.with(|s| s.undo(None).unwrap())
    }

    fn redo(&self) -> UndoResult {
      self.with(|s| s.redo(None).unwrap())
    }

    fn save(&self) {
      save_core(&self.state, ID, None, None).unwrap();
    }

    fn change_lists_on_disk(&self) -> usize {
      match fs::read_dir(&self.tmp) {
        Ok(entries) => entries.flatten().count(),
        Err(_) => 0,
      }
    }

    fn live_lists(&self) -> Vec<PathBuf> {
      self.with(|s| list_paths(&s.table))
    }
  }
  /// One hit of the model: its pre-replace offset, and whether the `\n` of a
  /// CRLF junction is part of its output.
  struct ModelHit {
    pre: usize,
    sep: bool,
  }
  /// The replace-all rule written out over whole buffers: the post bytes and the
  /// hits with the inserted-byte attribution.
  struct ReplaceModel {
    post: Vec<u8>,
    hits: Vec<ModelHit>,
    junctions: usize,
  }
  /// Where a post-replace byte before the rewrite came from.
  #[derive(Clone, Copy)]
  enum Origin {
    Gap(usize),
    Hit(usize),
  }
  /// Replace `needle` by `repl` (leftmost, non-overlapping), then rewrite every
  /// kept CR (a `\r` of the text between hits whose next byte is not `\n`) that
  /// the replacement leaves directly before a `\n`: for `\r\n` an `\n` goes
  /// right after it, for `\n` it and the run of `\r` before it become `\n`.
  fn replace_model(
    hay: &[u8],
    needle: &[u8],
    repl: &[u8],
    case: bool,
    insert_sep: &str,
  ) -> ReplaceModel {
    let mut hits = Vec::new();
    let mut q0: Vec<(u8, Origin)> = Vec::new();
    let mut from = 0usize;
    while let Some(rel) = find_sub(&hay[from..], needle, case) {
      for (i, &b) in hay[from..from + rel].iter().enumerate() {
        q0.push((b, Origin::Gap(from + i)));
      }
      let at = from + rel;
      q0.extend(repl.iter().map(|&b| (b, Origin::Hit(hits.len()))));
      hits.push(ModelHit {
        pre: at,
        sep: false,
      });
      from = at + needle.len();
    }
    for (i, &b) in hay[from..].iter().enumerate() {
      q0.push((b, Origin::Gap(from + i)));
    }
    let n = q0.len();
    let mut to_lf = vec![false; n];
    let mut insert_after = vec![false; n];
    let mut junctions = 0;
    for i in 0..n {
      let (b, origin) = q0[i];
      let Origin::Gap(at) = origin else {
        continue;
      };
      let kept = b == b'\r' && hay.get(at + 1) != Some(&b'\n');
      if !(kept && i + 1 < n && q0[i + 1].0 == b'\n') {
        continue;
      }
      junctions += 1;
      if insert_sep == "\n" {
        let mut j = i;
        loop {
          to_lf[j] = true;
          if j == 0 || q0[j - 1].0 != b'\r' {
            break;
          }
          j -= 1;
        }
      } else {
        insert_after[i] = true;
        // The byte belongs to the hit that makes the `\n` follow the CR: the
        // one whose replacement starts with it, else the last hit before the
        // `\n` of the text between hits.
        let owner = match q0[i + 1].1 {
          Origin::Hit(h) => h,
          Origin::Gap(next) => hits.partition_point(|h| h.pre < next) - 1,
        };
        hits[owner].sep = true;
      }
    }
    let mut post = Vec::with_capacity(n);
    for i in 0..n {
      post.push(if to_lf[i] { b'\n' } else { q0[i].0 });
      if insert_after[i] {
        post.push(b'\n');
      }
    }
    ReplaceModel {
      post,
      hits,
      junctions,
    }
  }

  impl ReplaceModel {
    /// Where every pre offset `0..=pre_len` goes, and where every post offset
    /// goes back to. An offset at or before a hit's start does not count the
    /// hit; one inside it goes to the end of its output; one at its end counts
    /// it. The inserted `\n` is the first byte of its hit's output.
    fn maps(&self, pre_len: usize, m: usize, r: usize) -> (Vec<u64>, Vec<u64>) {
      let mut forward = vec![0u64; pre_len + 1];
      // (post start, output length) of every hit.
      let mut spans: Vec<(usize, usize)> = Vec::new();
      let (mut post, mut x, mut h) = (0usize, 0usize, 0usize);
      while x <= pre_len {
        if h < self.hits.len() && self.hits[h].pre == x {
          let out_len = r + usize::from(self.hits[h].sep);
          forward[x] = post as u64;
          for k in 1..m {
            forward[x + k] = (post + out_len) as u64;
          }
          spans.push((post, out_len));
          post += out_len;
          x += m;
          h += 1;
        } else {
          forward[x] = post as u64;
          post += 1;
          x += 1;
        }
      }
      let post_len = self.post.len();
      let mut inverse = vec![0u64; post_len + 1];
      let (mut y, mut p, mut h) = (0usize, 0usize, 0usize);
      while y <= post_len {
        // A hit with no output at this offset has been passed.
        while h < spans.len() && spans[h].0 == y && spans[h].1 == 0 {
          p += m;
          h += 1;
        }
        if h < spans.len() && spans[h].0 == y {
          inverse[y] = p as u64;
          for k in 1..spans[h].1 {
            inverse[y + k] = (p + m) as u64;
          }
          p += m;
          y += spans[h].1;
          h += 1;
        } else {
          inverse[y] = p as u64;
          p += 1;
          y += 1;
        }
      }
      (forward, inverse)
    }
  }
  /// A flat in-memory leftmost non-overlapping replace, with the junction
  /// rewrite of `insert_sep`.
  fn flat_replace(
    hay: &[u8],
    needle: &[u8],
    repl: &[u8],
    case: bool,
    insert_sep: &str,
  ) -> (Vec<u8>, u64) {
    let model = replace_model(hay, needle, repl, case, insert_sep);
    let count = model.hits.len() as u64;
    (model.post, count)
  }

  fn line_starts(flat: &[u8]) -> Vec<u64> {
    let mut starts = vec![0u64];
    for (i, &b) in flat.iter().enumerate() {
      if b == b'\n' {
        starts.push(i as u64 + 1);
      }
    }
    starts
  }
  /// The table equals `flat` in length, bytes, line count, every line start,
  /// the line of every (sampled) offset and a spread of line windows.
  fn assert_table_is(table: &Table, flat: &[u8]) {
    assert_table_matches(table, flat, &line_starts(flat));
  }
  /// `assert_table_is` for line starts `starts` given.
  fn assert_table_matches(table: &Table, flat: &[u8], starts: &[u64]) {
    assert_eq!(table.len(), flat.len() as u64, "len");
    let lines = if flat.is_empty() {
      0
    } else {
      starts.len() as u64
    };
    assert_eq!(table.line_count(), lines, "line_count");
    assert_eq!(table.read(0, table.len()).unwrap(), flat, "bytes");
    for line in 0..lines {
      assert_eq!(
        table.line_to_offset(line).unwrap(),
        starts[line as usize],
        "line_to_offset({line})"
      );
    }
    let step = (flat.len() / 3000).max(1);
    let mut off = 0usize;
    while off <= flat.len() {
      let want = starts.partition_point(|&s| s <= off as u64) as u64 - 1;
      assert_eq!(
        table.offset_to_line(off as u64).unwrap(),
        want,
        "offset_to_line({off})"
      );
      off += step;
    }
    let end = flat.len() as u64;
    assert_eq!(
      table.offset_to_line(end).unwrap(),
      starts.partition_point(|&s| s <= end) as u64 - 1
    );
    // Line windows, as `windowed_read` reads them.
    for (a, b) in [
      (0u64, 3u64),
      (1, 2),
      (2, 9),
      (lines.saturating_sub(4), lines),
      (0, lines),
    ] {
      let a = a.min(lines);
      let b = b.clamp(a, lines);
      let from = line_offset(table, a).unwrap();
      let to = line_offset(table, b).unwrap();
      assert_eq!(
        table.read(from, to).unwrap(),
        flat[from as usize..to as usize],
        "window {a}..{b}"
      );
    }
  }
  /// Every checkpoint of the table's index is at most `interval` bytes after the
  /// previous one, and so is the end.
  fn assert_segments_within(table: &Table, interval: u64) {
    let cks = table.index_checkpoints();
    for pair in cks.windows(2) {
      assert!(pair[1].0 - pair[0].0 <= interval, "segment {pair:?}");
    }
    assert!(
      table.len() - cks.last().unwrap().0 <= interval,
      "last segment"
    );
  }

  fn lcg_content(seed: u64, len: usize) -> Vec<u8> {
    let vocab: [&str; 9] = ["tok", "x", "a\nb", " ", "\n", "foo", "bar", "é", "tokx"];
    let mut state = seed;
    let mut out = String::new();
    while out.len() < len {
      state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
      out.push_str(vocab[((state >> 33) % vocab.len() as u64) as usize]);
    }
    out.into_bytes()
  }
  // --- search over the edited session ----------------------------------------

  fn all_hits(fx: &Fixture, q: &str, case: bool, chunk: usize) -> Vec<(u64, u64, String)> {
    all_hits_with_cols(fx, q, case, chunk)
      .into_iter()
      .map(|(offset, line, _, preview)| (offset, line, preview))
      .collect()
  }

  fn all_hits_with_cols(
    fx: &Fixture,
    q: &str,
    case: bool,
    chunk: usize,
  ) -> Vec<(u64, u64, u64, String)> {
    let mut hits = Vec::new();
    let cancel = AtomicBool::new(false);
    let end = search_core(
      &fx.state,
      ID,
      q,
      case,
      u32::MAX,
      &cancel,
      chunk,
      &mut |h| hits.push((h.offset, h.line, h.col, h.preview)),
      &mut |_| {},
    );
    assert!(
      matches!(
        end,
        SearchEnd::Done {
          truncated: false,
          ..
        }
      ),
      "{end:?}"
    );
    hits
  }

  fn flat_hits(hay: &[u8], q: &str, case: bool) -> Vec<(u64, u64)> {
    let starts = line_starts(hay);
    let mut out = Vec::new();
    let mut from = 0usize;
    while let Some(rel) = find_sub(&hay[from..], q.as_bytes(), case) {
      let off = (from + rel) as u64;
      out.push((off, starts.partition_point(|&s| s <= off) as u64 - 1));
      from += rel + q.len();
    }
    out
  }

  fn offsets_and_lines(hits: &[(u64, u64, String)]) -> Vec<(u64, u64)> {
    hits.iter().map(|h| (h.0, h.1)).collect()
  }

  #[test]
  fn search_finds_hits_across_chunk_boundaries() {
    let content =
      b"needle at the start, a needle\nin the middle, and needle needleneedle\nend needle";
    let fx = fixture(content);
    let want = flat_hits(content, "needle", true);
    assert!(want.len() >= 6);
    for chunk in 1..=content.len() + 2 {
      assert_eq!(
        offsets_and_lines(&all_hits(&fx, "needle", true, chunk)),
        want,
        "chunk {chunk}"
      );
    }
  }

  #[test]
  fn search_finds_hits_across_a_piece_boundary() {
    let fx = fixture(b"hello wor");
    // The added text continues the original, so "world" spans two pieces.
    fx.edit(vec![ed(9, 9, "ld there")], true);
    assert_eq!(fx.whole(), b"hello world there");
    for chunk in 1..=20 {
      assert_eq!(
        offsets_and_lines(&all_hits(&fx, "world", true, chunk)),
        vec![(6, 0)],
        "chunk {chunk}"
      );
    }
    // And one spanning an added piece, an original piece and another added one.
    fx.edit(vec![ed(0, 0, "AB")], true);
    fx.edit(vec![ed(11, 11, "CD")], true);
    let whole = fx.whole();
    let want = flat_hits(&whole, "ABhello", true);
    assert_eq!(want.len(), 1);
    assert_eq!(offsets_and_lines(&all_hits(&fx, "ABhello", true, 3)), want);
  }

  #[test]
  fn search_finds_hits_inside_inserted_text_and_not_inside_deleted_text() {
    let fx = fixture(b"xx needle yy needle zz\nsecond line\n");
    // Inserted text is searched; the file on disk has none of it.
    fx.edit(vec![ed(12, 12, "[NEEDLE inserted]")], true);
    let whole = fx.whole();
    let want = flat_hits(&whole, "needle", false);
    assert_eq!(want.len(), 3);
    assert_eq!(offsets_and_lines(&all_hits(&fx, "needle", false, 5)), want);
    // Deleted text is not.
    fx.edit(vec![ed(3, 9, "")], true);
    let whole = fx.whole();
    assert!(!String::from_utf8_lossy(&whole).contains("xx needle"));
    let want = flat_hits(&whole, "needle", false);
    assert_eq!(offsets_and_lines(&all_hits(&fx, "needle", false, 4)), want);
    // A hit that would only exist across the deleted gap is not invented.
    let fx = fixture(b"nee--dle and needle");
    fx.edit(vec![ed(3, 5, "")], true);
    assert_eq!(fx.whole(), b"needle and needle");
    assert_eq!(all_hits(&fx, "needle", true, 3).len(), 2);
    let fx = fixture(b"nee--XXdle");
    fx.edit(vec![ed(3, 5, "")], true);
    assert!(all_hits(&fx, "needle", true, 3).is_empty());
  }

  #[test]
  fn search_is_case_insensitive_when_asked() {
    let content = b"Foo foo FOO\nfOo";
    let fx = fixture(content);
    assert_eq!(all_hits(&fx, "foo", true, 4).len(), 1);
    let hits = all_hits(&fx, "foo", false, 4);
    assert_eq!(
      offsets_and_lines(&hits),
      vec![(0, 0), (4, 0), (8, 0), (12, 1)]
    );
    assert_eq!(hits[3].2, "fOo");
  }

  #[test]
  fn search_reports_lines_for_needles_with_newlines_and_caps_results() {
    let content = b"a\nb a\nb\nxa\nb";
    let fx = fixture(content);
    assert_eq!(
      offsets_and_lines(&all_hits(&fx, "a\nb", true, 2)),
      flat_hits(content, "a\nb", true)
    );
    let cancel = AtomicBool::new(false);
    let mut got = 0;
    let end = search_core(
      &fx.state,
      ID,
      "a",
      true,
      2,
      &cancel,
      3,
      &mut |_| got += 1,
      &mut |_| {},
    );
    assert_eq!(
      end,
      SearchEnd::Done {
        hits: 2,
        truncated: true
      }
    );
    assert_eq!(got, 2);
  }

  #[test]
  fn search_reports_utf16_columns_across_chunk_boundaries() {
    // The emoji is four bytes and two UTF-16 units; "é" two bytes and one.
    let content = "😀é needle\nab 😀😀 needle é\r\nneedle\nx".as_bytes();
    let fx = fixture(content);
    let want = vec![(0u64, 4u64), (1, 8), (2, 0)];
    for chunk in 1..=content.len() + 2 {
      let got: Vec<(u64, u64)> = all_hits_with_cols(&fx, "needle", true, chunk)
        .iter()
        .map(|h| (h.1, h.2))
        .collect();
      assert_eq!(got, want, "chunk {chunk}");
    }
    // A needle with a newline restarts the column after it.
    let fx = fixture(b"ab\ncd ab\ncd ab\ncd");
    let cols: Vec<u64> = all_hits_with_cols(&fx, "ab\ncd", true, 3)
      .iter()
      .map(|h| h.2)
      .collect();
    assert_eq!(cols, vec![0, 3, 3]);
  }

  #[test]
  fn search_can_be_cancelled_and_reports_unknown_sessions() {
    let fx = fixture(b"aaaa aaaa aaaa");
    let cancel = AtomicBool::new(true);
    let end = search_core(
      &fx.state,
      ID,
      "a",
      true,
      10,
      &cancel,
      3,
      &mut |_| {},
      &mut |_| {},
    );
    assert_eq!(end, SearchEnd::Cancelled);
    let cancel = AtomicBool::new(false);
    let end = search_core(
      &fx.state,
      99,
      "a",
      true,
      10,
      &cancel,
      3,
      &mut |_| {},
      &mut |_| {},
    );
    assert_eq!(end, SearchEnd::Failed);
  }

  fn find(
    fx: &Fixture,
    q: &str,
    case: bool,
    line: u64,
    col: u64,
    backward: bool,
  ) -> Option<FindHit> {
    find_core(&fx.state, ID, q, case, line, col, backward, 4, &mut |_| {}).unwrap()
  }

  #[test]
  fn find_next_and_previous_wrap_and_report_positions() {
    // "one" at bytes 0, 8, 16 on line 0 and 27 on line 1.
    let content = b"one two one two one\nsecond one line\n";
    let fx = fixture(content);
    let hit = find(&fx, "one", true, 0, 0, false).unwrap();
    assert_eq!((hit.start_offset, hit.end_offset), (0, 3));
    assert_eq!(hit.start, Pos { line: 0, col: 0 });
    assert_eq!(hit.end, Pos { line: 0, col: 3 });
    // From the end of that hit: the next one.
    let hit = find(&fx, "one", true, 0, 3, false).unwrap();
    assert_eq!(hit.start_offset, 8);
    // From the last hit's end: wraps to the first.
    let hit = find(&fx, "one", true, 1, 10, false).unwrap();
    assert_eq!(hit.start_offset, 0);
    let hit = find(&fx, "one", true, 1, 7, false).unwrap();
    assert_eq!((hit.start.line, hit.start.col), (1, 7));
    // Backward: the nearest hit that ends before the position.
    let hit = find(&fx, "one", true, 1, 0, true).unwrap();
    assert_eq!(hit.start_offset, 16);
    let hit = find(&fx, "one", true, 0, 8, true).unwrap();
    assert_eq!(hit.start_offset, 0);
    // Backward from before the first one wraps to the last.
    let hit = find(&fx, "one", true, 0, 0, true).unwrap();
    assert_eq!((hit.start.line, hit.start.col), (1, 7));
    assert!(find(&fx, "absent", true, 0, 0, false).is_none());
    assert!(find(&fx, "absent", true, 0, 0, true).is_none());
    assert!(find(&fx, "ONE", true, 0, 0, false).is_none());
    assert!(find(&fx, "ONE", false, 0, 0, false).is_some());
  }

  #[test]
  fn a_lone_hit_is_found_again_from_itself() {
    let fx = fixture(b"abc needle def");
    let hit = find(&fx, "needle", true, 0, 10, false).unwrap();
    assert_eq!(hit.start_offset, 4);
    let hit = find(&fx, "needle", true, 0, 4, true).unwrap();
    assert_eq!(hit.start_offset, 4);
  }

  #[test]
  fn find_columns_count_utf16_units_and_skip_the_line_break() {
    // The emoji is 4 bytes and 2 UTF-16 units.
    let fx = fixture("😀a needle\r\nzz needle\r\n".as_bytes());
    let hit = find(&fx, "needle", true, 0, 0, false).unwrap();
    assert_eq!(hit.start, Pos { line: 0, col: 4 });
    assert_eq!(hit.end, Pos { line: 0, col: 10 });
    assert_eq!(hit.start_offset, 6);
    // A column past the end of the line (CodeMirror's line has no \r\n) lands
    // at the end of the line, not inside the break.
    let hit = find(&fx, "needle", true, 0, 999, false).unwrap();
    assert_eq!(hit.start, Pos { line: 1, col: 3 });
    let hit = find(&fx, "needle", true, 1, 3, false).unwrap();
    assert_eq!(hit.start, Pos { line: 1, col: 3 });
    let hit = find(&fx, "needle", true, 1, 4, false).unwrap();
    assert_eq!(hit.start, Pos { line: 0, col: 4 });
  }

  #[test]
  fn find_sees_edits_and_pieces() {
    let fx = fixture(b"line one\nline two\n");
    fx.edit(vec![ed(5, 8, "needle")], true);
    let hit = find(&fx, "needle", true, 0, 0, false).unwrap();
    assert_eq!((hit.start.line, hit.start.col), (0, 5));
  }

  #[test]
  fn an_edit_mid_scan_makes_a_results_search_stale() {
    let mut content = vec![b'.'; 40];
    content.extend_from_slice(b"needle");
    content.extend(vec![b'.'; 40]);
    let fx = fixture(&content);
    let cancel = AtomicBool::new(false);
    let mut hits = Vec::new();
    let mut edited = false;
    let end = search_core(
      &fx.state,
      ID,
      "needle",
      true,
      100,
      &cancel,
      8,
      &mut |h| hits.push(h.offset),
      &mut |chunk| {
        if chunk == 2 && !edited {
          edited = true;
          fx.edit(vec![ed(0, 0, "ZZZZ")], true);
        }
      },
    );
    assert_eq!(end, SearchEnd::Stale);
    assert!(hits.is_empty(), "no hit from the old generation: {hits:?}");
  }

  #[test]
  fn an_edit_mid_scan_restarts_a_find_on_the_new_content() {
    let mut content = vec![b'.'; 40];
    content.extend_from_slice(b"needle");
    content.extend(vec![b'.'; 40]);
    let fx = fixture(&content);
    let mut edited = false;
    let hit = find_core(
      &fx.state,
      ID,
      "needle",
      true,
      0,
      0,
      false,
      8,
      &mut |chunk| {
        if chunk == 2 && !edited {
          edited = true;
          fx.edit(vec![ed(0, 0, "ZZZZ")], true);
        }
      },
    )
    .unwrap()
    .unwrap();
    assert_eq!(
      hit.start_offset, 44,
      "offsets of the new content, not the old"
    );
    assert_eq!(&fx.whole()[44..50], b"needle");
  }

  #[test]
  fn a_find_that_keeps_going_stale_gives_up() {
    let fx = fixture(&[b'.'; 64]);
    let r = find_core(&fx.state, ID, "x", true, 0, 0, false, 8, &mut |chunk| {
      if chunk == 1 {
        fx.edit(vec![ed(0, 0, "y")], true);
      }
    });
    assert_eq!(r.unwrap_err(), "stale");
  }
  // --- replace all -----------------------------------------------------------

  fn big_doc(rows: usize, hit_every: usize) -> Vec<u8> {
    let mut s = String::with_capacity(rows * 24);
    for i in 0..rows {
      if i % hit_every == 0 {
        s.push_str(&format!("row {i:06} tok payload\n"));
      } else {
        s.push_str(&format!("row {i:06} xxx payload\n"));
      }
    }
    s.into_bytes()
  }

  fn within(limit: Duration, what: &str, f: impl FnOnce()) {
    let t = Instant::now();
    f();
    assert!(t.elapsed() < limit, "{what} took {:?}", t.elapsed());
  }

  #[test]
  fn replace_all_of_100k_hits_then_undo_and_redo_are_exact_and_fast() {
    let original = big_doc(100_000, 1);
    let fx = fixture(&original);
    let (replaced, count) = flat_replace(&original, b"tok", b"TOKEN_LONGER", true, "\n");
    assert_eq!(count, 100_000);
    within(Duration::from_secs(10), "replace all", || {
      let out = fx.replace("tok", "TOKEN_LONGER");
      assert_eq!(out.count, 100_000);
      assert_eq!(out.total_bytes, replaced.len() as u64);
      assert_eq!(fx.whole(), replaced);
    });
    fx.with(|s| assert_eq!(s.table.line_count(), 100_001));
    within(Duration::from_secs(10), "undo", || {
      let r = fx.undo();
      assert!(r.reload_only && r.edits.is_empty());
      assert_eq!(r.first_line, 0);
      assert_eq!(fx.whole(), original);
    });
    within(Duration::from_secs(10), "redo", || {
      let r = fx.redo();
      assert!(r.reload_only && r.edits.is_empty());
      assert_eq!(fx.whole(), replaced);
    });
    // Windows read through the layer.
    fx.with(|s| {
      let a = line_offset(&s.table, 77_000).unwrap();
      let b = line_offset(&s.table, 77_010).unwrap();
      assert_eq!(
        s.table.read(a, b).unwrap(),
        replaced[a as usize..b as usize]
      );
    });
  }

  #[test]
  fn memory_after_replace_all_does_not_follow_the_hit_count() {
    let units = |fx: &Fixture| {
      fx.with(|s| {
        assert_eq!(
          s.table.piece_count(),
          1,
          "one piece over the layer, not one per hit"
        );
        assert_eq!(layer_depth(&s.table), 1);
        assert_eq!(s.table.add_len(), 0);
        resident_units(&s.table)
      })
    };
    let few = fixture(&big_doc(100_000, 100));
    let many = fixture(&big_doc(100_000, 1));
    assert_eq!(few.whole().len(), many.whole().len());
    let a = few.replace("tok", "TOK");
    assert_eq!(a.count, 1_000);
    let few_units = units(&few);
    let b = many.replace("tok", "TOK");
    assert_eq!(b.count, 100_000);
    let many_units = units(&many);
    assert!(
      few_units.abs_diff(many_units) <= 2,
      "{few_units} units for 10^3 hits, {many_units} for 10^5"
    );
    // Checkpoints are one per MiB, not one per hit.
    assert!(many_units < 40, "{many_units}");
    // The change list is the part that grows with the hits.
    let size = |fx: &Fixture| fs::metadata(&fx.live_lists()[0]).unwrap().len();
    assert!(size(&many) > 50 * size(&few));
  }

  #[test]
  fn replace_all_is_one_step_and_a_typing_edit_after_it_opens_a_new_group() {
    let fx = fixture(b"a tok b tok\nc\n");
    assert_eq!(fx.replace("tok", "X").count, 2);
    fx.edit(vec![ed(0, 0, "Q")], false);
    fx.with(|s| {
      assert_eq!(
        s.undo_stack.len(),
        2,
        "the edit did not coalesce into the replace-all"
      );
      assert!(matches!(s.undo_stack[0].entry, JournalEntry::Replace(_)));
      assert!(matches!(s.undo_stack[1].entry, JournalEntry::Edits(_)));
    });
    let r = fx.undo();
    assert!(!r.reload_only);
    assert_eq!(fx.whole(), b"a X b X\nc\n");
    let r = fx.undo();
    assert!(r.reload_only);
    assert_eq!(fx.whole(), b"a tok b tok\nc\n");
    assert_eq!(fx.redo().edits.len(), 0);
    assert_eq!(fx.whole(), b"a X b X\nc\n");
    assert_eq!(fx.redo().edits.len(), 1);
    assert_eq!(fx.whole(), b"Qa X b X\nc\n");
  }

  #[test]
  fn replace_all_is_dirty_and_its_undo_and_redo_follow_the_clean_flag() {
    let fx = fixture(b"a tok b tok\nc\n");
    let out = fx.replace("tok", "X");
    assert!(!out.clean);
    assert!(out.generation > 0);
    assert!(fx.undo().clean);
    assert!(!fx.redo().clean);
    fx.save();
    assert!(fx.with(|s| s.clean()));
    assert!(!fx.undo().clean);
    assert!(fx.redo().clean);
    // A replace with no hit leaves the flag and the generation where they were.
    let generation = fx.with(|s| s.generation);
    let none = fx.replace("nothing", "X");
    assert!(none.clean);
    assert_eq!(none.generation, generation);
  }

  #[test]
  fn replace_all_with_no_hits_changes_nothing() {
    let fx = fixture(b"nothing here\n");
    let out = fx.replace("tok", "X");
    assert_eq!((out.count, out.total_bytes), (0, 13));
    fx.with(|s| {
      assert!(s.undo_stack.is_empty());
      assert_eq!(s.generation, 0);
    });
    assert_eq!(fx.change_lists_on_disk(), 0);
    let err = replace_all_core(
      &fx.state,
      &fx.tmp,
      ID,
      "",
      true,
      "x",
      "\n",
      8,
      100,
      &mut |_| {},
    );
    assert_eq!(err.unwrap_err(), "empty-query");
  }

  #[test]
  fn replace_all_then_typing_edits_then_undo_all_restores_the_original() {
    let original = big_doc(2_000, 3);
    let fx = fixture(&original);
    fx.replace("tok", "TOKEN");
    fx.edit(vec![ed(5, 5, "first")], true);
    fx.edit(vec![ed(50, 60, "")], true);
    fx.edit(vec![ed(100, 100, "tok\n")], true);
    for _ in 0..3 {
      assert!(!fx.undo().reload_only);
    }
    let (replaced, _) = flat_replace(&original, b"tok", b"TOKEN", true, "\n");
    assert_eq!(fx.whole(), replaced);
    assert!(fx.undo().reload_only);
    assert_eq!(fx.whole(), original);
  }

  #[test]
  fn a_replace_all_undo_whose_reload_fails_does_not_stack_another_layer() {
    // The layer comes off first; the reload then fails, and the step is spent.
    // A second undo finds nothing to undo instead of covering the table again.
    let original = big_doc(2_000, 3);
    let fx = fixture(&original);
    fx.replace("tok", "TOKEN");
    arm_failure_after_take_back();
    fx.with(|s| {
      assert!(s.undo(None).is_err());
      assert_eq!(layer_depth(&s.table), 0);
      assert!(s.undo_stack.is_empty() && s.redo_stack.is_empty());
      assert_eq!(s.undo(None).unwrap_err(), NOTHING_TO_UNDO);
      assert_eq!(layer_depth(&s.table), 0);
    });
    assert_eq!(fx.whole(), original);
  }

  fn assert_save_roundtrip(fx: &Fixture, original: &[u8]) {
    let (replaced, _) = flat_replace(original, b"tok", b"TOKEN-LONG", true, "\n");
    fx.replace("tok", "TOKEN-LONG");
    assert_eq!(fx.whole(), replaced);
    fx.save();
    assert_eq!(
      fs::read(&fx.path).unwrap(),
      replaced,
      "the saved file is the replaced content"
    );
    assert_eq!(fx.whole(), replaced);
    assert!(fx.live_lists().is_empty(), "a save flattens the layers");
    fx.undo();
    assert_eq!(fx.whole(), original, "undo after a save");
    fx.with(|s| assert_table_is(&s.table, original));
    fx.save();
    assert_eq!(fs::read(&fx.path).unwrap(), original);
    fx.redo();
    assert_eq!(fx.whole(), replaced, "redo after a save");
    fx.with(|s| assert_table_is(&s.table, &replaced));
    fx.save();
    assert_eq!(fs::read(&fx.path).unwrap(), replaced);
    fx.undo();
    assert_eq!(fx.whole(), original);
  }

  #[test]
  fn replace_all_save_undo_redo_by_rename() {
    let original = big_doc(3_000, 2);
    let fx = fixture(&original);
    assert_save_roundtrip(&fx, &original);
  }

  #[test]
  fn replace_all_save_undo_redo_by_pouring_in_place() {
    let original = big_doc(3_000, 2);
    let fx = fixture(&original);
    let other = fx.dir.path().join("other-name.txt");
    fs::hard_link(&fx.path, &other).unwrap();
    assert_eq!(crate::fs_ops::linktest::links(&fx.path), 2);
    assert_save_roundtrip(&fx, &original);
    // The write went into the shared file: both names saw every step.
    assert_eq!(crate::fs_ops::linktest::links(&fx.path), 2);
    assert_eq!(
      fs::read(&other).unwrap(),
      flat_replace(&original, b"tok", b"TOKEN-LONG", true, "\n").0
    );
  }

  #[test]
  fn stacked_replace_alls_undo_to_the_original_and_read_exactly() {
    let original = lcg_content(7, 6_000);
    let fx = fixture(&original);
    let steps: [(&str, &str); 3] = [("tok", "tokentoken"), ("entok", "E\nE"), ("E", "")];
    let mut flats = vec![original.clone()];
    for (q, r) in steps {
      let (next, _) = flat_replace(
        flats.last().unwrap(),
        q.as_bytes(),
        r.as_bytes(),
        true,
        "\n",
      );
      assert_ne!(&next, flats.last().unwrap());
      flats.push(next);
      fx.replace_with(q, true, r, 13, 200);
      fx.with(|s| assert_table_is(&s.table, flats.last().unwrap()));
    }
    fx.with(|s| assert_eq!(layer_depth(&s.table), 3));
    // Window reads through three layers, as the editor makes them.
    fx.with(|s| {
      let lines = s.table.line_count();
      let flat = flats.last().unwrap();
      let starts = line_starts(flat);
      for (a, b) in [(0, 20), (lines / 2, lines / 2 + 30), (lines - 7, lines)] {
        let from = line_offset(&s.table, a).unwrap();
        let to = line_offset(&s.table, b).unwrap();
        assert_eq!(from, starts[a as usize]);
        assert_eq!(
          s.table.read(from, to).unwrap(),
          flat[from as usize..to as usize]
        );
      }
    });
    for want in flats.iter().rev().skip(1) {
      assert!(fx.undo().reload_only);
      fx.with(|s| assert_table_is(&s.table, want));
    }
    for want in flats.iter().skip(1) {
      assert!(fx.redo().reload_only);
      fx.with(|s| assert_table_is(&s.table, want));
    }
    // Undo again after a save puts inverse layers over the saved file.
    fx.save();
    for want in flats.iter().rev().skip(1) {
      fx.undo();
      fx.with(|s| assert_table_is(&s.table, want));
    }
  }

  #[test]
  fn self_overlapping_needles_replace_like_a_flat_replace_at_every_alignment() {
    let docs: [&[u8]; 3] = [
      b"aaaaaaaaaaaaaaaaaaaaaaa bab aaa\naaaa a aa",
      b"abababababab xabababx ababab\nabab abab ab",
      b"aabaabaab aaa aaaa aaaaa b\naa",
    ];
    for content in docs {
      for needle in ["aa", "abab", "aab", "a"] {
        let (want, count) = flat_replace(content, needle.as_bytes(), b"Z", true, "\n");
        for chunk in 1..=content.len() + 2 {
          let fx = fixture(content);
          let out = fx.replace_with(needle, true, "Z", chunk, 1 << 20);
          assert_eq!(out.count, count, "needle {needle} chunk {chunk}");
          assert_eq!(fx.whole(), want, "needle {needle} chunk {chunk}");
          // The results list reports the same hits.
          assert_eq!(
            all_hits(&fixture(content), needle, true, chunk).len() as u64,
            count,
            "needle {needle} chunk {chunk}"
          );
        }
      }
    }
  }

  #[test]
  fn growing_shrinking_and_multiline_replacements_match_a_flat_replace() {
    let long = "0123456789".repeat(7);
    let needles = ["tok", "x", "a\nb", "é"];
    let repls = ["", "T", "tok", long.as_str(), "p\nq\nr", "é\n"];
    for (n, needle) in needles.iter().enumerate() {
      for (r, repl) in repls.iter().enumerate() {
        let original = lcg_content((n * 10 + r) as u64 + 1, 2_500);
        let (replaced, count) =
          flat_replace(&original, needle.as_bytes(), repl.as_bytes(), true, "\n");
        assert!(count > 3, "{needle:?} has few hits");
        let fx = fixture(&original);
        let interval = 100;
        let out = fx.replace_with(needle, true, repl, 7, interval);
        assert_eq!(out.count, count);
        fx.with(|s| {
          assert_table_is(&s.table, &replaced);
          assert_segments_within(&s.table, interval);
        });
        // The inverse layer after a save, over the saved file.
        fx.save();
        fx.undo();
        fx.with(|s| {
          assert_table_is(&s.table, &original);
          assert_eq!(layer_depth(&s.table), 1);
          assert_segments_within(&s.table, interval);
        });
        fx.redo();
        fx.with(|s| {
          assert_table_is(&s.table, &replaced);
          assert_segments_within(&s.table, interval);
        });
        // Three stacked layers on top of that.
        let mut flat = replaced.clone();
        for (q, rr) in [("tok", "TT"), ("o", "oo\n"), ("é", "")] {
          let (next, _) = flat_replace(&flat, q.as_bytes(), rr.as_bytes(), true, "\n");
          fx.replace_with(q, true, rr, 11, interval);
          flat = next;
          fx.with(|s| {
            assert_table_is(&s.table, &flat);
            assert_segments_within(&s.table, interval);
          });
        }
      }
    }
  }

  #[test]
  fn replace_all_is_case_insensitive_when_asked() {
    let fx = fixture(b"Tok tok TOK tOk\n");
    assert_eq!(fx.replace_with("tok", false, "x", 5, 100).count, 4);
    assert_eq!(fx.whole(), b"x x x x\n");
    let fx = fixture(b"Tok tok TOK tOk\n");
    assert_eq!(fx.replace_with("tok", true, "x", 5, 100).count, 1);
    assert_eq!(fx.whole(), b"Tok x TOK tOk\n");
  }
  // --- the change list's life ------------------------------------------------

  #[test]
  fn the_session_index_stays_the_on_disk_files_through_replace_undo_and_redo() {
    let original = big_doc(100_000, 1);
    let fx = fixture(&original);
    let (index, fingerprint, digest) =
      fx.with(|s| (s.index.clone(), s.fingerprint.clone(), s.digest));
    assert!(index.checkpoints.len() >= 3);
    let check = |fx: &Fixture| {
      let (idx, fp, dg) = fx.with(|s| (s.index.clone(), s.fingerprint.clone(), s.digest));
      assert_eq!(idx, index);
      assert_eq!(fp, fingerprint);
      assert_eq!(dg, digest);
      assert_eq!(fingerprint_of(&fx.path).unwrap(), fp);
      // What a restore does with it rebuilds the on-disk content exactly.
      let next_id = AtomicU64::new(50);
      let (_, reopened, result) =
        reopen_session(&next_id, fx.path.clone(), idx, fp, Some(dg)).unwrap();
      assert!(!result.rescanned);
      assert_eq!(
        reopened.table.read(0, reopened.table.len()).unwrap(),
        original
      );
    };
    check(&fx);
    fx.replace("tok", "TOKEN");
    check(&fx);
    fx.undo();
    check(&fx);
    fx.redo();
    check(&fx);
  }

  #[test]
  fn a_change_list_outlives_its_journal_entry_while_a_layer_reads_it() {
    let original = lcg_content(3, 4_000);
    let fx = fixture(&original);
    let (replaced, _) = flat_replace(&original, b"tok", b"TT", true, "\n");
    let token = fx.replace("tok", "TT").token.unwrap();
    let lists = fx.live_lists();
    assert_eq!(lists.len(), 1);
    // More edit groups than the journal keeps push the replace-all out of it.
    for i in 0..=UNDO_LIMIT {
      fx.edit(vec![ed(0, 0, "e")], true);
      assert!(i < 10_000);
    }
    fx.with(|s| {
      assert_eq!(s.undo_stack.len(), UNDO_LIMIT);
      assert!(s
        .undo_stack
        .iter()
        .all(|e| matches!(e.entry, JournalEntry::Edits(_))));
    });
    release_replace_core(&fx.state, ID, token);
    assert!(lists[0].exists(), "the layer still reads it");
    let mut want = vec![b'e'; UNDO_LIMIT + 1];
    want.extend_from_slice(&replaced);
    assert_eq!(fx.whole(), want);
    fx.with(|s| assert_table_is(&s.table, &want));
    fx.save();
    assert!(!lists[0].exists(), "a save flattens it away");
    assert_eq!(fs::read(&fx.path).unwrap(), want);
  }

  #[test]
  fn replace_save_undo_then_a_fresh_edit_keeps_the_file_until_the_next_save_or_close() {
    let original = lcg_content(5, 4_000);
    let fx = fixture(&original);
    let (replaced, _) = flat_replace(&original, b"tok", b"TT", true, "\n");
    let forward = fx.replace("tok", "TT").token.unwrap();
    let first = fx.live_lists()[0].clone();
    fx.save();
    assert!(first.exists(), "the journal entry still refers to it");
    assert!(fx.live_lists().is_empty(), "but no layer reads it any more");
    let back = fx.undo().token.unwrap();
    let lists = fx.live_lists();
    assert_eq!(
      lists.len(),
      1,
      "the inverse layer reads the same change list"
    );
    assert_eq!(lists[0], first.clone());
    assert!(first.exists());
    fx.edit(vec![ed(0, 0, "fresh")], true);
    fx.with(|s| assert!(s.redo_stack.is_empty()));
    let mut want = original.clone();
    want.splice(0..0, b"fresh".iter().copied());
    assert_eq!(fx.whole(), want);
    fx.with(|s| assert_table_is(&s.table, &want));
    assert!(
      first.exists(),
      "the live layer holds it after the redo entry is gone"
    );
    release_replace_core(&fx.state, ID, forward);
    release_replace_core(&fx.state, ID, back);
    fx.save();
    assert!(!first.exists());
    assert_eq!(fs::read(&fx.path).unwrap(), want);
    let _ = replaced;
    // Closing deletes every change list and never the user's file.
    let fx = fixture(&original);
    fx.replace("tok", "TT");
    fx.replace("foo", "FOOO");
    assert_eq!(fx.change_lists_on_disk(), 2);
    close_core(&fx.state, ID);
    assert_eq!(fx.change_lists_on_disk(), 0);
    assert_eq!(fs::read(&fx.path).unwrap(), original);
    assert!(fx.state.sessions.lock().unwrap().is_empty());
  }

  #[test]
  fn a_failed_pass_leaves_the_content_and_no_file_behind() {
    let fx = fixture(&lcg_content(9, 3_000));
    let before = fx.whole();
    let r = replace_all_core(
      &fx.state,
      &fx.tmp,
      ID,
      "tok",
      true,
      "T",
      "\n",
      8,
      100,
      &mut |chunk| {
        if chunk == 3 {
          fx.edit(vec![ed(0, 0, "sneaked in")], true);
        }
      },
    );
    assert!(r.unwrap_err().contains("changed during the pass"));
    assert_eq!(fx.change_lists_on_disk(), 0);
    fx.with(|s| {
      assert!(!s.busy, "the session is released");
      assert!(s.undo_stack.len() == 1);
    });
    let mut want = b"sneaked in".to_vec();
    want.extend_from_slice(&before);
    assert_eq!(fx.whole(), want);
  }
  // --- save and close wait for a running pass ---------------------------------
  /// Run a replace-all of "tok" with the pass paused after its first chunk, run
  /// `other` meanwhile, and say whether `other` had already finished by the time
  /// the pass resumed.
  fn while_a_pass_is_paused<R: Send>(
    fx: &Fixture,
    other: impl FnOnce(&Fixture) -> R + Send,
  ) -> (R, bool) {
    let (paused_tx, paused_rx) = mpsc::channel::<()>();
    let (resume_tx, resume_rx) = mpsc::channel::<()>();
    let finished = AtomicBool::new(false);
    std::thread::scope(|scope| {
      let pass = scope.spawn(move || {
        let mut hook = |chunk: usize| {
          if chunk == 1 {
            paused_tx.send(()).unwrap();
            resume_rx.recv().unwrap();
          }
        };
        replace_all_core(
          &fx.state, &fx.tmp, ID, "tok", true, "TOKEN", "\n", 16, 100, &mut hook,
        )
      });
      paused_rx.recv().unwrap();
      let finished = &finished;
      let waiter = scope.spawn(move || {
        let r = other(fx);
        finished.store(true, Ordering::SeqCst);
        r
      });
      std::thread::sleep(Duration::from_millis(300));
      let early = finished.load(Ordering::SeqCst);
      resume_tx.send(()).unwrap();
      pass.join().unwrap().unwrap();
      (waiter.join().unwrap(), early)
    })
  }

  fn fingerprint_of_session(fx: &Fixture) -> Fingerprint {
    fx.with(|s| s.fingerprint.clone())
  }

  #[test]
  fn a_save_after_set_path_writes_the_new_path_and_leaves_no_file_at_the_old_one() {
    let fx = fixture(b"one\ntwo\n");
    let moved = fx.dir.path().join("renamed.txt");
    fs::rename(&fx.path, &moved).unwrap();
    set_path_core(&fx.state, ID, moved.clone()).unwrap();
    fx.edit(vec![ed(0, 3, "ONE")], true);
    save_core(&fx.state, ID, None, None).unwrap();
    assert_eq!(fs::read(&moved).unwrap(), b"ONE\ntwo\n");
    assert!(!fx.path.exists(), "the old path must not come back");
    assert_eq!(fx.with(|s| s.path.clone()), moved);
  }

  #[test]
  fn the_conflict_check_after_set_path_reads_the_fingerprint_of_the_new_path() {
    let fx = fixture(b"one\ntwo\n");
    let before = fingerprint_of_session(&fx);
    let moved = fx.dir.path().join("renamed.txt");
    fs::rename(&fx.path, &moved).unwrap();
    // Still aimed at the old path, the file looks gone and the save is refused.
    let refused = save_core(&fx.state, ID, Some(before.clone()), None).unwrap_err();
    assert_eq!(refused, FINGERPRINT_MISMATCH);
    set_path_core(&fx.state, ID, moved.clone()).unwrap();
    fx.edit(vec![ed(0, 3, "ONE")], true);
    save_core(&fx.state, ID, Some(before), None).unwrap();
    assert_eq!(fs::read(&moved).unwrap(), b"ONE\ntwo\n");
    assert!(!fx.path.exists());
  }

  #[test]
  fn set_path_on_an_unknown_session_is_refused() {
    let fx = fixture(b"x");
    assert_eq!(
      set_path_core(&fx.state, ID + 1, fx.path.clone()).unwrap_err(),
      UNKNOWN_SESSION
    );
  }

  fn tok_doc() -> Vec<u8> {
    "tok one\ntwo tok\nthree\nfour tok tok\nfive\n"
      .repeat(8)
      .into_bytes()
  }

  #[test]
  fn a_save_waits_for_a_running_pass_by_rename() {
    let original = tok_doc();
    let fx = fixture(&original);
    let (saved, early) = while_a_pass_is_paused(&fx, |fx| save_core(&fx.state, ID, None, None));
    assert!(!early, "the save must wait for the pass");
    saved.unwrap();
    let (replaced, _) = flat_replace(&original, b"tok", b"TOKEN", true, "\n");
    assert_eq!(fs::read(&fx.path).unwrap(), replaced);
    assert_eq!(fx.whole(), replaced);
  }

  #[test]
  fn a_save_waits_for_a_running_pass_by_pouring_in_place() {
    let original = tok_doc();
    let fx = fixture(&original);
    fs::hard_link(&fx.path, fx.dir.path().join("link.txt")).unwrap();
    let (saved, early) = while_a_pass_is_paused(&fx, |fx| save_core(&fx.state, ID, None, None));
    assert!(!early, "the save must wait for the pass");
    saved.unwrap();
    let (replaced, _) = flat_replace(&original, b"tok", b"TOKEN", true, "\n");
    assert_eq!(fs::read(&fx.path).unwrap(), replaced);
    assert_eq!(crate::fs_ops::linktest::links(&fx.path), 2);
    assert_eq!(fx.whole(), replaced);
  }

  #[test]
  fn a_close_waits_for_a_running_pass_and_leaves_no_change_list() {
    let original = tok_doc();
    let fx = fixture(&original);
    let ((), early) = while_a_pass_is_paused(&fx, |fx| close_core(&fx.state, ID));
    assert!(!early, "the close must wait for the pass");
    assert!(fx.state.sessions.lock().unwrap().is_empty());
    assert_eq!(fx.change_lists_on_disk(), 0);
    assert_eq!(
      fs::read(&fx.path).unwrap(),
      original,
      "the user's file is untouched"
    );
  }

  #[test]
  fn read_apply_undo_and_redo_wait_for_a_running_pass() {
    let original = tok_doc();
    let fx = fixture(&original);
    let (_, early) = while_a_pass_is_paused(&fx, |fx| {
      let map = fx.state.lock_idle(ID).unwrap();
      let s = map.get(&ID).unwrap();
      // By the time the session is handed out the replace has been installed.
      assert_eq!(s.undo_stack.len(), 1);
    });
    assert!(!early, "a read must wait for the pass");
  }

  #[test]
  fn the_busy_guard_clears_the_flag_even_when_the_pass_fails() {
    let fx = fixture(&tok_doc());
    let r = replace_all_core(
      &fx.state,
      Path::new("/nonexistent-root-for-test/\0/windowed-tmp"),
      ID,
      "tok",
      true,
      "x",
      "\n",
      8,
      100,
      &mut |_| {},
    );
    assert!(r.is_err());
    fx.with(|s| assert!(!s.busy));
    // A command that waits on idle returns at once.
    assert!(fx.state.lock_idle(ID).is_ok());
    assert_eq!(fx.state.lock_idle(404).err().unwrap(), UNKNOWN_SESSION);
  }
  // --- offsets through a replace-all -------------------------------------------
  /// Reference for `map_offset`: the hits of a leftmost non-overlapping scan,
  /// each as its pre-replace start.
  fn ref_hits(hay: &[u8], needle: &[u8]) -> Vec<u64> {
    let mut hits = Vec::new();
    let mut from = 0usize;
    while let Some(rel) = find_sub(&hay[from..], needle, true) {
      hits.push((from + rel) as u64);
      from += rel + needle.len();
    }
    hits
  }
  /// Where the reference puts `offset` of the pre frame (`forward`) or of the
  /// post frame (not forward).
  fn ref_map(hits: &[u64], n: i64, r: i64, forward: bool, offset: u64) -> u64 {
    let (hit_in, hit_out) = if forward { (n, r) } else { (r, n) };
    let mut moved = 0i64;
    for (i, &p) in hits.iter().enumerate() {
      let start = if forward {
        p as i64
      } else {
        p as i64 + i as i64 * (r - n)
      };
      let o = offset as i64;
      // A hit with no input text (an empty replacement, undone) is a point
      // that an offset on it has passed.
      if o < start || (o == start && hit_in > 0) {
        break;
      }
      if o < start + hit_in {
        return (start + moved + hit_out) as u64;
      }
      moved += hit_out - hit_in;
    }
    (offset as i64 + moved) as u64
  }

  #[test]
  fn map_offset_matches_the_reference_for_every_offset_in_both_directions() {
    let original = lcg_content(11, 3_000);
    for repl in ["T", "TOKEN-LONGER", "", "a\nb", "tok"] {
      let fx = fixture(&original);
      let out = fx.replace_with("tok", true, repl, 13, 70);
      let fwd = out.token.expect("a replace with hits has a token");
      let hits = ref_hits(&original, b"tok");
      assert!(hits.len() > 20);
      let (n, r) = (3i64, repl.len() as i64);
      let pre: Vec<u64> = (0..=original.len() as u64).collect();
      let want: Vec<u64> = pre.iter().map(|&o| ref_map(&hits, n, r, true, o)).collect();
      assert_eq!(
        map_replace_core(&fx.state, ID, fwd, &pre).unwrap(),
        want,
        "forward, replacement {repl:?}"
      );
      let post_len = fx.with(|s| s.table.len());
      let back = fx.undo().token.expect("an undone replace has a token");
      let post: Vec<u64> = (0..=post_len).collect();
      let want: Vec<u64> = post
        .iter()
        .map(|&o| ref_map(&hits, n, r, false, o))
        .collect();
      assert_eq!(
        map_replace_core(&fx.state, ID, back, &post).unwrap(),
        want,
        "inverse, replacement {repl:?}"
      );
      // The redo maps pre to post again with its own token.
      let again = fx.redo().token.unwrap();
      assert_ne!(again, fwd);
      let want: Vec<u64> = pre.iter().map(|&o| ref_map(&hits, n, r, true, o)).collect();
      assert_eq!(map_replace_core(&fx.state, ID, again, &pre).unwrap(), want);
    }
  }

  #[test]
  fn map_offset_places_offsets_before_between_inside_and_after_hits() {
    // "ab tok cd tok ef": hits at 3 and 10, three bytes each.
    let fx = fixture(b"ab tok cd tok ef");
    let token = fx.replace("tok", "LONGER").token.unwrap();
    // Before the first hit, at its start, inside it, at its end, between the
    // hits, inside the second, and after the last one.
    let got = map_replace_core(&fx.state, ID, token, &[0, 3, 4, 5, 6, 8, 13, 14, 16]).unwrap();
    assert_eq!(got, vec![0, 3, 9, 9, 9, 11, 19, 20, 22]);
    assert_eq!(fx.whole(), b"ab LONGER cd LONGER ef");
    // A shorter replacement moves the offsets the other way.
    let fx = fixture(b"ab tok cd tok ef");
    let token = fx.replace("tok", "X").token.unwrap();
    let got = map_replace_core(&fx.state, ID, token, &[3, 4, 6, 10, 12, 16]).unwrap();
    assert_eq!(got, vec![3, 4, 4, 8, 9, 12]);
  }

  #[test]
  fn a_replace_all_without_hits_has_no_token() {
    let fx = fixture(b"nothing here\n");
    assert!(fx.replace("tok", "X").token.is_none());
    fx.with(|s| assert!(s.replace_tokens.is_empty()));
  }

  #[test]
  fn a_token_outlives_the_journal_and_the_layer_until_it_is_released() {
    let fx = fixture(b"a tok b tok\nc\n");
    let forward = fx.replace("tok", "TOKEN").token.unwrap();
    let back = fx.undo().token.unwrap();
    assert_ne!(forward, back);
    // The layer is off the table; the typing edit empties the redo stack.
    fx.edit(vec![ed(0, 0, "ZZ")], true);
    assert!(fx.live_lists().is_empty());
    assert_eq!(
      fx.change_lists_on_disk(),
      1,
      "the tokens still hold the list"
    );
    // The undo's token maps the post frame onto the pre frame, whatever has
    // been typed since: post "a TOKEN b TOKEN" -> pre "a tok b tok".
    let got = map_replace_core(&fx.state, ID, back, &[0, 2, 4, 8, 9, 15]).unwrap();
    assert_eq!(got, vec![0, 2, 5, 6, 7, 11]);
    release_replace_core(&fx.state, ID, forward);
    assert_eq!(
      fx.change_lists_on_disk(),
      1,
      "the other token still holds it"
    );
    release_replace_core(&fx.state, ID, back);
    assert_eq!(fx.change_lists_on_disk(), 0);
    assert_eq!(
      map_replace_core(&fx.state, ID, back, &[0]).unwrap_err(),
      UNKNOWN_TOKEN
    );
    // Releasing a token that is gone, or in a session that is gone, is quiet.
    release_replace_core(&fx.state, ID, back);
    release_replace_core(&fx.state, 404, back);
  }

  #[test]
  fn closing_the_session_drops_its_tokens_and_their_files() {
    let fx = fixture(b"a tok b tok\nc\n");
    fx.replace("tok", "TOKEN");
    fx.undo();
    fx.edit(vec![ed(0, 0, "ZZ")], true);
    assert_eq!(fx.change_lists_on_disk(), 1);
    close_core(&fx.state, ID);
    assert_eq!(fx.change_lists_on_disk(), 0);
    assert_eq!(
      map_replace_core(&fx.state, ID, 1, &[0]).unwrap_err(),
      UNKNOWN_SESSION
    );
  }

  #[test]
  fn offset_line_counts_cr_and_lf_breaks() {
    // Lines by the core's count: "a\n" | "b\r\n" | "c\r" | "d\n" | "e".
    let fx = fixture(b"a\nb\r\nc\rd\ne");
    let at = |o: u64| offset_line_core(&fx.state, ID, o).unwrap();
    assert_eq!(at(0), 0);
    assert_eq!(at(1), 0, "before the first LF");
    assert_eq!(at(2), 1);
    // Inside a CRLF: before the LF, so still on the line of the CR.
    assert_eq!(at(4), 1);
    assert_eq!(at(5), 2);
    assert_eq!(at(6), 2, "before the lone CR");
    // A lone CR is a break: the next byte opens a line.
    assert_eq!(at(7), 3);
    assert_eq!(at(8), 3);
    assert_eq!(at(10), 4);
    // The file end is on the last line; past it is an error.
    let end = fx.whole().len() as u64;
    assert_eq!(at(end), 4);
    assert!(offset_line_core(&fx.state, ID, end + 1).is_err());
    assert_eq!(
      offset_line_core(&fx.state, 404, 0).unwrap_err(),
      UNKNOWN_SESSION
    );
  }
  #[test]
  fn pos_to_offset_stops_before_a_lone_cr() {
    // Lines: "ab\r" | "cd\r\n" | "ef\r" | "".
    let fx = fixture(b"ab\rcd\r\nef\r");
    fx.with(|s| {
      let at = |line: u64, col: u64| pos_to_offset(&s.table, line, col).unwrap();
      assert_eq!(at(0, 0), 0);
      assert_eq!(at(0, 2), 2);
      assert_eq!(at(0, 99), 2, "a column past the end stops before the CR");
      assert_eq!(at(1, 99), 5);
      assert_eq!(at(2, 1), 8);
      assert_eq!(at(2, 99), 9);
      assert_eq!(at(3, 0), 10, "the empty line after a final CR");
      assert_eq!(at(9, 0), 10, "a line past the end is the last line");
      let pos = offset_to_pos(&s.table, 3).unwrap();
      assert_eq!((pos.line, pos.col), (1, 0));
    });
  }
  /// The end position of `flat` by the line rule, written out directly.
  fn rule_end_pos(flat: &[u8]) -> (u64, u64) {
    let mut line = 0u64;
    let mut start = 0usize;
    for i in 0..flat.len() {
      if flat[i] == b'\n' || (flat[i] == b'\r' && flat.get(i + 1) != Some(&b'\n')) {
        line += 1;
        start = i + 1;
      }
    }
    let col = String::from_utf8(flat[start..].to_vec())
      .unwrap()
      .encode_utf16()
      .count() as u64;
    (line, col)
  }
  #[test]
  fn end_pos_is_the_last_line_and_its_length_for_every_break_style() {
    let cases: &[(&[u8], u64, u64)] = &[
      (b"", 0, 0),
      (b"a", 0, 1),
      (b"abc\n", 1, 0),
      (b"abc\r\n", 1, 0),
      (b"abc\r", 1, 0),
      (b"\r", 1, 0),
      (b"\r\n", 1, 0),
      (b"ab\rcd", 1, 2),
      (b"a\r\nbc", 1, 2),
      (b"a\r\nb\r\n\r", 3, 0),
      (b"a\n\n\nxyz", 3, 3),
      ("é".as_bytes(), 0, 1),
      ("日本語\nあ日".as_bytes(), 1, 2),
      ("a😀b".as_bytes(), 0, 4),
      ("😀\r😀😀".as_bytes(), 1, 4),
    ];
    for &(flat, line, col) in cases {
      assert_eq!(rule_end_pos(flat), (line, col), "{flat:?}");
      let fx = fixture(flat);
      fx.with(|s| {
        for chunk in [1usize, 2, 3, 4, 5, 7, 4096] {
          let pos = end_pos(&s.table, chunk).unwrap();
          assert_eq!((pos.line, pos.col), (line, col), "{flat:?} chunk {chunk}");
          assert_eq!(
            pos_to_offset(&s.table, pos.line, pos.col).unwrap(),
            flat.len() as u64,
            "{flat:?} chunk {chunk}"
          );
        }
      });
      assert_eq!(
        end_pos_core(&fx.state, ID).map(|p| (p.line, p.col)),
        Ok((line, col))
      );
    }
  }
  #[test]
  fn end_pos_follows_edits_that_join_or_split_breaks() {
    let fx = fixture(b"ab\ncd");
    let check = |flat: &[u8]| {
      let want = rule_end_pos(flat);
      fx.with(|s| {
        let pos = end_pos(&s.table, 3).unwrap();
        assert_eq!((pos.line, pos.col), want, "{flat:?}");
        assert_eq!(
          pos_to_offset(&s.table, pos.line, pos.col).unwrap(),
          flat.len() as u64
        );
      });
    };
    // A CR typed before the LF joins into one CRLF break.
    fx.edit(vec![ed(2, 2, "\r")], true);
    assert_eq!(fx.whole(), b"ab\r\ncd");
    check(b"ab\r\ncd");
    assert_eq!(rule_end_pos(b"ab\r\ncd"), (1, 2));
    // A CR at the very end is a break of its own.
    fx.edit(vec![ed(6, 6, "\r")], true);
    assert_eq!(fx.whole(), b"ab\r\ncd\r");
    check(b"ab\r\ncd\r");
    assert_eq!(rule_end_pos(b"ab\r\ncd\r"), (2, 0));
  }
  #[test]
  fn end_pos_of_an_unknown_session_is_an_error() {
    let fx = fixture(b"a");
    assert_eq!(end_pos_core(&fx.state, 404).unwrap_err(), UNKNOWN_SESSION);
  }
  /// Runs `last_line_col` over `flat`, returning the column and every read.
  fn spy_last_line_col(flat: &[u8], chunk: usize) -> (u64, Vec<(u64, u64)>) {
    let mut reads = Vec::new();
    let col = last_line_col(flat.len() as u64, chunk, &mut |start, end| {
      reads.push((start, end));
      Ok(flat[start as usize..end as usize].to_vec())
    })
    .unwrap();
    (col, reads)
  }
  #[test]
  fn a_long_last_line_is_read_in_chunks_never_whole() {
    let mut flat = b"head\n".to_vec();
    flat.extend(std::iter::repeat_n(b'a', 1000));
    let (col, reads) = spy_last_line_col(&flat, 64);
    assert_eq!(col, 1000);
    assert!(reads.iter().all(|&(a, b)| b - a <= 64), "{reads:?}");
    // The line is 1000 bytes: at least ceil(1000 / 64) reads, and the scan
    // stops at the break instead of going on through the earlier lines.
    assert!(reads.len() >= 16, "{reads:?}");
    assert!(reads.len() <= 17, "{reads:?}");
    assert_eq!(reads.last().map(|r| r.0), Some(0));
    // One line over the whole text.
    let one = vec![b'b'; 1000];
    let (col, reads) = spy_last_line_col(&one, 100);
    assert_eq!(col, 1000);
    assert_eq!(reads.len(), 10);
    assert!(reads.iter().all(|&(a, b)| b - a <= 100));
  }
  #[test]
  fn a_short_last_line_does_not_read_the_text_before_it() {
    let mut flat = vec![b'a'; 1000];
    flat.extend_from_slice(b"\nbc");
    let (col, reads) = spy_last_line_col(&flat, 64);
    assert_eq!(col, 2);
    assert_eq!(reads.len(), 1);
  }
  #[test]
  fn chunk_edges_inside_characters_and_between_cr_and_lf_do_not_change_the_column() {
    let text = "x\r\n😀é日\r\n".repeat(3) + "é😀日a";
    let flat = text.as_bytes();
    let want = rule_end_pos(flat);
    for chunk in 1..=12 {
      let (col, _) = spy_last_line_col(flat, chunk);
      assert_eq!(col, want.1, "chunk {chunk}");
    }
    // A CR whose LF is the first byte of the next chunk is no marker.
    let flat = b"ab\r\ncd";
    for chunk in 1..=4 {
      assert_eq!(spy_last_line_col(flat, chunk).0, 2, "chunk {chunk}");
    }
    // A lone CR last in its chunk, followed by a byte that is not LF, is one.
    let flat = b"ab\rcd";
    for chunk in 1..=4 {
      assert_eq!(spy_last_line_col(flat, chunk).0, 2, "chunk {chunk}");
    }
    // A final CR with nothing after it is a break: the last line is empty.
    for chunk in 1..=4 {
      assert_eq!(spy_last_line_col(b"abc\r", chunk).0, 0, "chunk {chunk}");
    }
  }
  // --- The line rule: `\n`, and `\r` not followed by `\n` ----------------------
  /// Line starts of `flat` by the line rule, written out directly.
  fn rule_line_starts(flat: &[u8]) -> Vec<u64> {
    let mut starts = vec![0u64];
    for i in 0..flat.len() {
      if flat[i] == b'\n' || (flat[i] == b'\r' && flat.get(i + 1) != Some(&b'\n')) {
        starts.push(i as u64 + 1);
      }
    }
    starts
  }

  fn assert_table_by_rule(table: &Table, flat: &[u8]) {
    assert_table_matches(table, flat, &rule_line_starts(flat));
  }
  /// Every line start and the line of every offset, exhaustively.
  fn assert_every_line_and_offset(table: &Table, flat: &[u8], what: &str) {
    let starts = rule_line_starts(flat);
    let lines = if flat.is_empty() {
      0
    } else {
      starts.len() as u64
    };
    assert_eq!(table.line_count(), lines, "{what}: line_count of {flat:?}");
    for line in 0..lines {
      let got = table
        .line_to_offset(line)
        .unwrap_or_else(|e| panic!("{what}: line_to_offset({line}) of {flat:?}: {e}"));
      assert_eq!(
        got, starts[line as usize],
        "{what}: line_to_offset({line}) of {flat:?}"
      );
    }
    for off in 0..=flat.len() as u64 {
      let got = table
        .offset_to_line(off)
        .unwrap_or_else(|e| panic!("{what}: offset_to_line({off}) of {flat:?}: {e}"));
      assert_eq!(
        got,
        starts.partition_point(|&s| s <= off) as u64 - 1,
        "{what}: offset_to_line({off}) of {flat:?}"
      );
    }
    assert_table_by_rule(table, flat);
  }
  /// Line and UTF-16 column of `off` in `flat`.
  fn rule_pos(flat: &[u8], off: u64) -> Pos {
    let starts = rule_line_starts(flat);
    let line = starts.partition_point(|&s| s <= off) as u64 - 1;
    let text = String::from_utf8_lossy(&flat[starts[line as usize] as usize..off as usize]);
    Pos {
      line,
      col: text.encode_utf16().count() as u64,
    }
  }
  /// Offset of `line` / `col` in `flat`; a column past the text lands at its
  /// end, before the line's break.
  fn rule_offset(flat: &[u8], line: u64, col: u64) -> u64 {
    let starts = rule_line_starts(flat);
    let line = (line as usize).min(starts.len() - 1);
    let start = starts[line] as usize;
    let end = starts.get(line + 1).map_or(flat.len(), |&e| e as usize);
    let mut text = &flat[start..end];
    if text.ends_with(b"\n") {
      text = &text[..text.len() - 1];
    }
    if text.ends_with(b"\r") {
      text = &text[..text.len() - 1];
    }
    let text = std::str::from_utf8(text).unwrap();
    let mut units = 0u64;
    for (i, ch) in text.char_indices() {
      if units >= col {
        return (start + i) as u64;
      }
      units += ch.len_utf16() as u64;
    }
    (start + text.len()) as u64
  }

  fn rule_scan_inputs() -> Vec<Vec<u8>> {
    let mut inputs: Vec<Vec<u8>> = [
      &b"abcd\rxyzabc"[..],
      b"abcd\r\nyzabc",
      b"abcdefghi\rxy",
      b"abcdefghi\r\ny",
      b"abcde\rfg",
      b"abcd\r",
      b"abcde\r",
      b"\r",
      b"\r\r\r\r\r\r\r\r\r\r\r\r",
      b"\r\n\r\n\r\n\r\n\r\n\r\n",
      b"\n",
      b"",
    ]
    .iter()
    .map(|input| input.to_vec())
    .collect();
    let tokens: [&[u8]; 4] = [b"a", "é".as_bytes(), b"\r", b"\n"];
    for seed in 1..=80u64 {
      let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
      let mut input = Vec::new();
      for _ in 0..(seed % 25) {
        state = state
          .wrapping_mul(6364136223846793005)
          .wrapping_add(1442695040888963407);
        input.extend_from_slice(tokens[((state >> 33) % 4) as usize]);
      }
      inputs.push(input);
    }
    inputs
  }

  #[test]
  fn the_scan_follows_the_line_rule_for_any_read_size() {
    for input in rule_scan_inputs() {
      let starts = rule_line_starts(&input);
      let mut want = vec![(0u64, 0u64)];
      let mut at = 5u64;
      while at < input.len() as u64 {
        want.push((at, starts.partition_point(|&s| s <= at) as u64 - 1));
        at += 5;
      }
      for buf in [1usize, 2, 3, 4096] {
        let (bytes, checkpoints, total) =
          scan_reader_at(Cursor::new(input.as_slice()), buf, 5).unwrap();
        assert_eq!(bytes, input.len() as u64, "{input:?} / {buf}");
        assert_eq!(total, starts.len() as u64 - 1, "total of {input:?} / {buf}");
        assert_eq!(checkpoints, want, "checkpoints of {input:?} / {buf}");
        let table = PieceTable::new(OriginalIndex::new(
          input.as_slice(),
          bytes,
          total,
          checkpoints,
        ));
        let lines = if input.is_empty() {
          0
        } else {
          starts.len() as u64
        };
        assert_eq!(table.line_count(), lines, "{input:?} / {buf}");
        for line in 0..lines {
          assert_eq!(
            table.line_to_offset(line).unwrap(),
            starts[line as usize],
            "line {line} of {input:?} / {buf}"
          );
        }
      }
    }
  }

  const CR_TEXTS: [&str; 5] = [
    "a\r\nb",
    "a\r\nb\rc\nd\r\n\re\r",
    "\r\r\n\n\r",
    "é\rè\r\n\r\néa\r",
    "xa\rb\r\nxa\r\nx\r",
  ];
  const CR_NEEDLES: [&str; 11] = [
    "\nb", "a\r", "\r", "\r\n", "b\r", "\n", "c\n", "\rc", "\r\r", "x", "a\r\nb",
  ];
  /// Non-overlapping hits from `find_sub`, as offsets.
  fn flat_hit_offsets(flat: &[u8], needle: &[u8]) -> Vec<u64> {
    let mut out = Vec::new();
    let mut from = 0usize;
    while let Some(rel) = find_sub(&flat[from..], needle, true) {
      out.push((from + rel) as u64);
      from += rel + needle.len();
    }
    out
  }

  #[test]
  fn search_lines_and_columns_follow_the_line_rule() {
    for text in CR_TEXTS {
      let flat = text.as_bytes();
      let fx = fixture(flat);
      for needle in CR_NEEDLES {
        let want: Vec<(u64, u64, u64)> = flat_hit_offsets(flat, needle.as_bytes())
          .into_iter()
          .map(|off| {
            let pos = rule_pos(flat, off);
            (off, pos.line, pos.col)
          })
          .collect();
        for chunk in [1usize, 2, 3, 7, SCAN_CHUNK] {
          let got: Vec<(u64, u64, u64)> = all_hits_with_cols(&fx, needle, true, chunk)
            .into_iter()
            .map(|(off, line, col, _)| (off, line, col))
            .collect();
          assert_eq!(got, want, "{text:?} / {needle:?} / chunk {chunk}");
        }
      }
    }
  }

  #[test]
  fn a_hit_inside_a_crlf_sits_on_the_line_of_its_cr() {
    let fx = fixture(b"a\r\nb");
    // "\nb" starts between the CR and the LF: line 0, one past the line's text.
    assert_eq!(
      all_hits_with_cols(&fx, "\nb", true, SCAN_CHUNK)
        .into_iter()
        .map(|(off, line, col, _)| (off, line, col))
        .collect::<Vec<_>>(),
      vec![(2, 0, 2)]
    );
    let find = |q: &str, line: u64, col: u64, backward: bool| {
      find_core(
        &fx.state,
        ID,
        q,
        true,
        line,
        col,
        backward,
        SCAN_CHUNK,
        &mut |_| {},
      )
      .unwrap()
      .unwrap()
    };
    let forward = find("\nb", 0, 0, false);
    assert_eq!(forward.start, Pos { line: 0, col: 2 });
    assert_eq!(forward.end, Pos { line: 1, col: 1 });
    let backward = find("\nb", 1, 1, true);
    assert_eq!(backward.start, Pos { line: 0, col: 2 });
    assert_eq!(backward.end, Pos { line: 1, col: 1 });
    // "a\r" ends between the CR and the LF.
    let forward = find("a\r", 0, 0, false);
    assert_eq!(forward.start, Pos { line: 0, col: 0 });
    assert_eq!(forward.end, Pos { line: 0, col: 2 });
    let backward = find("a\r", 1, 1, true);
    assert_eq!(backward.start, Pos { line: 0, col: 0 });
    assert_eq!(backward.end, Pos { line: 0, col: 2 });
    let listed = all_hits_with_cols(&fx, "a\r", true, SCAN_CHUNK);
    assert_eq!(
      listed.iter().map(|h| (h.1, h.2)).collect::<Vec<_>>(),
      vec![(0, 0)]
    );
  }

  #[test]
  fn find_positions_follow_the_line_rule_in_both_directions() {
    for text in CR_TEXTS {
      let flat = text.as_bytes();
      let fx = fixture(flat);
      for needle in CR_NEEDLES {
        let m = needle.len() as u64;
        let all: Vec<u64> = (0..flat.len().saturating_sub(needle.len() - 1))
          .filter(|&s| &flat[s..s + needle.len()] == needle.as_bytes())
          .map(|s| s as u64)
          .collect();
        let listed = all_hits_with_cols(&fx, needle, true, SCAN_CHUNK);
        for chunk in [2usize, SCAN_CHUNK] {
          for from in 0..=flat.len() {
            if std::str::from_utf8(&flat[..from]).is_err() {
              continue;
            }
            let pos = rule_pos(flat, from as u64);
            let from_off = rule_offset(flat, pos.line, pos.col);
            for backward in [false, true] {
              let want = if backward {
                all
                  .iter()
                  .rev()
                  .find(|&&s| s + m <= from_off)
                  .or_else(|| all.last())
              } else {
                all.iter().find(|&&s| s >= from_off).or_else(|| all.first())
              };
              let got = find_core(
                &fx.state,
                ID,
                needle,
                true,
                pos.line,
                pos.col,
                backward,
                chunk,
                &mut |_| {},
              )
              .unwrap();
              let label = format!("{text:?} / {needle:?} / from {from} / back {backward}");
              assert_eq!(
                got.as_ref().map(|h| h.start_offset),
                want.copied(),
                "{label}"
              );
              if let Some(hit) = got {
                assert_eq!(hit.start, rule_pos(flat, hit.start_offset), "{label}");
                assert_eq!(hit.end, rule_pos(flat, hit.end_offset), "{label}");
              }
            }
          }
        }
        // The first find and the first listed hit are one place.
        if let Some(first) = listed.first() {
          let hit = find_core(
            &fx.state,
            ID,
            needle,
            true,
            0,
            0,
            false,
            SCAN_CHUNK,
            &mut |_| {},
          )
          .unwrap()
          .unwrap();
          assert_eq!(hit.start_offset, first.0);
          assert_eq!(
            hit.start,
            Pos {
              line: first.1,
              col: first.2
            }
          );
        }
      }
    }
  }
  /// Replace `q` by `r` over `content` and walk a path that builds an inverse
  /// layer, comparing the table with a flat recomputation after every step:
  /// replace-all, save, undo, redo; or replace-all, typing, undo of the typing,
  /// undo, redo. The offsets the replace-all and its undo map equal the model's.
  fn check_replace_path(
    content: &[u8],
    q: &str,
    r: &str,
    insert_sep: &str,
    interval: u64,
    chunk: usize,
    typing: bool,
  ) {
    check_replace_path_with(content, q, r, insert_sep, interval, chunk, typing, &|_| {});
  }
  /// `check_replace_path`, with `more` run on the table after every step that
  /// leaves a replace layer on top.
  #[allow(clippy::too_many_arguments)]
  fn check_replace_path_with(
    content: &[u8],
    q: &str,
    r: &str,
    insert_sep: &str,
    interval: u64,
    chunk: usize,
    typing: bool,
    more: &dyn Fn(&Table),
  ) {
    use crate::replace_layer::top_layer_dir;
    let model = replace_model(content, q.as_bytes(), r.as_bytes(), true, insert_sep);
    let post = model.post.clone();
    let hits = model.hits.len() as u64;
    let label = format!("{content:?} / {q:?} -> {r:?} / {insert_sep:?} / interval {interval}");
    let check = |fx: &Fixture, what: &str, flat: &[u8], dir: Option<Dir>| {
      fx.with(|s| {
        if dir.is_some() {
          assert_eq!(top_layer_dir(&s.table), dir, "{what}: {label}");
          more(&s.table);
        }
        assert_every_line_and_offset(&s.table, flat, &format!("{what}: {label}"));
      });
    };
    let fx = fixture(content);
    let out = fx.replace_with_sep(q, true, r, insert_sep, chunk, interval);
    assert_eq!(out.count, hits, "{label}");
    if hits == 0 {
      return;
    }
    let lines = if post.is_empty() {
      0
    } else {
      rule_line_starts(&post).len() as u64
    };
    assert_eq!(out.total_lines, lines, "total_lines: {label}");
    check(&fx, "forward", &post, Some(Dir::Forward));
    let (forward, inverse) = model.maps(content.len(), q.len(), r.len());
    let pre: Vec<u64> = (0..=content.len() as u64).collect();
    let token = out.token.expect("a replace with hits has a token");
    assert_eq!(
      map_replace_core(&fx.state, ID, token, &pre).unwrap(),
      forward,
      "offsets forward: {label}"
    );
    let check_back = |back: UndoResult| {
      let token = back.token.expect("an undone replace has a token");
      let post_offsets: Vec<u64> = (0..=post.len() as u64).collect();
      assert_eq!(
        map_replace_core(&fx.state, ID, token, &post_offsets).unwrap(),
        inverse,
        "offsets back: {label}"
      );
    };
    if !typing {
      fx.save();
      check(&fx, "saved", &post, None);
      check_back(fx.undo());
      check(&fx, "inverse after save", content, Some(Dir::Inverse));
      fx.redo();
      check(&fx, "forward again", &post, Some(Dir::Forward));
      return;
    }
    // Typing inside the content splits its piece, so the undo that follows
    // cannot just take the layer off.
    let text = std::str::from_utf8(&post).unwrap();
    let mut at = post.len() / 2;
    while !text.is_char_boundary(at) {
      at += 1;
    }
    if at == 0 || at >= post.len() {
      return;
    }
    fx.edit(vec![ed(at as u64, at as u64, "Z")], true);
    let mut typed = post.clone();
    typed.insert(at, b'Z');
    check(&fx, "typed", &typed, None);
    fx.undo();
    check(&fx, "typing undone", &post, None);
    check_back(fx.undo());
    check(&fx, "inverse after typing", content, Some(Dir::Inverse));
    fx.redo();
    check(&fx, "forward after redo", &post, Some(Dir::Forward));
  }

  const BOUNDARY_CASES: [(&[u8], &str, &str, u64); 11] = [
    // Pre frame: a lone CR, then a CRLF cut, just before a checkpoint.
    (b"abc\rdefghij", "hi", "Z", 4),
    (b"abc\r\ndefghij", "hi", "Z", 4),
    (b"abcdefg\rhijk", "jk", "Z", 4),
    (b"abcdefg\r\nhijk", "jk", "Z", 4),
    // Post frame: a replacement ending in CR, then a gap that starts without
    // and with an LF, the checkpoint between them.
    (b"xx ABy.........", "AB", "q\r", 5),
    (b"xx AB\nzzzzzzzz", "AB", "q\r", 5),
    (b"xx ABy.........", "AB", "q\r\n", 5),
    // Empty replacements after a gap that ends in a lone CR: checkpoints
    // pile up at one post offset; then a byte that is no LF, an LF, the end.
    (b"a\rXYXYXYXYXYbcd", "XY", "", 3),
    (b"a\rXYXYXYXYXY\nbcd", "XY", "", 3),
    (b"a\rXYXYXYXYXY", "XY", "", 3),
    (b"a\rXYXYXYXYXY\rbcd", "XY", "", 3),
  ];

  fn check_boundary_cases(typing: bool) {
    for insert_sep in ["\n", "\r\n"] {
      for (content, q, r, interval) in BOUNDARY_CASES {
        for chunk in [2usize, SCAN_CHUNK] {
          check_replace_path(content, q, r, insert_sep, interval, chunk, typing);
        }
      }
    }
  }

  fn check_random_replaces(typing: bool) {
    let tokens = ["a", "b", "x", "\r", "\n", "é", "ab", "\r\n", "xa\r"];
    let needles = ["x", "\r", "\n", "\r\n", "a\r", "\nb", "b", "xa\r"];
    let repls = ["", "\r", "\n", "\r\n", "q\r", "\rq", "zz", "\r\r"];
    for seed in 1..=8u64 {
      let mut state = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
      let mut next = || {
        state = state
          .wrapping_mul(6364136223846793005)
          .wrapping_add(1442695040888963407);
        state >> 33
      };
      let mut content = String::new();
      while content.len() < 60 {
        content.push_str(tokens[(next() % tokens.len() as u64) as usize]);
      }
      for _ in 0..20 {
        let q = needles[(next() % needles.len() as u64) as usize];
        let r = repls[(next() % repls.len() as u64) as usize];
        let interval = [3u64, 5, 8][(next() % 3) as usize];
        for insert_sep in ["\n", "\r\n"] {
          check_replace_path(content.as_bytes(), q, r, insert_sep, interval, 7, typing);
        }
      }
    }
  }

  #[test]
  fn replace_all_checkpoints_follow_the_line_rule_at_chosen_boundaries_after_a_save() {
    check_boundary_cases(false);
  }

  #[test]
  fn replace_all_checkpoints_follow_the_line_rule_at_chosen_boundaries_after_typing() {
    check_boundary_cases(true);
  }

  #[test]
  fn replace_all_follows_the_line_rule_over_random_texts_after_a_save() {
    check_random_replaces(false);
  }

  #[test]
  fn replace_all_follows_the_line_rule_over_random_texts_after_typing() {
    check_random_replaces(true);
  }
  /// Every content over {a, x, CR, LF} of length 0 to 5.
  fn short_contents() -> Vec<Vec<u8>> {
    let alphabet = *b"ax\r\n";
    let mut all: Vec<Vec<u8>> = vec![Vec::new()];
    let mut from = 0;
    for _ in 0..5 {
      let to = all.len();
      for i in from..to {
        for &b in &alphabet {
          let mut next = all[i].clone();
          next.push(b);
          all.push(next);
        }
      }
      from = to;
    }
    all
  }

  #[test]
  fn replace_all_rewrites_every_junction_over_every_short_content() {
    let started = Instant::now();
    let needles = ["x", "xx", "\r", "\n", "\r\n", "x\r", "\nx"];
    let repls = ["", "y", "\n", "\r", "\r\n", "\rq", "q\r"];
    let contents = short_contents();
    assert_eq!(contents.len(), 1365);
    let mut junctions = 0;
    for (c, content) in contents.iter().enumerate() {
      for insert_sep in ["\n", "\r\n"] {
        for k in 0..3 {
          let pair = (3 * c + k) % 49;
          let (q, r) = (needles[pair / 7], repls[pair % 7]);
          let interval = [1u64, 2, 3][(c + k) % 3];
          let chunk = [1usize, 2, 3, 7][(c + k) % 4];
          let typing = (c + k) % 2 == 1;
          check_replace_path(content, q, r, insert_sep, interval, chunk, typing);
          junctions +=
            replace_model(content, q.as_bytes(), r.as_bytes(), true, insert_sep).junctions;
        }
      }
    }
    assert!(junctions > 20, "{junctions} junctions");
    let took = started.elapsed();
    eprintln!("enumeration took {took:?}");
  }
  /// Named shapes: content, needle, replacement.
  const JUNCTION_SHAPES: [(&[u8], &str, &str); 15] = [
    // A run of kept CRs that hits split: the inverse read meets it in more than
    // one gap.
    (b"a\rx\rx\nb", "x", ""),
    (b"\r\rxx\r\rx\n", "x", ""),
    (b"q\rx\rx\rx\r\n", "x", ""),
    (b"\rx\n", "x", ""),
    (b"\rxx\n", "x", ""),
    (b"\r\rx\n", "x", ""),
    (b"a\r\r\rxx\n", "x", ""),
    (b"\rx", "x", ""),
    (b"\rxa", "x", ""),
    (b"x\rx\n", "x", ""),
    (b"\rx\nx\n", "x", ""),
    // A CR that is half of a CRLF is not a kept CR.
    (b"a\r\nx", "x", "y"),
    (b"\r\nb", "\n", "\n"),
    // The replacement starts with the LF.
    (b"\rxq\n", "x", "\nq"),
    // A CR of the replacement before an LF of the text is not rewritten.
    (b"x\n", "x", "q\r"),
  ];

  #[test]
  fn replace_all_rewrites_the_named_junction_shapes_at_every_interval_and_chunk() {
    for (content, q, r) in JUNCTION_SHAPES {
      for interval in 1..=3u64 {
        for chunk in [1usize, 2, 3, 7] {
          for insert_sep in ["\n", "\r\n"] {
            for typing in [false, true] {
              check_replace_path(content, q, r, insert_sep, interval, chunk, typing);
            }
          }
        }
      }
    }
  }

  #[test]
  fn the_named_shapes_rewrite_what_the_rule_says() {
    let rewritten = |content: &[u8], q: &str, r: &str, sep: &str| {
      replace_model(content, q.as_bytes(), r.as_bytes(), true, sep).post
    };
    assert_eq!(rewritten(b"\rx\n", "x", "", "\n"), b"\n\n");
    assert_eq!(rewritten(b"\rx\n", "x", "", "\r\n"), b"\r\n\n");
    assert_eq!(rewritten(b"a\r\r\rxx\n", "x", "", "\n"), b"a\n\n\n\n");
    assert_eq!(rewritten(b"a\r\r\rxx\n", "x", "", "\r\n"), b"a\r\r\r\n\n");
    assert_eq!(rewritten(b"\rx", "x", "", "\n"), b"\r");
    assert_eq!(rewritten(b"\rxq\n", "x", "\nq", "\r\n"), b"\r\n\nqq\n");
    assert_eq!(rewritten(b"a\r\nx", "x", "y", "\n"), b"a\r\ny");
    assert_eq!(rewritten(b"x\n", "x", "q\r", "\n"), b"q\r\n");
    // The LF of a CRLF replaced by an LF leaves the pair as it was.
    assert_eq!(rewritten(b"\r\nb", "\n", "\n", "\n"), b"\r\nb");
  }
  /// The checkpoints of the table's index count the breaks of `flat` before
  /// their offset, by the line rule.
  fn assert_checkpoint_counts(table: &Table, flat: &[u8]) {
    use crate::line_rule::BreakCounter;
    let mut counter = BreakCounter::new();
    let mut fed = 0usize;
    for &(off, nl) in table.index_checkpoints() {
      let off = off as usize;
      counter.feed(&flat[fed..off]);
      fed = off;
      let want = if off == flat.len() {
        counter.finish()
      } else {
        counter.count_before_next(flat[off])
      };
      assert_eq!(nl, want, "checkpoint at {off}");
    }
  }
  /// The change list behind `token`.
  fn list_of(fx: &Fixture, token: u64) -> Arc<ChangeList> {
    fx.with(|s| s.replace_tokens.get(&token).unwrap().0.clone())
  }
  /// Samples of the table against `flat`: length, line count, bytes, a spread
  /// of line starts, reads that start inside a run and every checkpoint.
  fn assert_big_table_is(table: &Table, flat: &[u8]) {
    assert_eq!(table.len(), flat.len() as u64);
    assert_eq!(table.read(0, table.len()).unwrap(), flat, "bytes");
    let starts = rule_line_starts(flat);
    assert_eq!(table.line_count(), starts.len() as u64, "line_count");
    for line in [
      0,
      1,
      2,
      starts.len() / 2,
      starts.len() - 2,
      starts.len() - 1,
    ] {
      assert_eq!(
        table.line_to_offset(line as u64).unwrap(),
        starts[line],
        "line {line}"
      );
    }
    for off in [1usize, flat.len() / 3, flat.len() / 2 + 1, flat.len() - 5] {
      assert_eq!(
        table.read(off as u64, off as u64 + 4).unwrap(),
        flat[off..off + 4]
      );
    }
    assert_checkpoint_counts(table, flat);
  }
  /// A run of `run` CRs, then 3 * 512 + 1 drop-outs (more than three batches of
  /// hit records), then an LF.
  fn long_run_content(run: usize) -> Vec<u8> {
    let mut content = vec![b'\r'; run];
    content.extend(std::iter::repeat_n(b'X', 3 * 512 + 1));
    content.push(b'\n');
    content
  }

  #[test]
  fn a_run_of_a_million_cr_is_rewritten_by_one_record_for_lf() {
    let content = long_run_content(1_000_000);
    let model = replace_model(&content, b"X", b"", true, "\n");
    assert_eq!(model.junctions, 1);
    assert!(model.post.iter().all(|&b| b == b'\n'));
    let fx = fixture(&content);
    let out = fx.replace_with_sep("X", true, "", "\n", SCAN_CHUNK, 700);
    let token = out.token.unwrap();
    let list = list_of(&fx, token);
    assert_eq!(list.run_count(), 1, "one record for the whole run");
    assert_eq!(out.total_lines, 1_000_002);
    fx.with(|s| assert_big_table_is(&s.table, &model.post));
    fx.save();
    fx.undo();
    fx.with(|s| assert_big_table_is(&s.table, &content));
    fx.redo();
    fx.with(|s| assert_big_table_is(&s.table, &model.post));
  }

  #[test]
  fn a_run_of_a_million_cr_gets_one_inserted_byte_on_the_last_hit_for_crlf() {
    let content = long_run_content(1_000_000);
    let model = replace_model(&content, b"X", b"", true, "\r\n");
    assert_eq!(model.junctions, 1);
    let fx = fixture(&content);
    let out = fx.replace_with_sep("X", true, "", "\r\n", SCAN_CHUNK, 700);
    let list = list_of(&fx, out.token.unwrap());
    assert_eq!(list.run_count(), 0);
    assert!(!list.runs_path().exists(), "no run list without a run");
    assert_eq!(list.hit_record(0), (1_000_000, 0, false));
    let last = list.hits() - 1;
    assert_eq!(last, 3 * 512);
    assert_eq!(list.hit_record(last), (1_000_000 + last, 0, true));
    fx.with(|s| assert_big_table_is(&s.table, &model.post));
    fx.save();
    fx.undo();
    fx.with(|s| assert_big_table_is(&s.table, &content));
    fx.redo();
    fx.with(|s| assert_big_table_is(&s.table, &model.post));
  }

  #[test]
  fn a_hundred_thousand_junctions_write_a_hundred_thousand_records_or_inserted_bytes() {
    let content = b"\rX\n".repeat(100_000);
    for insert_sep in ["\n", "\r\n"] {
      let model = replace_model(&content, b"X", b"", true, insert_sep);
      assert_eq!(model.junctions, 100_000);
      let fx = fixture(&content);
      let out = fx.replace_with_sep("X", true, "", insert_sep, SCAN_CHUNK, 1000);
      let list = list_of(&fx, out.token.unwrap());
      if insert_sep == "\n" {
        assert_eq!(list.run_count(), 100_000);
        assert_eq!(list.hit_record(99_999).1, 0);
      } else {
        assert_eq!(list.run_count(), 0);
        assert_eq!(list.hit_record(99_999), (299_998, 99_999, true));
        assert_eq!(list.hit_record(7), (3 * 7 + 1, 7, true));
      }
      fx.with(|s| assert_big_table_is(&s.table, &model.post));
      fx.save();
      fx.undo();
      fx.with(|s| assert_big_table_is(&s.table, &content));
      fx.redo();
      fx.with(|s| assert_big_table_is(&s.table, &model.post));
    }
  }

  #[test]
  fn what_a_pass_holds_does_not_follow_the_run_or_the_junction_count() {
    // Resident units of the stacked table (no checkpoint but the first, so the
    // checkpoint count is the same) and the pass's own state before it ends.
    let units = |content: &[u8], insert_sep: &str| -> (usize, usize) {
      let fx = fixture(content);
      fx.replace_with_sep("X", true, "", insert_sep, SCAN_CHUNK, 100_000_000);
      let table = fx.with(|s| resident_units(&s.table));
      let dir = tempdir().unwrap();
      let mut b = Builder::create(dir.path(), b"X", b"", 100_000_000, insert_sep).unwrap();
      for piece in content.split_inclusive(|&c| c == b'X') {
        match piece.split_last() {
          Some((b'X', gap)) => {
            b.gap(gap);
            b.hit(b"X").unwrap();
          }
          _ => b.gap(piece),
        }
      }
      (table, b.state_units())
    };
    for insert_sep in ["\n", "\r\n"] {
      assert_eq!(
        units(&long_run_content(10), insert_sep),
        units(&long_run_content(1_000_000), insert_sep),
        "a run of 10 and of a million, {insert_sep:?}"
      );
      assert_eq!(
        units(&b"\rX\n".repeat(10), insert_sep),
        units(&b"\rX\n".repeat(100_000), insert_sep),
        "10 and 100000 junctions, {insert_sep:?}"
      );
    }
  }

  #[test]
  fn checkpoints_keep_their_spacing_while_a_kept_cr_waits_through_many_hits() {
    // A kept CR, 16 drop-outs (many intervals of pre bytes with no post byte),
    // then an LF, another byte or the end.
    for tail in [&b"\n"[..], b"b", b""] {
      let mut content = b"a\r".to_vec();
      content.extend(b"XY".repeat(16));
      content.extend(tail);
      for insert_sep in ["\n", "\r\n"] {
        for typing in [false, true] {
          check_replace_path_with(&content, "XY", "", insert_sep, 3, 7, typing, &|table| {
            assert_segments_within(table, 3);
          });
        }
      }
    }
  }

  #[test]
  fn an_inserted_byte_belongs_to_one_hit_and_the_offsets_follow_it() {
    // "\rxx\n": both x are dropped, so the CR meets the LF; CRLF gives
    // "\r\n\n" with the inserted byte on the last x.
    let fx = fixture(b"\rxx\n");
    let token = fx
      .replace_with_sep("x", true, "", "\r\n", SCAN_CHUNK, CHECKPOINT_INTERVAL)
      .token
      .unwrap();
    assert_eq!(fx.whole(), b"\r\n\n");
    assert_eq!(
      map_replace_core(&fx.state, ID, token, &[0, 1, 2, 3, 4]).unwrap(),
      vec![0, 1, 1, 2, 3]
    );
    let back = fx.undo().token.unwrap();
    assert_eq!(fx.whole(), b"\rxx\n");
    assert_eq!(
      map_replace_core(&fx.state, ID, back, &[0, 1, 2, 3]).unwrap(),
      vec![0, 2, 3, 4]
    );
    // The same for LF: no byte is inserted, the offsets only follow the hits.
    let fx = fixture(b"\rxx\n");
    let token = fx.replace("x", "").token.unwrap();
    assert_eq!(fx.whole(), b"\n\n");
    assert_eq!(
      map_replace_core(&fx.state, ID, token, &[0, 1, 2, 3, 4]).unwrap(),
      vec![0, 1, 1, 1, 2]
    );
  }
  // --- Reads through replace layers --------------------------------------------
  /// Every `[a, b)` read of `table` equals `flat`; for a long `flat`, the ranges
  /// between a spread of offsets, among them the ends.
  fn assert_reads_match(table: &Table, flat: &[u8], what: &str) {
    assert_eq!(table.len(), flat.len() as u64, "{what}: length");
    let n = flat.len() as u64;
    let picks: Vec<u64> = if n <= 64 {
      (0..=n).collect()
    } else {
      let mut picks = vec![0, 1, 2, 3, n / 3, n / 2, n - 3, n - 2, n - 1, n];
      picks.sort_unstable();
      picks.dedup();
      picks
    };
    for &a in &picks {
      for &b in picks.iter().filter(|&&b| b >= a) {
        assert_eq!(
          table.read(a, b).unwrap(),
          &flat[a as usize..b as usize],
          "{what}: read [{a}, {b})"
        );
      }
    }
  }
  /// The table under a replace layer reads like the model's bytes: the post
  /// bytes under a forward layer, the original under an inverse one.
  fn assert_layer_reads_match(table: &Table, content: &[u8], q: &str, r: &str, insert_sep: &str) {
    let model = replace_model(content, q.as_bytes(), r.as_bytes(), true, insert_sep);
    let flat: &[u8] = match replace_layer::top_layer_dir(table) {
      Some(Dir::Forward) => &model.post,
      Some(Dir::Inverse) => content,
      None => panic!("no layer on top"),
    };
    assert_reads_match(
      table,
      flat,
      &format!("{content:?} / {q:?} -> {r:?} / {insert_sep:?}"),
    );
  }

  #[test]
  fn a_read_through_a_layer_equals_the_flat_model_for_the_named_shapes() {
    for (content, q, r) in JUNCTION_SHAPES {
      for interval in 1..=3u64 {
        for insert_sep in ["\n", "\r\n"] {
          check_replace_path_with(content, q, r, insert_sep, interval, 7, false, &|table| {
            assert_layer_reads_match(table, content, q, r, insert_sep);
          });
        }
      }
    }
  }

  #[test]
  fn a_read_through_a_layer_equals_the_flat_model_for_random_small_cases() {
    let tokens: [&str; 7] = ["a", "x", "\r", "\n", "xx", "\r\n", "\r\r"];
    let needles = ["x", "xx", "\r", "\n", "\r\n"];
    let repls = ["", "y", "\n", "\r", "\r\n", "\nq"];
    let mut state = 11u64;
    let mut next = || {
      state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
      state >> 33
    };
    for _ in 0..200 {
      let mut content = String::new();
      let target = 8 + (next() % 33) as usize;
      while content.len() < target {
        content.push_str(tokens[(next() % tokens.len() as u64) as usize]);
      }
      let q = needles[(next() % needles.len() as u64) as usize];
      let r = repls[(next() % repls.len() as u64) as usize];
      let interval = 1 + next() % 3;
      for insert_sep in ["\n", "\r\n"] {
        check_replace_path_with(
          content.as_bytes(),
          q,
          r,
          insert_sep,
          interval,
          7,
          false,
          &|table| assert_layer_reads_match(table, content.as_bytes(), q, r, insert_sep),
        );
      }
    }
  }

  #[test]
  fn a_read_through_a_layer_that_drops_a_wide_span_reads_gap_by_gap() {
    // 200,000 dropped hits between two gaps: far wider than twice the text the
    // read takes from the table below plus the slack.
    let mut content = b"a\r".to_vec();
    content.extend(std::iter::repeat_n(b'x', 200_000));
    content.extend_from_slice(b"\nb");
    for insert_sep in ["\n", "\r\n"] {
      for interval in [4096, CHECKPOINT_INTERVAL] {
        let fx = fixture(&content);
        fx.replace_with_sep("x", true, "", insert_sep, SCAN_CHUNK, interval);
        let check = || {
          fx.with(|s| assert_layer_reads_match(&s.table, &content, "x", "", insert_sep));
        };
        check();
        fx.save();
        fx.undo();
        check();
        fx.redo();
        check();
      }
    }
  }

  #[test]
  fn a_failed_read_leaves_the_caller_buffer_as_it_was() {
    let fx = fixture(b"head\nqq tail\n");
    fx.replace("qq", "");
    let layer_len = fx.with(|s| s.table.len());
    fx.with(|s| {
      let mut out = b"keep".to_vec();
      // Past the end of a layer.
      assert!(s
        .table
        .source()
        .read_into(0, layer_len as usize + 1, &mut out)
        .is_err());
      assert_eq!(out, b"keep");
      // Past the end of a piece table.
      assert!(s
        .table
        .read_into(0, layer_len as usize + 1, &mut out)
        .is_err());
      assert_eq!(out, b"keep");
    });
    // The file under the layer is cut short: the failure comes from the bottom
    // of the stack, after the layer began to fill the buffer.
    File::options()
      .write(true)
      .open(&fx.path)
      .unwrap()
      .set_len(3)
      .unwrap();
    fx.with(|s| {
      let mut out = b"keep".to_vec();
      assert!(s
        .table
        .source()
        .read_into(0, layer_len as usize, &mut out)
        .is_err());
      assert_eq!(out, b"keep");
      assert!(s.table.read_into(0, layer_len as usize, &mut out).is_err());
      assert_eq!(out, b"keep");
      assert!(s.table.read(0, layer_len).is_err());
    });
    // A file source: past the end, and a short file.
    let file = File::open(&fx.path).unwrap();
    let mut out = b"keep".to_vec();
    assert!(file.read_into(0, 4, &mut out).is_err());
    assert_eq!(out, b"keep");
    assert!(file.read_into(1, 2, &mut out).is_ok());
    assert_eq!(out, b"keepea");
  }
  // --- Memory of reads through replace layers ----------------------------------
  const MIB: i64 = 1 << 20;
  /// `size` bytes of `unit` repeated.
  fn repeated(unit: &[u8], size: usize) -> Vec<u8> {
    unit
      .iter()
      .cycle()
      .take(size / unit.len() * unit.len())
      .copied()
      .collect()
  }
  /// A table over the file `path`, with a checkpoint every `CHECKPOINT_INTERVAL`.
  fn file_table(path: &Path) -> Table {
    build_table(path).unwrap().0
  }
  /// The change list of replacing every `needle` in `content` by nothing.
  fn drop_all(dir: &Path, content: &[u8], needle: &[u8], insert_sep: &str) -> Arc<ChangeList> {
    let mut builder = Builder::create(dir, needle, b"", CHECKPOINT_INTERVAL, insert_sep).unwrap();
    let (mut at, mut start) = (0, 0);
    while at + needle.len() <= content.len() {
      if &content[at..at + needle.len()] == needle {
        builder.gap(&content[start..at]);
        builder.hit(&content[at..at + needle.len()]).unwrap();
        at += needle.len();
        start = at;
      } else {
        at += 1;
      }
    }
    builder.gap(&content[start..]);
    Arc::new(builder.finish(content.len() as u64).unwrap())
  }

  fn whole_bytes(table: &Table) -> Vec<u8> {
    let mut bytes = Vec::new();
    table.write_all(&mut bytes, SCAN_BUF).unwrap();
    bytes
  }
  /// What `write_all` of a table cost, run twice in a row.
  struct Cost {
    /// Peak live bytes above the level before the first run.
    run1: i64,
    /// The same for the second run.
    run2: i64,
    /// Allocations of 64 KiB or more in the second run.
    big2: usize,
    /// Change-list reads and `Layer::read_into` calls of the second run.
    list_reads: u64,
    layer_reads: u64,
  }

  fn write_all_twice(table: &Table) -> Cost {
    use crate::test_alloc as alloc;
    let mut sink = std::io::sink();
    let before = alloc::live();
    alloc::reset_peak();
    table.write_all(&mut sink, SCAN_BUF).unwrap();
    let run1 = alloc::peak() - before;
    let before = alloc::live();
    alloc::reset_peak();
    alloc::reset_big();
    replace_layer::reset_read_counts();
    table.write_all(&mut sink, SCAN_BUF).unwrap();
    let (list_reads, layer_reads) = replace_layer::read_counts();
    Cost {
      run1,
      run2: alloc::peak() - before,
      big2: alloc::big(),
      list_reads,
      layer_reads,
    }
  }
  /// The R1 bounds of one case.
  fn assert_cost(name: &str, table: &Table) -> Cost {
    let cost = write_all_twice(table);
    eprintln!(
      "{name}: run1 {:.3} MiB, run2 {:.3} MiB, run2 big allocs {}, change-list reads {} in {} layer reads",
      cost.run1 as f64 / MIB as f64,
      cost.run2 as f64 / MIB as f64,
      cost.big2,
      cost.list_reads,
      cost.layer_reads
    );
    assert!(
      cost.run2 <= SCAN_BUF as i64 + 64 * 1024,
      "{name}: run 2 peak {}",
      cost.run2
    );
    assert_eq!(
      cost.big2, 1,
      "{name}: allocations of 64 KiB or more in run 2"
    );
    assert!(cost.run1 <= 8 * MIB, "{name}: run 1 peak {}", cost.run1);
    let bound = replace_layer::sequential_read_bound(table) + 64 * cost.layer_reads;
    assert!(
      cost.list_reads <= bound,
      "{name}: {} change-list reads, bound {bound}",
      cost.list_reads
    );
    cost
  }
  /// A 4 MiB file of `unit` with every `qq` dropped: the cost of `write_all` of
  /// (a) the forward table, (b) an inverse layer over the saved bytes, (c) a
  /// forward layer over (b). Every layer is new, so its first read is cold.
  fn costs_of(name: &str, unit: &[u8], insert_sep: &str) -> [Cost; 3] {
    let dir = tempdir().unwrap();
    let path = dir.path().join("m.txt");
    let content = repeated(unit, 4 << 20);
    fs::write(&path, &content).unwrap();
    let list = drop_all(dir.path(), &content, b"qq", insert_sep);
    let forward = replace_layer::stack(1, Dir::Forward, file_table(&path), list.clone());
    let a = assert_cost(&format!("{name} (a) forward"), &forward);
    let saved = dir.path().join("s.txt");
    fs::write(&saved, whole_bytes(&forward)).unwrap();
    let inverse = replace_layer::stack(2, Dir::Inverse, file_table(&saved), list.clone());
    let b = assert_cost(&format!("{name} (b) inverse after save"), &inverse);
    let redo = replace_layer::stack(3, Dir::Forward, inverse, list);
    let c = assert_cost(&format!("{name} (c) redo over inverse"), &redo);
    [a, b, c]
  }

  #[test]
  fn writing_a_table_over_replace_layers_holds_a_few_buffers() {
    let sparse_unit = [vec![b'x'; 61], b"qq\n".to_vec()].concat();
    let sparse = costs_of("sparse", &sparse_unit, "\n");
    for (name, unit, insert_sep) in [
      ("dense", b"aqq\n".as_slice(), "\n"),
      ("junction LF", b"\rqq\n".as_slice(), "\n"),
      ("junction CRLF", b"\rqq\n".as_slice(), "\r\n"),
    ] {
      let costs = costs_of(name, unit, insert_sep);
      for step in 0..3 {
        assert!(
          costs[step].run1 <= sparse[step].run1 + MIB,
          "{name} step {step}: run 1 peak {} against sparse {}",
          costs[step].run1,
          sparse[step].run1
        );
      }
    }
  }

  #[test]
  fn writing_two_stacked_forward_layers_holds_a_few_buffers() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("m.txt");
    let content = repeated(b"aqq\n", 4 << 20);
    fs::write(&path, &content).unwrap();
    let first = replace_layer::stack(
      1,
      Dir::Forward,
      file_table(&path),
      drop_all(dir.path(), &content, b"qq", "\n"),
    );
    let once = whole_bytes(&first);
    let second = replace_layer::stack(
      2,
      Dir::Forward,
      first,
      drop_all(dir.path(), &once, b"a", "\n"),
    );
    let cost = write_all_twice(&second);
    eprintln!(
      "forward over forward: run2 {:.3} MiB",
      cost.run2 as f64 / MIB as f64
    );
    assert!(cost.run2 <= 6 * MIB, "run 2 peak {}", cost.run2);
  }

  #[test]
  fn one_read_of_a_whole_layer_keeps_nothing_afterwards() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("m.txt");
    let sparse_unit = [vec![b'x'; 61], b"qq\n".to_vec()].concat();
    let content = repeated(&sparse_unit, 4 << 20);
    fs::write(&path, &content).unwrap();
    let forward = replace_layer::stack(
      1,
      Dir::Forward,
      file_table(&path),
      drop_all(dir.path(), &content, b"qq", "\n"),
    );
    let before = crate::test_alloc::live();
    let whole = forward.read(0, forward.len()).unwrap();
    assert_eq!(whole.len() as u64, forward.len());
    drop(whole);
    let kept = crate::test_alloc::live() - before;
    eprintln!("retained after one whole read: {kept} bytes");
    assert!(kept <= 256 * 1024, "{kept} bytes kept");
  }
}
/// Junction rewrites: a lone `\r` that an edit would join to a `\n` is rewritten in
/// the same batch, and an LF rewrite also takes the run of `\r` before it.
#[cfg(test)]
mod junction_tests {
  use super::*;
  use tempfile::{tempdir, TempDir};
  /// A session over `content` whose index has a checkpoint every `interval`.
  fn open_at(dir: &TempDir, content: &[u8], interval: u64) -> Session {
    let path = dir.path().join("junction.txt");
    fs::write(&path, content).unwrap();
    let (total, checkpoints, newlines) =
      scan_reader_at(File::open(&path).unwrap(), 4096, interval).unwrap();
    let index = OriginalIndex::new(
      Src::File(File::open(&path).unwrap()),
      total,
      newlines,
      checkpoints.clone(),
    );
    let checkpoint_index = CheckpointIndex {
      checkpoints,
      total_newlines: newlines,
      line_rule: LINE_RULE,
    };
    Session::new(
      PieceTable::new(index),
      path.clone(),
      fingerprint_of(&path).unwrap(),
      checkpoint_index,
      0,
    )
  }
  /// One edit of a batch: `(start, end, text, rewrite)`; a rewrite carries
  /// `keep_start` and `cascade`.
  type Item<'a> = (u64, u64, &'a str, bool);
  fn batch(items: &[Item]) -> Vec<Edit> {
    items
      .iter()
      .map(|&(start, end, text, rewrite)| Edit {
        start,
        end,
        text: text.to_string(),
        keep_start: rewrite,
        cascade: rewrite,
      })
      .collect()
  }
  /// The document after `items`, written out directly: edits in descending
  /// `(start, end)` order, then every LF rewrite turns the `\r` bytes before it
  /// into `\n`. The rewrite bytes are tracked by tag, not by arithmetic.
  fn flat(content: &[u8], items: &[Item]) -> Vec<u8> {
    let mut bytes: Vec<(u8, bool)> = content.iter().map(|&b| (b, false)).collect();
    let mut ordered = items.to_vec();
    ordered.sort_by_key(|i| std::cmp::Reverse((i.0, i.1)));
    for (start, end, text, rewrite) in ordered {
      bytes.splice(
        start as usize..end as usize,
        text.bytes().map(|b| (b, rewrite)),
      );
    }
    for i in 0..bytes.len() {
      if bytes[i].1 && bytes[i].0 == b'\n' && !(i > 0 && bytes[i - 1] == (b'\r', true)) {
        let mut from = i;
        while from > 0 && bytes[from - 1].0 == b'\r' {
          from -= 1;
        }
        for byte in &mut bytes[from..i] {
          byte.0 = b'\n';
        }
      }
    }
    bytes.into_iter().map(|(b, _)| b).collect()
  }

  fn rule_starts(c: &[u8]) -> Vec<u64> {
    let mut starts = vec![0u64];
    for i in 0..c.len() {
      if c[i] == b'\n' || (c[i] == b'\r' && c.get(i + 1) != Some(&b'\n')) {
        starts.push(i as u64 + 1);
      }
    }
    starts
  }
  /// The session's bytes and line structure equal `flat`. `full` checks every
  /// line start, else the count and a few lines.
  fn assert_is(s: &Session, flat: &[u8], full: bool, what: &str) {
    assert_eq!(s.table.len(), flat.len() as u64, "{what}: length");
    if flat.len() <= 4096 {
      assert_eq!(
        s.table.read(0, s.table.len()).unwrap(),
        flat,
        "{what}: bytes"
      );
    }
    let starts = rule_starts(flat);
    let lines = if flat.is_empty() {
      0
    } else {
      starts.len() as u64
    };
    assert_eq!(s.table.line_count(), lines, "{what}: line count");
    let picks: Vec<u64> = if full {
      (0..lines).collect()
    } else {
      [0, lines / 3, lines / 2, lines.saturating_sub(1)]
        .into_iter()
        .filter(|&l| l < lines)
        .collect()
    };
    for line in picks {
      assert_eq!(
        s.table.line_to_offset(line).unwrap(),
        starts[line as usize],
        "{what}: start of line {line}"
      );
    }
  }
  /// Apply `items`, undo, redo: each state equals the flat model.
  fn round_trip(content: &[u8], items: &[Item], interval: u64, full: bool, what: &str) {
    let dir = tempdir().unwrap();
    let mut s = open_at(&dir, content, interval);
    let after = flat(content, items);
    s.apply(batch(items), true, None).unwrap();
    assert_is(&s, &after, full, &format!("{what}: apply"));
    s.undo(None).unwrap();
    assert_is(&s, content, full, &format!("{what}: undo"));
    s.redo(None).unwrap();
    assert_is(&s, &after, full, &format!("{what}: redo"));
    s.undo(None).unwrap();
    assert_is(&s, content, full, &format!("{what}: undo again"));
  }

  #[test]
  fn a_window_knows_its_neighbours() {
    let dir = tempdir().unwrap();
    // Lines: `a\r`, `b\r\n`, `\n`, `c\n`, and a last one holding `d`.
    let s = open_at(&dir, b"a\rb\r\n\nc\nd", 4);
    let read = |from: u64, to: u64| {
      let w =
        read_window_result(&s.table, from, to, &WindowRequest::default(), SCAN_CHUNK).unwrap();
      (w.start_offset, w.end_offset, w.prev_lone_cr, w.next_is_lf)
    };
    // The start of the file has nothing before it; the end has nothing after.
    assert_eq!(read(0, 1), (0, 2, false, false));
    assert_eq!(read(0, 5), (0, 9, false, false));
    // After the lone `\r`, and before the `\n` of the empty line that follows.
    assert_eq!(read(1, 2), (2, 5, true, true));
    // After a CRLF (the byte before is its `\n`), and before other bytes.
    assert_eq!(read(2, 3), (5, 6, false, false));
    assert_eq!(read(3, 5), (6, 9, false, false));
    let s = open_at(&dir, b"a\n\nb\r", 4);
    let w = read_window_result(&s.table, 0, 1, &WindowRequest::default(), SCAN_CHUNK).unwrap();
    assert!(w.next_is_lf && !w.prev_lone_cr);
    // A file ending in a lone `\r`: the last window has nothing after it.
    let w = read_window_result(&s.table, 2, 3, &WindowRequest::default(), SCAN_CHUNK).unwrap();
    assert_eq!((w.start_offset, w.end_offset), (3, 5));
    assert!(!w.next_is_lf && !w.prev_lone_cr);
  }

  #[test]
  fn an_enter_after_a_lone_cr_is_rewritten_and_undone() {
    // `x\ry`: Enter at the start of `y` inserts `\n`, which would join the `\r`.
    let items: &[Item] = &[(2, 2, "\n", false), (1, 2, "\n", true)];
    round_trip(b"x\ry", items, 3, true, "LF");
    // The same step in the journal: the undo edit puts the `\r` back and keeps
    // its start anchored.
    let dir = tempdir().unwrap();
    let mut s = open_at(&dir, b"x\ry", 3);
    s.apply(batch(items), true, None).unwrap();
    let undone = s.undo(None).unwrap();
    assert_eq!(
      serde_json::to_value(&undone.edits).unwrap(),
      serde_json::json!([
        { "start": 2, "end": 3, "text": "", "keep_start": false, "fill": null },
        { "start": 1, "end": 2, "text": "\r", "keep_start": true, "fill": null },
      ])
    );
    let redone = s.redo(None).unwrap();
    assert_eq!(
      serde_json::to_value(&redone.edits).unwrap(),
      serde_json::json!([
        { "start": 1, "end": 2, "text": "\n", "keep_start": true, "fill": null },
        { "start": 2, "end": 2, "text": "\n", "keep_start": false, "fill": null },
      ])
    );
  }

  #[test]
  fn deleting_between_a_lone_cr_and_an_lf_keeps_both_lines() {
    // `x\rmid\nt`: deleting `mid` would join the `\r` to the `\n`.
    for (sep, expected) in [("\n", &b"x\n\nt"[..]), ("\r\n", b"x\r\n\nt")] {
      let items: &[Item] = &[(2, 5, "", false), (1, 2, sep, true)];
      assert_eq!(flat(b"x\rmid\nt", items), expected);
      round_trip(b"x\rmid\nt", items, 3, true, sep);
    }
  }

  #[test]
  fn a_cascade_takes_the_whole_run_of_cr() {
    // Runs of 1, 2, 3, 1000, across checkpoints, at the start of the file.
    for run in [1usize, 2, 3, 1000] {
      for lead in [&b""[..], b"x", b"head\nxx"] {
        let mut content = lead.to_vec();
        content.extend(std::iter::repeat_n(b'\r', run));
        content.extend_from_slice(b"tail\nend");
        let last = (lead.len() + run - 1) as u64;
        let at = last + 1;
        // Enter at the start of `tail`: the run's last `\r` would join it.
        let enter: &[Item] = &[(at, at, "\n", false), (last, at, "\n", true)];
        let after = flat(&content, enter);
        let n = after.iter().filter(|&&b| b == b'\n').count();
        assert!(n > run, "the model turned the run into LF");
        round_trip(
          &content,
          enter,
          7,
          run <= 3,
          &format!("enter, run {run}, lead {lead:?}"),
        );
        // The same run, with the `tail` line deleted down to its LF.
        let del: &[Item] = &[(at, at + 4, "", false), (last, at, "\n", true)];
        round_trip(
          &content,
          del,
          7,
          run <= 3,
          &format!("delete, run {run}, lead {lead:?}"),
        );
      }
    }
    // A file of nothing but `\r`, and the CR-only example from the plan.
    round_trip(
      b"x\r\r",
      &[(3, 3, "\n", false), (2, 3, "\n", true)],
      4,
      true,
      "x CR CR",
    );
    assert_eq!(
      flat(b"x\r\r", &[(3, 3, "\n", false), (2, 3, "\n", true)]),
      b"x\n\n\n"
    );
    round_trip(
      b"\r\r\r\ra",
      &[(4, 4, "\n", false), (3, 4, "\n", true)],
      2,
      true,
      "CR only",
    );
  }

  #[test]
  fn a_crlf_rewrite_does_not_cascade() {
    // `x\r\r` then a deleted line: only the last `\r` becomes `\r\n`.
    let content = b"x\r\rmid\nt";
    let items: &[Item] = &[(3, 6, "", false), (2, 3, "\r\n", true)];
    assert_eq!(flat(content, items), b"x\r\r\n\nt");
    round_trip(content, items, 3, true, "CRLF run");
  }

  #[test]
  fn a_drag_move_deleting_inside_a_run_is_handled_like_any_other_edit() {
    // `a` + three `\r` + `b`: one `\r` of the run deleted, an LF inserted after
    // the run, all in one batch.
    let content = b"a\r\r\rb";
    let items: &[Item] = &[(4, 4, "\n", false), (2, 3, "", false), (3, 4, "\n", true)];
    assert_eq!(flat(content, items), b"a\n\n\nb");
    round_trip(content, items, 3, true, "drag move");
  }

  #[test]
  fn an_insertion_and_a_rewrite_at_one_start_land_in_the_right_order() {
    // The text goes before the rewritten byte; the deletion after it makes the
    // junction (the tie rule: batches order by start and end).
    for (sep, expected) in [("\n", &b"xb\n\nt"[..]), ("\r\n", b"xb\r\n\nt")] {
      let content = b"x\rk\nt";
      let items: &[Item] = &[(1, 1, "b", false), (2, 3, "", false), (1, 2, sep, true)];
      assert_eq!(flat(content, items), expected);
      round_trip(content, items, 3, true, sep);
    }
  }

  #[test]
  fn a_rewrite_over_something_else_rejects_the_batch() {
    let dir = tempdir().unwrap();
    let mut s = open_at(&dir, b"x\ny\r", 3);
    for bad in [
      vec![(1u64, 2u64, "\n", true)],
      vec![(0, 1, "\n", true)],
      vec![(2, 3, "\n", true), (0, 0, "q", false)],
      vec![(3, 4, "ab", true)],
      vec![(2, 4, "\n", true)],
    ] {
      let items: Vec<Item> = bad.iter().map(|&(a, b, t, r)| (a, b, t, r)).collect();
      let before = s.table.len();
      assert!(s.apply(batch(&items), true, None).is_err(), "{items:?}");
      assert_eq!(s.table.len(), before, "the document is untouched");
      assert!(s.undo_stack.is_empty());
    }
  }

  #[test]
  fn an_edit_comes_over_json_with_or_without_the_rewrite_flags() {
    let plain: Edit = serde_json::from_str(r#"{"start":1,"end":2,"text":"a"}"#).unwrap();
    assert!(!plain.keep_start && !plain.cascade);
    let rewrite: Edit =
      serde_json::from_str(r#"{"start":1,"end":2,"text":"\n","keep_start":true,"cascade":true}"#)
        .unwrap();
    assert!(rewrite.keep_start && rewrite.cascade);
    // The rewrite as the frontend sends it, applied over a run of three `\r`;
    // the undo and the redo come back as literal JSON, the run as a `fill`.
    let dir = tempdir().unwrap();
    let mut s = open_at(&dir, b"x\r\r\ry", 3);
    let edits: Vec<Edit> = serde_json::from_str(
      r#"[{"start":4,"end":4,"text":"\n"},
          {"start":3,"end":4,"text":"\n","keep_start":true,"cascade":true}]"#,
    )
    .unwrap();
    s.apply(edits, true, None).unwrap();
    assert_eq!(s.table.read(0, s.table.len()).unwrap(), b"x\n\n\n\ny");
    let undone = s.undo(None).unwrap();
    assert_eq!(
      serde_json::to_string(&undone.edits).unwrap(),
      concat!(
        r#"[{"start":1,"end":3,"text":"","keep_start":false,"fill":"\r"},"#,
        r#"{"start":4,"end":5,"text":"","keep_start":false,"fill":null},"#,
        r#"{"start":3,"end":4,"text":"\r","keep_start":true,"fill":null}]"#
      )
    );
    assert_eq!(s.table.read(0, s.table.len()).unwrap(), b"x\r\r\ry");
    let redone = s.redo(None).unwrap();
    assert_eq!(
      serde_json::to_string(&redone.edits).unwrap(),
      concat!(
        r#"[{"start":3,"end":4,"text":"\n","keep_start":true,"fill":null},"#,
        r#"{"start":4,"end":4,"text":"\n","keep_start":false,"fill":null},"#,
        r#"{"start":1,"end":3,"text":"","keep_start":false,"fill":"\n"}]"#
      )
    );
    assert_eq!(s.table.read(0, s.table.len()).unwrap(), b"x\n\n\n\ny");
  }

  #[test]
  fn the_journal_and_the_table_do_not_grow_with_the_run() {
    // The same step over a run of 10 and of a million `\r`: the typed bytes
    // are all the add buffer gains, and the journal holds no text of the run.
    let mut grown = Vec::new();
    for run in [10usize, 1_000_000] {
      let mut content = b"h\n".to_vec();
      content.extend(std::iter::repeat_n(b'\r', run));
      content.extend_from_slice(b"tail");
      let dir = tempdir().unwrap();
      let mut s = open_at(&dir, &content, 1024 * 1024);
      let (last, at) = ((run + 1) as u64, (run + 2) as u64);
      let before = s.table.add_len();
      s.apply(
        batch(&[(at, at, "\n", false), (last, at, "\n", true)]),
        true,
        None,
      )
      .unwrap();
      grown.push(s.table.add_len() - before);
      let Some(Step {
        entry: JournalEntry::Edits(group),
        ..
      }) = s.undo_stack.last()
      else {
        panic!("one edit group");
      };
      let held: usize = group.iter().map(|e| e.removed.len() as usize).sum();
      assert!(held <= 2, "the group holds {held} bytes of text");
      assert_eq!(group.iter().filter(|e| e.fill.is_some()).count(), 1);
      let undone = s.undo(None).unwrap();
      assert_eq!(undone.edits.iter().map(|e| e.text.len()).sum::<usize>(), 1);
      assert_is(&s, &content, false, "undo");
      s.redo(None).unwrap();
      assert_eq!(s.table.len(), content.len() as u64 + 1);
      assert_eq!(s.table.line_count(), run as u64 + 3);
    }
    assert_eq!(grown[0], grown[1], "typed bytes only");
    assert_eq!(grown[0], 2);
  }
}
/// Removed content past the spill threshold goes to a file: the journal holds a
/// reference, every step is streamed in blocks, and a failure puts the table back.
#[cfg(test)]
mod spill_tests {
  use super::*;
  use crate::spill::stats;
  use tempfile::{tempdir, TempDir};
  /// Block size and checkpoint interval of both the original and the spills.
  const INTERVAL: u64 = 4;
  const CHUNK: usize = 8;

  fn ctx(dir: &TempDir, min: u64) -> SpillCtx {
    SpillCtx {
      dir: dir.path().join("spills"),
      min,
      interval: INTERVAL,
      chunk: CHUNK,
    }
  }
  fn spill_files(ctx: &SpillCtx) -> usize {
    fs::read_dir(&ctx.dir).map_or(0, |entries| {
      entries
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with("sp-"))
        .count()
    })
  }
  /// A session over `content` whose original is indexed every `INTERVAL` bytes.
  fn open_doc(dir: &TempDir, name: &str, content: &[u8]) -> Session {
    let path = dir.path().join(name);
    fs::write(&path, content).unwrap();
    open_path(&path, INTERVAL)
  }
  fn open_path(path: &Path, interval: u64) -> Session {
    let (total, checkpoints, newlines) =
      scan_reader_at(File::open(path).unwrap(), 4096, interval).unwrap();
    let index = OriginalIndex::new(
      Src::File(File::open(path).unwrap()),
      total,
      newlines,
      checkpoints.clone(),
    );
    let checkpoint_index = CheckpointIndex {
      checkpoints,
      total_newlines: newlines,
      line_rule: LINE_RULE,
    };
    Session::new(
      PieceTable::new(index),
      path.to_path_buf(),
      fingerprint_of(path).unwrap(),
      checkpoint_index,
      0,
    )
  }
  /// Lines of CRLF and LF text with multi-byte characters.
  fn doc(lines: usize) -> Vec<u8> {
    (0..lines)
      .map(|i| format!("行{i} café\r\nline {i}\n"))
      .collect::<String>()
      .into_bytes()
  }
  fn starts(c: &[u8]) -> Vec<u64> {
    let mut starts = vec![0u64];
    for i in 0..c.len() {
      if c[i] == b'\n' || (c[i] == b'\r' && c.get(i + 1) != Some(&b'\n')) {
        starts.push(i as u64 + 1);
      }
    }
    starts
  }
  fn splice(flat: &[u8], start: u64, end: u64, text: &str) -> Vec<u8> {
    let mut out = flat.to_vec();
    out.splice(start as usize..end as usize, text.bytes());
    out
  }
  fn whole(s: &Session) -> Vec<u8> {
    s.table.read(0, s.table.len()).unwrap()
  }
  fn del(start: u64, end: u64) -> Vec<Edit> {
    vec![Edit {
      start,
      end,
      text: String::new(),
      keep_start: false,
      cascade: false,
    }]
  }
  fn put(at: u64, text: &str) -> Vec<Edit> {
    vec![Edit {
      start: at,
      end: at,
      text: text.to_string(),
      keep_start: false,
      cascade: false,
    }]
  }
  /// The table's line numbering equals a flat recomputation over `flat`.
  fn assert_lines(s: &Session, flat: &[u8], what: &str) {
    let st = starts(flat);
    assert_eq!(whole(s), flat, "{what}: bytes");
    assert_eq!(s.table.line_count(), st.len() as u64, "{what}: line_count");
    for (line, &start) in st.iter().enumerate() {
      assert_eq!(
        s.table.line_to_offset(line as u64).unwrap(),
        start,
        "{what}: line_to_offset({line})"
      );
    }
  }
  fn json(edits: &[AppliedEdit]) -> String {
    serde_json::to_string(edits).unwrap()
  }

  #[test]
  fn a_big_delete_undoes_and_redoes_in_blocks_and_saves_the_same_bytes() {
    let dir = tempdir().unwrap();
    let ctx = ctx(&dir, 16);
    let content = doc(40);
    let st = starts(&content);
    let (p, q) = (st[7], st[31]);
    let deleted = splice(&content, p, q, "");
    let mut s = open_doc(&dir, "a.txt", &content);
    let add_before = s.table.add_len();
    stats::reset();
    s.apply(del(p, q), true, Some(&ctx)).unwrap();
    let mut created = assert_blocks("apply");
    assert_eq!(whole(&s), deleted);
    assert_eq!(spill_files(&ctx), 1);
    assert_eq!(
      s.table.add_len(),
      add_before,
      "nothing typed, nothing in add"
    );

    stats::reset();
    let undone = s.undo(Some(&ctx)).unwrap();
    created += assert_blocks("undo");
    assert_lines(&s, &content, "undone");
    assert_eq!(
      s.table.add_len(),
      add_before,
      "the text did not go through add"
    );
    assert_eq!(s.table.spill_piece_count(), 1);
    assert!(undone.reload_only);
    assert_eq!(undone.token, None);
    assert_eq!(undone.edits.len(), 1);
    assert_eq!(
      (
        undone.edits[0].start,
        undone.edits[0].end,
        undone.edits[0].text.as_str()
      ),
      (p, p, "")
    );
    assert_eq!(undone.edits[0].len, Some(q - p));
    assert_eq!(undone.first_line, 7);
    assert_eq!(
      json(&undone.edits),
      format!(
        r#"[{{"start":{p},"end":{p},"text":"","keep_start":false,"fill":null,"len":{}}}]"#,
        q - p
      )
    );

    stats::reset();
    let redone = s.redo(Some(&ctx)).unwrap();
    created += assert_blocks("redo");
    assert_lines(&s, &deleted, "redone");
    assert!(redone.reload_only);
    assert_eq!(redone.token, None);
    assert_eq!(redone.edits.len(), 1);
    assert_eq!((redone.edits[0].start, redone.edits[0].end), (p, q));
    assert_eq!(redone.edits[0].len, None);
    assert_eq!(redone.first_line, 7);
    assert_eq!(spill_files(&ctx), 1, "the redo reused the file");

    stats::reset();
    s.undo(Some(&ctx)).unwrap();
    created += assert_blocks("second undo");
    // A save in blocks.
    stats::reset();
    let mut out = Vec::new();
    s.table.write_all(&mut out, CHUNK).unwrap();
    assert_eq!(out, content);
    assert_blocks("write_all");
    assert_eq!(created, 1, "one file for the whole round trip");
    // Then undo and redo against the table a save rebuilds.
    s.redo(Some(&ctx)).unwrap();
    save_session(&mut s, None, None).unwrap();
    assert_eq!(fs::read(&s.path).unwrap(), deleted);
    s.undo(Some(&ctx)).unwrap();
    assert_lines(&s, &content, "undone after the save");
    save_session(&mut s, None, None).unwrap();
    assert_eq!(fs::read(&s.path).unwrap(), content);
    s.redo(Some(&ctx)).unwrap();
    assert_lines(&s, &deleted, "redone after two saves");
  }

  #[test]
  fn a_removal_up_to_the_threshold_stays_a_string() {
    let dir = tempdir().unwrap();
    let ctx = ctx(&dir, 16);
    let content = doc(10);
    let mut s = open_doc(&dir, "a.txt", &content);
    s.apply(del(0, 16), true, Some(&ctx)).unwrap();
    assert_eq!(spill_files(&ctx), 0);
    let undone = s.undo(Some(&ctx)).unwrap();
    assert!(!undone.reload_only);
    assert_eq!(undone.edits[0].text.as_bytes(), &content[..16]);
    assert_eq!(undone.edits[0].len, None);
    assert_eq!(s.table.spill_piece_count(), 0);
    assert_lines(&s, &content, "undone");
    s.apply(del(0, 17), true, Some(&ctx)).unwrap();
    assert_eq!(spill_files(&ctx), 1, "one byte over the threshold");
    // No folder, nothing spills.
    let mut plain = open_doc(&dir, "b.txt", &content);
    plain.apply(del(0, 100), true, None).unwrap();
    assert_eq!(plain.undo(None).unwrap().edits[0].text.len(), 100);
  }

  #[test]
  fn a_big_insert_undoes_into_a_spill_and_redoes_from_it() {
    let dir = tempdir().unwrap();
    let ctx = ctx(&dir, 16);
    let content = doc(10);
    let st = starts(&content);
    let text = "新しい行\r\nsecond\rthird\n".repeat(3);
    let mut s = open_doc(&dir, "a.txt", &content);
    s.apply(put(st[3], &text), true, Some(&ctx)).unwrap();
    let typed = splice(&content, st[3], st[3], &text);
    assert_lines(&s, &typed, "typed");
    let add_typed = s.table.add_len();
    let undone = s.undo(Some(&ctx)).unwrap();
    assert_lines(&s, &content, "undone");
    assert!(undone.reload_only, "the removed text went to a spill");
    assert_eq!(undone.edits[0].text, "");
    assert_eq!(undone.edits[0].len, None);
    assert_eq!(s.table.spill_piece_count(), 0, "and not into the table");
    assert!(matches!(
      s.redo_stack.last().map(|step| &step.entry),
      Some(JournalEntry::Edits(group)) if group.iter().all(|e| e.removed.is_spill())
    ));
    assert_eq!(spill_files(&ctx), 1);
    let redone = s.redo(Some(&ctx)).unwrap();
    assert_lines(&s, &typed, "redone");
    assert!(redone.reload_only);
    assert_eq!(redone.edits[0].text, "");
    assert_eq!(redone.edits[0].len, Some(text.len() as u64));
    assert_eq!(s.table.add_len(), add_typed, "the redo did not grow add");
    assert_eq!(s.table.spill_piece_count(), 1);
    s.undo(Some(&ctx)).unwrap();
    assert_lines(&s, &content, "undone again");
  }

  #[test]
  fn a_group_of_several_steps_undoes_and_redoes_in_shifted_and_overlapping_frames() {
    let dir = tempdir().unwrap();
    let ctx = ctx(&dir, 16);
    let content = doc(30);
    let st = starts(&content);
    let big = "grown text\r\nwith lines\n".repeat(2);
    // Shifted: each later step lies past the text an earlier one added or took.
    let steps: [Vec<Edit>; 3] = [
      put(st[4], &big),
      del(st[12] + big.len() as u64, st[20] + big.len() as u64),
      put(3, "xy"),
    ];
    let mut flat = content.clone();
    for (n, edits) in steps.iter().enumerate() {
      let e = &edits[0];
      flat = splice(&flat, e.start, e.end, &e.text);
      let mut s = open_doc(&dir, &format!("shift{n}.txt"), &content);
      for (k, step) in steps.iter().take(n + 1).enumerate() {
        let edits = step
          .iter()
          .map(|e| Edit {
            start: e.start,
            end: e.end,
            text: e.text.clone(),
            keep_start: false,
            cascade: false,
          })
          .collect();
        s.apply(edits, k == 0, Some(&ctx)).unwrap();
      }
      assert_lines(&s, &flat, "applied");
      s.undo(Some(&ctx)).unwrap();
      assert_lines(&s, &content, "undone");
      s.redo(Some(&ctx)).unwrap();
      assert_lines(&s, &flat, "redone");
    }
    // Overlapping: a later step deletes across the text an earlier one inserted.
    let mut s = open_doc(&dir, "overlap.txt", &content);
    s.apply(put(st[5], &big), true, Some(&ctx)).unwrap();
    let after_insert = splice(&content, st[5], st[5], &big);
    let (a, b) = (st[4], st[7] + big.len() as u64);
    s.apply(del(a, b), false, Some(&ctx)).unwrap();
    let after_delete = splice(&after_insert, a, b, "");
    s.apply(put(a, &big), false, Some(&ctx)).unwrap();
    let after_second_insert = splice(&after_delete, a, a, &big);
    assert_lines(&s, &after_second_insert, "applied");
    assert_eq!(s.undo_stack.len(), 1, "one group");
    s.undo(Some(&ctx)).unwrap();
    assert_lines(&s, &content, "undone");
    s.redo(Some(&ctx)).unwrap();
    assert_lines(&s, &after_second_insert, "redone");
    s.undo(Some(&ctx)).unwrap();
    assert_lines(&s, &content, "undone again");
  }
  /// What the read and write paths asked of the disk since the last call must
  /// fit the block size; returns the spill files created meanwhile.
  fn assert_blocks(what: &str) -> usize {
    let seen = stats::get();
    stats::reset();
    assert!(
      seen.max_read <= CHUNK,
      "{what}: asked for {} at once",
      seen.max_read
    );
    assert!(
      seen.max_buf <= CHUNK,
      "{what}: held {} at once",
      seen.max_buf
    );
    assert!(
      seen.max_write <= CHUNK,
      "{what}: wrote {} at once",
      seen.max_write
    );
    assert!(seen.max_open <= 1, "{what}: {} handles open", seen.max_open);
    seen.created
  }
  /// Everything a failed step must leave alone.
  fn marks(s: &Session) -> (usize, usize, u64, u64, usize, usize, usize) {
    (
      s.undo_stack.len(),
      s.redo_stack.len(),
      s.generation,
      s.state_id,
      s.table.add_len(),
      s.table.piece_count(),
      s.table.spills_registered(),
    )
  }

  #[test]
  fn a_removal_inside_a_restored_spill_reuses_it_and_one_across_pieces_builds_a_new_one() {
    let dir = tempdir().unwrap();
    let ctx = ctx(&dir, 16);
    let content = doc(40);
    let st = starts(&content);
    let (p, q) = (st[7], st[31]);
    let mut s = open_doc(&dir, "a.txt", &content);
    s.apply(del(p, q), true, Some(&ctx)).unwrap();
    s.undo(Some(&ctx)).unwrap();
    stats::reset();
    // Inside the spill piece: the same file, a smaller run.
    s.apply(del(st[10], st[19]), true, Some(&ctx)).unwrap();
    assert_eq!(stats::get().created, 0);
    let inner = splice(&content, st[10], st[19], "");
    assert_lines(&s, &inner, "deleted inside");
    s.undo(Some(&ctx)).unwrap();
    assert_lines(&s, &content, "undone inside");
    // Across the original and the spill piece: streamed into a new file.
    s.apply(del(st[5], st[19]), true, Some(&ctx)).unwrap();
    assert_eq!(stats::get().created, 1);
    assert_lines(&s, &splice(&content, st[5], st[19], ""), "deleted across");
    s.undo(Some(&ctx)).unwrap();
    assert_lines(&s, &content, "undone across");
    assert_eq!(s.table.spill_piece_count(), 2);
  }

  #[test]
  fn a_failure_on_the_second_step_of_a_group_leaves_the_table_and_stacks_alone() {
    let dir = tempdir().unwrap();
    let ctx = ctx(&dir, 16);
    let content = doc(30);
    let st = starts(&content);
    let big = "inserted text\r\nmore\n".repeat(2);
    let mut s = open_doc(&dir, "a.txt", &content);
    s.apply(put(st[4], &big), true, Some(&ctx)).unwrap();
    s.apply(put(st[20] + big.len() as u64, &big), false, Some(&ctx))
      .unwrap();
    let typed = whole(&s);
    let before = marks(&s);
    // Undo builds one spill per step; the second one fails.
    stats::fail_create_at(2);
    assert_eq!(s.undo(Some(&ctx)).unwrap_err(), "injected spill failure");
    assert_eq!(marks(&s), before);
    assert_lines(&s, &typed, "after the failed undo");
    assert_eq!(spill_files(&ctx), 0, "nothing was left behind");
    // The step was not lost: it undoes once the disk allows it.
    let undone = s.undo(Some(&ctx)).unwrap();
    assert!(undone.reload_only || !undone.edits.is_empty());
    assert_lines(&s, &content, "undone");
    // The same for a redo: it reads its spills back, and the one it needs for
    // its second step is gone from the disk.
    let Some(Step {
      entry: JournalEntry::Edits(group),
      ..
    }) = s.redo_stack.last()
    else {
      panic!("one group to redo");
    };
    let files: Vec<PathBuf> = group
      .iter()
      .map(|e| match &e.removed {
        Removed::Spill(run) => run.file.path().to_path_buf(),
        Removed::Inline(_) => panic!("both inserts went to spills"),
      })
      .collect();
    fs::remove_file(&files[0]).unwrap();
    let before = marks(&s);
    assert!(s.redo(Some(&ctx)).is_err());
    assert_eq!(marks(&s), before);
    assert_lines(&s, &content, "after the failed redo");
  }

  #[test]
  fn a_failure_while_applying_a_batch_leaves_the_table_untouched() {
    let dir = tempdir().unwrap();
    let ctx = ctx(&dir, 16);
    let content = doc(30);
    let st = starts(&content);
    let mut s = open_doc(&dir, "a.txt", &content);
    let before = marks(&s);
    let batch = vec![
      Edit {
        start: st[2],
        end: st[8],
        text: String::new(),
        keep_start: false,
        cascade: false,
      },
      Edit {
        start: st[12],
        end: st[20],
        text: String::new(),
        keep_start: false,
        cascade: false,
      },
    ];
    stats::fail_create_at(2);
    assert_eq!(
      s.apply(batch, true, Some(&ctx)).err().unwrap(),
      "injected spill failure"
    );
    assert_eq!(marks(&s), before);
    assert_lines(&s, &content, "after the failed apply");
    assert_eq!(
      spill_files(&ctx),
      0,
      "the first spill went with the failure"
    );
  }
  /// A file whose first or last byte is the half of a `\r\n`; once it is saved
  /// the table is rebuilt and has not read those bytes yet.
  fn flags_survive_a_failed_undo(content: &[u8], at: u64, extra: &str, extra_at: u64) {
    let dir = tempdir().unwrap();
    let ctx = ctx(&dir, 16);
    let st = starts(content);
    let big = "inserted text\n".repeat(3);
    let mut s = open_doc(&dir, "a.txt", content);
    s.apply(put(st[1], &big), true, Some(&ctx)).unwrap();
    s.apply(put(at, &big), false, Some(&ctx)).unwrap();
    save_session(&mut s, None, None).unwrap();
    let saved = whole(&s);
    let rebuilt = open_path(&s.path, INTERVAL);
    s.table = rebuilt.table;
    stats::fail_create_at(2);
    assert!(s.undo(Some(&ctx)).is_err());
    assert_lines(&s, &saved, "after the failed undo");
    let at = if extra_at == u64::MAX {
      s.table.len()
    } else {
      extra_at
    };
    s.apply(put(at, extra), true, Some(&ctx)).unwrap();
    assert_lines(&s, &splice(&saved, at, at, extra), "after the next edit");
  }

  #[test]
  fn a_failed_undo_keeps_the_break_flags_of_the_first_piece() {
    // Ends with a `\r`: a `\n` typed after it joins it.
    let ends = b"head\nbody\nmiddle\nend\r";
    flags_survive_a_failed_undo(ends, 10, "\n", u64::MAX);
    // Starts with a `\n`: a `\r` typed before it joins it.
    let starts_lf = b"\nhead\nbody\nmiddle\nend";
    flags_survive_a_failed_undo(starts_lf, 12, "\r", 0);
  }

  #[test]
  fn a_range_with_a_fill_piece_over_the_threshold_streams_in_blocks() {
    let dir = tempdir().unwrap();
    let ctx = ctx(&dir, 16);
    let run = 300usize;
    let mut content = b"h\n".to_vec();
    content.extend(std::iter::repeat_n(b'\r', run));
    content.extend_from_slice(b"tail\nmore text\n");
    let mut s = open_doc(&dir, "a.txt", &content);
    let (last, at) = ((run + 1) as u64, (run + 2) as u64);
    let rewrite = vec![
      Edit {
        start: at,
        end: at,
        text: "\n".into(),
        keep_start: false,
        cascade: false,
      },
      Edit {
        start: last,
        end: at,
        text: "\n".into(),
        keep_start: true,
        cascade: true,
      },
    ];
    s.apply(rewrite, true, None).unwrap();
    let flat = whole(&s);
    assert!(flat[2..run + 1].iter().all(|&b| b == b'\n'));
    stats::reset();
    s.apply(del(1, flat.len() as u64 - 3), true, Some(&ctx))
      .unwrap();
    let seen = stats::get();
    assert!(
      seen.max_read <= CHUNK && seen.max_buf <= CHUNK && seen.max_write <= CHUNK,
      "{seen:?}"
    );
    assert_eq!(spill_files(&ctx), 1);
    s.undo(Some(&ctx)).unwrap();
    assert_lines(&s, &flat, "undone");
    s.redo(Some(&ctx)).unwrap();
    assert_lines(&s, &splice(&flat, 1, flat.len() as u64 - 3, ""), "redone");
  }

  #[test]
  fn spill_files_go_with_the_last_reference() {
    let dir = tempdir().unwrap();
    let ctx = ctx(&dir, 16);
    let content = doc(20);
    let st = starts(&content);
    let big = "inserted text\r\nmore\n".repeat(2);
    // The undo stack drops its oldest step past the limit.
    let mut s = open_doc(&dir, "a.txt", &content);
    s.apply(del(st[2], st[9]), true, Some(&ctx)).unwrap();
    assert_eq!(spill_files(&ctx), 1);
    for _ in 0..UNDO_LIMIT {
      s.apply(put(0, "x"), true, Some(&ctx)).unwrap();
    }
    assert_eq!(s.undo_stack.len(), UNDO_LIMIT);
    assert_eq!(spill_files(&ctx), 0, "the pushed-out step took its file");
    // A fresh edit clears the redo stack.
    let mut s = open_doc(&dir, "b.txt", &content);
    s.apply(put(st[3], &big), true, Some(&ctx)).unwrap();
    s.undo(Some(&ctx)).unwrap();
    assert_eq!(spill_files(&ctx), 1, "held by the redo step");
    s.apply(put(0, "x"), true, Some(&ctx)).unwrap();
    assert_eq!(spill_files(&ctx), 0);
    // A step undone back into the table is held by the table's registry, and
    // taking it out again releases the number.
    let mut s = open_doc(&dir, "c.txt", &content);
    s.apply(del(st[2], st[9]), true, Some(&ctx)).unwrap();
    s.undo(Some(&ctx)).unwrap();
    assert_eq!(s.table.spills_registered(), 1);
    let len = s.table.len();
    s.apply(del(0, len), true, Some(&ctx)).unwrap();
    assert_eq!(s.table.spills_registered(), 0, "the number is free again");
    // Closing the document drops its steps and the table.
    let state = WindowedState::new(Some(ctx.dir.clone()));
    let mut d = open_doc(&dir, "d.txt", &content);
    d.apply(del(st[2], st[9]), true, Some(&ctx)).unwrap();
    d.undo(Some(&ctx)).unwrap();
    d.apply(del(st[1], st[4]), true, Some(&ctx)).unwrap();
    state.sessions.lock().unwrap().insert(7, d);
    assert!(spill_files(&ctx) >= 1);
    drop(s);
    close_core(&state, 7);
    assert_eq!(spill_files(&ctx), 0);
  }
  /// Saves with a spill in the journal: the file the save writes and the spill
  /// both survive, and the undo that follows is exact.
  fn save_with_spill_in_the_journal(open: &Path, check: impl Fn(&[u8])) {
    let dir = tempdir().unwrap();
    let ctx = ctx(&dir, 16);
    let content = fs::read(open).unwrap();
    let st = starts(&content);
    let mut s = open_path(open, INTERVAL);
    s.apply(del(st[2], st[9]), true, Some(&ctx)).unwrap();
    let deleted = splice(&content, st[2], st[9], "");
    save_session(&mut s, None, None).unwrap();
    check(&deleted);
    assert_eq!(spill_files(&ctx), 1, "the save left the spill alone");
    s.undo(Some(&ctx)).unwrap();
    assert_lines(&s, &content, "undone after the save");
    save_session(&mut s, None, None).unwrap();
    check(&content);
    s.redo(Some(&ctx)).unwrap();
    assert_lines(&s, &deleted, "redone");
  }

  #[test]
  fn saving_over_the_file_keeps_a_spill_and_its_undo_exact() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("doc.txt");
    fs::write(&path, doc(30)).unwrap();
    save_with_spill_in_the_journal(&path, |expect| assert_eq!(fs::read(&path).unwrap(), expect));
  }

  #[test]
  fn saving_through_a_hard_link_or_a_symlink_keeps_a_spill_and_its_undo_exact() {
    let dir = tempdir().unwrap();
    let a = dir.path().join("a.log");
    fs::write(&a, doc(30)).unwrap();
    let b = dir.path().join("b.log");
    fs::hard_link(&a, &b).unwrap();
    save_with_spill_in_the_journal(&a, |expect| {
      assert_eq!(crate::fs_ops::linktest::links(&a), 2);
      assert_eq!(fs::read(&b).unwrap(), expect);
    });
    let real = dir.path().join("real.log");
    fs::write(&real, doc(30)).unwrap();
    let link = dir.path().join("link.log");
    if !crate::fs_ops::linktest::symlink(&real, &link) {
      return;
    }
    save_with_spill_in_the_journal(&link, |expect| {
      assert!(fs::symlink_metadata(&link)
        .unwrap()
        .file_type()
        .is_symlink());
      assert_eq!(fs::read(&real).unwrap(), expect);
    });
  }

  #[test]
  fn a_save_as_keeps_a_spill_and_its_undo_exact() {
    let dir = tempdir().unwrap();
    let ctx = ctx(&dir, 16);
    let content = doc(30);
    let st = starts(&content);
    let mut s = open_doc(&dir, "a.txt", &content);
    s.apply(del(st[2], st[9]), true, Some(&ctx)).unwrap();
    let deleted = splice(&content, st[2], st[9], "");
    let elsewhere = dir.path().join("elsewhere.txt");
    save_session(&mut s, None, Some(elsewhere.clone())).unwrap();
    assert_eq!(fs::read(&elsewhere).unwrap(), deleted);
    assert_eq!(fs::read(dir.path().join("a.txt")).unwrap(), content);
    assert_eq!(spill_files(&ctx), 1);
    s.undo(Some(&ctx)).unwrap();
    assert_lines(&s, &content, "undone after the save as");
    save_session(&mut s, None, None).unwrap();
    assert_eq!(fs::read(&elsewhere).unwrap(), content);
    s.redo(Some(&ctx)).unwrap();
    assert_lines(&s, &deleted, "redone");
  }

  #[test]
  fn the_state_carries_the_folder_and_the_threshold_into_each_command() {
    let app_data = Path::new("data");
    assert_eq!(windowed_tmp_dir(app_data), app_data.join("windowed-tmp"));
    let dir = tempdir().unwrap();
    let state = WindowedState::new(Some(windowed_tmp_dir(dir.path())));
    assert_eq!(
      state.tmp_dir.as_deref(),
      Some(dir.path().join("windowed-tmp").as_path())
    );
    let made = state.spill_ctx().unwrap();
    assert_eq!(made.dir, dir.path().join("windowed-tmp"));
    assert_eq!(made.min, crate::spill::SPILL_MIN);
    assert_eq!(state.replace_tmp_dir().unwrap(), made.dir);
    // Without a folder: nothing spills, and a replace-all fails as an unresolved
    // app data dir does.
    for state in [WindowedState::default(), WindowedState::new(None)] {
      assert!(state.spill_ctx().is_none());
      assert_eq!(
        state.replace_tmp_dir().unwrap_err(),
        tauri::Error::UnknownPath.to_string()
      );
    }
  }

  #[test]
  fn the_commands_hand_the_state_folder_to_apply_undo_and_redo() {
    let dir = tempdir().unwrap();
    let mut state = WindowedState::new(Some(windowed_tmp_dir(dir.path())));
    state.spill_min = Some(16);
    let content = doc(20);
    let st = starts(&content);
    state
      .sessions
      .lock()
      .unwrap()
      .insert(3, open_doc(&dir, "a.txt", &content));
    let made = state.spill_ctx();
    let mut map = state.sessions.lock().unwrap();
    let s = map.get_mut(&3).unwrap();
    s.apply(del(st[2], st[9]), true, made.as_ref()).unwrap();
    assert_eq!(spill_files(made.as_ref().unwrap()), 1);
    assert!(s.undo(made.as_ref()).unwrap().reload_only);
  }
  /// Session 1 over `content` in a state that spills to `ctx.dir` past 16 bytes,
  /// or does not spill at all with `spill`: false.
  fn state_with(
    dir: &TempDir,
    name: &str,
    content: &[u8],
    spill: bool,
  ) -> (WindowedState, SpillCtx) {
    let ctx = ctx(dir, 16);
    let mut state = WindowedState::new(spill.then(|| ctx.dir.clone()));
    state.spill_min = Some(ctx.min);
    let session = open_doc(dir, name, content);
    state.sessions.lock().unwrap().insert(1, session);
    (state, ctx)
  }
  fn session_bytes(state: &WindowedState) -> Vec<u8> {
    whole(state.sessions.lock().unwrap().get(&1).unwrap())
  }

  #[test]
  fn the_commands_pass_the_spill_context_when_a_big_delete_is_applied_undone_and_redone() {
    let dir = tempdir().unwrap();
    let content = doc(40);
    let st = starts(&content);
    let (p, q) = (st[7], st[31]);
    let deleted = splice(&content, p, q, "");
    let (state, ctx) = state_with(&dir, "a.txt", &content, true);
    apply_core(&state, 1, del(p, q), true).unwrap();
    assert_eq!(spill_files(&ctx), 1, "apply_core passed the context");
    assert_eq!(session_bytes(&state), deleted);
    undo_core(&state, 1).unwrap();
    assert_eq!(session_bytes(&state), content);
    let redone = redo_core(&state, 1).unwrap();
    assert!(redone.reload_only, "redo_core passed the context");
    assert_eq!(session_bytes(&state), deleted);
  }

  #[test]
  fn the_commands_pass_the_spill_context_when_a_big_insert_is_undone() {
    let dir = tempdir().unwrap();
    let content = doc(10);
    let (state, ctx) = state_with(&dir, "a.txt", &content, true);
    let text = "x".repeat(64);
    apply_core(&state, 1, put(0, &text), true).unwrap();
    assert_eq!(spill_files(&ctx), 0, "typed text is not a spill");
    let undone = undo_core(&state, 1).unwrap();
    assert!(undone.reload_only, "undo_core passed the context");
    assert_eq!(spill_files(&ctx), 1);
    assert_eq!(session_bytes(&state), content);
  }

  #[test]
  fn the_commands_without_a_folder_keep_every_removal_in_the_table() {
    let dir = tempdir().unwrap();
    let content = doc(40);
    let st = starts(&content);
    let (p, q) = (st[7], st[31]);
    let deleted = splice(&content, p, q, "");
    let (state, ctx) = state_with(&dir, "a.txt", &content, false);
    apply_core(&state, 1, del(p, q), true).unwrap();
    undo_core(&state, 1).unwrap();
    assert_eq!(session_bytes(&state), content);
    let redone = redo_core(&state, 1).unwrap();
    assert!(!redone.reload_only);
    assert!(!redone.edits.is_empty());
    assert_eq!(session_bytes(&state), deleted);
    assert_eq!(spill_files(&ctx), 0);
  }
}
/// Guards the broader "heavy file I/O must not run on the UI thread" rule (see
/// the doc comment on `windows.rs`'s window-builder rule, which this extends).
/// Same technique as `window_command_threading_tests` in `windows.rs`: reads its
/// own source text and asserts each listed command is `#[tauri::command(async)]`,
/// since a blocking one would run scan/save I/O proportional to file size on the
/// main thread and freeze every window's repaint until it finishes.
#[cfg(test)]
mod heavy_io_command_threading_tests {
  const SOURCE: &str = include_str!("windowed.rs");
  const MUST_RUN_OFF_THE_MAIN_THREAD: &[&str] = &[
    "windowed_open",
    "windowed_reopen",
    "windowed_save",
    "windowed_set_path",
    "windowed_read",
    "windowed_apply",
    "windowed_note_selection",
    "windowed_sel_in",
    "windowed_sel_replace",
    "windowed_sel_set_one",
    "windowed_run",
    "windowed_undo",
    "windowed_redo",
    "windowed_close",
    "windowed_find",
    "windowed_bracket",
    "windowed_search",
    "windowed_replace_all",
    "windowed_map_replace",
    "windowed_release_replace",
    "windowed_offset_line",
    "windowed_end_pos",
    "windowed_offset_pos",
    "windowed_pos_offset",
    "windowed_replace_range",
    "windowed_enter",
    "windowed_indent_range",
    "windowed_reindent_first",
    "clip_copy_session",
    "windowed_paste_clip",
    "windowed_paste_system",
    "clip_read_chunk",
    "windowed_open_converted",
    "windowed_reopen_converted",
    "windowed_set_encoding",
    "windowed_stats",
  ];

  #[test]
  fn every_heavy_io_command_is_async() {
    for name in MUST_RUN_OFF_THE_MAIN_THREAD {
      let needle = format!("pub fn {name}");
      let at = SOURCE
        .find(&needle)
        .unwrap_or_else(|| panic!("{name} is listed here but no longer exists in windowed.rs"));
      let attribute = SOURCE[..at].trim_end();
      assert!(
        attribute.ends_with("#[tauri::command(async)]"),
        "{name} must be #[tauri::command(async)]: a blocking command doing \
         O(file size) work freezes repaint on every window while it runs"
      );
    }
  }

  #[test]
  fn every_command_that_touches_a_session_waits_for_a_running_pass() {
    // A replace-all marks its session busy; these take the session through
    // `lock_idle`, which waits, so none lands between two chunks of the pass.
    {
      let name = "windowed_read";
      let at = SOURCE
        .find(&format!("pub fn {name}"))
        .unwrap_or_else(|| panic!("{name} is gone"));
      let body = &SOURCE[at..];
      let body = &body[..body.find("\n}\n").unwrap()];
      assert!(
        body.contains("lock_idle"),
        "{name} must wait for a running pass"
      );
    }
    for core in [
      "fn apply_core",
      "fn undo_core",
      "fn redo_core",
      "fn save_core",
      "fn set_path_core",
      "fn close_core",
      "fn map_replace_core",
      "fn release_replace_core",
      "fn offset_line_core",
      "fn end_pos_core",
      "fn offset_pos_core",
      "fn pos_offset_core",
      "fn find_once",
      "fn bracket_once",
      "fn search_core",
      "fn replace_range_core",
      "fn enter_core",
      "fn indent_range_core",
      "fn reindent_first_core",
      "fn history_tracked_core",
      "fn history_core",
      "fn history_mapped_core",
      "fn history_plain_core",
      "fn history_pass",
      "fn run_core",
      "fn note_selection_core",
      "fn sel_in_core",
      "fn sel_replace_core",
      "fn sel_set_one_core",
      "fn clip_copy_session_core",
      "fn paste_core",
      "fn set_encoding_core",
    ] {
      let at = SOURCE
        .find(core)
        .unwrap_or_else(|| panic!("{core} is gone"));
      let body = &SOURCE[at..];
      let body = &body[..body.find("\n}\n").unwrap()];
      assert!(
        body.contains("lock_idle"),
        "{core} must wait for a running pass"
      );
    }
  }

  #[test]
  fn the_guard_would_notice_a_dropped_async() {
    // Proves the assertion above can fail, against a command not in the list.
    let at = SOURCE
      .find("pub fn windowed_index")
      .expect("windowed_index");
    let attribute = SOURCE[..at].trim_end();
    assert!(attribute.ends_with("#[tauri::command]"));
    assert!(!attribute.ends_with("#[tauri::command(async)]"));
  }
}
/// The bracket scan: Go to Bracket as CodeMirror does it with no language.
#[cfg(test)]
mod bracket_tests {
  use super::*;
  use tempfile::{tempdir, TempDir};

  const ID: u64 = 1;
  /// Block sizes that put an edge on a line break, inside a CRLF and nowhere
  /// near either.
  const CHUNKS: [usize; 4] = [1, 3, 7, SCAN_CHUNK];

  fn open(content: &[u8]) -> (TempDir, WindowedState) {
    let dir = tempdir().unwrap();
    let path = dir.path().join("doc.txt");
    fs::write(&path, content).unwrap();
    let (table, _, fingerprint, index, digest) = build_table(&path).unwrap();
    let state = WindowedState::default();
    state.sessions.lock().unwrap().insert(
      ID,
      Session::new(table, path.clone(), fingerprint, index, digest),
    );
    (dir, state)
  }
  fn pos(line: u64, col: u64) -> Pos {
    Pos { line, col }
  }
  fn go_hit(state: &WindowedState, head: Pos, chunk: usize) -> Option<BracketHit> {
    bracket_core(state, ID, &head, chunk, &mut |_| {}).unwrap()
  }
  fn go(state: &WindowedState, head: Pos, chunk: usize) -> Option<Pos> {
    go_hit(state, head, chunk).map(|hit| hit.head)
  }
  /// The character at `pos` of `input`, whose breaks are `\n`, `\r\n` or a
  /// lone `\r`, and whose columns count UTF-16 units.
  fn char_at(input: &str, pos: Pos) -> Option<char> {
    let normal = input.replace("\r\n", "\n").replace('\r', "\n");
    let line = normal.split('\n').nth(pos.line as usize)?;
    let mut units = 0;
    for ch in line.chars() {
      if units == pos.col {
        return Some(ch);
      }
      units += ch.len_utf16() as u64;
    }
    None
  }
  fn edit(state: &WindowedState, start: u64, text: &str) {
    state
      .sessions
      .lock()
      .unwrap()
      .get_mut(&ID)
      .unwrap()
      .apply(
        vec![Edit {
          start,
          end: start,
          text: text.to_string(),
          keep_start: false,
          cascade: false,
        }],
        true,
        None,
      )
      .unwrap();
  }

  #[derive(serde::Deserialize)]
  struct Row {
    name: String,
    input: String,
    head: Pos,
    result: Option<Pos>,
  }
  fn rows() -> Vec<Row> {
    serde_json::from_str(include_str!(
      "../../src/lib/util/__fixtures__/cm-bracket.json"
    ))
    .unwrap()
  }
  /// `input` with every break written as `sep`; the same lines and columns.
  fn with_breaks(input: &str, sep: &str) -> String {
    input
      .replace("\r\n", "\n")
      .replace('\r', "\n")
      .replace('\n', sep)
  }

  #[test]
  fn every_fixture_row_moves_as_codemirror_does() {
    for row in rows() {
      let styles = [
        row.input.clone(),
        with_breaks(&row.input, "\n"),
        with_breaks(&row.input, "\r\n"),
        with_breaks(&row.input, "\r"),
      ];
      for input in &styles {
        let (_dir, state) = open(input.as_bytes());
        for chunk in CHUNKS {
          assert_eq!(
            go(&state, row.head, chunk),
            row.result,
            "{} / {:?} / chunk {chunk}",
            row.name,
            &input[..input.len().min(40)]
          );
          if let Some(hit) = go_hit(&state, row.head, chunk) {
            let bracket = char_at(input, hit.at);
            assert!(
              bracket.is_some_and(|c| "()[]{}".contains(c)),
              "{} / chunk {chunk}: at {:?} is {bracket:?}",
              row.name,
              hit.at
            );
            assert!(
              hit.head == hit.at || hit.head == pos(hit.at.line, hit.at.col + 1),
              "{} / chunk {chunk}: head {:?} is not at {:?} or after it",
              row.name,
              hit.head,
              hit.at
            );
          }
        }
      }
    }
  }
  #[test]
  fn the_partner_is_reported_for_each_of_the_four_tries() {
    let (_dir, state) = open(b"(a)\n[b]");
    for chunk in CHUNKS {
      // Backward at the head: the head lands on the partner.
      let hit = go_hit(&state, pos(0, 3), chunk).unwrap();
      assert_eq!((hit.head, hit.at), (pos(0, 0), pos(0, 0)));
      // Forward at the head: the head lands after the partner.
      let hit = go_hit(&state, pos(0, 0), chunk).unwrap();
      assert_eq!((hit.head, hit.at), (pos(0, 3), pos(0, 2)));
      // Forward from one before the head.
      let hit = go_hit(&state, pos(0, 1), chunk).unwrap();
      assert_eq!((hit.head, hit.at), (pos(0, 2), pos(0, 2)));
      // Backward from the character at the head.
      let hit = go_hit(&state, pos(0, 2), chunk).unwrap();
      assert_eq!((hit.head, hit.at), (pos(0, 1), pos(0, 0)));
      let hit = go_hit(&state, pos(1, 0), chunk).unwrap();
      assert_eq!((hit.head, hit.at), (pos(1, 3), pos(1, 2)));
    }
  }
  #[test]
  fn a_caret_between_a_pair_reports_the_closing_bracket_as_the_partner() {
    let (_dir, state) = open(b"x()y");
    for chunk in CHUNKS {
      let hit = go_hit(&state, pos(0, 2), chunk).unwrap();
      // The head stays; the partner is the `)` after it, not the `(` before.
      assert_eq!((hit.head, hit.at), (pos(0, 2), pos(0, 2)));
    }
  }
  #[test]
  fn the_partner_column_counts_utf16_units() {
    let (_dir, state) = open("😀(é)\r\n\u{1F600}[x]".as_bytes());
    let hit = go_hit(&state, pos(0, 2), SCAN_CHUNK).unwrap();
    assert_eq!((hit.head, hit.at), (pos(0, 5), pos(0, 4)));
    let hit = go_hit(&state, pos(1, 2), SCAN_CHUNK).unwrap();
    assert_eq!((hit.head, hit.at), (pos(1, 5), pos(1, 4)));
  }
  #[test]
  fn a_partner_at_the_end_of_a_long_line_is_reported_at_its_own_column() {
    let content = format!("({})", "x".repeat(1_100_000));
    let (_dir, state) = open(content.as_bytes());
    let hit = go_hit(&state, pos(0, 0), SCAN_CHUNK).unwrap();
    assert_eq!((hit.head, hit.at), (pos(0, 1_100_002), pos(0, 1_100_001)));
    let hit = go_hit(&state, pos(0, 1_100_002), SCAN_CHUNK).unwrap();
    assert_eq!((hit.head, hit.at), (pos(0, 0), pos(0, 0)));
  }
  #[test]
  fn the_fixture_has_every_try_and_both_sides_of_the_limit() {
    let all = rows();
    for needle in [
      "9999",
      "10000",
      "10001",
      "every try",
      "a caret between ()",
      "two kinds",
      "an empty last line",
      "lone CR",
      "long piece",
    ] {
      assert!(
        all.iter().any(|r| r.name.contains(needle)),
        "no row {needle}"
      );
    }
    assert!(all.iter().any(|r| r.result.is_none()));
    assert!(all.iter().any(|r| r.result.is_some()));
  }
  #[test]
  fn a_head_past_the_end_of_its_line_or_the_file_is_clamped() {
    let (_dir, state) = open(b"(a)\nb");
    assert_eq!(go(&state, pos(0, 99), SCAN_CHUNK), Some(pos(0, 0)));
    assert_eq!(go(&state, pos(9, 9), SCAN_CHUNK), None);
    let (_empty, state) = open(b"");
    assert_eq!(go(&state, pos(0, 0), SCAN_CHUNK), None);
  }
  #[test]
  fn an_edit_mid_scan_restarts_it_on_the_new_content() {
    let content = format!("({})", "x".repeat(40));
    let (_dir, state) = open(content.as_bytes());
    let mut edited = false;
    let mut reads_after = 0;
    let found = bracket_core(&state, ID, &pos(0, 0), 8, &mut |chunk| {
      if edited {
        reads_after += 1;
      }
      if chunk == 2 && !edited {
        edited = true;
        edit(&state, 20, "yy");
      }
    })
    .unwrap();
    // The `)` moved two columns right, and the head goes after it.
    assert_eq!(found.map(|hit| hit.head), Some(pos(0, 44)));
    assert!(edited && reads_after > 2, "the scan began again");
  }
  #[test]
  fn a_scan_that_keeps_going_stale_gives_up() {
    let (_dir, state) = open(format!("({})", "x".repeat(40)).as_bytes());
    let r = bracket_core(&state, ID, &pos(0, 0), 8, &mut |chunk| {
      if chunk == 1 {
        edit(&state, 20, "y");
      }
    });
    assert_eq!(r.unwrap_err(), "stale");
  }
  #[test]
  fn an_unknown_session_is_an_error() {
    let (_dir, state) = open(b"()");
    let r = bracket_core(&state, ID + 1, &pos(0, 0), SCAN_CHUNK, &mut |_| {});
    assert_eq!(r.unwrap_err(), UNKNOWN_SESSION);
  }
  #[test]
  fn the_largest_allocation_does_not_grow_with_a_long_line() {
    let chunk = 64 * 1024;
    let mut seen = Vec::new();
    for megabytes in [1usize, 8] {
      let content = format!("({})", "x".repeat(megabytes << 20));
      let (_dir, state) = open(content.as_bytes());
      for (head, want) in [
        (0u64, (megabytes << 20) as u64 + 2),
        ((megabytes << 20) as u64 + 2, 0),
      ] {
        crate::test_alloc::reset_largest();
        let found = go(&state, pos(0, head), chunk);
        let largest = crate::test_alloc::largest();
        assert_eq!(found, Some(pos(0, want)));
        assert!(largest <= 2 * chunk, "{largest} bytes for {megabytes} MiB");
        seen.push(largest);
      }
    }
    assert!(seen.iter().all(|&n| n == seen[0]), "{seen:?}");
  }
}
/// The range commands: replace between two positions, Enter, Tab and Shift+Tab.
#[cfg(test)]
mod range_tests {
  use super::*;
  use crate::spill::stats;
  use tempfile::{tempdir, TempDir};

  const ID: u64 = 1;
  const OTHER: u64 = 2;
  const CHUNK: usize = 16;
  /// Checkpoint interval of the spill files.
  const INTERVAL: u64 = 32;
  /// Checkpoint interval of the opened file: a segment of it is read at once.
  const ORIGINAL_INTERVAL: u64 = 8;

  fn open_session(path: &Path, interval: u64) -> Session {
    let (total, checkpoints, newlines) =
      scan_reader_at(File::open(path).unwrap(), 4096, interval).unwrap();
    let index = OriginalIndex::new(
      Src::File(File::open(path).unwrap()),
      total,
      newlines,
      checkpoints.clone(),
    );
    let checkpoint_index = CheckpointIndex {
      checkpoints,
      total_newlines: newlines,
      line_rule: LINE_RULE,
    };
    Session::new(
      PieceTable::new(index),
      path.to_path_buf(),
      fingerprint_of(path).unwrap(),
      checkpoint_index,
      0,
    )
  }
  /// A state with one session over a file, spilling past `min` bytes into a
  /// folder of its own (or nowhere).
  struct Rig {
    dir: TempDir,
    state: WindowedState,
  }

  impl Rig {
    fn new(content: &[u8], min: u64) -> Rig {
      Rig::build(content, Some(min))
    }
    fn without_folder(content: &[u8]) -> Rig {
      Rig::build(content, None)
    }
    fn build(content: &[u8], min: Option<u64>) -> Rig {
      let dir = tempdir().unwrap();
      let state = WindowedState {
        tmp_dir: min.map(|_| dir.path().join("spills")),
        spill_min: min,
        ..Default::default()
      };
      let rig = Rig { dir, state };
      rig.open(ID, "a.txt", content);
      rig
    }
    fn open(&self, id: u64, name: &str, content: &[u8]) {
      let path = self.dir.path().join(name);
      fs::write(&path, content).unwrap();
      let session = open_session(&path, ORIGINAL_INTERVAL);
      self.state.sessions.lock().unwrap().insert(id, session);
    }
    fn with<R>(&self, f: impl FnOnce(&mut Session) -> R) -> R {
      let mut map = self.state.sessions.lock().unwrap();
      f(map.get_mut(&ID).unwrap())
    }
    fn whole(&self) -> Vec<u8> {
      self.with(|s| s.table.read(0, s.table.len()).unwrap())
    }
    fn marks(&self) -> (usize, usize, u64, u64, usize, bool) {
      self.with(|s| {
        (
          s.undo_stack.len(),
          s.redo_stack.len(),
          s.generation,
          s.state_id,
          s.table.piece_count(),
          s.busy,
        )
      })
    }
    fn range(&self, a: (u64, u64), h: (u64, u64), text: &str, sep: &str) -> RangeResult {
      self.try_range(a, h, text, sep).unwrap()
    }
    fn try_range(
      &self,
      a: (u64, u64),
      h: (u64, u64),
      text: &str,
      sep: &str,
    ) -> Result<RangeResult, String> {
      replace_range_core(
        &self.state,
        ID,
        &pos(a),
        &pos(h),
        text,
        sep,
        true,
        CHUNK,
        INTERVAL,
        &mut |_| {},
      )
    }
    fn enter(&self, a: (u64, u64), h: (u64, u64), sep: &str) -> RangeResult {
      enter_core(
        &self.state,
        ID,
        &pos(a),
        &pos(h),
        sep,
        true,
        CHUNK,
        INTERVAL,
        &mut |_| {},
      )
      .unwrap()
    }
    fn indent(
      &self,
      a: (u64, u64),
      h: (u64, u64),
      outdent: bool,
      sep: &str,
      window: (u64, u64),
    ) -> IndentResult {
      self
        .try_indent(a, h, outdent, sep, window, &mut |_| {})
        .unwrap()
    }
    fn try_indent(
      &self,
      a: (u64, u64),
      h: (u64, u64),
      outdent: bool,
      sep: &str,
      window: (u64, u64),
      between: &mut dyn FnMut(usize),
    ) -> Result<IndentResult, String> {
      indent_range_core(
        &self.state,
        ID,
        &pos(a),
        &pos(h),
        outdent,
        sep,
        window,
        true,
        CHUNK,
        INTERVAL,
        between,
      )
    }
    fn undo(&self) -> UndoResult {
      self.with(|s| s.undo(self.state.spill_ctx().as_ref()).unwrap())
    }
    fn redo(&self) -> UndoResult {
      self.with(|s| s.redo(self.state.spill_ctx().as_ref()).unwrap())
    }
    fn save(&self) {
      save_core(&self.state, ID, None, None).unwrap();
    }
    fn saved(&self) -> Vec<u8> {
      fs::read(self.dir.path().join("a.txt")).unwrap()
    }
    fn spill_files(&self) -> usize {
      fs::read_dir(self.dir.path().join("spills")).map_or(0, |entries| {
        entries
          .flatten()
          .filter(|e| e.file_name().to_string_lossy().starts_with("sp-"))
          .count()
      })
    }
  }
  fn pos(p: (u64, u64)) -> Pos {
    Pos {
      line: p.0,
      col: p.1,
    }
  }
  // --- a flat model -----------------------------------------------------------
  /// The text with every line break written `\n`, as UTF-16 units: what
  /// CodeMirror holds.
  fn norm(flat: &[u8]) -> Vec<u16> {
    let text = std::str::from_utf8(flat).unwrap();
    let mut out = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
      if c == '\r' {
        if chars.peek() == Some(&'\n') {
          chars.next();
        }
        out.push('\n');
      } else {
        out.push(c);
      }
    }
    out.encode_utf16().collect()
  }
  /// The CodeMirror position of `(line, col)`, the column cut at the line end.
  fn at(units: &[u16], line: u64, col: u64) -> usize {
    let mut start = 0;
    for _ in 0..line {
      match units[start..].iter().position(|&u| u == 10) {
        Some(p) => start += p + 1,
        None => break,
      }
    }
    let end = units[start..]
      .iter()
      .position(|&u| u == 10)
      .map_or(units.len(), |p| start + p);
    (start + col as usize).min(end)
  }
  fn where_is(units: &[u16], index: usize) -> (u64, u64) {
    let before = &units[..index];
    let line = before.iter().filter(|&&u| u == 10).count() as u64;
    let col = before
      .iter()
      .rev()
      .position(|&u| u == 10)
      .unwrap_or(before.len()) as u64;
    (line, col)
  }
  /// Byte offsets at which each line starts, by the line rule.
  fn starts(c: &[u8]) -> Vec<u64> {
    let mut starts = vec![0u64];
    for i in 0..c.len() {
      if c[i] == b'\n' || (c[i] == b'\r' && c.get(i + 1) != Some(&b'\n')) {
        starts.push(i as u64 + 1);
      }
    }
    starts
  }
  /// The session holds `flat`, with the line numbering of a flat recount.
  fn assert_doc(rig: &Rig, flat: &[u8], what: &str) {
    assert_eq!(rig.whole(), flat, "{what}: bytes");
    let st = starts(flat);
    rig.with(|s| {
      assert_eq!(s.table.line_count(), st.len() as u64, "{what}: line_count");
      for (line, &start) in st.iter().enumerate() {
        assert_eq!(
          s.table.line_to_offset(line as u64).unwrap(),
          start,
          "{what}: line_to_offset({line})"
        );
      }
    });
  }
  /// Lines of CRLF and LF text with multi-byte characters.
  fn doc(lines: usize) -> Vec<u8> {
    (0..lines)
      .map(|i| format!("行{i} café\r\nline {i}\n"))
      .collect::<String>()
      .into_bytes()
  }
  // --- helpers shared by the tests ---------------------------------------------
  /// `mapOffset` of the frontend (`windowedEdit.ts`): where a byte offset goes
  /// through one edit.
  fn front_map(offset: u64, e: &AppliedEdit) -> u64 {
    if offset < e.start || e.fill.is_some() {
      return offset;
    }
    let inserted = e.len.unwrap_or(e.text.len() as u64);
    if e.keep_start && (offset == e.start || inserted == e.end - e.start) {
      return offset;
    }
    if offset >= e.end {
      offset + inserted - (e.end - e.start)
    } else {
      e.start + inserted
    }
  }
  fn front_through(offset: u64, edits: &[AppliedEdit]) -> u64 {
    edits.iter().fold(offset, front_map)
  }
  /// CodeMirror's `ChangeDesc.mapPos`, transcribed: `sections` are `(len, ins)`
  /// pairs of a change set, `ins` of `None` for a stretch left alone.
  fn cm_map_pos(sections: &[(u64, Option<u64>)], pos: u64, assoc: i8) -> u64 {
    let (mut pos_a, mut pos_b) = (0u64, 0u64);
    for &(len, ins) in sections {
      let end_a = pos_a + len;
      match ins {
        None => {
          if end_a > pos {
            return pos_b + (pos - pos_a);
          }
          pos_b += len;
        }
        Some(ins) => {
          if end_a > pos || (end_a == pos && assoc < 0 && len == 0) {
            return if pos == pos_a || assoc < 0 {
              pos_b
            } else {
              pos_b + ins
            };
          }
          pos_b += ins;
        }
      }
      pos_a = end_a;
    }
    assert!(pos <= pos_a, "position past the change set");
    pos_b
  }
  /// A change set from replaces `(start, end, ins)` ascending in one frame.
  fn sections_of(replaces: &[(u64, u64, u64)], total: u64) -> Vec<(u64, Option<u64>)> {
    let mut out = Vec::new();
    let mut at = 0;
    for &(start, end, ins) in replaces {
      if start > at {
        out.push((start - at, None));
      }
      out.push((end - start, Some(ins)));
      at = end;
    }
    if total > at {
      out.push((total - at, None));
    }
    out
  }
  /// `SelectionRange.map`: a cursor with assoc -1, else the lower end with assoc 1
  /// and the upper with -1, each end keeping its role.
  fn cm_map_selection(sections: &[(u64, Option<u64>)], anchor: u64, head: u64) -> [u64; 2] {
    if anchor == head {
      let at = cm_map_pos(sections, anchor, -1);
      return [at, at];
    }
    let low = cm_map_pos(sections, anchor.min(head), 1);
    let high = cm_map_pos(sections, anchor.max(head), -1);
    if anchor < head {
      [low, high]
    } else {
      [high, low]
    }
  }
  /// The line breaks of `flat`, in order.
  fn breaks(flat: &[u8]) -> Vec<&'static str> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < flat.len() {
      match flat[i] {
        b'\n' => out.push("\n"),
        b'\r' if flat.get(i + 1) == Some(&b'\n') => {
          out.push("\r\n");
          i += 1;
        }
        b'\r' => out.push("\r"),
        _ => {}
      }
      i += 1;
    }
    out
  }
  /// `text` with its line breaks written as `sep`.
  fn with_sep(text: &str, sep: &str) -> String {
    text.replace('\n', sep)
  }
  /// The frontend's sentence "no lone `\r` before a `\n`": every `\n` after a
  /// `\r` is part of a `\r\n` the document meant.
  fn assert_all_crlf(flat: &[u8]) {
    for (i, &b) in flat.iter().enumerate() {
      if b == b'\n' {
        assert!(i > 0 && flat[i - 1] == b'\r', "lone LF at {i}");
      }
      if b == b'\r' {
        assert_eq!(flat.get(i + 1), Some(&b'\n'), "lone CR at {i}");
      }
    }
  }
  // --- position conversion -----------------------------------------------------

  const MIXED: &str = "ab\r\ncd\ref\n日本😀x\r\r\n\nlast";

  #[test]
  fn chunked_conversions_equal_the_whole_line_ones() {
    let rig = Rig::new(MIXED.as_bytes(), 1 << 20);
    rig.with(|s| {
      let lines = s.table.line_count();
      for chunk in [1usize, 2, 3, 5, 8, 1000] {
        for line in 0..lines + 2 {
          for col in 0..14 {
            let want = pos_to_offset(&s.table, line, col).unwrap();
            let got = pos_to_offset_chunked(&s.table, &Pos { line, col }, chunk).unwrap();
            assert_eq!(got, want, "chunk {chunk} line {line} col {col}");
          }
        }
        let bytes = MIXED.as_bytes();
        for offset in 0..=bytes.len() {
          let inside_char = bytes.get(offset).is_some_and(|b| (0x80..0xC0).contains(b));
          let inside_crlf =
            offset > 0 && bytes[offset - 1] == b'\r' && bytes.get(offset) == Some(&b'\n');
          if inside_char || inside_crlf {
            continue;
          }
          let want = offset_to_pos(&s.table, offset as u64).unwrap();
          let got = pos_chunked(&s.table, offset as u64, chunk).unwrap();
          assert_eq!(got, want, "chunk {chunk} offset {offset}");
        }
      }
    });
  }
  #[test]
  fn a_column_past_the_line_end_stops_before_the_break_and_never_inside_a_crlf() {
    let rig = Rig::new(b"ab\r\ncd\ref\n", 1 << 20);
    rig.with(|s| {
      let far = |line| pos_to_offset_chunked(&s.table, &Pos { line, col: 99 }, 4).unwrap();
      assert_eq!(far(0), 2);
      assert_eq!(far(1), 6);
      assert_eq!(far(2), 9);
      assert_eq!(far(3), 10, "the empty last line");
      assert_eq!(far(9), 10, "a line past the last is the last");
    });
  }
  #[test]
  fn a_very_long_line_is_never_read_whole() {
    let content = format!("a\n{}日{}\nend", "x".repeat(5000), "y".repeat(5000));
    let rig = Rig::new(content.as_bytes(), 1 << 20);
    rig.with(|s| {
      stats::reset();
      let offset = pos_to_offset_chunked(&s.table, &Pos { line: 1, col: 7000 }, 64).unwrap();
      assert!(
        stats::get().max_read <= 64,
        "read {}",
        stats::get().max_read
      );
      assert_eq!(offset, 2 + 5000 + 3 + 1999);
      stats::reset();
      let pos = pos_chunked(&s.table, offset, 64).unwrap();
      assert!(
        stats::get().max_read <= 64,
        "read {}",
        stats::get().max_read
      );
      assert_eq!(pos, Pos { line: 1, col: 7000 });
    });
  }
  // --- windowed_replace_range ---------------------------------------------------
  /// A name, the two ends and the text of a replace.
  type Case<'a> = (&'a str, (u64, u64), (u64, u64), &'a str);
  /// A content, a name, the two ends and the text of a replace.
  type JunctionCase<'a> = (&'a str, &'a str, (u64, u64), (u64, u64), &'a str);
  /// `rig` after replacing `a..h` with `text` (written with `\n`), against the
  /// flat model; returns the result.
  fn check_replace(
    rig: &Rig,
    a: (u64, u64),
    h: (u64, u64),
    text: &str,
    sep: &str,
    what: &str,
  ) -> RangeResult {
    let before = rig.whole();
    let units = norm(&before);
    let (x, y) = (at(&units, a.0, a.1), at(&units, h.0, h.1));
    let (lo, hi) = (x.min(y), x.max(y));
    let mut want = units.clone();
    let inserted: Vec<u16> = text.encode_utf16().collect();
    want.splice(lo..hi, inserted.iter().copied());
    let result = rig.range(a, h, &with_sep(text, sep), sep);
    let after = rig.whole();
    assert_eq!(norm(&after), want, "{what}: text");
    assert_doc(rig, &after, what);
    let cursor = where_is(&want, lo + inserted.len());
    assert_eq!(
      (result.cursor.line, result.cursor.col),
      cursor,
      "{what}: cursor"
    );
    assert_eq!(
      result.total_bytes,
      after.len() as u64,
      "{what}: total_bytes"
    );
    assert_eq!(
      result.total_lines,
      starts(&after).len() as u64,
      "{what}: lines"
    );
    result
  }

  #[test]
  fn replace_range_matches_the_model_over_a_thousand_lines() {
    let content = doc(700);
    let cases: [Case; 8] = [
      ("insert", (5, 3), (5, 3), "ins"),
      ("insert lines", (6, 0), (6, 0), "a\nb\n"),
      ("delete across", (2, 1), (1300, 4), ""),
      ("replace across", (7, 2), (1250, 1), "X\nY"),
      ("reversed", (1300, 2), (4, 1), "R"),
      ("cjk", (3, 1), (1100, 0), "日本😀\n"),
      ("replace one line", (10, 0), (10, 5), "x"),
      ("delete to the end", (10, 2), (9999, 9999), ""),
    ];
    for sep in ["\n", "\r\n"] {
      for (name, a, h, text) in cases {
        let rig = Rig::new(&content, CHUNK as u64);
        let what = format!("{name} {sep:?}");
        check_replace(&rig, a, h, text, sep, &what);
        let done = rig.whole();
        rig.undo();
        assert_doc(&rig, &content, &format!("{what}: undone"));
        rig.redo();
        assert_doc(&rig, &done, &format!("{what}: redone"));
      }
    }
  }
  #[test]
  fn an_empty_text_over_an_empty_range_changes_nothing() {
    let rig = Rig::new(&doc(20), CHUNK as u64);
    let before = rig.marks();
    let result = rig.range((3, 2), (3, 2), "", "\n");
    assert_eq!(rig.marks(), before);
    assert!(result.edits.is_empty());
    assert_eq!(result.generation, before.2);
    assert_eq!((result.cursor.line, result.cursor.col), (3, 2));
  }
  #[test]
  fn a_separator_that_is_not_lf_or_crlf_is_refused_and_nothing_changes() {
    let rig = Rig::new(&doc(20), CHUNK as u64);
    let before = rig.marks();
    for sep in ["\r", "", "\n\n", " ", "\r\n\r\n"] {
      assert_eq!(
        rig.try_range((1, 0), (2, 0), "x", sep).unwrap_err(),
        "invalid insert separator"
      );
    }
    assert_eq!(rig.marks(), before);
    assert_eq!(rig.whole(), doc(20));
  }
  #[test]
  fn a_rewrite_of_a_lone_cr_keeps_the_lines_and_moves_the_cursor_with_it() {
    let cases: [JunctionCase; 6] = [
      ("x\r12\ny", "delete the line", (1, 0), (1, 2), ""),
      ("x\r\r\r12\ny", "a run of CR", (3, 0), (3, 2), ""),
      ("x\rfoo\nbar", "a newline in front", (1, 0), (1, 0), "\nfoo"),
      ("a\rb\r\rc\r\nd\n", "mixed", (2, 0), (2, 1), ""),
      (
        "p\r\r12\nq\r\nr",
        "replace with an empty line",
        (2, 0),
        (2, 2),
        "\n",
      ),
      (
        "x\r12\ny\rz",
        "delete up to the next line",
        (1, 0),
        (2, 0),
        "",
      ),
    ];
    for sep in ["\n", "\r\n"] {
      for (content, name, a, h, text) in cases {
        let rig = Rig::new(content.as_bytes(), 1 << 20);
        let what = format!("{name} {sep:?}");
        check_replace(&rig, a, h, text, sep, &what);
      }
    }
    // The cursor of the CRLF rewrite lies after the two bytes.
    let rig = Rig::new(b"x\r12\ny", 1 << 20);
    let result = rig.range((1, 0), (1, 2), "", "\r\n");
    assert_eq!(rig.whole(), b"x\r\n\ny");
    assert_eq!((result.cursor.line, result.cursor.col), (1, 0));
    let rig = Rig::new(b"x\r12\ny", 1 << 20);
    let result = rig.range((1, 0), (1, 2), "", "\n");
    assert_eq!(rig.whole(), b"x\n\ny");
    assert_eq!((result.cursor.line, result.cursor.col), (1, 0));
  }
  #[test]
  fn a_crlf_file_and_an_lf_file_keep_their_breaks() {
    let crlf = "one\r\ntwo\r\nthree\r\nfour\r\n";
    let rig = Rig::new(crlf.as_bytes(), 1 << 20);
    rig.range((1, 1), (2, 2), "A\r\nB\r\nC", "\r\n");
    rig.save();
    assert_eq!(rig.saved(), b"one\r\ntA\r\nB\r\nCree\r\nfour\r\n");
    assert_all_crlf(&rig.saved());
    let lf = "one\ntwo\nthree\nfour\n";
    let rig = Rig::new(lf.as_bytes(), 1 << 20);
    rig.range((1, 1), (2, 2), "A\nB\nC", "\n");
    rig.save();
    assert_eq!(rig.saved(), b"one\ntA\nB\nCree\nfour\n");
  }
  #[test]
  fn a_removal_past_the_threshold_spills_and_its_undo_reloads() {
    let content = doc(300);
    let rig = Rig::new(&content, CHUNK as u64);
    let removal = rig.range((10, 0), (400, 0), "", "\n");
    assert_eq!(rig.spill_files(), 1);
    assert_eq!(removal.edits.len(), 1);
    let undone = rig.undo();
    assert!(undone.reload_only);
    assert_doc(&rig, &content, "undone");
    // At the threshold the text stays a string.
    let small = Rig::new(&content, 1 << 20);
    small.range((10, 0), (30, 0), "", "\n");
    assert_eq!(small.spill_files(), 0);
    let undone = small.undo();
    assert!(!undone.reload_only);
    assert_doc(&small, &content, "undone small");
  }
  #[test]
  fn the_returned_edits_map_offsets_like_the_change() {
    let content = doc(200);
    for sep in ["\n", "\r\n"] {
      let rig = Rig::new(&content, CHUNK as u64);
      let (s, e) = rig.with(|t| {
        (
          pos_to_offset(&t.table, 12, 2).unwrap(),
          pos_to_offset(&t.table, 160, 1).unwrap(),
        )
      });
      let text = with_sep("one\ntwo", sep);
      let result = rig.range((12, 2), (160, 1), &text, sep);
      let moved = text.len() as i64 - (e - s) as i64;
      for p in [
        0,
        s - 1,
        s,
        s + 1,
        e - 1,
        e,
        e + 1,
        e + 500,
        content.len() as u64,
      ] {
        let want = if p < s {
          p
        } else if p >= e {
          (p as i64 + moved) as u64
        } else {
          s + text.len() as u64
        };
        assert_eq!(front_through(p, &result.edits), want, "{sep:?} offset {p}");
      }
    }
    // A rewrite before the range: offsets from the range on move by it.
    let rig = Rig::new(b"x\r12\ny", 1 << 20);
    let result = rig.range((1, 0), (1, 2), "", "\r\n");
    assert_eq!(result.edits.len(), 2);
    for (p, want) in [(0, 0), (1, 1), (2, 3), (3, 3), (4, 3), (5, 4)] {
      assert_eq!(front_through(p, &result.edits), want, "offset {p}");
    }
  }
  #[test]
  fn deleting_sixty_four_mebibytes_holds_a_few_buffers() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("big.txt");
    let line = format!("{}\n", "x".repeat(63));
    fs::write(&path, line.repeat(1 << 20)).unwrap();
    let (table, _, fingerprint, index, digest) = build_table(&path).unwrap();
    let state = WindowedState::new(Some(dir.path().join("spills")));
    state.sessions.lock().unwrap().insert(
      ID,
      Session::new(table, path.clone(), fingerprint, index, digest),
    );
    let before = crate::test_alloc::live();
    crate::test_alloc::reset_peak();
    let result = replace_range_core(
      &state,
      ID,
      &pos((10, 0)),
      &pos(((1 << 20) - 5, 0)),
      "",
      "\n",
      true,
      SCAN_CHUNK,
      CHECKPOINT_INTERVAL,
      &mut |_| {},
    )
    .unwrap();
    let peak = crate::test_alloc::peak() - before;
    assert!(peak <= 4 << 20, "peak {peak}");
    assert_eq!(result.total_lines, 10 + 5 + 1);
    assert_eq!((result.cursor.line, result.cursor.col), (10, 0));
  }
  // --- the shared fixture --------------------------------------------------------

  #[derive(serde::Deserialize)]
  struct FixturePos {
    line: u64,
    col: u64,
  }
  #[derive(serde::Deserialize)]
  struct FixtureRow {
    name: String,
    op: String,
    input: String,
    anchor: FixturePos,
    head: FixturePos,
    lines: Vec<String>,
    #[serde(rename = "resultAnchor")]
    result_anchor: FixturePos,
    #[serde(rename = "resultHead")]
    result_head: FixturePos,
  }
  fn fixture() -> Vec<FixtureRow> {
    serde_json::from_str(include_str!(
      "../../src/lib/util/__fixtures__/cm-indent-enter.json"
    ))
    .unwrap()
  }
  fn xy(p: &FixturePos) -> (u64, u64) {
    (p.line, p.col)
  }
  /// The breaks of the result against the breaks before: the same, bar a lone `\r`
  /// rewritten to the separator.
  fn assert_breaks_kept(before: &[&str], after: &[&str], sep: &str, what: &str) {
    assert_eq!(before.len(), after.len(), "{what}: break count");
    for (i, (b, a)) in before.iter().zip(after).enumerate() {
      assert!(
        b == a || (*b == "\r" && *a == sep),
        "{what}: break {i} was {b:?}, is {a:?}"
      );
    }
  }
  /// The fixture rows of `ops`, run through the core with each separator.
  fn run_fixture(ops: &[&str], min: u64) {
    for row in fixture().iter().filter(|r| ops.contains(&r.op.as_str())) {
      for sep in ["\n", "\r\n"] {
        let what = format!("{} {sep:?}", row.name);
        let rig = Rig::new(row.input.as_bytes(), min);
        let before = breaks(&rig.whole());
        let (a, h) = (xy(&row.anchor), xy(&row.head));
        let (end_anchor, end_head) = if row.op == "enter" {
          let r = rig.enter(a, h, sep);
          ((r.cursor.line, r.cursor.col), (r.cursor.line, r.cursor.col))
        } else {
          let r = rig.indent(a, h, row.op == "outdent", sep, (0, 100_000));
          ((r.anchor.line, r.anchor.col), (r.head.line, r.head.col))
        };
        let after = rig.whole();
        let want = row.lines.join("\n");
        assert_eq!(
          String::from_utf16(&norm(&after)).unwrap(),
          want,
          "{what}: lines"
        );
        assert_doc(&rig, &after, &what);
        assert_eq!(end_anchor, xy(&row.result_anchor), "{what}: anchor");
        assert_eq!(end_head, xy(&row.result_head), "{what}: head");
        let now = breaks(&after);
        if row.op == "enter" {
          // The new break is the separator; the rest are the ones that were left.
          let at = end_head.0 as usize - 1;
          assert_eq!(now[at], sep, "{what}: the new break");
          let tail = &now[at + 1..];
          assert_eq!(tail, &before[before.len() - tail.len()..], "{what}: tail");
          assert_breaks_kept(
            &before[..at.min(before.len())],
            &now[..at.min(before.len())],
            sep,
            &what,
          );
        } else {
          assert_breaks_kept(&before, &now, sep, &what);
        }
        assert_eq!(rig.with(|s| s.table.line_count()), row.lines.len() as u64);
      }
    }
  }
  #[test]
  fn indent_and_outdent_match_codemirror_for_every_fixture_row() {
    run_fixture(&["indent", "outdent"], 1 << 20);
    run_fixture(&["indent", "outdent"], 4);
  }
  #[test]
  fn enter_matches_codemirror_for_every_fixture_row() {
    run_fixture(&["enter"], 1 << 20);
    run_fixture(&["enter"], 4);
  }
  #[test]
  fn the_fixture_has_all_the_rows_the_rules_need() {
    let names: Vec<String> = fixture().into_iter().map(|r| r.name).collect();
    for needle in [
      "byte 0 takes no indentation",
      "the lower bound",
      "the upper bound",
      "exact count moves",
      "exact count does not move",
      "column 100",
      "U+3000, U+00A0 and U+FEFF",
      "U+0085",
      "empty lines",
      "lone CR",
      "ending at column 0",
    ] {
      assert!(names.iter().any(|n| n.contains(needle)), "no row {needle}");
    }
  }
  // --- windowed_reindent_first ---------------------------------------------------
  #[derive(serde::Deserialize)]
  struct ReindentRow {
    name: String,
    input: String,
    anchor: FixturePos,
    head: FixturePos,
    dispatched: bool,
    lines: Vec<String>,
    #[serde(rename = "resultAnchor")]
    result_anchor: FixturePos,
    #[serde(rename = "resultHead")]
    result_head: FixturePos,
  }
  fn reindent_fixture() -> Vec<ReindentRow> {
    serde_json::from_str(include_str!(
      "../../src/lib/util/__fixtures__/cm-reindent.json"
    ))
    .unwrap()
  }
  /// Block sizes that put an edge inside a multi-byte space, between `\r` and
  /// `\n`, and nowhere near either.
  const REINDENT_CHUNKS: [usize; 8] = [1, 2, 3, 4, 7, 16, 4096, 1 << 20];

  impl Rig {
    fn reindent(&self, a: (u64, u64), h: (u64, u64), chunk: usize) -> IndentResult {
      reindent_first_core(
        &self.state,
        ID,
        &pos(a),
        &pos(h),
        true,
        chunk,
        INTERVAL,
        &mut |_| {},
      )
      .unwrap()
    }
  }
  #[test]
  fn reindent_first_matches_codemirror_for_every_fixture_row() {
    for row in reindent_fixture() {
      for sep in ["\n", "\r\n", "\r"] {
        for min in [1u64 << 20, 4] {
          for chunk in REINDENT_CHUNKS {
            let what = format!("{} {sep:?} min {min} chunk {chunk}", row.name);
            let content = row.input.replace('\n', sep);
            let rig = Rig::new(content.as_bytes(), min);
            let before = breaks(&rig.whole());
            let r = rig.reindent(xy(&row.anchor), xy(&row.head), chunk);
            let after = rig.whole();
            assert_eq!(
              String::from_utf16(&norm(&after)).unwrap(),
              row.lines.join("\n"),
              "{what}: lines"
            );
            // An empty file has no line to number.
            if !after.is_empty() {
              assert_doc(&rig, &after, &what);
            }
            assert_eq!(
              (r.anchor.line, r.anchor.col),
              xy(&row.result_anchor),
              "{what}: anchor"
            );
            assert_eq!(
              (r.head.line, r.head.col),
              xy(&row.result_head),
              "{what}: head"
            );
            assert_eq!(!r.edits.is_empty(), row.dispatched, "{what}: edits");
            assert_eq!(breaks(&after), before, "{what}: breaks");
            if row.dispatched {
              let removed = (content.len() - after.len()) as u64;
              assert_eq!(r.edits.len(), 1, "{what}");
              assert_eq!((r.edits[0].start, r.edits[0].end), (0, removed), "{what}");
              assert_eq!(
                r.edits[0].len.unwrap_or(0) + r.edits[0].text.len() as u64,
                0
              );
              assert_eq!(r.total_bytes, after.len() as u64, "{what}: total");
            }
          }
        }
      }
    }
  }
  #[test]
  fn the_reindent_fixture_has_the_rows_the_rules_need() {
    let names: Vec<String> = reindent_fixture().into_iter().map(|r| r.name).collect();
    for needle in [
      "tabs",
      "U+00A0",
      "U+3000",
      "U+FEFF",
      "U+2028",
      "whole line",
      "an empty run",
      "a caret inside the run",
      "a range across lines",
      "a caret on line 2",
    ] {
      assert!(names.iter().any(|n| n.contains(needle)), "no row {needle}");
    }
  }
  #[test]
  fn one_undo_restores_the_whitespace_of_the_first_line() {
    for sep in ["\n", "\r\n", "\r"] {
      for min in [1u64 << 20, 4] {
        let content = format!("  \t\u{3000}abc{sep}  def{sep}x");
        let rig = Rig::new(content.as_bytes(), min);
        let r = rig.reindent((0, 6), (2, 1), CHUNK);
        assert_eq!(r.edits.len(), 1);
        assert_eq!((r.anchor.line, r.anchor.col), (0, 2), "{sep:?}");
        assert_eq!(rig.whole(), format!("abc{sep}  def{sep}x").as_bytes());
        rig.undo();
        assert_doc(&rig, content.as_bytes(), "undone");
        rig.redo();
        assert_eq!(rig.whole(), format!("abc{sep}  def{sep}x").as_bytes());
        assert_eq!(rig.with(|s| s.undo_stack.len()), 1, "one journal step");
      }
    }
  }
  #[test]
  fn an_empty_run_changes_nothing_and_makes_no_journal_step() {
    let rig = Rig::new(b"abc\n  def", 1 << 20);
    let marks = rig.marks();
    let r = rig.reindent((1, 5), (0, 2), CHUNK);
    assert!(r.edits.is_empty());
    assert_eq!((r.anchor, r.head), (pos((1, 5)), pos((0, 2))));
    assert_eq!(rig.marks(), marks);
    assert_eq!(rig.whole(), b"abc\n  def");
    assert_eq!(r.total_bytes, 9);
    assert_eq!(r.total_lines, 2);
  }
  #[test]
  fn a_run_longer_than_one_block_is_removed_whole_as_one_step() {
    let run = 5000usize;
    for min in [1u64 << 20, 64] {
      let content = format!("{}x\nabc\n", " ".repeat(run));
      let rig = Rig::new(content.as_bytes(), min);
      let r = rig.reindent((0, run as u64 + 1), (0, run as u64 + 1), CHUNK);
      assert_eq!(rig.whole(), b"x\nabc\n");
      assert_eq!((r.edits[0].start, r.edits[0].end), (0, run as u64));
      assert_eq!((r.head.line, r.head.col), (0, 1));
      if min == 64 {
        assert_eq!(rig.spill_files(), 1, "the removal");
      }
      assert_eq!(rig.with(|s| s.undo_stack.len()), 1, "one journal step");
      rig.undo();
      assert_doc(&rig, content.as_bytes(), "undone");
    }
  }
  #[test]
  fn a_run_that_is_the_whole_file_is_removed() {
    let rig = Rig::new(b" \t  ", 1 << 20);
    let r = rig.reindent((0, 4), (0, 4), 2);
    assert_eq!(rig.whole(), b"");
    assert_eq!((r.anchor, r.head), (pos((0, 0)), pos((0, 0))));
  }
  #[test]
  fn a_scan_over_a_long_run_holds_a_few_buffers() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("big.txt");
    let mut content = " ".repeat(32 << 20);
    content.push_str("x\ny\n");
    fs::write(&path, content).unwrap();
    let (table, _, fingerprint, index, digest) = build_table(&path).unwrap();
    let state = WindowedState::new(Some(dir.path().join("spills")));
    state.sessions.lock().unwrap().insert(
      ID,
      Session::new(table, path.clone(), fingerprint, index, digest),
    );
    let before = crate::test_alloc::live();
    crate::test_alloc::reset_peak();
    let result = reindent_first_core(
      &state,
      ID,
      &pos((0, 0)),
      &pos((1, 1)),
      true,
      SCAN_CHUNK,
      CHECKPOINT_INTERVAL,
      &mut |_| {},
    )
    .unwrap();
    let peak = crate::test_alloc::peak() - before;
    assert!(peak <= 4 << 20, "peak {peak}");
    assert_eq!(result.total_bytes, 4);
    assert_eq!((result.edits[0].start, result.edits[0].end), (0, 32 << 20));
    assert_eq!((result.head.line, result.head.col), (1, 1));
  }
  // --- windowed_enter ------------------------------------------------------------
  /// Bytes read by an Enter on the line of 5000 spaces after `head`, which is
  /// 400 lines.
  fn enter_reads(head: &str, spaces: usize) -> (u64, Rig) {
    let tail = "y\n".repeat(30_000);
    let content = format!("{head}{}x\n{tail}", " ".repeat(spaces));
    let rig = Rig::new(content.as_bytes(), 1 << 20);
    stats::reset();
    rig.enter((400, 1), (402, 0), "\n");
    (stats::get().total_read, rig)
  }
  #[test]
  fn the_exact_count_reads_no_more_than_three_times_the_whitespace() {
    // 400 lines of 10 CJK characters, then a line of 5000 spaces and `x`: between
    // the bounds, so the text before the line is counted.
    let head = "日日日日日日日日日日\n".repeat(400);
    let spaces = 5000u64;
    let b = head.len() as u64;
    assert!(spaces > b.div_ceil(3) && spaces <= b, "inside the bounds");
    let (exact, rig) = enter_reads(&head, spaces as usize);
    // The same Enter after short lines is above the upper bound: no count.
    // The twin cancels the other reads (whitespace scan, cursor, removal).
    let (plain, _) = enter_reads(&"a\n".repeat(400), spaces as usize);
    let counted = exact - plain;
    assert!(
      counted >= b,
      "the count read the text before the line: {counted}"
    );
    assert!(
      counted <= 3 * spaces + CHUNK as u64,
      "counted with {counted} bytes"
    );
    // 4401 <= 5000: the start moved to the line start.
    let whole = rig.whole();
    assert!(whole.starts_with(head.as_bytes()));
    assert_eq!(whole[head.len()], b'\n');
  }
  #[test]
  fn enter_in_a_crlf_file_saves_only_crlf() {
    let rig = Rig::new(b"x\r\n  y\r\nz\r\nw\r\n", 1 << 20);
    rig.enter((1, 1), (3, 0), "\r\n");
    rig.save();
    assert_all_crlf(&rig.saved());
    assert_eq!(rig.saved(), b"x\r\n \r\n  w\r\n");
  }
  #[test]
  fn an_enormous_indent_goes_through_a_spill() {
    let indent = 5000usize;
    let content = format!("{}x\nabc\nde\n", " ".repeat(indent));
    let rig = Rig::new(content.as_bytes(), 64);
    stats::reset();
    let result = rig.enter((0, 50), (2, 1), "\r\n");
    let seen = stats::get();
    assert!(seen.max_write <= CHUNK, "wrote {}", seen.max_write);
    assert_eq!(rig.spill_files(), 2, "the removal and the new text");
    assert_eq!(result.edits[0].text, "");
    assert_eq!(result.edits[0].len, Some(2 + indent as u64));
    let want = format!("\r\n{}e\n", " ".repeat(indent));
    assert_eq!(rig.whole(), want.as_bytes());
    assert_eq!(
      result.cursor,
      Pos {
        line: 1,
        col: indent as u64
      }
    );
    let undone = rig.undo();
    assert!(undone.reload_only);
    assert_doc(&rig, content.as_bytes(), "undone");
    rig.redo();
    assert_eq!(rig.whole(), want.as_bytes());
  }
  // --- windowed_indent_range -----------------------------------------------------

  fn is_js_space(c: char) -> bool {
    matches!(
      c,
      '\t' | '\u{b}' | '\u{c}' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
        ..='\u{200a}' | '\u{2028}' | '\u{2029}' | '\u{202f}' | '\u{205f}' | '\u{3000}' | '\u{feff}'
    )
  }
  /// One line after `indentMore` or `indentLess`.
  fn ref_line(line: &str, outdent: bool) -> String {
    if !outdent {
      return format!("  {line}");
    }
    let space: String = line.chars().take_while(|&c| is_js_space(c)).collect();
    if space.is_empty() {
      return line.to_string();
    }
    let mut col = 0usize;
    for c in space.chars() {
      col += if c == '\t' { 4 - col % 4 } else { 1 };
    }
    format!(
      "{}{}",
      " ".repeat(col.saturating_sub(2)),
      &line[space.len()..]
    )
  }
  /// `text` (breaks as `\n`) with lines `first..=last` indented or outdented.
  fn ref_indent(text: &str, outdent: bool, first: usize, last: usize) -> String {
    text
      .split('\n')
      .enumerate()
      .map(|(i, line)| {
        if (first..=last).contains(&i) {
          ref_line(line, outdent)
        } else {
          line.to_string()
        }
      })
      .collect::<Vec<_>>()
      .join("\n")
  }
  fn end_of(rig: &Rig) -> (u64, u64) {
    let end = rig.with(|s| end_pos(&s.table, CHUNK)).unwrap();
    (end.line, end.col)
  }
  /// A document whose lines carry assorted indentation.
  fn indented(lines: usize) -> Vec<u8> {
    let pads = [
      "",
      "  ",
      "    ",
      "\t",
      "\t\t",
      " \t",
      "   ",
      "\u{3000}",
      "\u{a0}\u{a0}x",
    ];
    (0..lines)
      .map(|i| {
        let end = ["\r\n", "\n", "\n", "\r\n"][i % 4];
        format!("{}row {i} 日本{end}", pads[i % pads.len()])
      })
      .collect::<String>()
      .into_bytes()
  }

  #[test]
  fn indent_and_outdent_a_whole_file_match_the_model_and_undo_and_redo() {
    let content = indented(400);
    for min in [CHUNK as u64, 1 << 20] {
      for outdent in [false, true] {
        for sep in ["\n", "\r\n"] {
          let rig = Rig::new(&content, min);
          let what = format!("min {min} outdent {outdent} {sep:?}");
          let before = String::from_utf16(&norm(&content)).unwrap();
          let last_line = starts(&content).len() - 1;
          let result = rig.indent((0, 0), end_of(&rig), outdent, sep, (0, 20));
          let after = rig.whole();
          // The last line is empty and the range ends at its column 0: left alone.
          let want = ref_indent(&before, outdent, 0, last_line - 1);
          assert_eq!(String::from_utf16(&norm(&after)).unwrap(), want, "{what}");
          assert_doc(&rig, &after, &what);
          assert_eq!(rig.with(|s| s.table.line_count()), (last_line + 1) as u64);
          assert_eq!(result.total_bytes, after.len() as u64);
          assert!(!result.clean);
          assert_eq!(rig.with(|s| s.undo_stack.len()), 1, "{what}");
          let undone = rig.undo();
          assert_eq!(undone.reload_only, min == CHUNK as u64, "{what}: reload");
          assert_doc(&rig, &content, &format!("{what}: undone"));
          assert!(undone.clean);
          rig.redo();
          assert_doc(&rig, &after, &format!("{what}: redone"));
        }
      }
    }
  }
  #[test]
  fn the_range_is_read_and_written_in_blocks() {
    let content = indented(500);
    let rig = Rig::new(&content, CHUNK as u64);
    stats::reset();
    rig.indent((0, 0), end_of(&rig), false, "\n", (0, 20));
    let seen = stats::get();
    assert!(
      seen.max_read <= CHUNK,
      "asked for {} at once",
      seen.max_read
    );
    assert!(seen.max_buf <= CHUNK, "held {} at once", seen.max_buf);
    assert!(seen.max_write <= CHUNK, "wrote {} at once", seen.max_write);
    assert!(seen.max_open <= 1, "{} handles open", seen.max_open);
    assert!(rig.spill_files() >= 2);
  }
  #[test]
  fn indenting_sixteen_mebibytes_holds_a_few_buffers() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("big.txt");
    let line = format!("{}\n", "x".repeat(63));
    fs::write(&path, line.repeat(1 << 18)).unwrap();
    for outdent in [false, true] {
      let (table, _, fingerprint, index, digest) = build_table(&path).unwrap();
      let state = WindowedState::new(Some(dir.path().join("spills")));
      state.sessions.lock().unwrap().insert(
        ID,
        Session::new(table, path.clone(), fingerprint, index, digest),
      );
      let before = crate::test_alloc::live();
      crate::test_alloc::reset_peak();
      let result = indent_range_core(
        &state,
        ID,
        &pos((0, 0)),
        &pos((1 << 18, 0)),
        outdent,
        "\n",
        (0, 2000),
        true,
        SCAN_CHUNK,
        CHECKPOINT_INTERVAL,
        &mut |_| {},
      )
      .unwrap();
      let peak = crate::test_alloc::peak() - before;
      assert!(peak <= 4 << 20, "outdent {outdent}: peak {peak}");
      if outdent {
        assert_eq!(result.generation, 0, "no line had a leading space");
      } else {
        assert_eq!(result.total_bytes, 64 * (1 << 18) + 2 * (1 << 18));
      }
    }
  }
  #[test]
  fn a_hundred_thousand_emptied_lines_after_lone_crs_are_one_piece_and_one_step() {
    let content = "\r  \n".repeat(100_000);
    for (sep, unit) in [("\n", "\n\n"), ("\r\n", "\r\n\n")] {
      let rig = Rig::new(content.as_bytes(), CHUNK as u64);
      let end = end_of(&rig);
      let result = rig.indent((0, 0), end, true, sep, (0, 10));
      let want = unit.repeat(100_000);
      assert_eq!(rig.whole(), want.as_bytes(), "{sep:?}");
      let pieces = rig.with(|s| (s.table.piece_count(), s.undo_stack.len(), s.table.add_len()));
      assert!(pieces.0 <= 3, "{} pieces", pieces.0);
      assert_eq!(pieces.1, 1);
      assert_eq!(pieces.2, 0);
      assert_eq!(result.total_lines, 200_001);
      assert_eq!(rig.with(|s| s.table.line_count()), 200_001);
      rig.undo();
      assert_eq!(rig.whole(), content.as_bytes());
    }
  }
  #[test]
  fn outdent_with_nothing_to_remove_changes_nothing() {
    let content = b"a\nb\r\nc\rd\n";
    let rig = Rig::new(content, CHUNK as u64);
    let before = rig.marks();
    let result = rig.indent((0, 0), (3, 1), true, "\n", (0, 10));
    assert_eq!(rig.marks(), before);
    assert_eq!(result.generation, before.2);
    assert!(result.edits.is_empty());
    assert_eq!((result.anchor.line, result.anchor.col), (0, 0));
    assert_eq!((result.head.line, result.head.col), (3, 1));
    assert!(result.clean);
    assert_eq!(rig.whole(), content);
    assert_eq!(rig.spill_files(), 0, "the unused spill is gone");
    // The same in a file big enough to spill.
    let big = doc(300);
    let rig = Rig::new(&big, CHUNK as u64);
    let before = rig.marks();
    rig.indent((0, 0), end_of(&rig), true, "\n", (0, 10));
    assert_eq!(rig.marks(), before);
    assert_eq!(rig.spill_files(), 0);
  }
  #[test]
  fn an_indent_makes_the_session_dirty_and_a_save_and_an_undo_clean_it() {
    for min in [CHUNK as u64, 1 << 20] {
      let content = doc(120);
      let rig = Rig::new(&content, min);
      assert!(rig.with(|s| s.clean()));
      let result = rig.indent((0, 0), end_of(&rig), false, "\n", (0, 10));
      assert!(!result.clean);
      assert!(!rig.with(|s| s.clean()));
      rig.save();
      assert!(rig.with(|s| s.clean()));
      let saved = rig.whole();
      let again = rig.indent((0, 0), end_of(&rig), false, "\n", (0, 10));
      assert!(!again.clean);
      let undone = rig.undo();
      assert!(undone.clean, "back at the saved state");
      assert_eq!(rig.whole(), saved);
      let undone = rig.undo();
      assert!(!undone.clean);
      assert_eq!(rig.whole(), content);
    }
  }
  #[test]
  fn the_first_indent_after_a_save_holds_its_rewrite_in_one_undo_step() {
    // The range starts after a lone CR and its first line is emptied.
    let content = format!("head\r{}", "  \n".repeat(60)).into_bytes();
    for sep in ["\n", "\r\n"] {
      let rig = Rig::new(&content, CHUNK as u64);
      rig.range((0, 4), (0, 4), "!", sep);
      rig.save();
      let saved = rig.whole();
      let depth = rig.with(|s| s.undo_stack.len());
      let result = rig.with(|s| s.generation);
      let end = end_of(&rig);
      let out = indent_range_core(
        &rig.state,
        ID,
        &pos((1, 0)),
        &pos(end),
        true,
        sep,
        (0, 10),
        false,
        CHUNK,
        INTERVAL,
        &mut |_| {},
      )
      .unwrap();
      assert!(out.generation > result);
      let after = rig.whole();
      let want = ref_indent(&String::from_utf16(&norm(&saved)).unwrap(), true, 1, 60);
      assert_eq!(String::from_utf16(&norm(&after)).unwrap(), want, "{sep:?}");
      assert_doc(&rig, &after, "indented");
      assert_eq!(
        rig.with(|s| s.undo_stack.len()),
        depth + 1,
        "a step of its own"
      );
      rig.undo();
      assert_doc(&rig, &saved, "one undo");
      assert!(rig.with(|s| s.clean()));
    }
  }
  #[test]
  fn the_edits_of_an_indent_map_the_offsets_of_the_window_exactly() {
    let content = indented(200);
    for outdent in [false, true] {
      for sep in ["\n", "\r\n"] {
        let rig = Rig::new(&content, CHUNK as u64);
        let (w0, w1) = (50usize, 60usize);
        let st = starts(&content);
        let result = rig.indent((20, 0), (180, 3), outdent, sep, (w0 as u64, w1 as u64));
        let after = rig.whole();
        let new_st = starts(&after);
        assert!(
          result.edits.len() <= (w1 - w0) + 2,
          "{} edits",
          result.edits.len()
        );
        for line in w0..w1 {
          let old = String::from_utf8_lossy(&content[st[line] as usize..]).to_string();
          let ws: usize = old
            .chars()
            .take_while(|&c| is_js_space(c))
            .map(char::len_utf8)
            .sum();
          let fresh = String::from_utf8_lossy(&after[new_st[line] as usize..]).to_string();
          // The first byte that is no indentation, before and after.
          let (from, to) = if outdent {
            let spaces = fresh.chars().take_while(|&c| c == ' ').count();
            (st[line] + ws as u64, new_st[line] + spaces as u64)
          } else {
            (st[line], new_st[line] + 2)
          };
          for p in from..from + 10 {
            assert_eq!(
              front_through(p, &result.edits),
              to + (p - from),
              "outdent {outdent} {sep:?} line {line} offset {p}"
            );
          }
        }
        // Outside the range everything moves by what the range grew by.
        let grew = after.len() as i64 - content.len() as i64;
        let past = st[181] + 1;
        assert_eq!(
          front_through(past, &result.edits),
          (past as i64 + grew) as u64
        );
        assert_eq!(front_through(st[5], &result.edits), st[5]);
      }
    }
  }
  // --- the phases ----------------------------------------------------------------
  /// Run `pass` with `between` stopped just before block `at`, run `other` on a
  /// thread of its own meanwhile, and say whether `other` had finished by the time
  /// the pass was let go.
  fn paused<T: Send, R: Send>(
    at: usize,
    pass: impl FnOnce(&mut dyn FnMut(usize)) -> T + Send,
    other: impl FnOnce() -> R + Send,
  ) -> (T, R, bool) {
    let (done, r, early, ()) = paused_probe(at, pass, other, || ());
    (done, r, early)
  }
  /// `paused`, and `probe` run on this thread while the pass is stopped.
  fn paused_probe<T: Send, R: Send, Q>(
    at: usize,
    pass: impl FnOnce(&mut dyn FnMut(usize)) -> T + Send,
    other: impl FnOnce() -> R + Send,
    probe: impl FnOnce() -> Q,
  ) -> (T, R, bool, Q) {
    let (paused_tx, paused_rx) = std::sync::mpsc::channel::<()>();
    let (resume_tx, resume_rx) = std::sync::mpsc::channel::<()>();
    let finished = AtomicBool::new(false);
    std::thread::scope(|scope| {
      let pass = scope.spawn(move || {
        let mut hook = |block: usize| {
          if block == at {
            paused_tx.send(()).unwrap();
            resume_rx.recv().unwrap();
          }
        };
        pass(&mut hook)
      });
      let reached = paused_rx
        .recv_timeout(std::time::Duration::from_secs(20))
        .is_ok();
      if !reached {
        let _ = resume_tx.send(());
      }
      assert!(reached, "the pass never stopped before block {at}");
      let seen = probe();
      let finished = &finished;
      let waiter = scope.spawn(move || {
        let r = other();
        finished.store(true, Ordering::SeqCst);
        r
      });
      std::thread::sleep(std::time::Duration::from_millis(300));
      let early = finished.load(Ordering::SeqCst);
      resume_tx.send(()).unwrap();
      let done = pass.join().unwrap();
      (done, waiter.join().unwrap(), early, seen)
    })
  }
  /// The generation of session `ID` now, or `None` while its lock is held.
  fn generation_now(rig: &Rig) -> Option<u64> {
    let map = rig.state.sessions.try_lock().ok()?;
    Some(map.get(&ID).unwrap().generation)
  }
  fn read_other(rig: &Rig) -> u64 {
    let map = rig.state.lock_idle(OTHER).unwrap();
    let session = map.get(&OTHER).unwrap();
    read_window_result(&session.table, 0, 3, &WindowRequest::default(), SCAN_CHUNK)
      .unwrap()
      .total_bytes
  }
  fn wait_on_session(rig: &Rig) {
    drop(rig.state.lock_idle(ID).unwrap());
  }

  #[test]
  fn another_session_reads_while_a_removal_is_copied_and_this_one_waits() {
    let content = doc(300);
    let rig = Rig::new(&content, CHUNK as u64);
    rig.open(OTHER, "b.txt", b"other\nfile\n");
    let (result, total, early) = paused(
      4,
      |between| {
        replace_range_core(
          &rig.state,
          ID,
          &pos((10, 0)),
          &pos((400, 0)),
          "",
          "\n",
          true,
          CHUNK,
          INTERVAL,
          between,
        )
      },
      || read_other(&rig),
    );
    result.unwrap();
    assert_eq!(total, 11);
    assert!(early, "the other session must not wait for the copy");
    let (result, (), early) = paused(
      4,
      |between| {
        indent_range_core(
          &rig.state,
          ID,
          &pos((0, 0)),
          &pos((50, 0)),
          false,
          "\n",
          (0, 10),
          true,
          CHUNK,
          INTERVAL,
          between,
        )
      },
      || wait_on_session(&rig),
    );
    result.unwrap();
    assert!(!early, "this session waits for the pass");
    // The same for Enter.
    let (result, total, early) = paused(
      4,
      |between| {
        enter_core(
          &rig.state,
          ID,
          &pos((0, 0)),
          &pos((60, 0)),
          "\n",
          true,
          CHUNK,
          INTERVAL,
          between,
        )
      },
      || read_other(&rig),
    );
    result.unwrap();
    assert_eq!(total, 11);
    assert!(early);
  }
  #[test]
  fn another_session_reads_while_an_indent_copies_its_removal() {
    // 100 lines of 8 bytes: one block locates the anchor, 50 blocks stream the
    // range, and the next 50 copy it to the removal spill; stop in the copy.
    let content = "abcdefg\n".repeat(100);
    let rig = Rig::new(content.as_bytes(), CHUNK as u64);
    rig.open(OTHER, "b.txt", b"other\nfile\n");
    let before = generation_now(&rig);
    let (result, total, early, at_pause) = paused_probe(
      60,
      |between| {
        indent_range_core(
          &rig.state,
          ID,
          &pos((0, 0)),
          &pos((100, 0)),
          false,
          "\n",
          (0, 10),
          true,
          CHUNK,
          INTERVAL,
          between,
        )
      },
      || read_other(&rig),
      || (generation_now(&rig), rig.spill_files()),
    );
    result.unwrap();
    assert_eq!(total, 11);
    assert!(
      early,
      "the other session must not wait for the removal copy"
    );
    assert_eq!(
      at_pause.0, before,
      "stopped before the install, with the lock free"
    );
    assert_eq!(
      at_pause.1, 2,
      "the result spill is written and the removal file is open"
    );
  }
  /// A document with one very long line, `line`, and where in it a position sits.
  fn long_line_rig() -> Rig {
    let content = format!("first\n{}\nlast\n", "日x".repeat(900));
    let rig = Rig::new(content.as_bytes(), 1 << 20);
    rig.open(OTHER, "b.txt", b"other\nfile\n");
    rig
  }
  #[test]
  fn converting_a_position_in_a_long_line_does_not_hold_the_lock() {
    // The first block read while converting is block 0; stop at the third.
    let rig = long_line_rig();
    let far = (1u64, 1500u64);
    let before = generation_now(&rig);
    let (result, total, early, at_pause) = paused_probe(
      2,
      |between| {
        replace_range_core(
          &rig.state,
          ID,
          &pos(far),
          &pos((2, 2)),
          "z",
          "\n",
          true,
          CHUNK,
          INTERVAL,
          between,
        )
      },
      || read_other(&rig),
      || generation_now(&rig),
    );
    result.unwrap();
    assert_eq!(total, 11);
    assert!(early, "replace_range converts without the lock");
    assert_eq!(
      at_pause, before,
      "replace_range: stopped before the install, with the lock free"
    );
    let rig = long_line_rig();
    let before = generation_now(&rig);
    let (result, total, early, at_pause) = paused_probe(
      2,
      |between| {
        enter_core(
          &rig.state,
          ID,
          &pos(far),
          &pos((2, 2)),
          "\n",
          true,
          CHUNK,
          INTERVAL,
          between,
        )
      },
      || read_other(&rig),
      || generation_now(&rig),
    );
    result.unwrap();
    assert_eq!(total, 11);
    assert!(early, "enter converts without the lock");
    assert_eq!(
      at_pause, before,
      "enter: stopped before the install, with the lock free"
    );
    let rig = long_line_rig();
    rig.with(|s| s.apply(put(0, "x"), true, None).unwrap());
    let before = generation_now(&rig);
    let (result, total, early, at_pause) = paused_probe(
      2,
      |between| {
        history_tracked_core(
          &rig.state,
          ID,
          false,
          &[pos(far), pos((2, 2))],
          CHUNK,
          INTERVAL,
          between,
        )
      },
      || read_other(&rig),
      || generation_now(&rig),
    );
    result.unwrap();
    assert_eq!(total, 11);
    assert!(early, "a tracked undo converts without the lock");
    assert_eq!(
      at_pause, before,
      "a tracked undo: stopped before the install, with the lock free"
    );
    let rig = long_line_rig();
    let before = generation_now(&rig);
    let (result, total, early, at_pause) = paused_probe(
      2,
      |between| {
        indent_range_core(
          &rig.state,
          ID,
          &pos(far),
          &pos((2, 2)),
          false,
          "\n",
          (0, 3),
          true,
          CHUNK,
          INTERVAL,
          between,
        )
      },
      || read_other(&rig),
      || generation_now(&rig),
    );
    result.unwrap();
    assert_eq!(total, 11);
    assert!(early, "indent converts without the lock");
    assert_eq!(
      at_pause, before,
      "indent: stopped before the install, with the lock free"
    );
  }
  #[test]
  fn every_block_of_the_conversions_goes_through_between() {
    // The far end lies 3000 bytes into a line: finding it takes that many blocks,
    // and converting it back after the change takes as many again.
    let far = (1u64, 1500u64);
    let far_blocks = 3001usize.div_ceil(CHUNK);
    let rig = long_line_rig();
    let mut n = 0;
    replace_range_core(
      &rig.state,
      ID,
      &pos(far),
      &pos((2, 2)),
      "z",
      "\n",
      true,
      CHUNK,
      INTERVAL,
      &mut |_| n += 1,
    )
    .unwrap();
    assert!(n >= 2 * far_blocks, "replace_range: {n} blocks");
    let rig = long_line_rig();
    let mut n = 0;
    enter_core(
      &rig.state,
      ID,
      &pos(far),
      &pos((2, 2)),
      "\n",
      true,
      CHUNK,
      INTERVAL,
      &mut |_| n += 1,
    )
    .unwrap();
    assert!(n >= far_blocks, "enter: {n} blocks");
    let rig = long_line_rig();
    rig.with(|s| s.apply(put(0, "x"), true, None).unwrap());
    let mut n = 0;
    history_tracked_core(
      &rig.state,
      ID,
      false,
      &[pos(far), pos((2, 2))],
      CHUNK,
      INTERVAL,
      &mut |_| n += 1,
    )
    .unwrap();
    assert!(n >= 2 * far_blocks, "tracked undo: {n} blocks");
    // The range is 3606 bytes: its blocks come on top of both conversions.
    let rig = long_line_rig();
    let stream_blocks = 3606usize.div_ceil(CHUNK);
    let mut n = 0;
    indent_range_core(
      &rig.state,
      ID,
      &pos(far),
      &pos((2, 2)),
      false,
      "\n",
      (0, 3),
      true,
      CHUNK,
      INTERVAL,
      &mut |_| n += 1,
    )
    .unwrap();
    assert!(n >= 2 * far_blocks + stream_blocks, "indent: {n} blocks");
  }
  fn put(at: u64, text: &str) -> Vec<Edit> {
    vec![Edit {
      start: at,
      end: at,
      text: text.to_string(),
      keep_start: false,
      cascade: false,
    }]
  }
  #[test]
  fn the_result_is_converted_without_the_lock_too() {
    // The cursor of the result lies far into a long line: its conversion takes
    // blocks of its own, and the last block is read after the install.
    let content = format!("a\n{}\n", "x".repeat(4000));
    let rig = Rig::new(content.as_bytes(), 1 << 20);
    rig.open(OTHER, "b.txt", b"other\nfile\n");
    let (result, total, early) = paused(
      100,
      |between| {
        replace_range_core(
          &rig.state,
          ID,
          &pos((1, 10)),
          &pos((1, 10)),
          &"y".repeat(3000),
          "\n",
          true,
          CHUNK,
          INTERVAL,
          between,
        )
      },
      || read_other(&rig),
    );
    let result = result.unwrap();
    assert_eq!(total, 11);
    assert!(early, "the cursor is converted without the lock");
    assert_eq!(result.cursor, Pos { line: 1, col: 3010 });
    assert!(!rig.with(|s| s.busy));
  }
  // --- no folder to spill to -----------------------------------------------------

  #[test]
  fn without_a_folder_a_long_removal_is_refused_and_the_table_is_unchanged() {
    let content = doc(120_000);
    assert!(content.len() as u64 > spill::SPILL_MIN * 2);
    let rig = Rig::without_folder(&content);
    let before = rig.marks();
    let live = crate::test_alloc::live();
    crate::test_alloc::reset_peak();
    let err = rig.try_range((10, 0), (200_000, 0), "", "\n").unwrap_err();
    assert_eq!(err, no_folder());
    let err = rig
      .try_indent((0, 0), (200_000, 0), false, "\n", (0, 10), &mut |_| {})
      .unwrap_err();
    assert_eq!(err, no_folder());
    assert!(crate::test_alloc::peak() - live <= 1 << 20);
    assert_eq!(rig.marks(), before);
    assert_eq!(rig.whole(), content);
    // So is a text longer than that.
    let rig = Rig::without_folder(&content);
    let before = rig.marks();
    let long = "x".repeat(spill::SPILL_MIN as usize + 1);
    assert_eq!(
      rig.try_range((1, 0), (1, 0), &long, "\n").unwrap_err(),
      no_folder()
    );
    assert_eq!(rig.marks(), before);
    // An Enter whose indent would not fit in memory is refused as well.
    let wide = format!("{}x\nabc\n", " ".repeat(spill::SPILL_MIN as usize + 10));
    let rig = Rig::without_folder(wide.as_bytes());
    let before = rig.marks();
    let err = enter_core(
      &rig.state,
      ID,
      &pos((0, 50)),
      &pos((1, 1)),
      "\n",
      true,
      CHUNK,
      INTERVAL,
      &mut |_| {},
    )
    .unwrap_err();
    assert_eq!(err, no_folder());
    assert_eq!(rig.marks(), before);
    // Small changes still work.
    let rig = Rig::without_folder(&doc(50));
    rig.range((1, 0), (3, 0), "x", "\n");
    rig.indent((0, 0), (20, 0), false, "\n", (0, 10));
    rig.enter((2, 1), (4, 0), "\n");
  }
  // --- the selection a change carries along --------------------------------------
  /// Hits of `needle` in `flat`, leftmost, non-overlapping: `(start, end)`.
  fn hits_of(flat: &[u8], needle: &[u8]) -> Vec<(u64, u64)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i + needle.len() <= flat.len() {
      if &flat[i..i + needle.len()] == needle {
        out.push((i as u64, (i + needle.len()) as u64));
        i += needle.len();
      } else {
        i += 1;
      }
    }
    out
  }
  fn pos_of(flat: &[u8], offset: u64) -> Pos {
    let units = norm(&flat[..offset as usize]);
    let (line, col) = where_is(&units, units.len());
    Pos { line, col }
  }
  fn pair(p: &Pos) -> (u64, u64) {
    (p.line, p.col)
  }
  fn offset_of(flat: &[u8], p: &Pos) -> u64 {
    at(&norm(flat), p.line, p.col) as u64
  }
  /// The selections to follow: cursors, both directions, and ends inside a hit.
  fn selections(flat: &[u8]) -> Vec<[u64; 2]> {
    let hits = hits_of(flat, b"foo");
    let (a, b) = (hits[1], hits[4]);
    vec![
      [3, 3],
      [a.0, b.1],
      [b.1, a.0],
      [a.0 + 1, b.0 + 2],
      [b.0 + 2, a.0 + 1],
      [a.0 + 1, a.0 + 2],
      [a.0 + 2, a.0 + 1],
      [a.0 + 1, a.0 + 1],
      [0, flat.len() as u64],
    ]
  }
  fn tracked_doc() -> Vec<u8> {
    "foo bar foo\nbaz foo foo\nqux foo\nfoo foo foo\nlast foo"
      .as_bytes()
      .to_vec()
  }

  #[test]
  fn replace_all_returns_the_tracked_selection_as_selection_range_map_would() {
    let content = tracked_doc();
    let hits = hits_of(&content, b"foo");
    for repl in ["quux\nX", "", "f", "foooo"] {
      let replaces: Vec<(u64, u64, u64)> = hits
        .iter()
        .map(|&(s, e)| (s, e, repl.len() as u64))
        .collect();
      let sections = sections_of(&replaces, content.len() as u64);
      for ends in selections(&content) {
        let rig = Rig::new(&content, 1 << 20);
        let tmp = rig.dir.path().join("lists");
        let track = [pos_of(&content, ends[0]), pos_of(&content, ends[1])];
        let out = replace_all_tracked_core(
          &rig.state,
          &tmp,
          ID,
          "foo",
          true,
          repl,
          "\n",
          CHUNK,
          INTERVAL,
          &mut |_| {},
          Some(&track),
        )
        .unwrap();
        let after = rig.whole();
        let want = cm_map_selection(&sections, ends[0], ends[1]);
        let tracked = out.tracked.expect("tracked");
        assert_eq!(
          [
            offset_of(&after, &tracked[0]),
            offset_of(&after, &tracked[1])
          ],
          want,
          "repl {repl:?} selection {ends:?}"
        );
        // Undo and redo of the replace follow the selection the same way.
        let map_back = |sections: &[(u64, Option<u64>)], ends: [u64; 2]| {
          cm_map_selection(sections, ends[0], ends[1])
        };
        let post_hits: Vec<(u64, u64, u64)> = {
          let mut shift = 0i64;
          hits
            .iter()
            .map(|&(s, e)| {
              let start = (s as i64 + shift) as u64;
              shift += repl.len() as i64 - (e - s) as i64;
              (start, start + repl.len() as u64, 3)
            })
            .collect()
        };
        let inverse = sections_of(&post_hits, after.len() as u64);
        let now = [
          offset_of(&after, &tracked[0]),
          offset_of(&after, &tracked[1]),
        ];
        let undone = history_tracked_core(
          &rig.state,
          ID,
          false,
          &[tracked[0], tracked[1]],
          CHUNK,
          INTERVAL,
          &mut |_| {},
        )
        .unwrap();
        let back = undone.tracked.expect("tracked");
        assert_eq!(
          [
            offset_of(&rig.whole(), &back[0]),
            offset_of(&rig.whole(), &back[1])
          ],
          map_back(&inverse, now),
          "undo repl {repl:?} selection {ends:?}"
        );
        let here = [
          offset_of(&rig.whole(), &back[0]),
          offset_of(&rig.whole(), &back[1]),
        ];
        let redone = history_tracked_core(
          &rig.state,
          ID,
          true,
          &[back[0], back[1]],
          CHUNK,
          INTERVAL,
          &mut |_| {},
        )
        .unwrap();
        let again = redone.tracked.expect("tracked");
        assert_eq!(
          [
            offset_of(&rig.whole(), &again[0]),
            offset_of(&rig.whole(), &again[1])
          ],
          cm_map_selection(&sections, here[0], here[1]),
          "redo repl {repl:?} selection {ends:?}"
        );
      }
    }
  }
  #[test]
  fn undo_and_redo_of_a_spilled_group_return_the_tracked_selection() {
    let content = tracked_doc();
    for ends in selections(&content) {
      let rig = Rig::new(&content, 8);
      // Delete from the first line into the third.
      let (s, e) = (4u64, 30u64);
      rig.range((0, 4), pair(&pos_of(&content, e)), "", "\n");
      assert!(rig.spill_files() > 0);
      let gone = rig.whole();
      // Undo puts the text back: an insertion at `s` of `e - s` bytes.
      let sections = sections_of(&[(s, s, e - s)], gone.len() as u64);
      let ends_now = [
        ends[0].min(gone.len() as u64),
        ends[1].min(gone.len() as u64),
      ];
      let track = [pos_of(&gone, ends_now[0]), pos_of(&gone, ends_now[1])];
      let undone =
        history_tracked_core(&rig.state, ID, false, &track, 8, INTERVAL, &mut |_| {}).unwrap();
      assert!(undone.reload_only);
      let back = undone.tracked.expect("tracked");
      assert_eq!(
        [
          offset_of(&rig.whole(), &back[0]),
          offset_of(&rig.whole(), &back[1])
        ],
        cm_map_selection(&sections, ends_now[0], ends_now[1]),
        "undo {ends:?}"
      );
      // Redo takes it out again.
      let sections = sections_of(&[(s, e, 0)], content.len() as u64);
      let here = [
        offset_of(&rig.whole(), &back[0]),
        offset_of(&rig.whole(), &back[1]),
      ];
      let redone =
        history_tracked_core(&rig.state, ID, true, &back, 8, INTERVAL, &mut |_| {}).unwrap();
      let forth = redone.tracked.expect("tracked");
      assert_eq!(
        [
          offset_of(&rig.whole(), &forth[0]),
          offset_of(&rig.whole(), &forth[1])
        ],
        cm_map_selection(&sections, here[0], here[1]),
        "redo {ends:?}"
      );
    }
  }
  #[test]
  fn a_plain_undo_with_a_typed_group_maps_the_selection_through_its_edits() {
    let content = tracked_doc();
    let rig = Rig::new(&content, 1 << 20);
    rig.with(|s| s.apply(put(4, "inserted"), true, None).unwrap());
    let typed = rig.whole();
    let track = [pos_of(&typed, 6), pos_of(&typed, 20)];
    let out =
      history_tracked_core(&rig.state, ID, false, &track, CHUNK, INTERVAL, &mut |_| {}).unwrap();
    let sections = sections_of(&[(4, 12, 0)], typed.len() as u64);
    let want = cm_map_selection(&sections, 6, 20);
    let back = out.tracked.expect("tracked");
    assert_eq!(
      [
        offset_of(&rig.whole(), &back[0]),
        offset_of(&rig.whole(), &back[1])
      ],
      want
    );
    assert!(!out.reload_only);
    // Without `track` the result has none.
    let plain = rig.redo();
    assert!(plain.tracked.is_none());
    assert!(!rig.with(|s| s.busy));
  }
  #[test]
  fn the_tracked_field_is_left_out_of_the_json_when_there_is_none() {
    let rig = Rig::new(b"abc\n", 1 << 20);
    rig.with(|s| s.apply(put(0, "x"), true, None).unwrap());
    let json = serde_json::to_value(rig.undo()).unwrap();
    assert!(json.get("tracked").is_none());
  }
  // --- replace_with_spill --------------------------------------------------------

  fn spill_of(rig: &Rig, bytes: &[u8]) -> SpillRef {
    let ctx = rig.state.pass_ctx(CHUNK, INTERVAL).unwrap();
    let mut builder = ctx.builder().unwrap();
    builder.write_all(bytes).unwrap();
    SpillRef {
      file: builder.finish().unwrap(),
      start: 0,
      len: bytes.len() as u64,
    }
  }
  fn swap(rig: &Rig, start: u64, end: u64, bytes: &[u8]) -> SpillSwap {
    SpillSwap {
      start,
      end,
      inserted: spill_of(rig, bytes),
      pre: None,
      removed: None,
    }
  }
  #[test]
  fn replace_with_spill_gives_the_content_a_new_state_and_one_undo_step() {
    let content = doc(100);
    let rig = Rig::new(&content, 16);
    let ctx = rig.state.pass_ctx(CHUNK, INTERVAL);
    let (before, generation) = rig.with(|s| (s.state_id, s.generation));
    assert!(rig.with(|s| s.clean()));
    let new = "inserted text\r\nof several lines\n".repeat(3);
    let st = starts(&content);
    let stats_after = rig
      .with(|s| {
        s.replace_with_spill(
          swap(&rig, st[1], st[20], new.as_bytes()),
          true,
          ctx.as_ref(),
        )
      })
      .unwrap();
    assert!(!stats_after.clean, "a changed content is not the saved one");
    assert_eq!(stats_after.generation, generation + 1);
    rig.with(|s| {
      assert_ne!(s.state_id, before);
      assert!(!s.seal_group);
      assert_eq!(s.undo_stack.len(), 1);
      assert!(s.redo_stack.is_empty());
    });
    let mut want = content.clone();
    want.splice(st[1] as usize..st[20] as usize, new.bytes());
    assert_doc(&rig, &want, "replaced");
    rig.save();
    assert!(rig.with(|s| s.clean()));
    let undone = rig.undo();
    assert!(!undone.clean);
    assert_doc(&rig, &content, "undone");
    let redone = rig.redo();
    assert!(redone.clean, "back at the saved content");
    assert_doc(&rig, &want, "redone");
  }
  #[test]
  fn a_failure_to_build_the_removal_leaves_the_table_the_journal_and_the_state_alone() {
    let content = doc(100);
    let rig = Rig::new(&content, 16);
    let ctx = rig.state.pass_ctx(CHUNK, INTERVAL);
    rig.with(|s| s.apply(put(3, "typed"), true, None).unwrap());
    let before = rig.marks();
    let table = rig.with(|s| (s.table.add_len(), s.table.spills_registered()));
    let typed = rig.whole();
    // The run is the first spill file made, the removal the second.
    let inserted = spill_of(&rig, b"0123456789abcdef0123456789abcdef");
    stats::fail_create_at(1);
    let err = rig
      .with(|s| {
        s.replace_with_spill(
          SpillSwap {
            start: starts(&typed)[2],
            end: starts(&typed)[30],
            inserted,
            pre: None,
            removed: None,
          },
          true,
          ctx.as_ref(),
        )
      })
      .unwrap_err();
    stats::fail_create_at(0);
    assert_eq!(err, "injected spill failure");
    assert_eq!(rig.marks(), before);
    assert_eq!(
      rig.with(|s| (s.table.add_len(), s.table.spills_registered())),
      table
    );
    assert_doc(&rig, &typed, "unchanged");
    assert!(rig.with(|s| s.undo_stack.last().is_some()));
    assert_eq!(rig.spill_files(), 0, "nothing left behind");
  }
  #[test]
  fn an_indent_whose_second_spill_cannot_be_made_changes_nothing() {
    let content = doc(300);
    let rig = Rig::new(&content, 16);
    let before = rig.marks();
    // The result is the first file, the removal the second.
    stats::fail_create_at(2);
    let err = rig
      .try_indent((0, 0), end_of(&rig), false, "\n", (0, 10), &mut |_| {})
      .unwrap_err();
    stats::fail_create_at(0);
    assert_eq!(err, "injected spill failure");
    assert_eq!(rig.marks(), before);
    assert_doc(&rig, &content, "unchanged");
    assert_eq!(rig.spill_files(), 0, "nothing left behind");
  }
  #[test]
  fn an_empty_selection_and_a_selection_inside_one_line_indent_that_line() {
    let rig = Rig::new(b"a\nb\nc\n", 1 << 20);
    let result = rig.indent((1, 1), (1, 1), false, "\n", (0, 5));
    assert_eq!(rig.whole(), b"a\n  b\nc\n");
    assert_eq!((result.anchor.line, result.anchor.col), (1, 3));
    assert_eq!((result.head.line, result.head.col), (1, 3));
    let result = rig.indent((1, 2), (1, 3), true, "\n", (0, 5));
    assert_eq!(rig.whole(), b"a\nb\nc\n");
    assert_eq!((result.anchor.line, result.anchor.col), (1, 0));
    assert_eq!((result.head.line, result.head.col), (1, 1));
    // An empty last line is a line too.
    let rig = Rig::new(b"a\n", 1 << 20);
    rig.indent((1, 0), (1, 0), false, "\n", (0, 5));
    assert_eq!(rig.whole(), b"a\n  ");
  }
  #[test]
  fn a_tracked_replace_all_without_a_hit_keeps_the_selection_and_an_empty_undo_fails_cleanly() {
    let content = tracked_doc();
    let rig = Rig::new(&content, 1 << 20);
    let track = [pos_of(&content, 5), pos_of(&content, 30)];
    let out = replace_all_tracked_core(
      &rig.state,
      &rig.dir.path().join("lists"),
      ID,
      "nomatch",
      true,
      "x",
      "\n",
      CHUNK,
      INTERVAL,
      &mut |_| {},
      Some(&track),
    )
    .unwrap();
    assert_eq!(out.count, 0);
    assert_eq!(out.tracked, Some(track));
    let err = history_tracked_core(&rig.state, ID, false, &track, CHUNK, INTERVAL, &mut |_| {})
      .unwrap_err();
    assert_eq!(err, NOTHING_TO_UNDO);
    assert!(!rig.with(|s| s.busy));
    assert!(rig.state.lock_idle(ID).is_ok());
  }
  // --- clip_copy_session -----------------------------------------------------
  /// Lines of CRLF and LF text with multi-byte characters, a lone CR, an emoji,
  /// and a last line with no break.
  fn clip_doc() -> Vec<u8> {
    let mut content = doc(700);
    content.extend_from_slice("lone\rcr \u{1F600} end\r".as_bytes());
    content.extend_from_slice("tail".as_bytes());
    content
  }
  fn clip_dir(rig: &Rig) -> std::path::PathBuf {
    rig.dir.path().join("spills")
  }
  fn clip_files(rig: &Rig) -> Vec<std::path::PathBuf> {
    fs::read_dir(clip_dir(rig)).map_or_else(
      |_| Vec::new(),
      |entries| {
        entries
          .flatten()
          .filter(|e| e.file_name().to_string_lossy().starts_with("clip-"))
          .map(|e| e.path())
          .collect()
      },
    )
  }
  fn try_clip(
    rig: &Rig,
    a: (u64, u64),
    h: (u64, u64),
    linewise: bool,
    between: &mut dyn FnMut(usize),
  ) -> Result<Written, String> {
    clip_copy_session_core(
      &rig.state,
      ID,
      &pos(a),
      &pos(h),
      linewise,
      CHUNK,
      INTERVAL,
      between,
    )
  }
  /// The offsets of two ends, read the plain way.
  fn offsets_of(rig: &Rig, a: (u64, u64), h: (u64, u64)) -> (usize, usize) {
    rig.with(|s| {
      let (x, y) = (
        pos_to_offset(&s.table, a.0, a.1).unwrap(),
        pos_to_offset(&s.table, h.0, h.1).unwrap(),
      );
      (x.min(y) as usize, x.max(y) as usize)
    })
  }
  #[test]
  fn a_clip_holds_the_text_between_the_ends_exactly() {
    let content = clip_doc();
    let rig = Rig::new(&content, 1 << 20);
    let end = end_of(&rig);
    let cases = [
      ((0, 0), end),
      (end, (0, 0)),
      ((3, 2), (1400, 3)),
      ((10, 0), (10, 0)),
      ((1399, 4), (1401, 6)),
      ((700, 0), (1300, 9)),
      ((1400, 2), (1400, 8)),
    ];
    for (a, h) in cases {
      let made = try_clip(&rig, a, h, false, &mut |_| {}).unwrap();
      let (x, y) = offsets_of(&rig, a, h);
      let want = &content[x..y];
      assert_eq!(fs::read(&made.path).unwrap(), want, "{a:?} to {h:?}");
      let text = String::from_utf8(want.to_vec()).unwrap();
      assert_eq!(made.info.bytes, want.len() as u64);
      assert_eq!(made.info.utf16_len, text.encode_utf16().count() as u64);
      let lines = match want.len() {
        0 => 0,
        _ => crate::line_rule::count_breaks(want) + 1,
      };
      assert_eq!(made.info.lines, lines, "{a:?} to {h:?}");
      assert!(!made.info.linewise);
      let name = made
        .path
        .file_name()
        .unwrap()
        .to_string_lossy()
        .into_owned();
      assert!(name.starts_with(&format!("clip-{}-", std::process::id())));
      fs::remove_file(&made.path).unwrap();
    }
    assert_eq!(rig.whole(), content, "the session is untouched");
    let made = try_clip(&rig, (4, 0), (4, 5), true, &mut |_| {}).unwrap();
    assert!(made.info.linewise);
  }
  #[test]
  fn a_clip_leaves_the_session_idle_and_as_it_was() {
    let content = clip_doc();
    let rig = Rig::new(&content, 1 << 20);
    let before = rig.marks();
    try_clip(&rig, (0, 0), end_of(&rig), false, &mut |_| {}).unwrap();
    assert_eq!(rig.marks(), before);
    assert!(rig.state.lock_idle(ID).is_ok());
    // An unknown session is refused, and leaves no file behind.
    let err = clip_copy_session_core(
      &rig.state,
      OTHER,
      &pos((0, 0)),
      &pos((1, 0)),
      false,
      CHUNK,
      INTERVAL,
      &mut |_| {},
    )
    .unwrap_err();
    assert_eq!(err, UNKNOWN_SESSION);
    assert_eq!(clip_files(&rig).len(), 1);
  }
  #[test]
  fn a_clip_is_read_in_blocks() {
    let content = clip_doc();
    let rig = Rig::new(&content, 1 << 20);
    stats::reset();
    try_clip(&rig, (0, 0), end_of(&rig), false, &mut |_| {}).unwrap();
    let seen = stats::get();
    assert!(
      seen.max_read <= CHUNK,
      "asked for {} at once",
      seen.max_read
    );
    assert!(seen.total_read >= content.len() as u64);
  }
  #[test]
  fn another_session_reads_while_a_clip_is_copied_and_this_one_waits() {
    let content = doc(300);
    let rig = Rig::new(&content, 1 << 20);
    rig.open(OTHER, "b.txt", b"other\nfile\n");
    let before = generation_now(&rig);
    let (result, total, early, at_pause) = paused_probe(
      6,
      |between| try_clip(&rig, (0, 0), (500, 0), false, between),
      || read_other(&rig),
      || (generation_now(&rig), rig.with(|s| s.busy)),
    );
    result.unwrap();
    assert_eq!(total, 11);
    assert!(early, "the other session must not wait for the copy");
    assert_eq!(at_pause.0, before, "stopped mid-copy with the lock free");
    assert!(at_pause.1, "the session is busy while it is copied");
    let (result, (), early) = paused(
      6,
      |between| try_clip(&rig, (0, 0), (500, 0), false, between),
      || wait_on_session(&rig),
    );
    result.unwrap();
    assert!(!early, "this session waits for the copy");
    assert!(!rig.with(|s| s.busy), "and is idle again when it is done");
  }
  #[test]
  fn converting_the_ends_of_a_clip_in_a_long_line_does_not_hold_the_lock() {
    let rig = long_line_rig();
    let before = generation_now(&rig);
    let (result, total, early, at_pause) = paused_probe(
      2,
      |between| try_clip(&rig, (1, 1500), (1, 1502), false, between),
      || read_other(&rig),
      || generation_now(&rig),
    );
    let made = result.unwrap();
    assert_eq!(total, 11);
    assert!(early, "a clip converts without the lock");
    assert_eq!(at_pause, before);
    let (x, y) = offsets_of(&rig, (1, 1500), (1, 1502));
    assert_eq!(fs::read(&made.path).unwrap(), rig.whole()[x..y].to_vec());
  }
  #[test]
  fn a_change_during_a_clip_copy_fails_it_and_leaves_no_file() {
    let content = doc(300);
    let rig = Rig::new(&content, 1 << 20);
    let mut changed = false;
    let err = try_clip(&rig, (0, 0), (500, 0), false, &mut |block| {
      if block == 3 && !changed {
        changed = true;
        rig.with(|s| s.apply(put(0, "x"), true, None).unwrap());
      }
    })
    .unwrap_err();
    assert_eq!(err, PASS_CHANGED);
    assert!(clip_files(&rig).is_empty());
    assert!(!rig.with(|s| s.busy));
  }
  #[test]
  fn without_a_folder_a_clip_reads_nothing() {
    let content = clip_doc();
    let rig = Rig::without_folder(&content);
    let before = rig.marks();
    let end = end_of(&rig);
    stats::reset();
    let err = try_clip(&rig, (0, 0), end, false, &mut |_| {}).unwrap_err();
    assert_eq!(err, no_folder());
    assert_eq!(stats::get().total_read, 0);
    assert_eq!(rig.marks(), before);
  }
  #[test]
  fn copying_sixty_four_mebibytes_holds_a_few_buffers() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("big.txt");
    let line = format!("{}\n", "x".repeat(63));
    let content = line.repeat(1 << 20);
    fs::write(&path, &content).unwrap();
    let (table, _, fingerprint, index, digest) = build_table(&path).unwrap();
    let state = WindowedState::new(Some(dir.path().join("spills")));
    state.sessions.lock().unwrap().insert(
      ID,
      Session::new(table, path.clone(), fingerprint, index, digest),
    );
    let before = crate::test_alloc::live();
    crate::test_alloc::reset_peak();
    let made = clip_copy_session_core(
      &state,
      ID,
      &pos((0, 0)),
      &pos((1 << 20, 0)),
      false,
      SCAN_CHUNK,
      CHECKPOINT_INTERVAL,
      &mut |_| {},
    )
    .unwrap();
    let peak = crate::test_alloc::peak() - before;
    assert!(peak <= 4 << 20, "peak {peak}");
    assert_eq!(made.info.bytes, content.len() as u64);
    assert_eq!(made.info.lines, (1 << 20) + 1);
    assert_eq!(fs::read(&made.path).unwrap(), content.as_bytes());
  }
  // --- windowed_paste_clip, windowed_paste_system, clip_read_chunk ----------------
  /// `text` with every line break (`\r\n`, a lone `\r`, `\n`) written `sep`.
  fn breaks_as(text: &[u8], sep: &str) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < text.len() {
      match text[i] {
        b'\r' => {
          out.extend_from_slice(sep.as_bytes());
          if text.get(i + 1) == Some(&b'\n') {
            i += 1;
          }
        }
        b'\n' => out.extend_from_slice(sep.as_bytes()),
        byte => out.push(byte),
      }
      i += 1;
    }
    out
  }
  /// `flat` with `[start, end)` replaced by `text`.
  fn replaced(flat: &[u8], start: usize, end: usize, text: &[u8]) -> Vec<u8> {
    [&flat[..start], text, &flat[end..]].concat()
  }
  const SOURCE_FILE: &str = include_str!("windowed.rs");
  fn paste_file(rig: &Rig, text: &[u8]) -> std::path::PathBuf {
    let path = rig.dir.path().join("paste.txt");
    fs::write(&path, text).unwrap();
    path
  }
  fn try_paste_with(
    rig: &Rig,
    a: (u64, u64),
    h: (u64, u64),
    text: &[u8],
    linewise: bool,
    sep: &str,
    between: &mut dyn FnMut(usize),
  ) -> Result<RangeResult, String> {
    let path = paste_file(rig, text);
    paste_clip_core(
      &rig.state,
      ID,
      &pos(a),
      &pos(h),
      &|| Ok(Arc::new(File::open(&path).unwrap())),
      linewise,
      sep,
      true,
      CHUNK,
      INTERVAL,
      between,
    )
  }
  fn try_paste(
    rig: &Rig,
    a: (u64, u64),
    h: (u64, u64),
    text: &[u8],
    linewise: bool,
    sep: &str,
  ) -> Result<RangeResult, String> {
    try_paste_with(rig, a, h, text, linewise, sep, &mut |_| {})
  }
  /// The byte offset of a position handed back, in the session as it is now.
  fn offset_now(rig: &Rig, at: &Pos) -> u64 {
    rig.with(|s| pos_to_offset(&s.table, at.line, at.col).unwrap())
  }
  /// Texts whose breaks fall on and around the 16 byte blocks they are read in.
  fn paste_texts() -> Vec<Vec<u8>> {
    let mut texts: Vec<Vec<u8>> = [
      "plain",
      "a\nb\nc",
      "a\r\nb\r\n",
      "a\rb\rc",
      "x\r\ny\rz\nw",
      "\nfirst",
      "last\r",
      "\r\n",
      "0123456789abcde\r\nfg",
      "0123456789abcd\r\r\nfg",
      "0123456789abcdé\r\nfg",
      "日本語のテキスト\r\n二行目\r三行目\n😀😀😀😀😀\r\n",
    ]
    .iter()
    .map(|t| t.as_bytes().to_vec())
    .collect();
    // A break on every block edge, whatever the block.
    for edge in 13..19 {
      let mut text = "x".repeat(edge).into_bytes();
      text.extend_from_slice(b"\r\nyy\r\n");
      texts.push(text);
    }
    texts
  }

  #[test]
  fn a_pasted_clip_takes_the_separator_of_the_file_whatever_its_own_breaks() {
    let content = doc(40);
    for sep in ["\n", "\r\n"] {
      for text in paste_texts() {
        for (a, h) in [
          ((3, 2), (3, 2)),
          ((5, 0), (9, 3)),
          ((0, 0), (0, 0)),
          ((79, 3), (80, 0)),
        ] {
          let rig = Rig::new(&content, 1 << 20);
          let (x, y) = offsets_of(&rig, a, h);
          let result = try_paste(&rig, a, h, &text, false, sep).unwrap();
          let ins = breaks_as(&text, sep);
          let want = replaced(&content, x, y, &ins);
          let what = format!("{sep:?} {:?} {a:?}-{h:?}", String::from_utf8_lossy(&text));
          assert_doc(&rig, &want, &what);
          assert_eq!(
            offset_now(&rig, &result.cursor),
            (x + ins.len()) as u64,
            "{what}: cursor"
          );
          assert_eq!(result.total_bytes, want.len() as u64, "{what}");
          for p in [0, content.len() as u64] {
            let moved = if p >= y as u64 {
              p + ins.len() as u64 - (y - x) as u64
            } else {
              p
            };
            assert_eq!(front_through(p, &result.edits), moved, "{what}: offset {p}");
          }
          assert!(!rig.with(|s| s.busy));
        }
      }
    }
  }

  #[test]
  fn a_clip_beginning_with_a_break_after_a_lone_cr_rewrites_the_cr() {
    let rig = Rig::new(b"ab\rcd", 1 << 20);
    let result = try_paste(&rig, (1, 0), (1, 0), b"\nq", false, "\n").unwrap();
    assert_eq!(rig.whole(), b"ab\n\nqcd");
    assert_eq!(result.edits.len(), 2);
    assert_eq!(offset_now(&rig, &result.cursor), 5);
  }

  #[test]
  fn a_line_wise_clip_goes_above_the_caret_line_and_ends_in_a_break() {
    let content = b"aa\nbb cc\r\ndd\n";
    for sep in ["\n", "\r\n"] {
      let rig = Rig::new(content, 1 << 20);
      let (head, _) = offsets_of(&rig, (1, 3), (1, 3));
      let result = try_paste(&rig, (1, 3), (1, 3), b"one\ntwo", true, sep).unwrap();
      let ins = format!("one{sep}two{sep}");
      let want = replaced(content, 3, 3, ins.as_bytes());
      assert_doc(&rig, &want, "line-wise");
      assert_eq!(
        offset_now(&rig, &result.cursor),
        (head + ins.len()) as u64,
        "the caret moves down with its line"
      );
      assert_eq!(result.edits.len(), 1);
      assert_eq!((result.edits[0].start, result.edits[0].end), (3, 3));
      assert_eq!(result.edits[0].text, ins);
      // A clip that already ends in a break keeps it and gets one more.
      let rig = Rig::new(content, 1 << 20);
      try_paste(&rig, (0, 1), (0, 1), b"x\n", true, sep).unwrap();
      assert_eq!(
        rig.whole(),
        [format!("x{sep}{sep}").as_bytes(), content].concat()
      );
    }
    // A selection is not a caret.
    let rig = Rig::new(content, 1 << 20);
    let before = rig.marks();
    assert!(try_paste(&rig, (0, 0), (1, 0), b"x", true, "\n").is_err());
    assert_eq!(rig.marks(), before);
  }

  #[test]
  fn a_pasted_clip_past_the_threshold_is_a_spill_and_undoes_redoes_and_saves_exactly() {
    let content = doc(60);
    let rig = Rig::new(&content, 64);
    let text = "新しい行\r\nsecond\rthird\nfourth line of it\r\n".repeat(6);
    let (a, h) = ((2, 0), (30, 0));
    let (x, y) = offsets_of(&rig, a, h);
    stats::reset();
    let result = try_paste(&rig, a, h, text.as_bytes(), false, "\r\n").unwrap();
    let seen = stats::get();
    assert!(seen.max_read <= CHUNK, "read {}", seen.max_read);
    assert!(seen.max_write <= CHUNK, "wrote {}", seen.max_write);
    let ins = breaks_as(text.as_bytes(), "\r\n");
    let want = replaced(&content, x, y, &ins);
    assert_doc(&rig, &want, "pasted");
    assert_eq!(rig.with(|s| s.table.spill_piece_count()), 1);
    assert_eq!(rig.spill_files(), 2, "the removal and the pasted text");
    assert_eq!(result.edits.len(), 1);
    assert_eq!(result.edits[0].text, "");
    assert_eq!(result.edits[0].len, Some(ins.len() as u64));
    assert_eq!(offset_now(&rig, &result.cursor), (x + ins.len()) as u64);
    assert!(!result.clean);
    let undone = rig.undo();
    assert!(undone.reload_only);
    assert_doc(&rig, &content, "undone");
    let redone = rig.redo();
    assert!(redone.reload_only);
    assert_doc(&rig, &want, "redone");
    rig.save();
    assert_eq!(rig.saved(), want);
  }

  #[test]
  fn a_clip_longer_than_the_threshold_without_a_folder_is_refused_and_changes_nothing() {
    let rig = Rig::without_folder(&doc(10));
    let before = rig.marks();
    let big = vec![b'x'; spill::SPILL_MIN as usize + 1];
    let err = try_paste(&rig, (0, 0), (0, 0), &big, false, "\n").unwrap_err();
    assert_eq!(err, no_folder());
    assert_eq!(rig.marks(), before);
  }

  #[test]
  fn pasting_never_holds_the_clip_in_memory() {
    let content = doc(20);
    let rig = Rig::new(&content, 64);
    let text = "a long line of pasted text\r\n".repeat(4000);
    let path = paste_file(&rig, text.as_bytes());
    crate::test_alloc::reset_largest();
    paste_clip_core(
      &rig.state,
      ID,
      &pos((3, 0)),
      &pos((3, 0)),
      &|| Ok(Arc::new(File::open(&path).unwrap())),
      false,
      "\n",
      true,
      CHUNK,
      1 << 20,
      &mut |_| {},
    )
    .unwrap();
    let largest = crate::test_alloc::largest();
    assert!(
      largest < 8 * 1024,
      "one allocation of {largest} bytes for a clip of {}",
      text.len()
    );
    assert_eq!(rig.whole().len(), content.len() + text.len() - 4000);
  }

  #[test]
  fn pasting_a_clip_of_thirty_two_mebibytes_holds_a_few_buffers() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("big.txt");
    fs::write(&path, "start\n").unwrap();
    let (table, _, fingerprint, index, digest) = build_table(&path).unwrap();
    let state = WindowedState::new(Some(dir.path().join("spills")));
    state.sessions.lock().unwrap().insert(
      ID,
      Session::new(table, path.clone(), fingerprint, index, digest),
    );
    let clip = dir.path().join("clip.txt");
    let line = format!("{}\r\n", "x".repeat(62));
    fs::write(&clip, line.repeat(1 << 19)).unwrap();
    let before = crate::test_alloc::live();
    crate::test_alloc::reset_peak();
    let result = paste_clip_core(
      &state,
      ID,
      &pos((1, 0)),
      &pos((1, 0)),
      &|| Ok(Arc::new(File::open(&clip).unwrap())),
      false,
      "\n",
      true,
      SCAN_CHUNK,
      CHECKPOINT_INTERVAL,
      &mut |_| {},
    )
    .unwrap();
    let peak = crate::test_alloc::peak() - before;
    assert!(peak <= 4 << 20, "peak {peak}");
    assert_eq!(result.total_bytes, 6 + (1 << 19) * 63);
    assert_eq!(result.total_lines, (1 << 19) + 2);
  }

  #[test]
  fn a_paste_of_a_pin_that_is_gone_changes_nothing() {
    let rig = Rig::new(&doc(20), 1 << 20);
    let before = rig.marks();
    let whole = rig.whole();
    let err = paste_clip_core(
      &rig.state,
      ID,
      &pos((1, 0)),
      &pos((2, 0)),
      &|| Err("pin-gone".to_string()),
      false,
      "\n",
      true,
      CHUNK,
      INTERVAL,
      &mut |_| {},
    )
    .unwrap_err();
    assert_eq!(err, "pin-gone");
    assert_eq!(rig.marks(), before);
    assert_eq!(rig.whole(), whole);
  }
  /// A reader that fails every read.
  struct Unreadable;

  impl Read for Unreadable {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
      Err(std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        "no access",
      ))
    }
  }

  fn paste_from(rig: &Rig, source: &mut dyn Read) -> Result<RangeResult, String> {
    paste_core(
      &rig.state,
      ID,
      &pos((1, 0)),
      &pos((2, 0)),
      false,
      source,
      "\n",
      true,
      CHUNK,
      INTERVAL,
      &mut |_| {},
    )
  }

  #[test]
  fn a_clip_that_cannot_be_read_fails_with_the_read_prefix_and_changes_nothing() {
    let rig = Rig::new(&doc(20), 1 << 20);
    let before = rig.marks();
    let whole = rig.whole();
    let err = paste_from(&rig, &mut Unreadable).unwrap_err();
    assert_eq!(err, "clip-read: no access");
    assert_eq!(rig.marks(), before);
    assert_eq!(rig.whole(), whole);
    let mut half = (&b"some text\n"[..]).chain(Unreadable);
    let err = paste_from(&rig, &mut half).unwrap_err();
    assert_eq!(err, "clip-read: no access");
    assert_eq!(rig.marks(), before);
    assert_eq!(rig.whole(), whole);
  }

  #[test]
  fn a_failed_write_of_a_paste_does_not_carry_the_read_prefix() {
    let rig = Rig::without_folder(&doc(10));
    let big = vec![b'x'; spill::SPILL_MIN as usize + 1];
    let err = paste_from(&rig, &mut &big[..]).unwrap_err();
    assert_eq!(err, no_folder());
    assert!(!err.starts_with(CLIP_READ));
  }

  #[test]
  fn a_piece_of_a_clip_that_cannot_be_read_fails_with_the_read_prefix() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("clip.txt");
    fs::write(&path, "abc\r").unwrap();
    let open = || Ok(Arc::new(File::open(&path).unwrap()));
    let denied = |_: &File, _: &mut [u8], _: u64| -> std::io::Result<usize> {
      Err(std::io::Error::other("no access"))
    };
    let err = read_chunk_with(&open, &denied, 0, 4).unwrap_err();
    assert_eq!(err, "clip-read: no access");
    // The look at the byte after a final cr is a read of its own.
    let denied_peek = |file: &File, buf: &mut [u8], at: u64| {
      if buf.len() == 1 {
        Err(std::io::Error::other("no access"))
      } else {
        clipboard_store::read_at(file, buf, at)
      }
    };
    let err = read_chunk_with(&open, &denied_peek, 0, 4).unwrap_err();
    assert_eq!(err, "clip-read: no access");
    let piece = read_chunk_with(&open, &clipboard_store::read_at, 0, 4).unwrap();
    assert_eq!((piece.text.as_str(), piece.next), ("abc\n", 4));
  }

  #[test]
  fn a_paste_waits_for_a_running_pass_and_lands_after_it() {
    let content = doc(300);
    let rig = Rig::new(&content, CHUNK as u64);
    let (removed, pasted, early) = paused(
      4,
      |between| {
        replace_range_core(
          &rig.state,
          ID,
          &pos((10, 0)),
          &pos((400, 0)),
          "",
          "\n",
          true,
          CHUNK,
          INTERVAL,
          between,
        )
      },
      || try_paste(&rig, (0, 0), (0, 0), b"head\n", false, "\n"),
    );
    removed.unwrap();
    pasted.unwrap();
    assert!(!early, "the paste waits for the pass");
    assert!(rig.whole().starts_with(b"head\n"));
    assert!(!rig.with(|s| s.busy));
  }

  #[test]
  fn another_session_reads_while_a_clip_is_pasted() {
    let content = doc(300);
    let rig = Rig::new(&content, CHUNK as u64);
    rig.open(OTHER, "b.txt", b"other\nfile\n");
    let text = "pasted line\r\n".repeat(50);
    let (result, total, early) = paused(
      3,
      |between| {
        try_paste_with(
          &rig,
          (10, 0),
          (200, 0),
          text.as_bytes(),
          false,
          "\n",
          between,
        )
      },
      || read_other(&rig),
    );
    result.unwrap();
    assert_eq!(total, 11);
    assert!(early, "the other session must not wait for the paste");
  }

  fn system_of(text: Option<&str>) -> impl Fn() -> Result<SystemText, String> {
    let text = text.map(str::to_string);
    move || Ok(SystemText::Text(text.clone()))
  }
  fn paste_system(
    rig: &Rig,
    a: (u64, u64),
    h: (u64, u64),
    system: &dyn Fn() -> Result<SystemText, String>,
    sep: &str,
  ) -> Result<RangeResult, String> {
    paste_system_core(
      &rig.state,
      ID,
      &pos(a),
      &pos(h),
      system,
      sep,
      true,
      CHUNK,
      INTERVAL,
      &mut |_| {},
    )
  }

  #[test]
  fn pasted_system_text_takes_the_separator_of_the_file() {
    let content = doc(40);
    for sep in ["\n", "\r\n"] {
      for text in paste_texts() {
        let text = String::from_utf8(text).unwrap();
        let rig = Rig::new(&content, 1 << 20);
        let (x, y) = offsets_of(&rig, (5, 1), (9, 3));
        let result = paste_system(&rig, (5, 1), (9, 3), &system_of(Some(&text)), sep).unwrap();
        let ins = breaks_as(text.as_bytes(), sep);
        assert_doc(
          &rig,
          &replaced(&content, x, y, &ins),
          &format!("{sep:?} {text:?}"),
        );
        assert_eq!(offset_now(&rig, &result.cursor), (x + ins.len()) as u64);
      }
    }
  }

  #[test]
  fn system_text_past_the_threshold_is_a_spill_read_in_blocks() {
    let content = doc(30);
    let rig = Rig::new(&content, 64);
    let text = "from another app\r\nwith lines\r".repeat(40);
    stats::reset();
    crate::test_alloc::reset_largest();
    let (x, y) = offsets_of(&rig, (4, 0), (4, 0));
    paste_system(&rig, (4, 0), (4, 0), &system_of(Some(&text)), "\r\n").unwrap();
    assert!(stats::get().max_write <= CHUNK);
    let largest = crate::test_alloc::largest();
    assert!(largest < 8 * 1024, "one allocation of {largest} bytes");
    assert_eq!(rig.with(|s| s.table.spill_piece_count()), 1);
    let ins = breaks_as(text.as_bytes(), "\r\n");
    assert_doc(&rig, &replaced(&content, x, y, &ins), "pasted");
  }

  #[test]
  fn pasting_system_text_of_thirty_two_mebibytes_adds_a_few_buffers() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("big.txt");
    fs::write(&path, "start\n").unwrap();
    let (table, _, fingerprint, index, digest) = build_table(&path).unwrap();
    let state = WindowedState::new(Some(dir.path().join("spills")));
    state.sessions.lock().unwrap().insert(
      ID,
      Session::new(table, path.clone(), fingerprint, index, digest),
    );
    let text = std::cell::RefCell::new(Some(format!("{}\r\n", "x".repeat(62)).repeat(1 << 19)));
    let before = crate::test_alloc::live();
    crate::test_alloc::reset_peak();
    let result = paste_system_core(
      &state,
      ID,
      &pos((1, 0)),
      &pos((1, 0)),
      &|| Ok(SystemText::Text(text.borrow_mut().take())),
      "\n",
      true,
      SCAN_CHUNK,
      CHECKPOINT_INTERVAL,
      &mut |_| {},
    )
    .unwrap();
    let peak = crate::test_alloc::peak() - before;
    assert!(peak <= 4 << 20, "peak {peak} on top of the text itself");
    assert_eq!(result.total_bytes, 6 + (1 << 19) * 63);
  }

  #[test]
  fn no_system_text_changes_nothing_and_a_clip_of_ours_is_refused_to_be_text() {
    let rig = Rig::new(&doc(20), 1 << 20);
    let before = rig.marks();
    let whole = rig.whole();
    for none in [None, Some("")] {
      let result = paste_system(&rig, (1, 1), (3, 2), &system_of(none), "\n").unwrap();
      assert!(result.edits.is_empty());
      assert_eq!(result.total_bytes, whole.len() as u64);
      assert_eq!(rig.whole(), whole, "the selection is not deleted");
      assert_eq!(rig.marks(), before);
    }
    let err = paste_system(&rig, (1, 1), (3, 2), &|| Ok(SystemText::Ours), "\n").unwrap_err();
    assert_eq!(err, "ours");
    assert_eq!(rig.marks(), before);
    let err = paste_system(&rig, (1, 1), (3, 2), &|| Err("no".to_string()), "\n").unwrap_err();
    assert_eq!(err, "no");
    assert_eq!(rig.marks(), before);
  }
  /// All of a clip as `clip_read_chunk` hands it out, `max` bytes at most per piece.
  fn read_all(path: &Path, len: usize, max: usize) -> String {
    let mut text = String::new();
    let mut offset = 0u64;
    while offset < len as u64 {
      let piece =
        read_chunk_core(&|| Ok(Arc::new(File::open(path).unwrap())), offset, max).unwrap();
      assert!(
        piece.text.len() <= max,
        "{} bytes of {max}",
        piece.text.len()
      );
      assert!(piece.next > offset, "no progress at {offset}");
      text.push_str(&piece.text);
      offset = piece.next;
    }
    text
  }

  #[test]
  fn a_clip_read_in_pieces_joins_to_the_clip_with_every_break_a_lf() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("clip.txt");
    let mut texts = paste_texts();
    texts.push("é日😀".repeat(30).into_bytes());
    texts.push(b"abcdefg\r\nxyz\r\r\n\r".to_vec());
    texts.push(b"\r".to_vec());
    texts.push(Vec::new());
    for text in texts {
      fs::write(&path, &text).unwrap();
      let want = String::from_utf8(breaks_as(&text, "\n")).unwrap();
      for max in (4..=11).chain([64, 1 << 20]) {
        let got = read_all(&path, text.len(), max);
        assert_eq!(
          got,
          want,
          "{:?} in pieces of {max}",
          String::from_utf8_lossy(&text)
        );
      }
    }
  }

  #[test]
  fn a_piece_of_a_clip_ends_where_a_character_ends_and_takes_the_lf_of_its_cr() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("clip.txt");
    let open = || Ok(Arc::new(File::open(&path).unwrap()));
    fs::write(&path, "ab日日cd").unwrap();
    let piece = read_chunk_core(&open, 0, 4).unwrap();
    assert_eq!(
      (piece.text.as_str(), piece.next),
      ("ab", 2),
      "日 does not fit"
    );
    let piece = read_chunk_core(&open, 2, 4).unwrap();
    assert_eq!((piece.text.as_str(), piece.next), ("日", 5));
    fs::write(&path, "abc\r\nd\re").unwrap();
    let piece = read_chunk_core(&open, 0, 4).unwrap();
    assert_eq!(
      (piece.text.as_str(), piece.next),
      ("abc\n", 5),
      "the cr ends the piece and its lf goes with it"
    );
    let piece = read_chunk_core(&open, 5, 4).unwrap();
    assert_eq!((piece.text.as_str(), piece.next), ("d\ne", 8));
    let piece = read_chunk_core(&open, 8, 4).unwrap();
    assert_eq!((piece.text.as_str(), piece.next), ("", 8), "past the end");
    fs::write(&path, "abc\r\r").unwrap();
    let piece = read_chunk_core(&open, 0, 4).unwrap();
    assert_eq!((piece.text.as_str(), piece.next), ("abc\n", 4), "a lone cr");
  }

  #[test]
  fn a_piece_of_a_pin_that_is_gone_reads_nothing() {
    let err = read_chunk_core(&|| Err("pin-gone".to_string()), 0, CLIP_CHUNK).unwrap_err();
    assert_eq!(err, "pin-gone");
    assert_eq!(CLIP_CHUNK, 1024 * 1024);
  }

  #[test]
  fn a_pinned_clip_is_read_whole_after_its_file_is_gone_and_by_readers_at_once() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("clip.txt");
    let text = "line \u{1F600}\r\n".repeat(400);
    fs::write(&path, &text).unwrap();
    let file = Arc::new(File::open(&path).unwrap());
    // The clipboard moved on and the clip went with it.
    fs::remove_file(&path).unwrap();
    let want = breaks_as(text.as_bytes(), "\n");
    std::thread::scope(|scope| {
      let readers: Vec<_> = (0..4)
        .map(|_| {
          scope.spawn(|| {
            let mut got = String::new();
            let mut offset = 0u64;
            while offset < text.len() as u64 {
              let piece = read_chunk_core(&|| Ok(Arc::clone(&file)), offset, 37).unwrap();
              got.push_str(&piece.text);
              offset = piece.next;
            }
            got
          })
        })
        .collect();
      for reader in readers {
        assert_eq!(reader.join().unwrap().as_bytes(), want);
      }
    });
  }

  #[test]
  fn the_commands_of_a_paste_read_the_pin_and_never_check_the_clipboard_again() {
    for name in ["pub fn clip_read_chunk(", "pub fn windowed_paste_clip("] {
      let at = SOURCE_FILE.find(name).unwrap();
      let body = &SOURCE_FILE[at..];
      let body = &body[..body.find("\n}\n").unwrap()];
      assert!(body.contains("clipboard_store::pinned(pin)"), "{name}");
      assert!(!body.contains("open_clip"), "{name} must not check again");
      assert!(!body.contains("AppHandle"), "{name}");
    }
  }
  #[test]
  fn both_clip_copies_let_go_of_their_reservation_however_they_end() {
    for (source, name) in [
      (include_str!("windowed.rs"), "pub fn clip_copy_session("),
      (include_str!("large_file.rs"), "pub fn clip_copy_file("),
    ] {
      let at = source.find(name).unwrap();
      let body = &source[at..];
      let body = &body[..body.find("\n}\n").unwrap()];
      let release = body.find("ReleaseOnDrop(reservation)").unwrap();
      let copy = body.find("clipboard_store::copy(").unwrap();
      assert!(
        release < copy,
        "{name} must hold the release before it copies"
      );
      assert!(body.contains("reservation: Option<u64>"));
    }
  }
  /// What the journal records of the selection around a step, and what an undo
  /// and a redo put back, against CodeMirror's history (`cm-history.json`).
  mod history_journal {
    use super::*;

    #[derive(serde::Deserialize, Clone)]
    struct FixAt {
      line: u64,
      col: u64,
    }
    #[derive(serde::Deserialize, Clone)]
    struct FixSel {
      anchor: FixAt,
      head: FixAt,
    }
    #[derive(serde::Deserialize)]
    struct FixChange {
      from: u64,
      to: u64,
      insert: String,
    }
    #[derive(serde::Deserialize)]
    struct FixTop {
      start: FixSel,
      after: Option<FixSel>,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct FixRow {
      kind: String,
      changes: Vec<FixChange>,
      step_sections: Option<Vec<i64>>,
      split: bool,
      new_group: bool,
      compose: bool,
      joined: bool,
      sel_after: FixSel,
      lines: Vec<String>,
      top: Option<FixTop>,
    }
    #[derive(serde::Deserialize)]
    struct FixCase {
      name: String,
      input: String,
      bytes: Option<String>,
      sep: Option<String>,
      anchor: FixAt,
      head: FixAt,
      rows: Vec<FixRow>,
    }
    fn cases() -> Vec<FixCase> {
      serde_json::from_str(include_str!(
        "../../src/lib/util/__fixtures__/cm-history.json"
      ))
      .unwrap()
    }
    fn sel_of(s: &FixSel) -> StepSel {
      StepSel {
        anchor: pos((s.anchor.line, s.anchor.col)),
        head: pos((s.head.line, s.head.col)),
        undirectional: false,
      }
    }
    fn same(got: &StepSel, want: &FixSel) -> bool {
      let want = sel_of(want);
      got.anchor == want.anchor && got.head == want.head
    }
    fn caret(p: Pos) -> StepSel {
      StepSel {
        anchor: p,
        head: p,
        undirectional: false,
      }
    }

    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Mode {
      /// Every change through `windowed_apply`, as the editor sends a typed one.
      Apply,
      /// A single change through `windowed_replace_range`, as a cut is.
      Range,
      /// A delete through `windowed_replace_range`, and the text typed over it
      /// through `windowed_apply` joined to it.
      Split,
    }
    /// `windowed_apply` of one replace from `from` to `to`, with the rewrite of a
    /// lone `\r` it would join to a `\n`, as the editor adds it.
    fn apply_text(
      rig: &Rig,
      pending: Pending,
      new_group: bool,
      from: Pos,
      to: Pos,
      insert: &str,
      sep: &str,
    ) {
      let (start, end, next, rewrite) = rig.with(|s| {
        let start = pos_to_offset(&s.table, from.line, from.col).unwrap();
        let end = pos_to_offset(&s.table, to.line, to.col).unwrap();
        let next = if end < s.table.len() {
          s.table.read(end, end + 1).unwrap().first().copied()
        } else {
          None
        };
        let first = insert.as_bytes().first().copied().or(next);
        let rewrite = needs_rewrite(&s.table, start, first).unwrap();
        (start, end, next, rewrite)
      });
      let _ = next;
      let mut edits = vec![Edit {
        start,
        end,
        text: insert.to_string(),
        keep_start: false,
        cascade: false,
      }];
      if rewrite {
        edits.push(rewrite_edit(start, sep));
      }
      let _held = rig.state.hold_pending(ID, pending).unwrap();
      apply_core(&rig.state, ID, edits, new_group).unwrap();
    }
    fn pending(start: &StepSel, compose: bool, fuse: bool) -> Pending {
      Pending {
        start: Some(start.clone()),
        compose,
        fuse,
      }
    }
    fn edit_row(
      rig: &Rig,
      row: &FixRow,
      text: &str,
      cur: &StepSel,
      sep: &str,
      mode: Mode,
      chunk: usize,
    ) {
      assert_eq!(row.changes.len(), 1);
      let c = &row.changes[0];
      let units: Vec<u16> = text.encode_utf16().collect();
      let at = |offset: u64| pos(where_is(&units, offset as usize));
      let (from, to) = (at(c.from), at(c.to));
      let insert = c.insert.replace('\n', sep);
      let ranged = |new_group: bool, text: &str, start: &StepSel| {
        let _held = rig.state.hold_start(ID, Some(start.clone())).unwrap();
        replace_range_core(
          &rig.state,
          ID,
          &from,
          &to,
          text,
          sep,
          new_group,
          chunk,
          INTERVAL,
          &mut |_| {},
        )
        .unwrap();
      };
      match mode {
        Mode::Range => ranged(true, &insert, cur),
        Mode::Split if row.split => {
          ranged(true, "", cur);
          apply_text(
            rig,
            pending(&caret(from), false, true),
            false,
            from,
            from,
            &insert,
            sep,
          );
        }
        _ => apply_text(
          rig,
          pending(cur, row.compose, false),
          row.new_group,
          from,
          to,
          &insert,
          sep,
        ),
      }
    }
    /// The newest undo step against what CodeMirror holds of its newest event.
    fn check_top(rig: &Rig, row: &FixRow, what: &str) {
      rig.with(|s| match (&row.top, s.undo_stack.last()) {
        (None, None) => {}
        (Some(top), Some(step)) => {
          // A start a redo rebuilt is offsets of the text before the step, which
          // the next undo converts: its `restored` is compared on that row.
          if let Some(got) = &step.sel_start.as_ref().expect("a recorded start").main_sel {
            assert!(same(got, &top.start), "{what}: start {got:?}");
          }
          match (&top.after, step.sel_after.as_ref().map(|h| &h.main_sel)) {
            (None, None) => {}
            (Some(want), Some(Some(got))) => {
              assert!(same(got, want), "{what}: after {got:?}");
            }
            (want, got) => panic!(
              "{what}: after {got:?}, wanted a selection: {}",
              want.is_some()
            ),
          }
        }
        (want, got) => panic!(
          "{what}: a step wanted {}, the journal has one {}",
          want.is_some(),
          got.is_some()
        ),
      });
    }
    fn run(case: &FixCase, content: &[u8], sep: &str, mode: Mode, min: u64, chunk: usize) {
      let what = format!("{} {sep:?} {mode:?} min {min} chunk {chunk}", case.name);
      // The breaks of the bytes, which are CodeMirror's units only when they are `\n`.
      let plain = !content.contains(&b'\r');
      let rig = Rig::new(content, min);
      let mut cur = StepSel {
        anchor: pos((case.anchor.line, case.anchor.col)),
        head: pos((case.head.line, case.head.col)),
        undirectional: false,
      };
      let mut armed = false;
      let mut text = case.input.clone();
      let mut undone = false;
      for (i, row) in case.rows.iter().enumerate() {
        let what = format!("{what} row {i} {}", row.kind);
        let steps = rig.with(|s| s.undo_stack.len());
        match row.kind.as_str() {
          "select" => {
            let to = sel_of(&row.sel_after);
            if armed && (cur.anchor != to.anchor || cur.head != to.head) {
              note_selection_core(&rig.state, ID, cur.clone()).unwrap();
              armed = false;
            }
            cur = to;
          }
          "edit" | "blank-line" => {
            edit_row(&rig, row, &text, &cur, sep, mode, chunk);
            cur = sel_of(&row.sel_after);
            armed = true;
          }
          "indent" | "outdent" => {
            let r = rig.try_indent_at(
              (cur.anchor.line, cur.anchor.col),
              (cur.head.line, cur.head.col),
              row.kind == "outdent",
              sep,
              chunk,
              &cur,
            );
            assert!(
              same(
                &StepSel {
                  anchor: r.anchor,
                  head: r.head,
                  undirectional: false
                },
                &row.sel_after
              ),
              "{what}: the result"
            );
            cur = sel_of(&row.sel_after);
            armed = true;
          }
          _ => {
            let redo = row.kind == "redo";
            let r =
              history_mapped_core(&rig.state, ID, redo, chunk, INTERVAL, &mut |_| {}).unwrap();
            let restored = r.restored.expect("a restored selection");
            assert!(
              same(&restored, &row.sel_after),
              "{what}: restored {restored:?}"
            );
            cur = restored;
            armed = true;
            undone = true;
          }
        }
        if matches!(
          row.kind.as_str(),
          "edit" | "blank-line" | "indent" | "outdent"
        ) {
          let now = rig.with(|s| s.undo_stack.len());
          assert_eq!(now == steps, row.joined, "{what}: joined");
          assert!(now == steps || now == steps + 1, "{what}: steps");
        }
        text = row.lines.join("\n");
        assert_eq!(
          String::from_utf16(&norm(&rig.whole())).unwrap(),
          text,
          "{what}: text"
        );
        check_top(&rig, row, &what);
        // The change of the newest step, in bytes that are CodeMirror's units.
        if let (false, true, Some(want)) = (undone, plain, &row.step_sections) {
          let got = rig.with(|s| {
            s.undo_stack
              .last()
              .and_then(|step| step.change.clone())
              .map(|c| c.sections().unwrap())
          });
          let want: Vec<(u64, i64)> = want.chunks(2).map(|p| (p[0] as u64, p[1])).collect();
          assert_eq!(got, Some(want), "{what}: sections");
        }
      }
    }
    impl Rig {
      /// `indent_range_core` over the ends given, with the selection before it.
      fn try_indent_at(
        &self,
        a: (u64, u64),
        h: (u64, u64),
        outdent: bool,
        sep: &str,
        chunk: usize,
        before: &StepSel,
      ) -> IndentResult {
        let _held = self.state.hold_start(ID, Some(before.clone())).unwrap();
        indent_range_core(
          &self.state,
          ID,
          &pos(a),
          &pos(h),
          outdent,
          sep,
          (0, 100_000),
          true,
          chunk,
          INTERVAL,
          &mut |_| {},
        )
        .unwrap()
      }
    }

    #[test]
    fn undo_and_redo_restore_the_selections_codemirror_does() {
      let all = cases();
      assert!(all.len() >= 15);
      for case in all.iter().filter(|c| c.bytes.is_none()) {
        let joins = case.rows.iter().any(|r| r.joined);
        let splits = case.rows.iter().any(|r| r.split);
        let kinds = |k: &[&str]| case.rows.iter().all(|r| !k.contains(&r.kind.as_str()));
        let mut modes = vec![Mode::Apply];
        if !joins && kinds(&["indent", "outdent", "blank-line"]) && !kinds(&["edit"]) {
          modes.push(Mode::Range);
        }
        if splits {
          modes.push(Mode::Split);
        }
        for style in ["\n", "\r\n", "\r"] {
          let content = case.input.replace('\n', style);
          let sep = if style == "\r" { "\n" } else { style };
          for mode in &modes {
            for min in [1u64 << 20, 4] {
              for chunk in [1usize << 20, 3] {
                run(case, content.as_bytes(), sep, *mode, min, chunk);
              }
            }
          }
        }
      }
    }
    #[test]
    fn a_lone_cr_the_change_joins_to_a_lf_is_rewritten_and_the_selections_still_match() {
      let case = cases()
        .into_iter()
        .find(|c| c.bytes.is_some())
        .expect("the mixed case");
      let bytes = case.bytes.clone().unwrap();
      let sep = case.sep.clone().unwrap();
      assert_eq!((bytes.as_str(), sep.as_str()), ("a\rx\nb", "\r\n"));
      for mode in [Mode::Apply, Mode::Range] {
        for min in [1u64 << 20, 4] {
          for chunk in [1usize << 20, 3] {
            // The text of the rows is CodeMirror's, whatever the breaks of the bytes.
            run(&case, bytes.as_bytes(), &sep, mode, min, chunk);
          }
        }
      }
      // The delete made the one `\r` a `\r\n` that the text no longer has a break
      // of its own to join, and the step's change holds that byte.
      let rig = Rig::new(bytes.as_bytes(), 1 << 20);
      let start = StepSel {
        anchor: pos((1, 0)),
        head: pos((1, 1)),
        undirectional: false,
      };
      {
        let _held = rig.state.hold_start(ID, Some(start)).unwrap();
        replace_range_core(
          &rig.state,
          ID,
          &pos((1, 0)),
          &pos((1, 1)),
          "",
          &sep,
          true,
          CHUNK,
          INTERVAL,
          &mut |_| {},
        )
        .unwrap();
      }
      assert_eq!(rig.whole(), b"a\r\n\nb");
      let sections = rig.with(|s| {
        s.undo_stack
          .last()
          .unwrap()
          .change
          .clone()
          .unwrap()
          .sections()
      });
      assert_eq!(
        sections.unwrap(),
        vec![(1, -1), (1, 2), (1, 0), (2, -1)],
        "the rewrite is a section of its own"
      );
    }
    #[test]
    fn the_fixture_holds_the_cases_the_slice_names() {
      let names: Vec<String> = cases().into_iter().map(|c| c.name).collect();
      for needle in [
        "type at a caret",
        "select and Delete",
        "select a word and type",
        "type, move, type",
        "Select All then type",
        "a cut at a caret",
        "a composition joined after a selection move",
        "Replace with a next match",
        "Insert Blank Line",
        "after an undo, a selection move, then redo",
        "lone CR break",
        "Select All then Tab",
        "Shift+Tab on tab-indented lines",
        "then Tab",
        "Tab and Shift+Tab",
        "a lone CR joined to a LF",
      ] {
        assert!(names.iter().any(|n| n.contains(needle)), "no case {needle}");
      }
    }
    // --- the journal ---------------------------------------------------------------

    fn sel(a: (u64, u64), h: (u64, u64)) -> StepSel {
      StepSel {
        anchor: pos(a),
        head: pos(h),
        undirectional: true,
      }
    }
    fn edit(start: u64, end: u64, text: &str) -> Edit {
      Edit {
        start,
        end,
        text: text.to_string(),
        keep_start: false,
        cascade: false,
      }
    }
    fn start_of(rig: &Rig) -> Option<StepSel> {
      rig.with(|s| {
        s.undo_stack
          .last()
          .and_then(|step| step.sel_start.clone())
          .and_then(|held| held.main_sel)
      })
    }
    fn after_of(rig: &Rig) -> Option<StepSel> {
      rig.with(|s| {
        s.undo_stack
          .last()
          .unwrap()
          .sel_after
          .clone()
          .and_then(|held| held.main_sel)
      })
    }
    #[test]
    fn every_journaled_command_records_the_selection_before_it() {
      let before = sel((0, 1), (0, 2));
      let content = b"  abc\nde\nfg\n";
      type Command = Box<dyn Fn(&Rig)>;
      let commands: Vec<(&str, Command)> = vec![
        (
          "apply",
          Box::new(|rig| {
            apply_core(&rig.state, ID, vec![edit(3, 3, "x")], true).unwrap();
          }),
        ),
        (
          "replace range",
          Box::new(|rig| {
            rig.range((0, 3), (0, 4), "yy", "\n");
          }),
        ),
        (
          "enter",
          Box::new(|rig| {
            rig.enter((0, 3), (0, 3), "\n");
          }),
        ),
        (
          "indent",
          Box::new(|rig| {
            rig.indent((0, 0), (1, 1), false, "\n", (0, 100));
          }),
        ),
        (
          "outdent",
          Box::new(|rig| {
            rig.indent((0, 0), (1, 1), true, "\n", (0, 100));
          }),
        ),
        (
          "re-indent",
          Box::new(|rig| {
            rig.reindent((0, 3), (0, 3), CHUNK);
          }),
        ),
        (
          "paste",
          Box::new(|rig| {
            try_paste(rig, (0, 3), (0, 3), b"pasted", false, "\n").unwrap();
          }),
        ),
        (
          "replace all",
          Box::new(|rig| {
            let tmp = rig.dir.path().join("lists");
            replace_all_tracked_core(
              &rig.state,
              &tmp,
              ID,
              "c",
              true,
              "CC",
              "\n",
              CHUNK,
              INTERVAL,
              &mut |_| {},
              None,
            )
            .unwrap();
          }),
        ),
      ];
      for (name, run) in &commands {
        let rig = Rig::new(content, 1 << 20);
        {
          let _held = rig.state.hold_start(ID, Some(before.clone())).unwrap();
          run(&rig);
        }
        assert_eq!(rig.with(|s| s.undo_stack.len()), 1, "{name}: one step");
        assert_eq!(start_of(&rig), Some(before.clone()), "{name}");
        assert!(rig.with(|s| s.pending.is_none()), "{name}: nothing pending");
      }
    }
    #[test]
    fn a_joined_call_leaves_the_start_as_it_is() {
      let rig = Rig::new(b"abc", 1 << 20);
      for (i, at) in [(0u64, 0u64), (0, 1)].into_iter().enumerate() {
        let _held = rig.state.hold_start(ID, Some(sel(at, at))).unwrap();
        apply_core(&rig.state, ID, vec![edit(i as u64, i as u64, "x")], false).unwrap();
      }
      assert_eq!(rig.with(|s| s.undo_stack.len()), 1);
      assert_eq!(start_of(&rig), Some(sel((0, 0), (0, 0))));
    }
    #[test]
    fn a_failed_call_leaves_nothing_pending() {
      let rig = Rig::new(b"abc", 1 << 20);
      {
        let _held = rig.state.hold_start(ID, Some(sel((0, 0), (0, 1)))).unwrap();
        assert!(rig.with(|s| s.pending.is_some()));
        // A separator that is none fails before any change.
        let failed = replace_range_core(
          &rig.state,
          ID,
          &pos((0, 0)),
          &pos((0, 1)),
          "x",
          "x",
          true,
          CHUNK,
          INTERVAL,
          &mut |_| {},
        );
        assert!(failed.is_err());
      }
      assert!(rig.with(|s| s.pending.is_none()));
      assert_eq!(rig.with(|s| s.undo_stack.len()), 0);
      // The command waits for an idle session, so an unknown one is refused.
      assert!(rig.state.hold_start(OTHER, None).is_err());
    }
    #[test]
    fn typing_a_selection_change_and_typing_is_two_steps() {
      let rig = Rig::new(b"abc", 1 << 20);
      let at = |n: u64| sel((0, n), (0, n));
      let typed = |n: u64, new_group: bool| {
        let _held = rig.state.hold_start(ID, Some(at(n))).unwrap();
        apply_core(&rig.state, ID, vec![edit(n, n, "x")], new_group).unwrap();
      };
      typed(0, true);
      typed(1, false);
      assert_eq!(rig.with(|s| s.undo_stack.len()), 1, "typing joins");
      note_selection_core(&rig.state, ID, at(2)).unwrap();
      note_selection_core(&rig.state, ID, at(3)).unwrap();
      assert_eq!(after_of(&rig), Some(at(2)), "only the first is kept");
      typed(2, false);
      assert_eq!(rig.with(|s| s.undo_stack.len()), 2, "the step is sealed");
      // An empty stack takes no note.
      let empty = Rig::new(b"abc", 1 << 20);
      note_selection_core(&empty.state, ID, at(1)).unwrap();
      assert!(empty.with(|s| s.undo_stack.is_empty()));
    }
    #[test]
    fn a_composition_joins_through_a_selection_and_clears_it() {
      let rig = Rig::new(b"abc", 1 << 20);
      let at = |n: u64| sel((0, n), (0, n));
      let typed = |n: u64, new_group: bool, compose: bool| {
        let _held = rig
          .state
          .hold_pending(ID, pending(&at(n), compose, false))
          .unwrap();
        apply_core(&rig.state, ID, vec![edit(n, n, "x")], new_group).unwrap();
      };
      typed(0, true, false);
      note_selection_core(&rig.state, ID, at(1)).unwrap();
      typed(1, false, true);
      assert_eq!(rig.with(|s| s.undo_stack.len()), 1);
      assert_eq!(after_of(&rig), None);
      assert_eq!(start_of(&rig), Some(at(0)));
    }
    #[test]
    fn a_composition_after_a_save_opens_a_step() {
      let rig = Rig::new(b"abc", 1 << 20);
      let at = sel((0, 0), (0, 0));
      {
        let _held = rig.state.hold_start(ID, Some(at.clone())).unwrap();
        apply_core(&rig.state, ID, vec![edit(0, 0, "x")], true).unwrap();
      }
      rig.save();
      {
        let _held = rig
          .state
          .hold_pending(ID, pending(&at, true, false))
          .unwrap();
        apply_core(&rig.state, ID, vec![edit(1, 1, "y")], false).unwrap();
      }
      assert_eq!(rig.with(|s| s.undo_stack.len()), 2);
    }
    #[test]
    fn a_cut_at_a_caret_undoes_to_the_caret() {
      let rig = Rig::new(b"one\ntwo\nthree", 1 << 20);
      let caret_at = sel((1, 1), (1, 1));
      {
        let _held = rig.state.hold_start(ID, Some(caret_at.clone())).unwrap();
        // The line the cut takes, not the caret.
        rig.range((1, 0), (2, 0), "", "\n");
      }
      let undone =
        history_mapped_core(&rig.state, ID, false, CHUNK, INTERVAL, &mut |_| {}).unwrap();
      assert_eq!(undone.restored, Some(caret_at));
      assert_eq!(rig.whole(), b"one\ntwo\nthree");
    }
    #[test]
    fn a_replace_all_step_restores_and_maps_the_selection_both_ways() {
      let rig = Rig::new(b"ab ab ab", 1 << 20);
      let before = sel((0, 1), (0, 4));
      {
        let _held = rig.state.hold_start(ID, Some(before.clone())).unwrap();
        let tmp = rig.dir.path().join("lists");
        replace_all_tracked_core(
          &rig.state,
          &tmp,
          ID,
          "b",
          true,
          "ZZ",
          "\n",
          CHUNK,
          INTERVAL,
          &mut |_| {},
          None,
        )
        .unwrap();
      }
      assert_eq!(rig.whole(), b"aZZ aZZ aZZ");
      let run = |redo: bool| {
        history_mapped_core(&rig.state, ID, redo, CHUNK, INTERVAL, &mut |_| {})
          .unwrap()
          .restored
          .unwrap()
      };
      assert_eq!(run(false), before);
      assert_eq!(rig.whole(), b"ab ab ab");
      // The range maps forward as `SelectionRange.map` does: the lower end
      // before the first hit stays, the upper at the start of the second hit
      // goes past the first one's growth.
      assert_eq!(run(true), sel((0, 1), (0, 5)));
      assert_eq!(rig.whole(), b"aZZ aZZ aZZ");
      assert_eq!(run(false), sel((0, 1), (0, 4)));
    }
    #[test]
    fn a_step_without_a_start_keeps_the_tracked_result() {
      let content = b"hello\nworld\n";
      let tracked = |with_start: bool| {
        let rig = Rig::new(content, 1 << 20);
        {
          let start = with_start.then(|| sel((0, 0), (0, 0)));
          let _held = rig.state.hold_start(ID, start).unwrap();
          apply_core(&rig.state, ID, vec![edit(0, 0, "xy")], true).unwrap();
        }
        let track = [pos((0, 3)), pos((1, 2))];
        history_core(
          &rig.state,
          ID,
          false,
          Some(&track),
          CHUNK,
          INTERVAL,
          &mut |_| {},
        )
        .unwrap()
      };
      let without = tracked(false);
      assert_eq!(without.restored, None);
      assert_eq!(without.tracked, Some([pos((0, 1)), pos((1, 2))]));
      // With a start the step answers with it, and has no tracked pair.
      let with = tracked(true);
      assert_eq!(with.restored, Some(sel((0, 0), (0, 0))));
      assert_eq!(with.tracked, None);
    }
    #[test]
    fn the_selection_a_redo_installs_is_the_first_one_held_after_the_step() {
      let rig = Rig::new(b"hello world", 1 << 20);
      let before = sel((0, 6), (0, 11));
      let after = sel((0, 0), (0, 3));
      {
        let _held = rig.state.hold_start(ID, Some(before.clone())).unwrap();
        apply_core(&rig.state, ID, vec![edit(6, 11, "x")], true).unwrap();
      }
      note_selection_core(&rig.state, ID, after.clone()).unwrap();
      let run = |redo: bool| {
        history_mapped_core(&rig.state, ID, redo, 3, INTERVAL, &mut |_| {})
          .unwrap()
          .restored
          .unwrap()
      };
      assert_eq!(run(false), before);
      assert_eq!(run(true), after);
      // The start rebuilt by the redo is what the next undo returns.
      let rebuilt = run(false);
      assert_eq!(
        (rebuilt.anchor, rebuilt.head),
        (pos((0, 0)), pos((0, 3))),
        "the after selection mapped back through the step"
      );
      assert!(rebuilt.undirectional);
    }
    #[test]
    fn a_selection_noted_after_an_undo_lands_on_the_step_below() {
      let rig = Rig::new(b"abc", 1 << 20);
      let at = |n: u64| sel((0, n), (0, n));
      for n in 0..2 {
        let _held = rig.state.hold_start(ID, Some(at(n))).unwrap();
        apply_core(&rig.state, ID, vec![edit(n, n, "x")], true).unwrap();
      }
      history_mapped_core(&rig.state, ID, false, CHUNK, INTERVAL, &mut |_| {}).unwrap();
      note_selection_core(&rig.state, ID, at(3)).unwrap();
      assert_eq!(after_of(&rig), Some(at(3)));
      // The redo still installs the selection fixed at the undo.
      let redone = history_mapped_core(&rig.state, ID, true, CHUNK, INTERVAL, &mut |_| {})
        .unwrap()
        .restored
        .unwrap();
      assert_eq!((redone.anchor, redone.head), (pos((0, 2)), pos((0, 2))));
    }
    #[test]
    fn an_indent_over_many_lines_keeps_a_change_that_spills_and_maps_like_the_fixture() {
      let lines = 400;
      let content = "ab\n".repeat(lines);
      let rig = Rig::new(content.as_bytes(), 64);
      let before = sel((0, 1), (lines as u64 - 1, 1));
      let _ = rig.try_indent_at((0, 1), (lines as u64 - 1, 1), false, "\n", CHUNK, &before);
      let spilled = rig.with(|s| {
        s.undo_stack
          .last()
          .unwrap()
          .change
          .clone()
          .unwrap()
          .spilled()
      });
      assert!(
        spilled,
        "past the in-memory limit the sections go to a file"
      );
      let undone =
        history_mapped_core(&rig.state, ID, false, CHUNK, INTERVAL, &mut |_| {}).unwrap();
      assert_eq!(undone.restored, Some(before));
      let redone = history_mapped_core(&rig.state, ID, true, CHUNK, INTERVAL, &mut |_| {}).unwrap();
      // Every ends maps to the byte it was: after the two spaces of its line.
      assert_eq!(
        redone.restored.map(|r| (r.anchor, r.head)),
        Some((pos((0, 3)), pos((lines as u64 - 1, 3))))
      );
    }
  }
  /// The core's selection set: what the session holds, how a change of the text
  /// moves it, and the commands that read and write it by line range.
  mod selection_set {
    use super::*;
    use crate::sel_set::{Layout, SelRange, SelSet, RANGE_BYTES};
    /// A layout small enough for a handful of ranges to make a file.
    const SMALL: Layout = Layout {
      inline: 4,
      chunk: 3,
      mem_chunks: 2,
    };
    fn cursor(at: u64) -> SelRange {
      SelRange::cursor(at, 0, None, None)
    }
    fn span(anchor: u64, head: u64) -> SelRange {
      SelRange::range(anchor, head, None, None, 0)
    }
    /// A range from an anchor to a head, as its ends in order and whether it is
    /// inverted.
    fn wire(anchor: Pos, head: Pos) -> WireRange {
      let inverted = (head.line, head.col) < (anchor.line, anchor.col);
      let (from, to) = if inverted {
        (head, anchor)
      } else {
        (anchor, head)
      };
      WireRange {
        from,
        to,
        inverted,
        assoc: 0,
        bidi: None,
        undirectional: false,
        goal: None,
        from_outside: false,
        to_outside: false,
      }
    }
    /// Ten lines of ten digits, so that line `n` starts at byte `11 * n`.
    fn digits() -> Vec<u8> {
      "0123456789\n".repeat(10).into_bytes()
    }
    impl Rig {
      fn small(content: &[u8], min: u64) -> Rig {
        let rig = Rig::new(content, min);
        rig.with(|s| s.sel = SelSet::caret(SMALL));
        rig
      }
      /// Make `ranges` the session's selection.
      fn set_sel(&self, ranges: &[SelRange], main: usize) {
        let ctx = self.state.spill_ctx();
        self.with(|s| {
          let set = SelSet::from_ranges(s.sel.layout(), ctx.as_ref(), ranges, main).unwrap();
          s.set_sel(set);
        });
      }
      /// The session's selection: every range and the main index.
      fn sel(&self) -> (Vec<SelRange>, u64) {
        self.with(|s| {
          let mut set = s.sel.clone();
          (set.ranges(), set.main())
        })
      }
      fn sel_gen(&self) -> u64 {
        self.with(|s| s.sel_generation)
      }
      fn at(&self, offset: u64) -> Pos {
        self.with(|s| pos_chunked(&s.table, offset, CHUNK).unwrap())
      }
      fn sel_in(&self, a: u64, b: u64) -> SelIn {
        sel_in_core(&self.state, ID, a, b, CHUNK, &mut |_| {}).unwrap()
      }
      /// The selection as the view reads it over the whole file.
      fn whole_sel(&self) -> SelIn {
        self.sel_in(0, 1_000_000)
      }
      /// Exactly one caret at 0, read both ways.
      fn assert_one_caret(&self, what: &str) {
        assert_eq!(self.sel(), (vec![cursor(0)], 0), "{what}");
        let all = self.whole_sel();
        assert_eq!(all.count, 1, "{what}");
        assert_eq!(all.ranges.len(), 1, "{what}");
        assert_eq!(all.ranges[0].from, pos((0, 0)), "{what}");
        assert_eq!(all.ranges[0].to, pos((0, 0)), "{what}");
      }
      fn replace_sel(
        &self,
        lines: (u64, u64),
        ranges: &[WireRange],
        main_in: Option<u64>,
        generation: u64,
      ) -> Result<SelState, String> {
        sel_replace_core(
          &self.state,
          ID,
          lines.0,
          lines.1,
          ranges,
          main_in,
          generation,
          CHUNK,
          &mut |_| {},
        )
      }
    }

    #[test]
    fn a_new_session_holds_one_caret_at_the_start() {
      let rig = Rig::new(&digits(), 1 << 20);
      rig.assert_one_caret("new");
      assert_eq!(rig.sel_gen(), 0);
    }
    #[test]
    fn the_ranges_a_view_reads_are_the_ones_that_touch_its_lines() {
      let rig = Rig::small(&digits(), 1 << 20);
      // A (line 0), B (lines 0 to 2), C (line 3), D (lines 3 to 6), E (line 9).
      let all = [
        cursor(3),
        span(8, 25),
        cursor(38),
        span(40, 70),
        cursor(100),
      ];
      rig.set_sel(&all, 3);
      let got = rig.sel_in(3, 4);
      assert_eq!((got.count, got.main, got.main_in), (5, 3, Some(1)));
      assert_eq!(got.sel_generation, rig.sel_gen());
      assert_eq!(got.ranges.len(), 2);
      assert_eq!(
        (got.ranges[0].from, got.ranges[0].to),
        (pos((3, 5)), pos((3, 5)))
      );
      let d = &got.ranges[1];
      assert_eq!((d.from, d.to), (pos((3, 7)), pos((6, 4))));
      assert!(!d.from_outside && d.to_outside, "ends at the window edge");
      // A range that starts before the lines and ends inside them.
      let got = rig.sel_in(1, 2);
      assert_eq!((got.count, got.main_in), (5, None));
      assert_eq!(got.ranges.len(), 1);
      assert!(got.ranges[0].from_outside && !got.ranges[0].to_outside);
      // A range that covers the lines from both sides.
      let got = rig.sel_in(4, 5);
      assert_eq!(got.ranges.len(), 1);
      assert!(got.ranges[0].from_outside && got.ranges[0].to_outside);
      assert_eq!(got.main_in, Some(0));
      // A caret at the end of a line is in it; at the start of the next, not.
      rig.set_sel(&[cursor(10), cursor(11)], 0);
      let first = rig.sel_in(0, 0);
      assert_eq!(first.ranges.len(), 1);
      assert!(!first.ranges[0].from_outside && !first.ranges[0].to_outside);
      let second = rig.sel_in(1, 1);
      assert_eq!(second.ranges.len(), 1);
      assert!(!second.ranges[0].from_outside && !second.ranges[0].to_outside);
      // Lines no range touches.
      rig.set_sel(&all, 3);
      let got = rig.sel_in(7, 8);
      assert_eq!((got.ranges.len(), got.count), (0, 5));
      assert_eq!(got.main_in, None);
      assert!(sel_in_core(&rig.state, ID, 5, 4, CHUNK, &mut |_| {}).is_err());
    }
    #[test]
    fn writing_back_what_was_read_changes_neither_the_set_nor_the_main_index() {
      let rig = Rig::small(&digits(), 1 << 20);
      let sets: [(&[SelRange], usize, (u64, u64)); 4] = [
        // Crossing the start, inside, crossing the end of lines 1 to 2.
        (
          &[span(5, 15), span(20, 30), span(31, 50), cursor(100)],
          2,
          (1, 2),
        ),
        // One range that covers the lines from both sides, and others around it.
        (&[cursor(2), span(4, 60), cursor(90)], 1, (3, 4)),
        (
          &[span(5, 15), span(20, 30), span(31, 50), cursor(100)],
          3,
          (1, 2),
        ),
        // A filed set with flags, wholly in the lines.
        (
          &[
            SelRange::range(9, 3, Some(1.5), Some(1), 1),
            SelRange::undirectional_range(12, 14),
            SelRange::cursor(16, -1, Some(0), None),
            SelRange::range(20, 30, None, None, 1),
            cursor(40),
          ],
          0,
          (0, 2),
        ),
      ];
      for (i, (ranges, main, lines)) in sets.iter().enumerate() {
        rig.set_sel(ranges, *main);
        let before = rig.sel();
        assert_eq!(before.0.len(), ranges.len(), "set {i}");
        let read = rig.sel_in(lines.0, lines.1);
        assert!(!read.ranges.is_empty(), "set {i}");
        let wrote = rig
          .replace_sel(*lines, &read.ranges, read.main_in, read.sel_generation)
          .unwrap();
        assert_eq!(rig.sel(), before, "set {i}");
        assert_eq!(
          (wrote.count, wrote.main),
          (read.count, read.main),
          "set {i}"
        );
        assert_eq!(wrote.sel_generation, rig.sel_gen());
        assert!(wrote.sel_generation > read.sel_generation);
      }
    }
    #[test]
    fn a_range_that_crossed_inside_a_replaced_text_comes_back_from_the_view_as_it_went() {
      let held = |start: u64, extra: &[SelRange]| {
        // A range inside the text a change replaces maps to ends that cross.
        let rig = Rig::small("0123456789abcdefghij\n".repeat(3).as_bytes(), 1 << 20);
        let mut ranges = vec![span(start, start + 2), cursor(start + 3)];
        ranges.extend_from_slice(extra);
        rig.set_sel(&ranges, 1);
        {
          let _held = rig.state.hold_start(ID, Some(sel((0, 5), (0, 3)))).unwrap();
          apply_core(&rig.state, ID, vec![edit(2, 6, "xyz")], true).unwrap();
        }
        rig
      };
      let crossed = SelRange {
        from: 5,
        to: 2,
        inverted: false,
        assoc: -1,
        bidi: None,
        undirectional: false,
        goal: None,
      };
      // One range in memory, and a set so big that it is a file.
      let many: Vec<SelRange> = (0..8).map(|i| span(30 + i * 2, 31 + i * 2)).collect();
      for (extra, filed) in [(Vec::new(), false), (many, true)] {
        let rig = held(3, &extra);
        let (set, main) = rig.sel();
        assert_eq!(set[0], crossed, "crossed, as CodeMirror leaves it");
        assert_eq!(set[1], cursor(5));
        assert_eq!(main, 1);
        assert_eq!(rig.with(|s| s.sel.is_inline()), !filed);
        let before = rig.sel();
        let read = rig.sel_in(0, 0);
        assert_eq!(read.ranges[0].from, pos((0, 5)));
        assert_eq!(read.ranges[0].to, pos((0, 2)));
        assert!(!read.ranges[0].inverted);
        let wrote = rig
          .replace_sel((0, 0), &read.ranges, read.main_in, read.sel_generation)
          .unwrap();
        assert_eq!(rig.sel(), before, "filed {filed}: the set is as it was");
        assert_eq!((wrote.count, wrote.main), (before.0.len() as u64, 1));
        // The whole file, so that the ranges after the crossed one come back too.
        let all = rig.whole_sel();
        let wrote = rig
          .replace_sel((0, 2), &all.ranges, all.main_in, all.sel_generation)
          .unwrap();
        assert_eq!(rig.sel(), before, "filed {filed}: all of it");
        assert_eq!((wrote.count, wrote.main), (before.0.len() as u64, 1));
      }
    }
    #[test]
    fn ranges_the_view_reads_that_are_not_next_to_each_other_come_back_in_their_places() {
      let crossed = SelRange {
        from: 14,
        to: 2,
        inverted: false,
        assoc: -1,
        bidi: None,
        undirectional: false,
        goal: None,
      };
      let cases: [(&[SelRange], bool); 2] = [
        (&[], false),
        (
          &[
            span(40, 41),
            span(44, 45),
            span(48, 49),
            span(52, 53),
            span(56, 57),
          ],
          true,
        ),
      ];
      for (extra, filed) in cases {
        // A range inside a replaced text crosses over; one caret and one range are
        // then written around it by the view.
        let rig = Rig::small(&digits(), 1 << 20);
        rig.set_sel(&[span(4, 6)], 0);
        {
          let _held = rig.state.hold_start(ID, Some(sel((0, 4), (0, 6)))).unwrap();
          apply_core(&rig.state, ID, vec![edit(2, 14, "abcdefgh\nijk")], true).unwrap();
        }
        assert_eq!(rig.sel(), (vec![crossed], 0));
        let first = rig.sel_in(0, 1);
        let mut written = first.ranges.clone();
        written.push(wire(rig.at(9), rig.at(9)));
        written.push(wire(rig.at(15), rig.at(16)));
        let main_in = first.main_in;
        rig
          .replace_sel((0, 1), &written, main_in, first.sel_generation)
          .unwrap();
        // The extra ranges come after, in the file, and make the set a file.
        let ctx = rig.state.spill_ctx();
        let (mut ranges, _) = rig.sel();
        let written_span = SelRange {
          assoc: 0,
          ..span(15, 16)
        };
        assert_eq!(ranges, vec![crossed, cursor(9), written_span]);
        ranges.extend_from_slice(extra);
        rig.with(|s| {
          let set = SelSet::from_ranges(s.sel.layout(), ctx.as_ref(), &ranges, 0).unwrap();
          s.set_sel(set);
        });
        assert_eq!(rig.with(|s| s.sel.is_inline()), !filed);
        let before = rig.sel();
        // The touching ones are the first and the third, with the caret between.
        let read = rig.sel_in(1, 1);
        assert_eq!(read.ranges.len(), 2, "filed {filed}");
        assert_eq!(read.main_in, Some(0));
        let wrote = rig
          .replace_sel((1, 1), &read.ranges, read.main_in, read.sel_generation)
          .unwrap();
        assert_eq!(
          rig.sel(),
          before,
          "filed {filed}: the set and the main index"
        );
        assert_eq!((wrote.count, wrote.main), (before.0.len() as u64, 0));
      }
    }
    #[test]
    fn replacing_ranges_needs_a_main_range_and_a_current_generation() {
      let rig = Rig::small(&digits(), 1 << 20);
      let all = [
        cursor(3),
        span(8, 25),
        cursor(38),
        span(40, 70),
        cursor(100),
      ];
      rig.set_sel(&all, 3);
      let one = |at: u64| {
        let p = rig.at(at);
        wire(p, p)
      };
      let generation = rig.sel_gen();
      // The main range is among the replaced and no other is named.
      assert_eq!(
        rig
          .replace_sel((3, 4), &[one(35)], None, generation)
          .unwrap_err(),
        crate::sel_set::MAIN_REMOVED
      );
      assert_eq!(rig.sel(), (all.to_vec(), 3));
      assert_eq!(rig.sel_gen(), generation, "nothing changed");
      // Naming one makes it the main.
      let done = rig
        .replace_sel((3, 4), &[one(35), one(42)], Some(1), generation)
        .unwrap();
      assert_eq!((done.count, done.main), (5, 3));
      assert_eq!(
        rig.sel().0,
        vec![cursor(3), span(8, 25), cursor(35), cursor(42), cursor(100)]
      );
      // The main range elsewhere stays the main one.
      let generation = rig.sel_gen();
      let done = rig
        .replace_sel((0, 0), &[one(5)], None, generation)
        .unwrap();
      assert_eq!((done.count, done.main), (4, 2));
      assert_eq!(
        rig.sel().0,
        vec![cursor(5), cursor(35), cursor(42), cursor(100)]
      );
      // A range that overlaps another merges into it.
      let generation = rig.sel_gen();
      let done = rig
        .replace_sel(
          (3, 3),
          &[wire(rig.at(33), rig.at(37)), wire(rig.at(36), rig.at(41))],
          Some(1),
          generation,
        )
        .unwrap();
      assert_eq!((done.count, done.main), (3, 1));
      assert_eq!(rig.sel().0[1], span(33, 41));
      // A generation that is not the session's.
      let stale = rig.sel_gen() - 1;
      let before = rig.sel();
      assert_eq!(
        rig
          .replace_sel((0, 0), &[one(5)], Some(0), stale)
          .unwrap_err(),
        SEL_CHANGED
      );
      assert_eq!(rig.sel(), before);
      // A range that lies outside the lines.
      let now = rig.sel_gen();
      assert!(rig.replace_sel((0, 0), &[one(50)], Some(0), now).is_err());
      assert_eq!(rig.sel(), before);
    }
    #[test]
    fn making_one_range_the_whole_selection_replaces_the_set_and_its_file() {
      let flags = |anchor, head| WireRange {
        assoc: 1,
        bidi: Some(2),
        undirectional: true,
        goal: Some(12.5),
        ..wire(anchor, head)
      };
      // A set in memory.
      let rig = Rig::small(&digits(), 1 << 20);
      rig.set_sel(&[cursor(3), cursor(5)], 1);
      let before = rig.sel_gen();
      let done = sel_set_one_core(&rig.state, ID, &flags(pos((2, 4)), pos((1, 1))), CHUNK).unwrap();
      assert_eq!((done.count, done.main), (1, 0));
      assert!(rig.sel_gen() > before);
      assert_eq!(done.sel_generation, rig.sel_gen());
      let want = SelRange {
        from: 12,
        to: 26,
        inverted: true,
        assoc: 1,
        bidi: Some(2),
        undirectional: true,
        goal: Some(12.5),
      };
      assert_eq!(rig.sel(), (vec![want], 0));
      // A filed set that nothing in the journal holds: its file goes.
      let many: Vec<SelRange> = (0..8).map(|i| cursor(i * 4)).collect();
      rig.set_sel(&many, 2);
      assert_eq!(rig.spill_files(), 1);
      let before = rig.sel_gen();
      sel_set_one_core(&rig.state, ID, &flags(pos((0, 1)), pos((0, 3))), CHUNK).unwrap();
      assert!(rig.sel_gen() > before);
      assert_eq!(rig.spill_files(), 0, "the old set's file is removed");
      let want = SelRange {
        from: 1,
        to: 3,
        inverted: false,
        ..want
      };
      assert_eq!(rig.sel(), (vec![want], 0));
      // A filed set that a step holds: its file stays.
      rig.set_sel(&many, 2);
      {
        let _held = rig.state.hold_start(ID, Some(sel((0, 0), (0, 0)))).unwrap();
        apply_core(&rig.state, ID, vec![edit(0, 0, "")], true).unwrap();
        apply_core(&rig.state, ID, vec![edit(0, 0, "x")], true).unwrap();
      }
      assert_eq!(rig.sel().0.len(), 8);
      let files = rig.spill_files();
      assert!(files >= 2, "{files}");
      sel_set_one_core(&rig.state, ID, &flags(pos((0, 1)), pos((0, 3))), CHUNK).unwrap();
      assert_eq!(rig.spill_files(), files - 1, "kept while a step holds it");
      close_core(&rig.state, ID);
      assert_eq!(rig.spill_files(), 0, "gone with the session");
    }

    fn sel(a: (u64, u64), h: (u64, u64)) -> StepSel {
      StepSel {
        anchor: pos(a),
        head: pos(h),
        undirectional: false,
      }
    }
    fn edit(start: u64, end: u64, text: &str) -> Edit {
      Edit {
        start,
        end,
        text: text.to_string(),
        keep_start: false,
        cascade: false,
      }
    }
    /// Where CodeMirror's `mapPos` puts `pos` through the replaces `(from, to,
    /// inserted length)`, ascending and apart, written out for itself.
    fn ref_map(pos: u64, assoc: i8, edits: &[(u64, u64, u64)]) -> u64 {
      let mut shift = 0i64;
      for &(from, to, ins) in edits {
        if pos < from {
          break;
        }
        if to > pos || (to == pos && from == to && assoc < 0) {
          let kept = if pos == from || assoc < 0 {
            0
          } else {
            ins as i64
          };
          return (from as i64 + shift + kept) as u64;
        }
        shift += ins as i64 - (to - from) as i64;
      }
      (pos as i64 + shift) as u64
    }
    /// What `EditorSelection.map(change, -1)` makes of `ranges`.
    fn expected(
      rig: &Rig,
      ranges: &[SelRange],
      main: usize,
      edits: &[(u64, u64, u64)],
    ) -> (Vec<SelRange>, u64) {
      let mapped: Vec<SelRange> = ranges
        .iter()
        .map(|r| r.map(-1, &mut |p, a| Ok(ref_map(p, a, edits))).unwrap())
        .collect();
      let ctx = rig.state.spill_ctx();
      let mut set = SelSet::from_ranges(SMALL, ctx.as_ref(), &mapped, main).unwrap();
      (set.ranges(), set.main())
    }
    /// Sets of one range and of many, for the commands to map.
    fn sets() -> Vec<(Vec<SelRange>, usize)> {
      vec![
        (vec![span(1, 4)], 0),
        (vec![cursor(3)], 0),
        (
          vec![
            cursor(0),
            span(1, 3),
            cursor(5),
            span(8, 14),
            cursor(15),
            span(18, 20),
          ],
          3,
        ),
      ]
    }

    #[test]
    fn every_command_that_changes_the_text_maps_the_selection_as_codemirror_does() {
      let text = b"  abc\nde\nfg\nhijk\nlmn\nopq\n";
      let before = sel((0, 0), (0, 0));
      type Command = Box<dyn Fn(&Rig)>;
      type Case<'a> = (&'a str, &'a [u8], Command, Vec<(u64, u64, u64)>);
      let commands: Vec<Case> = vec![
        (
          "apply",
          text,
          Box::new(|rig| {
            apply_core(
              &rig.state,
              ID,
              vec![edit(3, 3, "x"), edit(14, 16, "")],
              true,
            )
            .unwrap();
          }),
          vec![(3, 3, 1), (14, 16, 0)],
        ),
        (
          "replace range",
          text,
          Box::new(|rig| {
            rig.range((0, 3), (0, 4), "yy", "\n");
          }),
          vec![(3, 4, 2)],
        ),
        (
          "enter",
          text,
          Box::new(|rig| {
            rig.enter((0, 3), (0, 3), "\n");
          }),
          vec![(3, 3, 3)],
        ),
        (
          "indent",
          text,
          Box::new(|rig| {
            rig.indent((0, 0), (1, 1), false, "\n", (0, 100));
          }),
          vec![(0, 0, 2), (6, 6, 2)],
        ),
        (
          "outdent",
          text,
          Box::new(|rig| {
            rig.indent((0, 0), (1, 1), true, "\n", (0, 100));
          }),
          vec![(0, 2, 0)],
        ),
        (
          "re-indent",
          text,
          Box::new(|rig| {
            rig.reindent((0, 3), (0, 3), CHUNK);
          }),
          vec![(0, 2, 0)],
        ),
        (
          "paste",
          text,
          Box::new(|rig| {
            try_paste(rig, (0, 3), (0, 3), b"pasted", false, "\n").unwrap();
          }),
          vec![(3, 3, 6)],
        ),
        (
          "replace all",
          b"ab ab ab\nab\nab ab\nab\nxyz\n",
          Box::new(|rig| {
            let tmp = rig.dir.path().join("lists");
            replace_all_tracked_core(
              &rig.state,
              &tmp,
              ID,
              "ab",
              true,
              "XYZ",
              "\n",
              CHUNK,
              INTERVAL,
              &mut |_| {},
              None,
            )
            .unwrap();
          }),
          vec![
            (0, 2, 3),
            (3, 5, 3),
            (6, 8, 3),
            (9, 11, 3),
            (12, 14, 3),
            (15, 17, 3),
            (18, 20, 3),
          ],
        ),
      ];
      for (name, content, run, edits) in &commands {
        for (ranges, main) in sets() {
          let rig = Rig::small(content, 1 << 20);
          rig.set_sel(&ranges, main);
          let want = expected(&rig, &ranges, main, edits);
          let generation = rig.sel_gen();
          {
            let _held = rig.state.hold_start(ID, Some(before.clone())).unwrap();
            run(&rig);
          }
          assert!(rig.sel_gen() > generation, "{name}");
          assert_eq!(rig.sel(), want, "{name}: {} range(s)", ranges.len());
          // The answer the view reads is the same set.
          let read = rig.whole_sel();
          assert_eq!(read.count, want.0.len() as u64, "{name}");
          assert_eq!(read.main, want.1, "{name}");
        }
      }
    }
    #[test]
    fn an_undo_or_redo_of_a_step_without_a_start_maps_the_selection_by_its_change() {
      // A replace-all with no start: the change list maps the set both ways.
      let rig = Rig::small(b"ab ab ab\nab\nxyz\n", 1 << 20);
      let tmp = rig.dir.path().join("lists");
      replace_all_tracked_core(
        &rig.state,
        &tmp,
        ID,
        "ab",
        true,
        "XYZ",
        "\n",
        CHUNK,
        INTERVAL,
        &mut |_| {},
        None,
      )
      .unwrap();
      let ranges = [
        cursor(1),
        span(4, 9),
        cursor(13),
        span(14, 16),
        cursor(18),
        cursor(20),
      ];
      rig.set_sel(&ranges, 1);
      history_core(&rig.state, ID, false, None, CHUNK, INTERVAL, &mut |_| {}).unwrap();
      assert_eq!(rig.whole(), b"ab ab ab\nab\nxyz\n");
      // After the replace the text holds `XYZ` where `ab` was: undo maps back.
      let back = [(0u64, 3u64, 2u64), (4, 7, 2), (8, 11, 2), (12, 15, 2)];
      let want = expected(&rig, &ranges, 1, &back);
      assert_eq!(rig.sel(), want);
      history_core(&rig.state, ID, true, None, CHUNK, INTERVAL, &mut |_| {}).unwrap();
      assert_eq!(rig.whole(), b"XYZ XYZ XYZ\nXYZ\nxyz\n");
      let ahead = [(0u64, 2u64, 3u64), (3, 5, 3), (6, 8, 3), (9, 11, 3)];
      let again = expected(&rig, &want.0, want.1 as usize, &ahead);
      assert_eq!(rig.sel(), again);
      // A typed step with no start has no change to map: one caret at 0.
      let rig = Rig::small(b"abc def", 1 << 20);
      apply_core(&rig.state, ID, vec![edit(1, 1, "x")], true).unwrap();
      rig.set_sel(&[cursor(3)], 0);
      history_core(&rig.state, ID, false, None, CHUNK, INTERVAL, &mut |_| {}).unwrap();
      rig.assert_one_caret("undo of a step with no change");
      rig.set_sel(&[cursor(3)], 0);
      history_core(&rig.state, ID, true, None, CHUNK, INTERVAL, &mut |_| {}).unwrap();
      rig.assert_one_caret("redo of a step with no change");
    }
    /// The reads a hook sees, each with whether the session's lock was free.
    fn probe(rig: &Rig, free: &std::cell::RefCell<Vec<bool>>) {
      free
        .borrow_mut()
        .push(rig.state.sessions.try_lock().is_ok());
    }
    fn many(n: u64) -> Vec<SelRange> {
      (0..n).map(|i| span(i * 2, i * 2 + 1)).collect()
    }
    #[test]
    fn a_set_past_the_inline_limit_is_mapped_and_located_with_the_lock_released() {
      let text = "abcdefgh\n".repeat(10);
      let run = |ranges: &[SelRange]| {
        let rig = Rig::small(text.as_bytes(), 1 << 20);
        rig.set_sel(ranges, 0);
        let free = std::cell::RefCell::new(Vec::new());
        {
          let _held = rig.state.hold_start(ID, Some(sel((0, 0), (0, 0)))).unwrap();
          replace_range_core(
            &rig.state,
            ID,
            &pos((0, 0)),
            &pos((0, 1)),
            "xx",
            "\n",
            true,
            CHUNK,
            INTERVAL,
            &mut |_| probe(&rig, &free),
          )
          .unwrap();
        }
        (rig, free.into_inner())
      };
      let (_, small) = run(&[cursor(3)]);
      let (rig, big) = run(&many(12));
      assert!(small.iter().all(|f| *f));
      assert!(big.iter().all(|f| *f), "the lock is free at every read");
      // 12 ranges in blocks of 3: four blocks more than a caret reads.
      assert!(
        big.len() >= small.len() + 4,
        "{} {}",
        big.len(),
        small.len()
      );
      assert_eq!(rig.sel().0.len(), 12);
      // The same for locating the lines of a view.
      let free = std::cell::RefCell::new(Vec::new());
      sel_in_core(&rig.state, ID, 0, 3, CHUNK, &mut |_| probe(&rig, &free)).unwrap();
      let free = free.into_inner();
      assert!(free.len() >= 3, "{}", free.len());
      assert!(free.iter().all(|f| *f));
    }
    /// The change file a step holds, when it is on disk.
    fn change_file(rig: &Rig) -> Option<std::path::PathBuf> {
      rig.with(|s| {
        s.undo_stack
          .last()
          .and_then(|st| st.change.as_ref()?.file_path())
      })
    }
    fn truncate(path: &Path) {
      let file = fs::OpenOptions::new().write(true).open(path).unwrap();
      file.set_len(0).unwrap();
    }
    #[test]
    fn a_set_in_memory_is_mapped_through_a_change_on_disk_and_loses_the_pass_to_a_failure() {
      let lines = 60u64;
      let content = "ab\n".repeat(lines as usize);
      let ranges = [span(1, 50), cursor(100)];
      let edits: Vec<(u64, u64, u64)> = (0..lines).map(|k| (3 * k, 3 * k, 2)).collect();
      let indent = |rig: &Rig, between: &mut dyn FnMut(usize)| {
        let _held = rig.state.hold_start(ID, Some(sel((0, 0), (0, 0)))).unwrap();
        rig
          .try_indent((0, 1), (lines - 1, 1), false, "\n", (0, 100), between)
          .unwrap();
      };
      // The pass maps the inline set through the file.
      let rig = Rig::small(content.as_bytes(), 64);
      rig.set_sel(&ranges, 0);
      let want = expected(&rig, &ranges, 0, &edits);
      indent(&rig, &mut |_| {});
      assert!(change_file(&rig).is_some(), "the change went to a file");
      assert_eq!(rig.sel(), want);
      // A read failure while it maps: the command's result stands, one caret.
      let rig = Rig::small(content.as_bytes(), 64);
      rig.set_sel(&ranges, 0);
      let mut cut = false;
      indent(&rig, &mut |_| {
        if !cut {
          if let Some(path) = change_file(&rig) {
            truncate(&path);
            cut = true;
          }
        }
      });
      assert!(cut, "the pass read the change file");
      assert_eq!(rig.whole().len(), content.len() + 2 * lines as usize);
      rig.assert_one_caret("a failed read");
    }
    #[test]
    fn a_set_in_memory_is_mapped_through_a_replace_all_and_loses_the_pass_to_a_failure() {
      let content = "ab ab ab\nab\nab ab\nab\nxyz\n";
      let ranges = [span(1, 4), cursor(15)];
      let edits: Vec<(u64, u64, u64)> = [0u64, 3, 6, 9, 12, 15, 18]
        .iter()
        .map(|&at| (at, at + 2, 3))
        .collect();
      let replace = |rig: &Rig, between: &mut dyn FnMut(usize)| {
        let _held = rig.state.hold_start(ID, Some(sel((0, 0), (0, 0)))).unwrap();
        let tmp = rig.dir.path().join("lists");
        replace_all_tracked_core(
          &rig.state, &tmp, ID, "ab", true, "XYZ", "\n", CHUNK, INTERVAL, between, None,
        )
        .unwrap();
      };
      let rig = Rig::small(content.as_bytes(), 1 << 20);
      rig.set_sel(&ranges, 1);
      let want = expected(&rig, &ranges, 1, &edits);
      replace(&rig, &mut |_| {});
      assert_eq!(rig.sel(), want);
      let rig = Rig::small(content.as_bytes(), 1 << 20);
      rig.set_sel(&ranges, 1);
      let mut cut = false;
      replace(&rig, &mut |_| {
        if !cut {
          let list = rig.with(|s| match s.undo_stack.last().map(|st| &st.entry) {
            Some(JournalEntry::Replace(entry)) => Some(entry.list.path().to_path_buf()),
            _ => None,
          });
          if let Some(path) = list {
            truncate(&path);
            cut = true;
          }
        }
      });
      assert!(cut, "the pass read the change list");
      assert_eq!(rig.with(|s| s.table.len()), content.len() as u64 + 7);
      rig.with(|s| assert_eq!((s.sel_generation > 0, s.busy), (true, false)));
      assert_eq!(rig.sel(), (vec![cursor(0)], 0), "a failed read of a list");
    }
    #[test]
    fn a_change_that_was_not_built_leaves_one_caret_and_the_command_its_result() {
      let rig = Rig::small(b"abc def", 1 << 20);
      rig.set_sel(&[span(1, 5), cursor(6)], 1);
      // No selection before the command: the step keeps no change.
      let stats = apply_core(&rig.state, ID, vec![edit(2, 2, "xyz")], true).unwrap();
      assert_eq!(stats.total_bytes, 10);
      assert_eq!(rig.whole(), b"abxyzc def");
      rig.assert_one_caret("an apply with no start");
      rig.set_sel(&[span(1, 5), cursor(6)], 1);
      rig.range((0, 0), (0, 1), "q", "\n");
      assert_eq!(rig.whole(), b"qbxyzc def");
      rig.assert_one_caret("a range with no start");
    }
    #[test]
    fn a_command_that_fails_after_changing_the_text_leaves_one_caret() {
      let content = "ab ab ab\nab\nxyz\n";
      for through in ["undo_core", "history_core"] {
        let rig = Rig::small(content.as_bytes(), 1 << 20);
        {
          let _held = rig.state.hold_start(ID, Some(sel((0, 0), (0, 0)))).unwrap();
          let tmp = rig.dir.path().join("lists");
          replace_all_tracked_core(
            &rig.state,
            &tmp,
            ID,
            "ab",
            true,
            "XYZ",
            "\n",
            CHUNK,
            INTERVAL,
            &mut |_| {},
            None,
          )
          .unwrap();
        }
        rig.set_sel(&[cursor(1), span(4, 9)], 1);
        arm_failure_after_take_back();
        let undone = if through == "undo_core" {
          // The same step through the path of a step with no start.
          rig.with(|s| s.undo_stack.last_mut().unwrap().sel_start = None);
          undo_core(&rig.state, ID)
        } else {
          history_core(&rig.state, ID, false, None, CHUNK, INTERVAL, &mut |_| {})
        };
        assert!(undone.is_err(), "{through}");
        assert_eq!(
          rig.whole(),
          content.as_bytes(),
          "{through}: the text was put back"
        );
        rig.assert_one_caret(through);
      }
    }
    #[test]
    fn an_undo_or_a_redo_that_fails_before_writing_the_text_leaves_the_selection_as_it_was() {
      // A step whose first inverse edit reaches past the text: the read of what it
      // removes fails before the table is touched.
      let corrupt = |rig: &Rig, redo: bool| {
        rig.with(|s| {
          let stack = if redo {
            &mut s.redo_stack
          } else {
            &mut s.undo_stack
          };
          match &mut stack.last_mut().unwrap().entry {
            JournalEntry::Edits(group) => group.last_mut().unwrap().end = 1 << 40,
            JournalEntry::Replace(_) | JournalEntry::Run(_) => panic!("a typing step"),
          }
        });
      };
      for through in ["session", "history"] {
        for redo in [false, true] {
          let rig = Rig::small(b"abc def ghi", 1 << 20);
          {
            let _held = rig.state.hold_start(ID, Some(sel((0, 0), (0, 0)))).unwrap();
            apply_core(&rig.state, ID, vec![edit(3, 3, "XYZ")], true).unwrap();
          }
          if redo {
            history_core(&rig.state, ID, false, None, CHUNK, INTERVAL, &mut |_| {}).unwrap();
          }
          rig.set_sel(&[span(1, 2), cursor(6), span(8, 9)], 1);
          corrupt(&rig, redo);
          let (set, generation) = (rig.sel(), rig.sel_gen());
          let (undo_len, redo_len) = rig.with(|s| (s.undo_stack.len(), s.redo_stack.len()));
          let text = rig.whole();
          let result = if through == "session" {
            rig.with(|s| {
              if redo {
                s.redo(None).map(|_| ())
              } else {
                s.undo(None).map(|_| ())
              }
            })
          } else {
            history_core(&rig.state, ID, redo, None, CHUNK, INTERVAL, &mut |_| {}).map(|_| ())
          };
          let what = format!("{through} redo {redo}");
          assert!(result.is_err(), "{what}");
          assert_eq!(rig.sel(), set, "{what}: the selection is as it was");
          assert_eq!(rig.sel_gen(), generation, "{what}: and was not written");
          assert_eq!(rig.whole(), text, "{what}");
          assert_eq!(
            rig.with(|s| (s.undo_stack.len(), s.redo_stack.len())),
            (undo_len, redo_len),
            "{what}"
          );
        }
      }
    }
    #[test]
    fn an_undo_or_a_redo_of_a_replace_all_that_fails_before_the_layer_leaves_the_selection_as_it_was(
    ) {
      for through in ["session", "history"] {
        for redo in [false, true] {
          let rig = Rig::small(b"ab ab ab\nab\nxyz\n", 1 << 20);
          {
            let _held = rig.state.hold_start(ID, Some(sel((0, 0), (0, 0)))).unwrap();
            let tmp = rig.dir.path().join("lists");
            replace_all_tracked_core(
              &rig.state,
              &tmp,
              ID,
              "ab",
              true,
              "XYZ",
              "\n",
              CHUNK,
              INTERVAL,
              &mut |_| {},
              None,
            )
            .unwrap();
          }
          if redo {
            history_core(&rig.state, ID, false, None, CHUNK, INTERVAL, &mut |_| {}).unwrap();
          }
          rig.set_sel(&[span(1, 2), cursor(6), span(8, 9)], 1);
          let (set, generation) = (rig.sel(), rig.sel_gen());
          let text = rig.whole();
          FAIL_BEFORE_LAYER.with(|f| f.set(true));
          let result = if through == "session" {
            rig.with(|s| {
              if redo {
                s.redo(None).map(|_| ())
              } else {
                s.undo(None).map(|_| ())
              }
            })
          } else {
            history_core(&rig.state, ID, redo, None, CHUNK, INTERVAL, &mut |_| {}).map(|_| ())
          };
          FAIL_BEFORE_LAYER.with(|f| f.set(false));
          let what = format!("{through} redo {redo}");
          assert!(result.is_err(), "{what}");
          assert_eq!(rig.sel(), set, "{what}: the selection is as it was");
          assert_eq!(rig.sel_gen(), generation, "{what}: and was not written");
          assert_eq!(rig.whole(), text, "{what}: the text was not touched");
        }
      }
    }
    #[test]
    fn a_mapping_that_goes_stale_or_fails_after_the_text_change_leaves_one_caret() {
      let text = "abcdefgh\n".repeat(10);
      let start = sel((0, 0), (0, 0));
      let command = |rig: &Rig, between: &mut dyn FnMut(usize)| {
        let _held = rig.state.hold_start(ID, Some(start.clone())).unwrap();
        replace_range_core(
          &rig.state,
          ID,
          &pos((0, 0)),
          &pos((0, 1)),
          "xx",
          "\n",
          true,
          CHUNK,
          INTERVAL,
          between,
        )
        .unwrap()
      };
      let fresh = || {
        let rig = Rig::small(text.as_bytes(), 1 << 20);
        rig.set_sel(&many(12), 4);
        rig
      };
      let rig = fresh();
      command(&rig, &mut |_| {});
      let want = expected(&rig, &many(12), 4, &[(0, 1, 2)]);
      assert_eq!(rig.sel(), want, "the mapping installs");
      // The selection moved while it was mapped: at the first and at a later read.
      for offset in [0, 2] {
        let rig = fresh();
        let mut first: Option<usize> = None;
        let result = command(&rig, &mut |n| {
          if first.is_none() && rig.with(|s| s.undo_stack.len()) == 1 {
            first = Some(n);
          }
          if first.is_some_and(|f| n == f + offset) {
            rig.with(|s| s.sel_generation += 1);
          }
        });
        assert!(first.is_some());
        assert_eq!(rig.whole()[..2], *b"xx");
        assert!(result.generation > 0);
        rig.assert_one_caret("a moved selection");
      }
      // A read of the set that fails.
      let rig = fresh();
      let file = rig.with(|s| s.sel.file_path()).unwrap();
      fs::remove_file(file).unwrap();
      let result = command(&rig, &mut |_| {});
      assert!(result.total_bytes > 0);
      rig.assert_one_caret("a failed read of the set");
      // A write of the result that fails.
      let rig = fresh();
      stats::fail_create_at(1);
      command(&rig, &mut |_| {});
      stats::fail_create_at(0);
      assert_eq!(rig.whole()[..2], *b"xx");
      rig.assert_one_caret("a failed write of the result");
      // A mapping left for a content that has moved on is not installed either.
      let rig = fresh();
      rig.with(|s| {
        let taken = s.take_sel();
        let change = ChangeMap::of_edits(&[(0, 1, 2)], 90, None).unwrap();
        s.remap = Some(Remap {
          set: taken,
          how: How::Change(change, false),
          generation: s.generation + 1,
          sel_generation: s.sel_generation,
        });
      });
      finish_sel(&rig.state, ID, &mut || {});
      rig.assert_one_caret("a content that moved");
      let rig = fresh();
      rig.with(|s| {
        let taken = s.take_sel();
        let change = ChangeMap::of_edits(&[(0, 1, 2)], 90, None).unwrap();
        s.remap = Some(Remap {
          set: taken,
          how: How::Change(change, false),
          generation: s.generation,
          sel_generation: s.sel_generation,
        });
      });
      finish_sel(&rig.state, ID, &mut || {});
      assert_eq!(rig.sel().0.len(), 12, "when nothing moved it installs");
    }
    /// A session whose newest step has a start set and an after set of `n` ranges
    /// each, and the text before the step.
    fn stepped(n: u64) -> Rig {
      let rig = Rig::small("0123456789\n".repeat(30).as_bytes(), 1 << 20);
      rig.set_sel(&many(n), 3.min(n as usize - 1));
      {
        let at = rig.at(6);
        let main = StepSel {
          anchor: at,
          head: rig.at(7),
          undirectional: false,
        };
        let _held = rig.state.hold_start(ID, Some(main)).unwrap();
        apply_core(&rig.state, ID, vec![edit(100, 100, "x")], true).unwrap();
      }
      let later: Vec<SelRange> = (0..n).map(|i| span(40 + i * 2, 41 + i * 2)).collect();
      rig.set_sel(&later, 0);
      note_selection_core(&rig.state, ID, sel((3, 7), (3, 8))).unwrap();
      rig
    }
    fn undo_once(rig: &Rig, redo: bool, between: &mut dyn FnMut(usize)) -> UndoResult {
      history_mapped_core(&rig.state, ID, redo, CHUNK, INTERVAL, between).unwrap()
    }
    fn records(rig: &Rig, redo: bool) -> (bool, bool) {
      rig.with(|s| {
        let top = if redo {
          s.redo_stack.last()
        } else {
          s.undo_stack.last()
        }
        .unwrap();
        (top.sel_start.is_some(), top.sel_after.is_some())
      })
    }
    #[test]
    fn an_undo_and_a_redo_install_the_sets_the_step_recorded() {
      for n in [1u64, 2, 9] {
        let rig = stepped(n);
        let text = "0123456789\n".repeat(30);
        let undone = undo_once(&rig, false, &mut |_| {});
        let want_main = sel((0, 6), (0, 7));
        // The start set is the session's set before the step, with its main range
        // as the editor gave it.
        let main = 3.min(n as usize - 1);
        let mut start = many(n);
        start[main] = span(6, 7);
        assert_eq!(rig.sel(), (start, main as u64), "n {n}");
        assert_eq!(undone.restored, Some(want_main.clone()), "n {n}");
        assert_eq!(rig.whole(), text.as_bytes());
        assert!(rig.sel_gen() > 0);
        // The redo installs what was held after the step, with its main range as
        // the editor gave it.
        let redone = undo_once(&rig, true, &mut |_| {});
        let later: Vec<SelRange> = (0..n).map(|i| span(40 + i * 2, 41 + i * 2)).collect();
        assert_eq!(rig.sel(), (later.clone(), 0), "n {n}");
        assert_eq!(redone.restored, Some(sel((3, 7), (3, 8))), "n {n}");
        // Undo again: the start rebuilt by mapping the after set back through the step.
        let again = undo_once(&rig, false, &mut |_| {});
        assert_eq!(again.restored, Some(sel((3, 7), (3, 8))), "n {n}");
        assert_eq!(rig.sel(), (later, 0), "n {n}");
      }
    }
    #[test]
    fn a_failed_or_stale_install_after_an_undo_or_a_redo_leaves_one_caret_and_no_records() {
      for n in [1u64, 9] {
        for redo in [false, true] {
          // How many reads the undo or redo makes.
          let reads = {
            let rig = stepped(n);
            if redo {
              undo_once(&rig, false, &mut |_| {});
            }
            let mut count = 0;
            undo_once(&rig, redo, &mut |_| count += 1);
            count
          };
          assert!(reads > 0, "n {n}");
          let setup = || {
            let rig = stepped(n);
            if redo {
              undo_once(&rig, false, &mut |_| {});
            }
            rig
          };
          let text = |rig: &Rig| rig.whole() == "0123456789\n".repeat(30).into_bytes();
          let done = |rig: &Rig, result: &UndoResult, what: &str| {
            assert!(result.restored.is_none(), "{what}: n {n} redo {redo}");
            assert_eq!(text(rig), !redo, "{what}: the text change stands");
            rig.assert_one_caret(what);
            // The step it moved records no selection, so a later undo or redo of it
            // takes the tracked path.
            assert_eq!(records(rig, !redo), (false, false), "{what}");
            let tracked = history_core(
              &rig.state,
              ID,
              !redo,
              Some(&[pos((0, 1)), pos((0, 2))]),
              CHUNK,
              INTERVAL,
              &mut |_| {},
            )
            .unwrap();
            assert!(
              tracked.restored.is_none() && tracked.tracked.is_some(),
              "{what}"
            );
          };
          // The install is stale: the selection moved at the last read.
          let rig = setup();
          let result = undo_once(&rig, redo, &mut |k| {
            if k == reads - 1 {
              rig.with(|s| s.sel_generation += 1);
            }
          });
          done(&rig, &result, "stale");
          // A read of the step's start fails.
          let rig = setup();
          if n > 1 {
            let top = rig.with(|s| {
              let stack = if redo { &s.redo_stack } else { &s.undo_stack };
              stack
                .last()
                .unwrap()
                .sel_start
                .as_ref()
                .unwrap()
                .set
                .file_path()
            });
            fs::remove_file(top.expect("a set past the inline limit is a file")).unwrap();
            let result = undo_once(&rig, redo, &mut |_| {});
            done(&rig, &result, "a failed read");
          } else {
            // A locate that fails: the content moved on under the pass.
            let result = undo_once(&rig, redo, &mut |k| {
              if k == 0 {
                rig.with(|s| s.generation += 1);
              }
            });
            done(&rig, &result, "a failed locate");
          }
          // A write of a set that fails.
          if n > 1 {
            let rig = setup();
            stats::fail_create_at(1);
            let result = undo_once(&rig, redo, &mut |_| {});
            stats::fail_create_at(0);
            done(&rig, &result, "a failed write");
          }
        }
      }
    }
    // --- recorded: what CodeMirror's history does with several ranges ----------

    #[derive(serde::Deserialize, Clone, PartialEq, Debug)]
    struct MPair {
      anchor: u64,
      head: u64,
    }
    #[derive(serde::Deserialize, Clone, PartialEq, Debug)]
    struct MSet {
      ranges: Vec<MPair>,
      main: u64,
    }
    #[derive(serde::Deserialize)]
    struct MChange {
      from: u64,
      to: u64,
      insert: String,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct MRow {
      kind: String,
      changes: Vec<MChange>,
      new_group: bool,
      joined: bool,
      sel_before: MSet,
      sel_after: MSet,
      lines: Vec<String>,
    }
    #[derive(serde::Deserialize)]
    struct MCase {
      name: String,
      input: String,
      start: MSet,
      rows: Vec<MRow>,
    }
    fn multi_cases() -> Vec<MCase> {
      serde_json::from_str(include_str!(
        "../../src/lib/util/__fixtures__/cm-history-multi.json"
      ))
      .unwrap()
    }
    impl Rig {
      /// Make `set` the session's selection, as the view does it.
      fn put_set(&self, set: &MSet) {
        let last = self.with(|s| s.table.line_count()) - 1;
        let ranges: Vec<WireRange> = set
          .ranges
          .iter()
          .map(|r| wire(self.at(r.anchor), self.at(r.head)))
          .collect();
        self
          .replace_sel((0, last), &ranges, Some(set.main), self.sel_gen())
          .unwrap();
      }
      fn main_of(&self, set: &MSet) -> StepSel {
        let main = &set.ranges[set.main as usize];
        StepSel {
          anchor: self.at(main.anchor),
          head: self.at(main.head),
          undirectional: false,
        }
      }
      /// The session's selection as recorded sets are written.
      fn set_now(&self) -> MSet {
        let (ranges, main) = self.sel();
        MSet {
          ranges: ranges
            .iter()
            .map(|r| MPair {
              anchor: r.anchor(),
              head: r.head(),
            })
            .collect(),
          main,
        }
      }
    }
    fn run_multi(case: &MCase, layout: Layout, min: u64, chunk: usize) {
      let what = format!("{} {layout:?} min {min} chunk {chunk}", case.name);
      let rig = Rig::new(case.input.as_bytes(), min);
      rig.with(|s| s.sel = SelSet::caret(layout));
      let mut cur = case.start.clone();
      rig.put_set(&cur);
      assert_eq!(rig.set_now(), cur, "{what}: the start");
      let mut armed = false;
      for (i, row) in case.rows.iter().enumerate() {
        let what = format!("{what} row {i} {}", row.kind);
        let steps = rig.with(|s| s.undo_stack.len());
        match row.kind.as_str() {
          "select" => {
            if armed && cur != row.sel_after {
              note_selection_core(&rig.state, ID, rig.main_of(&cur)).unwrap();
              armed = false;
            }
            rig.put_set(&row.sel_after);
            cur = row.sel_after.clone();
          }
          "edit" => {
            assert_eq!(cur, row.sel_before, "{what}: the selection before");
            let edits: Vec<Edit> = row
              .changes
              .iter()
              .map(|c| edit(c.from, c.to, &c.insert))
              .collect();
            {
              let _held = rig
                .state
                .hold_pending(
                  ID,
                  Pending {
                    start: Some(rig.main_of(&cur)),
                    compose: false,
                    fuse: false,
                  },
                )
                .unwrap();
              apply_core(&rig.state, ID, edits, row.new_group).unwrap();
            }
            rig.put_set(&row.sel_after);
            cur = row.sel_after.clone();
            armed = true;
            let now = rig.with(|s| s.undo_stack.len());
            assert_eq!(now == steps, row.joined, "{what}: joined");
          }
          _ => {
            let redo = row.kind == "redo";
            let done =
              history_mapped_core(&rig.state, ID, redo, chunk, INTERVAL, &mut |_| {}).unwrap();
            assert_eq!(
              rig.set_now(),
              row.sel_after,
              "{what}: the selection installed"
            );
            assert_eq!(
              done.restored,
              Some(rig.main_of(&row.sel_after)),
              "{what}: restored"
            );
            cur = row.sel_after.clone();
            armed = true;
          }
        }
        assert_eq!(rig.set_now(), cur, "{what}: the session's selection");
        assert_eq!(
          String::from_utf8(rig.whole()).unwrap(),
          row.lines.join("\n"),
          "{what}: text"
        );
      }
      assert!(!rig.with(|s| s.busy));
    }
    #[test]
    fn several_ranges_are_undone_and_redone_as_codemirror_does() {
      let all = multi_cases();
      assert!(all.len() >= 8, "{}", all.len());
      let small = Layout {
        inline: 1,
        chunk: 2,
        mem_chunks: 1,
      };
      for case in &all {
        for layout in [Layout::STANDARD, SMALL, small] {
          for min in [1u64 << 20, 4] {
            for chunk in [1usize << 20, 3] {
              run_multi(case, layout, min, chunk);
            }
          }
        }
      }
    }
    #[test]
    fn the_multi_range_fixture_holds_the_cases_the_slice_names() {
      let names: Vec<String> = multi_cases().into_iter().map(|c| c.name).collect();
      for needle in [
        "two carets typing",
        "three carets typing",
        "a selection over several ranges deleted",
        "a selection change of several ranges after a step",
        "ranges that merge on the redo mapping",
      ] {
        assert!(names.iter().any(|n| n.contains(needle)), "no case {needle}");
      }
    }
    #[test]
    fn without_a_folder_a_set_past_the_inline_limit_fails_and_leaves_the_selection_alone() {
      let rig = Rig::without_folder(&digits());
      rig.with(|s| s.sel = SelSet::caret(SMALL));
      let one = |at: u64| {
        let p = rig.at(at);
        wire(p, p)
      };
      let four: Vec<WireRange> = (0..4).map(|i| one(i * 3)).collect();
      let done = rig
        .replace_sel((0, 9), &four, Some(0), rig.sel_gen())
        .unwrap();
      assert_eq!(done.count, 4);
      let before = (rig.sel(), rig.sel_gen());
      let five: Vec<WireRange> = (0..5).map(|i| one(i * 3)).collect();
      assert!(rig
        .replace_sel((0, 9), &five, Some(0), rig.sel_gen())
        .is_err());
      assert_eq!((rig.sel(), rig.sel_gen()), before);
      // A change that maps a set in memory stays in memory.
      {
        let _held = rig.state.hold_start(ID, Some(sel((0, 0), (0, 0)))).unwrap();
        rig.range((0, 0), (0, 1), "xyz", "\n");
      }
      assert_eq!(rig.sel().0.len(), 4);
    }
    #[test]
    fn the_journal_holds_its_sets_within_the_bounds_whatever_the_count() {
      let rig = Rig::small("0123456789\n".repeat(40).as_bytes(), 1 << 20);
      let ranges = |k: u64| -> Vec<SelRange> {
        (0..9)
          .map(|i| span(i * 3 + k % 3, i * 3 + k % 3 + 1))
          .collect()
      };
      for i in 0..(UNDO_LIMIT as u64 + 12) {
        rig.set_sel(&ranges(i), 4);
        // Reading the set fills the session's cache, which a copy must not take.
        rig.sel_in(0, 40);
        assert!(rig.with(|s| s.sel.cached_records()) > 0);
        let main = StepSel {
          anchor: rig.at(12 + i % 3),
          head: rig.at(13 + i % 3),
          undirectional: false,
        };
        {
          let _held = rig.state.hold_start(ID, Some(main)).unwrap();
          apply_core(&rig.state, ID, vec![edit(200, 200, "x")], true).unwrap();
        }
        note_selection_core(&rig.state, ID, sel((0, 1), (0, 2))).unwrap();
      }
      for _ in 0..140 {
        undo_once(&rig, false, &mut |_| {});
      }
      for _ in 0..60 {
        undo_once(&rig, true, &mut |_| {});
      }
      let layout = SMALL;
      let cap = layout.mem_chunks * layout.chunk;
      let (undo, redo) = rig.with(|s| (s.undo_stack.len(), s.redo_stack.len()));
      assert_eq!(undo, UNDO_LIMIT - 80, "{undo}");
      assert_eq!(redo, 80, "{redo}");
      let (live, held, largest) = rig.with(|s| {
        let mut held: Vec<&SelSet> = Vec::new();
        for step in s.undo_stack.iter().chain(&s.redo_stack) {
          held.extend(step.sel_start.iter().map(|h| &h.set));
          held.extend(step.sel_after.iter().map(|h| &h.set));
        }
        // The session's own set shares or has a file of its own.
        assert!(
          s.sel.cached_records() <= cap,
          "the session's cache is bounded"
        );
        let mut refs: HashMap<std::path::PathBuf, usize> = HashMap::new();
        for set in held.iter().copied().chain([&s.sel]) {
          if let Some(path) = set.file_path() {
            *refs.entry(path).or_default() += 1;
          }
        }
        let mut largest = 0;
        for set in &held {
          assert_eq!(set.cached_records(), 0, "a held set keeps no cache");
          largest = largest.max(set.len());
          match set.file_path() {
            Some(path) => {
              assert!(set.len() > layout.inline as u64);
              assert_eq!(set.holders(), refs[&path], "one holder per set");
            }
            None => assert!(
              set.len() <= layout.inline as u64,
              "a small set stays in memory"
            ),
          }
        }
        (
          refs.keys().cloned().collect::<Vec<_>>(),
          held.len(),
          largest,
        )
      });
      assert!(held >= UNDO_LIMIT, "{held}");
      let files = rig.spill_files();
      assert_eq!(
        files,
        live.len(),
        "a file for every set, and none left over"
      );
      assert!(files <= 2 * UNDO_LIMIT + 1, "{files}");
      let disk: u64 = live
        .iter()
        .map(|path| fs::metadata(path).unwrap().len())
        .sum();
      assert!(
        disk <= RANGE_BYTES as u64 * (2 * UNDO_LIMIT as u64 + 2) * largest,
        "{disk}"
      );
      close_core(&rig.state, ID);
      assert_eq!(
        rig.spill_files(),
        0,
        "no file remains after the session closes"
      );
    }
  }
  /// A command at every range of the selection (`windowed_run`): against what
  /// CodeMirror does, against flat models, and the layers, the join, the history
  /// and the bounds it keeps.
  mod runs {
    use super::*;
    use crate::sel_set::{Layout, SelRange, SelSet, RANGE_BYTES};
    use serde_json::json;

    const BIG: usize = 1 << 20;
    /// Layouts of the session's set: in memory, and filed with blocks of 1, 2 and
    /// 4096 ranges.
    fn layouts() -> Vec<Layout> {
      vec![
        Layout::STANDARD,
        Layout {
          inline: 1,
          chunk: 1,
          mem_chunks: 2,
        },
        Layout {
          inline: 1,
          chunk: 2,
          mem_chunks: 1,
        },
        Layout {
          inline: 1,
          chunk: 4096,
          mem_chunks: 2,
        },
      ]
    }
    fn wire(anchor: Pos, head: Pos, assoc: i8) -> WireRange {
      let inverted = (head.line, head.col) < (anchor.line, anchor.col);
      let (from, to) = if inverted {
        (head, anchor)
      } else {
        (anchor, head)
      };
      WireRange {
        from,
        to,
        inverted,
        assoc,
        bidi: None,
        undirectional: false,
        goal: None,
        from_outside: false,
        to_outside: false,
      }
    }
    impl Rig {
      fn last_line(&self) -> u64 {
        self.with(|s| s.table.line_count()).saturating_sub(1)
      }
      fn sgen(&self) -> u64 {
        self.with(|s| s.sel_generation)
      }
      fn all_sel(&self) -> SelIn {
        sel_in_core(
          &self.state,
          ID,
          0,
          self.last_line() + 1_000_000,
          CHUNK,
          &mut |_| {},
        )
        .unwrap()
      }
      /// Make `ranges` the session's selection, as the view does it.
      fn put_wire(&self, ranges: &[WireRange], main: u64) {
        let last = self.last_line();
        sel_replace_core(
          &self.state,
          ID,
          0,
          last,
          ranges,
          Some(main),
          self.sgen(),
          CHUNK,
          &mut |_| {},
        )
        .unwrap();
      }
      fn text(&self) -> String {
        String::from_utf8(self.whole()).unwrap()
      }
      /// Edit lists in the spill folder.
      fn lists_on_disk(&self) -> usize {
        fs::read_dir(self.dir.path().join("spills")).map_or(0, |entries| {
          entries
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("el-"))
            .count()
        })
      }
      /// Steps of the journal that are runs.
      fn run_steps(&self) -> usize {
        self.with(|s| {
          s.undo_stack
            .iter()
            .chain(&s.redo_stack)
            .filter(|st| matches!(st.entry, JournalEntry::Run(_)))
            .count()
        })
      }
      #[allow(clippy::too_many_arguments)]
      fn try_run(
        &self,
        text: &str,
        sep: &str,
        new_group: bool,
        compose: bool,
        window: (u64, u64),
        chunk: usize,
        interval: u64,
        between: &mut dyn FnMut(usize),
      ) -> Result<RunResult, String> {
        run_core(
          &self.state,
          ID,
          "replace_selection",
          &json!({ "text": text }),
          sep,
          self.sgen(),
          window,
          new_group,
          compose,
          chunk,
          interval,
          between,
        )
      }
      /// A run over the whole text, a step of its own.
      fn run(&self, text: &str, sep: &str) -> RunResult {
        self
          .try_run(
            text,
            sep,
            true,
            false,
            (0, self.last_line()),
            CHUNK,
            INTERVAL,
            &mut |_| {},
          )
          .unwrap()
      }
    }
    // --- recorded: what CodeMirror does -------------------------------------------

    #[derive(serde::Deserialize, Clone)]
    struct FAt {
      line: u64,
      col: u64,
    }
    #[derive(serde::Deserialize, Clone)]
    struct FOut {
      anchor: FAt,
      head: FAt,
      assoc: i8,
    }
    #[derive(serde::Deserialize, Clone)]
    struct FSel {
      ranges: Vec<FOut>,
      main: u64,
    }
    #[derive(serde::Deserialize)]
    #[serde(rename_all = "camelCase")]
    struct FRow {
      kind: String,
      text: Option<String>,
      new_group: Option<bool>,
      compose: Option<bool>,
      before: FSel,
      after: FSel,
      lines: Vec<String>,
      raw: Option<FRaw>,
      undos: usize,
      redos: usize,
    }
    /// The bytes of the text after a transaction, for each insert separator.
    #[derive(serde::Deserialize)]
    struct FRaw {
      lf: String,
      crlf: String,
    }
    #[derive(serde::Deserialize)]
    struct FCase {
      name: String,
      input: String,
      /// The break each `\n` of the input is written with, when the case names them.
      breaks: Option<Vec<String>>,
      start: FSel,
      rows: Vec<FRow>,
    }
    fn run_cases() -> Vec<FCase> {
      serde_json::from_str(include_str!("../../src/lib/util/__fixtures__/cm-run.json")).unwrap()
    }
    fn at(p: &FAt) -> Pos {
      Pos {
        line: p.line,
        col: p.col,
      }
    }
    impl Rig {
      /// Make `sel` the selection: one range through `windowed_sel_set_one`, as
      /// a jump leaves it, any other through `windowed_sel_replace`.
      fn put_fixture(&self, sel: &FSel) {
        let ranges: Vec<WireRange> = sel
          .ranges
          .iter()
          .map(|r| wire(at(&r.anchor), at(&r.head), r.assoc))
          .collect();
        match ranges.as_slice() {
          [one] => {
            sel_set_one_core(&self.state, ID, one, CHUNK).unwrap();
          }
          _ => self.put_wire(&ranges, sel.main),
        }
      }
      fn main_step(sel: &FSel) -> StepSel {
        let main = &sel.ranges[sel.main as usize];
        StepSel {
          anchor: at(&main.anchor),
          head: at(&main.head),
          undirectional: false,
        }
      }
      /// The selection as the fixture writes it.
      fn fixture_sel(&self) -> FSel {
        let all = self.all_sel();
        FSel {
          ranges: all
            .ranges
            .iter()
            .map(|r| {
              let (anchor, head) = if r.inverted {
                (r.to, r.from)
              } else {
                (r.from, r.to)
              };
              FOut {
                anchor: FAt {
                  line: anchor.line,
                  col: anchor.col,
                },
                head: FAt {
                  line: head.line,
                  col: head.col,
                },
                assoc: r.assoc,
              }
            })
            .collect(),
          main: all.main,
        }
      }
    }
    fn same(a: &FSel, b: &FSel) -> bool {
      a.main == b.main
        && a.ranges.len() == b.ranges.len()
        && a.ranges.iter().zip(&b.ranges).all(|(x, y)| {
          (
            x.anchor.line,
            x.anchor.col,
            x.head.line,
            x.head.col,
            x.assoc,
          ) == (
            y.anchor.line,
            y.anchor.col,
            y.head.line,
            y.head.col,
            y.assoc,
          )
        })
    }
    fn show(s: &FSel) -> String {
      let mut out = format!("main {}:", s.main);
      for r in &s.ranges {
        out.push_str(&format!(
          " ({}:{} {}:{} a{})",
          r.anchor.line, r.anchor.col, r.head.line, r.head.col, r.assoc
        ));
      }
      out
    }
    /// The text with every break a `\n`.
    fn lines_of(text: &str) -> String {
      text.replace("\r\n", "\n").replace('\r', "\n")
    }
    fn replay(case: &FCase, style: &str, sep: &str, layout: Layout, chunk: usize) {
      let what = format!(
        "{} (breaks {style:?}, insert {sep:?}, {layout:?}, chunk {chunk})",
        case.name
      );
      let input = match &case.breaks {
        Some(breaks) => {
          let mut next = breaks.iter();
          case
            .input
            .chars()
            .map(|c| match c {
              '\n' => next.next().unwrap().clone(),
              _ => c.to_string(),
            })
            .collect()
        }
        None => case.input.replace('\n', style),
      };
      let rig = Rig::new(input.as_bytes(), 1 << 20);
      rig.with(|s| s.sel = SelSet::caret(layout));
      rig.put_fixture(&case.start);
      assert!(same(&rig.fixture_sel(), &case.start), "{what}: the start");
      for (i, row) in case.rows.iter().enumerate() {
        let what = format!("{what}, row {i} {}", row.kind);
        match row.kind.as_str() {
          "replace" => {
            assert!(same(&rig.fixture_sel(), &row.before), "{what}: before");
            let result = rig
              .try_run(
                row.text.as_deref().unwrap(),
                sep,
                row.new_group.unwrap(),
                row.compose.unwrap(),
                (0, rig.last_line()),
                chunk,
                INTERVAL,
                &mut |_| {},
              )
              .unwrap();
            assert!(!result.reload_only, "{what}");
          }
          "select" => {
            note_selection_core(&rig.state, ID, Rig::main_step(&row.before)).unwrap();
            rig.put_fixture(&row.after);
          }
          _ => {
            let redo = row.kind == "redo";
            history_core(&rig.state, ID, redo, None, chunk, INTERVAL, &mut |_| {}).unwrap();
          }
        }
        assert_eq!(lines_of(&rig.text()), row.lines.join("\n"), "{what}: text");
        // The bytes, with the lone `\r` the front end rewrites rewritten.
        if let Some(raw) = &row.raw {
          let want = if sep == "\n" { &raw.lf } else { &raw.crlf };
          assert_eq!(&rig.text(), want, "{what}: bytes");
        }
        let got = rig.fixture_sel();
        assert!(
          same(&got, &row.after),
          "{what}: selection {} but CodeMirror has {}",
          show(&got),
          show(&row.after)
        );
        let (undos, redos) = rig.with(|s| (s.undo_stack.len(), s.redo_stack.len()));
        assert_eq!((undos, redos), (row.undos, row.redos), "{what}: steps");
      }
      assert!(!rig.with(|s| s.busy), "{what}");
      assert_eq!(rig.lists_on_disk(), rig.run_steps(), "{what}: lists");
    }
    #[test]
    fn a_command_at_every_range_does_what_codemirror_does() {
      let all = run_cases();
      assert!(all.len() >= 40, "{}", all.len());
      for case in &all {
        for style in ["\n", "\r\n", "\r"] {
          // A case that names its breaks is written once, as it names them.
          if case.breaks.is_some() && style != "\n" {
            continue;
          }
          for sep in ["\n", "\r\n"] {
            for layout in layouts() {
              for chunk in [1usize, 2, BIG] {
                replay(case, style, sep, layout, chunk);
              }
            }
          }
        }
      }
    }
    // --- the helpers of the tests that follow --------------------------------------

    use crate::edit_list::probe;
    use crate::replace_layer::{layer_depth, top_layer_dir, Dir as LayerDir};
    use crate::spill::stats;

    impl Rig {
      fn pos_of(&self, offset: u64) -> Pos {
        self.with(|s| pos_chunked(&s.table, offset, CHUNK).unwrap())
      }
      /// Make carets at these offsets the selection, the last the main one.
      fn carets(&self, at: &[u64]) {
        let ranges: Vec<WireRange> = at
          .iter()
          .map(|&o| {
            let p = self.pos_of(o);
            wire(p, p, 0)
          })
          .collect();
        self.put_wire(&ranges, ranges.len() as u64 - 1);
      }
      fn depth(&self) -> usize {
        self.with(|s| layer_depth(&s.table))
      }
      fn files(&self, prefix: &str) -> usize {
        fs::read_dir(self.dir.path().join("spills")).map_or(0, |entries| {
          entries
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with(prefix))
            .count()
        })
      }
      fn all_files(&self) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(self.dir.path().join("spills"))
          .map(|entries| {
            entries
              .flatten()
              .map(|e| e.file_name().to_string_lossy().to_string())
              .collect()
          })
          .unwrap_or_default();
        names.sort();
        names
      }
      fn apply_edit(&self, start: u64, end: u64, text: &str) {
        let edit = Edit {
          start,
          end,
          text: text.to_string(),
          keep_start: false,
          cascade: false,
        };
        apply_core(&self.state, ID, vec![edit], true).unwrap();
      }
      /// One replace-all as the view starts it, a step with a selection before it.
      fn replace_all(&self, query: &str, to: &str) -> ReplaceAllOutcome {
        let _held = self
          .state
          .hold_start(
            ID,
            Some(StepSel {
              anchor: Pos { line: 0, col: 0 },
              head: Pos { line: 0, col: 0 },
              undirectional: false,
            }),
          )
          .unwrap();
        replace_all_tracked_core(
          &self.state,
          &self.dir.path().join("spills"),
          ID,
          query,
          true,
          to,
          "\n",
          CHUNK,
          INTERVAL,
          &mut |_| {},
          None,
        )
        .unwrap()
      }
      fn history(&self, redo: bool) -> UndoResult {
        history_core(&self.state, ID, redo, None, CHUNK, INTERVAL, &mut |_| {}).unwrap()
      }
      /// Everything a failed command must leave as it was.
      /// What a pass that failed or went stale must leave: all of `before`, but
      /// for the one bump of the generation the test made to stop it.
      fn assert_only_bumped(&self, before: &(Everything, Vec<String>), what: &str) {
        let after = (self.state_of(), self.all_files());
        assert_eq!(after.1, before.1, "{what}: files");
        assert_eq!(after.0 .0, before.0 .0, "{what}: text");
        assert_eq!(after.0 .2, before.0 .2, "{what}: selection generation");
        assert_eq!(after.0 .3, before.0 .3, "{what}: set");
        let (b, a) = (before.0 .1, after.0 .1);
        assert_eq!((a.0, a.1, a.3, a.4), (b.0, b.1, b.3, b.4), "{what}: stacks");
        assert_eq!(a.2, b.2 + 1, "{what}: only the test's bump");
        assert!(!a.5, "{what}: still busy");
        assert_eq!(self.files("sp-"), 0, "{what}: a flat file is left");
      }
      fn state_of(&self) -> Everything {
        let set = self.with(|s| {
          let mut set = s.sel.clone();
          (set.ranges(), set.main())
        });
        (self.text(), self.marks(), self.sgen(), set)
      }
    }
    /// What a failed command must leave as it was: the text, the stacks and
    /// generations, the selection's generation, and the selection.
    type Everything = (
      String,
      (usize, usize, u64, u64, usize, bool),
      u64,
      (Vec<SelRange>, u64),
    );
    /// `n` lines of the same length: `line0`, `line1` and so on.
    fn doc_of(n: usize) -> String {
      (0..n).map(|i| format!("line{i}\n")).collect()
    }
    fn typed(n: usize) -> String {
      (0..n).map(|i| (b'a' + (i % 26) as u8) as char).collect()
    }
    /// The offsets of the line starts of `doc_of(n)`.
    fn starts_of(n: usize) -> Vec<u64> {
      (0..n as u64).map(|i| i * 6).collect()
    }
    /// `doc_of(lines)` with `prefix` typed at the start of every line.
    fn typed_doc(lines: usize, prefix: &str) -> String {
      (0..lines).map(|i| format!("{prefix}line{i}\n")).collect()
    }

    #[test]
    fn a_bad_separator_and_an_outdated_selection_are_refused_before_a_pass_starts() {
      let rig = Rig::new(doc_of(4).as_bytes(), 1 << 20);
      rig.carets(&starts_of(4));
      rig.run("a", "\n");
      let before = (rig.state_of(), rig.all_files());
      let mut calls = 0;
      let mut count = |_: usize| calls += 1;
      let bad = rig.try_run("x", "\r", true, false, (0, 4), CHUNK, INTERVAL, &mut count);
      assert_eq!(bad.unwrap_err(), "invalid insert separator");
      let outdated = run_core(
        &rig.state,
        ID,
        "replace_selection",
        &json!({ "text": "x" }),
        "\n",
        rig.sgen() - 1,
        (0, 4),
        true,
        false,
        CHUNK,
        INTERVAL,
        &mut count,
      );
      assert_eq!(outdated.unwrap_err(), SEL_CHANGED);
      let unknown = run_core(
        &rig.state,
        ID,
        "no_such_command",
        &json!({}),
        "\n",
        rig.sgen(),
        (0, 4),
        true,
        false,
        CHUNK,
        INTERVAL,
        &mut count,
      );
      assert_eq!(unknown.unwrap_err(), "unknown-command");
      assert_eq!(calls, 0, "no pass started");
      assert_eq!((rig.state_of(), rig.all_files()), before);
    }
    #[test]
    fn a_run_without_a_folder_is_refused_and_changes_nothing() {
      let rig = Rig::without_folder(doc_of(3).as_bytes());
      rig.carets(&starts_of(3));
      let before = rig.state_of();
      let result = rig.try_run("x", "\n", true, false, (0, 3), CHUNK, INTERVAL, &mut |_| {});
      assert!(result.is_err());
      assert_eq!(rig.state_of(), before);
    }
    #[test]
    fn typing_at_the_same_carets_joins_one_step_over_one_layer() {
      let rig = Rig::new(doc_of(5).as_bytes(), 1 << 20);
      rig.carets(&starts_of(5));
      rig.run("a", "\n");
      for c in ["b", "c", "d"] {
        let result = rig
          .try_run(c, "\n", false, false, (0, 5), CHUNK, INTERVAL, &mut |_| {})
          .unwrap();
        assert!(!result.reload_only);
      }
      assert_eq!(rig.text(), typed_doc(5, "abcd"));
      assert_eq!(rig.with(|s| s.undo_stack.len()), 1);
      assert_eq!(rig.depth(), 1, "one layer");
      assert_eq!(
        rig.lists_on_disk(),
        1,
        "the lists that were joined are gone"
      );
      assert_eq!(rig.run_steps(), 1);
      // A step after a pause, and one after a save, are steps of their own.
      rig.run("e", "\n");
      assert_eq!(rig.with(|s| s.undo_stack.len()), 2);
      assert_eq!(rig.depth(), 2);
      rig.save();
      let result = rig
        .try_run(
          "f",
          "\n",
          false,
          false,
          (0, 5),
          CHUNK,
          INTERVAL,
          &mut |_| {},
        )
        .unwrap();
      assert!(!result.reload_only);
      assert_eq!(rig.with(|s| s.undo_stack.len()), 3, "a save seals the step");
      assert_eq!(rig.text(), typed_doc(5, "abcdef"));
    }
    #[test]
    fn an_apply_never_joins_a_run_step_and_a_run_never_joins_a_typing_step() {
      let rig = Rig::new(doc_of(4).as_bytes(), 1 << 20);
      rig.carets(&starts_of(4));
      rig.run("a", "\n");
      apply_core(
        &rig.state,
        ID,
        vec![Edit {
          start: 1,
          end: 1,
          text: "x".to_string(),
          keep_start: false,
          cascade: false,
        }],
        false,
      )
      .unwrap();
      assert_eq!(rig.with(|s| s.undo_stack.len()), 2, "the apply made a step");
      assert!(rig.with(|s| matches!(s.undo_stack[1].entry, JournalEntry::Edits(_))));
      rig.carets(&starts_of(4));
      rig
        .try_run(
          "b",
          "\n",
          false,
          false,
          (0, 4),
          CHUNK,
          INTERVAL,
          &mut |_| {},
        )
        .unwrap();
      assert_eq!(rig.with(|s| s.undo_stack.len()), 3, "the run made a step");
      assert!(rig.with(|s| matches!(s.undo_stack[2].entry, JournalEntry::Run(_))));
    }
    #[test]
    fn a_layer_comes_off_when_nothing_edited_the_table_and_an_inverse_goes_on_when_something_did() {
      let doc = doc_of(4);
      let top = |rig: &Rig| rig.with(|s| top_layer_dir(&s.table));
      // Run steps one over the other come off in turn.
      let rig = Rig::new(doc.as_bytes(), 1 << 20);
      rig.carets(&starts_of(4));
      rig.run("a", "\n");
      rig.run("b", "\n");
      assert_eq!((rig.depth(), top(&rig)), (2, Some(LayerDir::Forward)));
      rig.history(false);
      assert_eq!((rig.depth(), top(&rig)), (1, Some(LayerDir::Forward)));
      rig.history(false);
      assert_eq!((rig.depth(), top(&rig)), (0, None));
      assert_eq!(rig.text(), doc);
      // An edit at the end of the text, undone, leaves the layer the top one.
      let rig = Rig::new(doc.as_bytes(), 1 << 20);
      rig.carets(&starts_of(4));
      rig.run("a", "\n");
      let len = rig.whole().len() as u64;
      rig.apply_edit(len, len, "tail");
      rig.history(false);
      rig.history(false);
      assert_eq!((rig.depth(), top(&rig)), (0, None), "taken off");
      assert_eq!(rig.text(), doc);
      // An edit inside it, undone, does not: the inverse goes over the table.
      let rig = Rig::new(doc.as_bytes(), 1 << 20);
      rig.carets(&starts_of(4));
      rig.run("a", "\n");
      rig.apply_edit(3, 3, "mid");
      rig.history(false);
      rig.history(false);
      assert_eq!((rig.depth(), top(&rig)), (2, Some(LayerDir::Inverse)));
      assert_eq!(rig.text(), doc);
      rig.history(true);
      assert_eq!((rig.depth(), top(&rig)), (3, Some(LayerDir::Forward)));
      assert_eq!(rig.text(), typed_doc(4, "a"));
      rig.history(false);
      assert_eq!(rig.text(), doc);
    }
    #[test]
    fn more_run_steps_than_twice_the_limit_are_undone_and_redone_with_the_layers_kept_down() {
      let lines = 6;
      let rig = Rig::new(doc_of(lines).as_bytes(), 1 << 20);
      rig.carets(&starts_of(lines));
      let total = 2 * LAYER_LIMIT + 3;
      for n in 1..=total {
        rig.run(&typed(n)[n - 1..n], "\n");
        assert!(rig.depth() <= LAYER_LIMIT, "run {n}: {}", rig.depth());
        assert_eq!(rig.text(), typed_doc(lines, &typed(n)), "run {n}");
        assert!(rig.files("sp-") <= 1, "one live flat file");
      }
      for n in (0..total).rev() {
        rig.history(false);
        assert!(rig.depth() <= LAYER_LIMIT, "undo to {n}: {}", rig.depth());
        assert_eq!(rig.text(), typed_doc(lines, &typed(n)), "undo to {n}");
      }
      for n in 1..=total {
        rig.history(true);
        assert!(rig.depth() <= LAYER_LIMIT, "redo to {n}: {}", rig.depth());
        assert_eq!(rig.text(), typed_doc(lines, &typed(n)), "redo to {n}");
      }
    }
    #[test]
    fn replace_alls_and_runs_in_turn_keep_the_layers_down_through_the_limit() {
      let lines = 5;
      let doc: String = (0..lines).map(|i| format!("k0 line{i}\n")).collect();
      let rig = Rig::new(doc.as_bytes(), 1 << 20);
      // Carets at the start of every line, 9 bytes apart.
      let at: Vec<u64> = (0..lines as u64).map(|i| i * 9).collect();
      rig.carets(&at);
      let (mut prefix, mut token) = (String::new(), 0usize);
      let want = |prefix: &str, token: usize| -> String {
        (0..lines)
          .map(|i| format!("{prefix}k{token} line{i}\n"))
          .collect()
      };
      let mut seen = vec![want("", 0)];
      for i in 0..(2 * LAYER_LIMIT + 4) {
        if i % 3 == 1 {
          rig.replace_all(&format!("k{token}"), &format!("k{}", token + 1));
          token += 1;
        } else {
          let c = typed(i + 1)[i..i + 1].to_string();
          rig.run(&c, "\n");
          prefix.push_str(&c);
        }
        assert!(rig.depth() <= LAYER_LIMIT, "step {i}: {}", rig.depth());
        assert_eq!(rig.text(), want(&prefix, token), "step {i}");
        seen.push(rig.text());
      }
      for step in (0..seen.len() - 1).rev() {
        rig.history(false);
        assert!(rig.depth() <= LAYER_LIMIT);
        assert_eq!(rig.text(), seen[step], "undo to {step}");
      }
      for (step, text) in seen.iter().enumerate().skip(1) {
        rig.history(true);
        assert!(rig.depth() <= LAYER_LIMIT);
        assert_eq!(&rig.text(), text, "redo to {step}");
      }
    }
    #[test]
    fn a_flat_file_lives_with_the_table_it_was_made_for() {
      let lines = 4;
      let rig = Rig::new(doc_of(lines).as_bytes(), 1 << 20);
      rig.carets(&starts_of(lines));
      for n in 1..=LAYER_LIMIT + 2 {
        rig.run(&typed(n)[n - 1..n], "\n");
      }
      assert_eq!(rig.files("sp-"), 1, "the flat file");
      assert_eq!(rig.lists_on_disk(), LAYER_LIMIT + 2);
      // A save rebuilds the table over the file: the flat file goes, and the
      // lists stay for the undo.
      rig.save();
      assert_eq!(rig.files("sp-"), 0);
      assert_eq!(rig.lists_on_disk(), LAYER_LIMIT + 2);
      assert_eq!(rig.depth(), 0);
      // The next flatten makes another, and a close removes everything.
      rig.carets(&starts_of(lines));
      for n in 0..LAYER_LIMIT + 1 {
        rig.run(&typed(n + 1)[n..n + 1], "\n");
      }
      assert_eq!(rig.files("sp-"), 1);
      close_core(&rig.state, ID);
      assert_eq!(rig.all_files(), Vec::<String>::new());
    }
    #[test]
    fn a_range_between_breaks_is_rewritten_so_no_lone_cr_joins_a_lf() {
      // The model of the rewrite, written out by hand for the cases the slice names.
      type Case<'a> = (&'a [u8], &'a [(u64, u64)], &'a str);
      let cases: [Case; 3] = [
        // Touching ranges deleted between a lone `\r` and a `\n`.
        (b"a\rxy\nb", &[(2, 3), (3, 4)], ""),
        // A run of `\r` with a deleted byte inside, then a `\n` after a deleted one.
        (b"\r\rX\rY\n", &[(2, 3), (4, 5)], ""),
        // Carets between consecutive lone `\r` inserting a break.
        (b"a\r\r\rb", &[(2, 2), (3, 3)], "\n"),
      ];
      // The text after, and where the carets are in it, for each separator.
      type Want<'a> = (&'a str, &'a str, &'a [u64]);
      let want: [[Want; 2]; 3] = [
        [("\n", "a\n\nb", &[2]), ("\r\n", "a\r\n\nb", &[3])],
        [("\n", "\n\n\n\n", &[2, 3]), ("\r\n", "\r\r\r\n\n", &[2, 4])],
        [
          ("\n", "a\n\n\n\n\rb", &[3, 5]),
          ("\r\n", "a\r\r\n\r\r\n\rb", &[4, 7]),
        ],
      ];
      for (i, (pre, ranges, text)) in cases.iter().enumerate() {
        for (sep, expected, carets) in want[i] {
          let rig = Rig::new(pre, 1 << 20);
          let at: Vec<WireRange> = ranges
            .iter()
            .map(|&(a, b)| wire(rig.pos_of(a), rig.pos_of(b), 0))
            .collect();
          rig.put_wire(&at, 0);
          rig.run(text, sep);
          assert_eq!(rig.text(), expected, "case {i} with {sep:?}");
          // Every caret is at the end of what its range was replaced by.
          let got: Vec<u64> = rig.with(|s| s.sel.clone().ranges().iter().map(|r| r.from).collect());
          assert_eq!(got, carets, "case {i} {sep:?}");
          rig.history(false);
          assert_eq!(rig.whole(), pre.to_vec(), "case {i}: undone");
        }
      }
    }
    #[test]
    fn every_table_a_run_makes_answers_for_its_lines_as_a_flat_text_does() {
      let doc = "a\r\nb\rc\nd\r\ne\r\r\nf\r\n".to_string();
      let flat_starts = |s: &str| -> Vec<u64> { starts(s.as_bytes()) };
      for interval in 1..=7u64 {
        for sep in ["\n", "\r\n"] {
          let rig = Rig::new(doc.as_bytes(), 1 << 20);
          rig.carets(&flat_starts(&doc));
          let what = format!("interval {interval} sep {sep:?}");
          let run = |text: &str, new_group: bool| {
            rig
              .try_run(
                text,
                sep,
                new_group,
                false,
                (0, 9),
                CHUNK,
                interval,
                &mut |_| {},
              )
              .unwrap();
          };
          // A forward layer, two of them, and one taken off and put on again.
          run("x\ny", true);
          rig.check_index(&format!("{what}: forward"));
          run("", true);
          rig.check_index(&format!("{what}: a deletion"));
          run("\n", true);
          rig.check_index(&format!("{what}: stacked"));
          rig.history(false);
          rig.check_index(&format!("{what}: off"));
          rig.history(true);
          rig.check_index(&format!("{what}: on"));
          // An inverse over an edited table, and the forward after it.
          rig.apply_edit(1, 1, "m");
          rig.history(false);
          rig.history(false);
          rig.check_index(&format!("{what}: inverse"));
          rig.history(true);
          rig.check_index(&format!("{what}: forward again"));
          // Past the limit the text is flattened.
          rig.carets(&flat_starts(&rig.text()));
          for n in 0..LAYER_LIMIT + 2 {
            run(&typed(n + 1)[n..n + 1], true);
            rig.check_index(&format!("{what}: run {n}"));
          }
          assert!(rig.depth() <= LAYER_LIMIT, "{what}");
          assert_eq!(rig.files("sp-"), 1, "{what}: flattened");
        }
      }
    }
    impl Rig {
      /// The table's line count, line starts and lines of offsets, against a flat
      /// text's.
      fn check_index(&self, what: &str) {
        let flat = self.whole();
        let want = starts(&flat);
        self.with(|s| {
          let t = &s.table;
          let lines = if flat.is_empty() {
            0
          } else {
            want.len() as u64
          };
          assert_eq!(t.line_count(), lines, "{what}: count");
          for (i, &start) in want.iter().enumerate() {
            assert_eq!(
              t.line_to_offset(i as u64).unwrap(),
              start,
              "{what}: line {i}"
            );
          }
          for offset in 0..=flat.len() as u64 {
            let line = want.partition_point(|&st| st <= offset) as u64 - 1;
            assert_eq!(
              t.offset_to_line(offset).unwrap(),
              line,
              "{what}: offset {offset}"
            );
          }
        });
      }
    }
    // --- failures and a pass gone stale ----------------------------------------------

    const SMALL: Layout = Layout {
      inline: 4,
      chunk: 3,
      mem_chunks: 2,
    };
    /// Arm a failure of the next spill file made, and disarm it.
    fn failing<R>(f: impl FnOnce() -> R) -> R {
      stats::fail_create_at(1);
      let out = f();
      stats::fail_create_at(0);
      out
    }
    #[test]
    fn a_run_that_fails_or_goes_stale_changes_nothing_and_leaves_no_file() {
      let fresh = || {
        let rig = Rig::new(doc_of(9).as_bytes(), 1 << 20);
        rig.with(|s| s.sel = SelSet::caret(SMALL));
        rig.carets(&starts_of(9));
        rig.run("a", "\n");
        rig
      };
      // The carets cannot be written while the list is built.
      let rig = fresh();
      let before = (rig.state_of(), rig.all_files());
      let failed =
        failing(|| rig.try_run("x", "\n", true, false, (0, 9), CHUNK, INTERVAL, &mut |_| {}));
      assert!(failed.is_err());
      assert_eq!((rig.state_of(), rig.all_files()), before);
      // The content moves under the pass at a read of the text.
      for stale_at in [0usize, 2, 5] {
        let rig = fresh();
        let before = (rig.state_of(), rig.all_files());
        let result = rig.try_run("x", "\n", true, false, (0, 9), CHUNK, INTERVAL, &mut |k| {
          if k == stale_at {
            rig.with(|s| s.generation += 1);
          }
        });
        assert_eq!(result.unwrap_err(), PASS_CHANGED, "at {stale_at}");
        let after = (rig.state_of(), rig.all_files());
        assert_eq!(after.1, before.1, "at {stale_at}: no file left");
        assert_eq!(after.0 .0, before.0 .0);
        assert_eq!(after.0 .2, before.0 .2);
        assert_eq!(after.0 .3, before.0 .3);
        assert_eq!(
          (after.0 .1).2,
          (before.0 .1).2 + 1,
          "only the test's own bump"
        );
        assert!(!rig.with(|s| s.busy));
      }
      // A selection that moved while the pass ran is refused at the install.
      let rig = fresh();
      let before = rig.sgen();
      let result = rig.try_run("x", "\n", true, false, (0, 9), CHUNK, INTERVAL, &mut |k| {
        if k == 1 {
          rig.with(|s| s.sel_generation += 1);
        }
      });
      assert_eq!(result.unwrap_err(), PASS_CHANGED);
      assert_eq!(rig.sgen(), before + 1);
      assert_eq!(rig.text(), typed_doc(9, "a"));
      assert_eq!(rig.lists_on_disk(), 1);
    }
    #[test]
    fn a_run_that_changes_nothing_is_refused_at_its_install_when_the_selection_moved() {
      let rig = Rig::new(doc_of(9).as_bytes(), 1 << 20);
      rig.carets(&starts_of(9));
      let before = (rig.state_of(), rig.all_files());
      let sel = rig.sgen();
      let steps = rig.with(|s| s.undo_stack.len());
      let result = rig.try_run("", "\n", true, false, (0, 9), CHUNK, INTERVAL, &mut |k| {
        if k == 0 {
          rig.with(|s| s.sel_generation += 1);
        }
      });
      assert_eq!(result.unwrap_err(), PASS_CHANGED);
      assert_eq!(rig.sgen(), sel + 1, "only the test's own bump");
      assert_eq!(rig.with(|s| s.undo_stack.len()), steps);
      assert_eq!(rig.all_files(), before.1);
      assert!(!rig.with(|s| s.busy));
    }
    /// A session at the layer limit, with a run or a replace-all on top.
    #[derive(Clone, Copy, Debug)]
    enum Kind {
      Run,
      Replace,
    }
    /// How an undo or redo is asked for.
    #[derive(Clone, Copy, Debug)]
    enum Via {
      Mapped,
      Tracked,
      Plain,
    }
    /// Steps of `kind` until the table holds `LAYER_LIMIT` layers and the next undo
    /// (or, with `redo`, redo) puts one on; the text after each step.
    fn at_the_limit(kind: Kind, redo: bool, via: Via) -> (Rig, Vec<String>) {
      let lines = 5;
      let doc: String = (0..lines).map(|i| format!("k0 line{i}\n")).collect();
      let rig = Rig::new(doc.as_bytes(), 1 << 20);
      rig.with(|s| s.sel = SelSet::caret(Layout::STANDARD));
      let at: Vec<u64> = (0..lines as u64).map(|i| i * 9).collect();
      rig.carets(&at);
      let mut texts = vec![rig.text()];
      let steps = if redo { LAYER_LIMIT - 1 } else { LAYER_LIMIT };
      for i in 0..steps {
        match kind {
          Kind::Run => {
            rig.run(&typed(i + 1)[i..i + 1], "\n");
          }
          Kind::Replace => {
            rig.replace_all(&format!("k{i}"), &format!("k{}", i + 1));
          }
        }
        texts.push(rig.text());
      }
      // An edit inside the text, undone: the table is no longer the layer alone.
      rig.apply_edit(4, 4, "m");
      rig.history(false);
      assert_eq!(rig.text(), texts[steps]);
      if redo {
        rig.history(false);
        assert_eq!(rig.depth(), LAYER_LIMIT, "the redo will put a layer on");
      }
      if !matches!(via, Via::Mapped) {
        rig.with(|s| {
          let top = if redo {
            s.redo_stack.last_mut()
          } else {
            s.undo_stack.last_mut()
          }
          .unwrap();
          top.sel_start = None;
          top.sel_after = None;
        });
      }
      assert_eq!(rig.depth(), LAYER_LIMIT);
      (rig, texts)
    }
    fn ask(
      rig: &Rig,
      redo: bool,
      via: Via,
      between: &mut dyn FnMut(usize),
    ) -> Result<UndoResult, String> {
      let track = [Pos { line: 1, col: 4 }, Pos { line: 2, col: 2 }];
      let track = matches!(via, Via::Tracked).then_some(&track);
      history_core(&rig.state, ID, redo, track, CHUNK, INTERVAL, between)
    }
    #[test]
    fn a_tracked_undo_and_redo_of_a_run_with_a_spilled_change_map_the_track_after_the_lock() {
      let lines = 1000;
      let doc: String = (0..lines).map(|i| format!("k0 line{i}\n")).collect();
      let rig = Rig::new(doc.as_bytes(), 1 << 12);
      let mut starts = vec![0u64];
      for (i, b) in doc.bytes().enumerate() {
        if b == b'\n' {
          starts.push(i as u64 + 1);
        }
      }
      starts.pop();
      rig.set_carets(&starts);
      rig.run("a", "\n");
      // The step's change is in a file, and its selection records are gone, so an
      // undo takes the path that maps a `track`.
      let top_change = |redo: bool| {
        rig.with(|s| {
          let top = if redo {
            s.redo_stack.last_mut()
          } else {
            s.undo_stack.last_mut()
          }
          .unwrap();
          top.sel_start = None;
          top.sel_after = None;
          top.change.as_ref().unwrap().spilled()
        })
      };
      assert!(top_change(false), "the change is spilled");
      let pos = |line, col| Pos { line, col };
      for (redo, ask, want) in [
        (false, [pos(1, 4), pos(2, 2)], [pos(1, 3), pos(2, 1)]),
        (true, [pos(1, 3), pos(2, 1)], [pos(1, 4), pos(2, 2)]),
      ] {
        let what = if redo { "redo" } else { "undo" };
        if redo {
          assert!(top_change(true), "{what}: the change is spilled");
        }
        probe::reset();
        let done = history_core(
          &rig.state,
          ID,
          redo,
          Some(&ask),
          CHUNK,
          INTERVAL,
          &mut |_| {},
        )
        .unwrap();
        assert_eq!(probe::reads(), [0, 0, 0], "{what}: reads under the lock");
        assert_eq!(done.tracked, Some(want), "{what}");
      }
      assert_eq!(
        rig.text(),
        doc.lines().map(|l| format!("a{l}\n")).collect::<String>()
      );
    }
    #[test]
    fn an_undo_or_redo_at_the_limit_flattens_with_the_lock_released_and_fails_whole() {
      for kind in [Kind::Run, Kind::Replace] {
        for redo in [false, true] {
          for via in [Via::Mapped, Via::Tracked, Via::Plain] {
            let what = format!("{kind:?} {} {via:?}", if redo { "redo" } else { "undo" });
            // It works: one layer over the flat text, and nothing was read of a list,
            // its checkpoints or a step's change with the lock held.
            let (rig, texts) = at_the_limit(kind, redo, via);
            probe::reset();
            let done = ask(&rig, redo, via, &mut |_| {}).unwrap();
            assert_eq!(probe::reads(), [0, 0, 0], "{what}: reads under the lock");
            assert!(done.reload_only && done.edits.is_empty(), "{what}");
            assert_eq!(rig.depth(), 1, "{what}: flattened");
            assert_eq!(rig.files("sp-"), 1, "{what}: one flat file");
            // An undo of the last step, or a redo of the one the setup undid, ends
            // at the text before the last of the steps.
            assert_eq!(rig.text(), texts[LAYER_LIMIT - 1], "{what}: the text");
            // A flatten that fails changes nothing and leaves no file.
            let (rig, _) = at_the_limit(kind, redo, via);
            let before = (rig.state_of(), rig.all_files());
            let failed = failing(|| ask(&rig, redo, via, &mut |_| {}));
            assert!(failed.is_err(), "{what}");
            assert_eq!((rig.state_of(), rig.all_files()), before, "{what}: failed");
            assert_eq!(rig.files("sp-"), 0, "{what}");
            // One that goes stale at the last look before the install does too.
            let (probe_rig, _) = at_the_limit(kind, redo, via);
            let g0 = probe_rig.with(|s| s.generation);
            let mut last = None;
            ask(&probe_rig, redo, via, &mut |k| {
              if probe_rig.with(|s| s.generation) == g0 {
                last = Some(k);
              }
            })
            .unwrap();
            let last = last.unwrap();
            let (rig, _) = at_the_limit(kind, redo, via);
            let before = (rig.state_of(), rig.all_files());
            let stale = ask(&rig, redo, via, &mut |k| {
              if k == last {
                rig.with(|s| s.generation += 1);
              }
            });
            assert_eq!(stale.unwrap_err(), PASS_CHANGED, "{what}");
            rig.assert_only_bumped(&before, &what);
            // So does a read that fails while the flat file is being written.
            let (rig, _) = at_the_limit(kind, redo, via);
            let before = (rig.state_of(), rig.all_files());
            let mut begun = false;
            let midway = ask(&rig, redo, via, &mut |_| {
              if !begun && rig.files("sp-") > 0 {
                begun = true;
                rig.with(|s| s.generation += 1);
              }
            });
            assert!(begun, "{what}: the flat file was begun");
            assert!(midway.is_err(), "{what}");
            rig.assert_only_bumped(&before, &what);
          }
        }
      }
    }
    #[test]
    fn a_run_at_the_limit_flattens_first_and_fails_or_goes_stale_whole() {
      let go = |rig: &Rig, between: &mut dyn FnMut(usize)| {
        rig.try_run("z", "\n", true, false, (0, 4), CHUNK, INTERVAL, between)
      };
      let (rig, texts) = at_the_limit(Kind::Run, false, Via::Mapped);
      go(&rig, &mut |_| {}).unwrap();
      assert_eq!((rig.depth(), rig.files("sp-")), (1, 1), "flattened");
      assert!(rig.text().len() > texts[LAYER_LIMIT - 1].len());
      // The flatten cannot make its file.
      let (rig, _) = at_the_limit(Kind::Run, false, Via::Mapped);
      let before = (rig.state_of(), rig.all_files());
      assert!(failing(|| go(&rig, &mut |_| {})).is_err());
      assert_eq!((rig.state_of(), rig.all_files()), before);
      // The content moves under the pass at the last look before the install.
      let (counting, _) = at_the_limit(Kind::Run, false, Via::Mapped);
      let g0 = counting.with(|s| s.generation);
      let mut last = 0;
      go(&counting, &mut |k| {
        if counting.with(|s| s.generation) == g0 {
          last = k;
        }
      })
      .unwrap();
      let (rig, _) = at_the_limit(Kind::Run, false, Via::Mapped);
      let before = (rig.state_of(), rig.all_files());
      let stale = go(&rig, &mut |k| {
        if k == last {
          rig.with(|s| s.generation += 1);
        }
      });
      assert_eq!(stale.unwrap_err(), PASS_CHANGED);
      rig.assert_only_bumped(&before, "stale");
      // And while the flat file is being written.
      let (rig, _) = at_the_limit(Kind::Run, false, Via::Mapped);
      let before = (rig.state_of(), rig.all_files());
      let mut begun = false;
      let midway = go(&rig, &mut |_| {
        if !begun && rig.files("sp-") > 0 {
          begun = true;
          rig.with(|s| s.generation += 1);
        }
      });
      assert!(begun && midway.is_err());
      rig.assert_only_bumped(&before, "midway");
    }
    #[test]
    fn a_replace_all_at_the_limit_flattens_first_and_fails_or_goes_stale_whole() {
      let make = || {
        let (rig, texts) = at_the_limit(Kind::Replace, false, Via::Mapped);
        // The undo of the edit left the table as it is; a replace-all goes on top.
        (rig, texts)
      };
      let (rig, _) = make();
      rig.replace_all("k8", "k9");
      assert_eq!(rig.depth(), 1);
      assert_eq!(rig.files("sp-"), 1);
      let (rig, _) = make();
      let before = (rig.state_of(), rig.all_files());
      let failed = failing(|| {
        let _held = rig.state.hold_start(ID, None).unwrap();
        replace_all_tracked_core(
          &rig.state,
          &rig.dir.path().join("spills"),
          ID,
          "k8",
          true,
          "k9",
          "\n",
          CHUNK,
          INTERVAL,
          &mut |_| {},
          None,
        )
      });
      assert!(failed.is_err());
      assert_eq!((rig.state_of(), rig.all_files()), before);
      // Stale at the last look: found out by counting a first run.
      let replace = |rig: &Rig, between: &mut dyn FnMut(usize)| {
        let _held = rig.state.hold_start(ID, None).unwrap();
        replace_all_tracked_core(
          &rig.state,
          &rig.dir.path().join("spills"),
          ID,
          "k8",
          true,
          "k9",
          "\n",
          CHUNK,
          INTERVAL,
          between,
          None,
        )
      };
      let (counting, _) = make();
      let g0 = counting.with(|s| s.generation);
      let mut last = 0;
      replace(&counting, &mut |k| {
        if counting.with(|s| s.generation) == g0 {
          last = k;
        }
      })
      .unwrap();
      let (rig, _) = make();
      let before = (rig.state_of(), rig.all_files());
      let stale = replace(&rig, &mut |k| {
        if k == last {
          rig.with(|s| s.generation += 1);
        }
      });
      assert!(stale.is_err());
      let after = (rig.state_of(), rig.all_files());
      assert_eq!(after.1, before.1, "no list or flat file left");
      assert_eq!(after.0 .0, before.0 .0);
      assert_eq!((after.0 .1).0, (before.0 .1).0);
      assert_eq!((after.0 .1).2, (before.0 .1).2 + 1);
      // A read that fails while the flat file is being written.
      let (rig, _) = make();
      let before = (rig.state_of(), rig.all_files());
      let mut begun = false;
      let midway = replace(&rig, &mut |_| {
        if !begun && rig.files("sp-") > 0 {
          begun = true;
          rig.with(|s| s.generation += 1);
        }
      });
      assert!(begun && midway.is_err());
      rig.assert_only_bumped(&before, "replace-all, midway");
    }
    #[test]
    fn a_run_undone_and_redone_reports_a_reload_and_maps_a_tracked_selection_through_its_change() {
      for records in [true, false] {
        let rig = Rig::new(doc_of(5).as_bytes(), 1 << 20);
        rig.carets(&[6, 12, 18]);
        rig.run("XY", "\n");
        let top_after = rig.text();
        assert_eq!(top_after, "line0\nXYline1\nXYline2\nXYline3\nline4\n");
        if !records {
          rig.with(|s| {
            let top = s.undo_stack.last_mut().unwrap();
            top.sel_start = None;
            top.sel_after = None;
          });
        }
        let track = [Pos { line: 1, col: 3 }, Pos { line: 2, col: 1 }];
        let undone = history_core(
          &rig.state,
          ID,
          false,
          (!records).then_some(&track),
          CHUNK,
          INTERVAL,
          &mut |_| {},
        )
        .unwrap();
        let what = format!("records {records}");
        assert!(undone.reload_only && undone.edits.is_empty(), "{what}");
        assert!(undone.token.is_none(), "{what}");
        assert_eq!(undone.first_line, 1, "{what}: the line of the first change");
        assert_eq!(rig.text(), doc_of(5), "{what}");
        if records {
          assert!(undone.restored.is_some() && undone.tracked.is_none());
        } else {
          // The ends go back through the inverse: the lower one stays in its line
          // after the removed text, the upper one inside it falls to its start.
          assert_eq!(
            undone.tracked,
            Some([Pos { line: 1, col: 1 }, Pos { line: 2, col: 0 }]),
            "{what}"
          );
        }
        let track = [Pos { line: 1, col: 1 }, Pos { line: 2, col: 0 }];
        let redone = history_core(
          &rig.state,
          ID,
          true,
          (!records).then_some(&track),
          CHUNK,
          INTERVAL,
          &mut |_| {},
        )
        .unwrap();
        assert!(redone.reload_only && redone.edits.is_empty(), "{what}");
        assert_eq!(redone.first_line, 1, "{what}");
        assert_eq!(rig.text(), top_after, "{what}");
        if !records {
          assert_eq!(
            redone.tracked,
            Some([Pos { line: 1, col: 3 }, Pos { line: 2, col: 0 }]),
            "{what}"
          );
        }
        // The plain path, for a step that kept nothing and a call with no track.
        rig.with(|s| {
          let top = s.undo_stack.last_mut().unwrap();
          top.sel_start = None;
          top.sel_after = None;
        });
        let plain =
          history_core(&rig.state, ID, false, None, CHUNK, INTERVAL, &mut |_| {}).unwrap();
        assert!(plain.reload_only && plain.tracked.is_none(), "{what}");
        assert_eq!(rig.text(), doc_of(5), "{what}");
      }
    }
    #[test]
    fn a_run_reports_what_changed_in_the_window_the_lines_before_it_and_a_change_over_its_edge() {
      let run = |rig: &Rig, text: &str, sep: &str, window: (u64, u64)| {
        rig
          .try_run(text, sep, true, false, window, CHUNK, INTERVAL, &mut |_| {})
          .unwrap()
      };
      for sep in ["\n", "\r\n"] {
        let rig = Rig::new(doc_of(8).as_bytes(), 1 << 20);
        rig.carets(&[6, 18, 24, 42]);
        let result = run(&rig, "a\nb", sep, (2, 5));
        assert!(!result.reload_only);
        // The two carets inside the window, the later one first; the one before it
        // adds a line to what lies above the window.
        let edits: Vec<(u64, u64, &str, bool)> = result
          .edits
          .iter()
          .map(|e| (e.start, e.end, e.text.as_str(), e.keep_start))
          .collect();
        let text = format!("a{sep}b");
        assert_eq!(
          edits,
          vec![(24, 24, &text[..], false), (18, 18, &text[..], false)]
        );
        assert_eq!(result.lines_before, 1, "{sep:?}");
        assert_eq!(result.stats.total_lines, 8 + 4 + 1);
        assert_eq!(result.sel.count, 4);
      }
      // A change over the edge of the window is a reload, with no edits.
      let rig = Rig::new(doc_of(8).as_bytes(), 1 << 20);
      rig.put_wire(&[wire(rig.pos_of(9), rig.pos_of(15), 0)], 0);
      let result = run(&rig, "q", "\n", (2, 5));
      assert!(result.reload_only && result.edits.is_empty());
      let rig = Rig::new(doc_of(8).as_bytes(), 1 << 20);
      rig.put_wire(&[wire(rig.pos_of(30), rig.pos_of(40), 0)], 0);
      let result = run(&rig, "q", "\n", (2, 5));
      assert!(result.reload_only && result.edits.is_empty());
      // A change after the window and none in it: no edits, no reload.
      let rig = Rig::new(doc_of(8).as_bytes(), 1 << 20);
      rig.carets(&[42]);
      let result = run(&rig, "q", "\n", (2, 5));
      assert!(!result.reload_only && result.edits.is_empty());
      assert_eq!(result.lines_before, 0);
      // The rewrite of a lone `\r` is among the edits, keeping its start.
      for sep in ["\n", "\r\n"] {
        let rig = Rig::new(b"a\rx\nb\n", 1 << 20);
        rig.put_wire(&[wire(rig.pos_of(2), rig.pos_of(3), 0)], 0);
        let result = run(&rig, "", sep, (0, 2));
        let edits: Vec<(u64, u64, &str, bool)> = result
          .edits
          .iter()
          .map(|e| (e.start, e.end, e.text.as_str(), e.keep_start))
          .collect();
        assert_eq!(edits, vec![(2, 3, "", false), (1, 2, sep, true)], "{sep:?}");
      }
    }
    // --- bounds -------------------------------------------------------------------
    /// What a run over many carets cost in memory, lock and files.
    struct Metrics {
      /// The most live bytes above where the run started, over its runs.
      peak: i64,
      /// The largest single allocation.
      largest: usize,
      /// Reads that took the lock block by block.
      pauses: usize,
    }
    impl Rig {
      /// Carets at `at`, made without going through positions.
      fn set_carets(&self, at: &[u64]) {
        let ctx = self.state.spill_ctx();
        let ranges: Vec<SelRange> = at
          .iter()
          .map(|&o| SelRange::cursor(o, 0, None, None))
          .collect();
        self.with(|s| {
          let set =
            SelSet::from_ranges(s.sel.layout(), ctx.as_ref(), &ranges, ranges.len() - 1).unwrap();
          s.set_sel(set);
        });
      }
      /// Checkpoints the table's top layer keeps in memory.
      fn layer_cks(&self) -> usize {
        self.with(|s| match s.table.source() {
          Src::Edits(layer) => layer.checkpoint_count(),
          _ => 0,
        })
      }
      /// The most the files in the spill folder may hold, from every term of what
      /// can be in it: the lists of the journal, the sets the session and the
      /// journal hold, the sections of a change that spilled, and one flat file.
      /// Every file of the folder is one of those.
      fn disk_bound(&self, interval: u64) -> u64 {
        use std::collections::HashMap;
        let mut bound: HashMap<PathBuf, u64> = HashMap::new();
        fn note_set(bound: &mut HashMap<PathBuf, u64>, set: &SelSet) {
          if let Some(path) = set.file_path() {
            bound.insert(path, RANGE_BYTES as u64 * set.len());
          }
        }
        self.with(|s| {
          note_set(&mut bound, &s.sel);
          for step in s.undo_stack.iter().chain(&s.redo_stack) {
            for held in [&step.sel_start, &step.sel_after].into_iter().flatten() {
              note_set(&mut bound, &held.set);
            }
            if let Some(path) = step.change.as_ref().and_then(|c| c.file_path()) {
              let sections = step.change.as_ref().unwrap().sections().unwrap().len() as u64;
              bound.insert(path, 16 * sections);
            }
            if let JournalEntry::Run(run) = &step.entry {
              let list = &run.list;
              let cks = crate::edit_list::ck_max(list.pre_len(), list.post_len(), interval);
              bound.insert(
                list.path().to_path_buf(),
                128
                  + crate::edit_list::RECORD_BYTES * list.records()
                  + list.text_bytes()
                  + crate::edit_list::CHECKPOINT_BYTES * cks,
              );
            }
          }
          // The one flat file the table may sit on.
          let dir = self.dir.path().join("spills");
          for entry in fs::read_dir(&dir).unwrap().flatten() {
            let path = entry.path();
            bound.entry(path).or_insert(s.table.len() + 4096);
          }
        });
        let dir = self.dir.path().join("spills");
        let mut total = 0u64;
        for entry in fs::read_dir(&dir).unwrap().flatten() {
          let size = entry.metadata().unwrap().len();
          let limit = bound[&entry.path()];
          assert!(
            size <= limit,
            "{:?}: {size} bytes of {limit}",
            entry.file_name()
          );
          total += size;
        }
        total
      }
    }
    /// A command run with the pass's hook for a read of a block.
    type Measured<'a> = dyn FnMut(&mut dyn FnMut(usize)) + 'a;
    /// 20 characters typed at `n` carets, joined into one step, then undone and
    /// redone; every bound checked on the way. With `from_zero` the first caret
    /// is at offset 0, which sends the set through the external merge sort.
    fn many_carets(n: usize, from_zero: bool) -> Metrics {
      const CHUNK_BYTES: usize = 4096;
      const CK_INTERVAL: u64 = 1 << 12;
      let doc: String = (0..n).map(|i| format!("{:05}\n", i % 100_000)).collect();
      let rig = Rig::new(doc.as_bytes(), 64 * 1024);
      let first = if from_zero { 0 } else { 1 };
      let at: Vec<u64> = (first..n as u64).map(|i| i * 6).collect();
      let carets = at.len();
      rig.set_carets(&at);
      let (mut peak, mut largest, mut pauses) = (0i64, 0usize, 0usize);
      let mut measure = |rig: &Rig, f: &mut Measured| {
        let before = crate::test_alloc::live();
        crate::test_alloc::reset_peak();
        crate::test_alloc::reset_largest();
        probe::reset();
        let mut seen = 0usize;
        f(&mut |_| {
          seen += 1;
          assert!(
            rig.state.sessions.try_lock().is_ok(),
            "the lock is held between two blocks"
          );
        });
        assert_eq!(probe::reads(), [0, 0, 0], "a read under the install lock");
        peak = peak.max(crate::test_alloc::peak() - before);
        largest = largest.max(crate::test_alloc::largest());
        pauses += seen;
      };
      for c in 0..20 {
        measure(&rig, &mut |between| {
          rig
            .try_run(
              &typed(c + 1)[c..c + 1],
              "\n",
              c == 0,
              false,
              (0, 3),
              CHUNK_BYTES,
              CK_INTERVAL,
              between,
            )
            .unwrap();
        });
        assert_eq!(rig.depth(), 1, "one layer");
        assert_eq!(rig.with(|s| s.undo_stack.len()), 1, "one step");
        assert_eq!(
          rig.with(|s| s.table.piece_count()),
          1,
          "no pieces per caret"
        );
        assert_eq!(rig.lists_on_disk(), 1, "one list");
      }
      let want_len = doc.len() + 20 * carets;
      assert_eq!(rig.with(|s| s.table.len()), want_len as u64);
      // A sample of the text: every caret holds the 20 characters before its line.
      let head = if from_zero { typed(20) } else { String::new() };
      let want = format!("{head}00000\n{}00001\n", typed(20));
      let sample = rig.with(|s| s.table.read(0, want.len() as u64).unwrap());
      assert_eq!(String::from_utf8(sample).unwrap(), want);
      assert!(rig.disk_bound(CK_INTERVAL) > 0);
      measure(&rig, &mut |between| {
        history_mapped_core(&rig.state, ID, false, CHUNK_BYTES, CK_INTERVAL, between).unwrap();
      });
      assert_eq!(rig.depth(), 0, "the layer came off");
      assert_eq!(rig.whole().len(), doc.len());
      assert_eq!(rig.lists_on_disk(), 1, "the journal keeps the list");
      rig.disk_bound(CK_INTERVAL);
      measure(&rig, &mut |between| {
        history_mapped_core(&rig.state, ID, true, CHUNK_BYTES, CK_INTERVAL, between).unwrap();
      });
      assert_eq!(rig.depth(), 1);
      let cks = rig.with(|s| match &s.undo_stack.last().unwrap().entry {
        JournalEntry::Run(run) => {
          crate::edit_list::ck_max(run.list.pre_len(), run.list.post_len(), CK_INTERVAL)
        }
        _ => unreachable!(),
      });
      assert!(
        rig.layer_cks() as u64 <= cks,
        "{} of {cks}",
        rig.layer_cks()
      );
      assert!(rig.layer_cks() > 1);
      rig.disk_bound(CK_INTERVAL);
      assert!(
        pauses >= want_len / CHUNK_BYTES,
        "the text was read in blocks: {pauses}"
      );
      close_core(&rig.state, ID);
      assert_eq!(rig.all_files(), Vec::<String>::new());
      Metrics {
        peak,
        largest,
        pauses,
      }
    }
    #[test]
    fn a_hundred_thousand_carets_typing_keep_memory_the_lock_and_the_files_within_bounds() {
      // The sort needs more than eight runs to merge eight blocks at once.
      for (from_zero, small) in [(false, 20_000), (true, 40_000)] {
        let small = many_carets(small, from_zero);
        let large = many_carets(100_000, from_zero);
        // More carets, the same memory.
        assert!(
          large.peak <= small.peak + 256 * 1024,
          "from_zero {from_zero}: {} against {}",
          large.peak,
          small.peak
        );
        // The sort of a set that starts at 0 merges eight blocks per level whatever
        // the count; this is the most it holds, which a smaller set has not reached.
        assert!(large.peak < 4 * 1024 * 1024, "{}", large.peak);
        assert!(
          large.largest <= small.largest.max(512 * 1024),
          "from_zero {from_zero}: {}",
          large.largest
        );
        assert!(large.pauses > small.pauses);
      }
    }
    impl Rig {
      /// Ranges `(anchor, head)` made the session's selection, the last one main.
      fn set_ranges(&self, at: &[(u64, u64)]) {
        let ctx = self.state.spill_ctx();
        let ranges: Vec<SelRange> = at
          .iter()
          .map(|&(a, h)| SelRange::range(a, h, None, None, 0))
          .collect();
        self.with(|s| {
          let set =
            SelSet::from_ranges(s.sel.layout(), ctx.as_ref(), &ranges, ranges.len() - 1).unwrap();
          s.set_sel(set);
        });
      }
    }
    /// The memory a run that joins the step before it takes, when that step removed
    /// or inserted `size` bytes at one place.
    fn join_peak(removed: bool, size: usize) -> (i64, usize, i64) {
      const CHUNK_BYTES: usize = 4096;
      const CK_INTERVAL: u64 = 1 << 12;
      let line = "0123456789abcdef\n";
      let (rig, text) = if removed {
        let doc = line.repeat(size / line.len());
        let rig = Rig::new(doc.as_bytes(), 64 * 1024);
        rig.set_ranges(&[(0, doc.len() as u64 - 4)]);
        (rig, String::new())
      } else {
        let rig = Rig::new(b"abc\n", 64 * 1024);
        rig.set_carets(&[0]);
        (rig, line.repeat(size / line.len()))
      };
      let before_text = rig.text();
      let run = |text: &str, new_group: bool| {
        rig
          .try_run(
            text,
            "\n",
            new_group,
            false,
            (0, 3),
            CHUNK_BYTES,
            CK_INTERVAL,
            &mut |_| {},
          )
          .unwrap();
      };
      run(&text, true);
      // Checked before anything slow: no step between checkpoints is longer than
      // the interval in either frame.
      rig.with(|s| match &s.undo_stack.last().unwrap().entry {
        JournalEntry::Run(run) => {
          let cks = run.list.load_cks().unwrap();
          let mut last = (0u64, 0u64);
          for ck in cks
            .iter()
            .map(|c| (c.pre, c.post))
            .chain([(run.list.pre_len(), run.list.post_len())])
          {
            assert!(
              ck.0 - last.0 <= CK_INTERVAL && ck.1 - last.1 <= CK_INTERVAL,
              "a segment of {} and {} bytes",
              ck.0 - last.0,
              ck.1 - last.1
            );
            last = ck;
          }
        }
        _ => unreachable!(),
      });
      let live = crate::test_alloc::live();
      crate::test_alloc::reset_peak();
      crate::test_alloc::reset_largest();
      run("x", false);
      let peak = crate::test_alloc::peak() - live;
      let largest = crate::test_alloc::largest();
      assert_eq!(rig.with(|s| s.undo_stack.len()), 1, "joined into one step");
      assert_eq!(rig.depth(), 1, "one layer");
      assert_eq!(rig.lists_on_disk(), 1, "one list");
      // The checkpoints of the joined list are the one thing that follows the size.
      let cks = rig.with(|s| match &s.undo_stack.last().unwrap().entry {
        JournalEntry::Run(run) => {
          crate::edit_list::ck_max(run.list.pre_len(), run.list.post_len(), CK_INTERVAL)
        }
        _ => unreachable!(),
      });
      let joined = rig.text();
      assert!(joined.starts_with(&format!("{text}x")) || joined.starts_with('x'));
      rig.history(false);
      assert!(rig.text() == before_text, "undone to the text before");
      rig.history(true);
      assert!(rig.text() == joined, "redone to the joined text");
      (peak, largest, cks as i64)
    }
    /// The memory a run takes that inserts `size` bytes of text, its breaks `\n`,
    /// written as `\r\n`, at one caret; the argument itself is made before.
    fn insert_peak(size: usize) -> (i64, usize, i64) {
      const CHUNK_BYTES: usize = 4096;
      const CK_INTERVAL: u64 = 1 << 12;
      let line = "0123456789abcde\n";
      let rig = Rig::new(b"abc\n", 64 * 1024);
      rig.set_carets(&[0]);
      let args = json!({ "text": line.repeat(size / line.len()) });
      let live = crate::test_alloc::live();
      crate::test_alloc::reset_peak();
      crate::test_alloc::reset_largest();
      run_core(
        &rig.state,
        ID,
        "replace_selection",
        &args,
        "\r\n",
        rig.sgen(),
        (0, 3),
        true,
        false,
        CHUNK_BYTES,
        CK_INTERVAL,
        &mut |_| {},
      )
      .unwrap();
      let peak = crate::test_alloc::peak() - live;
      let largest = crate::test_alloc::largest();
      let lines = size / line.len();
      assert_eq!(rig.with(|s| s.table.len()), (lines * 17 + 4) as u64);
      let head = rig.with(|s| s.table.read(0, 34).unwrap());
      assert_eq!(head, b"0123456789abcde\r\n0123456789abcde\r\n");
      let cks = rig.with(|s| match &s.undo_stack.last().unwrap().entry {
        JournalEntry::Run(run) => {
          crate::edit_list::ck_max(run.list.pre_len(), run.list.post_len(), CK_INTERVAL)
        }
        _ => unreachable!(),
      });
      (peak, largest, cks as i64)
    }
    #[test]
    fn a_whole_file_window_over_many_carets_keeps_the_edits_within_the_budget() {
      // Short and long insertions just under the edge of the budget, and a count
      // past it.
      let long = "y".repeat(INLINE_EDIT_MAX + 76);
      for (n, text, over) in [
        (10_000usize, "x", false),
        (36_000, "x", false),
        (36_000, long.as_str(), false),
        (100_000, "x", true),
      ] {
        let doc = "abcde\n".repeat(n);
        let rig = Rig::new(doc.as_bytes(), 64 * 1024);
        let at: Vec<u64> = (0..n as u64).map(|i| i * 6).collect();
        rig.set_carets(&at);
        let live = crate::test_alloc::live();
        crate::test_alloc::reset_peak();
        let result = rig
          .try_run(
            text,
            "\n",
            true,
            false,
            (0, rig.last_line()),
            4096,
            4096,
            &mut |_| {},
          )
          .unwrap();
        let peak = crate::test_alloc::peak() - live;
        assert_eq!(
          rig.with(|s| s.table.len()),
          (n * (5 + text.len() + 1)) as u64
        );
        if over {
          // The window's changes do not fit the budget: the view reloads.
          assert!(result.reload_only && result.edits.is_empty());
        } else {
          assert!(!result.reload_only);
          assert_eq!(result.edits.len(), n);
        }
        let sent = serde_json::to_vec(&result).unwrap().len() as u64;
        assert!(sent <= 2 * WINDOW_BUDGET_BYTES, "{n}: {sent} bytes");
        // The edits are held once, as they are returned: a change is charged 56 bytes
        // and its text, an edit takes about 1.6 times that, and the list grows a
        // block at a time. So the pass takes under 2.5 times the budget, its own
        // blocks included, at the edge of the budget and past it.
        assert!(peak < 5 * WINDOW_BUDGET_BYTES as i64 / 2, "{n}: {peak}");
      }
    }
    /// The text with every break written as `sep`, as a whole string.
    fn converted(text: &str, sep: &str) -> String {
      text
        .replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', sep)
    }
    /// Texts whose breaks sit on and around the edge of a block, and texts of
    /// nothing but breaks.
    fn break_texts() -> Vec<String> {
      let tails = [
        "\r\n", "\r", "\n", "\r\r\n", "\rx", "\r\r", "\n\r", "\r\n\r\n",
      ];
      let mut all = Vec::new();
      for pad in [
        TEXT_BLOCK - 2,
        TEXT_BLOCK - 1,
        TEXT_BLOCK,
        TEXT_BLOCK + 1,
        2 * TEXT_BLOCK - 1,
      ] {
        for tail in tails {
          all.push(format!("{}{tail}", "x".repeat(pad)));
          all.push(format!("{}{tail}z", "x".repeat(pad)));
        }
      }
      all.push("ab\r".to_string());
      for unit in ["\r\n", "\r", "\n", "\r\r\n", "\n\r", "\r\n\r"] {
        all.push(unit.repeat(TEXT_BLOCK / 2 + 3));
      }
      all
    }
    #[test]
    fn the_breaks_of_an_inserted_text_are_written_as_the_separator_whatever_the_blocks() {
      for sep in ["\n", "\r\n"] {
        for text in break_texts() {
          let want = converted(&text, sep);
          let tag = format!(
            "{sep:?}, {} bytes, ends {:?}",
            text.len(),
            &text[text.len().saturating_sub(4)..]
          );
          // As it is fed to the list, in blocks.
          let mut got = Vec::new();
          feed_text(&text, sep, &mut |bytes| {
            assert!(bytes.len() <= 2 * TEXT_BLOCK + 2, "{tag}");
            got.extend_from_slice(bytes);
            Ok(())
          })
          .unwrap();
          assert!(got == want.as_bytes(), "{tag}: fed");
          // As a run puts it in the text.
          let rig = Rig::new(b"ab\n", 1 << 20);
          rig.set_carets(&[0]);
          rig
            .try_run(&text, sep, true, false, (0, 0), 4096, 4096, &mut |_| {})
            .unwrap();
          assert!(rig.text() == format!("{want}ab\n"), "{tag}: inserted");
        }
      }
    }
    #[test]
    fn a_change_that_is_not_text_is_an_error_only_when_the_view_does_not_reload() {
      use crate::edit_list::watching::{
        watched,
        Seen::{Bad, Cross, Good},
      };
      // The view reloads, whatever else the watch held: no error.
      for seen in [
        &[Bad, Cross][..],
        &[Cross, Bad],
        &[Good, Good, Good, Good, Bad],
        &[Bad, Good, Good, Good, Good],
      ] {
        assert!(matches!(watched_edits(watched(seen)), Ok(None)), "{seen:?}");
      }
      // Otherwise the first one is the error.
      for seen in [&[Bad][..], &[Bad, Bad], &[Good, Bad, Good]] {
        assert_eq!(
          watched_edits(watched(seen)).unwrap_err(),
          NOT_UTF8,
          "{seen:?}"
        );
      }
      // And with only text every edit comes back.
      let edits = watched_edits(watched(&[Good, Good])).unwrap().unwrap();
      assert_eq!(edits.len(), 2);
    }
    #[test]
    fn long_insertions_in_one_window_are_charged_without_their_text_and_do_not_reload() {
      // 2,500 insertions of more than `INLINE_EDIT_MAX` bytes: their text is not
      // kept, so they take far less than the budget (charged with the first
      // 1,024 bytes of each they would not fit it).
      let n = 2500usize;
      let rig = Rig::new("abc\n".repeat(n).as_bytes(), 64 * 1024);
      let at: Vec<u64> = (0..n as u64).map(|i| i * 4).collect();
      rig.set_carets(&at);
      let text = "y".repeat(INLINE_EDIT_MAX + 76);
      let result = rig
        .try_run(
          &text,
          "\n",
          true,
          false,
          (0, rig.last_line()),
          4096,
          4096,
          &mut |_| {},
        )
        .unwrap();
      assert!(!result.reload_only);
      assert_eq!(result.edits.len(), n);
      assert!(result
        .edits
        .iter()
        .all(|e| e.text.is_empty() && e.len == Some(text.len() as u64)));
    }
    #[test]
    fn a_large_text_inserted_at_one_caret_takes_memory_independent_of_its_size() {
      let small = insert_peak(1 << 20);
      let large = insert_peak(16 << 20);
      // Beyond the argument, only the checkpoints of the list follow the size.
      let cks = 3 * crate::edit_list::CHECKPOINT_BYTES as i64 * (large.2 - small.2);
      assert!(
        large.0 <= small.0 + 64 * 1024 + cks,
        "{} against {}",
        large.0,
        small.0
      );
      assert!(
        large.1 as i64
          <= small.1.max(256 * 1024) as i64
            + 2 * crate::edit_list::CHECKPOINT_BYTES as i64 * large.2,
        "the largest allocation {} against {}",
        large.1,
        small.1
      );
      assert!(large.0 < 2 * 1024 * 1024, "{}", large.0);
    }
    #[test]
    fn a_join_after_a_large_removal_or_insertion_takes_the_same_memory_whatever_its_size() {
      for removed in [true, false] {
        let small = join_peak(removed, 1 << 20);
        let large = join_peak(removed, 8 << 20);
        let what = if removed { "removed" } else { "inserted" };
        // What follows the size is the checkpoints the joined list is built with,
        // and a vector of them grows by doubling.
        let cks = 3 * crate::edit_list::CHECKPOINT_BYTES as i64 * (large.2 - small.2);
        assert!(
          large.0 <= small.0 + 64 * 1024 + cks,
          "{what}: {} against {}",
          large.0,
          small.0
        );
        assert!(
          large.1 <= small.1.max(256 * 1024),
          "{what}: the largest allocation {} against {}",
          large.1,
          small.1
        );
        assert!(large.0 < 2 * 1024 * 1024, "{what}: {}", large.0);
      }
    }
    #[test]
    fn a_list_only_the_journal_holds_keeps_no_checkpoints_and_its_memory_does_not_follow_the_text()
    {
      let resident = |lines: usize| -> (i64, usize) {
        let rig = Rig::new(doc_of_wide(lines).as_bytes(), 1 << 20);
        let at: Vec<u64> = vec![0, 9, 18];
        rig.carets(&at);
        let before = crate::test_alloc::live();
        rig
          .try_run("ab", "\n", true, false, (0, 3), CHUNK, 64, &mut |_| {})
          .unwrap();
        let during = rig.layer_cks();
        assert!(during > 1);
        history_mapped_core(&rig.state, ID, false, CHUNK, 64, &mut |_| {}).unwrap();
        assert_eq!(rig.depth(), 0);
        // The step went to the redo stack; its list is held by that alone.
        let held = crate::test_alloc::live() - before;
        (held, during)
      };
      let (small, small_cks) = resident(300);
      let (large, large_cks) = resident(30_000);
      assert!(large_cks > small_cks * 10, "{large_cks} {small_cks}");
      assert!(
        (large - small).abs() < 4096,
        "the memory left follows the text: {small} and {large}"
      );
    }
    /// Lines of 10 bytes, so that a text has many checkpoints.
    fn doc_of_wide(n: usize) -> String {
      (0..n)
        .map(|i| format!("{:08}\n", i % 100_000_000))
        .collect()
    }
  }
  /// Windows that cut a long line: which line gets what, where the cuts fall,
  /// and the two position commands.
  mod line_cap {
    use super::*;
    const CAP: usize = LINE_CAP_BYTES as usize;
    const BUDGET: usize = WINDOW_BUDGET_BYTES as usize;
    const LONG: usize = CAP + CAP / 2;
    /// Reads of the scan and of the unit count, and the checkpoint interval of
    /// the opened file.
    const READ_CHUNK: usize = 32 * 1024;
    const BIG_INTERVAL: u64 = 64 * 1024;
    fn at(line: u64, col: u64) -> Pos {
      Pos { line, col }
    }
    /// Ascii text of `len` bytes that differs from line to line and from byte to
    /// byte, so a misplaced cut shows.
    fn filler(len: usize, seed: usize) -> Vec<u8> {
      (0..len)
        .map(|j| b'a' + ((j.wrapping_mul(2654435761) >> 7).wrapping_add(seed) % 26) as u8)
        .collect()
    }
    /// Lines with their breaks, one after the other.
    fn text_of(parts: &[(Vec<u8>, &str)]) -> Vec<u8> {
      let mut out = Vec::new();
      for (line, brk) in parts {
        out.extend_from_slice(line);
        out.extend_from_slice(brk.as_bytes());
      }
      out
    }
    /// `n` lines of `len` bytes, `\n` between them.
    fn long_lines(n: usize, len: usize) -> Vec<u8> {
      let parts: Vec<(Vec<u8>, &str)> = (0..n)
        .map(|i| (filler(len, i), if i + 1 < n { "\n" } else { "" }))
        .collect();
      text_of(&parts)
    }
    /// A file and the session over it.
    struct Big {
      _dir: TempDir,
      session: Session,
      bytes: Vec<u8>,
    }
    impl Big {
      fn new(bytes: Vec<u8>) -> Big {
        let dir = tempdir().unwrap();
        let path = dir.path().join("big.txt");
        fs::write(&path, &bytes).unwrap();
        let session = open_session(&path, BIG_INTERVAL);
        Big {
          _dir: dir,
          session,
          bytes,
        }
      }
      /// The window, put back together and compared with the file.
      fn read(&self, from: u64, to: u64, req: &WindowRequest) -> WindowResult {
        let w = self.try_read(from, to, req).unwrap();
        assert_window(&w, &self.bytes);
        w
      }
      fn try_read(&self, from: u64, to: u64, req: &WindowRequest) -> Result<WindowResult, String> {
        read_window_result(&self.session.table, from, to, req, READ_CHUNK)
      }
    }
    /// Text and holes put back together give exactly the bytes of the window, and
    /// every hole hides whole characters.
    fn assert_window(w: &WindowResult, doc: &[u8]) {
      let (start, end) = (w.start_offset as usize, w.end_offset as usize);
      let hidden: usize = w.holes.iter().map(|h| h.bytes as usize).sum();
      assert_eq!(
        w.text.len() - 3 * w.holes.len() + hidden,
        end - start,
        "the invariant"
      );
      let text = w.text.as_bytes();
      let next_line = |from: usize| {
        let mut j = from;
        while j < text.len() {
          match text[j] {
            b'\n' => return j + 1,
            b'\r' if text.get(j + 1) == Some(&b'\n') => return j + 2,
            b'\r' => return j + 1,
            _ => j += 1,
          }
        }
        j
      };
      let mut out: Vec<u8> = Vec::with_capacity(end - start);
      let (mut copied, mut line, mut cursor, mut units) = (0usize, 0u64, 0usize, 0u64);
      for h in &w.holes {
        assert!(h.line >= line, "holes are in document order");
        assert!(h.bytes > 0, "a hole hides at least one byte");
        while line < h.line {
          cursor = next_line(cursor);
          line += 1;
          units = 0;
        }
        while units < h.at {
          let ch = w.text[cursor..].chars().next().unwrap();
          cursor += ch.len_utf8();
          units += ch.len_utf16() as u64;
        }
        assert_eq!(&text[cursor..cursor + 3], "\u{FFFC}".as_bytes());
        out.extend_from_slice(&text[copied..cursor]);
        let from = start + out.len();
        let gone = &doc[from..from + h.bytes as usize];
        let gone = std::str::from_utf8(gone).expect("a hole hides whole characters");
        assert_eq!(gone.encode_utf16().count() as u64, h.units, "units");
        out.extend_from_slice(gone.as_bytes());
        cursor += 3;
        units += 1;
        copied = cursor;
      }
      out.extend_from_slice(&text[copied..]);
      assert!(out == doc[start..end], "the window put back together");
    }
    /// The part of a line of `len` bytes a window holds, as byte offsets in its
    /// content.
    fn loaded(w: &WindowResult, line: u64, len: usize) -> (usize, usize) {
      let holes: Vec<&Hole> = w.holes.iter().filter(|h| h.line == line).collect();
      match holes[..] {
        [] => (0, len),
        [h] if h.bytes as usize == len => (0, 0),
        [h] if h.at == 0 => (h.bytes as usize, len),
        [h] => (0, len - h.bytes as usize),
        [l, r] => (l.bytes as usize, len - r.bytes as usize),
        _ => panic!("more than two holes on line {line}"),
      }
    }
    fn all_loaded(w: &WindowResult, lens: &[usize]) -> Vec<(usize, usize)> {
      (0..lens.len())
        .map(|i| loaded(w, i as u64, lens[i]))
        .collect()
    }
    fn holes_of(w: &WindowResult, line: u64) -> Vec<&Hole> {
      w.holes.iter().filter(|h| h.line == line).collect()
    }
    fn lines_of(
      focus: Option<usize>,
      also: Option<usize>,
      lead: Option<usize>,
      view: Option<(usize, usize)>,
    ) -> Lines {
      Lines {
        focus,
        also,
        lead,
        view,
      }
    }
    fn focused(line: u64, col: u64) -> WindowRequest {
      WindowRequest {
        focus: Some(at(line, col)),
        ..Default::default()
      }
    }
    fn viewing(first: u64, end: u64) -> WindowRequest {
      WindowRequest {
        view: Some([first, end]),
        ..Default::default()
      }
    }
    fn start_keep(line: u64, start: u64) -> Keep {
      Keep {
        line,
        start: Some(start),
        end: None,
      }
    }
    fn end_keep(line: u64, end: u64) -> Keep {
      Keep {
        line,
        start: None,
        end: Some(end),
      }
    }
    fn kept(keep: Vec<Keep>) -> WindowRequest {
      WindowRequest {
        keep,
        ..Default::default()
      }
    }
    /// The `keep` the frontend builds from a read: a line with only a right hole
    /// is anchored at its start, with only a left hole at its end, with both at
    /// the left hole's bytes.
    fn keeps_from(w: &WindowResult, lens: &[usize]) -> Vec<Keep> {
      let mut out = Vec::new();
      for (i, &len) in lens.iter().enumerate() {
        let holes = holes_of(w, i as u64);
        let line = w.start_line + i as u64;
        match holes[..] {
          [] => {}
          [h] if h.at == 0 && h.bytes as usize != len => out.push(end_keep(line, len as u64)),
          [_] => out.push(start_keep(line, 0)),
          [l, _] => out.push(start_keep(line, l.bytes)),
          _ => {}
        }
      }
      out
    }
    // --- priority and allocation (lengths only) ------------------------------
    #[test]
    fn lines_are_ranked_focus_also_lead_view_then_the_rest() {
      let l = lines_of(Some(6), Some(2), Some(9), Some((4, 8)));
      assert_eq!(
        priority_order(12, &l),
        vec![6, 2, 9, 7, 5, 4, 8, 3, 10, 11, 1, 0]
      );
    }
    #[test]
    fn the_centre_is_the_focus_line_else_also_else_the_middle_of_the_view_else_the_first() {
      assert_eq!(lines_of(Some(3), Some(5), None, Some((0, 9))).centre(), 3);
      assert_eq!(lines_of(None, Some(5), None, Some((0, 9))).centre(), 5);
      assert_eq!(lines_of(None, None, Some(7), Some((2, 7))).centre(), 4);
      assert_eq!(lines_of(None, None, None, Some((3, 5))).centre(), 3);
      assert_eq!(lines_of(None, None, Some(7), None).centre(), 0);
      let also = lines_of(None, Some(5), None, None);
      assert_eq!(priority_order(8, &also), vec![5, 6, 4, 7, 3, 2, 1, 0]);
      let view = lines_of(None, None, None, Some((2, 7)));
      assert_eq!(priority_order(9, &view), vec![4, 5, 3, 6, 2, 7, 1, 8, 0]);
      let lead = lines_of(None, None, Some(3), None);
      assert_eq!(priority_order(5, &lead), vec![3, 0, 1, 2, 4]);
      assert_eq!(priority_order(4, &Lines::default()), vec![0, 1, 2, 3]);
    }
    #[test]
    fn a_line_gets_the_line_cap_and_the_rest_of_the_budget() {
      let lens = vec![3 * CAP as u64; 4];
      let got = allocate(&lens, &Lines::default());
      assert_eq!(got, vec![LINE_CAP_BYTES, LINE_CAP_BYTES, 0, 0]);
      assert_eq!(allocate(&[0, 7, 0], &Lines::default()), vec![0, 7, 0]);
    }
    #[test]
    fn the_focus_line_does_not_draw_on_the_budget() {
      let lens = vec![3 * CAP as u64; 4];
      let got = allocate(&lens, &lines_of(Some(2), None, None, None));
      assert_eq!(got, vec![0, LINE_CAP_BYTES, LINE_CAP_BYTES, LINE_CAP_BYTES]);
    }
    #[test]
    fn also_is_given_its_share_before_view_lines_that_come_first_in_the_text() {
      // Four view lines of 1 MiB, the focus line after them, `also` further on.
      let lens = vec![LINE_CAP_BYTES; 9];
      let l = lines_of(Some(4), Some(8), None, Some((0, 4)));
      let got = allocate(&lens, &l);
      let mut want = vec![0; 9];
      want[4] = LINE_CAP_BYTES;
      want[8] = LINE_CAP_BYTES;
      want[3] = LINE_CAP_BYTES;
      assert_eq!(got, want);
    }
    #[test]
    fn focus_and_also_leave_the_short_lines_between_them_whole() {
      let mut lens = vec![LONG as u64];
      lens.extend([10, 10, 10, 10]);
      lens.push(LONG as u64);
      let got = allocate(&lens, &lines_of(Some(0), Some(5), None, None));
      assert_eq!(got, vec![LINE_CAP_BYTES, 10, 10, 10, 10, LINE_CAP_BYTES]);
    }
    // --- where a segment lies (pure) -------------------------------------------
    #[test]
    fn a_segment_is_placed_around_a_byte_or_at_an_end_and_kept_inside_the_line() {
      let (len, a) = (3 * LINE_CAP_BYTES, LINE_CAP_BYTES);
      let cut = |p| raw_cuts(len, a, p);
      assert_eq!(cut(Place::Centre(len / 2)), (len / 2 - a / 2, None));
      assert_eq!(cut(Place::Centre(10)), (0, None));
      assert_eq!(cut(Place::Centre(len - 10)), (len - a, Some(len)));
      assert_eq!(cut(Place::Start(0)), (0, None));
      assert_eq!(cut(Place::Start(1000)), (1000, None));
      assert_eq!(cut(Place::Start(len - 10)), (len - a, Some(len)));
      assert_eq!(cut(Place::Start(u64::MAX)), (len - a, Some(len)));
      assert_eq!(cut(Place::End(5)), (0, None));
      assert_eq!(cut(Place::End(a)), (0, Some(a)));
      assert_eq!(cut(Place::End(2 * a)), (a, Some(2 * a)));
      assert_eq!(cut(Place::End(u64::MAX)), (len - a, Some(len)));
      // Two ends: around their middle, and never so far that the later one falls
      // out when the left cut moves down by 3 bytes.
      assert_eq!(cut(Place::Span(1000, 1010)), (0, None));
      assert_eq!(cut(Place::Span(1_000_000, 1_000_010)), (475_717, None));
      let (lo, hi) = (1_000_004, 1_000_004 + a - 3);
      let (left, right) = cut(Place::Span(lo, hi));
      assert!(left <= lo && right.is_none() && left + a - 3 >= hi);
    }
    // --- reads that cut -------------------------------------------------------
    #[test]
    fn the_focus_line_is_loaded_first_and_the_others_by_distance() {
      let big = Big::new(long_lines(5, LONG));
      let w = big.read(0, 5, &focused(3, 700_000));
      let lens = [LONG; 5];
      assert_eq!(
        all_loaded(&w, &lens),
        vec![
          (0, 0),
          (0, 0),
          (LONG - CAP, LONG),
          (700_000 - CAP / 2, 700_000 + CAP / 2),
          (0, CAP),
        ]
      );
      let budget: Vec<(u64, bool)> = w.holes.iter().map(|h| (h.line, h.budget)).collect();
      assert_eq!(
        budget,
        vec![
          (0, true),
          (1, true),
          (2, false),
          (3, false),
          (3, false),
          (4, false)
        ]
      );
      assert!(w.holes.iter().all(|h| !h.in_view));
    }
    #[test]
    fn also_alone_leads_the_others_and_lead_follows_it() {
      let big = Big::new(long_lines(5, LONG));
      let lens = [LONG; 5];
      let also = WindowRequest {
        also: Some(at(1, 100)),
        ..Default::default()
      };
      let w = big.read(0, 5, &also);
      assert_eq!(
        all_loaded(&w, &lens),
        vec![(0, 0), (0, CAP), (0, CAP), (0, 0), (0, 0)]
      );
      let lead = WindowRequest {
        lead: Some(4),
        ..Default::default()
      };
      let w = big.read(0, 5, &lead);
      assert_eq!(
        all_loaded(&w, &lens),
        vec![(0, CAP), (0, 0), (0, 0), (0, 0), (0, CAP)]
      );
    }
    #[test]
    fn view_only_and_no_request_rank_around_the_view_or_the_first_line() {
      let big = Big::new(long_lines(5, LONG));
      let lens = [LONG; 5];
      let w = big.read(0, 5, &viewing(2, 4));
      assert_eq!(
        all_loaded(&w, &lens),
        vec![(0, 0), (0, 0), (0, CAP), (0, CAP), (0, 0)]
      );
      let flags: Vec<(u64, bool, bool)> = w
        .holes
        .iter()
        .map(|h| (h.line, h.budget, h.in_view))
        .collect();
      assert_eq!(
        flags,
        vec![
          (0, true, false),
          (1, true, false),
          (2, false, true),
          (3, false, true),
          (4, true, false)
        ]
      );
      let w = big.read(0, 5, &WindowRequest::default());
      assert_eq!(
        all_loaded(&w, &lens),
        vec![(0, CAP), (0, CAP), (0, 0), (0, 0), (0, 0)]
      );
    }
    #[test]
    fn lines_outside_the_window_and_unusable_views_are_ignored() {
      let big = Big::new(long_lines(5, LONG));
      let plain = big.read(1, 3, &WindowRequest::default());
      let outside = WindowRequest {
        focus: Some(at(0, 5)),
        also: Some(at(4, 5)),
        lead: Some(9),
        ..Default::default()
      };
      assert_eq!(big.read(1, 3, &outside), plain);
      for view in [[0, 0], [5, 2], [10, 20], [0, 1], [3, 3]] {
        assert_eq!(
          big.read(1, 3, &viewing(view[0], view[1])),
          plain,
          "{view:?}"
        );
      }
      // Partly outside: the part inside, and its middle line.
      assert_eq!(
        big.read(1, 3, &viewing(2, 10)),
        big.read(1, 3, &viewing(2, 3))
      );
      assert_eq!(
        big.read(1, 5, &viewing(0, 10)),
        big.read(1, 5, &viewing(1, 5))
      );
      assert_eq!(
        big.read(1, 5, &viewing(0, u64::MAX)),
        big.read(1, 5, &viewing(1, 5))
      );
      let w = big.read(1, 5, &viewing(0, 10));
      assert!(w.holes.iter().any(|h| h.in_view));
    }
    #[test]
    fn the_budget_goes_to_focus_and_also_before_the_short_lines_between_them() {
      let mut parts = vec![(filler(LONG, 1), "\n")];
      for i in 0..4 {
        parts.push((filler(10, i + 2), "\n"));
      }
      parts.push((filler(LONG, 7), ""));
      let big = Big::new(text_of(&parts));
      let req = WindowRequest {
        focus: Some(at(0, 0)),
        also: Some(at(5, 50)),
        ..Default::default()
      };
      let w = big.read(0, 6, &req);
      let lens = [LONG, 10, 10, 10, 10, LONG];
      assert_eq!(
        all_loaded(&w, &lens),
        vec![(0, CAP), (0, 10), (0, 10), (0, 10), (0, 10), (0, CAP)]
      );
      assert!(w.holes.iter().all(|h| !h.budget));
    }
    // --- placement --------------------------------------------------------------
    #[test]
    fn the_focus_segment_is_centred_and_shifts_when_the_line_ends_sooner() {
      let big = Big::new(filler(3_000_000, 1));
      let loaded_at = |col| loaded(&big.read(0, 1, &focused(0, col)), 0, 3_000_000);
      assert_eq!(
        loaded_at(1_500_000),
        (1_500_000 - CAP / 2, 1_500_000 + CAP / 2)
      );
      assert_eq!(loaded_at(10), (0, CAP));
      assert_eq!(loaded_at(2_999_990), (3_000_000 - CAP, 3_000_000));
      // A column past the line end is its end.
      assert_eq!(loaded_at(u64::MAX), (3_000_000 - CAP, 3_000_000));
    }
    #[test]
    fn also_on_the_focus_line_is_kept_inside_when_the_allocation_less_3_allows() {
      let big = Big::new(filler(3_000_000, 1));
      let read = |focus, also| {
        let req = WindowRequest {
          focus: Some(at(0, focus)),
          also: Some(at(0, also)),
          ..Default::default()
        };
        loaded(&big.read(0, 1, &req), 0, 3_000_000)
      };
      let span = (CAP - 3) as u64;
      assert_eq!(read(1_000_000, 1_000_000 + span), (1_000_000, 2_048_576));
      assert_eq!(read(1_000_000 + span, 1_000_000), (1_000_000, 2_048_576));
      // One byte further apart: around the focus byte.
      let far = read(1_000_000, 1_000_000 + span + 1);
      assert_eq!(far, (1_000_000 - CAP / 2, 1_000_000 + CAP / 2));
      // Close together: around their middle.
      assert_eq!(
        read(1_000_000, 1_000_010),
        (1_000_005 - CAP / 2, 1_000_005 + CAP / 2)
      );
    }
    #[test]
    fn the_later_end_stays_inside_when_the_left_cut_moves_down_over_a_character() {
      // A four-byte character ends at `lo`; the cut would land inside it.
      let mut bytes = vec![b'x'; 1_000_000];
      bytes.extend_from_slice("😀".as_bytes());
      bytes.extend(vec![b'y'; 2_000_000]);
      let big = Big::new(bytes);
      let len = 3_000_004;
      let (lo_col, hi_col) = (1_000_002u64, 1_000_002 + (CAP - 3) as u64);
      let req = WindowRequest {
        focus: Some(at(0, lo_col)),
        also: Some(at(0, hi_col)),
        ..Default::default()
      };
      let (from, to) = loaded(&big.read(0, 1, &req), 0, len);
      assert!(
        from <= 1_000_004 && to >= 1_000_004 + CAP - 3,
        "{from} {to}"
      );
    }
    #[test]
    fn a_start_or_end_anchored_keep_places_the_segment_and_shifts_it_into_the_line() {
      let len = 3_000_000;
      let big = Big::new(filler(len, 1));
      let read = |keep: Vec<Keep>| loaded(&big.read(0, 1, &kept(keep)), 0, len);
      assert_eq!(read(vec![start_keep(0, 1000)]), (1000, 1000 + CAP));
      assert_eq!(
        read(vec![end_keep(0, 2_000_000)]),
        (2_000_000 - CAP, 2_000_000)
      );
      assert_eq!(read(vec![start_keep(0, 2_999_990)]), (len - CAP, len));
      assert_eq!(read(vec![end_keep(0, 5)]), (0, CAP));
      assert_eq!(read(vec![start_keep(0, u64::MAX)]), (len - CAP, len));
      assert_eq!(read(vec![end_keep(0, u64::MAX)]), (len - CAP, len));
      // The last entry for a line wins.
      assert_eq!(
        read(vec![start_keep(0, 1000), end_keep(0, 2_000_000)]),
        (2_000_000 - CAP, 2_000_000)
      );
      assert_eq!(
        read(vec![end_keep(0, 2_000_000), start_keep(0, 1000)]),
        (1000, 1000 + CAP)
      );
    }
    #[test]
    fn keep_is_not_applied_to_the_focus_line_or_the_line_of_also() {
      let big = Big::new(long_lines(4, LONG));
      let lens = [LONG; 4];
      let (f, a) = (800_000u64, 700_000u64);
      let focus_only = WindowRequest {
        focus: Some(at(1, f)),
        keep: vec![start_keep(1, 0), end_keep(1, LONG as u64)],
        ..Default::default()
      };
      let w = big.read(0, 4, &focus_only);
      let (from, to) = loaded(&w, 1, lens[1]);
      let f = f as usize;
      assert!(
        f - from >= CAP / 2 - 3 && to - f >= CAP / 2 - 3,
        "{from} {to}"
      );
      let plain = WindowRequest {
        focus: Some(at(1, f as u64)),
        ..Default::default()
      };
      assert_eq!(w, big.read(0, 4, &plain));
      let with_also = WindowRequest {
        focus: Some(at(0, 0)),
        also: Some(at(3, a)),
        keep: vec![end_keep(3, LONG as u64), start_keep(3, 0)],
        ..Default::default()
      };
      let w = big.read(0, 4, &with_also);
      let a = a as usize;
      assert_eq!(loaded(&w, 3, lens[3]), (a - CAP / 2, a + CAP / 2));
    }
    #[test]
    fn keep_for_a_line_outside_the_window_is_ignored() {
      let big = Big::new(long_lines(5, LONG));
      let plain = big.read(1, 3, &WindowRequest::default());
      let outside = kept(vec![start_keep(0, 5), end_keep(4, 9), start_keep(1000, 0)]);
      assert_eq!(big.read(1, 3, &outside), plain);
    }
    #[test]
    fn a_keep_that_sets_neither_or_both_ends_is_refused_first() {
      let big = Big::new(long_lines(3, LONG));
      let neither = Keep {
        line: 0,
        start: None,
        end: None,
      };
      let both = Keep {
        line: 1,
        start: Some(0),
        end: Some(5),
      };
      for keep in [neither, both] {
        let req = kept(vec![keep]);
        for (from, to) in [(0, 3), (1, 2), (3, 3), (9, 9)] {
          assert_eq!(
            big.try_read(from, to, &req),
            Err("bad-keep".to_string()),
            "{from} {to}"
          );
        }
      }
      // An entry for a line outside the window counts too.
      let outside = kept(vec![start_keep(0, 0), neither]);
      assert_eq!(big.try_read(1, 2, &outside), Err("bad-keep".to_string()));
    }
    #[test]
    fn a_read_with_the_keep_built_from_a_previous_result_is_the_same_text() {
      let bytes = text_of(&[(filler(LONG, 1), "\n"), (filler(3_000_000, 2), "")]);
      let big = Big::new(bytes);
      let lens = [LONG, 3_000_000];
      let first = big.read(0, 2, &focused(1, 1_500_000));
      assert_eq!(holes_of(&first, 0).len(), 1);
      assert_eq!(holes_of(&first, 1).len(), 2);
      let keep = keeps_from(&first, &lens);
      // Unfocused, the screen on the focus line: the budget holds both.
      let again = WindowRequest {
        view: Some([1, 2]),
        keep: keep.clone(),
        ..Default::default()
      };
      let second = big.read(0, 2, &again);
      assert_eq!(second.text, first.text);
      let shape = |w: &WindowResult| -> Vec<(u64, u64, u64, u64)> {
        w.holes
          .iter()
          .map(|h| (h.line, h.at, h.bytes, h.units))
          .collect()
      };
      assert_eq!(shape(&second), shape(&first));
      // Focused again, the same keep for the other lines.
      let same_focus = WindowRequest {
        focus: Some(at(1, 1_500_000)),
        keep,
        ..Default::default()
      };
      assert_eq!(big.read(0, 2, &same_focus), first);
    }
    #[test]
    fn a_keep_built_from_a_result_with_wide_characters_is_the_same_text() {
      for (ch, per_col) in [("é", 1u64), ("日", 1), ("😀", 2)] {
        let width = ch.len();
        for k in 0..width {
          let mut line = vec![b'x'; k];
          line.extend(ch.repeat(2_000_000 / width).into_bytes());
          let len = line.len();
          let big = Big::new(text_of(&[(line, "\n"), (filler(LONG, 4), "")]));
          let lens = [len, LONG];
          let col = k as u64 + per_col * 400_000;
          let first = big.read(0, 2, &focused(0, col));
          let keep = keeps_from(&first, &lens);
          let again = WindowRequest {
            view: Some([0, 1]),
            keep,
            ..Default::default()
          };
          assert_eq!(big.read(0, 2, &again).text, first.text, "{ch} {k}");
        }
      }
    }
    // --- reads for a bracket ----------------------------------------------------
    /// The request of a reveal for a selection whose partner bracket starts at
    /// `at` and whose other end is `anchor`: the far edge of the bracket from
    /// the anchor leads, the anchor is the second end.
    fn bracket_request(line: u64, at_col: u64, anchor_col: u64) -> WindowRequest {
      let focus = if at_col < anchor_col {
        at_col
      } else {
        at_col + 1
      };
      WindowRequest {
        focus: Some(at(line, focus)),
        also: Some(at(line, anchor_col)),
        ..Default::default()
      }
    }
    /// Whether the bracket at byte `at_byte` of line `line` (of `len` bytes) is
    /// loaded.
    fn bracket_loaded(w: &WindowResult, line: u64, len: usize, at_byte: usize) -> bool {
      let (from, to) = loaded(w, line, len);
      from <= at_byte && at_byte < to
    }
    /// A line of letters with a bracket and a character of `width` bytes that
    /// ends at the anchor; the bracket's far edge lies `span` bytes from the
    /// anchor, the bracket before it or after it. Returns the bytes, the
    /// bracket's byte and column and the anchor's column.
    fn bracket_line(width: usize, span: usize, after: bool) -> (Vec<u8>, usize, u64, u64) {
      const LINE: usize = 3_200_000;
      const NEAR: usize = 1_200_000;
      let mut line = filler(LINE, width);
      let wide = ["x", "é", "日", "😀"][width - 1];
      let units = wide.encode_utf16().count() as u64;
      let (bracket, anchor_byte) = if after {
        (NEAR + span - 1, NEAR)
      } else {
        (NEAR, NEAR + span)
      };
      line[anchor_byte - width..anchor_byte].copy_from_slice(wide.as_bytes());
      line[bracket] = b'(';
      let col_of = |byte: usize| {
        if byte < anchor_byte - width {
          byte as u64
        } else {
          (byte - width) as u64 + units
        }
      };
      (line, bracket, col_of(bracket), col_of(anchor_byte))
    }
    #[test]
    fn a_read_for_a_bracket_loads_it_over_the_grid() {
      let share = CAP;
      for width in 1..=4 {
        for span in share - 6..=share - 3 {
          for after in [false, true] {
            let (line, bracket, at_col, anchor_col) = bracket_line(width, span, after);
            let len = line.len();
            let big = Big::new(line);
            let w = big.read(0, 1, &bracket_request(0, at_col, anchor_col));
            assert!(
              bracket_loaded(&w, 0, len, bracket),
              "width {width} span {} after {after}: {:?}",
              span,
              loaded(&w, 0, len)
            );
          }
        }
      }
    }
    #[test]
    fn the_far_edge_of_a_bracket_after_the_anchor_is_the_focus_when_a_four_byte_character_ends_at_the_anchor(
    ) {
      let (line, bracket, at_col, anchor_col) = bracket_line(4, CAP - 3, true);
      let len = line.len();
      let big = Big::new(line);
      let right = big.read(0, 1, &bracket_request(0, at_col, anchor_col));
      assert!(bracket_loaded(&right, 0, len, bracket));
      // With the head at the bracket, a read focused on the head (or on the
      // bracket's near edge) leaves the bracket out.
      let wrong = WindowRequest {
        focus: Some(at(0, at_col)),
        also: Some(at(0, anchor_col)),
        ..Default::default()
      };
      let w = big.read(0, 1, &wrong);
      assert!(!bracket_loaded(&w, 0, len, bracket));
    }
    #[test]
    fn a_span_that_does_not_fit_is_centred_on_the_bracket_edge() {
      let (len, anchor) = (4_000_000usize, 3_000_000usize);
      for at_byte in [500_000usize, 3_500_000] {
        let mut line = filler(len, 5);
        line[at_byte] = b']';
        let big = Big::new(line);
        let w = big.read(0, 1, &bracket_request(0, at_byte as u64, anchor as u64));
        assert!(bracket_loaded(&w, 0, len, at_byte), "{at_byte}");
      }
    }
    #[test]
    fn a_bracket_that_ends_its_line_is_loaded() {
      let mut line = vec![b'('];
      line.extend(vec![b'x'; 1_100_000]);
      line.push(b')');
      let len = line.len();
      let big = Big::new(line);
      let w = big.read(0, 1, &bracket_request(0, 1_100_001, 1_100_002));
      assert!(bracket_loaded(&w, 0, len, 1_100_001));
    }
    #[test]
    fn a_keep_and_other_long_lines_do_not_move_the_bracket_line() {
      let (line, bracket, at_col, anchor_col) = bracket_line(2, CAP - 4, false);
      let len = line.len();
      let bytes = text_of(&[
        (filler(LONG * 2, 1), "\n"),
        (line, "\n"),
        (filler(LONG * 2, 2), "\n"),
        (filler(LONG * 2, 3), ""),
      ]);
      let big = Big::new(bytes);
      let mut req = bracket_request(1, at_col, anchor_col);
      req.keep = vec![start_keep(1, 0), end_keep(1, len as u64)];
      req.lead = Some(3);
      req.view = Some([0, 4]);
      let w = big.read(0, 4, &req);
      assert!(bracket_loaded(&w, 1, len, bracket));
    }
    // --- cut points and holes --------------------------------------------------
    /// `at` moved down to the start of its character, written out plainly.
    fn start_of_char(line: &[u8], mut at: usize) -> usize {
      while at < line.len() && (0x80..0xC0).contains(&line[at]) {
        at -= 1;
      }
      at
    }
    #[test]
    fn cuts_land_on_character_boundaries_at_both_ends_for_two_three_and_four_bytes() {
      for (ch, per_col) in [("é", 1u64), ("日", 1), ("😀", 2)] {
        let width = ch.len();
        for k in 0..width {
          let mut line = vec![b'x'; k];
          line.extend(ch.repeat(2_500_000 / width).into_bytes());
          let len = line.len();
          let tail = filler(20, 9);
          let big = Big::new(text_of(&[(line.clone(), "\n"), (tail, "")]));
          // The start part: the right cut is `CAP`, moved down.
          let w = big.read(0, 2, &WindowRequest::default());
          let right = start_of_char(&line, CAP);
          assert_eq!(loaded(&w, 0, len), (0, right), "start part {ch} {k}");
          // The end part (before the focus line): the left cut is `len - CAP`.
          let w = big.read(0, 2, &focused(1, 0));
          let left = start_of_char(&line, len - CAP);
          assert_eq!(loaded(&w, 0, len), (left, len), "end part {ch} {k}");
          // Around the focus: the left cut moved down, then `CAP` further.
          let f = k + width * 300_000;
          let col = k as u64 + per_col * 300_000;
          let w = big.read(0, 2, &focused(0, col));
          let from = start_of_char(&line, f - CAP / 2);
          let to = start_of_char(&line, from + CAP);
          assert_eq!(loaded(&w, 0, len), (from, to), "centred {ch} {k}");
          // Near the end the segment reaches it, with no sliver hidden after it.
          let col = k as u64 + per_col * (len - k) as u64 / width as u64 - 20;
          let w = big.read(0, 2, &focused(0, col));
          let left = start_of_char(&line, len - CAP);
          assert_eq!(loaded(&w, 0, len), (left, len), "near the end {ch} {k}");
        }
      }
    }
    #[test]
    fn a_line_of_exactly_the_line_cap_is_whole_and_one_byte_more_has_a_hole() {
      for brk in ["\n", "\r\n"] {
        let whole = text_of(&[(filler(CAP, 1), brk), (b"end".to_vec(), "")]);
        let big = Big::new(whole);
        let w = big.read(0, 2, &WindowRequest::default());
        assert!(w.holes.is_empty(), "{brk:?}");
        assert_eq!(w.text.len(), CAP + brk.len() + 3);
        let more = text_of(&[(filler(CAP + 1, 1), brk), (b"end".to_vec(), "")]);
        let big = Big::new(more);
        let w = big.read(0, 2, &WindowRequest::default());
        let hole = Hole {
          line: 0,
          at: CAP as u64,
          bytes: 1,
          units: 1,
          budget: false,
          in_view: false,
        };
        assert_eq!(w.holes, vec![hole], "{brk:?}");
        assert!(w.text.ends_with(&format!("\u{FFFC}{brk}end")));
      }
    }
    #[test]
    fn no_hole_hides_zero_bytes() {
      // An empty line past the budget stays whole.
      let mut parts: Vec<(Vec<u8>, &str)> = (0..3).map(|i| (filler(LONG, i), "\n")).collect();
      parts.push((Vec::new(), "\n"));
      parts.push((b"tail".to_vec(), ""));
      let big = Big::new(text_of(&parts));
      let w = big.read(0, 5, &WindowRequest::default());
      assert!(holes_of(&w, 3).is_empty());
      assert_eq!(holes_of(&w, 4).len(), 1);
      // A left cut inside the first character: nothing left to hide.
      let mut first = "😀".as_bytes().to_vec();
      first.extend(vec![b'x'; CAP - 3]);
      let big = Big::new(text_of(&[(first, "\n"), (b"z".to_vec(), "")]));
      let w = big.read(0, 2, &focused(1, 0));
      assert!(w.holes.is_empty());
      assert_eq!(w, read_window_whole(&big.session.table, 0, 2).unwrap());
      // A remainder of the budget of 1 to 3 bytes that aligns away: the line is
      // one hole.
      for r in 1..=3usize {
        let parts = [
          (filler(CAP, 1), "\n"),
          (filler(CAP - r, 2), "\n"),
          ("😀".repeat(250).into_bytes(), ""),
        ];
        let big = Big::new(text_of(&parts));
        let w = big.read(0, 3, &WindowRequest::default());
        let holes = holes_of(&w, 2);
        assert_eq!(holes.len(), 1, "{r}");
        assert_eq!(
          (holes[0].at, holes[0].bytes, holes[0].units),
          (0, 1000, 500)
        );
        assert!(holes[0].budget);
        // The same with a kept start inside the line: still one hole.
        let w = big.read(0, 3, &kept(vec![start_keep(2, 400)]));
        let holes = holes_of(&w, 2);
        assert_eq!(holes.len(), 1, "{r} kept");
        assert_eq!((holes[0].at, holes[0].bytes), (0, 1000));
      }
    }
    #[test]
    fn the_last_line_without_a_break_an_empty_last_line_and_lone_crs_are_read_right() {
      let parts = [
        (filler(1_100_000, 1), "\r"),
        (filler(1_100_000, 2), "\r\n"),
        (Vec::new(), "\n"),
        (filler(1_100_000, 3), "\n"),
        (filler(1_100_000, 4), ""),
      ];
      let big = Big::new(text_of(&parts));
      let lens = [1_100_000, 1_100_000, 0, 1_100_000, 1_100_000];
      let w = big.read(0, 5, &focused(4, 5));
      assert_eq!(
        all_loaded(&w, &lens),
        vec![
          (0, 0),
          (1_100_000 - CAP, 1_100_000),
          (0, 0),
          (1_100_000 - CAP, 1_100_000),
          (0, CAP)
        ]
      );
      assert!(holes_of(&w, 2).is_empty());
      // The neighbour flags and offsets are those of a whole read.
      let requests = [WindowRequest::default(), focused(4, 5)];
      for req in &requests {
        for from in 0..=5u64 {
          for to in from..=5 {
            let w = big.read(from, to, req);
            let whole = read_window_whole(&big.session.table, from, to).unwrap();
            let flags = |w: &WindowResult| {
              (
                w.start_offset,
                w.end_offset,
                w.start_line,
                w.total_lines,
                w.total_bytes,
                w.prev_lone_cr,
                w.next_is_lf,
              )
            };
            assert_eq!(flags(&w), flags(&whole), "{from} {to}");
          }
        }
      }
      let w = big.read(1, 2, &WindowRequest::default());
      assert!(w.prev_lone_cr && w.next_is_lf);
      // An empty last line, and the empty byte range that holds it.
      for end in ["\n", "\r"] {
        let big = Big::new(text_of(&[(filler(1_100_000, 1), end)]));
        let w = big.read(0, 2, &WindowRequest::default());
        assert_eq!(holes_of(&w, 0).len(), 1);
        assert!(w.text.ends_with(&format!("\u{FFFC}{end}")));
        let w = big.read(1, 2, &WindowRequest::default());
        assert_eq!((w.text.as_str(), w.holes.len()), ("", 0));
        assert_eq!(w.start_offset, w.end_offset);
        assert_eq!(w.total_lines, 2);
      }
    }
    #[test]
    fn units_are_counted_in_small_reads_that_cut_characters() {
      let mut line = "日😀é".repeat(300_000).into_bytes();
      line.extend(filler(10, 1));
      let big = Big::new(line);
      let flat = std::str::from_utf8(&big.bytes)
        .unwrap()
        .encode_utf16()
        .count() as u64;
      for chunk in [4093usize, 65_537] {
        let req = focused(0, 600_000);
        let w = read_window_result(&big.session.table, 0, 1, &req, chunk).unwrap();
        assert_window(&w, &big.bytes);
        assert_eq!(w.holes.len(), 2);
        let hidden: u64 = w.holes.iter().map(|h| h.units).sum();
        let shown = w.text.encode_utf16().count() as u64 - 2;
        assert_eq!(hidden + shown, flat, "{chunk}");
      }
    }
    #[test]
    fn a_window_that_cuts_stays_within_its_bounds() {
      let parts = [
        (filler(3 * CAP, 1), "\n"),
        (filler(CAP, 2), "\n"),
        (filler(5000, 3), "\r\n"),
        (filler(3 * CAP, 4), "\n"),
        (filler(CAP + 7, 5), ""),
      ];
      let big = Big::new(text_of(&parts));
      for req in [focused(3, 700_000), WindowRequest::default(), viewing(1, 3)] {
        let w = big.read(0, 5, &req);
        let longest = w.text.split(['\n', '\r']).map(str::len).max().unwrap();
        assert!(longest <= CAP + 3 + 6, "{longest}");
        let most = BUDGET + CAP + 5 * 3 + 3 * w.holes.len() + 5 * 2;
        assert!(w.text.len() <= most, "{}", w.text.len());
      }
    }
    #[test]
    fn reads_are_bounded_by_the_chunk_the_line_cap_and_the_checkpoint_interval() {
      let parts = [
        (filler(3 * CAP, 1), "\n"),
        (filler(2 * CAP, 2), "\n"),
        (filler(500, 3), "\n"),
        (filler(3 * CAP, 4), ""),
      ];
      let big = Big::new(text_of(&parts));
      let bound = READ_CHUNK.max(CAP + 3 + 2).max(BIG_INTERVAL as usize + 1);
      // Whole lines that follow each other are read in pieces of the same bound.
      let run = [
        (filler(690_000, 1), "\n"),
        (filler(690_000, 2), "\n"),
        (filler(690_000, 3), "\n"),
        (filler(100, 4), ""),
      ];
      let big_run = Big::new(text_of(&run));
      stats::reset();
      let w = big_run.read(0, 4, &WindowRequest::default());
      assert!(w.holes.is_empty());
      let seen = stats::get().max_read;
      assert!(seen <= bound && seen > READ_CHUNK, "largest read {seen}");
      for req in [
        focused(3, 1_000_000),
        WindowRequest::default(),
        WindowRequest {
          focus: Some(at(0, 1_700_000)),
          also: Some(at(3, 1_000)),
          view: Some([1, 3]),
          keep: vec![start_keep(1, 7)],
          ..Default::default()
        },
      ] {
        stats::reset();
        let w = big.read(0, 4, &req);
        assert!(!w.holes.is_empty());
        let seen = stats::get().max_read;
        // `read` also checks the window against the file, which reads nothing.
        assert!(seen <= bound, "largest read {seen}, bound {bound}");
        assert!(seen > READ_CHUNK, "the cap is what the test exercises");
      }
    }
    // --- nothing cut --------------------------------------------------------------
    #[test]
    fn a_window_that_cuts_nothing_equals_the_whole_read() {
      let mut docs: Vec<Vec<u8>> = vec![MIXED.as_bytes().to_vec()];
      let alphabet = ["a", "\r", "\n", "日"];
      let mut level: Vec<String> = vec![String::new()];
      for _ in 0..4 {
        let mut next = Vec::new();
        for s in &level {
          for c in alphabet {
            next.push(format!("{s}{c}"));
          }
        }
        docs.extend(next.iter().map(|s| s.as_bytes().to_vec()));
        level = next;
      }
      docs.push(Vec::new());
      let dir = tempdir().unwrap();
      for (n, bytes) in docs.iter().enumerate() {
        let path = dir.path().join(format!("d{n}.txt"));
        fs::write(&path, bytes).unwrap();
        let s = open_session(&path, 4);
        let lines = s.table.line_count();
        for chunk in [1usize, 3, 64] {
          for from in 0..lines + 2 {
            for to in from..lines + 3 {
              let whole = read_window_whole(&s.table, from, to).unwrap();
              let busy = WindowRequest {
                focus: Some(at(from + 1, 3)),
                also: Some(at(to, 0)),
                lead: Some(from),
                view: Some([from, to + 1]),
                keep: vec![start_keep(from, 2), end_keep(to, 9)],
              };
              for req in [&WindowRequest::default(), &busy] {
                let got = read_window_result(&s.table, from, to, req, chunk).unwrap();
                assert_eq!(got, whole, "doc {bytes:?} window {from} {to} chunk {chunk}");
              }
            }
          }
        }
      }
    }
    #[test]
    fn the_request_and_the_hole_use_the_names_the_frontend_sends_and_reads() {
      let keep: Keep = serde_json::from_str(r#"{"line":3,"start":5}"#).unwrap();
      assert_eq!((keep.line, keep.start, keep.end), (3, Some(5), None));
      let keep: Keep = serde_json::from_str(r#"{"line":3,"end":9}"#).unwrap();
      assert_eq!((keep.start, keep.end), (None, Some(9)));
      let hole = Hole {
        line: 1,
        at: 2,
        bytes: 3,
        units: 4,
        budget: true,
        in_view: false,
      };
      assert_eq!(
        serde_json::to_value(&hole).unwrap(),
        serde_json::json!({
          "line": 1, "at": 2, "bytes": 3, "units": 4, "budget": true, "in_view": false
        })
      );
    }
    #[test]
    fn a_scan_that_does_not_end_at_a_line_start_is_an_error_not_a_panic() {
      let big = Big::new(b"a\nb\nc".to_vec());
      let spans = scan_lines(&big.session.table, 0, 4, false, 2).unwrap();
      assert_eq!(spans.len(), 2);
      assert_eq!(
        scan_lines(&big.session.table, 0, 3, false, 2),
        Err("line-count-mismatch".to_string())
      );
    }
    // --- the position commands ------------------------------------------------------
    #[test]
    fn the_position_commands_agree_with_the_whole_line_conversions() {
      let rig = Rig::new(MIXED.as_bytes(), 1 << 20);
      let bytes = MIXED.as_bytes();
      let (lines, want_end) = rig.with(|s| (s.table.line_count(), s.table.len()));
      assert_eq!(want_end as usize, bytes.len());
      for chunk in [1usize, 2, 5, 1000] {
        for offset in 0..=bytes.len() {
          let inside_char = bytes.get(offset).is_some_and(|b| (0x80..0xC0).contains(b));
          if inside_char {
            continue;
          }
          let inside_crlf =
            offset > 0 && bytes[offset - 1] == b'\r' && bytes.get(offset) == Some(&b'\n');
          let flat = rig.with(|s| {
            let shown = offset - usize::from(inside_crlf);
            offset_to_pos(&s.table, shown as u64).unwrap()
          });
          let got = offset_pos_core(&rig.state, ID, offset as u64, chunk).unwrap();
          assert_eq!(got, flat, "chunk {chunk} offset {offset}");
        }
        for line in 0..lines + 2 {
          for col in 0..14 {
            let flat = rig.with(|s| pos_to_offset(&s.table, line, col).unwrap());
            let got = pos_offset_core(&rig.state, ID, &at(line, col), chunk).unwrap();
            assert_eq!(got, flat, "chunk {chunk} line {line} col {col}");
          }
        }
      }
    }
    #[test]
    fn an_offset_past_the_end_is_refused_and_an_empty_document_has_one_position() {
      let rig = Rig::new(b"ab\r\ncd", 1 << 20);
      assert_eq!(
        offset_pos_core(&rig.state, ID, 7, 4),
        Err("offset-out-of-range".to_string())
      );
      assert_eq!(offset_pos_core(&rig.state, ID, 6, 4).unwrap(), at(1, 2));
      let empty = Rig::new(b"", 1 << 20);
      assert_eq!(offset_pos_core(&empty.state, ID, 0, 4).unwrap(), at(0, 0));
      assert_eq!(
        offset_pos_core(&empty.state, ID, 1, 4),
        Err("offset-out-of-range".to_string())
      );
      assert_eq!(pos_offset_core(&empty.state, ID, &at(3, 3), 4).unwrap(), 0);
      assert_eq!(
        offset_pos_core(&rig.state, OTHER, 0, 4),
        Err("unknown-session".to_string())
      );
    }
    #[test]
    fn an_offset_inside_a_crlf_is_the_start_of_its_break() {
      let rig = Rig::new(b"ab\r\ncd\r\n", 1 << 20);
      assert_eq!(offset_pos_core(&rig.state, ID, 2, 4).unwrap(), at(0, 2));
      assert_eq!(offset_pos_core(&rig.state, ID, 3, 4).unwrap(), at(0, 2));
      assert_eq!(offset_pos_core(&rig.state, ID, 4, 4).unwrap(), at(1, 0));
      assert_eq!(offset_pos_core(&rig.state, ID, 7, 4).unwrap(), at(1, 2));
    }
    #[test]
    fn the_position_commands_and_find_never_read_a_line_whole() {
      let content = format!("a\n{}日{}\r\nend", "x".repeat(5000), "y".repeat(5000));
      let rig = Rig::new(content.as_bytes(), 1 << 20);
      stats::reset();
      let pos = offset_pos_core(&rig.state, ID, 2 + 5000 + 3 + 1999, 64).unwrap();
      assert_eq!(pos, at(1, 7000));
      assert!(stats::get().max_read <= 64, "{}", stats::get().max_read);
      stats::reset();
      let offset = pos_offset_core(&rig.state, ID, &at(1, 7000), 64).unwrap();
      assert_eq!(offset, 2 + 5000 + 3 + 1999);
      assert!(stats::get().max_read <= 64, "{}", stats::get().max_read);
      stats::reset();
      let hit = find_core(&rig.state, ID, "end", true, 1, 9000, false, 64, &mut |_| {})
        .unwrap()
        .unwrap();
      assert_eq!(hit.start, at(2, 0));
      let needle = find_core(&rig.state, ID, "yy", true, 1, 7000, false, 64, &mut |_| {})
        .unwrap()
        .unwrap();
      assert_eq!(needle.start, at(1, 7000));
      assert!(stats::get().max_read <= 64, "{}", stats::get().max_read);
    }
  }
}
/// Sessions over a conversion file: a paste that outgrew a document, or a file
/// restored from one, saved in the encoding the document had.
#[cfg(test)]
mod converted_tests {
  use super::*;
  use crate::encoding::encode_text;
  use tempfile::{tempdir, TempDir};

  const ID: u64 = 1;
  /// Small enough that a save cuts multi-byte characters at its block edges.
  const BUF: usize = 5;
  const TEXT: &str = "日本語のテキスト\r\n二行目 abc\r\n三行目\r\n";

  struct Rig {
    dir: TempDir,
    state: WindowedState,
    converts: ConvertStore,
  }

  impl Rig {
    fn new() -> Rig {
      let dir = tempdir().unwrap();
      let tmp = dir.path().join("windowed-tmp");
      Rig {
        state: WindowedState::new(Some(tmp.clone())),
        converts: ConvertStore::new(Some(tmp)),
        dir,
      }
    }
    fn target(&self, name: &str) -> PathBuf {
      let path = self.dir.path().join(name);
      fs::write(&path, "the old file").unwrap();
      path
    }
    /// A finished conversion of `text`.
    fn convert(&self, text: &str) -> String {
      let id = self.converts.begin(None, "\r\n").unwrap();
      self.converts.append(&id, text).unwrap();
      self.converts.finish(&id).unwrap();
      id
    }
    /// A session over a conversion of `text`, as session `ID`.
    fn open(
      &self,
      text: &str,
      target: Option<&Path>,
      encoding: &str,
      bom: bool,
      dirty: bool,
    ) -> OpenResult {
      let tmp = self.converts.take(&self.convert(text)).unwrap();
      let (id, session, result) = open_converted_session(
        &AtomicU64::new(ID),
        tmp,
        target.map(Path::to_path_buf),
        encoding.to_string(),
        bom,
        dirty,
      )
      .unwrap();
      self.state.sessions.lock().unwrap().insert(id, session);
      result
    }
    fn with<R>(&self, f: impl FnOnce(&mut Session) -> R) -> R {
      f(self.state.sessions.lock().unwrap().get_mut(&ID).unwrap())
    }
    fn save(
      &self,
      expected: Option<Fingerprint>,
      path: Option<&Path>,
    ) -> Result<SaveResult, String> {
      self.with(|s| save_session_with(s, expected, path.map(Path::to_path_buf), BUF))
    }
    fn whole(&self) -> Vec<u8> {
      self.with(|s| s.table.read(0, s.table.len()).unwrap())
    }
    fn type_at_start(&self, text: &str) {
      apply_core(
        &self.state,
        ID,
        vec![Edit {
          start: 0,
          end: 0,
          text: text.to_string(),
          keep_start: false,
          cascade: false,
        }],
        true,
      )
      .unwrap();
    }
    fn cv_files(&self) -> usize {
      fs::read_dir(self.dir.path().join("windowed-tmp"))
        .map(|entries| {
          entries
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().starts_with("cv-"))
            .count()
        })
        .unwrap_or(0)
    }
  }

  #[test]
  fn a_dirty_conversion_is_not_clean_and_a_restored_one_is() {
    let rig = Rig::new();
    let target = rig.target("a.txt");
    rig.open(TEXT, Some(&target), "UTF-8", false, true);
    assert!(!rig.with(|s| s.clean()));
    rig.state.sessions.lock().unwrap().clear();
    rig.open(TEXT, Some(&target), "UTF-8", false, false);
    assert!(rig.with(|s| s.clean()));
  }

  #[test]
  fn session_stats_say_whether_it_is_dirty_and_how_big_it_is() {
    let rig = Rig::new();
    let target = rig.target("a.txt");
    rig.open(TEXT, Some(&target), "UTF-8", false, false);
    let clean = stats_core(&rig.state, ID).unwrap();
    assert!(!clean.dirty);
    assert_eq!(clean.total_bytes, TEXT.len() as u64);
    assert_eq!(clean.total_lines, 4);
    rig.type_at_start("x");
    let typed = stats_core(&rig.state, ID).unwrap();
    assert!(typed.dirty);
    assert_eq!(typed.total_bytes, TEXT.len() as u64 + 1);
    assert_eq!(
      serde_json::to_string(&typed).unwrap(),
      format!(
        r#"{{"dirty":true,"totalBytes":{},"totalLines":{}}}"#,
        typed.total_bytes, typed.total_lines
      )
    );
    assert_eq!(stats_core(&rig.state, 99), Err(UNKNOWN_SESSION.to_string()));
  }

  #[test]
  fn a_session_has_the_targets_path_and_fingerprint_or_the_files() {
    let rig = Rig::new();
    let target = rig.target("a.txt");
    let result = rig.open(TEXT, Some(&target), "Shift_JIS", false, true);
    assert_eq!(result.fingerprint, fingerprint_of(&target).unwrap());
    assert_eq!(result.total_bytes, TEXT.len() as u64);
    rig.with(|s| {
      assert_eq!(s.path, target);
      assert!(s.conv.as_ref().unwrap().in_place);
    });
    rig.state.sessions.lock().unwrap().clear();
    let result = rig.open(TEXT, None, "UTF-8", false, true);
    rig.with(|s| {
      let conv = s.conv.as_ref().unwrap();
      assert!(!conv.in_place);
      assert_eq!(s.path, conv.tmp.path());
      assert_eq!(result.fingerprint, s.fingerprint);
    });
  }

  #[test]
  fn a_conversion_without_a_target_refuses_an_in_place_save() {
    let rig = Rig::new();
    rig.open(TEXT, None, "UTF-8", false, true);
    let before = rig.with(|s| (s.generation, s.state_id, s.saved_state_id));
    assert_eq!(rig.save(None, None).unwrap_err(), NO_TARGET);
    assert_eq!(
      rig.with(|s| (s.generation, s.state_id, s.saved_state_id)),
      before
    );
    assert_eq!(rig.cv_files(), 1);
    // Another path is fine, and from then on the session has a target.
    let elsewhere = rig.dir.path().join("elsewhere.txt");
    let saved = rig.save(None, Some(&elsewhere)).unwrap();
    assert!(saved.clean);
    assert_eq!(fs::read(&elsewhere).unwrap(), TEXT.as_bytes());
    rig.type_at_start("x");
    rig.save(None, None).unwrap();
    assert_eq!(
      fs::read(&elsewhere).unwrap(),
      [b"x", TEXT.as_bytes()].concat()
    );
  }

  #[test]
  fn a_conversion_with_a_target_saves_to_it_and_compares_the_fingerprint() {
    let rig = Rig::new();
    let target = rig.target("a.txt");
    let result = rig.open(TEXT, Some(&target), "UTF-8", true, true);
    let stale = Fingerprint {
      size: 1,
      mtime_ms: 1,
    };
    assert_eq!(
      rig.save(Some(stale), None).unwrap_err(),
      FINGERPRINT_MISMATCH
    );
    assert_eq!(fs::read(&target).unwrap(), b"the old file");
    let saved = rig.save(Some(result.fingerprint), None).unwrap();
    assert_eq!(saved.fingerprint, fingerprint_of(&target).unwrap());
    assert!(rig.with(|s| s.clean()));
  }

  #[test]
  fn every_encoding_is_written_byte_for_byte_as_encode_text_writes_it() {
    for (label, bom) in [
      ("Shift_JIS", false),
      ("UTF-16LE", true),
      ("UTF-16BE", true),
      ("UTF-8", true),
      ("EUC-JP", false),
    ] {
      let rig = Rig::new();
      let target = rig.target("a.txt");
      rig.open(TEXT, Some(&target), label, bom, true);
      let saved = rig.save(None, None).unwrap();
      assert_eq!(
        fs::read(&target).unwrap(),
        encode_text(TEXT, label, bom).unwrap(),
        "{label} bom {bom}"
      );
      // CRLF stays CRLF in the file.
      assert!(saved.clean);
      assert_eq!(
        rig.whole(),
        TEXT.as_bytes(),
        "{label}: the text is unchanged"
      );
      assert_eq!(
        saved.conv,
        Some(ConvState {
          encoding: label.to_string(),
          bom,
          in_place: true
        })
      );
    }
  }

  #[test]
  fn text_with_a_character_the_encoding_lacks_is_unmappable_and_changes_nothing() {
    let rig = Rig::new();
    let target = rig.target("a.txt");
    rig.open("日本語 😀 tail", Some(&target), "Shift_JIS", false, true);
    let before = rig.with(|s| (s.generation, s.state_id, s.saved_state_id));
    assert_eq!(rig.save(None, None).unwrap_err(), convert::UNMAPPABLE);
    assert_eq!(fs::read(&target).unwrap(), b"the old file");
    assert_eq!(
      rig.with(|s| (s.generation, s.state_id, s.saved_state_id)),
      before
    );
    assert_eq!(rig.cv_files(), 1, "no copy was left");
    // Nothing is staged before the check: a target that is not reachable is not
    // the reason.
    let nowhere = rig.dir.path().join("no").join("out.txt");
    assert_eq!(
      rig.save(None, Some(&nowhere)).unwrap_err(),
      convert::UNMAPPABLE
    );
    assert!(!rig.dir.path().join("no").exists());
  }

  #[test]
  fn changing_the_encoding_to_utf8_lets_the_same_text_save() {
    let rig = Rig::new();
    let target = rig.target("a.txt");
    rig.open("日本語 😀 tail", Some(&target), "Shift_JIS", false, true);
    assert!(rig.save(None, None).is_err());
    let state = set_encoding_core(&rig.state, ID, "UTF-8", false).unwrap();
    assert_eq!(
      state,
      ConvState {
        encoding: "UTF-8".to_string(),
        bom: false,
        in_place: true
      }
    );
    let saved = rig.save(None, None).unwrap();
    assert_eq!(fs::read_to_string(&target).unwrap(), "日本語 😀 tail");
    assert_eq!(saved.conv, None);
  }

  #[test]
  fn setting_the_encoding_of_a_session_that_is_not_converted_is_refused() {
    let rig = Rig::new();
    let path = rig.dir.path().join("plain.txt");
    fs::write(&path, "plain\n").unwrap();
    let (id, session, _) = open_new_session(&rig.state.next_id, path).unwrap();
    rig.state.sessions.lock().unwrap().insert(id, session);
    assert_eq!(
      set_encoding_core(&rig.state, id, "UTF-8", false).unwrap_err(),
      NOT_CONVERTED
    );
    assert_eq!(
      set_encoding_core(&rig.state, 99, "UTF-8", false).unwrap_err(),
      UNKNOWN_SESSION
    );
    rig.open(TEXT, None, "UTF-8", false, true);
    assert!(set_encoding_core(&rig.state, ID, "Nope", false).is_err());
  }

  #[test]
  fn saving_again_after_an_edit_stays_consistent_with_one_mark() {
    for (label, bom) in [("UTF-8", true), ("Shift_JIS", false), ("UTF-16LE", true)] {
      let rig = Rig::new();
      let target = rig.target("a.txt");
      rig.open(TEXT, Some(&target), label, bom, true);
      rig.save(None, None).unwrap();
      assert_eq!(rig.whole(), TEXT.as_bytes());
      assert_eq!(rig.cv_files(), 1, "{label}: one conversion file at a time");
      // The session reads the new file, so an edit and a save go on from it.
      rig.type_at_start("先頭 ");
      assert!(!rig.with(|s| s.clean()));
      let edited = format!("先頭 {TEXT}");
      rig.save(None, None).unwrap();
      assert_eq!(
        fs::read(&target).unwrap(),
        encode_text(&edited, label, bom).unwrap(),
        "{label}"
      );
      assert_eq!(rig.whole(), edited.as_bytes());
      assert_eq!(rig.cv_files(), 1);
      if bom {
        let written = fs::read(&target).unwrap();
        let mark: &[u8] = if label == "UTF-8" {
          &[0xEF, 0xBB, 0xBF]
        } else {
          &[0xFF, 0xFE]
        };
        assert!(written.starts_with(mark));
        assert!(
          !written[mark.len()..].starts_with(mark),
          "{label}: two marks"
        );
      }
    }
  }

  #[test]
  fn a_plain_utf8_save_deletes_the_conversion_file_and_leaves_an_ordinary_session() {
    let rig = Rig::new();
    let target = rig.target("a.txt");
    rig.open(TEXT, Some(&target), "UTF-8", false, true);
    assert_eq!(rig.cv_files(), 1);
    let saved = rig.save(None, None).unwrap();
    assert_eq!(saved.conv, None);
    assert!(rig.with(|s| s.conv.is_none()));
    assert_eq!(rig.cv_files(), 0);
    assert_eq!(fs::read(&target).unwrap(), TEXT.as_bytes());
    // The table reads the target now, and later saves are ordinary.
    rig.type_at_start("x");
    rig.save(None, None).unwrap();
    assert_eq!(fs::read(&target).unwrap(), [b"x", TEXT.as_bytes()].concat());
    assert_eq!(rig.cv_files(), 0);
    assert_eq!(
      set_encoding_core(&rig.state, ID, "UTF-8", false).unwrap_err(),
      NOT_CONVERTED
    );
  }

  #[test]
  fn a_save_that_fails_leaves_the_session_and_its_files_as_they_were() {
    let rig = Rig::new();
    // The encoding can write the text; the place cannot be written to.
    rig.open("日本語", None, "Shift_JIS", false, true);
    let nowhere = rig.dir.path().join("no").join("such").join("out.txt");
    assert!(rig.save(None, Some(&nowhere)).is_err());
    assert_eq!(rig.cv_files(), 1);
    assert!(rig.with(|s| !s.conv.as_ref().unwrap().in_place));
    assert!(!rig.with(|s| s.clean()));
  }

  #[test]
  fn closing_a_session_deletes_its_conversion_file_whatever_became_of_it() {
    // Never saved.
    let rig = Rig::new();
    rig.open(TEXT, None, "UTF-8", false, true);
    assert_eq!(rig.cv_files(), 1);
    close_core(&rig.state, ID);
    assert_eq!(rig.cv_files(), 0);
    // Saved as Shift_JIS: the file it reads is a newer one.
    let target = rig.target("a.txt");
    rig.open(TEXT, Some(&target), "Shift_JIS", false, true);
    rig.save(None, None).unwrap();
    rig.type_at_start("x");
    assert_eq!(rig.cv_files(), 1);
    close_core(&rig.state, ID);
    assert_eq!(rig.cv_files(), 0);
    // Discarded: closed, and a new session over the file as saved takes its place.
    rig.open(TEXT, Some(&target), "Shift_JIS", false, true);
    rig.save(None, None).unwrap();
    rig.type_at_start("unsaved change");
    close_core(&rig.state, ID);
    let again = rig
      .converts
      .decode_file(None, &target, "Shift_JIS", false)
      .unwrap();
    let tmp = rig.converts.take(&again).unwrap();
    let (id, session, _) = open_converted_session(
      &AtomicU64::new(ID),
      tmp,
      Some(target.clone()),
      "Shift_JIS".to_string(),
      false,
      false,
    )
    .unwrap();
    rig.state.sessions.lock().unwrap().insert(id, session);
    assert_eq!(rig.cv_files(), 1);
    assert_eq!(rig.whole(), TEXT.as_bytes());
    close_core(&rig.state, ID);
    assert_eq!(rig.cv_files(), 0);
    assert!(target.exists(), "the document itself is never deleted");
  }

  #[test]
  fn a_conversion_that_cannot_be_opened_is_deleted_with_no_session() {
    let rig = Rig::new();
    let id = rig.convert(TEXT);
    let tmp = rig.converts.take(&id).unwrap();
    let err = open_converted_session(
      &AtomicU64::new(ID),
      tmp,
      None,
      "Nope".to_string(),
      false,
      false,
    )
    .err()
    .unwrap();
    assert!(err.contains("unsupported"));
    assert_eq!(rig.cv_files(), 0);
  }

  #[test]
  fn a_conversion_whose_target_vanished_opens_and_saves_like_any_vanished_file() {
    let rig = Rig::new();
    let target = rig.target("a.txt");
    fs::remove_file(&target).unwrap();
    let result = rig.open(TEXT, Some(&target), "Shift_JIS", false, true);
    assert_eq!(
      result.fingerprint,
      Fingerprint {
        size: 0,
        mtime_ms: 0
      }
    );
    assert!(rig.with(|s| s.conv.as_ref().unwrap().in_place));
    // The in-place save with the fingerprint it was given is the mismatch the
    // existing code gives a file that vanished; nothing is written.
    assert_eq!(
      rig
        .save(Some(result.fingerprint.clone()), None)
        .unwrap_err(),
      FINGERPRINT_MISMATCH
    );
    assert!(!target.exists());
    assert!(!rig.with(|s| s.clean()));
    // Save As works, and the session follows it.
    let elsewhere = rig.dir.path().join("elsewhere.txt");
    rig
      .save(Some(result.fingerprint), Some(&elsewhere))
      .unwrap_err();
    rig.save(None, Some(&elsewhere)).unwrap();
    assert_eq!(
      fs::read(&elsewhere).unwrap(),
      encode_text(TEXT, "Shift_JIS", false).unwrap()
    );
    assert!(rig.with(|s| s.clean()));
  }

  #[test]
  fn files_in_another_encoding_or_with_a_mark_open_as_sessions_without_not_utf8() {
    let rig = Rig::new();
    for (label, bom) in [("Shift_JIS", false), ("UTF-8", true), ("UTF-16BE", true)] {
      let target = rig.dir.path().join("saved.txt");
      fs::write(&target, encode_text(TEXT, label, bom).unwrap()).unwrap();
      // The file itself is not UTF-8.
      if label != "UTF-8" {
        assert_eq!(build_table(&target).err(), Some(NOT_UTF8.to_string()));
      }
      let id = rig.converts.decode_file(None, &target, label, bom).unwrap();
      let tmp = rig.converts.take(&id).unwrap();
      let (sid, session, result) = open_converted_session(
        &AtomicU64::new(ID),
        tmp,
        Some(target.clone()),
        label.to_string(),
        bom,
        false,
      )
      .unwrap();
      rig.state.sessions.lock().unwrap().insert(sid, session);
      assert_eq!(rig.whole(), TEXT.as_bytes(), "{label}");
      assert_eq!(result.fingerprint, fingerprint_of(&target).unwrap());
      assert!(rig.with(|s| s.clean()));
      // Saved untouched, it is the same file again.
      rig.save(None, None).unwrap();
      assert_eq!(
        fs::read(&target).unwrap(),
        encode_text(TEXT, label, bom).unwrap(),
        "{label}"
      );
      close_core(&rig.state, ID);
    }
    assert_eq!(rig.cv_files(), 0);
  }

  #[test]
  fn the_conversion_file_is_released_before_it_is_deleted() {
    // Declared right after the table: the table lets go of the handle first.
    let source = include_str!("windowed.rs");
    let at = source.find("struct Session {").unwrap();
    let body = &source[at..source[at..].find("\n}\n").unwrap() + at];
    let lines: Vec<&str> = body.lines().map(str::trim).collect();
    let table = lines.iter().position(|l| *l == "table: Table,").unwrap();
    let conv = lines
      .iter()
      .position(|l| *l == "conv: Option<Converted>,")
      .unwrap();
    assert!(lines[table + 1..conv].iter().all(|l| l.starts_with("//")));
    assert!(table < conv);
  }
}
