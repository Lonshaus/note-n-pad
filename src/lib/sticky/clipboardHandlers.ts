// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// The clipboard handlers of a sticky note's editor, and their use for an event
// that is not sent to it.

import { Facet } from '@codemirror/state';
import type { EditorView } from '@codemirror/view';
import { copyPlain } from './clip';

type ClipboardHandler = (event: ClipboardEvent, view: EditorView) => boolean;
export type ClipboardHandlers = Record<
  'paste' | 'copy' | 'cut',
  ClipboardHandler
>;
/** The editor's own handlers, offered to what is drawn beside it. */
export const clipboardHandlers = Facet.define<
  ClipboardHandlers,
  ClipboardHandlers | undefined
>({
  combine: (values) => values[0],
});
/** Does for `event` what the editor would have, had it heard it. */
export function handOver(event: ClipboardEvent, view: EditorView): void {
  const handlers = view.state.facet(clipboardHandlers);
  const kind = event.type as keyof ClipboardHandlers;
  const done = handlers?.[kind](event, view) === true;
  // Where the sticky's copy or cut declines, CodeMirror's own does the work,
  // and that one does not hear this event.
  if (!done && kind !== 'paste') {
    copyPlain(view, event);
  }
}
