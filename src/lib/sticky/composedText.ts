// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// What an input method composes in a sticky note. The engine says in
// `beforeinput` what the whole composed text is, so it is taken from there and
// not guessed from the DOM. Events only change the session; `syncSession` alone
// says how the note is to change.

import {
  Annotation,
  ChangeSet,
  EditorSelection,
  MapMode,
  Prec,
  Transaction,
  type EditorState,
  type Extension,
  type SelectionRange,
  type Text,
  type TransactionSpec,
} from '@codemirror/state';
import { EditorView, ViewPlugin, type ViewUpdate } from '@codemirror/view';
import {
  mapRuns,
  normalize,
  replaceRuns,
  sameFormat,
  shiftRun,
  sliceRuns,
  type FormatAttrs,
  type FormatRun,
  type RunSpan,
} from './format';
import { formatField, fullFeatures, setFormat } from './formatField';
import { renumberChanges, type NumberChange } from './renumber';
import { mapSelection } from './selection';
/** The input types that say what the composed text is now. */
const STEPS = new Set([
  'insertCompositionText',
  'deleteCompositionText',
  'insertFromComposition',
  'deleteByComposition',
]);
/** An end from outside: no press has come by then. The browser sends the press
 *  right after the end. */
const HELD_WAIT_MS = 50;
/** After the button is up. A press sooner than this counts as a further click
 *  of the one before. */
const PRESS_WAIT_MS = 500;
/** They repeat while held for a click. */
const MODIFIERS = new Set(['Shift', 'Control', 'Alt', 'Meta']);
/** What the HTML of a selection takes of the look of each element. */
const LOOK = [
  'font-family',
  'font-size',
  'font-style',
  'font-weight',
  'font-variant',
  'color',
  'background-color',
  'text-decoration',
  'white-space',
];
/** Marks the transactions dispatched here: the writing of the session, and the
 *  delete at the start of a composition. */
const own = Annotation.define<'sync' | 'start'>();
/** What the patched CodeMirror reads, and writes at each DOM change. */
export interface Composed {
  from: number;
  moved: number;
  sel: SelectionRange | null;
  node: { from: number; to: number } | null;
  /** The composition ended from outside and the rest is not written yet. */
  waits: boolean;
}
/** One range the selection had at the start, and what it is to hold. */
export interface Place {
  from: number;
  to: number;
  want: string | null;
  /** Further steps change it. */
  live: boolean;
  range: SelectionRange;
  old: string;
  oldRuns: FormatRun[];
  attrs: FormatAttrs;
  /** Its text was there and the engine took it over. */
  existing: boolean;
  /** Writing it now would end the composition. */
  held: boolean;
}
export interface Session {
  places: Place[];
  main: Place;
  /** The engine's selection, as offsets in the composed text. */
  at: { anchor: number; head: number };
  next: string | null;
  over: boolean;
  gone: boolean;
  taken: boolean;
  left: boolean;
  /** The input method ended the composition itself: `textInput` has come, or a
   *  step with no text. */
  confirmed: boolean;
  /** A press came while waiting. */
  pressed: boolean;
  /** One of them was in the content. */
  inContent: boolean;
  /** `compositionstart` has come. */
  started: boolean;
  /** Selected text was deleted at the start. */
  deleted: boolean;
  /** No composed text has been written yet. */
  first: boolean;
  /** Lists are renumbered at the close: lines went at the start or with a
   *  reconversion, or a place over several lines was written. */
  recount: boolean;
  /** The document when the session opened, and all changes since. */
  before: Text;
  changes: ChangeSet;
}

function attrsOf(run: FormatRun | undefined): FormatAttrs {
  if (run === undefined) {
    return {};
  }
  const attrs: FormatAttrs & { from?: number; to?: number } = { ...run };
  delete attrs.from;
  delete attrs.to;
  return attrs;
}

function placeFor(
  state: EditorState,
  range: SelectionRange,
  existing: boolean,
): Place {
  const { from, to } = range;
  const { runs } = state.field(formatField);
  const run =
    from < to
      ? sliceRuns(runs, from, from + 1)[0]
      : runs.find((r) => r.from < from && from <= r.to);
  return {
    from,
    to,
    want: null,
    live: true,
    range,
    old: state.sliceDoc(from, to),
    oldRuns: sliceRuns(runs, from, to).map((r) => shiftRun(r, -from)),
    attrs: attrsOf(run),
    existing,
    held: false,
  };
}

export function openSession(state: EditorState): Session {
  const { ranges, mainIndex } = state.selection;
  const places = ranges.map((range) => placeFor(state, range, false));
  return {
    places,
    main: places[mainIndex] as Place,
    at: { anchor: 0, head: 0 },
    next: null,
    over: false,
    gone: false,
    taken: false,
    left: false,
    confirmed: false,
    pressed: false,
    inContent: false,
    started: false,
    deleted: false,
    first: true,
    recount: false,
    before: state.doc,
    changes: ChangeSet.empty(state.doc.length),
  };
}
/** How many characters are equal at the front of two texts, and at the end of
 *  what is left. */
function equalEnds(a: string, b: string): [number, number] {
  const max = Math.min(a.length, b.length);
  let front = 0;
  while (front < max && a[front] === b[front]) {
    front += 1;
  }
  let end = 0;
  while (end < max - front && a[a.length - 1 - end] === b[b.length - 1 - end]) {
    end += 1;
  }
  return [front, end];
}
/** The runs of a place holding `text`, counted from its start. */
export function composedRuns(
  place: Pick<Place, 'old' | 'oldRuns' | 'attrs' | 'existing'>,
  text: string,
): FormatRun[] {
  const { old, oldRuns, attrs, existing } = place;
  if (text === old) {
    return oldRuns;
  }
  if (!existing) {
    return text === '' ? [] : [{ from: 0, to: text.length, ...attrs }];
  }
  const [front, end] = equalEnds(old, text);
  // The first character replaced, or with none the one before.
  const at = front < old.length - end ? front : front - 1;
  const between = at < 0 ? attrs : attrsOf(sliceRuns(oldRuns, at, at + 1)[0]);
  return [
    ...sliceRuns(oldRuns, 0, front),
    { from: front, to: text.length - end, ...between },
    ...sliceRuns(oldRuns, old.length - end, old.length).map((run) =>
      shiftRun(run, text.length - old.length),
    ),
  ].filter((run) => run.from < run.to);
}
/** Of the text node an engine that lost its text types into: its length, the
 *  offset of the caret, and where the old text is. */
export interface Noted {
  length: number;
  at: number;
  from: number;
  to: number;
}
/** The two parts of the node, behind and ahead of the new text, to delete, in
 *  that order; null when the node is not longer by exactly that text. */
export function lostParts(
  data: string,
  noted: Noted,
  text: string,
): { offset: number; count: number }[] | null {
  if (
    data.length !== noted.length + text.length ||
    data.slice(noted.at, noted.at + text.length) !== text
  ) {
    return null;
  }
  return [
    { offset: noted.at + text.length, count: noted.to - noted.at },
    { offset: noted.from, count: noted.at - noted.from },
  ];
}
/** The engine takes other text than the main place: `range` becomes it, and
 *  the other carets follow as far as CodeMirror's own would. */
export function retarget(
  session: Session,
  state: EditorState,
  range: SelectionRange,
): void {
  const { main } = session;
  const caret = state.selection.main.head;
  const text = state.sliceDoc(range.from, range.to);
  const made = placeFor(state, range, true);
  const taken: Place[] = [made];
  const places = session.places.flatMap((place) => {
    if (place === main) {
      return [];
    }
    if (!place.live) {
      return [place];
    }
    let own: number | null = null;
    if (place.want === null) {
      own = place.range.empty ? place.range.head : null;
    } else if (state.sliceDoc(place.from, place.to) === place.want) {
      own = place.from + session.at.head;
    }
    if (own !== null) {
      const from = own + range.from - caret;
      const to = own + range.to - caret;
      if (
        from >= 0 &&
        to <= state.doc.length &&
        state.sliceDoc(from, to) === text &&
        taken.every((other) => to < other.from || from > other.to)
      ) {
        const moved = placeFor(
          state,
          range.anchor <= range.head
            ? EditorSelection.range(from, to)
            : EditorSelection.range(to, from),
          true,
        );
        taken.push(moved);
        return [moved];
      }
    }
    place.live = false;
    return [place];
  });
  const replaced = (place: Place): boolean =>
    !place.live &&
    taken.some(
      (other) =>
        Math.max(place.from, other.from) < Math.min(place.to, other.to) ||
        (place.from === place.to &&
          other.from < place.from &&
          place.from <= other.to),
    );
  session.places = [...places.filter((place) => !replaced(place)), made].sort(
    (a, b) => a.from - b.from || a.to - b.to,
  );
  session.main = made;
}
/** Marks the places the next writing has to leave alone: those in the text
 *  node being composed, which `grew` by what the engine put into it, and those
 *  over several lines that share one with the main place. */
export function holdBack(
  session: Session,
  state: EditorState,
  node: { from: number; to: number } | null,
  grew: number,
): void {
  const { doc } = state;
  const { main } = session;
  const first = doc.lineAt(main.from);
  const last = doc.lineAt(main.to);
  const { from, to } =
    node === null
      ? { from: first.from, to: last.to }
      : { from: node.from, to: node.to - grew };
  for (const place of session.places) {
    const crosses =
      state.sliceDoc(place.from, place.to).includes('\n') &&
      doc.lineAt(place.from).number <= last.number &&
      doc.lineAt(place.to).number >= first.number;
    place.held =
      place !== main && ((place.to >= from && place.from <= to) || crosses);
  }
}
/** A transaction that is not the session's own moves the places. */
export function movePlaces(session: Session, changes: ChangeSet): void {
  for (const place of session.places) {
    place.from = changes.mapPos(place.from, 1);
    place.to = Math.max(place.from, changes.mapPos(place.to, -1));
    place.range = place.range.map(changes);
  }
}
/** A selection that is not the session's: the engine's caret when it is in the
 *  main place, else the user's. */
export function caretMoved(
  session: Session,
  range: SelectionRange,
  pointer: boolean,
): void {
  const { main } = session;
  if (!pointer && range.from >= main.from && range.to <= main.to) {
    session.at = {
      anchor: range.anchor - main.from,
      head: range.head - main.from,
    };
  } else {
    session.taken = true;
  }
}
/** The selection the places make. `unwritten` are those that do not have their
 *  text yet. A range that would join the main one is left out, so that the main
 *  range is always the engine's. */
export function placesSelection(
  session: Session,
  active: boolean,
  unwritten: ReadonlySet<Place> = new Set(),
): EditorSelection {
  const { at } = session;
  const of = (place: Place): SelectionRange => {
    if (place.want === null) {
      return place.range;
    }
    const inside = (offset: number): number =>
      place.from + Math.min(offset, place.to - place.from);
    if (place === session.main) {
      return active && !session.over
        ? EditorSelection.range(inside(at.anchor), inside(at.head))
        : EditorSelection.cursor(inside(at.head));
    }
    return EditorSelection.cursor(
      place.live && !unwritten.has(place) ? inside(at.head) : place.to,
    );
  };
  const main = of(session.main);
  const others = session.places
    .filter((place) => place !== session.main)
    .map(of)
    .filter(
      (range) => EditorSelection.create([main, range]).ranges.length === 2,
    );
  return EditorSelection.create([main, ...others], 0);
}
/** A place as it was and as the writing leaves it. */
interface Written {
  was: { from: number; to: number };
  from: number;
  to: number;
}
/** The user's selection after the writing. A range that is a written place's
 *  own becomes a caret behind its text, as without the press, and a selected
 *  main range takes in all of the text of the places it covers. */
function keptSelection(
  selection: EditorSelection,
  changes: ChangeSet,
  written: readonly Written[],
): EditorSelection {
  const { ranges, mainIndex } = selection;
  return EditorSelection.create(
    ranges.map((range, i) => {
      const moved = range.map(changes);
      if (i === mainIndex && !range.empty) {
        let { from, to } = moved;
        for (const place of written) {
          const { was } = place;
          if (
            was.from < was.to &&
            range.from <= was.from &&
            was.to <= range.to
          ) {
            from = Math.min(from, place.from);
            to = Math.max(to, place.to);
          }
        }
        return range.anchor <= range.head
          ? EditorSelection.range(from, to)
          : EditorSelection.range(to, from);
      }
      const own = written.find(({ was }) =>
        range.empty
          ? range.head === was.to
          : range.from === was.from && range.to === was.to,
      );
      return own === undefined ? moved : EditorSelection.cursor(own.to);
    }),
    mainIndex,
  );
}
/** What brings the note to what the session says: nothing when it is that
 *  already. The places are moved to where it puts them. */
export function syncSession(
  session: Session,
  state: EditorState,
  active: boolean,
): TransactionSpec[] {
  const goesOn = !session.over && !session.gone;
  const writes: { from: number; to: number; insert: string }[] = [];
  const unwritten = new Set<Place>();
  const moves: (Written & { place: Place; wrote: boolean })[] = [];
  let delta = 0;
  for (const place of session.places) {
    const now = state.sliceDoc(place.from, place.to);
    const { want } = place;
    let length = now.length;
    let wrote = false;
    if (want !== null && want !== now) {
      if (goesOn && place !== session.main && place.held) {
        unwritten.add(place);
      } else {
        const [front, end] = equalEnds(now, want);
        writes.push({
          from: place.from + front,
          to: place.to - end,
          insert: want.slice(front, want.length - end),
        });
        length = want.length;
        wrote = true;
        session.recount ||= now.includes('\n') || place.old.includes('\n');
      }
    }
    const from = place.from + delta;
    delta += length - now.length;
    const was = { from: place.from, to: place.to };
    moves.push({ place, was, from, to: from + length, wrote });
  }
  const changes = state.changes(writes);
  const effects = [];
  if (writes.length > 0) {
    const format = state.field(formatField);
    const mapped = { ...format, runs: mapRuns(format.runs, changes) };
    const spans = moves
      .filter((move) => move.wrote)
      .map(({ place, from, to }): RunSpan => ({
        from,
        to,
        runs: composedRuns(place, place.want as string).map((run) =>
          shiftRun(run, from),
        ),
      }));
    const next = normalize({
      ...mapped,
      runs: replaceRuns(mapped.runs, spans),
    });
    if (!sameFormat(next, mapped)) {
      effects.push(setFormat.of(next));
    }
  }
  for (const { place, from, to } of moves) {
    const shift = from - place.from;
    place.range = EditorSelection.range(
      place.range.anchor + shift,
      place.range.head + shift,
    );
    place.from = from;
    place.to = to;
  }
  let selection: EditorSelection | null = null;
  if (!session.taken) {
    selection = placesSelection(session, active, unwritten);
  } else if (writes.length > 0) {
    const written = moves.filter((move) => move.wrote);
    selection = keptSelection(state.selection, changes, written);
  }
  // Where the user pressed, or has scrolled on, they stay.
  const scrollIntoView = !session.taken && !session.pressed;
  // The session closes with this writing: the lists count on now.
  let numbers: NumberChange[] = [];
  if (session.over && session.recount && state.facet(fullFeatures)) {
    numbers = renumberChanges(
      session.before,
      session.changes.compose(changes),
      changes.apply(state.doc),
      state.tabSize,
    );
  }
  const userEvent = !session.started
    ? 'input.type'
    : session.first && !session.deleted
      ? 'input.type.compose.start'
      : 'input.type.compose';
  const annotations = [own.of('sync')];
  // No filter: what `editFilter` would add to a composed edit is done here.
  const specs: TransactionSpec[] = [];
  if (!changes.empty) {
    session.first &&= !session.started;
    specs.push({
      changes,
      effects,
      ...(selection === null ? {} : { selection }),
      userEvent,
      scrollIntoView,
      filter: false,
      annotations,
    });
  }
  if (numbers.length > 0) {
    const counted = ChangeSet.of(numbers, changes.newLength);
    const renumbered = {
      changes: counted,
      selection: mapSelection(
        selection ?? state.selection.map(changes),
        counted,
      ),
    };
    specs.push(
      specs.length > 0
        ? { ...renumbered, sequential: true }
        : {
            ...renumbered,
            userEvent: 'input.type.compose',
            scrollIntoView,
            filter: false,
            annotations,
          },
    );
  }
  if (
    specs.length === 0 &&
    selection !== null &&
    !selection.eq(state.selection)
  ) {
    specs.push({
      selection,
      filter: false,
      annotations: [Transaction.addToHistory.of(false), ...annotations],
    });
  }
  return specs;
}
/** What is used of CodeMirror's inside. */
interface Inside {
  inputState: { composed?: Composed | null; lastFocusTime: number };
  observer: {
    flush: () => void;
    ignore: (run: () => void) => void;
    readSelectionRange: () => void;
  };
}
/** The DOM selection in the content, in the document and in its own node. */
interface DomRange {
  range: SelectionRange;
  node: Node;
  offset: number;
}
/** An engine that lost its composition types at its caret `base`. */
interface Lost {
  base: number;
  noted: (Noted & { node: CharacterData }) | null;
}

const LISTENED = [
  'compositionstart',
  'beforeinput',
  'input',
  'keydown',
  'copy',
  'paste',
  'cut',
  'drop',
  'focus',
  'blur',
];
/** Heard on the document, since a button can go up anywhere. */
const POINTER = ['mousedown', 'mousemove', 'mouseup', 'dragstart'];

function isWebKit(): boolean {
  return /Apple/.test(navigator.vendor);
}

function rangeOf(view: EditorView, from: number, to: number): Range {
  const start = view.domAtPos(from);
  const end = view.domAtPos(to);
  const range = view.contentDOM.ownerDocument.createRange();
  range.setStart(start.node, start.offset);
  range.setEnd(end.node, end.offset);
  return range;
}
/** A copy of what is drawn from `from` to `to`, each element with its look set
 *  on it, out of sight in the editor until a task. */
export function dragLook(
  view: EditorView,
  from: number,
  to: number,
): HTMLElement {
  const doc = view.contentDOM.ownerDocument;
  const range = rangeOf(view, from, to);
  const copy = (node: Node): Node => {
    if (node.nodeType === 3) {
      const { data } = node as CharacterData;
      const start = node === range.startContainer ? range.startOffset : 0;
      const end = node === range.endContainer ? range.endOffset : data.length;
      return doc.createTextNode(data.slice(start, end));
    }
    const made = node.cloneNode(false) as HTMLElement;
    const style = getComputedStyle(node as Element);
    for (const name of LOOK) {
      made.style.setProperty(name, style.getPropertyValue(name));
    }
    copyChildren(node, made);
    return made;
  };
  const copyChildren = (node: Node, into: Node): void => {
    for (const child of node.childNodes) {
      if (range.intersectsNode(child)) {
        into.appendChild(copy(child));
      }
    }
  };
  const box = doc.createElement('div');
  box.style.cssText = `position: absolute; left: -99999px; top: 0; width: ${view.contentDOM.clientWidth}px;`;
  copyChildren(view.contentDOM, box);
  // In the editor, where the theme applies and CodeMirror does not watch.
  view.dom.appendChild(box);
  setTimeout(() => box.remove(), 0);
  return box;
}

export class ComposedText {
  session: Session | null = null;
  private readonly view: EditorView;
  private lost: Lost | null = null;
  /** The composed text a WebKit commit after a blur is to take. */
  private kept: { text: string; covered: string } | null = null;
  /** Counts the steps, so that a task knows whether another followed. */
  private steps = 0;
  /** The step is the last of its composition. */
  private last = false;
  /** The step is a commit WebKit makes after a blur. */
  private late = false;
  /** Runs while waiting, unless a button is down. */
  private timer: ReturnType<typeof setTimeout> | undefined;
  /** Where the button now down was pressed while waiting. */
  private press: 'content' | 'outside' | null = null;
  /** The box of a press while the rest waits, for its further clicks:
   *  where it is, null once it is gone, undefined with no such press. */
  box: number | null | undefined;

  constructor(view: EditorView) {
    this.view = view;
    for (const type of LISTENED) {
      view.dom.addEventListener(type, this.listen, true);
    }
    view.contentDOM.ownerDocument.addEventListener(
      'selectionchange',
      this.listen,
    );
    for (const type of POINTER) {
      view.contentDOM.ownerDocument.addEventListener(type, this.pointer, true);
    }
  }

  destroy(): void {
    this.close();
    this.unhearTextInput();
    for (const type of LISTENED) {
      this.view.dom.removeEventListener(type, this.listen, true);
    }
    this.view.contentDOM.ownerDocument.removeEventListener(
      'selectionchange',
      this.listen,
    );
    for (const type of POINTER) {
      this.view.contentDOM.ownerDocument.removeEventListener(
        type,
        this.pointer,
        true,
      );
    }
  }

  update(update: ViewUpdate): void {
    for (const tr of update.transactions) {
      if (typeof this.box === 'number' && tr.docChanged) {
        this.box = tr.changes.mapPos(this.box, 1, MapMode.TrackDel);
      }
    }
    const { session } = this;
    if (session === null) {
      return;
    }
    for (const tr of update.transactions) {
      const mine = tr.annotation(own);
      if (tr.docChanged) {
        session.changes = session.changes.compose(tr.changes);
        if (mine !== 'sync') {
          movePlaces(session, tr.changes);
        }
      }
      if (tr.selection !== undefined && mine === undefined) {
        caretMoved(
          session,
          tr.newSelection.main,
          tr.isUserEvent('select.pointer'),
        );
      }
    }
    const composed = this.composed();
    if (composed !== null) {
      const { from, to } = session.main;
      const text = session.next ?? update.state.sliceDoc(from, to);
      composed.from = text === '' ? -1 : from;
    }
    if (update.startState.readOnly && !update.state.readOnly) {
      queueMicrotask(() => {
        if (this.session === session) {
          this.sync();
        }
      });
    }
  }
  /** Ahead of CodeMirror's own handler of `compositionstart`, which deletes all
   *  selected text when the main range is over several lines. Only that range
   *  may go now, and nothing be renumbered: what is ahead of it must stay, as
   *  the engine has counted to its caret already. */
  compositionstart(): void {
    const { session, view } = this;
    const { state } = view;
    const { main } = state.selection;
    if (
      session === null ||
      view.compositionStarted ||
      state.readOnly ||
      main.empty ||
      view.lineBlockAt(main.from).from === view.lineBlockAt(main.to).from
    ) {
      return;
    }
    session.deleted = true;
    session.recount = true;
    const changes = state.changes({ from: main.from, to: main.to });
    const places = session.places.map((place) => ({ ...place }));
    const after = {
      ...session,
      places,
      main: places[session.places.indexOf(session.main)] as Place,
    };
    movePlaces(after, changes);
    view.dispatch({
      changes,
      selection: placesSelection(after, this.active()),
      userEvent: 'input',
      filter: false,
      annotations: own.of('start'),
    });
  }

  compositionend(): void {
    this.unhearTextInput();
    const { session } = this;
    const composed = this.composed();
    // Unconfirmed, a press or a loss of the focus finished it, and the rest
    // could move what is under the pointer.
    if (
      session !== null &&
      composed !== null &&
      !session.confirmed &&
      !session.over &&
      !isWebKit()
    ) {
      composed.waits = true;
      this.wait(HELD_WAIT_MS);
    }
    this.soon(() => {
      const { session } = this;
      if (session === null) {
        return;
      }
      session.over ||= !this.waits();
      if (session.next !== null) {
        this.take(false);
        return;
      }
      const read = this.active() && this.readAt(this.domRange()?.range);
      this.sync(undefined, read);
    });
  }
  /** Takes the announced text. True when CodeMirror, which `handled` a DOM
   *  change, is to leave that change alone. */
  take(handled: boolean): boolean {
    const { session } = this;
    if (session === null || session.next === null) {
      return false;
    }
    const { state } = this.view;
    const text = session.next;
    const { lost } = this;
    session.next = null;
    this.lost = null;
    if (state.readOnly) {
      return false;
    }
    const { main } = session;
    const base = lost?.base ?? main.from;
    const grew = text.length - (lost === null ? main.to - main.from : 0);
    for (const place of session.places) {
      if (place.live) {
        place.want = text;
      }
    }
    session.at = { anchor: text.length, head: text.length };
    const composed = this.composed();
    let read = false;
    // WebKit's offsets in a late commit may lie in other text.
    if (this.active() && !this.late) {
      const range = handled ? composed?.sel : this.domRange()?.range;
      read = this.readAt(range, base, text.length) && !handled;
    }
    holdBack(session, state, composed?.node ?? null, grew);
    if (this.last) {
      session.over = true;
    }
    if (handled && lost?.noted) {
      this.removeAround(lost.noted, text);
    }
    this.sync(base, read);
    return true;
  }
  /** Ends the session, writing what was held back. */
  end(): void {
    const { session, view } = this;
    if (session === null) {
      return;
    }
    const waited = this.waits();
    if (waited) {
      clearTimeout(this.timer);
      this.press = null;
      // A caret the browser has set by itself is in the state first.
      if (session.pressed) {
        (view as unknown as Inside).observer.flush();
      }
      (this.composed() as Composed).waits = false;
    }
    const { state } = view;
    session.over = true;
    if (session.next !== null) {
      this.take(false);
    } else {
      this.sync();
    }
    // The marks and the composed text are still to be drawn.
    if (waited && view.state === state) {
      view.dispatch({});
    }
  }
  /** Text without a key while waiting is put in here: the engine would set its
   *  caret by an offset counted before the rest is written. The rest is written
   *  with the selection the engine would act on in the state; after a press or a
   *  change of it, that selection stays. */
  private typeText(event: InputEvent): void {
    event.preventDefault();
    const { view } = this;
    const session = this.session as Session;
    const { selection } = view.state;
    (view as unknown as Inside).observer.flush();
    session.taken ||= session.inContent || !view.state.selection.eq(selection);
    this.end();
    const { state } = view;
    const text = event.data ?? '';
    const { from, to } = state.selection.main;
    let made: Transaction | undefined;
    // As CodeMirror puts typed text in.
    const insert = (): Transaction =>
      (made ??= state.update(state.replaceSelection(state.toText(text)), {
        userEvent: 'input.type',
        scrollIntoView: true,
      }));
    const handled = state
      .facet(EditorView.inputHandler)
      .some((handler) => handler(view, from, to, text, insert));
    if (!handled) {
      view.dispatch(insert());
    }
  }

  private waits(): boolean {
    return this.composed()?.waits === true;
  }

  private wait(ms: number): void {
    clearTimeout(this.timer);
    this.timer = setTimeout(() => this.end(), ms);
  }

  private readonly pointer = (event: Event): void => {
    const mouse = event as MouseEvent;
    if (event.type === 'mousedown' && mouse.detail === 1) {
      this.box = undefined;
    }
    if (!this.waits()) {
      return;
    }
    switch (event.type) {
      case 'mousedown':
        this.mousedown(mouse);
        break;
      case 'mousemove':
      case 'mouseup':
        if (mouse.buttons === 0) {
          this.released();
        }
        break;
      case 'dragstart':
        if (this.view.contentDOM.contains(event.target as Node)) {
          this.dragstart(event as DragEvent);
        }
        break;
    }
  };

  private mousedown(event: MouseEvent): void {
    const { session, view } = this;
    const target = event.target as Element;
    // No time runs until the button is up.
    clearTimeout(this.timer);
    (session as Session).pressed = true;
    if (view.contentDOM.contains(target)) {
      this.press = 'content';
      (session as Session).inContent = true;
    } else if (
      target === view.scrollDOM ||
      target.matches('[data-tauri-drag-region]')
    ) {
      // Nothing is to be hit there, and the drag region gets no `mouseup`.
      this.end();
    } else {
      this.press = 'outside';
    }
  }

  private released(): void {
    const { session, press } = this;
    if (session === null || press === null) {
      return;
    }
    this.press = null;
    if (press === 'outside') {
      this.end();
      return;
    }
    // A press on the selection dispatches nothing; it stays all the same.
    session.taken = true;
    this.wait(PRESS_WAIT_MS);
  }
  /** Writes the rest before the drag data is read. */
  private dragstart(event: DragEvent): void {
    const { view } = this;
    const { dataTransfer } = event;
    const target = event.target as Node;
    const { from, to } = view.state.selection.main;
    const held = rangeOf(view, from, to).getBoundingClientRect();
    // The browser has its HTML and picture of the text as it is now.
    const seen = dragLook(view, from, to).innerHTML;
    (this.session as Session).taken = true;
    this.end();
    const { main } = view.state.selection;
    const look = dragLook(view, main.from, main.to);
    if (dataTransfer !== null && look.innerHTML !== seen) {
      dataTransfer.setData('text/html', look.innerHTML);
      dataTransfer.setDragImage(
        look,
        event.clientX - held.left,
        event.clientY - held.top,
      );
    }
    if (!view.contentDOM.contains(target)) {
      // Its `dragend` will not reach the content either.
      target.addEventListener('dragend', (end) => this.passOn(end), {
        once: true,
      });
      this.passOn(event);
    }
  }
  /** Where the writing took the node of an event out of the content, CodeMirror
   *  would not hear it: a copy goes to the content in its place. */
  private passOn(event: Event): void {
    const { contentDOM } = this.view;
    if (contentDOM.contains(event.target as Node)) {
      return;
    }
    event.stopImmediatePropagation();
    const Copy = event.constructor as new (type: string, init: object) => Event;
    if (!contentDOM.dispatchEvent(new Copy(event.type, event))) {
      event.preventDefault();
    }
  }

  private readonly listen = (event: Event): void => {
    const { session } = this;
    // A panel's field is inside the editor too and is not the note.
    if (
      event.type !== 'selectionchange' &&
      !this.view.contentDOM.contains(event.target as Node)
    ) {
      return;
    }
    switch (event.type) {
      case 'compositionstart':
        this.begin();
        break;
      case 'beforeinput':
        this.beforeinput(event as InputEvent);
        break;
      case 'textInput':
        this.unhearTextInput();
        if (session !== null) {
          session.confirmed = true;
        }
        break;
      case 'input':
        this.input(event as InputEvent);
        break;
      case 'keydown': {
        const { isComposing, keyCode, key } = event as KeyboardEvent;
        if (this.waits()) {
          if (!MODIFIERS.has(key)) {
            this.end();
          }
        } else if (
          (!isComposing && keyCode !== 229) ||
          session?.taken === true
        ) {
          this.end();
        }
        break;
      }
      case 'copy':
      case 'paste':
      case 'cut':
      case 'drop': {
        const waited = this.waits();
        // A copy reads the note: it ends a waiting session only.
        if (event.type !== 'copy' || waited) {
          this.end();
        }
        if (waited) {
          this.passOn(event);
        }
        break;
      }
      case 'focus':
        if (session !== null) {
          // In a task: a late commit of WebKit gives the content the focus,
          // and has ended the session by then.
          setTimeout(() => {
            if (this.session !== session || !this.active()) {
              return;
            }
            if (session.gone) {
              this.end();
            } else {
              this.sync();
            }
          }, 0);
        }
        break;
      case 'blur':
        this.blurred();
        break;
      case 'selectionchange':
        if (session?.left === true && isWebKit()) {
          this.checkGone();
        }
        break;
    }
  };

  private begin(): void {
    const { session } = this;
    if (session?.left === true || session?.over === true || this.waits()) {
      this.end();
    }
    this.open();
    if (this.session !== null) {
      this.session.started = true;
      this.session.confirmed = false;
    }
  }

  private open(): void {
    const { state } = this.view;
    if (this.session !== null || state.readOnly) {
      return;
    }
    this.session = openSession(state);
    this.lost = null;
    this.kept = null;
    this.last = false;
    const { from, to } = this.session.main;
    (this.view as unknown as Inside).inputState.composed = {
      from: from < to ? from : -1,
      moved: 0,
      sel: null,
      node: null,
      waits: false,
    };
  }

  private close(): void {
    if (this.session !== null) {
      clearTimeout(this.timer);
      this.press = null;
      this.session = null;
      (this.view as unknown as Inside).inputState.composed = null;
    }
  }

  private composed(): Composed | null {
    return (this.view as unknown as Inside).inputState.composed ?? null;
  }

  private active(): boolean {
    return this.view.root.activeElement === this.view.contentDOM;
  }

  private unhearTextInput(): void {
    this.view.dom.removeEventListener('textInput', this.listen, true);
  }

  private beforeinput(event: InputEvent): void {
    const { inputType } = event;
    this.unhearTextInput();
    // Whatever comes is no step of a composition that has ended.
    if (this.waits()) {
      if (inputType === 'insertText' && !this.view.state.readOnly) {
        this.typeText(event);
        return;
      }
      this.end();
    }
    if (STEPS.has(inputType)) {
      const data = event.data ?? '';
      this.open();
      this.step(inputType, data);
      // WebKit does not wait.
      if (inputType === 'insertCompositionText' && !isWebKit()) {
        // An empty step ends the composition. Its `textInput` comes after the
        // deletion, where any listener runs the microtasks, and the engine then
        // loses the carets; so it is listened to for a text only.
        if (data !== '') {
          this.view.dom.addEventListener('textInput', this.listen, true);
        } else if (this.session !== null) {
          this.session.confirmed = true;
        }
      }
    } else if (this.session !== null) {
      // Chromium commits the text it lost as plain typing.
      if (inputType === 'insertText' && !isWebKit() && this.atMain()) {
        this.step(inputType, event.data ?? '');
      } else {
        this.end();
      }
    }
  }

  private step(type: string, data: string): void {
    const { session } = this;
    if (session === null) {
      return;
    }
    const { state } = this.view;
    // CodeMirror would take a selection at the very start, soon after a focus,
    // for the browser's own; here it is the engine's.
    (this.view as unknown as Inside).inputState.lastFocusTime = 0;
    const composed = this.composed();
    if (composed !== null) {
      composed.sel = null;
      composed.node = null;
    }
    this.steps += 1;
    this.last = type === 'insertText';
    let text = type.startsWith('delete') ? '' : data;
    const { left, main } = session;
    const commits = type === 'insertFromComposition' && this.kept !== null;
    if (commits && this.kept !== null) {
      // WebKit commits what its node has where its text was, which a redraw may
      // have changed.
      if (data === this.kept.covered) {
        text = this.kept.text;
      }
    }
    this.kept = null;
    this.late = commits;
    if (left && type === 'deleteCompositionText') {
      const covered = this.covered();
      if (covered !== null) {
        this.kept = {
          text: main.want ?? state.sliceDoc(main.from, main.to),
          covered,
        };
      }
    }
    if (session.next === null && !left && !commits) {
      this.readTarget(session);
    }
    session.left = false;
    session.recount ||= type === 'deleteByComposition';
    session.next = text;
    if (composed !== null) {
      composed.from = text === '' ? -1 : session.main.from;
    }
  }

  private input(event: InputEvent): void {
    const { session, steps } = this;
    const { inputType } = event;
    if (session === null || !(STEPS.has(inputType) || this.last)) {
      return;
    }
    // CodeMirror's own reading of the DOM change runs first. When it reads
    // none, the step is taken here.
    this.soon(() => {
      if (inputType === 'insertFromComposition') {
        this.take(false);
        this.end();
      } else {
        this.take(false);
      }
    });
    if (inputType === 'deleteCompositionText') {
      setTimeout(() => {
        // No commit followed.
        if (this.session === session && this.steps === steps) {
          this.end();
        }
      }, 0);
    }
  }
  /** `run` in the second microtask from now, if the session is still there. */
  private soon(run: () => void): void {
    const { session } = this;
    if (session === null) {
      return;
    }
    queueMicrotask(() => {
      queueMicrotask(() => {
        if (this.session === session) {
          run();
        }
      });
    });
  }

  private blurred(): void {
    const { session } = this;
    if (session === null) {
      return;
    }
    // Nothing is written yet: at a window blur the composition ends only after,
    // and text written before that would end it unheard.
    session.left = true;
    setTimeout(() => {
      if (this.session !== session) {
        return;
      }
      if (isWebKit()) {
        this.checkGone();
      } else {
        this.end();
      }
    }, 0);
  }
  /** WebKit can compose on only while its selection is in the content. */
  private checkGone(): void {
    if (this.session === null) {
      return;
    }
    if (this.domRange() === null) {
      this.session.gone = true;
    }
    this.sync();
  }

  private domRange(): DomRange | null {
    const { view } = this;
    const selection = view.contentDOM.ownerDocument.getSelection();
    const anchor = selection?.anchorNode;
    const focus = selection?.focusNode;
    if (
      !selection ||
      !anchor ||
      !focus ||
      !view.contentDOM.contains(anchor) ||
      !view.contentDOM.contains(focus)
    ) {
      return null;
    }
    return {
      range: EditorSelection.range(
        view.posAtDOM(anchor, selection.anchorOffset),
        view.posAtDOM(focus, selection.focusOffset),
      ),
      node: focus,
      offset: selection.focusOffset,
    };
  }
  /** What the DOM selection covers in its one text node. */
  private covered(): string | null {
    const selection = this.view.contentDOM.ownerDocument.getSelection();
    const node = selection?.focusNode;
    if (!selection || node?.nodeType !== 3 || selection.anchorNode !== node) {
      return null;
    }
    const { anchorOffset, focusOffset } = selection;
    return (node as CharacterData).data.slice(
      Math.min(anchorOffset, focusOffset),
      Math.max(anchorOffset, focusOffset),
    );
  }
  /** Sets the engine's selection when `range` is in the composed text, which
   *  starts at `base` and is `length` long. */
  private readAt(
    range: SelectionRange | null | undefined,
    base = this.session?.main.from ?? 0,
    length = this.session?.main.want?.length ?? 0,
  ): boolean {
    if (
      this.session === null ||
      !range ||
      range.from < base ||
      range.to > base + length
    ) {
      return false;
    }
    this.session.at = { anchor: range.anchor - base, head: range.head - base };
    return true;
  }

  private atMain(): boolean {
    const range = this.domRange()?.range;
    const main = this.session?.main;
    if (range === undefined || main === undefined) {
      return false;
    }
    return (
      (range.from === main.from && range.to === main.to) ||
      (range.empty && main.from <= range.from && range.from <= main.to)
    );
  }
  /** What the engine is about to replace, where the DOM still has the text of
   *  the state. */
  private readTarget(session: Session): void {
    const found = this.domRange();
    if (found === null) {
      return;
    }
    const { range, node, offset } = found;
    const { main } = session;
    if (range.from === main.from && range.to === main.to) {
      return;
    }
    if (
      range.empty &&
      main.from < main.to &&
      main.from <= range.from &&
      range.from <= main.to
    ) {
      // A caret in the composed text: the engine has lost it.
      this.lost = { base: range.from, noted: null };
      if (node.nodeType === 3) {
        const text = node as CharacterData;
        const start = range.from - offset;
        const from = main.from - start;
        const to = main.to - start;
        if (from >= 0 && to <= text.data.length) {
          this.lost.noted = {
            node: text,
            length: text.data.length,
            at: offset,
            from,
            to,
          };
        }
      }
      return;
    }
    retarget(session, this.view.state, range);
  }
  /** Takes the lost text out around the new one, which keeps the engine's
   *  composition. */
  private removeAround(
    noted: Noted & { node: CharacterData },
    text: string,
  ): void {
    const parts = lostParts(noted.node.data, noted, text);
    if (parts === null) {
      return;
    }
    const { observer } = this.view as unknown as Inside;
    observer.ignore(() => {
      for (const { offset, count } of parts) {
        noted.node.deleteData(offset, count);
      }
    });
    observer.readSelectionRange();
  }
  /** Writes what the session says. `base` is where the engine's text begins in
   *  the DOM; `read` says the selection came from the live DOM. */
  private sync(base?: number, read = false): void {
    const { session, view } = this;
    if (session === null || view.state.readOnly) {
      return;
    }
    const specs = syncSession(session, view.state, this.active());
    if (specs.length > 0) {
      const composed = this.composed();
      if (composed !== null) {
        composed.moved = session.main.from - (base ?? session.main.from);
      }
      if (read) {
        // CodeMirror's record may be of the step before; with it up to date it
        // writes nothing to the DOM selection.
        (view as unknown as Inside).observer.readSelectionRange();
      }
      view.dispatch(...specs);
      if (composed !== null) {
        composed.moved = 0;
      }
    }
    if (session.over && this.session === session) {
      this.close();
    }
  }
}
const plugin = ViewPlugin.fromClass(ComposedText);
/** Run in CodeMirror's own listener call, ahead of its handlers. */
export const composedObservers = {
  compositionstart(_event: Event, view: EditorView): void {
    view.plugin(plugin)?.compositionstart();
  },
  compositionend(_event: Event, view: EditorView): void {
    view.plugin(plugin)?.compositionend();
  },
};
export const composedText: Extension = Prec.highest([
  plugin,
  EditorView.inputHandler.of(
    (view) => view.plugin(plugin)?.take(true) ?? false,
  ),
  EditorView.domEventObservers(composedObservers),
]);
/** For commands that send the content no event: the composed text is all
 *  written before them. */
export function settleComposed(view: EditorView): void {
  view.plugin(plugin)?.end();
}
/** Whether a composition has ended and the rest is not written yet. */
export function composedWaits(view: EditorView): boolean {
  const { inputState } = view as unknown as Partial<Inside>;
  return inputState?.composed?.waits === true;
}
/** Writes the rest of a waiting session ahead of a tick. */
export function writeWaiting(view: EditorView): void {
  if (composedWaits(view)) {
    view.plugin(plugin)?.end();
  }
}
/** Keeps the box at `box`, null once it is gone, for the further clicks of its
 *  press. */
export function keepBox(view: EditorView, box: number | null): void {
  const made = view.plugin(plugin);
  if (made) {
    made.box = box;
  }
}
/** The box a further click of the last press is for, as `box` of the plugin. */
export function pressedBox(view: EditorView): number | null | undefined {
  return view.plugin(plugin)?.box;
}
