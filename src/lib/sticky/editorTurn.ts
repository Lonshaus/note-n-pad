// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// Giving the editor of a sticky note the focus without moving the note.

import { isModalOpen, whenNoModal } from '../ConfirmModal.svelte';
import { focusEditorIfIdle } from '../util/editorFocus';
import { returnsFocus } from './toolState';

interface Turned {
  scrollDOM: { scrollTop: number; scrollLeft: number };
  focus: () => void;
}
/** WebKit scrolls to the selection as the editor gets the focus, `preventScroll`
 *  or not, so the note is put back where it was. */
export function keepingScroll(
  scroller: { scrollTop: number; scrollLeft: number },
  focus: () => void,
): void {
  const { scrollTop, scrollLeft } = scroller;
  focus();
  scroller.scrollTop = scrollTop;
  scroller.scrollLeft = scrollLeft;
}
/** After a dialog: nothing else has taken the focus, and the window has it. */
export function takeUnheldFocus(view: Turned): void {
  if (document.hasFocus() && returnsFocus(document.activeElement, undefined)) {
    keepingScroll(view.scrollDOM, () => focusEditorIfIdle(view, isModalOpen()));
  }
}
/** What the sticky window does as it gets the focus. A dialog over the note may
 *  have nothing to return the focus to, so that is looked at once it closes. */
export function windowFocused(view: Turned, modalOpen: boolean): void {
  keepingScroll(view.scrollDOM, () => focusEditorIfIdle(view, modalOpen));
  if (isModalOpen()) {
    whenNoModal(() => takeUnheldFocus(view));
  }
}
