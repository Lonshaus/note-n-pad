// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// Which menu actions a window takes while its tab is on its way to another
// window, or while a dialog is open over it: nothing that would change what is
// behind.

import { splitMenuAction } from './menuBar';
/** The commands that act on the active tab and are refused while it is on its
 *  way. Copy, Select All, the find actions, New Tab, Open, Show in Finder, Copy
 *  Path and Close Tab, Close Window and Quit work as they always do. */
const REFUSED_WHILE_TRANSFERRING: readonly string[] = [
  'save',
  'save-as',
  'set-encoding',
  'set-line-ending',
  'set-language',
  'undo',
  'redo',
  'cut',
  'paste',
];
/** The commands refused while a dialog is open: those that change the document
 *  behind it or take the focus there. */
const REFUSED_BEHIND_DIALOG: readonly string[] = [
  ...REFUSED_WHILE_TRANSFERRING,
  'select-all',
  'find',
  'find-replace',
  'find-next',
  'find-prev',
  'goto-line',
];
/** Whether the menu action `action` (with its `:argument`, if any) may run. */
export function menuActionAllowed(
  action: string,
  state: { transferring: boolean; dialog: boolean },
): boolean {
  if (!state.transferring && !state.dialog) {
    return true;
  }
  const command = splitMenuAction(action)?.command ?? action;
  if (state.transferring && REFUSED_WHILE_TRANSFERRING.includes(command)) {
    return false;
  }
  return !(state.dialog && REFUSED_BEHIND_DIALOG.includes(command));
}
