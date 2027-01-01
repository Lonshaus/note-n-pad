// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// Whether the floating toolbar shows.

export interface ToolConditions {
  full: boolean;
  selected: boolean;
  mouseDown: boolean;
  composing: boolean;
  /** A paste holds the note. */
  locked: boolean;
  dialog: boolean;
  /** Put away until the selection changes. */
  dismissed: boolean;
  /** The moving end of the selection is scrolled into view. */
  inSight: boolean;
}

export function toolShows(c: ToolConditions): boolean {
  return (
    c.full &&
    c.selected &&
    c.inSight &&
    !c.mouseDown &&
    !c.composing &&
    !c.locked &&
    !c.dialog &&
    !c.dismissed
  );
}
export type ToolList = 'font' | 'size';
/** A press on a list's button, a choice in a list, a button's command, Escape,
 *  or the toolbar going away. */
export type ListAction = ToolList | 'choice' | 'command' | 'escape' | 'hide';
/** The list open after `action`, and whether it puts the toolbar away. */
export function afterAction(
  open: ToolList | null,
  action: ListAction,
): { open: ToolList | null; dismisses: boolean } {
  if (action === 'font' || action === 'size') {
    return { open: open === action ? null : action, dismisses: false };
  }
  return { open: null, dismisses: action === 'escape' && open === null };
}
/** Whether the editor gets the focus back: only from the toolbar or from
 *  nowhere, never from anything else in the window. */
export function returnsFocus(
  active: Element | null,
  root: { contains: (node: Node) => boolean } | undefined,
): boolean {
  return (
    active === null ||
    active.tagName === 'BODY' ||
    root?.contains(active) === true
  );
}
/** Whether a focus that arrives in the toolbar goes on to the editor. A press on
 *  a scrollbar leaves it there; only a button, reached by keyboard, keeps it. */
export function passesFocusOn(target: { tagName: string }): boolean {
  return target.tagName !== 'BUTTON';
}
/** Whether the toolbar, going away by itself, would take the focus with it. Not
 *  from nowhere, where a press outside leaves it, and not in a window without
 *  the focus, which hands it to the editor when it has it again. */
export function holdsFocus(
  active: Element | null,
  root: { contains: (node: Node) => boolean } | undefined,
  windowFocused: boolean,
): boolean {
  return windowFocused && active !== null && root?.contains(active) === true;
}
/** Where the focus goes after a command of a button or a choice in a list, by
 *  whether the toolbar had it. A choice takes the focused entry away. */
export function focusAfter(
  action: 'choice' | 'command',
  onTool: boolean,
): 'editor' | 'stay' | 'listButton' {
  if (!onTool) {
    return 'editor';
  }
  return action === 'command' ? 'stay' : 'listButton';
}
/** Whether any of the caret is in the part of the text that shows. */
export function inSight(
  caret: { top: number; bottom: number } | null,
  scroller: { top: number; bottom: number },
): boolean {
  return (
    caret !== null && caret.bottom > scroller.top && caret.top < scroller.bottom
  );
}
/** Whether a press on the toolbar is held back, so the editor keeps the focus.
 *  A press that reaches an open list itself is on its scrollbar. */
export function holdsPress(target: {
  classList: { contains: (name: string) => boolean };
}): boolean {
  return !target.classList.contains('list');
}
