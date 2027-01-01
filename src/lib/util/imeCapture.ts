// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// Composing text with an input method while the caret lies outside the loaded
// window of a large file. The composition runs at the window edge, where
// CodeMirror clamps the caret; its changes are captured, undone when it ends,
// and the committed text is replayed at the real caret.

import {
  ChangeSet,
  type EditorSelection,
  type SelectionRange,
  type Text,
} from '@codemirror/state';
/** The changes a composition made since the capture began, composed into one
 *  change set over the document the capture started from. */
export interface ImeCapture {
  changes: ChangeSet;
}
/** Begin a capture over a document of `docLength` characters. */
export function startCapture(docLength: number): ImeCapture {
  return { changes: ChangeSet.empty(docLength) };
}
/** Fold the changes of one editor update into the capture. They must apply to
 *  the document the capture has reached so far. */
export function accumulate(
  capture: ImeCapture,
  changes: ChangeSet,
): ImeCapture {
  return { changes: capture.changes.compose(changes) };
}
/** The text the composition committed and the changes that put the document back
 *  as it was when the capture began. A composition that was cancelled leaves
 *  nothing to commit and nothing to revert. `startSelection` is the main
 *  selection the composition began on. */
export function finishCapture(
  startDoc: Text,
  startSelection: SelectionRange,
  changes: ChangeSet,
): { committed: string; revert: ChangeSet } {
  return {
    committed: committedText(startDoc, startSelection, changes),
    revert: changes.invert(startDoc),
  };
}
function committedText(
  startDoc: Text,
  { from, to }: SelectionRange,
  changes: ChangeSet,
): string {
  if (changes.empty) {
    return '';
  }
  // What stands in place of the selection, when the rest is as it was. The
  // change set does not tell: a preview equal to the next character can be
  // cancelled by deleting that character instead.
  const end = changes.apply(startDoc);
  const tail = startDoc.length - to;
  if (
    end.length >= from + tail &&
    end.sliceString(0, from) === startDoc.sliceString(0, from) &&
    end.sliceString(end.length - tail) === startDoc.sliceString(to)
  ) {
    return end.sliceString(from, end.length - tail);
  }
  let inserted = '';
  changes.iterChanges((_fromA, _toA, _fromB, _toB, text) => {
    inserted += text.toString();
  });
  return inserted;
}
/** Whether a pointer selection joins the replay queue: the input before it has
 *  not reached the core yet, or a composition is open. */
export function selectQueued(s: {
  pointer: boolean;
  replayPending: boolean;
  capturing: boolean;
}): boolean {
  return s.pointer && (s.replayPending || s.capturing);
}
/** A position in the document a composition has changed, as a position in the
 *  document the capture began from. A position inside the composition goes to
 *  where it began. */
export function toCaptureStart(
  changes: ChangeSet,
  startDoc: Text,
  pos: number,
): number {
  return changes.invert(startDoc).mapPos(pos, -1);
}
/** What a keydown means for the "input method key seen, composition not started"
 *  state: 'mark' sets it, 'clear' ends it, 'keep' leaves it (a composition is
 *  already running). */
export function imeKeyAction(s: {
  ime: boolean;
  wanted: boolean;
  capturing: boolean;
}): 'mark' | 'clear' | 'keep' {
  if (!s.ime) {
    return 'clear';
  }
  if (s.capturing) {
    return 'keep';
  }
  return s.wanted ? 'mark' : 'clear';
}
/** What to do with an edit made while the selection lies outside the window:
 *  'capture' lets it through into the running capture, 'queue' rejects it and
 *  replays its text at the real caret, 'reject' rejects it and leaves it to the
 *  key replay (a composition edit no capture covers is dropped). */
export function outsideInputAction(s: {
  capturing: boolean;
  /** An input method key came and no composition has started. */
  pending: boolean;
  /** A capture ended a moment ago; CodeMirror may still deliver its last text. */
  late: boolean;
  userEvent: string | undefined;
}): 'capture' | 'queue' | 'reject' {
  const e = s.userEvent;
  const isCompose = e !== undefined && e.startsWith('input.type.compose');
  const isType =
    e === 'input.type' || (e !== undefined && e.startsWith('input.type.'));
  // CodeMirror's own composition start deletes a multi-line selection as plain
  // 'input'.
  if (s.capturing && (isType || e === 'input')) {
    return 'capture';
  }
  if (isType && !isCompose) {
    return 'queue';
  }
  if (isCompose && (s.pending || s.late)) {
    return 'queue';
  }
  return 'reject';
}
/** Whether a transaction is the input of a composition a capture covers. */
export function capturedInput(
  capturing: boolean,
  userEvent: string | undefined,
): boolean {
  return (
    capturing &&
    outsideInputAction({
      capturing: true,
      pending: false,
      late: false,
      userEvent,
    }) === 'capture'
  );
}
/** What an editor update means for the window's bookkeeping. While a capture
 *  runs, its changes only accumulate: they are no edit for the core and they
 *  must not move the global selection, which still holds the real caret. */
export function updateActions(s: {
  docChanged: boolean;
  selectionSet: boolean;
  swapping: boolean;
  applyingRemote: boolean;
  capturing: boolean;
}): { accumulate: boolean; edit: boolean; track: boolean } {
  return {
    accumulate: s.capturing && s.docChanged,
    edit: s.docChanged && !s.swapping && !s.applyingRemote && !s.capturing,
    track: (s.docChanged || s.selectionSet) && !s.swapping && !s.capturing,
  };
}
/** Whether a composition that starts now is captured. A queued replay does not
 *  stop it: the next composition of a run starts while the last commit waits for
 *  its swap, and its text joins the queue behind the first. The swap that brings
 *  the window back to the caret does not stop it either: the keys typed while it
 *  runs compose in the old window, and the new one goes in after the commit. Any
 *  other swap running, or a queue being replayed, does stop it, except while
 *  the drain waits with its item still queued. */
export function captureStartAllowed(s: {
  capturing: boolean;
  locked: boolean;
  swapping: boolean;
  /** The swap running is the one that brings the window back to the caret. */
  replaySwap: boolean;
  draining: boolean;
  holds: number;
  /** The replay wants the input: focus is right and the caret is outside. */
  wanted: boolean;
  /** The selection lies outside the window and fits one. */
  outside: boolean;
  /** A Select All waits to run, which takes no new input. */
  selectAllPending: boolean;
  /** The drain waits for a queued selection, a mapping or the core's answer to
   *  a key. A composition that starts then is captured, and its text keeps its
   *  place behind the item waited for. */
  drainWaits: boolean;
}): boolean {
  return (
    !s.selectAllPending &&
    !s.capturing &&
    !s.locked &&
    (!s.draining || s.drainWaits) &&
    s.holds === 0 &&
    s.wanted &&
    (s.replaySwap || (!s.swapping && s.outside) || s.drainWaits)
  );
}
/** What the focus-out timer does when it fires for a capture: 'end' ends it,
 *  'wait' arms the timer again, 'none' stops the timer (the capture is gone, or
 *  the composition ends it with focus back in the editor). */
export function focusOutCaptureAction(s: {
  /** The capture is the one whose focus-out armed the timer. */
  sameCapture: boolean;
  composing: boolean;
  focused: boolean;
  sinceFirstFocusOutMs: number;
  limitMs: number;
}): 'end' | 'wait' | 'none' {
  if (!s.sameCapture) {
    return 'none';
  }
  if (!s.composing) {
    return 'end';
  }
  if (s.focused) {
    return 'none';
  }
  return s.sinceFirstFocusOutMs >= s.limitMs ? 'end' : 'wait';
}
/** Whether a keydown proves an open capture lost its compositionend: a key that
 *  is no input method key and no bare modifier, with focus in the editor. */
export function staleCaptureKey(s: {
  capturing: boolean;
  imeKey: boolean;
  modifier: boolean;
  focused: boolean;
}): boolean {
  return s.capturing && !s.imeKey && !s.modifier && s.focused;
}
/** Why a capture ends. */
export type CaptureEndReason =
  'compositionend' | 'focus-out' | 'stale-key' | 'stale-start' | 'limit';
/** How a capture ends: `keepSelection` keeps the view's selection through the
 *  revert, `synthesizeEnd` sends the compositionend that was lost so CodeMirror
 *  stops composing. */
export function endCaptureMode(reason: CaptureEndReason): {
  keepSelection: boolean;
  synthesizeEnd: boolean;
} {
  switch (reason) {
    case 'stale-key':
    case 'stale-start':
      return { keepSelection: true, synthesizeEnd: true };
    case 'limit':
      return { keepSelection: false, synthesizeEnd: true };
    default:
      return { keepSelection: false, synthesizeEnd: false };
  }
}
/** What a compositionstart does about an open capture: compositions do not
 *  nest, so an open capture lost its end ('end'); otherwise the composition is
 *  judged for a capture of its own ('judge'). */
export function compositionStartAction(s: {
  capturing: boolean;
}): 'end' | 'judge' {
  return s.capturing ? 'end' : 'judge';
}
/** The selection a capture's revert leaves: the view's own selection mapped
 *  through the revert when `keepSelection`, else the selection of the start. */
export function revertSelection(
  current: EditorSelection,
  startSelection: EditorSelection,
  revert: ChangeSet,
  keepSelection: boolean,
): EditorSelection {
  return keepSelection ? current.map(revert) : startSelection;
}
/** Whether a keydown is the input method's own commit key: on macOS WebKit
 *  sends the Enter that commits a composition as the first key event after the
 *  compositionend, with keyCode 229 and no composing flag. It must not reach
 *  CodeMirror, which would insert a newline when its own 100 ms window passed. */
export function imeCommitKey(s: {
  mac: boolean;
  key: string;
  keyCode: number;
  composing: boolean;
  afterCompositionEnd: boolean;
  inEditor: boolean;
}): boolean {
  return (
    s.mac &&
    s.key === 'Enter' &&
    s.keyCode === 229 &&
    !s.composing &&
    s.afterCompositionEnd &&
    s.inEditor
  );
}
