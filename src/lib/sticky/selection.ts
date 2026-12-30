// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// CodeMirror maps a range's start forward and its end back, so a change that
// replaces a whole range leaves it backwards, and the next edit of it throws.
// These keep every range the right way round.

import {
  EditorSelection,
  Transaction,
  type ChangeDesc,
} from '@codemirror/state';
import { EditorView } from '@codemirror/view';

export function isUpright(selection: EditorSelection): boolean {
  return selection.ranges.every((range) => range.from <= range.to);
}
/** The selection with any backwards range turned round. */
export function upright(selection: EditorSelection): EditorSelection {
  return isUpright(selection)
    ? selection
    : EditorSelection.create(
        selection.ranges.map((range) =>
          range.from <= range.to
            ? range
            : EditorSelection.range(range.to, range.from),
        ),
        selection.mainIndex,
      );
}
/** The selection after `changes`. `assoc` is the side a caret stays on. */
export function mapSelection(
  selection: EditorSelection,
  changes: ChangeDesc,
  assoc: 1 | -1 = -1,
): EditorSelection {
  return EditorSelection.create(
    selection.ranges.map((range) => {
      if (range.empty) {
        return range.map(changes, assoc);
      }
      const start = changes.mapPos(range.from, 1);
      const end = changes.mapPos(range.to, -1);
      const from = Math.min(start, end);
      const to = Math.max(start, end);
      return range.anchor <= range.head
        ? EditorSelection.range(from, to)
        : EditorSelection.range(to, from);
    }),
    selection.mainIndex,
  );
}
/** History maps a selection through its own changes, so undo and redo, which
 *  pass no filter, can leave a range backwards. It is turned round at once. */
export const keepUpright = EditorView.updateListener.of((update) => {
  if (!isUpright(update.state.selection)) {
    update.view.dispatch({
      selection: upright(update.state.selection),
      annotations: Transaction.addToHistory.of(false),
    });
  }
});
