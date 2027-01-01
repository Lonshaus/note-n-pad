// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// Keeps numbered lists counting after an edit. A list is the numbered lines of
// one indent that follow each other; deeper lines between them are allowed.

import type { ChangeSet, Text } from '@codemirror/state';
import { indentWidth, parseMarker, type Marker } from './marker';
/** What renumbering reads of a document. */
export type Lines = Pick<Text, 'lines' | 'line' | 'lineAt'>;
export interface NumberChange {
  from: number;
  to: number;
  insert: string;
}
interface Item {
  line: number;
  from: number;
  width: number;
  marker: Marker;
}
interface List {
  items: Item[];
  /** Each number one more than the last. */
  ordered: boolean;
}

function itemAt(doc: Lines, number: number, tabSize: number): Item | null {
  const line = doc.line(number);
  const marker = parseMarker(line.text);
  return marker?.kind === 'number'
    ? {
        line: number,
        from: line.from,
        width: indentWidth(line.text, tabSize),
        marker,
      }
    : null;
}
/** The items that follow `from` in one direction, nearest first. */
function neighbours(
  doc: Lines,
  from: Item,
  step: 1 | -1,
  tabSize: number,
): Item[] {
  const found: Item[] = [];
  for (let n = from.line + step; n >= 1 && n <= doc.lines; n += step) {
    const { text } = doc.line(n);
    if (text.trim() === '') {
      break;
    }
    const width = indentWidth(text, tabSize);
    if (width > from.width) {
      continue;
    }
    const marker = parseMarker(text);
    if (width < from.width || marker?.kind !== 'number') {
      break;
    }
    found.push({ line: n, from: doc.line(n).from, width, marker });
  }
  return found;
}
/** Reads each list of a document once. */
function reader(doc: Lines, tabSize: number): (item: Item) => List {
  const lists = new Map<number, List>();
  return (item) => {
    const known = lists.get(item.line);
    if (known !== undefined) {
      return known;
    }
    const items = [
      ...neighbours(doc, item, -1, tabSize).reverse(),
      item,
      ...neighbours(doc, item, 1, tabSize),
    ];
    const list: List = {
      items,
      ordered: items.every(
        (it, i) =>
          i === 0 || it.marker.value === (items[i - 1]?.marker.value ?? 0) + 1,
      ),
    };
    for (const it of items) {
      lists.set(it.line, list);
    }
    return list;
  };
}
/** Where the character at a position is on the other side of the edit, or null
 *  when the edit removed it (`side` 'a' maps old to new, 'b' new to old). A
 *  search, so that many changes do not cost a walk each. */
function survivors(
  changes: ChangeSet,
): (side: 'a' | 'b', pos: number) => number | null {
  const gaps: { a: number; b: number; length: number }[] = [];
  changes.iterGaps((a, b, length) => gaps.push({ a, b, length }));
  return (side, pos) => {
    let low = 0;
    let high = gaps.length - 1;
    while (low <= high) {
      const middle = (low + high) >> 1;
      const gap = gaps[middle] as { a: number; b: number; length: number };
      if (pos < gap[side]) {
        high = middle - 1;
      } else if (pos >= gap[side] + gap.length) {
        low = middle + 1;
      } else {
        return pos - gap[side] + gap[side === 'a' ? 'b' : 'a'];
      }
    }
    return null;
  };
}
/** Text of the old document, `from`..`to`, that is at `at` in the new one. */
export interface Moved {
  from: number;
  to: number;
  at: number;
}
/** Where `pos` of one side of some moved text is on the other, or null when no
 *  moved text holds it. */
function follower(
  moved: readonly Moved[],
  side: 'from' | 'at',
): (pos: number) => number | null {
  const sorted = [...moved].sort((a, b) => a[side] - b[side]);
  return (pos) => {
    let low = 0;
    let high = sorted.length - 1;
    while (low <= high) {
      const middle = (low + high) >> 1;
      const piece = sorted[middle] as Moved;
      if (pos < piece[side]) {
        high = middle - 1;
      } else if (pos >= piece[side] + piece.to - piece.from) {
        low = middle + 1;
      } else {
        return pos - piece[side] + piece[side === 'from' ? 'at' : 'from'];
      }
    }
    return null;
  };
}
/** The line ranges of the new text whose lists the edit may have changed: it
 *  added or removed a line break, or changed the indent of an item. */
function windows(
  before: Lines,
  changes: ChangeSet,
  after: Lines,
  tabSize: number,
): [number, number][] {
  const found: [number, number][] = [];
  changes.iterChanges((fromA, toA, fromB, toB, inserted) => {
    const old = before.lineAt(fromA);
    if (inserted.lines === 1 && old.number === before.lineAt(toA).number) {
      const now = after.lineAt(fromB);
      const changed =
        parseMarker(old.text) !== null &&
        parseMarker(now.text) !== null &&
        indentWidth(old.text, tabSize) !== indentWidth(now.text, tabSize);
      if (!changed) {
        return;
      }
    }
    found.push([
      Math.max(1, after.lineAt(fromB).number - 1),
      Math.min(after.lines, after.lineAt(toB).number + 1),
    ]);
  }, true);
  // Widened to the top-level lines around, which hold the deeper lists.
  const indented = (n: number): boolean => {
    const { text } = after.line(n);
    return text.trim() !== '' && indentWidth(text, tabSize) > 0;
  };
  const merged: [number, number][] = [];
  for (let [first, last] of found) {
    const previous = merged[merged.length - 1];
    if (previous !== undefined && last <= previous[1]) {
      continue;
    }
    while (first > 1 && indented(first)) {
      first -= 1;
    }
    while (last < after.lines && indented(last)) {
      last += 1;
    }
    if (previous !== undefined && first <= previous[1] + 1) {
      previous[1] = Math.max(previous[1], last);
    } else {
      merged.push([first, last]);
    }
  }
  return merged;
}
/** The number changes, in the new text, that follow the edit `changes`. A list
 *  is renumbered only if its part from before the edit was in order, and then
 *  starts from its old first number. Lines the edit moved or copied, given as
 *  `moved`, are from before it too. */
export function renumberChanges(
  before: Lines,
  changes: ChangeSet,
  after: Lines,
  tabSize: number,
  moved: readonly Moved[] = [],
): NumberChange[] {
  const across = survivors(changes);
  const cameFrom = follower(moved, 'at');
  const wentTo = follower(moved, 'from');
  const oldList = reader(before, tabSize);
  const newList = reader(after, tabSize);
  const done = new Set<List>();
  const out: NumberChange[] = [];
  /** The old item whose number is now `item`'s, if it was one. */
  const origin = (item: Item): Item | null => {
    const digits = item.from + item.marker.indent;
    const at = cameFrom(digits) ?? across('b', digits);
    if (at === null) {
      return null;
    }
    const line = before.lineAt(at);
    const old = itemAt(before, line.number, tabSize);
    return old !== null && old.from + old.marker.indent === at ? old : null;
  };
  /** Where an old item is now, if its number still is one. */
  const now = (old: Item): Item | null => {
    const digits = old.from + old.marker.indent;
    const at = across('a', digits) ?? wentTo(digits);
    if (at === null) {
      return null;
    }
    const line = after.lineAt(at);
    const item = itemAt(after, line.number, tabSize);
    return item !== null && item.from + item.marker.indent === at ? item : null;
  };
  const renumber = (list: List): void => {
    const members = new Set(list.items.map((it) => it.line));
    const width = list.items[0]?.width ?? 0;
    const all: { old: Item; list: List }[] = [];
    for (const item of list.items) {
      const old = origin(item);
      if (old !== null) {
        all.push({ old, list: oldList(old) });
      }
    }
    if (all.length === 0) {
      return;
    }
    const level = all.filter((c) => c.old.width === width);
    if ((level.length > 0 ? level : all).some((c) => !c.list.ordered)) {
      return;
    }
    const first = level[0];
    let start = list.items[0]?.marker.value ?? 1;
    if (first !== undefined) {
      const items = first.list.items;
      start = items[0]?.marker.value ?? start;
      // The tail of a list that was split keeps counting from where it was.
      const at = items.findIndex((it) => it.line === first.old.line);
      for (let i = at - 1; i >= 0; i -= 1) {
        const earlier = items[i];
        const item = earlier === undefined ? null : now(earlier);
        // One that was moved away below is gone from the list, not a head.
        if (
          item !== null &&
          item.width === width &&
          !members.has(item.line) &&
          item.line < (list.items[0]?.line ?? 0)
        ) {
          start = first.old.marker.value;
          break;
        }
      }
    }
    list.items.forEach((item, i) => {
      const value = start + i;
      if (item.marker.value !== value) {
        const from = item.from + item.marker.indent;
        out.push({
          from,
          to: from + item.marker.digits,
          insert: String(value),
        });
      }
    });
  };
  for (const [first, last] of windows(before, changes, after, tabSize)) {
    for (let n = first; n <= last; n += 1) {
      const item = itemAt(after, n, tabSize);
      if (item === null) {
        continue;
      }
      const list = newList(item);
      if (!done.has(list)) {
        done.add(list);
        renumber(list);
      }
    }
  }
  return out.sort((a, b) => a.from - b.from);
}
