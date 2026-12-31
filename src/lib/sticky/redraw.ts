// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// What the drawing of list markers needs around a redraw: the caret set again
// after it, and an update once a composition is over.

import { EditorView } from '@codemirror/view';
import { composedWaits } from './composedText';
/** Sets the DOM selection to the caret anew. After a redraw a browser can go on
 *  from another place than it reports. The place is the same, so CodeMirror
 *  reads no change. */
export function renewCaret(view: EditorView): void {
  const { main } = view.state.selection;
  if (
    view.compositionStarted ||
    view.root.activeElement !== view.contentDOM ||
    !main.empty
  ) {
    return;
  }
  const { node, offset } = view.domAtPos(main.head, -1);
  view.contentDOM.ownerDocument.getSelection()?.collapse(node, offset);
}
/** CodeMirror's own update after a composition has no transaction and does not
 *  reach the plugins. */
export const compositionRedraw = {
  compositionend(_event: Event, view: EditorView): void {
    // By then CodeMirror has read what the composition left.
    setTimeout(() => {
      // The next one brings the redraw with its own end, and a waiting one with
      // the writing of its rest.
      if (!view.compositionStarted && !composedWaits(view)) {
        view.dispatch({});
      }
    }, 0);
  },
};
export const redrawAfterComposition =
  EditorView.domEventObservers(compositionRedraw);
