// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  Compartment,
  EditorSelection,
  EditorState,
  StateEffect,
  Transaction,
  type SelectionRange,
  type TransactionSpec,
} from '@codemirror/state';
import { EditorView, type ViewUpdate } from '@codemirror/view';
import { redo, undo, undoDepth, redoDepth } from '@codemirror/commands';
import { settleComposition } from '../editor/composition';
import {
  ComposedText,
  composedObservers,
  composedWaits,
  dragLook,
  lostParts,
  openSession,
  retarget,
  settleComposed,
  writeWaiting,
  type Composed,
} from './composedText';
import type { FormatAttrs, FormatRun } from './format';
import { CLIP_FORMAT_TYPE } from './clip';
import { dragField, dragHandlers } from './editFilter';
import { formatField } from './formatField';
import { clickCheckbox } from './listExtension';
import { TestEditor } from './testEditor';
import { viewWatch } from './viewWatch';

const APPLE = 'Apple Computer, Inc.';
type InputHandler = Parameters<typeof EditorView.inputHandler.of>[0];
/** Every microtask and every task of no delay queued so far. */
const tick = (): Promise<void> => new Promise((done) => setTimeout(done, 0));
/** Microtasks only. */
async function micro(): Promise<void> {
  for (let i = 0; i < 8; i += 1) {
    await Promise.resolve();
  }
}

interface FakeNode {
  nodeType: number;
  inside: boolean;
  /** Where its first character is in the document. */
  start: number;
  data: string;
  deleteData(offset: number, count: number): void;
}
function node(nodeType: number, start = 0, data = '', inside = true): FakeNode {
  return {
    nodeType,
    start,
    data,
    inside,
    deleteData(offset, count) {
      this.data = this.data.slice(0, offset) + this.data.slice(offset + count);
    },
  };
}
/** A text node of what is drawn: one for each line. */
class DrawnText {
  readonly nodeType = 3;
  constructor(
    readonly data: string,
    readonly from: number,
  ) {}
  get to(): number {
    return this.from + this.data.length;
  }
}
class Drawn {
  readonly nodeType = 1;
  childNodes: (Drawn | DrawnText)[] = [];
  private readonly set = new Map<string, string>();
  readonly style = {
    cssText: '',
    setProperty: (name: string, value: string): void => {
      this.set.set(name, value);
    },
  };
  constructor(
    readonly from = 0,
    readonly to = 0,
  ) {}
  cloneNode(): Drawn {
    return new Drawn(this.from, this.to);
  }
  appendChild(child: Drawn | DrawnText): void {
    this.childNodes.push(child);
  }
  remove(): void {}
  get innerHTML(): string {
    return this.childNodes
      .map((child) => {
        if (child instanceof DrawnText) {
          return child.data;
        }
        const style = [...child.set]
          .filter(([, value]) => value !== '')
          .map(([name, value]) => `${name}:${value}`);
        return `<div style="${style.join(';')}">${child.innerHTML}</div>`;
      })
      .join('');
  }
}
/** An event that can be stopped, and copied from another of its kind. */
class Sent {
  stopped = false;
  defaultPrevented = false;
  target: unknown;
  dataTransfer: unknown;
  clipboardData: unknown;
  constructor(
    readonly type: string,
    readonly init: object = {},
  ) {
    const { target, dataTransfer, clipboardData } = init as Sent;
    this.target = target;
    this.dataTransfer = dataTransfer;
    this.clipboardData = clipboardData;
  }
  stopImmediatePropagation(): void {
    this.stopped = true;
  }
  preventDefault(): void {
    this.defaultPrevented = true;
  }
}
/** A node in the content that the writing can take out of it. */
class Dragged {
  inside = true;
  private readonly heard = new Map<
    string,
    { listener: (event: object) => void; once: boolean }
  >();
  addEventListener(
    type: string,
    listener: (event: object) => void,
    options: { once?: boolean } = {},
  ): void {
    this.heard.set(type, { listener, once: options.once === true });
  }
  fire(event: Sent): void {
    const heard = this.heard.get(event.type);
    if (heard?.once) {
      this.heard.delete(event.type);
    }
    event.target = this;
    heard?.listener(event);
  }
}
type Listener = (event: object) => void;
interface Heard {
  listener: Listener;
  capture: boolean;
}
interface Options {
  runs?: FormatRun[];
  full?: boolean;
  webkit?: boolean;
}
type Range = [number, number?];
interface StepOptions {
  /** The engine's selection in the new text. */
  anchor?: number;
  head?: number;
  /** The composed node as CodeMirror found it. */
  node?: { from: number; to: number };
  /** False: the engine does not select the composed text before the step. */
  select?: boolean;
  /** The input method commits the text. */
  confirm?: boolean;
}
/** An editor with the plugin, and the events an engine sends it. */
class Page {
  readonly editor: TestEditor;
  readonly view: EditorView;
  readonly plugin: ComposedText;
  readonly log: Transaction[] = [];
  readonly content = node(1);
  composing = false;
  active = true;
  composed: Composed | null = null;
  /** What the plugin asks of CodeMirror, in order. */
  readonly calls: string[] = [];
  /** The transactions that a filter saw. */
  readonly filtered: Transaction[] = [];
  selection: {
    anchorNode: FakeNode;
    anchorOffset: number;
    focusNode: FakeNode;
    focusOffset: number;
  } | null = null;
  private readonly listeners = new Map<string, Heard[]>();
  private readonly lock = new Compartment();
  private readonly contentDOM: object;
  readonly scroller = { inside: false, matches: () => false };
  /** What the content hears of the events sent to it anew. */
  readonly copies: Sent[] = [];
  /** What is listened to on the document. */
  readonly onDocument: string[] = [];
  onContent: (event: Sent) => void = () => {};
  onDispatch: () => void = () => {};
  /** What CodeMirror reads of the DOM in a `flush`. */
  onFlush: () => void = () => {};
  /** The size the composed text is drawn in; CodeMirror's own after an
   *  update. */
  size = '';
  private lines: { state: EditorState; drawn: Drawn[] } | null = null;

  constructor(doc: string, ranges: Range[], main = 0, options: Options = {}) {
    vi.stubGlobal('navigator', { vendor: options.webkit ? APPLE : '' });
    this.editor = new TestEditor(doc, {
      format: { runs: options.runs ?? [] },
      full: options.full ?? true,
      extensions: [
        this.lock.of([]),
        viewWatch,
        EditorState.transactionFilter.of((tr) => {
          this.filtered.push(tr);
          return tr;
        }),
      ],
    });
    this.editor.dispatch({ selection: selectionOf(ranges, main) });
    const listen = (
      type: string,
      listener: Listener,
      capture = false,
    ): void => {
      const heard = this.listeners.get(type) ?? [];
      // As the DOM: the same one is added once.
      if (heard.some((h) => h.listener === listener && h.capture === capture)) {
        return;
      }
      this.listeners.set(type, [...heard, { listener, capture }]);
    };
    // As the DOM: a listener goes only when `capture` is the same too.
    const unlisten = (
      type: string,
      listener: Listener,
      capture = false,
    ): void => {
      this.listeners.set(
        type,
        (this.listeners.get(type) ?? []).filter(
          (h) => h.listener !== listener || h.capture !== capture,
        ),
      );
    };
    const page = (): Page => this;
    this.contentDOM = {
      contains: (target: object) =>
        target === this.contentDOM || (target as FakeNode).inside === true,
      ownerDocument: {
        addEventListener: (
          type: string,
          listener: Listener,
          capture?: boolean,
        ) => {
          this.onDocument.push(type);
          listen(type, listener, capture);
        },
        removeEventListener: unlisten,
        getSelection: () => this.selection,
        createElement: () => new Drawn(),
        createTextNode: (data: string) => new DrawnText(data, 0),
        createRange: () => {
          const ends: [number, Drawn | DrawnText, number][] = [];
          return {
            setStart: (at: DrawnText, offset: number) => {
              ends[0] = [at.from + offset, at, offset];
            },
            setEnd: (at: DrawnText, offset: number) => {
              ends[1] = [at.from + offset, at, offset];
            },
            get startContainer() {
              return ends[0]![1];
            },
            get startOffset() {
              return ends[0]![2];
            },
            get endContainer() {
              return ends[1]![1];
            },
            get endOffset() {
              return ends[1]![2];
            },
            intersectsNode: (at: Drawn | DrawnText) =>
              at.from <= ends[1]![0] && at.to >= ends[0]![0],
            getBoundingClientRect: () => ({ left: 10 * ends[0]![0], top: 5 }),
          };
        },
      },
      get childNodes() {
        return page().drawn();
      },
      clientWidth: 200,
      dispatchEvent: (event: Sent) => {
        event.target = this.contentDOM;
        this.copies.push(event);
        this.onContent(event);
        return !event.defaultPrevented;
      },
    };
    vi.stubGlobal('getComputedStyle', () => ({
      getPropertyValue: (name: string) =>
        name === 'font-size' ? this.size : '',
    }));
    this.view = {
      get state() {
        return page().editor.state;
      },
      get compositionStarted() {
        return page().composing;
      },
      root: {
        get activeElement() {
          return page().active ? page().contentDOM : null;
        },
      },
      dom: {
        addEventListener: listen,
        removeEventListener: unlisten,
        appendChild: () => {},
      },
      contentDOM: this.contentDOM,
      scrollDOM: this.scroller,
      domAtPos: (pos: number) => {
        const line =
          page().drawn()[page().editor.state.doc.lineAt(pos).number - 1]!;
        const text = line.childNodes[0] as DrawnText;
        return { node: text, offset: pos - text.from };
      },
      lineBlockAt: (pos: number) => page().editor.state.doc.lineAt(pos),
      posAtDOM: (at: FakeNode, offset: number) => at.start + offset,
      inputState: {
        lastFocusTime: 0,
        get composed() {
          return page().composed;
        },
        set composed(value: Composed | null) {
          page().composed = value;
        },
      },
      observer: {
        flush: () => {
          this.calls.push('flush');
          this.onFlush();
        },
        ignore: (run: () => void) => {
          this.calls.push('ignore');
          run();
          this.calls.push('ignored');
        },
        readSelectionRange: () => {
          this.calls.push('read selection');
        },
      },
      dispatch: (...specs: (Transaction | TransactionSpec)[]) => {
        this.calls.push('dispatch');
        this.dispatch(...specs);
        this.onDispatch();
      },
      plugin: () => page().plugin,
    } as unknown as EditorView;
    this.plugin = new ComposedText(this.view);
  }

  dispatch(...specs: (Transaction | TransactionSpec)[]): void {
    const startState = this.editor.state;
    const tr =
      specs.length === 1 && 'startState' in specs[0]!
        ? (specs[0] as Transaction)
        : startState.update(...(specs as TransactionSpec[]));
    this.editor.dispatch(tr);
    // As CodeMirror writes its selection into the DOM of a focused editor.
    const { anchor, head } = tr.state.selection.main;
    if (this.active && (tr.docChanged || tr.selection !== undefined)) {
      this.select(anchor, head);
    }
    this.log.push(tr);
    this.plugin.update({
      transactions: [tr],
      state: tr.state,
      startState,
    } as unknown as ViewUpdate);
  }

  private drawn(): Drawn[] {
    const { state } = this.editor;
    if (this.lines?.state !== state) {
      const drawn = Array.from({ length: state.doc.lines }, (_, i) => {
        const line = state.doc.line(i + 1);
        const made = new Drawn(line.from, line.to);
        made.appendChild(new DrawnText(line.text, line.from));
        return made;
      });
      this.lines = { state, drawn };
    }
    return this.lines.drawn;
  }

  get doc(): string {
    return this.editor.doc;
  }
  get runs(): FormatRun[] {
    return this.editor.format.runs;
  }
  get ranges(): [number, number][] {
    return this.editor.state.selection.ranges.map((r) => [r.anchor, r.head]);
  }
  get head(): number {
    return this.editor.state.selection.main.head;
  }

  lockNote(locked: boolean): void {
    this.dispatch({
      effects: this.lock.reconfigure(
        locked ? EditorState.readOnly.of(true) : [],
      ),
    });
  }

  select(anchor: number, head = anchor): void {
    this.selection = {
      anchorNode: this.content,
      anchorOffset: anchor,
      focusNode: this.content,
      focusOffset: head,
    };
  }

  selectIn(text: FakeNode, anchor: number, head = anchor): void {
    this.selection = {
      anchorNode: text,
      anchorOffset: anchor,
      focusNode: text,
      focusOffset: head,
    };
  }

  fire(type: string, init: object = {}): void {
    const event = { type, target: this.contentDOM, ...init };
    for (const { listener } of this.listeners.get(type) ?? []) {
      listener(event);
    }
  }
  /** An event that the listeners can stop. */
  deliver(event: Sent): Sent {
    for (const { listener } of this.listeners.get(event.type) ?? []) {
      if (!event.stopped) {
        listener(event);
      }
    }
    return event;
  }
  /** A mouse event in the content, the button up at `mouseup`. */
  mouse(type: string, init: object = {}): void {
    this.fire(type, {
      target: this.content,
      detail: 1,
      button: 0,
      buttons: type === 'mouseup' ? 0 : 1,
      ...init,
    });
  }
  /** A press in the content and the caret CodeMirror sets for it. */
  click(pos: number): void {
    this.mouse('mousedown');
    this.dispatch({ selection: { anchor: pos }, userEvent: 'select.pointer' });
    this.mouse('mouseup');
  }
  /** What is listened to, `^` for those in the capture phase. */
  listening(): string[] {
    return [...this.listeners].flatMap(([type, heard]) =>
      heard.map((h) => (h.capture ? `^${type}` : type)),
    );
  }
  hears(type: string): boolean {
    return (this.listeners.get(type)?.length ?? 0) > 0;
  }
  /** `beforeinput` alone: the text is announced and nothing has changed. */
  announce(data: string, inputType = 'insertCompositionText'): void {
    this.fire('beforeinput', { inputType, data });
  }
  /** A step over other text than the engine's place. */
  async takeOther(
    from: number,
    to: number,
    text: string,
    options: StepOptions = {},
  ): Promise<void> {
    if (!this.composing) {
      this.compositionstart();
    }
    this.select(from, to);
    this.send('insertCompositionText', text, { ...options, select: false });
    await micro();
  }

  compositionstart(): void {
    this.fire('compositionstart');
    composedObservers.compositionstart({} as Event, this.view);
    // CodeMirror's own handler.
    if (!this.composing) {
      const { state } = this.editor;
      const { main, ranges } = state.selection;
      if (
        !main.empty &&
        !state.readOnly &&
        state.doc.lineAt(main.from).number !== state.doc.lineAt(main.to).number
      ) {
        this.dispatch({
          changes: ranges.filter((r) => !r.empty),
          userEvent: 'input',
        });
      }
      this.composing = true;
    }
  }

  compositionend(): void {
    composedObservers.compositionend({} as Event, this.view);
    this.composing = false;
  }
  /** An end with a text that the input method brings about itself: Chromium
   *  sends `textInput` for it first. Without that the plugin waits. */
  ended(): void {
    this.fire('textInput');
    this.compositionend();
  }
  /** CodeMirror reads the DOM change, the patched part and its input handler. */
  read(range: SelectionRange, found?: { from: number; to: number }): boolean {
    if (this.composed !== null) {
      this.composed.sel = range;
      this.composed.node = found ?? null;
    }
    return this.plugin.take(true);
  }
  /** One announced text, up to the `input` event, with no task in between. */
  send(inputType: string, text: string, options: StepOptions = {}): void {
    const main = this.plugin.session?.main ?? this.editor.state.selection.main;
    if (options.select !== false) {
      this.select(main.from, main.to);
    }
    const data = inputType.startsWith('delete') ? null : text;
    this.fire('beforeinput', { inputType, data });
    // Chromium sends `textInput` ahead of the change for a committed text, and
    // after the deletion for an end with none.
    const emptied =
      inputType === 'insertCompositionText' && text === '' && !vendorIsApple();
    if (options.confirm === true && !emptied) {
      this.fire('textInput', { data: text });
    }
    const now = this.plugin.session?.main;
    if (now !== undefined) {
      const head = now.from + (options.head ?? text.length);
      const anchor = now.from + (options.anchor ?? options.head ?? text.length);
      const changed = text !== this.doc.slice(now.from, now.to);
      this.select(anchor, head);
      // With a listener the microtasks run here and read the deletion.
      const between = emptied && this.hears('textInput');
      if (emptied) {
        this.fire('textInput', { data: '' });
      }
      if (changed) {
        this.read(EditorSelection.range(anchor, head), options.node);
      }
      if (between) {
        // The engine then selects by the offsets it counted before, and
        // CodeMirror reads that.
        this.select(anchor, head);
        const { main } = this.editor.state.selection;
        if (main.anchor !== anchor || main.head !== head) {
          this.dispatch({
            selection: { anchor, head },
            userEvent: 'select',
          });
        }
      }
    }
    this.fire('input', { inputType, data });
  }
  /** A composition step: the start first when none runs. */
  async step(text: string, options: StepOptions = {}): Promise<void> {
    if (!this.composing) {
      this.compositionstart();
    }
    this.send('insertCompositionText', text, options);
    await micro();
  }
  /** The end in the order of the engine. */
  async commit(text: string): Promise<void> {
    if (vendorIsApple()) {
      this.send('deleteCompositionText', '');
      await micro();
      this.send('insertFromComposition', text);
      await micro();
    } else {
      await this.step(text, { confirm: true });
    }
    this.compositionend();
    await micro();
  }

  async cancel(): Promise<void> {
    this.send(
      vendorIsApple() ? 'deleteCompositionText' : 'insertCompositionText',
      '',
    );
    await micro();
    this.compositionend();
    await micro();
  }

  keydown(isComposing: boolean, keyCode: number): void {
    this.fire('keydown', { isComposing, keyCode });
  }

  blur(): void {
    this.active = false;
    this.fire('blur');
  }

  focus(): void {
    this.active = true;
    this.fire('focus');
  }
  /** A selection CodeMirror puts in: the engine's caret, or a click. */
  caret(pos: number, userEvent = 'select'): void {
    this.dispatch({ selection: { anchor: pos }, userEvent });
  }

  type(text: string): void {
    this.fire('keydown', { isComposing: false, keyCode: 65 });
    this.fire('beforeinput', { inputType: 'insertText', data: text });
    this.dispatch(this.editor.state.replaceSelection(text), {
      userEvent: 'input.type',
    });
  }

  undo(): void {
    undo(this.target());
  }

  redo(): void {
    redo(this.target());
  }

  private target(): {
    state: EditorState;
    dispatch: (tr: Transaction) => void;
  } {
    return { state: this.editor.state, dispatch: (tr) => this.dispatch(tr) };
  }
}
function vendorIsApple(): boolean {
  return navigator.vendor === APPLE;
}
function selectionOf(ranges: Range[], main: number): EditorSelection {
  return EditorSelection.create(
    ranges.map(([from, to]) => EditorSelection.range(from, to ?? from)),
    main,
  );
}
afterEach(() => vi.unstubAllGlobals());

// The rules, from characters alone.
const KEYS = ['font', 'size', 'bold', 'italic'] as const;
function key(attrs: FormatAttrs | undefined): string {
  const values = KEYS.map((name) => attrs?.[name] ?? null);
  return values.every((value) => value === null) ? '' : JSON.stringify(values);
}
function chars(runs: readonly FormatRun[], length: number): string[] {
  const out = Array<string>(length).fill('');
  for (const run of runs) {
    for (let i = run.from; i < run.to; i += 1) {
      out[i] = key(run);
    }
  }
  return out;
}
interface Note {
  doc: string;
  chars: string[];
}
function note(doc: string, runs: readonly FormatRun[] = []): Note {
  return { doc, chars: chars(runs, doc.length) };
}
/** `text` composed over each range: its old format when it is the old text,
 *  else that of the first selected character, a caret's that of the one before.
 */
function composedOver(
  before: Note,
  ranges: Range[],
  text: string,
): Note & { carets: number[] } {
  let doc = '';
  const out: string[] = [];
  const carets: number[] = [];
  let at = 0;
  const sorted = ranges
    .map(([from, to]) => [from, to ?? from] as const)
    .sort((a, b) => a[0] - b[0]);
  for (const [from, to] of sorted) {
    doc += before.doc.slice(at, from);
    out.push(...before.chars.slice(at, from));
    const attrs =
      from < to ? before.chars[from]! : (before.chars[from - 1] ?? '');
    out.push(
      ...(text === before.doc.slice(from, to)
        ? before.chars.slice(from, to)
        : Array<string>(text.length).fill(attrs)),
    );
    doc += text;
    carets.push(doc.length);
    at = to;
  }
  return {
    doc: doc + before.doc.slice(at),
    chars: [...out, ...before.chars.slice(at)],
    carets: [...new Set(carets)],
  };
}
function expectNote(page: Page, want: Note): void {
  expect(page.doc).toBe(want.doc);
  expect(chars(page.runs, page.doc.length)).toEqual(want.chars);
}
const carets = (positions: number[]): [number, number][] =>
  positions.map((p) => [p, p]);
const BOLD = { bold: true };
const ITALIC = { italic: true };

describe('one range', () => {
  const doc = 'abcdefgh';
  const runs: FormatRun[] = [
    { from: 2, to: 5, ...BOLD },
    { from: 5, to: 7, ...ITALIC },
  ];
  const cases: [string, Range][] = [
    ['over a run', [2, 5]],
    ['the start of a run', [2, 3]],
    ['the end of a run', [4, 5]],
    ['inside a run', [3, 4]],
    ['two runs', [3, 6]],
    ['a caret ahead of a run', [2]],
    ['a caret at the end of a run', [5]],
    ['a caret at the end of the last', [7]],
    ['a caret at the start of the note', [0]],
  ];
  const endings: [string, (page: Page) => Promise<string>][] = [
    [
      'commit in one step',
      async (page) => {
        await page.step('か');
        await page.commit('か');
        return 'か';
      },
    ],
    [
      'commit in two steps',
      async (page) => {
        await page.step('k');
        await page.step('か');
        await page.step('かい');
        await page.commit('会');
        return '会';
      },
    ],
    [
      'cancel',
      async (page) => {
        await page.step('か');
        await page.cancel();
        return '';
      },
    ],
  ];
  for (const webkit of [false, true]) {
    for (const [name, range] of cases) {
      for (const [end, run] of endings) {
        it(`${name}, ${end}${webkit ? ', WebKit' : ''}`, async () => {
          const page = new Page(doc, [range], 0, { runs, webkit });
          const text = await run(page);
          const want = composedOver(note(doc, runs), [range], text);
          expectNote(page, want);
          expect(page.ranges).toEqual(carets(want.carets));
          expect(page.plugin.session).toBeNull();
          expect(page.composed).toBeNull();
          if (want.doc !== doc) {
            page.undo();
            expectNote(page, note(doc, runs));
            page.redo();
            expectNote(page, want);
          }
        });
      }
    }
    it(`gives the old format to the old text again${webkit ? ', WebKit' : ''}`, async () => {
      const page = new Page(doc, [[3, 6]], 0, { runs, webkit });
      await page.step('か');
      expectNote(page, composedOver(note(doc, runs), [[3, 6]], 'か'));
      await page.step('def');
      expectNote(page, note(doc, runs));
      await page.commit('def');
      expectNote(page, note(doc, runs));
    });
  }
  it('keeps runs that are right in the free edition', async () => {
    const page = new Page(doc, [[2, 5]], 0, { runs, full: false });
    await page.step('かい');
    await page.commit('会');
    expectNote(page, composedOver(note(doc, runs), [[2, 5]], '会'));
  });

  it('keeps the format around text the engine took over', async () => {
    // A caret, and the engine takes four characters: a plain one, two bold and
    // one more bold one, of which the middle is replaced.
    const page = new Page(doc, [[6]], 0, { runs, webkit: false });
    page.compositionstart();
    page.select(1, 5);
    page.send('insertCompositionText', 'bXYe', { select: false });
    await micro();
    const want = note(doc, runs);
    const bold = key(BOLD);
    expect(page.doc).toBe('abXYefgh');
    // Between equal ends: the format of the first character replaced.
    expect(chars(page.runs, 8)).toEqual([
      '',
      '',
      bold,
      bold,
      want.chars[4],
      want.chars[5],
      want.chars[6],
      '',
    ]);
    // Replacing none of the old text: that of the one before, here plain, not
    // that of the bold one after.
    await page.step('bXcde');
    expect(page.doc).toBe('abXcdefgh');
    expect(chars(page.runs, 9).slice(1, 6)).toEqual(['', '', bold, bold, bold]);
  });

  it('gives text put between two formats that of the one before', async () => {
    const page = new Page(doc, [[6]], 0, { runs });
    // `ef`, bold then italic, becomes `eXf`.
    await page.takeOther(4, 6, 'eXf');
    const b = key(BOLD);
    const i = key(ITALIC);
    expect(page.doc).toBe('abcdeXfgh');
    expect(chars(page.runs, 9)).toEqual(['', '', b, b, b, b, i, i, '']);
  });

  it('gives text put ahead that of the first character taken', async () => {
    const page = new Page(doc, [[6]], 0, { runs });
    // Nothing is before it: `cd`, bold, becomes `Xcd`.
    await page.takeOther(2, 4, 'Xcd');
    const b = key(BOLD);
    const i = key(ITALIC);
    expect(page.doc).toBe('abXcdefgh');
    expect(chars(page.runs, 9)).toEqual(['', '', b, b, b, b, i, i, '']);
  });
});

describe('several carets in one node', () => {
  const cases: [string, FormatRun[], Range[], number][] = [
    ['明日は会議です', [{ from: 3, to: 5, ...BOLD }], [[3], [5]], 0],
    ['あいいあ', [], [[0], [3]], 0],
    ['ああああ', [], [[1], [4]], 0],
  ];
  for (const webkit of [false, true]) {
    for (const [doc, runs, ranges, main] of cases) {
      for (const at of [main, 1]) {
        it(`${doc}, main ${at}${webkit ? ', WebKit' : ''}`, async () => {
          const page = new Page(doc, ranges, at, { runs, webkit });
          const place = ranges[at]![0];
          await page.step('かい');
          // Only the engine's place is written while it may go on.
          expectNote(page, composedOver(note(doc, runs), [[place]], 'かい'));
          await page.step('かいぎ');
          expectNote(page, composedOver(note(doc, runs), [[place]], 'かいぎ'));
          await page.commit('会議');
          const want = composedOver(note(doc, runs), ranges, '会議');
          expectNote(page, want);
          expect(page.ranges).toEqual(carets(want.carets));
          page.undo();
          expectNote(page, note(doc, runs));
          page.redo();
          expectNote(page, want);
        });
      }
    }
  }
  it('writes a caret on another line at once', async () => {
    const page = new Page('ab\ncd', [[1], [4]]);
    await page.step('か');
    expect(page.doc).toBe('aかb\ncかd');
    expect(page.ranges).toEqual(carets([2, 6]));
  });

  it('holds back a caret in the composed node of CodeMirror only', async () => {
    const page = new Page('abcd', [[1], [3]]);
    // The node is what the engine types into; the other caret is outside it.
    await page.step('か', { node: { from: 0, to: 3 } });
    expect(page.doc).toBe('aかbcかd');
    const held = new Page('abcd', [[1], [3]]);
    await held.step('か', { node: { from: 0, to: 5 } });
    expect(held.doc).toBe('aかbcd');
  });
});

describe('selected lines at the start', () => {
  const states: [string, Range[]][] = [
    [
      'あい\nうえ',
      [
        [0, 1],
        [1, 4],
      ],
    ],
    [
      'ab\ncd\nef',
      [
        [1, 4],
        [4, 7],
      ],
    ],
    ['ab\ncd\n会議', [[1, 4], [8]]],
    [
      '8. \n9. い\n10. あ\nxyz',
      [
        [5, 10],
        [17, 18],
      ],
    ],
  ];
  for (const webkit of [false, true]) {
    for (const [doc, ranges] of states) {
      for (const main of [0, 1]) {
        it(`${JSON.stringify(doc)}, main ${main}${webkit ? ', WebKit' : ''}`, async () => {
          const page = new Page(doc, ranges, main, { webkit });
          const [from, to = from] = ranges[main]!;
          const crosses = doc.slice(from, to).includes('\n');
          page.compositionstart();
          // Only the main range goes, and only when it is over lines.
          expect(page.doc).toBe(
            crosses ? doc.slice(0, from) + doc.slice(to) : doc,
          );
          if (crosses) {
            expect(page.head).toBe(from);
            expect(page.editor.state.selection.main.empty).toBe(true);
          }
          await page.step('か');
          await page.commit('か');
          const want = composedOver(note(doc), ranges, 'か');
          expectNote(page, want);
          expect(page.ranges).toEqual(carets(want.carets));
          page.undo();
          expect(page.doc).toBe(doc);
          page.redo();
          expect(page.doc).toBe(want.doc);
        });
      }
    }
  }
  it('leaves a range that touches the main caret out of the selection', () => {
    const page = new Page(
      'あい\nうえ',
      [
        [0, 1],
        [1, 4],
      ],
      1,
    );
    page.compositionstart();
    expect(page.ranges).toEqual([[1, 1]]);
    expect(page.plugin.session?.places).toHaveLength(2);
  });

  it('keeps the engine caret at the front as the main range', async () => {
    const page = new Page(
      'あいう',
      [
        [0, 1],
        [1, 2],
      ],
      1,
    );
    await page.step('か', { head: 0 });
    expect(page.ranges).toEqual([[1, 1]]);
    expect(page.doc).toBe('あかう');
    await page.commit('か');
    expect(page.doc).toBe('かかう');
  });

  for (const webkit of [false, true]) {
    const engine = webkit ? ', WebKit' : '';

    it(`puts the caret behind a marker composed over itself${engine}`, async () => {
      const doc = '9. あああい\n10. あ';
      const page = new Page(doc, [[1, 4]], 0, { webkit });
      await page.step('あ');
      await page.commit('. あ');
      expect(page.doc).toBe(doc);
      expect(page.ranges).toEqual([[4, 4]]);
    });

    it(`formats as the first selected character over two lines${engine}`, async () => {
      const doc = '8. \n9. い\n10. あ\nxyz';
      const runs: FormatRun[] = [
        { from: 5, to: 6, ...BOLD },
        { from: 7, to: 9, ...ITALIC },
      ];
      const page = new Page(doc, [[5, 10]], 0, { runs, webkit });
      await page.step('か');
      await page.commit('か');
      const want = composedOver(note(doc, runs), [[5, 10]], 'か');
      expectNote(page, want);
      expect(page.doc).toBe('8. \n9か0. あ\nxyz');
      expect(page.ranges).toEqual([[6, 6]]);
      page.undo();
      expectNote(page, note(doc, runs));
    });
  }

  it('ticks the box pressed while lines are being composed over', async () => {
    const doc = 'ab\ncd\n- [ ] x\n- [ ] y';
    const page = new Page(doc, [[1, 4], [5]]);
    await page.step('か');
    // The delete at the start has brought the lines up by one.
    const { view } = page.editor;
    let ended = (): void => {};
    page.editor.composing = true;
    Object.assign(view, {
      inputState: (page.view as unknown as { inputState: object }).inputState,
      plugin: () => page.plugin,
      contentDOM: {
        addEventListener: (_type: string, done: () => void) => (ended = done),
        removeEventListener: () => {},
        blur: () => {
          page.compositionend();
          page.editor.composing = false;
          page.blur();
          ended();
        },
      },
      focus: () => page.focus(),
      dispatch: (spec: TransactionSpec) => page.dispatch(spec),
    });
    await clickCheckbox(view, page.doc.indexOf('[ ] x') + 1);
    expect(page.doc).toBe('aかdか\n- [x] x\n- [ ] y');
  });

  it('writes nothing ahead of a tick while nothing waits', async () => {
    const page = new Page('abcd', [[1], [3]]);
    await page.step('か');
    writeWaiting(page.view);
    expect(page.doc).toBe('aかbcd');
    expect(page.plugin.session).not.toBeNull();
  });
});

describe('the selection', () => {
  it('follows a step that repeats the text with the caret moved', async () => {
    const page = new Page('ab', [[1]]);
    await page.step('かい');
    await page.step('かい', { head: 1 });
    expect(page.ranges).toEqual([[2, 2]]);
    await page.commit('かい');
    expect(page.doc).toBe('aかいb');
  });

  it('is made of the places when CodeMirror puts one range in', async () => {
    const page = new Page('ab\ncd', [[1], [4]]);
    await page.step('か');
    await page.commit('か');
    await page.step('き');
    page.caret(2);
    await page.step('きく');
    expect(page.doc).toBe('aかきくb\ncかきくd');
    expect(page.ranges).toEqual(carets([4, 10]));
  });

  for (const heard of [true, false]) {
    it(`is a caret after a WebKit step selected whole, ${heard ? 'the caret heard' : 'not heard'}`, async () => {
      const page = new Page('ab', [[1]], 0, { webkit: true });
      await page.step('かい', { anchor: 0, head: 2 });
      expect(page.ranges).toEqual([[1, 3]]);
      if (heard) {
        page.caret(3);
      }
      page.blur();
      page.selection = null;
      await tick();
      expect(page.ranges).toEqual([[3, 3]]);
      page.focus();
      await tick();
      expect(page.plugin.session).toBeNull();
      page.type('Z');
      expect(page.doc).toBe('aかいZb');
    });
  }
  it('is a caret once the content is not the active element', async () => {
    const page = new Page('ab', [[1]], 0, { webkit: true });
    await page.step('かい', { anchor: 0, head: 2 });
    page.blur();
    // The selection stays in the content: the composition may go on.
    await tick();
    expect(page.plugin.session).not.toBeNull();
    expect(page.ranges).toEqual([[3, 3]]);
  });

  it('is a caret once the session is over', async () => {
    const page = new Page('ab', [[1]]);
    await page.step('かい', { anchor: 0, head: 2 });
    page.ended();
    await micro();
    expect(page.ranges).toEqual([[3, 3]]);
  });

  it('gives a place that is not written a caret at its end', async () => {
    const page = new Page(
      'abcd ef',
      [
        [0, 1],
        [2, 4],
      ],
      1,
    );
    await page.step('かかか', { node: { from: 0, to: 9 } });
    expect(page.ranges).toEqual(carets([1, 5]));
  });

  it('puts the caret of a followed place at the head of the engine one', async () => {
    const page = new Page('ab\ncd', [[1], [4]]);
    await page.step('かい', { head: 1 });
    expect(page.doc).toBe('aかいb\ncかいd');
    expect(page.ranges).toEqual(carets([2, 7]));
  });

  it('gives a place no longer followed a caret at its end', async () => {
    const page = new Page('ab\nxy', [[2], [5]]);
    await page.step('か');
    // The engine takes `ab`, and ahead of the other caret is `xy`.
    await page.takeOther(0, 2, 'XYZ', { head: 0 });
    expect(page.doc).toBe('XYZか\nxyか');
    expect(page.ranges).toEqual(carets([0, 8]));
  });
});

describe('what is written', () => {
  it('holds back a place over lines that shares one with the main', async () => {
    for (const [main, other] of [
      [0, [1, 4]],
      [5, [1, 4]],
    ] as [number, Range][]) {
      const page = new Page('ab\ncd\nef', [[main], other], 0);
      // The node of the engine is far from both.
      await page.step('か', { node: { from: 8, to: 8 } });
      expect(page.doc).toBe(
        composedOver(note('ab\ncd\nef'), [[main]], 'か').doc,
      );
    }
  });

  it('writes a place over lines that shares none with the main', async () => {
    const page = new Page('ab\ncd\nef', [[1, 4], [7]], 1);
    await page.step('か');
    expect(page.doc).toBe('aかd\neかf');
  });

  it('writes a place over lines below the main line at once', async () => {
    const page = new Page('ab\ncd\nef', [[1], [4, 7]]);
    await page.step('か', { node: { from: 0, to: 3 } });
    expect(page.doc).toBe('aかb\ncかf');
  });

  it('writes only the part that differs', async () => {
    const page = new Page('ab', [[1]]);
    await page.step('かい');
    await page.step('かいぎ');
    const written: [number, number, string][] = [];
    page.log
      .at(-1)!
      .changes.iterChanges((from, to, _from, _to, text) =>
        written.push([from, to, text.toString()]),
      );
    expect(written).toEqual([[3, 3, 'ぎ']]);
  });

  it('sets no format when the mapped runs are right already', async () => {
    const runs = [{ from: 0, to: 1, ...BOLD }];
    const page = new Page('ab', [[1]], 0, { runs });
    await page.step('か');
    expect(page.log.at(-1)!.effects).toHaveLength(0);
    expect(page.runs).toEqual([{ from: 0, to: 2, ...BOLD }]);
  });

  it('dispatches nothing when the note has what the session says', async () => {
    const page = new Page('ab', [[1]]);
    await page.step('かい');
    const count = page.log.length;
    await page.step('かい');
    expect(page.log).toHaveLength(count);
  });

  it('keeps a selection alone out of the history and the view still', async () => {
    const page = new Page('ab', [[1]]);
    await page.step('かい');
    expect(page.log.at(-1)?.scrollIntoView).toBe(true);
    await page.step('かい', { head: 1 });
    const tr = page.log.at(-1)!;
    expect(tr.docChanged).toBe(false);
    expect(tr.annotation(Transaction.addToHistory)).toBe(false);
    expect(tr.annotation(Transaction.userEvent)).toBeUndefined();
    expect(tr.scrollIntoView).toBe(false);
  });

  it('records a selection at the start of the note soon after a focus', async () => {
    const page = new Page('ab', [[1]]);
    const { inputState } = page.view as unknown as {
      inputState: { lastFocusTime: number };
    };
    await page.step('か');
    inputState.lastFocusTime = Date.now();
    await page.step('かい');
    expect(inputState.lastFocusTime).toBe(0);
  });
});

describe('the engine takes other text', () => {
  it('leaves a caret that has other text where the engine goes', async () => {
    const page = new Page('今日は晴れ\n明日', [[5], [8]], 0);
    page.compositionstart();
    page.select(3, 5);
    page.send('insertCompositionText', '晴れた', { select: false });
    await micro();
    expect(page.doc).toBe('今日は晴れた\n明日');
    expect(page.ranges).toEqual(carets([6, 9]));
    await page.commit('晴れた');
    expect(page.doc).toBe('今日は晴れた\n明日');
    await page.step('か');
    await page.commit('か');
    expect(page.doc).toBe('今日は晴れたか\n明日か');
  });

  it('drops a caret that stands in what is replaced', async () => {
    const page = new Page('今日は晴れ', [[3], [5]], 0);
    // The caret at 5 ends what is taken. With the engine's caret at the front,
    // one that stayed would show.
    await page.takeOther(3, 5, '晴れた', { head: 0 });
    expect(page.ranges).toEqual([[3, 3]]);
    expect(page.plugin.session?.places).toHaveLength(1);
    await page.commit('晴れた');
    await page.step('か');
    await page.commit('か');
    expect(page.doc).toBe('今日は晴れたか');
  });

  it('takes a caret along when the same text is at the same distance', async () => {
    const page = new Page('晴れ 晴れ', [[2], [5]], 1);
    page.compositionstart();
    page.select(3, 5);
    page.send('insertCompositionText', '腫れ', { select: false });
    await micro();
    await page.commit('腫れ');
    expect(page.doc).toBe('腫れ 腫れ');
    expect(page.ranges).toEqual(carets([2, 5]));
  });

  it('does not take a caret whose text is another', async () => {
    const page = new Page('明日 晴れ', [[2], [5]], 1);
    page.compositionstart();
    page.select(3, 5);
    page.send('insertCompositionText', '腫れ', { select: false });
    await micro();
    await page.commit('腫れ');
    expect(page.doc).toBe('明日 腫れ');
    expect(page.ranges).toEqual(carets([2, 5]));
  });

  for (const other of [3, 2]) {
    it(`does not take a caret whose text would ${other === 3 ? 'overlap' : 'touch'}, from ${other}`, async () => {
      const page = new Page('ああああ', [[other], [4]], 1);
      page.compositionstart();
      page.select(2, 4);
      page.send('insertCompositionText', '亜', { select: false });
      await micro();
      expect(page.doc).toBe('ああ亜');
      await page.step('あい');
      await page.commit('あああ');
      expect(page.doc).toBe('ああああ' + 'あ');
      // The caret inside the replaced text is gone, the one ahead stays.
      expect(page.ranges).toEqual(carets(other === 3 ? [5] : [2, 5]));
    });
  }
  it('takes a written caret along after steps', async () => {
    const page = new Page('ab\nab', [[2], [5]], 1);
    await page.step('か');
    expect(page.doc).toBe('abか\nabか');
    page.select(4, 6);
    page.send('insertCompositionText', 'X', { select: false });
    await micro();
    expect(page.doc).toBe('Xか\nXか');
  });

  it('takes over other text after steps', async () => {
    const page = new Page('abc def', [[3]]);
    await page.step('か');
    page.select(0, 3);
    page.send('insertCompositionText', 'ABC', { select: false });
    await micro();
    expect(page.doc).toBe('ABCか def');
  });

  it('writes what a caret had left before it stops taking steps', async () => {
    const page = new Page('abcd', [[1], [3]]);
    await page.step('か');
    page.select(2, 3);
    page.send('insertCompositionText', 'X', { select: false });
    await micro();
    expect(page.doc).toBe('aかXcd');
    await page.commit('XY');
    // The second caret had the first step still to get, and no later one.
    expect(page.doc).toBe('aかXYcかd');
  });

  it('reads no target from the DOM while a text is announced and not taken', async () => {
    const page = new Page('abc def', [[3]]);
    page.compositionstart();
    page.select(3);
    page.fire('beforeinput', {
      inputType: 'insertCompositionText',
      data: 'か',
    });
    page.select(0, 3);
    page.fire('beforeinput', {
      inputType: 'insertCompositionText',
      data: 'かい',
    });
    expect(page.plugin.session?.main.from).toBe(3);
  });

  it('reads no target from outside the content', async () => {
    const page = new Page('abc def', [[3]]);
    page.compositionstart();
    page.selectIn(node(3, 0, 'abc', false), 0, 3);
    page.send('insertCompositionText', 'か', { select: false });
    await micro();
    expect(page.doc).toBe('abcか def');
  });

  it('drops a range that overlaps what is taken', async () => {
    const page = new Page('abcdef', [[0], [1, 4]]);
    await page.takeOther(3, 6, 'XY', { head: 2 });
    expect(page.plugin.session?.places).toHaveLength(1);
    expect(page.ranges).toEqual([[5, 5]]);
  });

  it('does not take a range along', async () => {
    // `b`, selected, is where the other caret would stand.
    const page = new Page('ab ab\nab', [[8], [4, 5]]);
    await page.takeOther(6, 8, 'X');
    await page.commit('X');
    expect(page.doc).toBe('ab ab\nX');
  });

  it('does not take a caret onto one that followed already', async () => {
    const page = new Page('ああああ\nああ', [[3], [4], [7]], 2);
    await page.takeOther(5, 7, '亜');
    await page.commit('亜');
    expect(page.doc).toBe('あ亜あ\n亜');
  });

  it('keeps the runs of what the other carets take over', async () => {
    const runs = [
      { from: 1, to: 2, ...BOLD },
      { from: 4, to: 5, ...BOLD },
    ];
    const page = new Page('ab\nab', [[2], [5]], 1, { runs });
    await page.takeOther(3, 5, 'aXb');
    await page.commit('aXb');
    expect(page.doc).toBe('aXb\naXb');
    const b = key(BOLD);
    expect(chars(page.runs, 7)).toEqual(['', '', b, '', '', '', b]);
  });

  it('does not take a caret that has its first step still to get', async () => {
    const page = new Page('ab ab', [[2], [5]], 1);
    // The caret at 2 is on the line of the engine's, so held back.
    await page.step('か');
    expect(page.doc).toBe('ab abか');
    await page.takeOther(3, 5, 'X');
    await page.commit('X');
    expect(page.doc).toBe('abか Xか');
  });

  it('measures from the carets, wherever they stand in their places', async () => {
    const page = new Page('ab\nab', [[2], [5]], 1);
    await page.step('かい', { head: 0 });
    expect(page.doc).toBe('abかい\nabかい');
    await page.takeOther(5, 7, 'X');
    expect(page.doc).toBe('Xかい\nXかい');
  });

  it('never follows again a place it stopped following', async () => {
    // Ahead of the caret at 4 is `zz`, not what is taken first.
    const page = new Page('abzz\nab cd', [[4], [10]], 1);
    await page.takeOther(8, 10, 'X');
    expect(page.doc).toBe('abzz\nab X');
    // Now `ab` stands at the same distance from both.
    await page.takeOther(5, 7, 'Y');
    expect(page.doc).toBe('abzz\nY X');
  });

  for (const [side, other, main, after] of [
    ['ahead of', 0, 5, [0, 4]],
    ['behind', 6, 1, [4, 7]],
  ] as const) {
    it(`does not take a caret ${side} the text`, async () => {
      // The engine goes to a caret at 3, two from its own.
      const page = new Page('abcdef', [[other], [main]], 1);
      await page.takeOther(3, 3, 'か');
      expect(page.doc).toBe('abcかdef');
      expect(page.ranges).toEqual(carets([...after]));
    });
  }

  it('gives a range that follows the direction of the engine one', () => {
    const { state } = new Page('ab\nab', [[2], [5]], 1).editor;
    const session = openSession(state);
    retarget(session, state, EditorSelection.range(5, 3));
    expect(session.places.map((p) => [p.range.anchor, p.range.head])).toEqual([
      [2, 0],
      [5, 3],
    ]);
  });
});

describe('numbers of lists', () => {
  const list = '1. a\n2. b\n3. c\n4. d\n5. e';
  /** The same as one edit, which `editFilter` completes. */
  const asOneEdit = (doc: string, ranges: Range[], text: string): string => {
    const made = new TestEditor(doc);
    made.dispatch({
      changes: ranges.map(([from, to]) => ({
        from,
        to: to ?? from,
        insert: text,
      })),
      userEvent: 'input.type',
    });
    return made.doc;
  };
  const replaced = (doc: string, ranges: Range[], text: string): string =>
    composedOver(note(doc), ranges, text).doc;
  const digitsWritten = (log: Transaction[]): string[] => {
    const out: string[] = [];
    for (const tr of log) {
      tr.changes.iterChanges((_a, _b, _c, _d, inserted) => {
        out.push(...(inserted.toString().match(/\d/g) ?? []));
      });
    }
    return out;
  };
  const cases: [string, string, Range[], number][] = [
    ['a place over two lines, main in its first', list, [[5], [8, 13]], 0],
    ['a place over two lines, main in its last', list, [[8, 13], [14]], 1],
    ['a place over two lines, main outside', list, [[8, 13], [24]], 1],
    ['main over two lines, from the text', list, [[8, 14]], 0],
    ['main over two lines, from the number', list, [[6, 14]], 0],
    ['main over two lines, from a line start', list, [[5, 14]], 0],
    [
      'main over two lines and another, from the text',
      list,
      [[8, 14], [24]],
      0,
    ],
    [
      'main over two lines and another, from the number',
      list,
      [[6, 14], [24]],
      0,
    ],
    [
      'main over two lines and another, from a line start',
      list,
      [[5, 14], [24]],
      0,
    ],
    ['two whole lines', list, [[5, 15]], 0],
  ];
  for (const webkit of [false, true]) {
    for (const [name, doc, ranges, main] of cases) {
      for (const text of ['か', '']) {
        it(`${name}, ${text === '' ? 'cancelled' : 'committed'}${webkit ? ', WebKit' : ''}`, async () => {
          const page = new Page(doc, ranges, main, { webkit });
          await page.step('k');
          await page.step('か');
          // Nothing is renumbered while the session is open.
          expect(digitsWritten(page.log)).toEqual([]);
          if (text === '') {
            await page.cancel();
          } else {
            await page.commit(text);
          }
          expect(page.doc).toBe(asOneEdit(doc, ranges, text));
          expect(page.doc).not.toBe('');
          page.undo();
          expect(page.doc).toBe(doc);
        });
      }
    }
  }
  it('renumbers only as the session closes', async () => {
    const page = new Page(list, [[8, 14]], 0);
    page.compositionstart();
    expect(page.doc).toBe(list.slice(0, 8) + list.slice(14));
    await page.step('か');
    expect(page.doc).toBe(replaced(list, [[8, 14]], 'か'));
    await page.commit('か');
    expect(page.doc).not.toBe(replaced(list, [[8, 14]], 'か'));
    expect(page.doc).toBe(asOneEdit(list, [[8, 14]], 'か'));
  });

  it('renumbers after a cancel of the delete at the start alone', async () => {
    const page = new Page(list, [[5, 15]], 0);
    page.compositionstart();
    await page.cancel();
    expect(page.doc).toBe(asOneEdit(list, [[5, 15]], ''));
  });

  it('renumbers after a reconversion took lines', async () => {
    const page = new Page(list, [[5, 15]], 0, { webkit: true });
    page.select(5, 15);
    page.fire('beforeinput', {
      inputType: 'deleteByComposition',
      data: null,
    });
    // The engine deletes, and CodeMirror reads it.
    page.read(EditorSelection.cursor(5));
    page.fire('input', { inputType: 'deleteByComposition', data: null });
    await micro();
    expect(page.doc).toBe(list.slice(0, 5) + list.slice(15));
    expect(page.log.at(-1)?.isUserEvent('input.type')).toBe(true);
    expect(page.log.at(-1)?.isUserEvent('input.type.compose')).toBe(false);
    await page.step('か');
    await page.commit('か');
    expect(page.doc).toBe(asOneEdit(list, [[5, 15]], 'か'));
  });

  it('renumbers after a reconversion within one line', async () => {
    // Taking the blanks off an item moves it into the list above.
    const indented = '1. a\n  1. x\n2. b\n3. c';
    const page = new Page(indented, [[5, 7]], 0, { webkit: true });
    page.select(5, 7);
    page.fire('beforeinput', {
      inputType: 'deleteByComposition',
      data: null,
    });
    page.read(EditorSelection.cursor(5));
    page.fire('input', { inputType: 'deleteByComposition', data: null });
    await micro();
    expect(page.doc).toBe(indented.slice(0, 5) + indented.slice(7));
    page.compositionstart();
    page.compositionend();
    await micro();
    expect(page.doc).not.toBe(indented.slice(0, 5) + indented.slice(7));
    expect(page.doc).toBe(asOneEdit(indented, [[5, 7]], ''));
  });

  it('counts nothing in the free edition', async () => {
    const page = new Page(list, [[8, 14]], 0, { full: false });
    await page.step('か');
    await page.commit('か');
    expect(page.doc).toBe(replaced(list, [[8, 14]], 'か'));
  });

  it('counts nothing after a composition within one line', async () => {
    // One edit that takes these blanks off renumbers; a composition that
    // deletes no line does not.
    const indented = '1. a\n  1. x\n2. b\n3. c';
    const page = new Page(indented, [[5, 7]]);
    await page.step('k');
    await page.cancel();
    expect(page.doc).toBe(indented.slice(0, 5) + indented.slice(7));
    expect(page.plugin.session).toBeNull();
  });

  it('counts a composed text with a line break as a place over lines', async () => {
    const indented = '1. a\n  1. x\n2. b\n3. c';
    const page = new Page(indented, [[5, 7]]);
    await page.step('a\nb');
    await page.cancel();
    expect(page.doc).toBe(asOneEdit(indented, [[5, 7]], ''));
  });

  it('counts with a held place, the selection the user has moved', async () => {
    // A click that ends the composition after it is WebKit's order.
    const page = new Page(list, [[8], [9, 13]], 0, { webkit: true });
    await page.step('か');
    page.caret(page.doc.length, 'select.pointer');
    page.compositionend();
    await micro();
    expect(page.doc).toBe(asOneEdit(list, [[8], [9, 13]], 'か'));
    expect(page.ranges).toEqual(carets([page.doc.length]));
  });

  it('counts at a close that writes no text, with its caret', async () => {
    const page = new Page(list, [[8, 14]]);
    await page.step('かい', { anchor: 0, head: 2 });
    const written = page.log.length;
    page.ended();
    await micro();
    expect(page.doc).toBe(asOneEdit(list, [[8, 14]], 'かい'));
    expect(page.ranges).toEqual([[10, 10]]);
    const counted = page.log.slice(written).filter((tr) => tr.docChanged);
    expect(counted).toHaveLength(1);
    expect(counted[0]!.scrollIntoView).toBe(true);
    expect(counted[0]!.annotation(Transaction.userEvent)).toBe(
      'input.type.compose',
    );
  });

  it('passes no transaction filter, whatever it dispatches', async () => {
    const page = new Page(list, [[8, 14]]);
    page.filtered.length = 0;
    // The delete at the start, text, a selection alone, numbers alone.
    await page.step('かい');
    await page.step('かい', { head: 1 });
    expect(page.log.at(-1)!.docChanged).toBe(false);
    page.ended();
    await micro();
    expect(page.log.at(-1)!.docChanged).toBe(true);
    expect(page.filtered).toEqual([]);
  });

  it('marks its changes so that one undo takes them all', async () => {
    const page = new Page(list, [[8, 14]], 0);
    await page.step('k');
    await page.step('か');
    await page.commit('か');
    const events = page.log
      .filter((tr) => tr.docChanged)
      .map((tr) => tr.annotation(Transaction.userEvent));
    // The delete, two steps, and the numbers: history joins each to the last.
    expect(events).toEqual([
      'input',
      'input.type.compose',
      'input.type.compose',
      'input.type.compose',
    ]);
    page.undo();
    expect(page.doc).toBe(list);
  });

  it('starts a composition without a delete as its first', async () => {
    const page = new Page('ab', [[1]]);
    await page.step('k');
    await page.step('か');
    const changed = page.log.filter((tr) => tr.docChanged);
    expect(changed[0]?.isUserEvent('input.type.compose.start')).toBe(true);
    expect(changed[1]?.isUserEvent('input.type.compose.start')).toBe(false);
    expect(changed[1]?.isUserEvent('input.type.compose')).toBe(true);
  });
});

describe('a compositionstart with a session open', () => {
  it('deletes nothing while the view is composing', async () => {
    const page = new Page('ab\ncd', [[1]]);
    await page.step('かい');
    page.dispatch({
      selection: EditorSelection.range(0, 6),
      userEvent: 'select.pointer',
    });
    const { doc } = page;
    page.compositionstart();
    expect(page.doc).toBe(doc);
  });

  it('deletes nothing from a note that is read-only', async () => {
    const page = new Page('abcd\nef', [[1]]);
    await page.step('か');
    page.lockNote(true);
    page.compositionend();
    await micro();
    page.dispatch({ selection: EditorSelection.range(2, 7) });
    const { doc } = page;
    page.compositionstart();
    expect(page.doc).toBe(doc);
  });
});

describe('taking a step', () => {
  /** A caret, and a text announced there. */
  const announced = (text: string, at = 1, webkit = false): Page => {
    const page = new Page('abcd', [[at]], 0, { webkit });
    page.compositionstart();
    page.select(at);
    page.announce(text);
    return page;
  };

  it('tells the input handler whether it took the change', () => {
    const page = new Page('abcd', [[1]]);
    expect(page.plugin.take(true)).toBe(false);
    page.compositionstart();
    expect(page.plugin.take(true)).toBe(false);
    page.select(1);
    page.announce('か');
    expect(page.read(EditorSelection.cursor(2))).toBe(true);
    expect(page.plugin.take(true)).toBe(false);
  });

  it('takes the selection CodeMirror read, in the handler', () => {
    const page = announced('かい');
    page.select(3);
    page.read(EditorSelection.cursor(2));
    expect(page.ranges).toEqual([[2, 2]]);
  });

  it('keeps the engine at the end when its selection is outside main', () => {
    const page = announced('かい', 2);
    page.read(EditorSelection.cursor(0));
    expect(page.ranges).toEqual([[4, 4]]);
  });

  it('reads no selection when the content is not active', async () => {
    const page = new Page('abcd', [[1]], 0, { webkit: true });
    await page.step('か', { head: 0 });
    page.active = false;
    // At the end, not where the last step or the DOM has it.
    await page.step('かいぎ', { head: 1 });
    expect(page.ranges).toEqual([[4, 4]]);
  });

  for (const type of ['deleteCompositionText', 'deleteByComposition']) {
    it(`takes ${type} as the empty text`, () => {
      const page = new Page('abcd', [[1]], 0, { webkit: true });
      page.announce('x', type);
      expect(page.plugin.session?.next).toBe('');
    });
  }

  it('waits for the mutation observer when CodeMirror reads none', async () => {
    const page = announced('か');
    page.fire('input', { inputType: 'insertCompositionText', data: 'か' });
    // Queued after `input`, as the observer's own is ahead of the second.
    let first = '';
    queueMicrotask(() => {
      first = page.doc;
    });
    await micro();
    expect(first).toBe('abcd');
    expect(page.doc).toBe('aかbcd');
  });
});

describe('what the patched CodeMirror is told', () => {
  it('has where main starts, or none for an empty text', () => {
    const page = new Page('abcd', [[1]]);
    page.compositionstart();
    expect(page.composed?.from).toBe(-1);
    page.select(1);
    page.announce('か');
    expect(page.composed?.from).toBe(1);
    page.select(2);
    page.read(EditorSelection.cursor(2));
    expect(page.composed?.from).toBe(1);
    // The text is still there, and the one announced is empty.
    page.select(1, 2);
    page.announce('');
    expect(page.composed?.from).toBe(-1);
    page.dispatch({});
    expect(page.composed?.from).toBe(-1);
  });

  it('has the start of a selected range from the opening', () => {
    const page = new Page('abcd', [[1, 3]]);
    page.compositionstart();
    expect(page.composed?.from).toBe(1);
  });

  it('has the new start when a place ahead was written', async () => {
    const page = new Page('ab\ncd', [[1], [4]], 1);
    await page.step('かい');
    expect(page.composed?.from).toBe(6);
  });

  it('has how far main moves, only while that is dispatched', async () => {
    const page = new Page('ab\ncd', [[1], [4]], 1);
    const moved: (number | undefined)[] = [];
    const update = page.plugin.update.bind(page.plugin);
    page.plugin.update = (u) => {
      moved.push(page.composed?.moved);
      update(u);
    };
    await page.step('かい');
    expect(moved).toEqual([2]);
    expect(page.composed?.moved).toBe(0);
  });

  it('has no selection and node of the step before', async () => {
    const page = new Page('abcd', [[1], [3]]);
    await page.step('か', { node: { from: 9, to: 9 } });
    expect(page.composed?.sel).not.toBeNull();
    expect(page.composed?.node).not.toBeNull();
    page.announce('か');
    expect(page.composed).toMatchObject({ sel: null, node: null });
  });

  it('reads the DOM selection before dispatching a live one only', async () => {
    const page = new Page('ab', [[1]]);
    await page.step('かい');
    await page.step('かい', { head: 1 });
    expect(page.calls).toEqual(['dispatch', 'read selection', 'dispatch']);
  });
});

describe('an edit of another', () => {
  it('leaves what it puts at either edge of main out of it', async () => {
    const page = new Page('abcd', [[1]]);
    await page.step('か');
    page.dispatch({ changes: { from: 1, insert: 'P' } });
    page.dispatch({ changes: { from: 3, insert: 'Q' } });
    await page.step('かい');
    expect(page.doc).toBe('aPかいQbcd');
  });

  it('moves an empty place behind what it puts there', async () => {
    const page = new Page('abcd', [[1], [3]]);
    await page.step('か');
    // At the caret that is held back and has nothing yet.
    page.dispatch({ changes: { from: 4, insert: 'P' } });
    page.ended();
    await micro();
    expect(page.doc).toBe('aかbcPかd');
  });
});

describe('the ends', () => {
  interface Setup {
    name: string;
    ranges: Range[];
    /** The note once all of `か` is written. */
    all: string;
  }
  const setups: Setup[] = [
    { name: 'one caret', ranges: [[1]], all: 'aかbcd' },
    { name: 'a place held back', ranges: [[1], [3]], all: 'aかbcかd' },
  ];
  for (const { name, ranges, all } of setups) {
    describe(name, () => {
      const written = (page: Page): void => {
        expect(page.doc).toBe(all);
        expect(page.plugin.session).toBeNull();
        expect(page.composed).toBeNull();
      };

      it('compositionend, before settleComposition goes on', async () => {
        const page = new Page('abcd', ranges);
        await page.step('か');
        let end = (): void => {};
        await settleComposition({
          composing: () => page.composing,
          blur: () => {
            page.ended();
            end();
          },
          onEnd: (done) => {
            end = done;
            return () => {};
          },
        });
        written(page);
      });

      it('insertFromComposition with no compositionend', async () => {
        const page = new Page('abcd', ranges, 0, { webkit: true });
        await page.step('か');
        page.send('deleteCompositionText', '');
        await micro();
        page.send('insertFromComposition', 'か');
        await micro();
        written(page);
      });

      it('deleteCompositionText with none, in a task', async () => {
        const page = new Page('abcd', ranges, 0, { webkit: true });
        await page.step('か');
        page.send('deleteCompositionText', '');
        await micro();
        expect(page.plugin.session).not.toBeNull();
        await tick();
        expect(page.doc).toBe('abcd');
        expect(page.plugin.session).toBeNull();
      });

      it('a key of the input method is not an end', async () => {
        const page = new Page('abcd', ranges);
        await page.step('か');
        page.keydown(true, 229);
        page.keydown(false, 229);
        page.keydown(true, 13);
        expect(page.plugin.session).not.toBeNull();
        page.keydown(false, 13);
        written(page);
      });

      for (const type of ['paste', 'cut', 'drop']) {
        it(`${type}, at once`, async () => {
          const page = new Page('abcd', ranges);
          await page.step('か');
          page.fire(type);
          written(page);
        });
      }
      it('another beforeinput, at once', async () => {
        const page = new Page('abcd', ranges);
        await page.step('か');
        page.fire('beforeinput', { inputType: 'historyUndo' });
        written(page);
      });

      it('settleComposed, then one undo gives the note from before', async () => {
        const page = new Page('abcd', ranges);
        await page.step('k');
        await page.step('か');
        settleComposed(page.view);
        written(page);
        page.undo();
        expect(page.doc).toBe('abcd');
      });

      it('settleComposed with a text announced and not taken', async () => {
        const page = new Page('abcd', ranges);
        page.compositionstart();
        page.fire('beforeinput', {
          inputType: 'insertCompositionText',
          data: 'か',
        });
        settleComposed(page.view);
        written(page);
      });

      for (const [click, pos, event] of [
        ['inside', 1, 'select.pointer'],
        ['outside', 0, 'select'],
      ] as const) {
        it(`a click ${click}: the selection stays, and any key ends`, async () => {
          const page = new Page('abcd', ranges);
          await page.step('か');
          page.caret(pos, event);
          await page.step('かい');
          expect(page.ranges).toEqual([[pos, pos]]);
          page.keydown(true, 229);
          expect(page.plugin.session).toBeNull();
          expect(page.doc).toBe(all.replaceAll('か', 'かい'));
          expect(page.ranges).toEqual([[pos, pos]]);
        });
      }
      it('takes a caret of the engine in the composed text', async () => {
        const page = new Page('abcd', ranges);
        await page.step('かい');
        page.caret(2);
        expect(page.plugin.session?.taken).toBe(false);
        expect(page.plugin.session?.at).toEqual({ anchor: 1, head: 1 });
      });

      it('read-only during the composition and at its end', async () => {
        const page = new Page('abcd', ranges);
        await page.step('か');
        page.lockNote(true);
        const open = page.doc;
        page.send('insertCompositionText', 'かい');
        await micro();
        expect(page.doc).toBe(open);
        expect(page.plugin.session?.next).toBeNull();
        page.ended();
        await micro();
        expect(page.doc).toBe(open);
        expect(page.plugin.session).not.toBeNull();
        page.lockNote(false);
        await micro();
        written(page);
      });

      it('a read-only note opens no session', async () => {
        const page = new Page('abcd', ranges);
        page.lockNote(true);
        page.compositionstart();
        page.send('insertCompositionText', 'か');
        await micro();
        expect(page.plugin.session).toBeNull();
        expect(page.doc).toBe('abcd');
      });

      it('a second composition over a session that is over', async () => {
        const page = new Page('abcd', ranges);
        await page.step('か');
        page.lockNote(true);
        page.ended();
        await micro();
        page.lockNote(false);
        const first = page.plugin.session;
        expect(first?.over).toBe(true);
        page.compositionstart();
        expect(page.doc).toBe(all);
        expect(page.plugin.session).not.toBe(first);
        expect(page.plugin.session?.over).toBe(false);
      });

      it('a destroyed view drops the session', async () => {
        const page = new Page('abcd', ranges);
        await page.step('か');
        const { doc } = page;
        page.plugin.destroy();
        expect(page.composed).toBeNull();
        page.fire('paste');
        await tick();
        expect(page.doc).toBe(doc);
      });
    });
  }
  it('takes a text announced and not taken at compositionend', async () => {
    const page = new Page('abcd', [[1]]);
    page.compositionstart();
    page.select(1);
    page.announce('か');
    page.ended();
    await micro();
    expect(page.doc).toBe('aかbcd');
    expect(page.plugin.session).toBeNull();
  });

  it('reads the engine selection once more at compositionend', async () => {
    const page = new Page('ab', [[1]]);
    await page.step('かい');
    page.select(2);
    page.compositionend();
    await micro();
    expect(page.ranges).toEqual([[2, 2]]);
  });

  it('writes after the flush of CodeMirror at compositionend', async () => {
    const page = new Page('abcd', [[1], [3]]);
    await page.step('か');
    page.ended();
    // CodeMirror queues its flush here, after the observer.
    let flushed = '';
    queueMicrotask(() => {
      flushed = page.doc;
    });
    await micro();
    expect(flushed).toBe('aかbcd');
    expect(page.doc).toBe('aかbcかd');
  });

  it('goes on when a step follows an emptied text', async () => {
    const page = new Page('abcd', [[1]], 0, { webkit: true });
    await page.step('か');
    page.send('deleteCompositionText', '');
    await micro();
    page.send('insertCompositionText', 'き');
    await tick();
    expect(page.plugin.session).not.toBeNull();
    expect(page.doc).toBe('aきbcd');
  });

  it('listens ahead of the content, and not at all once destroyed', () => {
    const page = new Page('abcd', [[1]]);
    expect(page.listening()).toEqual([
      '^compositionstart',
      '^beforeinput',
      '^input',
      '^keydown',
      '^copy',
      '^paste',
      '^cut',
      '^drop',
      '^focus',
      '^blur',
      'selectionchange',
      '^mousedown',
      '^mousemove',
      '^mouseup',
      '^dragstart',
    ]);
    page.plugin.destroy();
    expect(page.listening()).toEqual([]);
  });

  // A button can go up anywhere, also outside the editor.
  it('hears the pointer on the document', () => {
    const page = new Page('abcd', [[1]]);
    expect(page.onDocument).toEqual([
      'selectionchange',
      'mousedown',
      'mousemove',
      'mouseup',
      'dragstart',
    ]);
  });

  it('looks at no event of another field', async () => {
    const page = new Page('abcd', [[1], [3]]);
    await page.step('か');
    for (const type of ['paste', 'keydown', 'blur']) {
      page.fire(type, { target: {}, isComposing: false, keyCode: 13 });
    }
    expect(page.plugin.session).not.toBeNull();
    expect(page.plugin.session?.left).toBe(false);
    expect(page.doc).toBe('aかbcd');
  });
});

describe('an end with no text, not WebKit', () => {
  const lines = 'abcd\nefgh\nijkl';
  const cases: [string, string, Range[]][] = [
    ['two carets in one line', 'abcdefgh', [[2], [5]]],
    ['three carets in one line', 'abcdefgh', [[1], [3], [6]]],
    ['two carets in two lines', lines, [[2], [7]]],
    ['three carets in three lines', lines, [[2], [7], [12]]],
    ['a selection over lines and a caret', lines, [[2, 7], [12]]],
  ];
  const endings: [string, (page: Page) => Promise<void>][] = [
    ['a cancel', (page) => page.cancel()],
    ['an empty commit', (page) => page.commit('')],
  ];

  for (const [name, doc, ranges] of cases) {
    for (const main of [0, ranges.length - 1]) {
      for (const [how, end] of endings) {
        it(`keeps every caret: ${how}, ${name}, main ${main}`, async () => {
          const page = new Page(doc, ranges, main);
          await page.step('かい');
          await end(page);
          const want = composedOver(note(doc), ranges, '');
          expectNote(page, want);
          expect(page.ranges).toEqual(carets(want.carets));
          await tick();
          await page.step('き');
          await page.commit('き');
          const next = composedOver(
            want,
            want.carets.map((c) => [c]),
            'き',
          );
          expectNote(page, next);
          expect(page.ranges).toEqual(carets(next.carets));
        });
      }
    }
  }
});

describe('the listener for textInput', () => {
  const open = async (options: Options = {}): Promise<Page> => {
    const page = new Page('abcd', [[1], [3]], 0, options);
    await page.step('か');
    return page;
  };

  it('is not there before a step', () => {
    const page = new Page('abcd', [[1]]);
    expect(page.hears('textInput')).toBe(false);
  });

  it('is on, in the capture phase, after a step with a text', async () => {
    const page = await open();
    expect(page.listening()).toContain('^textInput');
  });

  for (const [name, act] of [
    ['an empty step', (page: Page) => page.announce('')],
    ['its own event', (page: Page) => page.fire('textInput')],
    ['compositionend', (page: Page) => page.compositionend()],
    [
      'a beforeinput of another kind',
      (page: Page) => page.announce('', 'historyUndo'),
    ],
    ['destroy', (page: Page) => page.plugin.destroy()],
  ] as const) {
    it(`is off after ${name}`, async () => {
      const page = await open();
      act(page);
      expect(page.hears('textInput')).toBe(false);
    });
  }

  it('is never on in WebKit, where an empty step confirms nothing', async () => {
    const page = await open({ webkit: true });
    expect(page.hears('textInput')).toBe(false);
    page.announce('');
    expect(page.hears('textInput')).toBe(false);
    expect(page.plugin.session?.confirmed).toBe(false);
  });
});

describe('the confirmed end', () => {
  const open = async (): Promise<Page> => {
    const page = new Page('abcd', [[1], [3]]);
    await page.step('か');
    return page;
  };
  const confirmations: [string, (page: Page) => void][] = [
    ['an empty step', (page) => page.announce('')],
    ['textInput', (page) => page.fire('textInput')],
  ];

  for (const [name, act] of confirmations) {
    it(`is set by ${name}, and taken back by compositionstart`, async () => {
      const page = await open();
      expect(page.plugin.session?.confirmed).toBe(false);
      act(page);
      expect(page.plugin.session?.confirmed).toBe(true);
      page.compositionstart();
      expect(page.plugin.session?.confirmed).toBe(false);
    });
  }

  for (const [name, end] of [
    ['a cancel', (page: Page) => page.cancel()],
    ['a commit', (page: Page) => page.commit('か')],
    ['an empty commit', (page: Page) => page.commit('')],
  ] as const) {
    it(`does not wait after ${name}`, async () => {
      const page = await open();
      await end(page);
      expect(composedWaits(page.view)).toBe(false);
      expect(page.plugin.session).toBeNull();
    });
  }

  it('is set on the session an empty step opens', () => {
    const page = new Page('abcd', [[1]]);
    page.announce('');
    expect(page.plugin.session?.confirmed).toBe(true);
  });

  it('is not set by a step of another kind with no text', async () => {
    const page = await open();
    page.announce('', 'deleteByComposition');
    expect(page.plugin.session?.confirmed).toBe(false);
  });

  it('waits after an end with neither', async () => {
    const page = await open();
    page.compositionend();
    await micro();
    expect(composedWaits(page.view)).toBe(true);
    settleComposed(page.view);
  });

  it('waits after such an end that follows a cancelled one', async () => {
    const page = await open();
    await page.cancel();
    await tick();
    await page.step('き');
    page.compositionend();
    await micro();
    expect(composedWaits(page.view)).toBe(true);
    settleComposed(page.view);
  });
});

describe('the focus, not WebKit', () => {
  it('writes nothing between blur and compositionend, nor at it', async () => {
    const page = new Page('abcd', [[1], [3]]);
    await page.step('か');
    const count = page.log.length;
    page.blur();
    expect(page.log).toHaveLength(count);
    // The end of a window that loses the focus comes without `textInput`.
    page.compositionend();
    await micro();
    expect(page.log).toHaveLength(count);
    await tick();
    expect(page.doc).toBe('aかbcかd');
    expect(page.plugin.session).toBeNull();
  });

  it('writes all in a task when no end comes', async () => {
    const page = new Page('abcd', [[1], [3]]);
    await page.step('か');
    page.blur();
    await micro();
    expect(page.doc).toBe('aかbcd');
    await tick();
    expect(page.doc).toBe('aかbcかd');
    expect(page.plugin.session).toBeNull();
  });

  it('writes nothing for a selectionchange after blur', async () => {
    const page = new Page('abcd', [[1], [3]]);
    await page.step('か');
    page.blur();
    page.selection = null;
    page.fire('selectionchange');
    expect(page.doc).toBe('aかbcd');
  });
});

describe('the focus, WebKit', () => {
  const open = async (): Promise<Page> => {
    const page = new Page('abcd', [[1], [3]], 0, { webkit: true });
    await page.step('かい');
    page.blur();
    return page;
  };
  /** Where the engine's text node holds what it commits. */
  const commit = async (
    page: Page,
    covered: string,
    data: string,
  ): Promise<void> => {
    const line = page.doc;
    const text = node(3, 0, line.slice(0, 1) + covered + line.slice(3));
    page.selectIn(text, 1, 1 + covered.length);
    page.send('deleteCompositionText', '', { select: false });
    await micro();
    page.send('insertFromComposition', data);
    await micro();
  };
  const states: [string, (page: Page) => void, string][] = [
    ['gone', (page) => (page.selection = null), 'aかいbcかいd'],
    [
      'elsewhere',
      (page) => page.selectIn(node(3, 0, 'x', false), 0),
      'aかいbcかいd',
    ],
    ['still in the content', (page) => page.select(1, 3), 'aかいbcd'],
  ];
  for (const [name, set, after] of states) {
    it(`with the selection ${name}`, async () => {
      const page = await open();
      set(page);
      expect(page.doc).toBe('aかいbcd');
      await tick();
      expect(page.doc).toBe(after);
      expect(page.ranges[0]).toEqual([3, 3]);
    });

    it(`hears of the selection ${name} by selectionchange too`, async () => {
      const page = await open();
      await tick();
      set(page);
      page.fire('selectionchange');
      expect(page.doc).toBe(after);
    });

    it(`then a commit of what its node has, ${name}`, async () => {
      const page = await open();
      set(page);
      await tick();
      // A redraw has put other characters where the text was.
      await commit(page, 'zz', 'zz');
      expect(page.doc).toBe('aかいbcかいd');
      expect(page.plugin.session).toBeNull();
    });

    it(`then a commit of a new text, ${name}`, async () => {
      const page = await open();
      set(page);
      await tick();
      await commit(page, 'zz', '会');
      expect(page.doc).toBe('a会bc会d');
      expect(page.plugin.session).toBeNull();
      await page.step('き');
      await page.commit('き');
      expect(page.doc).toBe('a会きbc会きd');
    });
  }
  it('is over at the focus when the composition is gone', async () => {
    const page = await open();
    page.selection = null;
    await tick();
    expect(page.plugin.session).not.toBeNull();
    page.focus();
    await tick();
    expect(page.plugin.session).toBeNull();
  });

  it('goes on after the focus when the selection stayed', async () => {
    const page = new Page('abcd', [[1], [3]], 0, { webkit: true });
    await page.step('かい', { anchor: 0, head: 2 });
    page.blur();
    await tick();
    expect(page.ranges[0]).toEqual([3, 3]);
    page.focus();
    // Not yet, nor in a microtask: in a task.
    await micro();
    expect(page.ranges[0]).toEqual([3, 3]);
    await tick();
    expect(page.plugin.session).not.toBeNull();
    expect(page.doc).toBe('aかいbcd');
    // The engine's selection is back.
    expect(page.ranges[0]).toEqual([1, 3]);
  });

  it('writes nothing for a selectionchange before blur', async () => {
    const page = new Page('abcd', [[1], [3]], 0, { webkit: true });
    await page.step('か');
    page.selection = null;
    page.fire('selectionchange');
    expect(page.doc).toBe('aかbcd');
  });

  it('reads no target at a step while the focus is gone', async () => {
    const page = await open();
    page.select(1, 3);
    await tick();
    await page.takeOther(4, 5, 'かいぎ');
    expect(page.doc).toBe('aかいぎbcd');
    expect(page.plugin.session?.left).toBe(false);
  });
  /** A commit in two parts after the focus has left, the engine's node holding
   *  `covered` where its text was. */
  const emptied = async (page: Page, covered: string): Promise<void> => {
    page.select(1, 3);
    await tick();
    page.selectIn(node(3, 0, `a${covered}bcd`), 1, 1 + covered.length);
    page.send('deleteCompositionText', '', { select: false });
    await micro();
  };

  it('commits to the composed text, wherever the DOM selection is', async () => {
    const page = await open();
    await emptied(page, 'かい');
    page.select(4);
    page.announce('会', 'insertFromComposition');
    page.fire('input', { inputType: 'insertFromComposition', data: '会' });
    await micro();
    expect(page.doc).toBe('a会bc会d');
    expect(page.plugin.session).toBeNull();
  });

  it('takes the data of a commit with no blur before it', async () => {
    const page = new Page('abcd', [[1]], 0, { webkit: true });
    await page.step('かい');
    page.selectIn(node(3, 0, 'azzbcd'), 1, 3);
    page.send('deleteCompositionText', '', { select: false });
    await micro();
    page.send('insertFromComposition', 'zz');
    await micro();
    expect(page.doc).toBe('azzbcd');
  });

  it('keeps what it was composing, not what another edit left', async () => {
    const page = new Page('abcd', [[1]], 0, { webkit: true });
    await page.step('かい');
    page.blur();
    await tick();
    page.dispatch({ changes: { from: 2, insert: 'X' } });
    await emptied(page, 'zz');
    page.send('insertFromComposition', 'zz');
    await micro();
    expect(page.doc).toBe('aかいbcd');
  });

  it('drops the kept text at the next step', async () => {
    const page = await open();
    await emptied(page, 'zz');
    page.send('insertCompositionText', 'き');
    await micro();
    page.send('deleteCompositionText', '');
    await micro();
    page.send('insertFromComposition', 'zz');
    await micro();
    expect(page.doc).toBe('azzbczzd');
  });

  it('drops the kept text with its session', async () => {
    const page = new Page('abcd', [[1]], 0, { webkit: true });
    await page.step('かい');
    page.blur();
    await emptied(page, 'zz');
    await tick();
    expect(page.plugin.session).toBeNull();
    page.composing = false;
    page.active = true;
    page.send('insertFromComposition', 'zz');
    await micro();
    expect(page.doc).toBe('azzbcd');
  });

  it('opens a new session for a composition after it left', async () => {
    const page = await open();
    page.select(1, 3);
    await tick();
    page.composing = false;
    page.active = true;
    const first = page.plugin.session;
    page.compositionstart();
    expect(page.doc).toBe('aかいbcかいd');
    expect(page.plugin.session).not.toBe(first);
  });

  it('takes a plain insertText as typing', async () => {
    const page = await open();
    page.select(1, 3);
    page.fire('beforeinput', { inputType: 'insertText', data: 'x' });
    expect(page.plugin.session).toBeNull();
    expect(page.doc).toBe('aかいbcかいd');
  });
});

describe('lost text', () => {
  const noted = { length: 6, at: 2, from: 1, to: 3 };

  it('takes out the old text behind and ahead of the new', () => {
    // 'a|bc|def' with the caret after 'b', and 'XY' typed there.
    expect(lostParts('abXYcdef', noted, 'XY')).toEqual([
      { offset: 4, count: 1 },
      { offset: 1, count: 1 },
    ]);
  });

  it('takes out nothing when the node did not grow by that text', () => {
    expect(lostParts('abcdef', noted, 'bc')).toBeNull();
    expect(lostParts('abXYcdefg', noted, 'XY')).toBeNull();
    expect(lostParts('abYXcdef', noted, 'XY')).toBeNull();
  });
  /** The engine types its whole text at a caret in the old one. */
  const lost = async (
    page: Page,
    text: FakeNode,
    type: string,
    data: string,
    at: number,
    head = data.length,
  ): Promise<void> => {
    page.selectIn(text, at);
    page.fire('beforeinput', { inputType: type, data });
    text.data = text.data.slice(0, at) + data + text.data.slice(at);
    page.select(at + head);
    page.read(EditorSelection.cursor(at + head));
    page.fire('input', { inputType: type, data });
    await micro();
  };

  it('leaves the engine node with the new text alone', async () => {
    const page = new Page('abcd', [[2]]);
    await page.step('かい');
    page.compositionstart();
    const text = node(3, 0, page.doc);
    await lost(page, text, 'insertCompositionText', 'かいぎ', 3);
    expect(page.doc).toBe('abかいぎcd');
    expect(text.data).toBe('abかいぎcd');
    expect(page.head).toBe(5);
  });

  it('is the last step when Chromium commits it as typing', async () => {
    const page = new Page('abcd', [[2]]);
    await page.step('かい');
    const text = node(3, 0, page.doc);
    await lost(page, text, 'insertText', '会', 4);
    expect(page.doc).toBe('ab会cd');
    expect(text.data).toBe('ab会cd');
    expect(page.plugin.session).toBeNull();
  });

  it('takes insertText at the composed text itself as a step', async () => {
    const page = new Page('abcd', [[2]]);
    await page.step('かい');
    page.send('insertText', '会');
    await micro();
    expect(page.doc).toBe('ab会cd');
    expect(page.plugin.session).toBeNull();
  });

  it('takes the old text out behind, then ahead, and tells CodeMirror', async () => {
    const page = new Page('abcd', [[2]]);
    await page.step('かい');
    page.compositionstart();
    const text = node(3, 0, page.doc);
    const remove = text.deleteData.bind(text);
    text.deleteData = (offset, count) => {
      page.calls.push(`delete ${offset} ${count}`);
      remove(offset, count);
    };
    page.calls.length = 0;
    await lost(page, text, 'insertCompositionText', 'かいぎ', 3);
    expect(page.calls).toEqual([
      'ignore',
      'delete 6 1',
      'delete 2 1',
      'ignored',
      'read selection',
      'dispatch',
    ]);
  });

  it('counts the engine selection and `moved` from its caret', async () => {
    const page = new Page('abcd', [[2]]);
    await page.step('かい');
    page.compositionstart();
    const moved: (number | undefined)[] = [];
    const update = page.plugin.update.bind(page.plugin);
    page.plugin.update = (u) => {
      moved.push(page.composed?.moved);
      update(u);
    };
    // The caret is at 3, one into the old text, which starts at 2.
    await lost(
      page,
      node(3, 0, page.doc),
      'insertCompositionText',
      'かいぎ',
      3,
      1,
    );
    expect(page.doc).toBe('abかいぎcd');
    expect(page.ranges).toEqual([[3, 3]]);
    expect(moved).toEqual([-1]);
  });

  it('counts the next step from main again', async () => {
    const page = new Page('abcd', [[2]]);
    await page.step('かい');
    page.compositionstart();
    await lost(page, node(3, 0, page.doc), 'insertCompositionText', 'か', 4);
    expect(page.doc).toBe('abかcd');
    await page.step('かきく', { head: 1 });
    expect(page.ranges).toEqual([[3, 3]]);
  });

  it('lowers the end of the node by all the engine put in', async () => {
    const page = new Page('abcdefgh', [[2], [6]]);
    await page.step('かい', { node: { from: 0, to: 10 } });
    expect(page.doc).toBe('abかいcdefgh');
    page.compositionstart();
    const text = node(3, 0, 'abかいcd');
    page.selectIn(text, 4);
    page.announce('かい');
    text.data = 'abかいかいcd';
    page.select(6);
    // The node ends behind `d`: at 8 in the DOM, at 6 in the state. The other
    // caret, at 8, is outside it.
    page.read(EditorSelection.cursor(6), { from: 0, to: 8 });
    expect(page.doc).toBe('abかいcdefかいgh');
  });

  it('takes nothing out when CodeMirror read no change', async () => {
    const page = new Page('abcd', [[2]]);
    await page.step('かい');
    const text = node(3, 0, 'abかいcd');
    page.selectIn(text, 3);
    page.announce('き');
    text.data = 'abかきいcd';
    page.select(4);
    page.fire('input', { inputType: 'insertCompositionText', data: 'き' });
    await micro();
    expect(text.data).toBe('abかきいcd');
    expect(page.doc).toBe('abきcd');
  });

  for (const [name, text, at] of [
    ['starts inside the old text', node(3, 3, 'いcd'), 0],
    ['ends inside the old text', node(3, 0, 'abか'), 3],
    ['is not a text node', node(1, 0, 'abかいcd'), 3],
  ] as const) {
    it(`takes nothing out of a node that ${name}`, async () => {
      const page = new Page('abcd', [[2]]);
      await page.step('かい');
      const before = text.data;
      await lost(page, text, 'insertCompositionText', 'き', at);
      expect(text.data).toBe(before.slice(0, at) + 'き' + before.slice(at));
      expect(page.doc).toBe('abきcd');
    });
  }

  it('takes a caret far from the composed text as typing', async () => {
    const page = new Page('abcd', [[2], [4]]);
    await page.step('かい');
    page.select(0);
    page.fire('beforeinput', { inputType: 'insertText', data: 'x' });
    expect(page.plugin.session).toBeNull();
    expect(page.doc).toBe('abかいcdかい');
  });
});

/** A small seeded generator. */
function random(seed: number): (below: number) => number {
  let s = seed >>> 0;
  return (below) => {
    s = (s + 0x6d2b79f5) >>> 0;
    let t = s;
    t = Math.imul(t ^ (t >>> 15), t | 1);
    t ^= t + Math.imul(t ^ (t >>> 7), t | 61);
    return Math.floor((((t ^ (t >>> 14)) >>> 0) / 4294967296) * below);
  };
}

describe('random compositions', () => {
  const ALPHABET = ['あ', 'い', 'a', ' ', '\n'];
  const RUNS: FormatAttrs[] = [{ bold: true }, { italic: true }, { size: 20 }];

  async function one(seed: number): Promise<void> {
    const n = random(seed);
    const word = (min: number, max: number): string =>
      Array.from(
        { length: min + n(max - min + 1) },
        () => ALPHABET[n(ALPHABET.length - 1)],
      ).join('');
    const doc = Array.from(
      { length: n(12) },
      () => ALPHABET[n(ALPHABET.length)],
    ).join('');
    const runs: FormatRun[] = [];
    for (let at = n(3); at < doc.length; at += n(3)) {
      const to = Math.min(doc.length, at + 1 + n(4));
      runs.push({ from: at, to, ...RUNS[n(RUNS.length)] });
      at = to;
    }
    const picked = EditorSelection.create(
      Array.from({ length: 1 + n(3) }, () => {
        const a = n(doc.length + 1);
        const b = n(2) === 0 ? a : n(doc.length + 1);
        return EditorSelection.range(Math.min(a, b), Math.max(a, b));
      }),
      0,
    );
    const webkit = n(2) === 1;
    const page = new Page(
      doc,
      picked.ranges.map((r) => [r.from, r.to]),
      picked.mainIndex,
      { runs, webkit },
    );
    let model = note(doc, runs);
    const states = [JSON.stringify(model)];
    for (let c = 1 + n(3); c > 0; c -= 1) {
      const ranges = page.ranges.map(
        ([a, h]) => [Math.min(a, h), Math.max(a, h)] as Range,
      );
      for (let i = 1 + n(3); i > 0; i -= 1) {
        const text = word(1, 3);
        await page.step(text, { head: n(2) === 0 ? text.length : n(2) });
      }
      const text = n(4) === 0 ? '' : word(1, 3);
      if (text === '') {
        await page.cancel();
      } else {
        await page.commit(text);
      }
      const want = composedOver(model, ranges, text);
      model = { doc: want.doc, chars: want.chars };
      expectNote(page, model);
      expect(page.ranges).toEqual(carets(want.carets));
      expect(page.plugin.session).toBeNull();
      states.push(JSON.stringify(model));
      await tick();
    }
    const now = (): string => JSON.stringify(note(page.doc, page.runs));
    let at = states.length - 1;
    let last = now();
    for (let i = undoDepth(page.editor.state); i > 0; i -= 1) {
      page.undo();
      const state = now();
      if (state !== last) {
        const found = states.lastIndexOf(state, at - 1);
        expect(found, 'an undo gives a state between compositions').not.toBe(
          -1,
        );
        at = found;
        last = state;
      }
    }
    expect(last).toBe(states[0]);
    for (let i = redoDepth(page.editor.state); i > 0; i -= 1) {
      page.redo();
    }
    expect(now()).toBe(JSON.stringify(model));
  }

  // Spread over several cases to keep each well under the time limit of one.
  for (let first = 0; first < 400; first += 50) {
    const last = first + 49;
    it(`keep text, format and ranges, in both orders, with undo and redo, seeds ${first} to ${last}`, async () => {
      for (let seed = first; seed <= last; seed += 1) {
        try {
          await one(seed);
        } catch (error) {
          throw new Error(`seed ${seed}: ${String(error)}`, { cause: error });
        }
      }
    });
  }
});

describe('the wait after an end from outside', () => {
  beforeEach(() => void vi.useFakeTimers());
  afterEach(() => void vi.useRealTimers());
  const pass = (ms: number): Promise<unknown> =>
    vi.advanceTimersByTimeAsync(ms);
  /** `か` composed and finished by a press or a loss of the focus. */
  const finished = async (
    doc = 'abcd',
    ranges: Range[] = [[1], [3]],
    main = 0,
    options: Options = {},
  ): Promise<Page> => {
    const page = new Page(doc, ranges, main, options);
    await page.step('か');
    page.compositionend();
    await micro();
    return page;
  };
  const list = '1. a\n2. b\n3. c\n4. d';
  /** What is left to do, and the note once it is done. */
  const rests: [string, string, Range[], string, boolean][] = [
    ['a place held back', 'abcd', [[1], [3]], 'aかbcかd', true],
    ['a number to change', list, [[8, 14]], '1. a\n2. か\n3. d', true],
    ['nothing to write', 'abcd', [[1]], 'aかbcd', false],
  ];

  for (const [name, doc, ranges, after, writes] of rests) {
    for (const how of ['', ', a key 229 after the last step', ', the second']) {
      it(`leaves ${name} until the wait is over${how}`, async () => {
        const second = how === ', the second';
        const page = new Page(doc, second ? [[0]] : ranges);
        if (second) {
          await page.step('x');
          await page.cancel();
          expect(page.doc).toBe(doc);
          page.dispatch({ selection: selectionOf(ranges, 0) });
        }
        await page.step('か');
        if (how === ', a key 229 after the last step') {
          page.keydown(true, 229);
        }
        const count = page.log.length;
        const open = page.doc;
        page.compositionend();
        await micro();
        expect(composedWaits(page.view)).toBe(true);
        await pass(49);
        expect(page.log).toHaveLength(count);
        expect(page.plugin.session?.over).toBe(false);
        await pass(1);
        expect(page.doc).toBe(after);
        expect(page.plugin.session).toBeNull();
        expect(composedWaits(page.view)).toBe(false);
        // An empty transaction where nothing was written.
        expect(page.log.length).toBeGreaterThan(count);
        expect(page.log.at(-1)!.docChanged).toBe(writes);
        if (!writes) {
          expect(page.log).toHaveLength(count + 1);
          expect(page.doc).toBe(open);
          expect(page.log.at(-1)!.selection).toBeUndefined();
        }
        page.undo();
        expect(page.doc).toBe(doc);
      });
    }

    for (const [end, webkit] of [
      ['textInput', false],
      ['an end of WebKit', true],
    ] as const) {
      it(`does not wait after ${end}, with ${name}`, async () => {
        const page = new Page(doc, ranges, 0, { webkit });
        await page.step('か');
        if (!webkit) {
          page.fire('textInput');
        }
        page.compositionend();
        expect(composedWaits(page.view)).toBe(false);
        await micro();
        expect(page.doc).toBe(after);
        expect(page.plugin.session).toBeNull();
      });
    }
  }

  it('takes `textInput` back at the next compositionstart', async () => {
    const page = new Page('abcd', [[1], [3]]);
    await page.step('か');
    page.fire('textInput');
    page.compositionstart();
    page.compositionend();
    expect(composedWaits(page.view)).toBe(true);
  });

  it('writes nothing once a key has committed one and begun the next', async () => {
    const page = new Page('abcd', [[1], [3]]);
    await page.step('か');
    page.keydown(true, 229);
    await page.commit('か');
    expect(page.doc).toBe('aかbcかd');
    page.compositionstart();
    const count = page.log.length;
    await page.step('き');
    expect(page.doc).toBe('aかきbcかd');
    expect(page.log).toHaveLength(count + 1);
  });

  type End = [string, (page: Page) => unknown];
  const ends: End[] = [
    ['a key', (page) => page.fire('keydown', { key: 'a', keyCode: 65 })],
    [
      'a key of the input method',
      (page) =>
        page.fire('keydown', {
          key: 'Process',
          keyCode: 229,
          isComposing: true,
        }),
    ],
    [
      'beforeinput',
      (page) =>
        page.fire('beforeinput', { inputType: 'deleteContentBackward' }),
    ],
    ['paste', (page) => page.fire('paste')],
    ['cut', (page) => page.fire('cut')],
    ['drop', (page) => page.fire('drop')],
    ['copy', (page) => page.fire('copy')],
    ['the task after blur', (page) => (page.blur(), pass(0))],
    ['settleComposed', (page) => settleComposed(page.view)],
  ];
  for (const [name, act] of ends) {
    for (const [rest, doc, ranges, after] of rests) {
      it(`ends at ${name}, with ${rest}`, async () => {
        const page = await finished(doc, ranges);
        const count = page.log.length;
        await act(page);
        expect(page.doc).toBe(after);
        expect(page.plugin.session).toBeNull();
        expect(page.log.length).toBeGreaterThan(count);
      });
    }
  }

  for (const [rest, doc, ranges, after] of rests) {
    it(`ends at a compositionstart with no key, with ${rest}`, async () => {
      const page = await finished(doc, ranges);
      const first = page.plugin.session;
      const count = page.log.length;
      page.fire('compositionstart');
      expect(page.doc).toBe(after);
      expect(page.log.length).toBeGreaterThan(count);
      expect(page.plugin.session).not.toBe(first);
      expect(composedWaits(page.view)).toBe(false);
    });
  }

  it('ends a waiting session for the step that comes without a start', async () => {
    const page = await finished();
    const first = page.plugin.session;
    page.select(2);
    page.announce('き');
    expect(page.plugin.session).not.toBe(first);
    expect(page.doc).toBe('aかbcかd');
    expect(page.plugin.session?.next).toBe('き');
  });

  it('does nothing with the pointer while no session waits', async () => {
    const page = new Page('abcd', [[1], [3]]);
    await page.step('か');
    const count = page.log.length;
    page.mouse('mousedown', { target: page.scroller });
    page.mouse('mouseup', { target: page.scroller });
    expect(page.log).toHaveLength(count);
    expect(page.doc).toBe('aかbcd');
    expect(page.plugin.session).not.toBeNull();
  });

  it('is no longer waiting when the rest is written', async () => {
    const page = await finished();
    const waited: boolean[] = [];
    page.onDispatch = () => waited.push(composedWaits(page.view));
    await pass(50);
    expect(page.doc).toBe('aかbcかd');
    expect(waited).toEqual([false]);
  });

  it('does not end at a modifier by itself', async () => {
    const page = await finished();
    for (const key of ['Shift', 'Control', 'Alt', 'Meta']) {
      page.fire('keydown', { key, keyCode: 16, isComposing: false });
    }
    expect(composedWaits(page.view)).toBe(true);
    page.click(0);
    page.fire('keydown', { key: 'Shift', keyCode: 16, isComposing: false });
    expect(composedWaits(page.view)).toBe(true);
  });

  it('is not ended by a copy when it does not wait', async () => {
    const page = new Page('abcd', [[1], [3]]);
    await page.step('か');
    page.fire('copy');
    expect(page.doc).toBe('aかbcd');
    expect(page.plugin.session).not.toBeNull();
  });

  const elsewhere = { inside: false, matches: () => false };
  const presses: [string, object][] = [];
  for (const [button, name] of ['left', 'middle', 'right'].entries()) {
    for (const detail of [1, 2, 3]) {
      presses.push([`${name}, detail ${detail}`, { button, detail }]);
    }
  }
  for (const [name, init] of presses) {
    for (const ranges of [
      [[1], [3]],
      [[1], [3, 4]],
    ] as Range[][]) {
      it(`dispatches nothing for a press in the content: ${name}, ${ranges[1]!.length}`, async () => {
        const page = await finished('abcde', ranges);
        const count = page.log.length;
        page.mouse('mousedown', init);
        await pass(10_000);
        expect(page.log).toHaveLength(count);
        expect(composedWaits(page.view)).toBe(true);
      });
    }
  }

  for (const away of [0, 3, 100]) {
    it(`writes 500 ms after the button is up, ${away} px away`, async () => {
      const page = await finished();
      const count = page.log.length;
      page.mouse('mousedown', { clientX: 0 });
      await pass(1000);
      page.mouse('mouseup', { clientX: away });
      await pass(250);
      page.mouse('mousemove', { clientX: away, buttons: 0 });
      await pass(249);
      expect(page.log).toHaveLength(count);
      await pass(1);
      // The time did not start anew at the move.
      expect(page.doc).toBe('aかbcかd');
      expect(page.plugin.session).toBeNull();
    });
  }

  it('starts the time at a move with no button where no mouseup came', async () => {
    const page = await finished();
    page.mouse('mousedown');
    await pass(1000);
    page.mouse('mousemove', { buttons: 1 });
    await pass(1000);
    expect(page.doc).toBe('aかbcd');
    page.mouse('mousemove', { buttons: 0 });
    await pass(499);
    expect(page.doc).toBe('aかbcd');
    await pass(1);
    expect(page.doc).toBe('aかbcかd');
  });

  it('runs no time while another button stays down', async () => {
    const page = await finished();
    page.mouse('mousedown');
    page.mouse('mousedown', { button: 2, buttons: 3 });
    page.mouse('mouseup', { button: 2, buttons: 1 });
    await pass(1000);
    expect(page.doc).toBe('aかbcd');
  });

  for (const [where, target] of [
    ['in the content', undefined],
    ['on a control', elsewhere],
  ] as const) {
    it(`takes back the time at a further press ${where}`, async () => {
      const page = await finished();
      page.mouse('mousedown');
      page.mouse('mouseup');
      await pass(400);
      const at = target === undefined ? {} : { target };
      page.mouse('mousedown', at);
      await pass(1000);
      expect(page.doc).toBe('aかbcd');
      expect(composedWaits(page.view)).toBe(true);
    });
  }

  it('starts the time anew at a further press', async () => {
    const page = await finished();
    page.mouse('mousedown');
    page.mouse('mouseup');
    await pass(400);
    page.mouse('mousedown');
    page.mouse('mouseup');
    await pass(499);
    expect(page.doc).toBe('aかbcd');
    await pass(1);
    expect(page.doc).toBe('aかbcかd');
  });

  // A press on the selection dispatches nothing.
  it('keeps a selection that a press left as it was', async () => {
    const page = new Page('abcd', [[1]]);
    await page.step('かいぎ', { anchor: 0, head: 1 });
    page.compositionend();
    await micro();
    page.mouse('mousedown');
    page.mouse('mouseup');
    await pass(500);
    expect(page.plugin.session).toBeNull();
    expect(page.ranges).toEqual([[1, 2]]);
  });

  for (const [name, target] of [
    [
      'a drag region',
      {
        inside: false,
        matches: (selector: string) => selector === '[data-tauri-drag-region]',
      },
    ],
    ['the scroller', null],
  ] as const) {
    it(`writes at the press on ${name}`, async () => {
      const page = await finished();
      page.mouse('mousedown', { target: target ?? page.scroller });
      expect(page.doc).toBe('aかbcかd');
      expect(page.plugin.session).toBeNull();
      page.undo();
      expect(page.doc).toBe('abcd');
    });
  }

  it('takes back the time of an earlier press for a drag region', async () => {
    const page = await finished();
    page.click(0);
    page.mouse('mousedown', { target: page.scroller });
    expect(page.doc).toBe('aかbcかd');
  });
  // An element inside the drag region is not the region itself.
  it('writes another press outside the content when its button is up', async () => {
    const page = await finished();
    page.mouse('mousedown', { target: elsewhere });
    await pass(10_000);
    expect(page.doc).toBe('aかbcd');
    page.mouse('mouseup', { target: elsewhere });
    expect(page.doc).toBe('aかbcかd');
  });

  it('reads a caret of the browser before the writing, after a press only', async () => {
    const page = await finished();
    page.calls.length = 0;
    await pass(50);
    expect(page.calls).not.toContain('flush');
    const pressed = await finished();
    pressed.click(0);
    pressed.calls.length = 0;
    await pass(500);
    expect(pressed.calls.slice(0, 2)).toEqual(['flush', 'dispatch']);
  });

  it('does not scroll after a press that set no selection', async () => {
    const page = await finished();
    page.mouse('mousedown', { button: 2 });
    page.fire('keydown', { key: 'a', keyCode: 65 });
    const tr = page.log.at(-1)!;
    expect(tr.docChanged).toBe(true);
    expect(tr.scrollIntoView).toBe(false);
  });

  it('scrolls when no press came', async () => {
    const page = await finished();
    await pass(50);
    expect(page.log.at(-1)!.scrollIntoView).toBe(true);
  });

  describe('text without a key', () => {
    /** `beforeinput` for text put in with no key; true when prevented. */
    const give = (page: Page, data: string, type = 'insertText'): boolean => {
      const preventDefault = vi.fn();
      page.fire('beforeinput', { inputType: type, data, preventDefault });
      return preventDefault.mock.calls.length > 0;
    };
    const ask = (page: Page, handler: InputHandler): void => {
      const extension = EditorView.inputHandler.of(handler);
      page.dispatch({ effects: StateEffect.appendConfig.of(extension) });
    };
    const note = (page: Page): object => ({
      doc: page.doc,
      ranges: page.ranges,
      runs: page.runs,
    });
    /** The note now, after each undo, and after each redo. */
    const history = (page: Page): object[] => {
      const states = [note(page)];
      while (undoDepth(page.editor.state) > 0) {
        page.undo();
        states.push(note(page));
      }
      while (redoDepth(page.editor.state) > 0) {
        page.redo();
        states.push(note(page));
      }
      return states;
    };
    /** Holds back what is at 3, on the line of the main caret. */
    const three = 'abcd\nefgh';
    const places: Range[] = [[1], [3], [7]];

    it('goes in at every caret, with the rest written first', async () => {
      const page = await finished(three, places);
      expect(page.doc).toBe('aかbcd\nefかgh');
      page.calls.length = 0;
      expect(give(page, 'Q')).toBe(true);
      expect(page.doc).toBe('aかQbcかQd\nefかQgh');
      expect(page.ranges).toEqual(carets([3, 7, 13]));
      expect(page.plugin.session).toBeNull();
      expect(composedWaits(page.view)).toBe(false);
      // The flush, the rest, then the text.
      expect(page.calls).toEqual(['flush', 'dispatch', 'dispatch']);
      const tr = page.log.at(-1)!;
      expect(tr.isUserEvent('input.type')).toBe(true);
      expect(tr.scrollIntoView).toBe(true);
    });

    for (const [name, options] of [
      ['at its end', {}],
      ['inside it', { anchor: 1, head: 1 }],
      ['with part of it selected', { anchor: 0, head: 1 }],
    ] as const) {
      it(`is as by a key, the engine's caret ${name}`, async () => {
        const made = async (): Promise<Page> => {
          const page = new Page(three, places);
          await page.step('かい', options);
          page.compositionend();
          await micro();
          return page;
        };
        const keyed = await made();
        keyed.type('Q');
        const given = await made();
        give(given, 'Q');
        expect(history(given)).toEqual(history(keyed));
      });
    }

    it('goes in place of a selection made by a press', async () => {
      const page = await finished(three, places);
      page.mouse('mousedown');
      page.dispatch({
        selection: { anchor: 8, head: 10 },
        userEvent: 'select.pointer',
      });
      page.mouse('mouseup');
      give(page, 'Q');
      expect(page.doc).toBe('aかbcかd\nefQh');
      expect(page.ranges).toEqual(carets([10]));
    });
    // Such a press dispatches nothing, and is not up yet.
    it('keeps the selection while a button is down on it', async () => {
      const page = new Page('abcd', [[1], [3]]);
      await page.step('かい', { anchor: 0, head: 1 });
      page.compositionend();
      await micro();
      page.mouse('mousedown');
      give(page, 'Q');
      expect(page.doc).toBe('aQいbcかいQd');
      expect(page.ranges).toEqual(carets([2, 8]));
    });

    it('keeps the selection when a button went down outside after it', async () => {
      const page = new Page('abcd', [[1], [3]]);
      await page.step('かい', { anchor: 0, head: 1 });
      page.compositionend();
      await micro();
      page.mouse('mousedown');
      page.mouse('mousedown', {
        target: { inside: false, matches: () => false },
        button: 2,
        buttons: 3,
      });
      give(page, 'Q');
      expect(page.doc).toBe('aQいbcかいQd');
    });

    it('goes in at the carets of the composition with a button down outside', async () => {
      const page = new Page('abcd', [[1], [3]]);
      await page.step('かい', { anchor: 0, head: 1 });
      page.compositionend();
      await micro();
      page.mouse('mousedown', {
        target: { inside: false, matches: () => false },
      });
      give(page, 'Q');
      expect(page.doc).toBe('aかQいbcかQいd');
    });

    it('takes what the flush selects for the text to go to', async () => {
      const page = await finished(three, places);
      page.onFlush = () => {
        page.onFlush = () => {};
        page.dispatch({
          selection: { anchor: 1, head: 2 },
          userEvent: 'select',
        });
      };
      give(page, 'Q');
      expect(page.doc).toBe('aQbcかd\nefかgh');
      expect(page.ranges).toEqual(carets([2]));
    });

    for (const [name, text] of [
      ['a line break', 'Q\nR'],
      ['the break of Windows', 'Q\r\nR'],
    ] as const) {
      it(`puts the lines in at each caret for ${name}`, async () => {
        const page = await finished('abcd', [[1], [3]]);
        give(page, text);
        expect(page.doc).toBe('aかQ\nRbcかQ\nRd');
        expect(page.ranges).toEqual(carets([5, 11]));
      });
    }

    it('asks the input handlers in turn, with main and the insertion', async () => {
      const page = new Page('abcd', [[1], [3]], 1);
      const asked: unknown[] = [];
      let made: Transaction | undefined;
      ask(page, (_view, from, to, text, insert) => {
        made = insert();
        expect(insert()).toBe(made);
        asked.push(['first', from, to, text, made.newDoc.toString()]);
        return false;
      });
      ask(page, () => {
        asked.push('second');
        return false;
      });
      await page.step('か');
      page.compositionend();
      await micro();
      give(page, 'Q');
      expect(asked).toEqual([['first', 5, 5, 'Q', 'aかQbcかQd'], 'second']);
      expect(page.log.at(-1)).toBe(made);
      expect(page.doc).toBe('aかQbcかQd');
    });

    it('leaves the text to an input handler that takes it', async () => {
      const page = await finished();
      const later = vi.fn(() => false);
      ask(page, (view, from) => {
        view.dispatch({ changes: { from, insert: '!' } });
        return true;
      });
      ask(page, later);
      give(page, 'Q');
      expect(page.doc).toBe('aか!bcかd');
      expect(later).not.toHaveBeenCalled();
    });

    // The engine then does its input on what is selected.
    for (const type of ['deleteContentBackward', 'deleteWordForward']) {
      it(`only ends a wait for ${type}`, async () => {
        const page = await finished(three, places);
        page.calls.length = 0;
        expect(give(page, '', type)).toBe(false);
        // No flush of the DOM ahead of the rest.
        expect(page.calls).toEqual(['dispatch']);
        expect(page.doc).toBe('aかbcかd\nefかgh');
        expect(page.plugin.session).toBeNull();
        expect(composedWaits(page.view)).toBe(false);
      });
    }

    it('puts nothing in a note that is read-only', async () => {
      const page = await finished();
      page.lockNote(true);
      page.calls.length = 0;
      expect(give(page, 'Q')).toBe(false);
      expect(give(page, '', 'deleteContentBackward')).toBe(false);
      expect(page.doc).toBe('aかbcd');
      expect(page.calls).not.toContain('flush');
    });

    it('is left to the engine without a wait', async () => {
      const page = new Page('abcd', [[1], [3]]);
      expect(give(page, 'Q')).toBe(false);
      await page.step('か');
      expect(give(page, 'Q', 'historyUndo')).toBe(false);
      expect(page.plugin.session).toBeNull();
      expect(give(page, 'Q')).toBe(false);
      expect(page.calls).not.toContain('flush');
    });

    it('is left to the engine in WebKit, which does not wait', async () => {
      const page = await finished('abcd', [[1], [3]], 0, { webkit: true });
      expect(give(page, 'Q')).toBe(false);
      expect(page.calls).not.toContain('flush');
    });
  });

  it('takes the document listeners off, and a timer left over does nothing', async () => {
    const page = await finished();
    page.plugin.destroy();
    expect(page.listening()).toEqual([]);
    const count = page.log.length;
    await pass(1000);
    expect(page.log).toHaveLength(count);
    expect(vi.getTimerCount()).toBe(0);
  });

  it('keeps no timer once the session is closed', async () => {
    const page = await finished();
    settleComposed(page.view);
    expect(vi.getTimerCount()).toBe(0);
  });

  describe("the user's selection", () => {
    /** The press sets `ranges`; then the time passes. */
    const pressing = async (
      page: Page,
      ranges: Range[],
      main = 0,
    ): Promise<void> => {
      page.mouse('mousedown');
      page.dispatch({
        selection: selectionOf(ranges, main),
        userEvent: 'select.pointer',
      });
      page.mouse('mouseup');
      await pass(500);
      expect(page.plugin.session).toBeNull();
      expect(page.log.at(-1)!.scrollIntoView).toBe(false);
    };

    it('puts a caret kept at a held place behind its text', async () => {
      // The held place is at 4 while waiting.
      const page = await finished('abcdef', [[1], [3]]);
      await pressing(page, [[0], [4], [6]]);
      expect(page.doc).toBe('aかbcかdef');
      expect(page.ranges).toEqual(carets([0, 5, 7]));
    });

    it('puts a kept selection over a held place behind its text', async () => {
      const page = await finished('abcdef', [[1], [3, 4]]);
      expect(page.doc).toBe('aかbcdef');
      await pressing(page, [[0], [4, 5]]);
      expect(page.doc).toBe('aかbcかef');
      expect(page.ranges).toEqual(carets([0, 5]));
    });

    for (const [name, selected, after] of [
      ['its own', [6, 8], [6, 10]],
      ['and what is before it', [5, 8], [5, 10]],
      ['and what is behind it', [6, 9], [6, 11]],
      ['turned round', [8, 6], [10, 6]],
    ] as [string, Range, [number, number]][]) {
      it(`keeps a main range over a written place, ${name}`, async () => {
        const page = new Page('q ab z', [[0], [2, 4]]);
        await page.step('abcd', { node: { from: 0, to: 20 } });
        page.compositionend();
        await micro();
        expect(page.doc).toBe('abcdq ab z');
        await pressing(page, [selected]);
        expect(page.doc).toBe('abcdq abcd z');
        expect(page.ranges).toEqual([after]);
      });
    }

    it('takes in all of a written place that went in at its front', async () => {
      const page = new Page('q cd', [[0], [2, 4]]);
      await page.step('abcd', { node: { from: 0, to: 20 } });
      page.compositionend();
      await micro();
      await pressing(page, [[5, 8]]);
      expect(page.ranges).toEqual([[5, 10]]);
    });

    it('moves every other range as before', async () => {
      const page = await finished('abcdef', [[1], [3]]);
      await pressing(page, [[5, 7], [0]]);
      expect(page.ranges).toEqual([
        [0, 0],
        [6, 8],
      ]);
    });

    it('is the same in WebKit', async () => {
      const page = new Page('abcdef', [[1], [3]], 0, { webkit: true });
      await page.step('か');
      page.dispatch({
        selection: selectionOf([[0], [4]], 0),
        userEvent: 'select.pointer',
      });
      page.compositionend();
      await micro();
      expect(page.ranges).toEqual(carets([0, 5]));
      expect(page.log.at(-1)!.scrollIntoView).toBe(false);
    });
  });

  describe('a drag of selected text', () => {
    const data = () => ({ setData: vi.fn(), setDragImage: vi.fn() });
    /** The press on the selection, its `dragstart`, and then the handler of the
     *  content, unless the event was stopped for a copy. */
    const drag = (
      page: Page,
      target: unknown = page.content,
    ): { event: Sent; dataTransfer: ReturnType<typeof data> } => {
      const dataTransfer = data();
      page.mouse('mousedown', { target });
      const event = new Sent('dragstart', { target, dataTransfer });
      Object.assign(event, { clientX: 33, clientY: 9 });
      page.onContent = (sent) => {
        if (sent.type === 'dragstart') {
          dragHandlers.dragstart(sent as unknown as DragEvent, page.view);
        }
      };
      page.deliver(event);
      if (!event.stopped) {
        dragHandlers.dragstart(event as unknown as DragEvent, page.view);
      }
      return { event, dataTransfer };
    };
    /** A selection by the mouse over `from`..`to`, after its time or in it. */
    const select = (page: Page, from: number, to: number): void => {
      page.mouse('mousedown');
      page.dispatch({
        selection: { anchor: from, head: to },
        userEvent: 'select.pointer',
      });
      page.mouse('mouseup');
    };

    it('writes before the handlers read the selection', async () => {
      const page = await finished('abcdef', [[1], [3]], 0, {
        runs: [{ from: 2, to: 4, bold: true }],
      });
      select(page, 3, 6);
      expect(page.doc).toBe('aかbcdef');
      const { dataTransfer } = drag(page);
      expect(page.doc).toBe('aかbcかdef');
      expect(page.editor.state.field(dragField)).toEqual({ from: 3, to: 7 });
      expect(page.ranges).toEqual([[3, 7]]);
      const [type, json] = dataTransfer.setData.mock.calls.find(
        (call) => call[0] === CLIP_FORMAT_TYPE,
      )!;
      expect(type).toBe(CLIP_FORMAT_TYPE);
      const written = page.editor.state.sliceDoc(3, 7);
      expect(written).toBe('cかde');
      expect(json).toContain('"bold":true');
      expect(page.plugin.session).toBeNull();
    });

    it('replaces HTML and picture where the writing changed the look', async () => {
      const page = await finished('abcdef', [[1], [3]]);
      select(page, 3, 6);
      const { dataTransfer } = drag(page);
      const [, html] = dataTransfer.setData.mock.calls.find(
        (call) => call[0] === 'text/html',
      )!;
      expect(html).toContain('cかde');
      const [look, x, y] = dataTransfer.setDragImage.mock.calls[0]!;
      expect((look as Drawn).innerHTML).toBe(html);
      // Where the pointer held the selection before the writing.
      expect([x, y]).toEqual([33 - 30, 9 - 5]);
    });

    it('replaces both where nothing was written and the look changed', async () => {
      const page = await finished('abcd', [[1]]);
      select(page, 1, 2);
      page.onDispatch = () => (page.size = '40px');
      const { dataTransfer } = drag(page);
      expect(page.doc).toBe('aかbcd');
      expect(dataTransfer.setData).toHaveBeenCalledWith(
        'text/html',
        '<div style="font-size:40px">か</div>',
      );
      expect(dataTransfer.setDragImage).toHaveBeenCalledOnce();
    });

    it('leaves both where the look is the same', async () => {
      const page = await finished('abcd', [[1]]);
      select(page, 2, 4);
      const { dataTransfer } = drag(page);
      expect(
        dataTransfer.setData.mock.calls.map((call) => call[0]),
      ).not.toContain('text/html');
      expect(dataTransfer.setDragImage).not.toHaveBeenCalled();
    });

    it('keeps the selected part of a composed text as the main range', async () => {
      const page = new Page('abcd', [[1]]);
      await page.step('かいぎ', { anchor: 0, head: 1 });
      page.compositionend();
      await micro();
      expect(page.ranges).toEqual([[1, 2]]);
      drag(page);
      expect(page.ranges).toEqual([[1, 2]]);
      expect(page.editor.state.field(dragField)).toEqual({ from: 1, to: 2 });
      expect(page.plugin.session).toBeNull();
    });

    it('moves the text once, with its format, and two undos take both back', async () => {
      const runs = [{ from: 1, to: 2, bold: true }];
      const page = await finished('abcdef', [[1, 2], [3]], 0, { runs });
      select(page, 1, 3);
      drag(page);
      expect(page.doc).toBe('aかcかdef');
      const composed = note(page.doc, page.runs);
      const { from, to } = page.editor.state.selection.main;
      const text = page.editor.state.sliceDoc(from, to);
      page.dispatch({
        changes: [
          { from, to },
          { from: page.doc.length, insert: text },
        ],
        userEvent: 'move.drop',
      });
      expect(page.doc).toBe('aかdefかc');
      // The moved text is bold where it landed.
      expect(chars(page.runs, 7)).toEqual(['', '', '', '', '', key(BOLD), '']);
      page.undo();
      expectNote(page, composed);
      page.undo();
      expect(page.doc).toBe('abcdef');
    });

    it('leaves a drag from outside the content alone', async () => {
      const page = await finished();
      page.deliver(new Sent('dragstart', { target: elsewhere }));
      expect(composedWaits(page.view)).toBe(true);
    });

    it('copies what is drawn with the elements around it', () => {
      const page = new Page('abc\ndef', [[0]]);
      page.size = '20px';
      const look = dragLook(page.view, 2, 5) as unknown as Drawn;
      expect(look.innerHTML).toBe(
        '<div style="font-size:20px">c</div><div style="font-size:20px">d</div>',
      );
    });
  });

  describe('an event whose node went', () => {
    /** `node` leaves the content as the rest is written. */
    const going = async (node: Dragged): Promise<Page> => {
      const page = await finished();
      page.onDispatch = () => (node.inside = false);
      return page;
    };
    const types = ['dragstart', 'drop', 'paste', 'cut', 'copy'];
    const init = (type: string, target: Dragged): object => ({
      target,
      ...(type === 'dragstart' || type === 'drop'
        ? { dataTransfer: { setData: () => {}, setDragImage: () => {} } }
        : { clipboardData: {} }),
    });

    for (const type of types) {
      for (const prevented of [false, true]) {
        it(`sends ${type} anew to the content${prevented ? ', and prevents it with the copy' : ''}`, async () => {
          const target = new Dragged();
          const page = await going(target);
          page.onContent = (sent) => {
            expect(page.doc).toBe('aかbcかd');
            expect(page.plugin.session).toBeNull();
            if (prevented) {
              sent.preventDefault();
            }
          };
          const event = new Sent(type, init(type, target));
          page.deliver(event);
          expect(event.stopped).toBe(true);
          expect(event.defaultPrevented).toBe(prevented);
          expect(page.copies).toHaveLength(1);
          const [copy] = page.copies;
          expect(copy).not.toBe(event);
          expect(copy!.constructor).toBe(Sent);
          // With the event itself, so with its place, buttons and keys.
          expect(copy!.init).toBe(event);
          expect(copy!.type).toBe(type);
          expect(copy!.dataTransfer).toBe(event.dataTransfer);
          expect(copy!.clipboardData).toBe(event.clipboardData);
        });
      }

      it(`sends no copy of ${type} whose node stays`, async () => {
        const page = await finished();
        const event = new Sent(type, init(type, new Dragged()));
        page.deliver(event);
        expect(event.stopped).toBe(false);
        expect(page.copies).toHaveLength(0);
        expect(page.doc).toBe('aかbcかd');
      });
    }

    it('passes on the dragend of a node that went, once', async () => {
      const target = new Dragged();
      const page = await going(target);
      page.deliver(new Sent('dragstart', init('dragstart', target)));
      page.copies.length = 0;
      const dataTransfer = {};
      const end = new Sent('dragend', { dataTransfer });
      target.fire(end);
      expect(end.stopped).toBe(true);
      expect(page.copies.map((c) => [c.type, c.dataTransfer])).toEqual([
        ['dragend', dataTransfer],
      ]);
      target.fire(new Sent('dragend'));
      expect(page.copies).toHaveLength(1);
    });

    it('listens to no dragend of a node that stays', async () => {
      const target = new Dragged();
      const page = await finished();
      page.deliver(new Sent('dragstart', init('dragstart', target)));
      target.inside = false;
      target.fire(new Sent('dragend'));
      expect(page.copies).toHaveLength(0);
    });

    it('sends no copy where nothing waited', async () => {
      const target = new Dragged();
      const page = new Page('abcd', [[1], [3]]);
      await page.step('か');
      page.onDispatch = () => (target.inside = false);
      const event = page.deliver(new Sent('paste', { target }));
      expect(event.stopped).toBe(false);
      expect(page.copies).toHaveLength(0);
    });
  });
});

describe('a late commit of WebKit that brings the focus back', () => {
  const list = '1. a\n2. b\n3. c\n4. d';
  const states: [string, string, Range[], string][] = [
    ['one place', 'abcd', [[1]], 'aXbcd'],
    ['several places', 'abcd', [[1], [3]], 'aXbcXd'],
    ['a list over lines', list, [[8, 14]], '1. a\n2. X\n3. d'],
  ];
  /** A note whose selection has gone to a dialog while composing. */
  const gone = async (doc: string, ranges: Range[]): Promise<Page> => {
    const page = new Page(doc, ranges, 0, { webkit: true });
    await page.step('かい');
    page.blur();
    page.selection = null;
    await tick();
    expect(page.plugin.session?.gone).toBe(true);
    return page;
  };
  /** As WebKit begins a commit: it selects its text, which gives the content
   *  the focus, and then deletes and inserts in the same task. */
  const commit = async (
    page: Page,
    data: string,
    caret?: number,
  ): Promise<void> => {
    const { from, to } = page.plugin.session!.main;
    page.select(from, to);
    page.focus();
    await micro();
    page.send('deleteCompositionText', '', { select: false });
    await micro();
    // Its offsets may lie in other text by now.
    if (caret !== undefined) {
      page.select(caret);
    }
    page.send('insertFromComposition', data);
    if (caret !== undefined) {
      page.select(caret);
    }
    await micro();
  };
  for (const [name, doc, ranges, after] of states) {
    for (const [how, data, text] of [
      ['what the node has', null, 'かい'],
      ['the text as before', 'かい', 'かい'],
      ['a new text', '会', '会'],
    ] as const) {
      it(`keeps the text: ${name}, ${how}`, async () => {
        const page = await gone(doc, ranges);
        const { from, to } = page.plugin.session!.main;
        await commit(page, data ?? page.doc.slice(from, to));
        expect(page.doc).toBe(after.replaceAll('X', text));
        expect(page.plugin.session).toBeNull();
        const head = page.editor.state.selection.main.head;
        expect(page.doc.slice(head - text.length, head)).toBe(text);
        await tick();
        expect(page.doc).toBe(after.replaceAll('X', text));
        page.undo();
        expect(page.doc).toBe(doc);
      });
    }

    it(`ends in the task after the focus alone: ${name}`, async () => {
      const page = await gone(doc, ranges);
      page.focus();
      await micro();
      expect(page.plugin.session).not.toBeNull();
      await tick();
      expect(page.plugin.session).toBeNull();
      expect(page.doc).toBe(after.replaceAll('X', 'かい'));
    });
  }

  it('puts the caret at the end, wherever the DOM has it', async () => {
    const page = await gone('abcd', [[1]]);
    await commit(page, '会議', 2);
    expect(page.doc).toBe('a会議bcd');
    expect(page.ranges).toEqual([[3, 3]]);
  });

  it('reads no engine selection for it, whose offsets may be old', async () => {
    const page = await gone('abcd', [[1]]);
    // Selected in its text node, which gives the content the focus.
    page.selectIn(node(3, 0, page.doc), 1, 3);
    page.focus();
    await micro();
    page.send('deleteCompositionText', '', { select: false });
    await micro();
    // The offsets put the caret inside the new text, not behind it.
    page.send('insertFromComposition', '会議', { head: 1 });
    await micro();
    expect(page.doc).toBe('a会議bcd');
    expect(page.ranges).toEqual([[3, 3]]);
  });

  for (const [name, act, open] of [
    ['a key', (page: Page) => page.keydown(false, 27), false],
    ['a compositionstart', (page: Page) => page.compositionstart(), true],
  ] as const) {
    it(`is ended by ${name} before the task`, async () => {
      const page = await gone('abcd', [[1]]);
      const first = page.plugin.session;
      page.focus();
      act(page);
      expect(page.plugin.session).not.toBe(first);
      expect(page.plugin.session !== null).toBe(open);
      await tick();
      expect(page.plugin.session !== null).toBe(open);
      expect(page.doc).toBe('aかいbcd');
    });
  }

  it('is left alone when the content is not active in the task', async () => {
    const page = await gone('abcd', [[1]]);
    page.focus();
    page.active = false;
    await tick();
    expect(page.plugin.session).not.toBeNull();
  });
});
