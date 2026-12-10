// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// What the windowed editor does with input that acts on a selection too large
// for one window (a global operation on the file), decided when the queued item
// is taken out of the replay queue: which command a key is, what it does to the
// selection, and how the undo and group bookkeeping follows. Free of the DOM
// and Tauri, so it unit-tests in isolation.

import type { Command } from '@codemirror/view';
import {
  addCursorAbove,
  addCursorBelow,
  blockComment,
  blockUncomment,
  copyLineDown,
  copyLineUp,
  cursorCharBackward,
  cursorCharBackwardLogical,
  cursorCharForward,
  cursorCharForwardLogical,
  cursorCharLeft,
  cursorCharRight,
  cursorDocEnd,
  cursorDocStart,
  cursorGroupBackward,
  cursorGroupForward,
  cursorGroupForwardWin,
  cursorGroupLeft,
  cursorGroupRight,
  cursorLineBoundaryBackward,
  cursorLineBoundaryForward,
  cursorLineBoundaryLeft,
  cursorLineBoundaryRight,
  cursorLineDown,
  cursorLineEnd,
  cursorLineStart,
  cursorLineUp,
  cursorMatchingBracket,
  cursorPageDown,
  cursorPageUp,
  cursorSubwordBackward,
  cursorSubwordForward,
  cursorSyntaxLeft,
  cursorSyntaxRight,
  deleteCharBackward,
  deleteCharBackwardStrict,
  deleteCharForward,
  deleteGroupBackward,
  deleteGroupForward,
  deleteGroupForwardWin,
  deleteLine,
  deleteLineBoundaryBackward,
  deleteLineBoundaryForward,
  deleteToLineEnd,
  deleteToLineStart,
  deleteTrailingWhitespace,
  indentLess,
  indentMore,
  indentSelection,
  insertBlankLine,
  insertNewlineAndIndent,
  insertNewlineKeepIndent,
  insertTab,
  lineComment,
  lineUncomment,
  moveLineDown,
  moveLineUp,
  redoSelection,
  selectAll,
  selectCharBackward,
  selectCharBackwardLogical,
  selectCharForward,
  selectCharForwardLogical,
  selectCharLeft,
  selectCharRight,
  selectDocEnd,
  selectDocStart,
  selectGroupBackward,
  selectGroupForward,
  selectGroupForwardWin,
  selectGroupLeft,
  selectGroupRight,
  selectLine,
  selectLineBoundaryBackward,
  selectLineBoundaryForward,
  selectLineBoundaryLeft,
  selectLineBoundaryRight,
  selectLineDown,
  selectLineEnd,
  selectLineStart,
  selectLineUp,
  selectMatchingBracket,
  selectPageDown,
  selectPageUp,
  selectParentSyntax,
  selectSubwordBackward,
  selectSubwordForward,
  selectSyntaxLeft,
  selectSyntaxRight,
  simplifySelection,
  splitLine,
  toggleBlockComment,
  toggleBlockCommentByLine,
  toggleComment,
  toggleLineComment,
  toggleTabFocusMode,
  transposeChars,
  undoSelection as undoCursorSelection,
} from '@codemirror/commands';
import { offscreenArrowKeys } from '../editor/offscreenArrow';
import { shiftTabKey, tabKey } from '../editor/keymap';
import {
  decideNewGroup,
  type GroupCurrent,
  type GroupPrev,
} from './windowedEdit';
import {
  drainStep,
  replayStartAction,
  type ReplayItemKind,
} from './replayKeys';
import {
  coreOp,
  fitsWindow,
  globalOpPath,
  hiddenEnd,
  insideWindow,
  queuedClipboardAction,
  sameSelection,
  type LinePos,
  type LineSelection,
  type ReachDecision,
  type WindowHoles,
} from './windowSelection';
import { LINE_END_COL, clipCopyRoute } from './clipRouting';

export { globalOpPath };
/** The loaded window as far as the routing looks at it. `holes` says what the
 *  window's parts not loaded mean for a selection; without it the window holds
 *  every line whole. */
export interface WindowLines {
  startLine: number;
  lineCount: number;
  holes?: WindowHoles | undefined;
  /** Whether the window starts the file and the whitespace its first line opens
   *  with runs into a part not loaded, which only the core can remove. */
  reindentCore?: (() => boolean) | undefined;
  /** Whether the window ends the file. Its document then ends with the
   *  file's last line; else with an empty stand-in line that holds nothing of
   *  the file but its column 0. Absent: every line counts as the file's. */
  endsFile?: boolean | undefined;
}
/** Whether the selection fits one window, no operation on it runs in the core,
 *  and it is not in the loaded window: a hidden end is outside. */
export function selectionOutside(
  sel: LineSelection,
  win: WindowLines,
): boolean {
  return (
    !insideWindow(sel, win.startLine, win.lineCount, win.holes, win.endsFile) &&
    fitsWindow(sel) &&
    !coreOp(sel, win.holes)
  );
}
/** Whether input acts through the replay: the selection is outside the loaded
 *  window, or an operation on it runs in the core (see `coreOp`). */
export function inputOutside(sel: LineSelection, win: WindowLines): boolean {
  return selectionOutside(sel, win) || coreOp(sel, win.holes);
}
/** Whether a move to the start or end of the file, `spec` being a doc-edge or
 *  syntax-move selection command, ends outside the loaded window. */
export function docEdgeOutside(
  spec: SelectSpec,
  win: WindowLines,
  totalLines: number,
): boolean {
  if (spec.type === 'extendSyntax') {
    return win.startLine > 0;
  }
  if (spec.type !== 'docEdge' && spec.type !== 'extendDoc') {
    return false;
  }
  if (!spec.end) {
    return win.startLine > 0;
  }
  return win.endsFile !== undefined
    ? !win.endsFile
    : win.startLine + win.lineCount < totalLines;
}
/** Whether the swap now running leaves the editor open to a captured
 *  composition. A global operation of this very editor holds the gate read-only
 *  and still counts. */
export function keepsInput(s: {
  swapping: boolean;
  replaySwap: boolean;
  locked: boolean;
  holds: number;
  gateReadOnly: boolean;
  ownGlobalOp: boolean;
}): boolean {
  return (
    s.swapping &&
    s.replaySwap &&
    !s.locked &&
    s.holds === 0 &&
    (!s.gateReadOnly || s.ownGlobalOp)
  );
}
/** What a global operation needs to wait for before it starts: the same as a
 *  swap back to the caret, a composition no capture covers holds it back. */
export function globalStartAction(
  s: Parameters<typeof replayStartAction>[0],
): 'drop' | 'wait' | 'run' {
  const action = replayStartAction(s);
  return action === 'swap' ? 'run' : action;
}
/** Text for the core with every line break written as `sep`, the file's. */
export function normalizeBreaks(text: string, sep: string): string {
  return text.replace(/\r\n?|\n/g, sep);
}
/** The text a replace-range operation puts in place of the selection, with the
 *  file's breaks: nothing for a delete, one break for a split line, the item's
 *  text for a replace. */
export function opText(op: GlobalOp, text: string, sep: string): string {
  if (op === 'delete' || op === 'clipCut') {
    return '';
  }
  return normalizeBreaks(op === 'split' ? '\n' : text, sep);
}
/** Why a selection is sent to the core to be tracked: an operation on it runs
 *  in the core (`core-op`), or an end of it lies in a part of a line the window
 *  does not hold (`hidden`), where no window position follows a change. */
export type TrackReason = 'core-op' | 'hidden';
/** Why the selection is tracked, null when it is not. Without `holes` only a
 *  selection too large for a window is. */
export function trackReason(
  sel: LineSelection,
  holes?: WindowHoles,
): TrackReason | null {
  if (coreOp(sel, holes)) {
    return 'core-op';
  }
  return holes !== undefined && hiddenEnd(sel, holes) ? 'hidden' : null;
}
/** The two ends of a selection as the core's `track` argument, when it is
 *  tracked (see `trackReason`). */
export function trackOf(
  sel: LineSelection,
  holes?: WindowHoles,
): [LinePos, LinePos] | undefined {
  return trackReason(sel, holes) !== null ? [sel.anchor, sel.head] : undefined;
}
/** Whether the edit joins the undo group of the one before it: the typed text
 *  that follows a global delete does, with the delete a single step. */
export function groupDecision(s: {
  joinNextApply: boolean;
  forceNewGroup: boolean;
  prev: GroupPrev;
  current: GroupCurrent;
}): boolean {
  if (s.joinNextApply) {
    return false;
  }
  return s.forceNewGroup || decideNewGroup(s.prev, s.current);
}
/** What the core is told of an edit's step: whether it opens a new one, whether
 *  it is a composition's edit after its first (it joins the step before it even
 *  where a selection was held after that one), and whether it is the text typed
 *  over a selection too large for a window (it enters as one replacement with
 *  the delete that cleared it). */
export interface GroupPlan {
  newGroup: boolean;
  compose: boolean;
  fuse: boolean;
}
export function groupPlan(s: Parameters<typeof groupDecision>[0]): GroupPlan {
  return {
    newGroup: groupDecision(s),
    compose: s.current.composing && !s.current.compositionStart,
    fuse: s.joinNextApply,
  };
}
/** The arguments of the core call that removes what a cut took: the range it
 *  removes, and `sel`, the selection the cut acted on, for an undo to put back
 *  (not the line a cut at a caret removes). */
export function cutRemoveArgs(i: {
  sessionId: number;
  remove: { anchor: LinePos };
  head: LinePos;
  sel: LineSelection;
  sep: string;
}): {
  sessionId: number;
  anchor: LinePos;
  head: LinePos;
  text: string;
  insertSep: string;
  newGroup: boolean;
  selBefore: LineSelection;
} {
  return {
    sessionId: i.sessionId,
    anchor: i.remove.anchor,
    head: i.head,
    text: '',
    insertSep: i.sep,
    newGroup: true,
    selBefore: i.sel,
  };
}
/** The writers of the selection the editor holds: the tags of `setGlobalSel`
 *  and of `trackSelection`, and the shadow's own. */
export type SelWriteTag =
  | 'listener'
  | 'listenerHeld'
  | 'endSwapFold'
  | 'swapFold'
  | 'undoJump'
  | 'undoReload'
  | 'undoMirror'
  | 'bracket'
  | 'runSelectA'
  | 'runSelectB'
  | 'restoreMain'
  | 'globalResult'
  | 'keySelect'
  | 'drainClamp'
  | 'shadow'
  | 'gotoLoad'
  | 'selectionAfterSwap'
  | 'clickCaret'
  | 'runSelectAll'
  | 'findHit'
  | 'replaceAll'
  | 'gotoPanelA'
  | 'gotoPanelB'
  | 'mount'
  | 'shadowUpdate'
  | 'shadowGoto'
  | 'shadowSwap'
  | 'shadowUndoReload'
  | 'shadowUndoJump'
  | 'shadowUndoMirror'
  | 'shadowSelect'
  | 'shadowBracket'
  | 'shadowKeySelect'
  | 'shadowRestore';
/** What a write to the selection is, for the selection a step records after its
 *  change: 'user' is a change the user made, which ends the step; 'start' is the
 *  first of two writes of one change, and 'twoWrites' the second, the change
 *  being compared once at the end of the second; 'part' is part of a change of
 *  the text, 'history' an undo's or a redo's own, 'window' the window's own. */
export type WriteClass =
  'user' | 'start' | 'twoWrites' | 'part' | 'history' | 'window';
/** The class of a write. `docChanged`: the write folds a document change;
 *  `replay`: a selection key that goes on to be replayed on the window (it writes
 *  twice); `replacing`: the Find Next that a Replace starts; `remote`: the shadow
 *  mirrors edits of the core. */
export function writeClass(
  tag: SelWriteTag,
  ctx: {
    docChanged?: boolean;
    replay?: boolean;
    replacing?: boolean;
    remote?: boolean;
  } = {},
): WriteClass {
  switch (tag) {
    case 'listener':
      return ctx.docChanged === true ? 'part' : 'user';
    case 'listenerHeld':
    case 'globalResult':
    case 'replaceAll':
      return 'part';
    case 'swapFold':
      return ctx.docChanged === true ? 'history' : 'user';
    case 'endSwapFold':
    case 'bracket':
    case 'runSelectA':
    case 'runSelectB':
    case 'gotoLoad':
    case 'clickCaret':
    case 'runSelectAll':
    case 'gotoPanelA':
    case 'gotoPanelB':
    case 'shadowSelect':
    case 'shadowBracket':
      return 'user';
    case 'findHit':
      return ctx.replacing === true ? 'part' : 'user';
    case 'keySelect':
    case 'shadowKeySelect':
      return ctx.replay === true ? 'start' : 'user';
    case 'restoreMain':
    case 'shadowRestore':
      return 'twoWrites';
    case 'shadowUpdate':
      if (ctx.docChanged !== true) {
        return 'user';
      }
      return ctx.remote === true ? 'history' : 'part';
    case 'undoJump':
    case 'undoReload':
    case 'undoMirror':
    case 'shadowGoto':
    case 'shadowUndoReload':
    case 'shadowUndoJump':
    case 'shadowUndoMirror':
      return 'history';
    case 'drainClamp':
    case 'shadow':
    case 'selectionAfterSwap':
    case 'mount':
    case 'shadowSwap':
      return 'window';
  }
}
/** What the editor keeps to know when to tell the core the selection held after
 *  a step's change: `armed` from a journaled call, an undo or a redo until the
 *  first selection change the user makes; `held` the selection before the first
 *  write of a change made in two writes. */
export interface NoteState {
  armed: boolean;
  held: LineSelection | null;
}
export const NOTE_IDLE: NoteState = { armed: false, held: null };
/** What a write or the end of a change leaves: the state, and the selection to
 *  tell the core, the one held before the change. */
export interface NoteStep {
  state: NoteState;
  note: LineSelection | null;
}
/** A journaled call, an undo or a redo has run: the next selection change of
 *  the user is the one the step records. */
export function noteArm(): NoteState {
  return { armed: true, held: null };
}
/** A write of class `cls` that took the selection from `before` to `after`. A
 *  change of the user that leaves the selection different is noted once. */
export function noteWrite(
  state: NoteState,
  cls: WriteClass,
  before: LineSelection,
  after: LineSelection,
): NoteStep {
  if (cls === 'start') {
    return {
      state:
        state.armed && state.held === null ? { ...state, held: before } : state,
      note: null,
    };
  }
  if (
    cls !== 'user' ||
    !state.armed ||
    state.held !== null ||
    sameSelection(before, after)
  ) {
    return { state, note: null };
  }
  return { state: NOTE_IDLE, note: before };
}
/** The end of a change made in two writes, whose selection is `after`. */
export function noteEnd(state: NoteState, after: LineSelection): NoteStep {
  if (state.held === null) {
    return { state, note: null };
  }
  const held = state.held;
  if (!state.armed || sameSelection(held, after)) {
    return { state: { ...state, held: null }, note: null };
  }
  return { state: NOTE_IDLE, note: held };
}
/** Whether the flag that joins the next edit to the global delete before it
 *  survives the drain's next step: only a step that waits for the edit or runs
 *  it keeps it, anything else running first clears it. */
export function joinAfterStep(flag: boolean, step: DequeueStep): boolean {
  return (
    flag &&
    (step === 'run' || step === 'wait' || step === 'swap' || step === 'map')
  );
}
/** The selection after an undo or redo that was asked to track the selection,
 *  and how the window follows. 'mirror': the edits landed in the window.
 *  'reload_only': the window is read again where it is. 'goto': the change lies
 *  outside the window; the selection is revealed at its head, not replaced by
 *  a caret at the change. */
export function undoSelection(s: {
  tracked: readonly [LinePos, LinePos] | undefined;
  branch: 'mirror' | 'reload_only' | 'goto';
  /** The selection the step put back, which is the one after the undo or redo
   *  whatever else was tracked. */
  restored?: LineSelection | undefined;
}): { sel: LineSelection | null; mode: 'none' | 'reload' | 'reveal' | 'goto' } {
  const sel =
    s.restored !== undefined
      ? s.restored
      : s.tracked === undefined
        ? null
        : { anchor: s.tracked[0], head: s.tracked[1] };
  if (s.branch === 'mirror') {
    return { sel, mode: 'none' };
  }
  if (s.branch === 'reload_only') {
    return { sel, mode: 'reload' };
  }
  return { sel, mode: sel === null ? 'goto' : 'reveal' };
}
/** The selection an undo whose change lies outside the window reveals: the
 *  tracked one when it was tracked for an operation in the core, none when it
 *  was tracked only for a hidden end, which no window shows (the window then
 *  jumps to the change). The selection a step put back is always revealed. */
export function undoJump(
  tracked: readonly [LinePos, LinePos] | undefined,
  reason: TrackReason | null,
  restored?: LineSelection,
): ReturnType<typeof undoSelection> {
  return undoSelection({
    tracked: reason === 'hidden' ? undefined : tracked,
    branch: 'goto',
    restored,
  });
}
/** How a selection command moves the selection of a window-less selection. */
export type SelectSpec =
  /** Collapses to the later (forward) or earlier end. */
  | { type: 'collapse'; forward: boolean }
  /** Collapses at the head, moved to a line boundary by the replay. */
  | { type: 'lineBoundary' }
  | { type: 'docEdge'; end: boolean }
  /** Moves the head by the replay; `forward` turns a Select Line selection. */
  | { type: 'extend'; forward: boolean }
  | { type: 'extendDoc'; end: boolean }
  /** Moves the head to the start of the file; `forward` turns a Select Line
   *  selection. */
  | { type: 'extendSyntax'; forward: boolean }
  | { type: 'simplify' }
  | { type: 'line' }
  /** Acts at the head, or leaves the selection as it was. */
  | { type: 'restore' };
/** What a command does on a selection too large for one window. */
export type CommandClass =
  | { type: 'delete' }
  | { type: 'enter' }
  | { type: 'split' }
  | { type: 'indent' }
  | { type: 'outdent' }
  | { type: 'select'; select: SelectSpec }
  /** Go to Bracket, or Select to Bracket with `extend`: the head moves to the
   *  partner of the bracket next to it, whatever the selection. */
  | { type: 'bracket'; extend: boolean }
  | { type: 'undo' }
  | { type: 'redo' }
  | { type: 'closeBox' }
  /** Re-indent, which with no language only empties the file's first line's
   *  leading whitespace. */
  | { type: 'reindentFirst' }
  /** Runs on the window as it is. */
  | { type: 'normal' }
  | { type: 'drop' };
/** The editor's own commands, which have no identity of CodeMirror's. */
export interface OwnCommands {
  closeBox: Command;
  selectVisible: Command;
  undo: Command;
  redo: Command;
}

const TABLE = new Map<Command, CommandClass>();

function classify(commands: readonly Command[], cls: CommandClass): void {
  for (const command of commands) {
    TABLE.set(command, cls);
  }
}
const collapse = (forward: boolean): CommandClass => ({
  type: 'select',
  select: { type: 'collapse', forward },
});
const extend = (forward: boolean): CommandClass => ({
  type: 'select',
  select: { type: 'extend', forward },
});
const LINE_BOUNDARY: CommandClass = {
  type: 'select',
  select: { type: 'lineBoundary' },
};
const offscreenUp = offscreenArrowKeys[0];
const offscreenDown = offscreenArrowKeys[1];
// A left or right key moves the other way in right-to-left text; the
// selection's own direction is not known here, so left-to-right is assumed.
classify(
  [
    cursorCharLeft,
    cursorCharBackward,
    cursorCharBackwardLogical,
    cursorGroupLeft,
    cursorGroupBackward,
    cursorSubwordBackward,
    cursorLineUp,
    cursorPageUp,
    ...(offscreenUp?.run !== undefined ? [offscreenUp.run] : []),
  ],
  collapse(false),
);
classify(
  [
    cursorCharRight,
    cursorCharForward,
    cursorCharForwardLogical,
    cursorGroupRight,
    cursorGroupForward,
    cursorGroupForwardWin,
    cursorSubwordForward,
    cursorLineDown,
    cursorPageDown,
    ...(offscreenDown?.run !== undefined ? [offscreenDown.run] : []),
  ],
  collapse(true),
);
classify(
  [
    cursorLineBoundaryBackward,
    cursorLineBoundaryForward,
    cursorLineBoundaryLeft,
    cursorLineBoundaryRight,
    cursorLineStart,
    cursorLineEnd,
  ],
  LINE_BOUNDARY,
);
// Without a language the syntax moves go to the start of the file.
classify([cursorDocStart, cursorSyntaxLeft, cursorSyntaxRight], {
  type: 'select',
  select: { type: 'docEdge', end: false },
});
classify([cursorDocEnd], {
  type: 'select',
  select: { type: 'docEdge', end: true },
});
classify(
  [
    selectCharLeft,
    selectCharBackward,
    selectCharBackwardLogical,
    selectGroupLeft,
    selectGroupBackward,
    selectSubwordBackward,
    selectLineUp,
    selectPageUp,
    selectLineBoundaryBackward,
    selectLineBoundaryLeft,
    selectLineStart,
    ...(offscreenUp?.shift !== undefined ? [offscreenUp.shift] : []),
  ],
  extend(false),
);
classify(
  [
    selectCharRight,
    selectCharForward,
    selectCharForwardLogical,
    selectGroupRight,
    selectGroupForward,
    selectGroupForwardWin,
    selectSubwordForward,
    selectLineDown,
    selectPageDown,
    selectLineBoundaryForward,
    selectLineBoundaryRight,
    selectLineEnd,
    ...(offscreenDown?.shift !== undefined ? [offscreenDown.shift] : []),
  ],
  extend(true),
);
classify([selectDocStart], {
  type: 'select',
  select: { type: 'extendDoc', end: false },
});
classify([selectDocEnd], {
  type: 'select',
  select: { type: 'extendDoc', end: true },
});
classify([selectSyntaxLeft], {
  type: 'select',
  select: { type: 'extendSyntax', forward: false },
});
classify([selectSyntaxRight], {
  type: 'select',
  select: { type: 'extendSyntax', forward: true },
});
classify([simplifySelection], {
  type: 'select',
  select: { type: 'simplify' },
});
classify([selectLine], { type: 'select', select: { type: 'line' } });
classify([cursorMatchingBracket], { type: 'bracket', extend: false });
classify([selectMatchingBracket], { type: 'bracket', extend: true });
classify([addCursorAbove, addCursorBelow], {
  type: 'select',
  select: { type: 'restore' },
});
classify(
  [
    deleteCharBackward,
    deleteCharBackwardStrict,
    deleteCharForward,
    deleteGroupBackward,
    deleteGroupForward,
    deleteGroupForwardWin,
    deleteLineBoundaryBackward,
    deleteLineBoundaryForward,
    deleteToLineEnd,
    deleteToLineStart,
  ],
  { type: 'delete' },
);
classify([insertNewlineAndIndent], { type: 'enter' });
classify([splitLine], { type: 'split' });
classify([indentMore, tabKey], { type: 'indent' });
classify([indentLess, shiftTabKey], { type: 'outdent' });
// Run on the window as they are.
classify([toggleTabFocusMode, selectAll], { type: 'normal' });
// Edits that are no goal of the global path, and the ones that do nothing
// without a language or on a selection: they stay as they were.
classify(
  [
    moveLineUp,
    moveLineDown,
    copyLineUp,
    copyLineDown,
    deleteLine,
    insertBlankLine,
    toggleComment,
    toggleLineComment,
    toggleBlockComment,
    toggleBlockCommentByLine,
    blockComment,
    blockUncomment,
    lineComment,
    lineUncomment,
    deleteTrailingWhitespace,
    transposeChars,
    selectParentSyntax,
    insertNewlineKeepIndent,
    insertTab,
    undoCursorSelection,
    redoSelection,
  ],
  { type: 'drop' },
);
classify([indentSelection], { type: 'reindentFirst' });
/** What `command` is on a selection too large for a window; undefined for a
 *  command that is in no row of the table. */
export function classifyCommand(
  command: Command,
  own: OwnCommands,
): CommandClass | undefined {
  if (command === own.closeBox) {
    return { type: 'closeBox' };
  }
  if (command === own.selectVisible) {
    return { type: 'normal' };
  }
  if (command === own.undo) {
    return { type: 'undo' };
  }
  if (command === own.redo) {
    return { type: 'redo' };
  }
  return TABLE.get(command);
}
/** The whole-file operations a queued item can turn into. */
export type GlobalOp =
  | 'delete'
  | 'replace'
  | 'enter'
  | 'split'
  | 'indent'
  | 'outdent'
  | 'clipCut'
  | 'reindentFirst';
/** The two ends of a range of the file, as the core takes them. */
export interface ClipEnds {
  anchor: LinePos;
  head: LinePos;
}
/** A copy through a clip file. `linewise` marks the line of a caret, copied
 *  with nothing selected. `refuseSupply`: the item was queued with a write to
 *  the web clipboard, which is refused (it can no longer be made). */
export interface ClipCopy {
  copy: ClipEnds;
  linewise: boolean;
  refuseSupply: boolean;
}
/** A cut through a clip file: `remove` is taken out of the file once the clip
 *  is offered. Its head `'end'` is the end of the file. */
export interface ClipCut extends ClipCopy {
  remove: { anchor: LinePos; head: LinePos | 'end' };
}
/** What the drain does with an item. 'normal' runs it on the window as it is,
 *  'drop' removes it, 'deleteFirst' deletes the selection and then runs the
 *  item as typed text at the caret, 'op' is the whole-file operation,
 *  'clipCopy' copies a range through a clip without changing the file,
 *  'select' moves the selection by the command, 'bracket' moves the head to the
 *  partner of a bracket (see `bracketScan`), 'undo' and 'redo' stand for the
 *  item turned into an undo or redo, 'clipPaste' asks the clipboard what it
 *  holds and pastes that (see `resolveClip`). */
export type GlobalAction =
  | { type: 'normal' }
  | { type: 'drop' }
  | { type: 'deleteFirst' }
  | { type: 'op'; op: Exclude<GlobalOp, 'clipCut'> }
  | { type: 'op'; op: 'clipCut'; cut: ClipCut }
  | ({ type: 'clipCopy' } & ClipCopy)
  | { type: 'select'; select: SelectSpec }
  | { type: 'bracket'; extend: boolean }
  | { type: 'undo' }
  | { type: 'redo' }
  | { type: 'clipPaste' };

const NORMAL: GlobalAction = { type: 'normal' };
const DROP: GlobalAction = { type: 'drop' };
/** A queued item as far as the routing looks at it. */
export interface RoutedItem {
  kind: ReplayItemKind;
  userEvent?: string | undefined;
  /** The selection key was applied to the selection already; it only needs
   *  its replay on the window. */
  handled?: boolean | undefined;
  /** A copy or cut queued to go through a clip, with no write to the web
   *  clipboard behind it. */
  clip?: boolean | undefined;
}
/** The clip action for a copy or cut of the selection `sel`. A caret copies
 *  its line without the break, and a cut takes the line and the break after it
 *  (the last line, up to the end of the file), as CodeMirror does. */
function clipAction(
  cut: boolean,
  sel: LineSelection,
  totalLines: number,
  refuseSupply: boolean,
): GlobalAction {
  const caret = same(sel.anchor, sel.head);
  const line = sel.head.line;
  const start: LinePos = { line, col: 0 };
  const copy: ClipEnds = caret
    ? { anchor: start, head: { line, col: LINE_END_COL } }
    : { anchor: sel.anchor, head: sel.head };
  if (!cut) {
    return { type: 'clipCopy', copy, linewise: caret, refuseSupply };
  }
  const remove = caret
    ? {
        anchor: start,
        head:
          line + 1 >= totalLines
            ? ('end' as const)
            : { line: line + 1, col: 0 },
      }
    : { anchor: sel.anchor, head: sel.head };
  return {
    type: 'op',
    op: 'clipCut',
    cut: { copy, remove, linewise: caret, refuseSupply },
  };
}
/** The doc-edge command a key is, when its target lies outside the window. A
 *  selecting syntax move also goes when the window does not hold `sel`: the
 *  view cannot turn a Select Line selection it holds clamped. */
export function docEdgeSelect(i: {
  commands: readonly Command[];
  panelOpen: boolean;
  own: OwnCommands;
  totalLines: number;
  win: WindowLines;
  sel: LineSelection;
}): SelectSpec | undefined {
  for (const command of i.commands) {
    const cls = classifyCommand(command, i.own);
    if (cls === undefined || (cls.type === 'closeBox' && !i.panelOpen)) {
      continue;
    }
    if (cls.type !== 'select') {
      return undefined;
    }
    const goes =
      docEdgeOutside(cls.select, i.win, i.totalLines) ||
      (cls.select.type === 'extendSyntax' &&
        !insideWindow(
          i.sel,
          i.win.startLine,
          i.win.lineCount,
          i.win.holes,
          i.win.endsFile,
        ));
    return goes ? cls.select : undefined;
  }
  return undefined;
}
/** The first class a command of the chain has in the table, a Close Box with
 *  no panel open not counting. */
function firstClass(
  commands: readonly Command[],
  panelOpen: boolean,
  own: OwnCommands,
): CommandClass | undefined {
  for (const command of commands) {
    const cls = classifyCommand(command, own);
    if (cls !== undefined && !(cls.type === 'closeBox' && !panelOpen)) {
      return cls;
    }
  }
  return undefined;
}
/** Whether the key's chain opens with Go to Bracket or Select to Bracket, and
 *  which: `extend` is Select to Bracket. */
export function bracketOf(
  commands: readonly Command[],
  panelOpen: boolean,
  own: OwnCommands,
): { extend: boolean } | undefined {
  const first = firstClass(commands, panelOpen, own);
  return first?.type === 'bracket' ? { extend: first.extend } : undefined;
}
/** Whether the key's chain opens with Re-indent. */
export function isReindentChain(
  commands: readonly Command[],
  panelOpen: boolean,
  own: OwnCommands,
): boolean {
  return firstClass(commands, panelOpen, own)?.type === 'reindentFirst';
}
/** What a Re-indent key does for the selection `sel` and the window `win`;
 *  `core` is whether an operation on the selection runs in the core. Without a
 *  language only the file's first line can change, so a selection that does
 *  not start on it needs nothing, and one the window holds runs in the view
 *  unless the first line's whitespace runs into a part not loaded. */
export function reindentAction(
  sel: LineSelection,
  win: WindowLines,
  core: boolean,
): GlobalAction {
  const first0 = Math.min(sel.anchor.line, sel.head.line) === 0;
  const op: GlobalAction = { type: 'op', op: 'reindentFirst' };
  if (
    !core &&
    insideWindow(sel, win.startLine, win.lineCount, win.holes, win.endsFile)
  ) {
    return first0 && win.reindentCore?.() === true ? op : NORMAL;
  }
  return first0 ? op : DROP;
}
/** Whether the key is a Re-indent the view must not run: the replay does it, or
 *  drops it. */
export function reindentKey(i: {
  commands: readonly Command[];
  panelOpen: boolean;
  own: OwnCommands;
  sel: LineSelection;
  win: WindowLines;
}): boolean {
  return (
    isReindentChain(i.commands, i.panelOpen, i.own) &&
    reindentAction(i.sel, i.win, coreOp(i.sel, i.win.holes)).type !== 'normal'
  );
}
/** What to do with the queue's head at the moment it is taken out, by the
 *  selection it acts on. `commands` is the chain of commands the key falls
 *  through (see `commandChain`). */
export function globalItemAction(i: {
  item: RoutedItem;
  sel: LineSelection;
  commands: readonly Command[];
  panelOpen: boolean;
  own: OwnCommands;
  /** The file's line count now. */
  totalLines: number;
  /** The loaded window. */
  win: WindowLines;
}): GlobalAction {
  if (i.item.kind === 'copy' || i.item.kind === 'cut') {
    // A queued clip, or a copy that supplies the web clipboard but found its
    // selection grown past one window, goes through a clip file.
    const clip = i.item.clip === true;
    const route = clipCopyRoute({
      mode: 'edit',
      focus: 'editor',
      globalSel: i.sel,
      coreOp: coreOp(i.sel, i.win.holes),
      hiddenText: i.win.holes?.hiddenText(i.sel) ?? false,
      wholeFile: false,
      domSelection: false,
      sel: null,
      loadedRows: null,
    });
    if (clip || queuedClipboardAction(route) === 'clip') {
      return clipAction(i.item.kind === 'cut', i.sel, i.totalLines, !clip);
    }
  }
  if (i.item.kind === 'clipPaste') {
    // Whatever the selection: what the paste holds is not known yet.
    return { type: 'clipPaste' };
  }
  if (i.item.handled === true) {
    return NORMAL;
  }
  if (i.item.kind === 'key') {
    // Judged by the selection alone: the head's partner is looked for in the
    // view or the core, whatever the selection's size.
    const bracket = bracketOf(i.commands, i.panelOpen, i.own);
    if (bracket !== undefined) {
      return { type: 'bracket', extend: bracket.extend };
    }
  }
  if (
    i.item.kind === 'key' &&
    isReindentChain(i.commands, i.panelOpen, i.own)
  ) {
    return reindentAction(i.sel, i.win, coreOp(i.sel, i.win.holes));
  }
  if (!coreOp(i.sel, i.win.holes)) {
    // A move to the start or end of the file acts on the whole file even from
    // a caret in the window, when its target lies outside the window.
    const edge = i.item.kind === 'key' ? docEdgeSelect(i) : undefined;
    return edge === undefined ? NORMAL : { type: 'select', select: edge };
  }
  if (i.item.kind === 'text') {
    return i.item.userEvent === 'input.paste'
      ? { type: 'op', op: 'replace' }
      : { type: 'deleteFirst' };
  }
  if (i.item.kind !== 'key') {
    return NORMAL;
  }
  for (const command of i.commands) {
    const cls = classifyCommand(command, i.own);
    if (cls === undefined) {
      continue;
    }
    switch (cls.type) {
      case 'closeBox':
        // Closes a panel when one is open, else the next command decides.
        if (i.panelOpen) {
          return NORMAL;
        }
        break;
      case 'delete':
        return { type: 'op', op: 'delete' };
      case 'enter':
        return { type: 'op', op: 'enter' };
      case 'split':
        return { type: 'op', op: 'split' };
      case 'indent':
        return { type: 'op', op: 'indent' };
      case 'outdent':
        return { type: 'op', op: 'outdent' };
      case 'select':
        return { type: 'select', select: cls.select };
      case 'undo':
        return { type: 'undo' };
      case 'redo':
        return { type: 'redo' };
      case 'normal':
        return NORMAL;
      case 'drop':
        return DROP;
    }
  }
  return DROP;
}
/** What the drain does next, counting the items a global selection turns into
 *  work of their own: 'global' is a whole-file operation, 'keySelect' a
 *  selection key to apply, 'drop' removes the item. The others are those of
 *  `drainStep`. */
export type DequeueStep =
  | ReturnType<typeof drainStep>
  | 'global'
  | 'keySelect'
  | 'drop'
  | 'clipCopy'
  | 'bracket';

export interface DequeueInput {
  item: RoutedItem | undefined;
  sel: LineSelection;
  commands: readonly Command[];
  panelOpen: boolean;
  own: OwnCommands;
  swapping: boolean;
  holds: number;
  headMapping: boolean;
  ready: boolean;
  /** A composition no capture covers is open in the window. */
  composing: boolean;
  /** What the head key does at a caret next to a part not loaded, when it was
   *  asked (see `reachDecision`); absent: it runs. */
  decision?: ReachDecision | undefined;
  totalLines: number;
  win: WindowLines;
  /** The view was left where it is on purpose (see `drainStep`). */
  keptScroll?: boolean | undefined;
  /** A step moved the selection and may not have shown it: the window is read
   *  around the selection before a bracket key looks for its partner. */
  revealOwed?: boolean | undefined;
}
/** The next step for the queue's head. An item that works on the whole file is
 *  judged before `drainStep` sees it, so the window is not swapped (or the
 *  selection clamped) for an item that does not need the window. */
export function dequeueStep(i: DequeueInput): {
  step: DequeueStep;
  action: GlobalAction;
} {
  const action =
    i.item === undefined
      ? NORMAL
      : globalItemAction({
          item: i.item,
          sel: i.sel,
          commands: i.commands,
          panelOpen: i.panelOpen,
          own: i.own,
          totalLines: i.totalLines,
          win: i.win,
        });
  const busy = i.swapping || i.holds > 0;
  switch (action.type) {
    case 'drop':
      return { step: 'drop', action };
    case 'deleteFirst':
    case 'op':
    case 'clipPaste':
      return { step: busy ? 'wait' : 'global', action };
    case 'clipCopy':
      return { step: busy ? 'wait' : 'clipCopy', action };
    case 'select':
      return { step: busy ? 'wait' : 'keySelect', action };
    case 'bracket':
      if (busy || i.composing) {
        return { step: 'wait', action };
      }
      return { step: i.revealOwed === true ? 'swap' : 'bracket', action };
    case 'undo':
    case 'redo':
      return {
        step: drainStep({
          swapping: i.swapping,
          holds: i.holds,
          head: action.type,
          headMapping: false,
          ready: i.ready,
          composing: i.composing,
        }),
        action,
      };
    case 'normal': {
      const step = drainStep({
        swapping: i.swapping,
        holds: i.holds,
        head: i.item?.kind ?? null,
        headMapping: i.headMapping,
        ready: i.ready,
        composing: i.composing,
        keptScroll: i.keptScroll,
      });
      // A key that would act on a part not loaded is dropped; one that must
      // read the window again first is not ready, so it swaps.
      return {
        step: step === 'run' && i.decision === 'refuse' ? 'drop' : step,
        action,
      };
    }
  }
}
/** The same for the queue's head in the shadow, which has no swap and no hold
 *  and acts on its own selection `sh.sel`. A copy through a clip stops it like
 *  a whole-file operation: the read loop runs it. */
export function shadowStep(
  i: Omit<DequeueInput, 'swapping' | 'holds' | 'composing'>,
): ReturnType<typeof dequeueStep> {
  const r = dequeueStep({ ...i, swapping: false, holds: 0, composing: false });
  return r.step === 'clipCopy' ? { step: 'global', action: r.action } : r;
}
/** What the drain does once the core has answered a bracket key. 'here' sets
 *  the selection and shows it in the view, 'reveal' sets it and reads the
 *  window around it, 'captureSwap' sets it (when there is a partner) and leaves
 *  the queue to the swap that replays it in a shadow, 'nothing' leaves the
 *  selection as it is. With a composition captured meanwhile the view is not
 *  written. */
export function afterBracketAnswer(s: {
  /** The core found a partner. */
  partner: boolean;
  /** The view has the partner's position (only read with a partner). */
  held: boolean;
  /** A composition is captured. */
  capturing: boolean;
  /** The composition's slot is the queue's head now the key is taken. */
  slotAtHead: boolean;
}): 'here' | 'reveal' | 'captureSwap' | 'nothing' {
  if (s.capturing) {
    return s.partner || !s.slotAtHead ? 'captureSwap' : 'nothing';
  }
  if (!s.partner) {
    return 'nothing';
  }
  return s.held ? 'here' : 'reveal';
}
/** What the read loop of a window swap does once the action the shadow stopped
 *  at has run: it reads the window again, around the selection the action
 *  leaves, and carries on with the loop. */
export function afterShadowStop(action: GlobalAction): 'reread' | 'end' {
  switch (action.type) {
    case 'op':
    case 'deleteFirst':
    case 'clipCopy':
    case 'clipPaste':
      return 'reread';
    default:
      return 'end';
  }
}

const before = (a: LinePos, b: LinePos): boolean =>
  a.line < b.line || (a.line === b.line && a.col < b.col);
const same = (a: LinePos, b: LinePos): boolean =>
  a.line === b.line && a.col === b.col;
const cursorAt = (p: LinePos): LineSelection => ({ anchor: p, head: p });
/** Whether a Shift key toward `forward` first turns the selection: a Select
 *  Line selection whose head is on the other side. */
function turns(sel: LineSelection, forward: boolean): boolean {
  return (
    sel.undirectional === true && !before(sel.head, sel.anchor) !== forward
  );
}
/** Whether `globalSelectAction` needs the end of the file. */
export function needsEndPos(spec: SelectSpec): boolean {
  return (
    spec.type === 'line' ||
    ((spec.type === 'docEdge' || spec.type === 'extendDoc') && spec.end)
  );
}
/** What a selection key does to a selection too large for a window. */
export interface SelectOutcome {
  /** The global selection to set. */
  sel: LineSelection;
  /** The key is replayed on the window holding the head of `sel`, which then
   *  decides the final selection. */
  replay: boolean;
  /** The selection to put back when the replay did nothing. */
  restore: LineSelection | null;
}
/** The selection after `spec`, as CodeMirror's command does on a non-empty
 *  selection; `end` is the end of the file. */
export function globalSelectAction(
  spec: SelectSpec,
  sel: LineSelection,
  end: LinePos,
): SelectOutcome {
  const first = before(sel.head, sel.anchor) ? sel.head : sel.anchor;
  const last = before(sel.head, sel.anchor) ? sel.anchor : sel.head;
  const start: LinePos = { line: 0, col: 0 };
  switch (spec.type) {
    case 'collapse':
      return {
        sel: cursorAt(spec.forward ? last : first),
        replay: false,
        restore: null,
      };
    case 'lineBoundary':
      return { sel: cursorAt(sel.head), replay: true, restore: null };
    case 'docEdge':
      return {
        sel: cursorAt(spec.end ? end : start),
        replay: false,
        restore: null,
      };
    case 'extend': {
      const turn = turns(sel, spec.forward);
      return {
        sel: turn ? { anchor: sel.head, head: sel.anchor } : sel,
        replay: true,
        restore: null,
      };
    }
    case 'extendSyntax':
      return {
        sel: {
          anchor: turns(sel, spec.forward) ? sel.head : sel.anchor,
          head: start,
        },
        replay: false,
        restore: null,
      };
    case 'extendDoc':
      return {
        sel: { anchor: sel.anchor, head: spec.end ? end : start },
        replay: false,
        restore: null,
      };
    case 'simplify':
      return { sel: cursorAt(sel.head), replay: false, restore: null };
    case 'line': {
      const empty = same(sel.anchor, sel.head);
      const lastLine =
        !empty && last.col === 0
          ? Math.max(first.line, last.line - 1)
          : last.line;
      return {
        sel: {
          anchor: { line: first.line, col: 0 },
          head: lastLine >= end.line ? end : { line: lastLine + 1, col: 0 },
          undirectional: true,
        },
        replay: false,
        restore: null,
      };
    }
    case 'restore':
      return { sel: cursorAt(sel.head), replay: true, restore: sel };
  }
}
