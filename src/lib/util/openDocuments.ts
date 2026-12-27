// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import type { NoteSnapshot } from '../state/stickyNote.svelte';
import { t } from '../i18n';
import { rangeLabel, sourceBaseName } from './rangeLabel';
import { compareTabOrder } from './tabOrder';

/** One document tab row in the workspace list. */
export interface DocRow {
  id: string;
  group: string;
  tabIndex: number;
  name: string;
  dirty: boolean;
  filePath: string | null;
}

/** A document window's tabs, grouped for the workspace list. */
export interface DocGroup {
  group: string;
  rows: DocRow[];
}

/** Whether a freshly opened single-file window should collapse itself because
 *  the open produced nothing to show. True only when a path was requested but
 *  no tab opened AND nothing is on screen waiting to be read or answered — the
 *  large-file gate, the long-line open dialog, or the failed-open report. Every
 *  such state needs its own flag here; forgetting one destroys the window
 *  mid-dialog (the long-line flash-close bug, then the same again for the
 *  failed-open report). */
export function shouldCollapseEmptyWindow(
  hasInitialPath: boolean,
  tabCount: number,
  pendingLargeOpen: boolean,
  pendingLongLineOpen: boolean,
  openFailed: boolean,
): boolean {
  return (
    hasInitialPath &&
    tabCount === 0 &&
    !pendingLargeOpen &&
    !pendingLongLineOpen &&
    !openFailed
  );
}
/** Open `items` one after another. Before each one `settled` is awaited, so a
 *  confirm or message an earlier item left up is answered first. `left`
 *  reports how many items have not started: it is `items.length - k` while
 *  item k waits and `items.length - k - 1` while it opens, and ends at 0 even
 *  when `open` throws. `open` handles its own failures. */
export async function drainQueued<T>(
  items: T[],
  open: (item: T) => Promise<void>,
  settled: () => Promise<void>,
  left: (n: number) => void,
): Promise<void> {
  left(items.length);
  try {
    for (const [k, item] of items.entries()) {
      await settled();
      left(items.length - k - 1);
      await open(item);
    }
  } finally {
    left(0);
  }
}
/** Tasks that run one at a time, in the order they were given. A task that
 *  fails is logged and the ones after it still run. */
export class OpenChain {
  #tail: Promise<void> = Promise.resolve();
  #count = 0;
  readonly #settled: () => Promise<void>;
  readonly #waiting: (n: number) => void;
  /** `settled` resolves once the confirm or message an earlier open left up is
   *  answered. `waiting` reports how many `open` tasks have not started. */
  constructor(settled: () => Promise<void>, waiting: (n: number) => void) {
    this.#settled = settled;
    this.#waiting = waiting;
  }
  /** Append `task` as it is. */
  run(task: () => Promise<void>): Promise<void> {
    const step = this.#tail.then(async () => {
      try {
        await task();
      } catch (err) {
        console.error('an open task failed', err);
      }
    });
    this.#tail = step;
    return step;
  }
  /** Append `task`, which starts once `settled` resolves. */
  open(task: () => Promise<void>): Promise<void> {
    this.#count += 1;
    this.#waiting(this.#count);
    return this.run(async () => {
      await this.#settled();
      this.#count -= 1;
      this.#waiting(this.#count);
      await task();
    });
  }
  /** Resolves once every task appended so far, and every one appended while it
   *  waits, has finished. */
  async idle(): Promise<void> {
    let tail: Promise<void>;
    do {
      tail = this.#tail;
      await tail;
    } while (tail !== this.#tail);
  }
}
/** Whether a ready window that a routed open left should collapse: it has no
 *  tab, nothing is on its way in, queued or waiting, and no confirm, failed-open
 *  report or unreadable-restore report is up. */
export function routedOpenLeftEmpty(window: {
  tabCount: number;
  incoming: number;
  queuedLeft: number;
  opensWaiting: number;
  pendingLargeOpen: object | null;
  pendingLongLineOpen: object | null;
  openFailed: string | null;
  restoreUnreadable: readonly string[];
}): boolean {
  return (
    window.tabCount === 0 &&
    window.incoming === 0 &&
    window.queuedLeft === 0 &&
    window.opensWaiting === 0 &&
    window.pendingLargeOpen === null &&
    window.pendingLongLineOpen === null &&
    window.openFailed === null &&
    window.restoreUnreadable.length === 0
  );
}
/** Whether a window that was opened empty for picked files ended with nothing
 *  to show: files were queued for it, nothing else was, it has no initial path
 *  and no tab, and no confirm or failed-open report is up. */
export function pickedWindowEmpty(
  queuedPaths: number,
  queuedOther: number,
  hasInitialPath: boolean,
  tabCount: number,
  pendingLargeOpen: boolean,
  pendingLongLineOpen: boolean,
  openFailed: boolean,
): boolean {
  return (
    queuedPaths > 0 &&
    queuedOther === 0 &&
    !hasInitialPath &&
    tabCount === 0 &&
    !pendingLargeOpen &&
    !pendingLongLineOpen &&
    !openFailed
  );
}
/** The workspace list's label for a document tab, in the UI language. A record
 *  of a range tab an earlier version stored (its file lives in `range_source`)
 *  reads "{name} (lines X–Y)" until it is restored; a record without the stored
 *  end line shows the source name alone. A tab with no path is the translated
 *  "Untitled". */
export function docLabel(note: NoteSnapshot): string {
  if (note.range_source !== null) {
    if (note.range_start_line !== null && note.range_end_line !== null) {
      return rangeLabel(
        note.range_source,
        note.range_start_line,
        note.range_end_line,
      );
    }
    return sourceBaseName(note.range_source);
  }
  if (note.file_path === null || note.file_path === '') {
    return t('doc.untitled');
  }
  return note.file_path.split(/[/\\]/).pop() || t('doc.untitled');
}

/** Group document-kind notes into their windows (by window_group, falling back
 *  to the note id). Groups keep first-appearance order; rows sort by tab order.
 *  Stickies and other non-document notes are ignored. `label` names each row. */
export function groupOpenDocuments(
  notes: NoteSnapshot[],
  label: (note: NoteSnapshot) => string,
): DocGroup[] {
  const order: string[] = [];
  const byGroup = new Map<string, { note: NoteSnapshot; row: DocRow }[]>();
  for (const note of notes) {
    if (note.kind !== 'document') {
      continue;
    }
    const group = note.window_group ?? note.id;
    let rows = byGroup.get(group);
    if (rows === undefined) {
      rows = [];
      byGroup.set(group, rows);
      order.push(group);
    }
    rows.push({
      note,
      row: {
        id: note.id,
        group,
        tabIndex: note.tab_index,
        name: label(note),
        dirty: note.dirty,
        filePath: note.file_path,
      },
    });
  }
  return order.map((group) => ({
    group,
    rows: byGroup
      .get(group)!
      .sort((a, b) => compareTabOrder(a.note, b.note))
      .map((entry) => entry.row),
  }));
}

/** The `tab` URL parameter a restored document window was opened with, as a
 *  stored `tab_index`. Null when absent or not an integer — the window then
 *  activates its first tab. Written against the raw string, not a pre-parsed
 *  number: `Number(null)` is 0, which would silently pin every ordinary restore
 *  to tab 0 rather than leaving the choice open. */
export function parseInitialTab(raw: string | null): number | null {
  if (raw === null) {
    return null;
  }
  const value = Number(raw);
  return Number.isInteger(value) ? value : null;
}

/** Array position of the tab carrying `initialTab` among a group's restored
 *  tabs, given their stored `tab_index` values in restore order. Closes and
 *  reorders make position and `tab_index` diverge, so the two are never used
 *  interchangeably. Falls back to the first tab when there is no request or the
 *  requested index is no longer in the group. */
export function resolveTabPosition(
  storedIndices: number[],
  initialTab: number | null,
): number {
  if (initialTab === null) {
    return 0;
  }
  const at = storedIndices.indexOf(initialTab);
  return at === -1 ? 0 : at;
}
