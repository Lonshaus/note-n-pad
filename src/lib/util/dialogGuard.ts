// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// Which events a window refuses while a dialog is open over it: the ones that
// would change the document behind it or take the focus there.

import { overlayKeyAction } from './overlayKeys';
import { historyInput, type KeyLike } from './replayKeys';
/** The parts of an event that are read; a key event carries the key fields. */
export type GuardedEvent = {
  type: string;
  inputType?: string;
} & Partial<KeyLike>;
/** Whether the event `e` on `os` must not reach the page behind a dialog: an
 *  undo, redo or Select All key, the browser's own undo and redo, Cut and
 *  Paste. Input that ends a composition is not among them. */
export function refusedBehindDialog(e: GuardedEvent, os: string): boolean {
  switch (e.type) {
    case 'keydown':
      return overlayKeyAction(e as KeyLike, os) !== null;
    case 'beforeinput':
      return historyInput(e.inputType ?? '') !== null;
    case 'cut':
    case 'paste':
      return true;
    default:
      return false;
  }
}
