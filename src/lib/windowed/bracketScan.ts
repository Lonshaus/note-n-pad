// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
import {
  EditorSelection,
  type EditorState,
  type SelectionRange,
  type TransactionSpec,
} from '@codemirror/state';
import {
  sameSelection,
  windowStartFor,
  type LinePos,
  type LineSelection,
} from '../util/windowSelection';
import { MARGIN_LINES } from '../util/windowedEdit';
import { docPos, holesOf, livePos, viewSelection } from './holes';
/** Go to Bracket and Select to Bracket on the loaded window: CodeMirror's scan
 *  with no language, run on the window's document where the window holds what
 *  it needs, and handed to the core where it does not. Pure logic over an
 *  `EditorState` that carries `holeExtensions`, so it unit-tests without a
 *  DOM. */
/** How far the scan goes before it gives up on a try, in UTF-16 units. */
const SCAN_DISTANCE = 10000;
/** The brackets it matches; the opening ones sit at the even places. */
const BRACKETS = '()[]{}';
/** What the window says about a Go to Bracket: the position of the new head in
 *  the document and of the partner bracket's first character, no move, or that
 *  only the core can tell. */
export type BracketAnswer =
  | { type: 'found'; pos: number; at: number }
  | { type: 'none' }
  | { type: 'core' };
/** One try of the scan: 'core' when the window cannot tell, null for no match
 *  of this try, else the document position of the partner (undefined: no piece
 *  was left before one) and where the try started. */
type Attempt = 'core' | null | { start: number; end: number | undefined };

function holePositions(state: EditorState): Set<number> {
  const out = new Set<number>();
  holesOf(state).between(0, state.doc.length, (from) => {
    out.add(from);
  });
  return out;
}
/** CodeMirror's `matchPlainBrackets` from `pos` in direction `dir`, on the
 *  document of a window that starts the file or not (`startsFile`) and ends it
 *  or not (`endsFile`). Its pieces are the ones `iterRange` yields. The window
 *  edge that is no file edge is where the file has a further piece: a try that
 *  gets there with the distance within the limit cannot be told. */
function attempt(
  state: EditorState,
  pos: number,
  dir: 1 | -1,
  startsFile: boolean,
  endsFile: boolean,
  holes: ReadonlySet<number>,
): Attempt {
  const doc = state.doc;
  if (dir < 0 ? pos === 0 : pos === doc.length) {
    // Before the window's start lies a break, which is no bracket; at its end
    // lies a character the window does not hold.
    return dir > 0 && !endsFile ? 'core' : null;
  }
  const at = dir < 0 ? pos - 1 : pos;
  if (holes.has(at)) {
    return 'core';
  }
  const bracket = BRACKETS.indexOf(doc.sliceString(at, at + 1));
  if (bracket < 0 || (bracket % 2 === 0) !== dir > 0) {
    return null;
  }
  const start = dir < 0 ? pos - 1 : pos;
  const iter = doc.iterRange(pos, dir > 0 ? doc.length : 0);
  let depth = 0;
  for (let distance = 0; ;) {
    const next = iter.next();
    if (next.done) {
      if (dir > 0 ? endsFile : startsFile) {
        return { start, end: undefined };
      }
      return distance <= SCAN_DISTANCE ? 'core' : null;
    }
    if (distance > SCAN_DISTANCE) {
      return null;
    }
    const text = next.value;
    if (dir < 0) {
      distance += text.length;
    }
    const base = pos + distance * dir;
    for (
      let i = dir > 0 ? 0 : text.length - 1, end = dir > 0 ? text.length : -1;
      i !== end;
      i += dir
    ) {
      if (holes.has(base + i)) {
        return 'core';
      }
      const found = BRACKETS.indexOf(text.charAt(i));
      if (found < 0) {
        continue;
      }
      if ((found % 2 === 0) === dir > 0) {
        depth += 1;
      } else if (depth === 1) {
        return { start, end: base + i };
      } else {
        depth -= 1;
      }
    }
    if (dir > 0) {
      distance += text.length;
    }
  }
}
/** CodeMirror's Go to Bracket for a caret at document position `head` of a
 *  window: its four tries in order, the first that is not null deciding. The
 *  new head is the end of the partner when the try started at the head, else
 *  its start. `startsFile` and `endsFile` say whether the window's edges are
 *  the file's; the window's document ends with an empty stand-in line when it
 *  does not end the file, so a position there is a column 0 of a line the
 *  window does not hold. */
export function windowBracket(
  state: EditorState,
  head: number,
  startsFile: boolean,
  endsFile: boolean,
): BracketAnswer {
  const length = state.doc.length;
  const holes = holePositions(state);
  const tries: (() => Attempt)[] = [
    () => attempt(state, head, -1, startsFile, endsFile, holes),
    () => attempt(state, head, 1, startsFile, endsFile, holes),
    () =>
      head > 0
        ? attempt(state, head - 1, 1, startsFile, endsFile, holes)
        : null,
    () => {
      if (head === length) {
        // The character at the head is the file's, not the window's.
        return endsFile ? null : 'core';
      }
      return attempt(state, head + 1, -1, startsFile, endsFile, holes);
    },
  ];
  for (const run of tries) {
    const result = run();
    if (result === null) {
      continue;
    }
    if (result === 'core') {
      return { type: 'core' };
    }
    if (result.end === undefined) {
      return { type: 'none' };
    }
    return {
      type: 'found',
      pos: result.start === head ? result.end + 1 : result.end,
      at: result.end,
    };
  }
  return { type: 'none' };
}
/** The selection as CodeMirror holds it: an undirectional one has its earlier
 *  end for the anchor and its later one for the head. */
export function heldSelection(sel: LineSelection): LineSelection {
  if (sel.undirectional !== true) {
    return sel;
  }
  const headFirst =
    sel.head.line < sel.anchor.line ||
    (sel.head.line === sel.anchor.line && sel.head.col < sel.anchor.col);
  return headFirst
    ? { anchor: sel.head, head: sel.anchor, undirectional: true }
    : sel;
}
/** The selection after Go to Bracket (`extend` false) or Select to Bracket,
 *  the head going to `head`; the anchor of an extension is the held one. */
export function bracketSel(
  sel: LineSelection,
  extend: boolean,
  head: LinePos,
): LineSelection {
  return { anchor: extend ? heldSelection(sel).anchor : head, head };
}
/** The document position the window has for the global `pos`, or null: its
 *  line is loaded (the empty stand-in line only at column 0, when the window
 *  does not end the file) and its column is not inside a part not loaded. */
export function viewPos(
  state: EditorState,
  startLine: number,
  endsFile: boolean,
  pos: LinePos,
): number | null {
  const local = pos.line - startLine;
  const lines = state.doc.lines;
  if (local < 0 || local >= lines) {
    return null;
  }
  if (!endsFile && local === lines - 1 && pos.col > 0) {
    return null;
  }
  const at = docPos(state, { line: local, col: pos.col });
  const back = livePos(state, at);
  return back.line === local && back.col === pos.col ? at : null;
}
/** Where a Go to Bracket moves the caret and where the partner bracket's first
 *  character is, global; the core answers with this too. */
export interface BracketHit {
  head: LinePos;
  at: LinePos;
}
/** What the window says about a Go to Bracket for the global selection `sel`:
 *  the global position of the new head and of the partner, no move, or 'core'.
 *  A head the window does not hold is for the core to tell. */
export type BracketGate =
  ({ type: 'found' } & BracketHit) | { type: 'none' } | { type: 'core' };

export function gateBracket(
  state: EditorState,
  startLine: number,
  sel: LineSelection,
  startsFile: boolean,
  endsFile: boolean,
): BracketGate {
  const head = viewPos(state, startLine, endsFile, heldSelection(sel).head);
  if (head === null) {
    return { type: 'core' };
  }
  const answer = windowBracket(state, head, startsFile, endsFile);
  if (answer.type !== 'found') {
    return answer;
  }
  const live = livePos(state, answer.pos);
  const partner = livePos(state, answer.at);
  return {
    type: 'found',
    head: { line: startLine + live.line, col: live.col },
    at: { line: startLine + partner.line, col: partner.col },
  };
}
/** The transaction that shows the selection after a bracket move, as
 *  CodeMirror's command makes it: also when the selection stays. */
export function bracketTransaction(
  anchor: number,
  head: number,
): TransactionSpec {
  return {
    selection: viewSelection(anchor, head, false),
    scrollIntoView: true,
    userEvent: 'select',
  };
}
/** Whether the partner bracket whose first character is at the global `at` is
 *  on screen after the move in a window: its line is one the window holds (not
 *  the empty stand-in for the next line), the view has its position, and no
 *  placeholder starts there. */
export function partnerShown(
  state: EditorState,
  startLine: number,
  endsFile: boolean,
  at: LinePos,
): boolean {
  const local = at.line - startLine;
  if (!endsFile && local >= state.doc.lines - 1) {
    return false;
  }
  const pos = viewPos(state, startLine, endsFile, at);
  if (pos === null) {
    return false;
  }
  let hole = false;
  holesOf(state).between(pos, pos + 1, (from) => {
    if (from === pos) {
      hole = true;
    }
  });
  return !hole;
}
/** The range the frame after a bracket move scrolls to centre: the partner
 *  bracket's own character, of which the new head is one end. */
export function bracketScrollRange(atDoc: number): SelectionRange {
  return EditorSelection.range(atDoc, atDoc + 1);
}
/** A partner bracket a move found whose window read is still to be checked:
 *  where it is, the selection the move left, the edit count it was made at and
 *  whether the read has been repeated once. */
export interface PartnerOwed {
  at: LinePos;
  sel: LineSelection;
  editSeq: number;
  retried: boolean;
}
/** What a bracket move left for the next read to focus on: the partner's place
 *  and the selection it belongs to. */
export interface BracketFocus {
  at: LinePos;
  sel: LineSelection;
  editSeq: number;
}
/** The two records a bracket move leaves. */
export interface BracketRecords {
  partnerOwed: PartnerOwed | null;
  bracketFocus: BracketFocus | null;
}
/** A record made at `editSeq`, or null when the file has been edited since. */
export function liveRecord<T extends { editSeq: number }>(
  record: T | null,
  editSeq: number,
): T | null {
  return record !== null && record.editSeq === editSeq ? record : null;
}
/** The records after the global selection is set to `next`: a record belongs to
 *  one selection and goes with any other, whatever set it (`tag` is for the
 *  trace only), and stays when the same selection is set again. */
export function recordsAfterSet(
  records: BracketRecords,
  next: LineSelection,
  _tag: string,
): BracketRecords {
  return {
    partnerOwed: sameSelection(records.partnerOwed?.sel ?? null, next)
      ? records.partnerOwed
      : null,
    bracketFocus: sameSelection(records.bracketFocus?.sel ?? null, next)
      ? records.bracketFocus
      : null,
  };
}
/** The records of edit count `from` made current at `to`: an operation that
 *  changed nothing moves the count without touching the text. */
export function recordsCarriedTo(
  records: BracketRecords,
  from: number,
  to: number,
): BracketRecords {
  return {
    partnerOwed:
      records.partnerOwed?.editSeq === from
        ? { ...records.partnerOwed, editSeq: to }
        : records.partnerOwed,
    bracketFocus:
      records.bracketFocus?.editSeq === from
        ? { ...records.bracketFocus, editSeq: to }
        : records.bracketFocus,
  };
}
/** Whether the window is ready for the queued input: `ready` is what the
 *  selection alone says, and a partner still owed a check says not ready, so
 *  the swap that makes the check is made. */
export function readyWithPartner(
  ready: boolean,
  owed: PartnerOwed | null,
  editSeq: number,
): boolean {
  return ready && liveRecord(owed, editSeq) === null;
}
/** What the install of a window read does about a partner still owed: 'clear'
 *  drops the debt, 'retry' reads again around the selection once more, 'mark'
 *  ends the install's frame with a scroll to the partner. */
export type PartnerCheck = 'clear' | 'retry' | 'mark';

export function partnerCheckAction(input: {
  owed: PartnerOwed | null;
  editSeq: number;
  sel: LineSelection;
  goto: boolean;
  mode: 'preserve' | 'goto' | 'reveal' | 'reload';
  /** Global line of the partner. */
  atLine: number;
  /** The read's first global line and the line count of its document. */
  readStart: number;
  docLines: number;
  /** The read ends the file; if not, the last line is an empty stand-in. */
  endsFile: boolean;
  /** `partnerShown` for the document the read builds. */
  shownOnLine: boolean;
  /** The read was made for the selection as it is now. */
  readForSel: boolean;
}): PartnerCheck {
  const { owed } = input;
  if (
    owed === null ||
    owed.editSeq !== input.editSeq ||
    !sameSelection(owed.sel, input.sel) ||
    input.goto ||
    input.mode === 'preserve' ||
    input.mode === 'reload'
  ) {
    return 'clear';
  }
  const held = input.docLines - (input.endsFile ? 0 : 1);
  const lineInRead =
    input.atLine >= input.readStart && input.atLine < input.readStart + held;
  const shown = lineInRead && input.shownOnLine;
  if (owed.retried) {
    return shown ? 'mark' : 'clear';
  }
  return shown && input.readForSel ? 'mark' : 'retry';
}
/** The line a window is read around for the retry: the one holding both ends
 *  of a selection a window can hold, else the head's line. */
export function retryTarget(
  sel: LineSelection,
  totalLines: number,
  coreOp: boolean,
): number {
  return coreOp
    ? sel.head.line
    : windowStartFor(sel, totalLines) + MARGIN_LINES;
}
