// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// Random runs of edits. Every letter has its own name as its font, so a letter
// that lost its format or took another's shows.

import { describe, expect, it } from 'vitest';
import {
  copyLineDown,
  copyLineUp,
  historyField,
  moveLineDown,
  moveLineUp,
  redo,
  redoDepth,
  transposeChars,
  undo,
  undoDepth,
} from '@codemirror/commands';
import {
  EditorSelection,
  Transaction,
  type StateCommand,
  type EditorState,
} from '@codemirror/state';
import {
  lastLinewiseCopy,
  rememberCopy,
  resetLinewiseCopy,
} from '../util/linewiseCopy';
import { keymapExtension } from '../editor/keymap';
import { PasteFlow, type PasteHost } from '../util/pasteFlow';
import { PasteLocks } from '../util/pasteLock';
import type { FieldDeps } from '../util/pasteRouting';
import { copyWithFormat, CLIP_FORMAT_TYPE } from './clip';
import { setDrag } from './editFilter';
import { sameFormat } from './format';
import { formatField } from './formatField';
import {
  backspaceInList,
  enterInList,
  indentList,
  toggleCheck,
  toggleList,
  typedMarker,
} from './lists';
import { listExtension } from './listExtension';
import { indentWidth, parseMarker } from './marker';
import { TestEditor } from './testEditor';
// No `x`: it is what ticks a box.
const LETTERS = 'abcdefghijklmnopqrstuvwyz';
const OTHER = ['1', '2', '.', ' ', ' ', '-', '[', ']'];
const START = '8. ab\n9. cd\n10. ef\n- gh\n- [ ] ij\n  1. kl\n\nmn op';
/** Each letter has its own bold and italic too. */
const boldOf = (c: string): boolean => c.charCodeAt(0) % 2 === 0;
const italicOf = (c: string): boolean => c.charCodeAt(0) % 3 === 0;
/** A seeded generator of numbers below `n`. */
function randoms(seed: number): (n: number) => number {
  let state = seed;
  return (n) => {
    state = (state * 1103515245 + 12345) % 2147483648;
    return Math.floor((state / 2147483648) * n);
  };
}

function start(full: boolean, whole: boolean): TestEditor {
  return new TestEditor(START, {
    full,
    extensions: full
      ? [listExtension, keymapExtension('sticky', 'macos', () => null)]
      : keymapExtension('sticky', 'macos', () => null),
    format: {
      // A note that is bold and italic as a whole, or one that is neither.
      bold: whole,
      italic: whole,
      runs: [...START].flatMap((c, i) =>
        LETTERS.includes(c)
          ? [
              {
                from: i,
                to: i + 1,
                font: c,
                bold: boldOf(c),
                italic: italicOf(c),
              },
            ]
          : [],
      ),
    },
  });
}

function check(editor: TestEditor, trail: string): void {
  const { length } = editor.state.doc;
  let end = 0;
  for (const range of editor.state.selection.ranges) {
    expect(range.from, trail).toBeGreaterThanOrEqual(end);
    expect(range.to, trail).toBeGreaterThanOrEqual(range.from);
    expect(range.to, trail).toBeLessThanOrEqual(length);
    end = range.to;
  }
  const format = editor.format;
  const fonts = new Array<string | undefined>(length);
  const bolds = new Array<boolean>(length).fill(format.bold);
  const italics = new Array<boolean>(length).fill(format.italic);
  let previous = { to: 0, look: '' };
  for (const run of format.runs) {
    expect(run.from, trail).toBeGreaterThanOrEqual(previous.to);
    expect(run.to, trail).toBeGreaterThan(run.from);
    expect(run.to, trail).toBeLessThanOrEqual(length);
    const look = JSON.stringify([run.font, run.size, run.bold, run.italic]);
    expect(run.from === previous.to && look === previous.look, trail).toBe(
      false,
    );
    previous = { to: run.to, look };
    fonts.fill(run.font, run.from, run.to);
    bolds.fill(run.bold ?? format.bold, run.from, run.to);
    italics.fill(run.italic ?? format.italic, run.from, run.to);
  }
  const doc = editor.doc;
  const wrong = [...doc.split('').entries()].filter(
    ([i, c]) =>
      LETTERS.includes(c) &&
      (fonts[i] !== c || bolds[i] !== boldOf(c) || italics[i] !== italicOf(c)),
  );
  expect(wrong, `${trail}\n${JSON.stringify(doc)}`).toEqual([]);
}

function select(editor: TestEditor, pick: (n: number) => number): void {
  const { length } = editor.state.doc;
  const ranges = Array.from({ length: pick(3) === 0 ? 2 + pick(4) : 1 }, () => {
    const anchor = pick(length + 1);
    const head =
      pick(2) === 0
        ? anchor
        : Math.max(0, Math.min(length, anchor + pick(13) - 6));
    return EditorSelection.range(anchor, head);
  });
  editor.dispatch({ selection: EditorSelection.create(ranges) });
}
/** What the sticky's copy writes, and our type's value. */
function copy(editor: TestEditor, type: 'copy' | 'cut'): [string, string] {
  const data: Record<string, string> = {};
  rememberCopy(editor.state);
  copyWithFormat(
    { state: editor.state, dispatch: (spec) => editor.dispatch(spec) },
    {
      type,
      clipboardData: {
        clearData: () => {},
        setData: (kind, value) => (data[kind] = value),
      },
    },
  );
  return [data['text/plain'] ?? '', data[CLIP_FORMAT_TYPE] ?? ''];
}
/** What a paste that puts nothing anywhere must leave as it was. */
function untouched(state: EditorState): unknown[] {
  return [
    state.doc,
    state.selection,
    state.field(formatField),
    state.field(historyField),
  ];
}
/** Each of those is the same object as before. */
function expectUntouched(state: EditorState, before: EditorState): void {
  const kept = untouched(before);
  for (const [i, part] of untouched(state).entries()) {
    expect(part, `part ${i}`).toBe(kept[i]);
  }
}
/** A paste as the sticky makes it. */
function paste(editor: TestEditor, [text, raw]: [string, string]): void {
  const host: PasteHost = {
    dest: 'sticky',
    stateOf: () => editor.state,
    apply: (_tab, spec) => editor.dispatch(spec),
    showLock: () => {},
    eolOf: () => '\n',
  };
  const flow = new PasteFlow(host, {
    // Without clips the text comes with the event, and nothing else is asked.
    env: { platform: 'linux' } as FieldDeps,
    readChunk: () => Promise.reject(new Error('no clip')),
    isLite: () => false,
    startConversion: () => {},
    locks: new PasteLocks(),
    lastLinewise: lastLinewiseCopy,
    reportFailure: () => {},
  });
  const before = editor.state;
  const inserts = text !== '' && text !== '\n';
  const carets = before.selection.ranges;
  // Two empty lines copied with nothing selected go in as lines.
  const nothing =
    text === '\n' &&
    lastLinewiseCopy() !== text &&
    carets.length === 2 &&
    carets.every((r) => r.empty);
  flow.onPaste(
    'sticky',
    { state: editor.state, contentDOM: editor },
    {
      clipboardData: {
        getData: (type) =>
          type === 'text/plain' ? text : type === CLIP_FORMAT_TYPE ? raw : '',
      },
      preventDefault: () => {},
    },
  );
  if (nothing && !inserts) {
    expectUntouched(editor.state, before);
  }
}
/** Two carets and a clip of one line break, which gives each an empty line. */
function emptyPaste(editor: TestEditor, pick: (n: number) => number): void {
  const { length } = editor.state.doc;
  if (length === 0) {
    return;
  }
  const at = pick(length);
  editor.dispatch({
    selection: EditorSelection.create([
      EditorSelection.cursor(at),
      EditorSelection.cursor(at + 1 + pick(length - at)),
    ]),
  });
  const before = editor.state;
  resetLinewiseCopy();
  paste(editor, ['\n', JSON.stringify({ length: 1, runs: [] })]);
  expectUntouched(editor.state, before);
}
/** Home with several carets: each goes where it goes alone. */
function home(editor: TestEditor, pick: (n: number) => number): void {
  const keys = ['Home', 'Cmd-ArrowLeft', 'Cmd-ArrowRight', 'Ctrl-a'];
  const key = keys[pick(keys.length)] ?? 'Home';
  const shift = key !== 'Ctrl-a' && pick(2) === 0;
  editor.wrap = 3 + pick(8);
  const { ranges, mainIndex } = editor.state.selection;
  const alone = ranges.map((range) => {
    editor.dispatch({ selection: EditorSelection.create([range]) });
    editor.press(key, shift);
    return editor.state.selection.main;
  });
  editor.dispatch({
    selection: EditorSelection.create([...ranges], mainIndex),
  });
  editor.press(key, shift);
  const expected = EditorSelection.create(alone, mainIndex);
  expect(editor.state.selection.toJSON()).toEqual(expected.toJSON());
}
/** A drag of the main selection, dropped as CodeMirror drops it. */
function drag(editor: TestEditor, pick: (n: number) => number): void {
  const { from, to } = editor.state.selection.main;
  if (from === to) {
    return;
  }
  const at = pick(editor.state.doc.length + 1);
  const move = pick(2) === 0;
  // A drop inside the dragged text moves nothing in a browser.
  if (at > from && at < to) {
    return;
  }
  editor.dispatch({ effects: setDrag.of({ from, to }) });
  const insert = { from: at, insert: editor.state.sliceDoc(from, to) };
  const changes = editor.state.changes(
    move ? [{ from, to }, insert] : [insert],
  );
  editor.dispatch({
    changes,
    selection: {
      anchor: changes.mapPos(at, -1),
      head: changes.mapPos(at, 1),
    },
    userEvent: move ? 'move.drop' : 'input.drop',
  });
}

const COMMANDS: StateCommand[] = [
  moveLineUp,
  moveLineDown,
  copyLineUp,
  copyLineDown,
  transposeChars,
  undo,
  redo,
];

function step(
  editor: TestEditor,
  full: boolean,
  clipboard: { value: [string, string] },
  pick: (n: number) => number,
): string {
  const kind = pick(full ? 18 : 13);
  switch (kind) {
    case 0:
      select(editor, pick);
      break;
    case 1: {
      // Letters typed here would take a neighbour's format, so none are.
      const text = OTHER[pick(OTHER.length)] ?? ' ';
      editor.dispatch(editor.state.replaceSelection(text), {
        userEvent: 'input.type',
      });
      if (full && text === ' ') {
        const follow = typedMarker(editor.state);
        if (follow !== null) {
          editor.dispatch(follow);
        }
      }
      break;
    }
    case 2:
      editor.run(COMMANDS[pick(COMMANDS.length)] ?? undo);
      break;
    case 3:
      editor.run(COMMANDS[pick(COMMANDS.length)] ?? redo);
      break;
    case 4:
      select(editor, pick);
      drag(editor, pick);
      break;
    case 5:
      clipboard.value = copy(editor, 'copy');
      break;
    case 6:
      clipboard.value = copy(editor, 'cut');
      break;
    case 7:
    case 8:
      paste(editor, clipboard.value);
      break;
    case 9:
      editor.dispatch(editor.state.replaceSelection('\n'), {
        userEvent: 'input',
      });
      break;
    case 10:
      editor.dispatch(editor.state.replaceSelection(''), {
        userEvent: 'delete',
      });
      break;
    case 11:
      emptyPaste(editor, pick);
      break;
    case 12:
      select(editor, pick);
      home(editor, pick);
      break;
    case 13:
    case 14: {
      const list =
        (['bullet', 'number', 'check'] as const)[pick(3)] ?? 'bullet';
      editor.dispatch(toggleList(editor.state, list) ?? {});
      break;
    }
    case 15:
      editor.dispatch(indentList(editor.state, pick(2) === 0) ?? {});
      break;
    case 16:
      editor.dispatch(
        (pick(2) === 0
          ? enterInList(editor.state)
          : backspaceInList(editor.state)) ?? {},
      );
      break;
    default:
      editor.dispatch(
        toggleCheck(editor.state, 1 + pick(editor.state.doc.lines)) ?? {},
      );
  }
  return `${kind}`;
}
/** Every undo must give the text and format of the history depth it lands on,
 *  and every redo those from before its undo. */
function watchHistory(editor: TestEditor, trail: () => string): void {
  const now = () => ({ doc: editor.doc, format: editor.format });
  const at = [now()];
  // By what was undone, not by depth: CodeMirror keeps no redo of a step whose
  // changes cancelled out.
  let redos: ReturnType<typeof now>[] = [];
  const dispatch = editor.dispatch;
  editor.dispatch = (...specs) => {
    const { doc } = editor.state;
    const before = { doc: doc.toString(), format: editor.format };
    dispatch(...specs);
    const depth = undoDepth(editor.state);
    const changed =
      editor.state.doc !== doc || !sameFormat(editor.format, before.format);
    const [only] = specs;
    if (only instanceof Transaction && only.isUserEvent('undo')) {
      expect(now(), `${trail()} undo ${depth}`).toEqual(at[depth]);
      if (changed) {
        redos.push(before);
      }
    } else if (only instanceof Transaction && only.isUserEvent('redo')) {
      if (changed) {
        expect(now(), `${trail()} redo ${depth}`).toEqual(redos.pop());
      }
    } else if (changed) {
      at[depth] = now();
      redos = [];
    }
  };
}

function run(seed: number, full: boolean): void {
  resetLinewiseCopy();
  const pick = randoms(seed);
  const editor = start(full, seed % 2 === 0);
  const first = { doc: editor.doc, format: editor.format };
  const clipboard = { value: ['', ''] as [string, string] };
  let trail = `seed ${seed} ${full ? 'full' : 'free'}:`;
  watchHistory(editor, () => trail);
  // Fewer steps than the history keeps.
  for (let i = 0; i < 60; i += 1) {
    if (i % 3 === 0) {
      select(editor, pick);
    }
    try {
      trail += ` ${step(editor, full, clipboard, pick)}`;
      check(editor, trail);
    } catch (e) {
      throw new Error(`${trail}: ${String(e)}`, { cause: e });
    }
  }
  while (redoDepth(editor.state) > 0) {
    editor.run(redo);
  }
  const last = { doc: editor.doc, format: editor.format };
  let count = 0;
  while (undoDepth(editor.state) > 0) {
    editor.run(undo);
    check(editor, `${trail} undo`);
    count += 1;
  }
  expect({ doc: editor.doc, format: editor.format }, trail).toEqual(first);
  for (let i = 0; i < count; i += 1) {
    editor.run(redo);
    check(editor, `${trail} redo`);
  }
  expect({ doc: editor.doc, format: editor.format }, trail).toEqual(last);
}

describe('random runs of edits', () => {
  for (const full of [true, false]) {
    const version = full ? 'full' : 'free';
    // Ten seeds a test, so a slow machine stays far from the time limit.
    for (let first = 1; first <= 80; first += 10) {
      it(`keep selection, format and history right, ${version} version, from seed ${first}`, () => {
        for (let seed = first; seed < first + 10; seed += 1) {
          run(seed, full);
        }
      });
    }
  }
});
/** The numbers of each list: the numbered lines of one indent that follow each
 *  other, deeper lines between them allowed. */
function numberLists(doc: string): number[][] {
  const lines = doc.split('\n');
  const widths = new Set(lines.map((line) => indentWidth(line, 4)));
  const lists: number[][] = [];
  for (const width of widths) {
    let list: number[] = [];
    for (const line of [...lines, '']) {
      const own = indentWidth(line, 4);
      if (line.trim() !== '' && own > width) {
        continue;
      }
      const marker = parseMarker(line);
      if (line.trim() !== '' && own === width && marker?.kind === 'number') {
        list.push(marker.value);
      } else if (list.length > 0) {
        lists.push(list);
        list = [];
      }
    }
  }
  return lists;
}
const ordered = (list: number[]): boolean =>
  list.every((n, i) => i === 0 || n === (list[i - 1] ?? 0) + 1);
/** Lines of items, plain text, bullets and blanks whose numbered lists count by
 *  `step`: in order with 1, out of order with 7. */
function listDoc(pick: (n: number) => number, step: number): string {
  const kinds = Array.from({ length: 6 + pick(8) }, () => pick(7));
  // The number each indent goes on from.
  const next = new Map<number, number>();
  return kinds
    .map((kind, i) => {
      const width = kind === 1 ? 2 : 0;
      if (kind <= 1) {
        const value = next.get(width) ?? 1 + pick(40);
        next.set(width, value + step);
        if (width === 0) {
          next.delete(2);
        }
        return `${' '.repeat(width)}${value}. w${i}`;
      }
      if (kind === 2) {
        return `  w${i}`;
      }
      next.clear();
      return [`w${i}`, `- w${i}`, '', `w${i}`][kind - 3] ?? '';
    })
    .join('\n');
}
/** One move, copy or join of whole lines, with one or several carets. */
function moveLines(editor: TestEditor, pick: (n: number) => number): string {
  const { doc } = editor.state;
  const at = (): number => doc.line(1 + pick(doc.lines)).from;
  const carets = Array.from({ length: 1 + pick(4) }, () =>
    EditorSelection.cursor(at()),
  );
  editor.dispatch({ selection: EditorSelection.create(carets) });
  const kind = pick(7);
  const first = 1 + pick(doc.lines - 1);
  const last = first + pick(Math.min(3, doc.lines - first));
  const from = doc.line(first).from;
  const to = doc.line(last).to + 1;
  if (kind < 4) {
    editor.run(
      [moveLineUp, moveLineDown, copyLineUp, copyLineDown][kind] ?? moveLineUp,
    );
  } else if (kind === 4) {
    const drop = at();
    if (drop < from || drop > to) {
      const move = pick(2) === 0;
      editor.dispatch({ effects: setDrag.of({ from, to }) });
      const insert = { from: drop, insert: doc.sliceString(from, to) };
      editor.dispatch({
        changes: move ? [{ from, to }, insert] : [insert],
        userEvent: move ? 'move.drop' : 'input.drop',
      });
    }
  } else if (kind === 5) {
    editor.dispatch({ changes: { from, to }, userEvent: 'delete' });
  } else {
    // Backspace at each caret's line start.
    const joins = editor.state.selection.ranges
      .filter((r) => r.head > 0)
      .map((r) => ({ from: r.head - 1, to: r.head }));
    editor.dispatch({ changes: joins, userEvent: 'delete.backward' });
  }
  return `${kind}`;
}

describe('random moves of numbered lines', () => {
  for (let first = 1; first <= 2000; first += 500) {
    it(`leave lists in order, or untouched if they were not, from seed ${first}`, () => {
      for (let seed = first; seed < first + 500; seed += 1) {
        const pick = randoms(seed);
        for (const step of [1, 7]) {
          const editor = new TestEditor(listDoc(pick, step));
          const before = editor.doc;
          if (editor.state.doc.lines < 2) {
            continue;
          }
          const kind = moveLines(editor, pick);
          const trail = `seed ${seed} step ${step} kind ${kind}\n${JSON.stringify(before)}\n${JSON.stringify(editor.doc)}`;
          if (step === 1) {
            expect(
              numberLists(editor.doc).filter((l) => !ordered(l)),
              trail,
            ).toEqual([]);
          } else if (numberLists(before).every((l) => l.length > 1)) {
            const old = new Set(numberLists(before).flat());
            expect(
              numberLists(editor.doc)
                .flat()
                .filter((n) => !old.has(n)),
              trail,
            ).toEqual([]);
          }
        }
      }
    });
  }
});
