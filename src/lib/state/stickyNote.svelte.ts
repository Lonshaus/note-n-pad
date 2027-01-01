// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import { invoke } from '@tauri-apps/api/core';
import { debounce } from '../util/debounce';
import { nextSeq } from '../util/seq';
import { settingsState } from './settings.svelte';
import { detectByContent, MAX_HIGHLIGHT_CHARS } from '../editor/language';
import type { StickyFormat } from '../sticky/format';
/** Sparse line-checkpoint index of a windowed-editing tab, mirroring the Rust
 *  `windowed::CheckpointIndex` (snake_case field as serialized). */
export interface CheckpointIndex {
  checkpoints: [number, number][];
  total_newlines: number;
  /** Which line rule the counts follow; absent in an index saved before the
   *  field existed, which the core then rescans. */
  line_rule?: number;
}

export interface NoteSnapshot {
  id: string;
  content: string;
  file_path: string | null;
  language: string | null;
  /** True once the language was set by hand; a false tab keeps auto-detecting.
   *  Persisted so a manual choice (including plain text) survives restart. */
  explicit: boolean;
  x: number | null;
  y: number | null;
  width: number | null;
  height: number | null;
  pin_mode: PinMode;
  pin_app: string | null;
  opacity: number;
  paper: string;
  kind: 'sticky' | 'document';
  dirty: boolean;
  window_group: string | null;
  tab_index: number;
  /** Sort key of the tab within its window; absent or null on a record from
   *  before the field, which then sorts by `tab_index`. */
  tab_order?: number | null;
  line_ending: 'LF' | 'CRLF';
  had_bom: boolean;
  encoding: string;
  project: string | null;
  /** File size of a read-only large-file tab, so restore reopens it in the
   *  large-file view without re-stat. null for ordinary tabs. */
  large: number | null;
  /** The range_* fields are only read, from records an earlier version wrote
   *  when a range opened as a tab of its own; every record written now has them
   *  null. Source file the range tab was sliced from. */
  range_source: string | null;
  /** Byte span [range_start, range_end) of the slice within range_source. */
  range_start: number | null;
  range_end: number | null;
  /** Source fingerprint (size + mtime) captured at slice/last-splice time. */
  range_fp_size: number | null;
  range_fp_mtime: number | null;
  /** 1-based line number of the range's first line, fixed at extraction time;
   *  the end line is `range_end_line`. null for a record from before this field
   *  (its old `range_label` isn't read back). */
  range_start_line: number | null;
  /** 1-based line number of the range's last line, so a view that never opens
   *  the tab (the workspace list) can label it. null for a record from before
   *  this field. */
  range_end_line: number | null;
  /** Whether the source slice ended with a line break. null for a record from
   *  before this field. */
  range_trailing_break: boolean | null;
  /** Sparse line-checkpoint index of a windowed-editing tab. Its presence, or
   *  that of `windowed_encoding` for a file in another encoding (which has no
   *  index), marks the tab as "was unlocked" on restore. null for every
   *  non-windowed tab. */
  windowed_index: CheckpointIndex | null;
  /** Fingerprint (size + mtime) `windowed_index` was built against, so restore
   *  can validate it before trusting it verbatim. */
  windowed_fp_size: number | null;
  windowed_fp_mtime: number | null;
  /** Sampled digest checked alongside the fingerprint before trusting the
   *  persisted index verbatim. Carried as a decimal string, not a number:
   *  Tauri IPC responses are decoded via `JSON.parse`, which turns every
   *  number into an `f64`, and FNV-1a's 64-bit output loses precision the
   *  large majority of the time under that. A string round-trips exactly. */
  windowed_digest: string | null;
  /** 0-based top-of-viewport line at snapshot time, fed back through
   *  `initialTopLine` on restore. */
  windowed_top_line: number | null;
  /** The encoding the file of a large-file tab that was a converted document is
   *  written in, when it is not plain UTF-8 (restore decodes the file with it).
   *  null otherwise. */
  windowed_encoding: string | null;
  /** Whether that file starts with a byte order mark. */
  windowed_bom: boolean;
  /** The format of a sticky note; absent or null is the default look. */
  sticky_format?: StickyFormat | null;
}

export type PinMode = 'none' | 'top' | 'app';
/** The record of a sticky saved to `path` and turned into a document. */
export function documentRecord(note: NoteSnapshot, path: string): NoteSnapshot {
  // The converted document becomes a fresh single-tab window; its group id
  // is the note's own id so the entry regroups cleanly on restart.
  return {
    ...note,
    file_path: path,
    pin_mode: 'none',
    pin_app: null,
    kind: 'document',
    // A new document window takes the remembered document size, not the sticky's.
    width: null,
    height: null,
    dirty: false,
    window_group: note.id,
    tab_index: 0,
    sticky_format: null,
  };
}
/** Owns the single note bound to this sticky window. */
class StickyNoteState {
  note = $state<NoteSnapshot | null>(null);
  /** Last upsert, so flush() can await delivery before the window is destroyed. */
  private lastSave: Promise<void> = Promise.resolve();
  /** Set once the user picks a language explicitly; suppresses auto-detection. */
  private explicit = false;
  /** True when the most recent snapshot write did not reach disk. `persist`
   *  never lets a write's rejection propagate through `lastSave` — a stuck
   *  `flush()` would wedge a quit or close — so this is the only surviving
   *  signal that a save failed; cleared by the next write that succeeds. No
   *  UI reads this yet (see the follow-up issue) — it exists so a failure is
   *  not swallowed into nothing. */
  snapshotFailed = $state(false);

  private persist = debounce(() => {
    if (this.note === null) {
      return;
    }
    this.autoDetectContent();
    this.lastSave = invoke<void>('upsert_note', {
      note: { ...this.note },
      seq: nextSeq(),
    })
      .then(() => {
        this.snapshotFailed = false;
      })
      .catch((error: unknown) => {
        this.snapshotFailed = true;
        console.error('upsert_note failed', error);
      });
  }, 500);
  /** Content-based detection for a pathless note the user hasn't overridden. */
  private autoDetectContent(): void {
    const note = this.note;
    if (note === null || note.file_path !== null || this.explicit) {
      return;
    }
    if (note.content.length > MAX_HIGHLIGHT_CHARS) {
      return;
    }
    note.language = detectByContent(note.content);
  }

  async init(id: string): Promise<void> {
    const loaded = await invoke<NoteSnapshot | null>('get_note', { id });
    this.note = loaded;
    if (loaded !== null && loaded.language !== null) {
      this.explicit = true;
    }
  }

  get isEmpty(): boolean {
    return (this.note?.content ?? '').length === 0;
  }

  updateContent(content: string): void {
    if (this.note === null) {
      return;
    }
    this.note.content = content;
    this.persist();
  }

  updateFormat(format: StickyFormat | null): void {
    if (this.note === null) {
      return;
    }
    this.note.sticky_format = format;
    this.persist();
  }

  setLanguage(name: string | null): void {
    if (this.note === null) {
      return;
    }
    this.note.language = name;
    this.explicit = true;
    this.persist();
  }
  /** Logical window bounds captured after a move or resize. */
  setBounds(x: number, y: number, width: number, height: number): void {
    if (this.note === null) {
      return;
    }
    const sizeChanged =
      this.note.width !== width || this.note.height !== height;
    this.note.x = x;
    this.note.y = y;
    this.note.width = width;
    this.note.height = height;
    this.persist();
    if (sizeChanged) {
      // The last-resized sticky size becomes the default for new stickies.
      void settingsState.save({
        default_sticky_width: width,
        default_sticky_height: height,
      });
    }
  }

  setPinMode(mode: PinMode, app: string | null = null): void {
    if (this.note === null) {
      return;
    }
    this.note.pin_mode = mode;
    this.note.pin_app = mode === 'app' ? app : null;
    this.persist();
  }

  setOpacity(opacity: number): void {
    if (this.note === null) {
      return;
    }
    this.note.opacity = opacity;
    this.persist();
  }

  setPaper(paper: string): void {
    if (this.note === null) {
      return;
    }
    this.note.paper = paper;
    // Immediate, so a new sticky made right after copies the new paper.
    this.persist();
    this.persist.flush();
    void settingsState.save({ default_sticky_paper: paper });
  }
  /** Push any pending upsert and wait until it reaches disk. */
  async flush(): Promise<void> {
    this.persist.flush();
    await this.lastSave;
  }
  /** Drop any pending upsert so a following delete can't be undone by it. */
  discard(): void {
    this.persist.cancel();
  }
}

export const stickyNote = new StickyNoteState();
