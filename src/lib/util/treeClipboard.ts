// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import { eventKeyName, isComposingKey, type KeyLike } from './accelerator';
import type { VisibleRow } from './projectTree';
import { isInside, renamePath } from './treeCache';
import { dragItems, type DragItem, type DropOp } from './treeMove';

export type ClipOp = 'copy' | 'cut';
/** What Cut or Copy took in the tree, waiting for Paste. */
export interface TreeClip {
  op: ClipOp;
  items: DragItem[];
}

/** The rows Cut and Copy act on: the rows a drag of `row` would take. */
export function clipRows(
  row: VisibleRow,
  rows: readonly VisibleRow[],
  selected: ReadonlySet<string>,
  caseInsensitive: boolean,
): VisibleRow[] {
  return dragItems(row.path, rows, selected, caseInsensitive);
}
/** The clipboard command a key press stands for: Cmd+C / X / V on macOS,
 *  Ctrl+C / X / V elsewhere, with no other modifier. Null for any other key
 *  and while an IME composes. */
export function clipKey(
  e: KeyLike,
  os: string | null,
): ClipOp | 'paste' | null {
  if (isComposingKey(e)) {
    return null;
  }
  const mac = os === 'macos';
  const only = mac ? e.metaKey && !e.ctrlKey : e.ctrlKey && !e.metaKey;
  if (!only || e.altKey || e.shiftKey) {
    return null;
  }
  switch (eventKeyName(e)) {
    case 'C':
      return 'copy';
    case 'X':
      return 'cut';
    case 'V':
      return 'paste';
    default:
      return null;
  }
}
/** The rows the clipboard keys copy or cut: what the menu takes for a row
 *  inside the selection, starting from the first selected row that is neither
 *  a project root nor an error row. */
export function selectionRows(
  rows: readonly VisibleRow[],
  selected: ReadonlySet<string>,
  caseInsensitive: boolean,
): VisibleRow[] {
  const first = rows.find((r) => selected.has(r.path) && !r.root && !r.isError);
  return first === undefined
    ? []
    : dragItems(first.path, rows, selected, caseInsensitive);
}
/** The text Copy Path writes: the selection when `row` is part of it, else
 *  `row` alone, one path per line. Unlike Cut and Copy, a project root counts. */
export function pathText(
  row: VisibleRow,
  rows: readonly VisibleRow[],
  selected: ReadonlySet<string>,
): string {
  const picked = selected.has(row.path)
    ? rows.filter((r) => !r.isError && selected.has(r.path))
    : [row];
  return picked.map((r) => r.path).join('\n');
}
/** The drop operation a paste runs. */
export function dropOpOf(op: ClipOp): DropOp {
  return op === 'cut' ? 'move' : 'copy';
}
/** The clip left once the paste of `pasted` is over. A clip set since then is
 *  not touched; a cut that moved something is spent; a copy, or a cut that
 *  moved nothing, can be pasted again. */
export function afterPaste(
  current: TreeClip | null,
  pasted: TreeClip,
  done: readonly unknown[],
): TreeClip | null {
  if (current !== pasted) {
    return current;
  }
  return pasted.op === 'cut' && done.length > 0 ? null : pasted;
}
/** `clip` with the folder `from` renamed to `to` in its item paths. Returns the
 *  same object when no item is inside `from`. */
export function clipRenamed(
  clip: TreeClip | null,
  from: string,
  to: string,
  caseInsensitive: boolean,
): TreeClip | null {
  if (clip === null) {
    return null;
  }
  if (!clip.items.some((i) => isInside(i.path, from, caseInsensitive))) {
    return clip;
  }
  return {
    op: clip.op,
    items: clip.items.map((i) => ({
      ...i,
      path: renamePath(i.path, from, to, caseInsensitive),
    })),
  };
}
/** `clip` without the items inside `dir`; null when none is left. Returns the
 *  same object when no item is inside `dir`. */
export function clipWithout(
  clip: TreeClip | null,
  dir: string,
  caseInsensitive: boolean,
): TreeClip | null {
  if (clip === null) {
    return null;
  }
  const kept = clip.items.filter(
    (i) => !isInside(i.path, dir, caseInsensitive),
  );
  if (kept.length === clip.items.length) {
    return clip;
  }
  return kept.length === 0 ? null : { op: clip.op, items: kept };
}
/** Whether `path` is one of the items of a cut. */
export function isCut(
  clip: TreeClip | null,
  path: string,
  caseInsensitive: boolean,
): boolean {
  if (clip === null || clip.op !== 'cut') {
    return false;
  }
  const folded = caseInsensitive ? path.toLowerCase() : path;
  return clip.items.some(
    (i) => (caseInsensitive ? i.path.toLowerCase() : i.path) === folded,
  );
}
/** `path` with the folder `from` renamed to `to`; null stays null. */
export function pathRenamed(
  path: string | null,
  from: string,
  to: string,
  caseInsensitive: boolean,
): string | null {
  return path === null ? null : renamePath(path, from, to, caseInsensitive);
}
/** `path`, or null when it lies inside `dir`; null stays null. */
export function pathGone(
  path: string | null,
  dir: string,
  caseInsensitive: boolean,
): string | null {
  return path === null || isInside(path, dir, caseInsensitive) ? null : path;
}
