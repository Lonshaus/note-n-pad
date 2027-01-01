// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// What follows a user's edit of a sticky note, in one transaction with it:
// moved or copied text takes its format along, then numbered lists are
// renumbered. Both are done here so that neither sees the other's changes.
// Undo and redo do not pass through filters.

import {
  ChangeSet,
  EditorState,
  findClusterBreak,
  StateEffect,
  StateField,
  type Extension,
  type Transaction,
  type TransactionSpec,
} from '@codemirror/state';
import { EditorView } from '@codemirror/view';
import {
  CLIP_FORMAT_TYPE,
  parseClipFormat,
  rangeFormat,
  type ClipFormat,
} from './clip';
import {
  mapRuns,
  normalize,
  replaceRuns,
  sameFormat,
  shiftRun,
  sliceRuns,
  type RunSpan,
  type StickyFormat,
} from './format';
import { formatField, fullFeatures, setFormat } from './formatField';
import { renumberChanges } from './renumber';
import { isUpright, mapSelection, upright } from './selection';
/** The range of this note being dragged, or null. */
export const setDrag = StateEffect.define<{
  from: number;
  to: number;
} | null>();
export const dragField = StateField.define<{ from: number; to: number } | null>(
  {
    create: () => null,
    update(value, tr) {
      let next = value;
      if (next !== null && tr.docChanged) {
        const from = tr.changes.mapPos(next.from, 1);
        const to = tr.changes.mapPos(next.to, -1);
        next = from < to ? { from, to } : null;
      }
      // A drop uses the range up; the source may be gone before `dragend`.
      if (tr.isUserEvent('move.drop') || tr.isUserEvent('input.drop')) {
        next = null;
      }
      for (const effect of tr.effects) {
        if (effect.is(setDrag)) {
          next = effect.value;
        }
      }
      return next;
    },
  },
);
/** The format that came with a drop from another note, for the change that the
 *  drop makes. */
export const setDrop = StateEffect.define<ClipFormat | null>();
export const dropField = StateField.define<ClipFormat | null>({
  create: () => null,
  update(value, tr) {
    let next = tr.docChanged ? null : value;
    for (const effect of tr.effects) {
      if (effect.is(setDrop)) {
        next = effect.value;
      }
    }
    return next;
  },
});
/** The text of a drop from another note with its runs: one inserted piece, as
 *  long as the format says. */
function droppedSpan(tr: Transaction): RunSpan | null {
  const clip = tr.startState.field(dropField, false);
  if (clip === undefined || clip === null || !tr.isUserEvent('input.drop')) {
    return null;
  }
  const pieces: { from: number; to: number }[] = [];
  tr.changes.iterChanges((_fromA, _toA, from, to) => {
    if (from < to) {
      pieces.push({ from, to });
    }
  }, true);
  const piece = pieces[0];
  if (
    piece === undefined ||
    pieces.length !== 1 ||
    piece.to - piece.from !== clip.length
  ) {
    return null;
  }
  return { ...piece, runs: clip.runs.map((run) => shiftRun(run, piece.from)) };
}
/** Inserted text whose source is known: `from`..`to` of the old text, now at
 *  `at`, inside the inserted range `insertedFrom`..`insertedTo`. */
interface Carried {
  insertedFrom: number;
  insertedTo: number;
  from: number;
  to: number;
  at: number;
}
interface Piece {
  from: number;
  to: number;
  text: string;
}
/** The blocks of lines a line command acts on, as CodeMirror takes them from
 *  the selection. */
function lineBlocks(state: EditorState): { from: number; to: number }[] {
  const blocks: { from: number; to: number }[] = [];
  let upto = -1;
  for (const range of state.selection.ranges) {
    const first = state.doc.lineAt(range.from);
    let last = state.doc.lineAt(range.to);
    if (!range.empty && range.to === last.from) {
      last = state.doc.lineAt(range.to - 1);
    }
    const previous = blocks[blocks.length - 1];
    if (previous !== undefined && upto >= first.number) {
      previous.to = last.to;
    } else {
      blocks.push({ from: first.from, to: last.to });
    }
    upto = last.number + 1;
  }
  return blocks;
}
/** What a transpose swaps at each caret: `from`..`pos` with `pos`..`to`. */
function swaps(
  state: EditorState,
): { from: number; pos: number; to: number }[] {
  return state.selection.ranges.flatMap((range) => {
    const pos = range.from;
    if (!range.empty || pos === 0 || pos === state.doc.length) {
      return [];
    }
    const line = state.doc.lineAt(pos);
    const from =
      pos === line.from
        ? pos - 1
        : findClusterBreak(line.text, pos - line.from, false) + line.from;
    const to =
      pos === line.to
        ? pos + 1
        : findClusterBreak(line.text, pos - line.from, true) + line.from;
    return [{ from, pos, to }];
  });
}
/** A stretch of the new text that is `from`..`to` of the old. */
function stretch(at: number, from: number, to: number): Carried {
  const end = at + to - from;
  return { insertedFrom: at, insertedTo: end, from, to, at };
}
/** Where each stretch of the text after a transpose came from. Swaps at
 *  neighbouring carets overlap; then the command's own steps are taken again.
 *  Null when they do not give the text the transaction has. */
function transposed(tr: Transaction): Carried[] | null {
  const state = tr.startState;
  const all = swaps(state);
  if (all.every((s, i) => s.from >= (all[i - 1]?.to ?? 0))) {
    return all.flatMap(({ from, pos, to }) => [
      stretch(from, pos, to),
      stretch(from + to - pos, from, pos),
    ]);
  }
  let changes = ChangeSet.empty(state.doc.length);
  const pieces = [{ from: 0, length: state.doc.length }];
  // Splits the piece over `at` and gives the index of the one starting there.
  const cut = (at: number): number => {
    let offset = 0;
    for (let i = 0; i < pieces.length; i += 1) {
      const piece = pieces[i] as { from: number; length: number };
      if (at === offset) {
        return i;
      }
      if (at < offset + piece.length) {
        const head = at - offset;
        pieces.splice(
          i,
          1,
          { from: piece.from, length: head },
          { from: piece.from + head, length: piece.length - head },
        );
        return i + 1;
      }
      offset += piece.length;
    }
    return pieces.length;
  };
  for (const { from, pos, to } of swaps(state)) {
    const insert = state.doc.slice(pos, to).append(state.doc.slice(from, pos));
    const mapped = state.changes({ from, to, insert }).map(changes);
    const edits: { from: number; to: number; insert: boolean }[] = [];
    mapped.iterChanges((a, b, _c, _d, text) => {
      edits.push({ from: a, to: b, insert: text.length > 0 });
    }, true);
    for (const edit of edits.reverse()) {
      const start = cut(edit.from);
      const end = cut(edit.to);
      const swapped = edit.insert
        ? [
            { from: pos, length: to - pos },
            { from, length: pos - from },
          ]
        : [];
      pieces.splice(start, end - start, ...swapped);
    }
    changes = changes.compose(mapped);
  }
  if (!changes.apply(state.doc).eq(tr.newDoc)) {
    return null;
  }
  let at = 0;
  return pieces.map((piece) => {
    const carried = stretch(at, piece.from, piece.from + piece.length);
    at += piece.length;
    return carried;
  });
}

function sources(tr: Transaction): Carried[] {
  const inserted: Piece[] = [];
  const deleted: Piece[] = [];
  tr.changes.iterChanges((fromA, toA, fromB, toB, text) => {
    if (fromA < toA) {
      deleted.push({
        from: fromA,
        to: toA,
        text: tr.startState.sliceDoc(fromA, toA),
      });
    }
    if (fromB < toB) {
      inserted.push({ from: fromB, to: toB, text: text.toString() });
    }
  }, true);
  const out: Carried[] = [];
  const carry = (piece: Piece, from: number, to: number, at: number): void => {
    out.push({
      insertedFrom: piece.from,
      insertedTo: piece.to,
      from,
      to,
      at,
    });
  };
  if (tr.isUserEvent('move.line')) {
    // The neighbour line moves over the block, with one break before or after.
    const line = (piece: Piece): { at: number; text: string } =>
      piece.text.startsWith('\n')
        ? { at: piece.from + 1, text: piece.text.slice(1) }
        : { at: piece.from, text: piece.text.slice(0, -1) };
    // Each block gives one deletion and one insertion, in the same order.
    const olds = deleted.map(line);
    inserted.forEach((piece, i) => {
      const moved = line(piece);
      const old = olds[i];
      if (old?.text === moved.text) {
        carry(piece, old.at, old.at + old.text.length, moved.at);
      }
    });
  } else if (tr.isUserEvent('input.copyline')) {
    // The copy goes to the start of its block with a break after it, or to the
    // end with one before. An empty block is both, and has nothing to carry.
    const blocks = lineBlocks(tr.startState);
    let next = 0;
    tr.changes.iterChanges((fromA, _toA, fromB, toB, text) => {
      while ((blocks[next]?.to ?? Infinity) < fromA) {
        next += 1;
      }
      const block = blocks[next];
      if (block === undefined) {
        return;
      }
      const inserted = text.toString();
      const piece = { from: fromB, to: toB, text: inserted };
      const source = tr.startState.sliceDoc(block.from, block.to);
      if (fromA === block.from && inserted === `${source}\n`) {
        carry(piece, block.from, block.to, fromB);
      } else if (fromA === block.to && inserted === `\n${source}`) {
        carry(piece, block.from, block.to, fromB + 1);
      }
    }, true);
  } else if (tr.isUserEvent('move.character')) {
    out.push(...(transposed(tr) ?? []));
  } else if (tr.isUserEvent('move.drop') || tr.isUserEvent('input.drop')) {
    const drag = tr.startState.field(dragField, false);
    if (drag !== undefined && drag !== null) {
      const dragged = tr.startState.sliceDoc(drag.from, drag.to);
      for (const piece of inserted) {
        if (piece.text === dragged) {
          carry(piece, drag.from, drag.to, piece.from);
        }
      }
    }
  }
  return out;
}
/** The runs after the edit, text with a known source formatted as that, and
 *  dropped text as it was where it came from. */
function carriedRuns(
  tr: Transaction,
  before: StickyFormat,
  carried: readonly Carried[],
  dropped: RunSpan | null,
): StickyFormat {
  const spans = carried
    .map((c): RunSpan => ({
      from: c.insertedFrom,
      to: c.insertedTo,
      runs: sliceRuns(before.runs, c.from, c.to).map((run) =>
        shiftRun(run, c.at - c.from),
      ),
    }))
    .concat(dropped ?? [])
    .sort((a, b) => a.from - b.from);
  return normalize({
    ...before,
    runs: replaceRuns(mapRuns(before.runs, tr.changes), spans),
  });
}
function filterEdit(tr: Transaction): Transaction | TransactionSpec[] {
  if (!tr.docChanged) {
    return tr;
  }
  const before = tr.startState.field(formatField, false);
  if (before === undefined) {
    return tr;
  }
  let pasted: StickyFormat | null = null;
  for (const effect of tr.effects) {
    if (effect.is(setFormat)) {
      pasted = effect.value;
    }
  }
  const renumbers =
    tr.startState.facet(fullFeatures) &&
    !tr.isUserEvent('input.type.compose') &&
    (tr.isUserEvent('input') ||
      tr.isUserEvent('delete') ||
      tr.isUserEvent('move'));
  // Moved and copied text keeps its format and its place in the old lists.
  const carried = renumbers || before.runs.length > 0 ? sources(tr) : [];
  const format = pasted ?? carriedRuns(tr, before, carried, droppedSpan(tr));
  const renumbering = renumbers
    ? renumberChanges(
        tr.startState.doc,
        tr.changes,
        tr.newDoc,
        tr.startState.tabSize,
        carried,
      )
    : [];
  // The selection the edit itself leaves, no range of it backwards.
  const selection = upright(
    tr.selection ?? mapSelection(tr.startState.selection, tr.changes),
  );
  if (renumbering.length === 0) {
    // What the field and CodeMirror would do by themselves needs nothing added.
    const mapped = { ...before, runs: mapRuns(before.runs, tr.changes) };
    const effects =
      pasted !== null || sameFormat(format, mapped)
        ? []
        : [setFormat.of(format)];
    const turned =
      !isUpright(tr.newSelection) || !tr.newSelection.eq(selection);
    return effects.length === 0 && !turned
      ? tr
      : [tr, { effects, ...(turned ? { selection } : {}), sequential: true }];
  }
  const changes = ChangeSet.of(renumbering, tr.newDoc.length);
  return [
    tr,
    {
      changes,
      selection: mapSelection(selection, changes),
      effects: setFormat.of({
        ...format,
        runs: mapRuns(format.runs, changes),
      }),
      sequential: true,
    },
  ];
}
export const editFilter: Extension =
  EditorState.transactionFilter.of(filterEdit);
/** A drag takes its format along to another note. CodeMirror's own handlers
 *  run after these, which therefore return false. */
export const dragHandlers = {
  dragstart(event: DragEvent, view: EditorView): boolean {
    const { from, to } = view.state.selection.main;
    view.dispatch({ effects: setDrag.of(from < to ? { from, to } : null) });
    if (view.state.facet(fullFeatures)) {
      event.dataTransfer?.setData(
        CLIP_FORMAT_TYPE,
        JSON.stringify(rangeFormat(view.state, from, to)),
      );
    }
    return false;
  },
  drop(event: DragEvent, view: EditorView): boolean {
    // A drag of this note is carried by its range.
    const taken =
      view.state.facet(fullFeatures) && view.state.field(dragField) === null;
    const raw = taken
      ? (event.dataTransfer?.getData(CLIP_FORMAT_TYPE) ?? '')
      : '';
    view.dispatch({ effects: setDrop.of(parseClipFormat(raw)) });
    return false;
  },
  dragend(_event: DragEvent, view: EditorView): boolean {
    view.dispatch({ effects: setDrag.of(null) });
    return false;
  },
};
/** Remembers what is being dragged from this editor, and what a drop brings. */
export const dragTracking: Extension = [
  dragField,
  dropField,
  EditorView.domEventHandlers(dragHandlers),
];
