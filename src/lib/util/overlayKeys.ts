// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import { isNativeUndoField, type FieldLike } from './menuBar';
import { eventKeyNames, type KeyLike } from './replayKeys';
/** What a keydown means to a view drawn over the source editor (table, JSON,
 *  XML, Markdown), where the editor itself takes no keys. */
export type OverlayKeyAction = 'undo' | 'redo' | 'select-all';
/** The undo, redo or select-all key on `os`, or null for any other key. The key
 *  is read by the names CodeMirror looks it up under, so it holds on layouts
 *  that type no Latin letter and with Caps Lock. Undo is Ctrl/Cmd+Z and redo
 *  adds Shift; Windows and Linux also redo with Ctrl+Y alone (CodeMirror's
 *  `Mod-y`, and the key muda's menu Redo sends). Select all is Cmd+A on macOS
 *  and Ctrl+A elsewhere, without Shift. No other modifier is allowed. */
export function overlayKeyAction(
  e: KeyLike,
  os: string,
): OverlayKeyAction | null {
  const names = eventKeyNames(e, os).map((name) => name.toLowerCase());
  if (names.includes('ctrl-z') || names.includes('meta-z')) {
    return e.shiftKey ? 'redo' : 'undo';
  }
  if (e.shiftKey) {
    return null;
  }
  if (os !== 'macos' && names.includes('ctrl-y')) {
    return 'redo';
  }
  return names.includes(os === 'macos' ? 'meta-a' : 'ctrl-a')
    ? 'select-all'
    : null;
}
/** The undo or redo key that nothing handles on Windows: pressed with the focus
 *  outside an editor and a text field, where the platform menu sends the key
 *  and the browser has nothing of its own to undo. Null elsewhere, where the
 *  menu delivers these actions. */
export function strayHistoryKey(
  e: KeyLike,
  os: string,
  active: FieldLike | null,
): 'undo' | 'redo' | null {
  if (os !== 'windows') {
    return null;
  }
  const action = overlayKeyAction(e, os);
  if (action !== 'undo' && action !== 'redo') {
    return null;
  }
  if (isNativeUndoField(active) || active?.closest('.cm-content') != null) {
    return null;
  }
  return action;
}
