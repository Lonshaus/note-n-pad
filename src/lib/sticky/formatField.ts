// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// The format of a sticky note as editor state: it follows the text, takes part
// in undo and redo, and draws itself.

import {
  ChangeSet,
  Facet,
  RangeSetBuilder,
  StateEffect,
  StateField,
  type EditorState,
  type Extension,
  type TransactionSpec,
} from '@codemirror/state';
import { Decoration, EditorView, type DecorationSet } from '@codemirror/view';
import { invertedEffects, isolateHistory } from '@codemirror/commands';
import {
  applyToSelection,
  defaultFormat,
  mapRuns,
  noteStyle,
  runStyle,
  sameFormat,
  type FormatAttrs,
  type StickyFormat,
} from './format';
/** Whether the full version's parts of the sticky editor are on. */
export const fullFeatures = Facet.define<boolean, boolean>({
  combine: (values) => values.some(Boolean),
});
/** Replaces the whole format. The last one of a transaction counts. */
export const setFormat = StateEffect.define<StickyFormat>({
  map: (value, changes) =>
    // An empty set may be shorter than the runs, so no position is asked of it.
    changes.empty ? value : { ...value, runs: mapRuns(value.runs, changes) },
});
/** What the history holds: the format from before a change. History maps it
 *  with a `ChangeSet` only to join it to an older step, and there the older
 *  step's own format is the one undo ends on, so one with runs is let go. Were
 *  each kept, every typed character would keep a list of them. */
export const restoreFormat = StateEffect.define<StickyFormat>({
  map: (value, changes) => {
    if (changes instanceof ChangeSet && value.runs.length > 0) {
      return undefined;
    }
    return changes.empty
      ? value
      : { ...value, runs: mapRuns(value.runs, changes) };
  },
});

export const formatField = StateField.define<StickyFormat>({
  create: defaultFormat,
  update(value, tr) {
    let next = value;
    if (tr.docChanged && value.runs.length > 0) {
      next = { ...value, runs: mapRuns(value.runs, tr.changes) };
    }
    for (const effect of tr.effects) {
      if (effect.is(setFormat) || effect.is(restoreFormat)) {
        next = effect.value;
      }
    }
    return next;
  },
});
/** Undo and redo put back a format change and the format of deleted text. */
export const formatHistory = invertedEffects.of((tr) => {
  const before = tr.startState.field(formatField);
  // Nothing to put back: an entry here would be a redo step that does nothing.
  if (!tr.docChanged && sameFormat(before, tr.state.field(formatField))) {
    return [];
  }
  return tr.effects.some((e) => e.is(setFormat) || e.is(restoreFormat)) ||
    (tr.docChanged && before.runs.length > 0)
    ? [restoreFormat.of(before)]
    : [];
});

export function runDecorations(format: StickyFormat): DecorationSet {
  const builder = new RangeSetBuilder<Decoration>();
  for (const run of format.runs) {
    builder.add(
      run.from,
      run.to,
      Decoration.mark({ attributes: { style: runStyle(run) } }),
    );
  }
  return builder.finish();
}
function noteAttributes(state: EditorState): Record<string, string> {
  const style = noteStyle(state.field(formatField));
  return style === '' ? {} : { style };
}

/** The note's own values. The runs are drawn by the list marks, which give
 *  some characters another format than the stored one. */
export const formatDrawing: Extension = EditorView.contentAttributes.compute(
  [formatField],
  noteAttributes,
);
/** Attributes set on the selection, as one undo step; null when nothing would
 *  change. */
export function formatCommand(
  state: EditorState,
  attr: FormatAttrs,
): TransactionSpec | null {
  if (state.readOnly) {
    return null;
  }
  const before = state.field(formatField);
  const next = applyToSelection(
    before,
    state.selection.ranges,
    attr,
    state.doc.length,
  );
  if (sameFormat(before, next)) {
    return null;
  }
  return {
    effects: setFormat.of(next),
    annotations: isolateHistory.of('full'),
    // The toolbar hides when the selection's moving end is out of sight.
    scrollIntoView: true,
    userEvent: 'input.format',
  };
}
