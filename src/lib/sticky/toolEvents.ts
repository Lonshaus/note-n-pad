// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// What the floating toolbar listens to.

import { popupClosesOnEscape } from '../util/popupEscape';
import { afterAction, type ToolList } from './toolState';

export interface ToolParts {
  document: EventTarget;
  window: EventTarget;
  scroller: EventTarget;
  inTool: (target: EventTarget | null) => boolean;
  inEditor: (target: EventTarget | null) => boolean;
  /** Whether the editor's own handlers hear an event sent to `target`. */
  inContent: (target: EventTarget | null) => boolean;
  /** What has the focus. */
  focused: () => EventTarget | null;
}
export interface ToolActions {
  schedule: () => void;
  refresh: () => void;
  /** Gives the editor the focus the toolbar has. */
  giveBackFocus: () => void;
  /** Does for a paste, copy or cut what the editor would have. */
  clipboard: (event: ClipboardEvent) => void;
  /** Whether the toolbar is to be put away. */
  escape: (event: KeyboardEvent) => boolean;
}
export interface EscapeParts {
  shown: boolean;
  dialog: boolean;
  open: ToolList | null;
  setOpen: (open: ToolList | null) => void;
  giveBackFocus: () => void;
}
/** Escape on the toolbar: an open list first, then the toolbar itself, for which
 *  it returns true. */
export function escapeTool(event: KeyboardEvent, parts: EscapeParts): boolean {
  if (!parts.shown || !popupClosesOnEscape(event, parts.dialog)) {
    return false;
  }
  // Ahead of the editor, whose own Escape would drop the selection.
  event.preventDefault();
  event.stopPropagation();
  const next = afterAction(parts.open, 'escape');
  parts.setOpen(next.open);
  // While the toolbar is still there to be asked about the focus.
  parts.giveBackFocus();
  return next.dismisses;
}

export function watchTool(parts: ToolParts, actions: ToolActions) {
  let mouseDown = false;
  let dismissed = false;
  // Whether the key that is down was first pressed in the toolbar.
  let fromTool = false;
  const press = (event: Event): void => {
    if (parts.inTool(event.target)) {
      return;
    }
    mouseDown =
      (event as PointerEvent).button === 0 && parts.inEditor(event.target);
    dismissed = true;
    actions.schedule();
  };
  const release = (): void => {
    mouseDown = false;
    actions.schedule();
  };
  const blur = (): void => {
    mouseDown = false;
    dismissed = true;
    actions.schedule();
  };
  const keydown = (event: Event): void => {
    if (!(event as KeyboardEvent).repeat) {
      fromTool = parts.inTool(event.target);
    } else if (fromTool && parts.inEditor(event.target)) {
      // The key moved the focus while down; its repeats are not for the text.
      event.preventDefault();
      event.stopPropagation();
      return;
    }
    if (actions.escape(event as KeyboardEvent)) {
      dismissed = true;
      actions.refresh();
    }
  };
  // A paste, copy or cut with the toolbar focused.
  const clipboard = (event: Event): void => {
    if (!parts.inTool(parts.focused())) {
      return;
    }
    // A paste asks for the editor's focus sooner than the next frame gives it
    // back.
    if (event.type === 'paste') {
      actions.giveBackFocus();
    }
    // Sent to a button, the event never reaches the editor's handlers: the
    // browser would paste into the note by itself, and copy or cut nothing.
    if (!parts.inContent(event.target)) {
      event.preventDefault();
      event.stopPropagation();
      actions.clipboard(event as ClipboardEvent);
    }
    // So does a cut, whose next key would be lost. A copy leaves the focus.
    if (event.type === 'cut') {
      actions.giveBackFocus();
    }
  };
  const schedule = (): void => actions.schedule();
  const listeners: [EventTarget, string, (event: Event) => void, boolean][] = [
    [parts.document, 'pointerdown', press, true],
    [parts.document, 'keydown', keydown, true],
    [parts.document, 'paste', clipboard, true],
    [parts.document, 'copy', clipboard, true],
    [parts.document, 'cut', clipboard, true],
    [parts.document, 'pointerup', release, true],
    [parts.document, 'pointercancel', release, true],
    [parts.document, 'dragend', release, true],
    [parts.document, 'compositionstart', schedule, true],
    [parts.document, 'compositionend', schedule, true],
    [parts.document, 'focusin', schedule, true],
    [parts.document, 'focusout', schedule, true],
    [parts.scroller, 'scroll', schedule, true],
    [parts.window, 'blur', blur, false],
  ];
  // As objects: Node's `removeEventListener`, which the tests run, takes no
  // boolean.
  for (const [target, type, listener, capture] of listeners) {
    target.addEventListener(type, listener, { capture });
  }
  return {
    state: () => ({ mouseDown, dismissed }),
    /** A new selection brings the toolbar back. */
    selectionChanged: (): void => {
      dismissed = false;
    },
    stop: (): void => {
      for (const [target, type, listener, capture] of listeners) {
        target.removeEventListener(type, listener, { capture });
      }
    },
  };
}
