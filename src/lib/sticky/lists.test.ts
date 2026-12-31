// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import { afterEach, describe, expect, it, vi } from 'vitest';
import {
  EditorSelection,
  EditorState,
  Text,
  type Line,
  type StateCommand,
  type TransactionSpec,
} from '@codemirror/state';
import { EditorView, type Command } from '@codemirror/view';
import {
  cursorLineBoundaryBackward,
  cursorLineBoundaryLeft,
  cursorLineBoundaryRight,
  cursorLineStart,
  selectLineBoundaryBackward,
  selectLineBoundaryLeft,
} from '@codemirror/commands';
import { loadLanguage } from '../editor/language';
import { keymapExtension } from '../editor/keymap';
import { pasteLocks } from '../util/pasteLock';
import { STICKY_KEY } from '../util/pasteFlow';
import { ComposedText, keepBox, pressedBox } from './composedText';
import {
  boxHandlers,
  clickCheckbox,
  listExtension,
  ListMarks,
} from './listExtension';
import { isListKind, toggleCheck, toggleList, typedMarker } from './lists';
import { parseMarker, type ListKind } from './marker';
import { renumberChanges } from './renumber';
import { TestEditor, type TestOptions } from './testEditor';
import { viewWatch } from './viewWatch';
/** The editor's own order: the list keys, the sticky's keys, the language. */
const markdown = await loadLanguage('Markdown', false);
function editor(marked: string, options: TestOptions = {}): TestEditor {
  return new TestEditor(marked, {
    ...options,
    extensions: [
      listExtension,
      keymapExtension('sticky', 'macos', () => null),
      markdown ?? [],
    ],
  });
}
/** What `key` turns `marked` into. */
function press(marked: string, key: string, shift = false): string {
  const made = editor(marked);
  made.press(key, shift);
  return made.marked;
}

describe('markers', () => {
  it('are bullets, checkboxes and numbers after leading blanks', () => {
    const read = (text: string): unknown => {
      const m = parseMarker(text);
      return m === null ? null : [m.kind, m.indent, m.length, m.checked];
    };
    expect(read('- a')).toEqual(['bullet', 0, 2, false]);
    expect(read('\t  - a')).toEqual(['bullet', 3, 5, false]);
    expect(read('- [ ] a')).toEqual(['check', 0, 6, false]);
    expect(read('  - [x] a')).toEqual(['check', 2, 8, true]);
    expect(read('- [X] a')).toEqual(['check', 0, 6, true]);
    expect(read('1. a')).toEqual(['number', 0, 3, false]);
    expect(read('123456789) a')).toEqual(['number', 0, 11, false]);
    expect(read('2.\ta')).toEqual(['number', 0, 3, false]);
    for (const not of [
      '-a',
      '-',
      '* a',
      '1.a',
      '1234567890. a',
      'a - b',
      '[ ] a',
      '',
    ]) {
      expect(read(not), not).toBeNull();
    }
  });
});

describe('typing', () => {
  /** Types a blank at every caret through the editor's input handlers. */
  const type = (marked: string, carets?: number[]): TestEditor => {
    const made = editor(marked);
    if (carets !== undefined) {
      made.dispatch({
        selection: EditorSelection.create(
          carets.map((at) => EditorSelection.cursor(at)),
        ),
      });
    }
    const { from } = made.state.selection.main;
    const insert = () =>
      made.state.update(made.state.replaceSelection(' '), {
        userEvent: 'input.type',
      });
    const handled = made.state
      .facet(EditorView.inputHandler)
      .some((h) => h(made.view, from, from, ' ', insert));
    if (!handled) {
      made.dispatch(insert());
    }
    return made;
  };

  it('a blank after brackets makes a checkbox', () => {
    expect(type('[]|').marked).toBe('- [ ] |');
    expect(type('[ ]|').marked).toBe('- [ ] |');
    expect(type('  [x]|').marked).toBe('  - [x] |');
    expect(type('- []|rest').marked).toBe('- [ ] |rest');
    expect(type('- [x]|').marked).toBe('- [x] |');
  });

  it('leaves other brackets alone', () => {
    expect(type('a []|').marked).toBe('a [] |');
    expect(type('[y]|').marked).toBe('[y] |');
    expect(typedMarker(editor('[] a|').state)).toBeNull();
  });

  it('works at every caret, each at its own line start', () => {
    const made = type('[]\n- [x]\na []\n  [ ]', [2, 8, 13, 19]);
    expect(made.doc).toBe('- [ ] \n- [x] \na [] \n  - [ ] ');
    expect(made.state.selection.ranges.map((r) => r.head)).toEqual([
      6, 13, 19, 28,
    ]);
    made.undo();
    expect(made.doc).toBe('[] \n- [x] \na [] \n  [ ] ');
  });

  it('gives back what was typed with one undo', () => {
    const made = type('[]|');
    made.undo();
    expect(made.marked).toBe('[] |');
  });

  it('does nothing of its own while composing', () => {
    const made = editor('[]|');
    made.composing = true;
    const handled = made.state
      .facet(EditorView.inputHandler)
      .some((h) =>
        h(made.view, 2, 2, ' ', () => made.state.update({ changes: [] })),
      );
    expect(handled).toBe(false);
  });
});

describe('Enter', () => {
  it('starts the next item of the same kind and indent', () => {
    expect(press('- a|', 'Enter')).toBe('- a\n- |');
    expect(press('  - [x] a|', 'Enter')).toBe('  - [x] a\n  - [ ] |');
    expect(press('3) a|', 'Enter')).toBe('3) a\n4) |');
    expect(press('1. a|b', 'Enter')).toBe('1. a\n2. |b');
    expect(press('- |ab', 'Enter')).toBe('- \n- |ab');
  });

  it('counts the items below on', () => {
    expect(press('1. a|\n2. b\n3. c', 'Enter')).toBe('1. a\n2. |\n3. b\n4. c');
  });

  it('removes the marker of an item without text', () => {
    expect(press('- [ ] |', 'Enter')).toBe('|');
    expect(press('1. a\n  2. |\n3. c', 'Enter')).toBe('1. a\n  |\n3. c');
  });

  it('does what it does today before the text', () => {
    expect(press('|- a', 'Enter')).toBe('\n|- a');
    expect(press('plain|', 'Enter')).toBe('plain\n|');
  });

  it('works on an empty second item with Markdown loaded', () => {
    expect(markdown).not.toBeNull();
    expect(press('# T\n\n- a\n- |', 'Enter')).toBe('# T\n\n- a\n|');
  });
});

describe('Backspace', () => {
  it('removes a marker right after it', () => {
    expect(press('- |a', 'Backspace')).toBe('|a');
    expect(press('  12. |a', 'Backspace')).toBe('  |a');
  });

  it('removes the second marker with Markdown loaded', () => {
    expect(press('# T\n\n- a\n- |b', 'Backspace')).toBe('# T\n\n- a\n|b');
  });
});

describe('Tab', () => {
  it('indents list lines and starts a deeper list at 1', () => {
    expect(press('1. a\n2. |b\n3. c', 'Tab')).toBe('1. a\n  1. |b\n2. c');
    expect(press('1. a\n|2. b\n3. c|\n4. d', 'Tab')).toBe(
      '1. a\n  |1. b\n  2. c|\n2. d',
    );
  });

  it('joins the deeper list above', () => {
    expect(press('1. a\n  1. x\n2. |b\n3. c', 'Tab')).toBe(
      '1. a\n  1. x\n  2. |b\n2. c',
    );
  });

  it('outdents with Shift and counts both lists on', () => {
    expect(press('1. a\n  1. |b\n  2. x\n2. c', 'Tab', true)).toBe(
      '1. a\n2. |b\n  1. x\n3. c',
    );
    expect(press('- a\n\t- b|', 'Tab', true)).toBe('- a\n- b|');
  });

  it('counts the list on when its first item is indented', () => {
    expect(press('1. |a\n2. b\n3. c', 'Tab')).toBe('  1. |a\n1. b\n2. c');
  });

  it('stays as it is with a line that is no list line', () => {
    expect(press('- a|\nb|', 'Tab')).toBe('  - a|\n  b|');
    expect(press('a|', 'Tab')).toBe('a\t|');
  });
});

describe('Home', () => {
  it('goes to the text, and from there to the line start', () => {
    for (const key of ['Home', 'Cmd-ArrowLeft', 'Ctrl-a']) {
      expect(press('  - ab|', key), key).toBe('  - |ab');
      expect(press('  - |ab', key), key).toBe('|  - ab');
      expect(press('|10. ab', key), key).toBe('10. |ab');
    }
  });

  it('steps from a wrapped row to the text and then the line start', () => {
    const rows = (marked: string, shift: boolean): string[] => {
      const made = editor(marked);
      made.wrap = 5;
      return [1, 2, 3].map(() => {
        made.press('Home', shift);
        return made.marked;
      });
    };
    expect(rows('- abcdefghi|j', false)).toEqual([
      '- abcdefgh|ij',
      '- |abcdefghij',
      '|- abcdefghij',
    ]);
    expect(rows('- abcde|fghij', false)).toEqual([
      '- abc|defghij',
      '- |abcdefghij',
      '|- abcdefghij',
    ]);
    expect(rows('- abcdefghi|j', true)).toEqual([
      '- abcdefgh|i|j',
      '- |abcdefghi|j',
      '|- abcdefghi|j',
    ]);
  });

  it("leaves a caret on a plain line to CodeMirror's own command", () => {
    // A list line, a wrapped plain line and an indented one.
    const doc = '- ab\nabcdefghij\n   indented';
    const keys: [string, StateCommand | Command, boolean][] = [
      ['Home', cursorLineBoundaryBackward, false],
      ['Home', selectLineBoundaryBackward, true],
      ['Cmd-ArrowLeft', cursorLineBoundaryLeft, false],
      ['Cmd-ArrowLeft', selectLineBoundaryLeft, true],
      ['Ctrl-a', cursorLineStart, false],
    ];
    const plain = [doc.indexOf('hij') + 1, doc.length - 2];
    for (const [key, command, shift] of keys) {
      // CodeMirror's command with the plain carets alone.
      const alone = editor(doc);
      const both = editor(doc);
      for (const made of [alone, both]) {
        made.wrap = 5;
      }
      const carets = plain.map((at) => EditorSelection.cursor(at));
      alone.dispatch({ selection: EditorSelection.create(carets) });
      both.dispatch({
        selection: EditorSelection.create([
          EditorSelection.cursor(4),
          ...carets,
        ]),
      });
      for (let press = 1; press <= 3; press += 1) {
        (command as Command)(alone.view);
        both.press(key, shift);
        const ends = (made: TestEditor): number[][] =>
          made.state.selection.ranges
            .filter((r) => r.head > 4)
            .map((r) => [r.anchor, r.head]);
        expect(ends(both), `${key} ${shift} ${press}`).toEqual(ends(alone));
      }
    }
  });

  it('selects the same way with Shift', () => {
    expect(press('- ab|', 'Home', true)).toBe('- |ab|');
    expect(press('- ab|', 'Cmd-ArrowLeft', true)).toBe('- |ab|');
  });
  /** A selection as a double or triple click makes it: with no direction yet. */
  function clicked(doc: string, from: number, to: number): TestEditor {
    const made = editor(doc);
    made.dispatch({
      selection: EditorSelection.create([
        EditorSelection.undirectionalRange(from, to),
      ]),
    });
    return made;
  }
  const ends = (made: TestEditor): number[] => [
    made.state.selection.main.anchor,
    made.state.selection.main.head,
  ];

  it('keeps a double-clicked word covered with Shift', () => {
    for (const key of ['Home', 'Cmd-ArrowLeft']) {
      const made = clicked('- one two three', 6, 9);
      made.press(key, true);
      expect(ends(made), key).toEqual([9, 2]);
      made.press(key, true);
      expect(ends(made), key).toEqual([9, 0]);
      // The first word: the head is at the text already.
      const first = clicked('- one two', 2, 5);
      first.press(key, true);
      expect(ends(first), key).toEqual([5, 0]);
      // Dragged down to a plain line: the head is on the list line.
      const dragged = clicked('- one two\nabc', 6, 13);
      dragged.press(key, true);
      expect(ends(dragged), key).toEqual([13, 2]);
    }
  });

  it('keeps a triple-clicked line with Shift, as CodeMirror does', () => {
    const lines: [string, number, number][] = [
      ['- one\n- two', 0, 6],
      ['- one\nabc', 0, 6],
      ['abc\n- two', 0, 4],
      ['  - one\n- two', 0, 8],
      ['- one', 0, 5],
    ];
    for (const [doc, from, to] of lines) {
      for (const [key, command] of [
        ['Home', selectLineBoundaryBackward],
        ['Cmd-ArrowLeft', selectLineBoundaryLeft],
      ] as const) {
        const made = clicked(doc, from, to);
        const alone = clicked(doc, from, to);
        made.press(key, true);
        command(alone.view);
        expect(ends(made), `${JSON.stringify(doc)} ${key}`).toEqual(
          ends(alone),
        );
      }
    }
  });
  /** The positions some range holds. */
  const held = (made: TestEditor): Set<number> =>
    new Set(
      made.state.selection.ranges.flatMap((r) =>
        Array.from({ length: r.to - r.from }, (_, i) => r.from + i),
      ),
    );
  const shiftKeys = [
    ['Home', selectLineBoundaryBackward],
    ['Cmd-ArrowLeft', selectLineBoundaryLeft],
  ] as const;

  it("is left to CodeMirror when it starts before the item's text", () => {
    const lines: [string, number, number, number[]][] = [
      ['  12. num x', 2, 4, [4, 0]],
      ['1. a\n  1. sub item', 7, 8, [8, 5]],
      ['  - one', 2, 3, [3, 0]],
      ['- top\n  - one two\n  - three', 8, 17, [17, 6]],
      ['1. x', 1, 2, [2, 0]],
    ];
    for (const [doc, from, to, expected] of lines) {
      for (const [key] of shiftKeys) {
        const made = clicked(doc, from, to);
        made.press(key, true);
        expect(ends(made), `${JSON.stringify(doc)} ${key}`).toEqual(expected);
      }
    }
  });

  it('loses no clicked text that CodeMirror keeps', () => {
    const doc =
      '- top\n  - one two three\n  12. num x\n1. x\n\n    plain text\n' +
      '- [ ] box item\n- a\n- b\nlast';
    let seed = 7;
    const pick = (n: number): number => {
      seed = (seed * 48271) % 2147483647;
      return seed % n;
    };
    const made = editor(doc);
    const alone = editor(doc);
    for (let i = 0; i < 3000; i += 1) {
      const ranges = Array.from({ length: 1 + pick(3) }, () => {
        const from = pick(doc.length);
        const to = from + 1 + pick(Math.min(14, doc.length - from));
        return EditorSelection.undirectionalRange(from, to);
      });
      const selection = EditorSelection.create(ranges);
      // Ranges that overlap are merged into one that has a direction.
      if (!selection.ranges.every((range) => range.undirectional)) {
        continue;
      }
      const [key, command] = shiftKeys[pick(2)]!;
      const wrap = pick(2) === 0 ? Infinity : 3 + pick(6);
      for (const each of [made, alone]) {
        each.wrap = wrap;
        each.dispatch({ selection });
      }
      const before = held(made);
      made.press(key, true);
      command(alone.view);
      const trail = `${i} ${key} ${wrap} ${JSON.stringify(selection.toJSON())}`;
      const kept = held(made);
      const lost = [...held(alone)].filter(
        (at) => before.has(at) && !kept.has(at),
      );
      expect(lost, trail).toEqual([]);
      const [only, ...others] = selection.ranges;
      if (others.length === 0) {
        const line = made.state.doc.lineAt(only!.from);
        const text = line.from + (parseMarker(line.text)?.length ?? 0);
        if (only!.from < text) {
          expect(ends(made), trail).toEqual(ends(alone));
        }
      }
    }
  });

  it('moves the head of a selection that has a direction, as before', () => {
    for (const [key] of shiftKeys) {
      const made = editor('- one two three');
      made.dispatch({ selection: EditorSelection.range(6, 9) });
      made.press(key, true);
      expect(ends(made), key).toEqual([6, 2]);
    }
  });

  it('leaves the ends of a clicked selection alone without Shift', () => {
    const made = clicked('- one\n- two', 0, 6);
    made.press('Home');
    expect(made.marked).toBe('- one\n- |two');
  });

  it('goes by the line, not the row, with Control-A', () => {
    for (const start of ['- abcdefghi|j', '- abcde|fghij', '- abc|defghij']) {
      const made = editor(start);
      made.wrap = 5;
      made.press('Ctrl-a');
      expect(made.marked, start).toBe('- |abcdefghij');
      made.press('Ctrl-a');
      expect(made.marked, start).toBe('|- abcdefghij');
    }
    // No Shift variant is bound.
    expect(editor('- ab|').press('Ctrl-a', true)).toBe(false);
  });
});

describe('the list buttons', () => {
  const button = (marked: string, kind: ListKind): string => {
    const made = editor(marked);
    const spec = toggleList(made.state, kind);
    made.dispatch(spec ?? {});
    return made.doc;
  };

  it('mark every touched line but blank ones', () => {
    expect(button('|a\n\nb|\nc', 'bullet')).toBe('- a\n\n- b\nc');
    expect(button('|a\nb\n|c', 'check')).toBe('- [ ] a\n- [ ] b\nc');
  });

  it('put their marker in place of another one', () => {
    expect(button('|1. a\n- b\n- [x] c|', 'bullet')).toBe('- a\n- b\n- c');
    expect(button('|- [x] a\nb|', 'check')).toBe('- [x] a\n- [ ] b');
  });

  it('take the markers off when all are of their kind', () => {
    expect(button('|- a\n  - b|', 'bullet')).toBe('a\n  b');
    expect(isListKind(editor('|- a\n- b|').state, 'bullet')).toBe(true);
    expect(isListKind(editor('|- a\nb|').state, 'bullet')).toBe(false);
  });

  it('put the marker before a space that is not an indent', () => {
    expect(button('|\u3000a|', 'bullet')).toBe('- \u3000a');
  });

  it('number from 1, or on from a numbered line directly above', () => {
    expect(button('|a\nb|', 'number')).toBe('1. a\n2. b');
    expect(button('4) x\n|a\nb|', 'number')).toBe('4) x\n5) a\n6) b');
    expect(button('4. x\n\n|a|', 'number')).toBe('4. x\n\n1. a');
    expect(button('|a\n  b\nc|', 'number')).toBe('1. a\n  1. b\n2. c');
  });

  it('keep the selection on the text, as one undo step', () => {
    const made = editor('|a\nb|');
    made.dispatch(toggleList(made.state, 'bullet') ?? {});
    expect(made.marked).toBe('- |a\n- b|');
    made.undo();
    expect(made.doc).toBe('a\nb');
  });
});

describe('a checkbox click', () => {
  afterEach(() => pasteLocks.drop(STICKY_KEY));

  it('ticks and unticks in the text', async () => {
    const made = editor('- [ ] a\n  - [x] b|');
    await clickCheckbox(made.view, 3);
    await clickCheckbox(made.view, 13);
    expect(made.doc).toBe('- [x] a\n  - [ ] b');
    expect(toggleCheck(editor('- a').state, 1)).toBeNull();
    expect(toggleCheck(made.state, 9)).toBeNull();
  });
  /** A view in a composition that ends when the editor loses the focus. */
  const composing = (made: TestEditor, ended: () => void) => {
    const log: string[] = [];
    let end = (): void => {};
    made.composing = true;
    const view = made.view;
    Object.assign(view, {
      contentDOM: {
        addEventListener: (_type: string, done: () => void) => (end = done),
        removeEventListener: () => {},
        blur: () => {
          log.push('blur');
          // What was being composed is committed.
          made.dispatch({
            changes: { from: made.state.doc.length, insert: 'b' },
          });
          made.composing = false;
          ended();
          end();
        },
      },
      focus: () => log.push('focus'),
      plugin: () => null,
      dispatch: (spec: TransactionSpec) => {
        log.push('toggle');
        made.dispatch(spec);
      },
    });
    return { view, log };
  };

  it('ends a composition first', async () => {
    const made = editor('- [ ] a');
    const { view, log } = composing(made, () => {});
    await clickCheckbox(view, 3);
    expect(log).toEqual(['blur', 'focus', 'toggle']);
    expect(made.doc).toBe('- [x] ab');
  });

  /** What the end of a composition writes, then a click on the box whose
   *  character is at `box`. */
  const clickOver = async (
    marked: string,
    box: number,
    changes: { from: number; to?: number; insert?: string },
  ): Promise<string> => {
    const made = new TestEditor(marked, { extensions: viewWatch });
    const { view } = composing(made, () => made.dispatch({ changes }));
    await clickCheckbox(view, box);
    return made.doc;
  };

  it('follows the box when lines above are joined', async () => {
    // By number, the press would now tick the item after it.
    expect(
      await clickOver('xxxxxxxx\ny\n- [ ] a\n- [ ] z|', 14, { from: 0, to: 9 }),
    ).toBe('y\n- [x] a\n- [ ] zb');
    // Onto the line above: the box is plain text then, and nothing is ticked.
    expect(await clickOver('- [ ] x\n- [ ] a|', 11, { from: 7, to: 8 })).toBe(
      '- [ ] x- [ ] ab',
    );
  });

  it('follows the box when lines below are joined', async () => {
    expect(
      await clickOver('- [ ] a\n- [ ] z\ny|', 3, { from: 15, to: 16 }),
    ).toBe('- [x] a\n- [ ] zyb');
  });

  it('ticks no other box that comes to where a deleted one was', async () => {
    // The character in the box of `z` comes to where that of `a` was.
    expect(
      await clickOver('- [ ] a\n- [ ] z|', 3, {
        from: 0,
        to: 11,
        insert: '- [',
      }),
    ).toBe('- [ ] zb');
  });

  it('ticks nothing when the box is gone', async () => {
    expect(await clickOver('- [ ] a\n- [ ] z|', 3, { from: 0, to: 8 })).toBe(
      '- [ ] zb',
    );
  });

  it('follows the box of an indented item when its indent goes', async () => {
    expect(
      await clickOver('- [ ] a\n    - [ ] z|', 15, { from: 8, to: 12 }),
    ).toBe('- [ ] a\n- [x] zb');
  });

  it('follows the character in the box when text comes ahead of it', async () => {
    // What is written there puts the character on the next line.
    expect(await clickOver('- [ ] a|', 3, { from: 3, insert: ']\n- [' })).toBe(
      '- []\n- [x] ab',
    );
  });

  it('follows the box no longer than the composition', async () => {
    const made = new TestEditor('- [ ] a', { extensions: viewWatch });
    const { view } = composing(made, () => {});
    await clickCheckbox(view, 3);
    const later = made.state.update({ changes: { from: 0, insert: 'x' } });
    // Its own mapping is done before the watch for more.
    expect(later.state.doc.toString()).toBe('x- [x] ab');
    const followed = vi.spyOn(later.changes, 'mapPos');
    made.dispatch(later);
    expect(followed).not.toHaveBeenCalled();
  });

  it('does nothing when a paste locks the note as the composition ends', async () => {
    const made = editor('- [ ] a');
    const { view } = composing(made, () => {
      pasteLocks.begin(STICKY_KEY, 'wait');
    });
    await clickCheckbox(view, 3);
    expect(made.doc).toBe('- [ ] ab');
  });

  it('does nothing while a paste locks the note', async () => {
    const made = editor('- [ ] a');
    pasteLocks.begin(STICKY_KEY, 'wait');
    await clickCheckbox(made.view, 3);
    expect(made.doc).toBe('- [ ] a');
  });

  it('leaves a composition alone while a paste locks the note', async () => {
    const made = editor('- [ ] a');
    const { view, log } = composing(made, () => {});
    pasteLocks.begin(STICKY_KEY, 'wait');
    await clickCheckbox(view, 3);
    expect(log).toEqual([]);
    expect(made.composing).toBe(true);
    expect(made.doc).toBe('- [ ] a');
  });
});

describe('a checkbox press while composing or waiting', () => {
  afterEach(() => void vi.unstubAllGlobals());
  /** `chromium`: the composition is finished from outside and the rest waits.
   *  `running`: the same order, and it still runs at the press. `webkit`:
   *  WebKit's order, and it still runs. `none`: there is none. */
  type Engine = 'chromium' | 'running' | 'webkit' | 'none';
  interface Setup {
    over?: [number, number][];
    caret?: number;
    engine?: Engine;
    /** The composed text is announced, and read only as the composition ends. */
    unread?: boolean;
  }
  /** `か` composed at the main caret, over the ranges too. One over two lines
   *  that shares one with the caret is not written yet. `under` is where the
   *  mark under the pointer starts. */
  const composed = async (doc: string, under: number, setup: Setup = {}) => {
    const { over = [[1, 4]], caret = 0, engine = 'chromium', unread } = setup;
    const webkit = engine === 'webkit';
    vi.stubGlobal('navigator', {
      vendor: webkit ? 'Apple Computer, Inc.' : '',
    });
    const made = new TestEditor(doc, { extensions: viewWatch });
    const main = EditorSelection.cursor(caret);
    const selection = EditorSelection.create(
      [main, ...over.map(([a, b]) => EditorSelection.range(a, b))],
      0,
    );
    made.dispatch({ selection });
    const heard = new Map<string, (event: object) => void>();
    const listen = (type: string, listener: (event: object) => void): void => {
      heard.set(type, listener);
    };
    let found: object | null = null;
    const inside = {};
    const view = made.view;
    let ended = (): void => {};
    const contentDOM = {
      contains: () => true,
      ownerDocument: {
        addEventListener: listen,
        removeEventListener: () => {},
        getSelection: () => null,
      },
      addEventListener: (_type: string, done: () => void) => (ended = done),
      removeEventListener: () => {},
      // WebKit commits as the editor loses the focus. Chromium keeps the text
      // that is there.
      blur: () => {
        if (webkit) {
          fire('beforeinput', { inputType: 'deleteCompositionText' });
          plugin.take(false);
          fire('beforeinput', {
            inputType: 'insertFromComposition',
            data: 'か',
          });
          plugin.take(false);
        }
        plugin.compositionend();
        made.composing = false;
        ended();
      },
    };
    Object.assign(view, {
      dom: { addEventListener: listen, removeEventListener: () => {} },
      contentDOM,
      root: { activeElement: null },
      inputState: {
        lastFocusTime: 0,
        get composed() {
          return found;
        },
        set composed(value: object | null) {
          found = value;
        },
      },
      plugin: () => plugin,
      posAtDOM: () => under,
      focus: () => {},
      observer: { flush: () => {} },
    });
    const plugin = new ComposedText(view);
    const dispatch = made.dispatch;
    made.dispatch = (...specs): void => {
      const startState = made.state;
      const tr = startState.update(...(specs as TransactionSpec[]));
      dispatch(tr);
      plugin.update({
        transactions: [tr],
        state: tr.state,
        startState,
      } as never);
    };
    Object.assign(view, { dispatch: made.dispatch });
    const fire = (type: string, init: object = {}): void =>
      heard.get(type)!({ type, target: inside, ...init });
    if (engine !== 'none') {
      made.composing = engine !== 'chromium';
      fire('compositionstart');
      fire('beforeinput', { inputType: 'insertCompositionText', data: 'か' });
      if (!unread) {
        plugin.take(false);
      }
      if (engine === 'chromium') {
        plugin.compositionend();
        await Promise.resolve();
        await Promise.resolve();
      }
    }
    /** Puts the pointer over the box of the line that has `label`. */
    const aim = (label: string): void => {
      under = made.state.doc.lineAt(made.doc.indexOf(label)).from;
    };
    /** A press on the box, or elsewhere, heard by the document first. */
    const press = async (detail: number, on: boolean): Promise<boolean> => {
      fire('mousedown', { detail, button: 0, buttons: 1 });
      const preventDefault = vi.fn();
      const handled = boxHandlers.mousedown(
        {
          button: 0,
          detail,
          target: { closest: () => (on ? inside : null) },
          preventDefault,
        } as unknown as MouseEvent,
        view,
      );
      // Prevented exactly when the press is a box's.
      expect(preventDefault).toHaveBeenCalledTimes(handled ? 1 : 0);
      await new Promise((done) => setTimeout(done, 0));
      return handled;
    };
    return { made, view, press, aim };
  };
  const waiting = (
    doc: string,
    under: number,
    over: [number, number] = [1, 4],
  ) => composed(doc, under, { over: [over] });
  const doc = 'ab\ncd\n- [ ] x\n- [ ] y';

  it('follows the box, and has the composition whole before the tick', async () => {
    const { made, view } = await waiting(doc, 7);
    expect(made.doc).toBe('かab\ncd\n- [ ] x\n- [ ] y');
    await clickCheckbox(view, 10);
    const composed = 'かaかd\n- [ ] x\n- [ ] y';
    const ticked = 'かaかd\n- [x] x\n- [ ] y';
    expect(made.doc).toBe(ticked);
    made.undo();
    expect(made.doc).toBe(composed);
    made.undo();
    expect(made.doc).toBe(doc);
    made.redo();
    expect(made.doc).toBe(composed);
    made.redo();
    expect(made.doc).toBe(ticked);
  });

  // Without following it, the old place of the box is on the line below.
  it('ticks the box where it is once the rest is written', async () => {
    const { made, view } = await waiting(
      'abcdefgh\nijklmnop\n- [ ] x\n- [ ] y',
      19,
      [1, 16],
    );
    await clickCheckbox(view, 22);
    expect(made.doc).toBe('かaかp\n- [x] x\n- [ ] y');
  });

  it('gives the further clicks of a press to the same box', async () => {
    // The mark of `x` starts at 7 while waiting, the one of `y` comes after.
    const { made, view, press } = await waiting(doc, 7);
    expect(await press(1, true)).toBe(true);
    expect(made.doc).toBe('かaかd\n- [x] x\n- [ ] y');
    expect(pressedBox(view)).toBe(8);
    // Over no box, and then over what would read as another.
    expect(await press(2, false)).toBe(true);
    expect(made.doc).toBe('かaかd\n- [ ] x\n- [ ] y');
    Object.assign(view, { posAtDOM: () => 13 });
    expect(await press(3, true)).toBe(true);
    expect(made.doc).toBe('かaかd\n- [x] x\n- [ ] y');
    // A new click is for the box pressed.
    expect(await press(1, true)).toBe(true);
    expect(pressedBox(view)).toBeUndefined();
    expect(made.doc).toBe('かaかd\n- [x] x\n- [x] y');
  });

  it('takes no press off a box as one for it', async () => {
    const { made, press } = await waiting(doc, 7);
    expect(await press(1, false)).toBe(false);
    expect(await press(2, false)).toBe(false);
    expect(made.doc).toBe('かab\ncd\n- [ ] x\n- [ ] y');
  });

  interface Note extends Setup {
    doc: string;
    caret: number;
    over: [number, number][];
    /** A line of the box pressed, and the note once the rest is written. */
    box: string;
    rest: string;
  }
  const items: Note = {
    doc: '- [ ] abcd\n- [ ] efgh',
    caret: 19,
    over: [[8, 11]],
    box: 'ef',
    rest: '- [ ] abか- [ ] efかgh',
  };
  const plain: Note = {
    doc: 'abcd\n- [ ] efgh',
    caret: 13,
    over: [[2, 5]],
    box: 'ef',
    rest: 'abか- [ ] efかgh',
  };
  const above: Note = {
    doc: 'abcd\nefgh\n- [ ] one\n- [ ] two',
    caret: 7,
    over: [[2, 5]],
    box: 'one',
    rest: 'abかefかgh\n- [ ] one\n- [ ] two',
  };
  // The range below is written with the first step.
  const around: Note = {
    doc: 'abcd\nefgh\n- [ ] one\nij\nkl',
    caret: 7,
    over: [
      [2, 5],
      [21, 24],
    ],
    box: 'one',
    rest: 'abかefかgh\n- [ ] one\niかl',
  };
  const gone: Note = {
    doc: 'abcd\n- [ ] x\n- [ ] y',
    caret: 12,
    over: [[2, 9]],
    box: 'x',
    rest: 'abか] xか\n- [ ] y',
  };
  const on = async (note: Note, engine: Engine) => {
    const made = await composed(note.doc, 0, { ...note, engine });
    made.aim(note.box);
    return made;
  };
  const ticked = (note: Note, label: string): string =>
    note.rest.replace(`[ ] ${label}`, `[x] ${label}`);

  for (const engine of ['chromium', 'running'] as const) {
    describe(engine, () => {
      for (const [name, note] of [
        ['an item above', items],
        ['a line that is no item', plain],
      ] as const) {
        it(`ticks no box that joins ${name}, by neither click`, async () => {
          const { made, press } = await on(note, engine);
          expect(await press(1, true)).toBe(true);
          expect(made.doc).toBe(note.rest);
          expect(await press(2, true)).toBe(true);
          expect(made.doc).toBe(note.rest);
        });
      }

      for (const [name, note] of [
        ['above it', above],
        ['above and below it', around],
      ] as const) {
        it(`ticks the box whose line stays with lines joining ${name}`, async () => {
          const { made, press } = await on(note, engine);
          await press(1, true);
          expect(made.doc).toBe(ticked(note, 'one'));
          await press(2, true);
          expect(made.doc).toBe(note.rest);
        });
      }

      it('ticks the box that an item below joins', async () => {
        const { made, press, aim } = await on(items, engine);
        aim('ab');
        await press(1, true);
        expect(made.doc).toBe('- [x] abか- [ ] efかgh');
      });

      for (const [name, under] of [
        ['another box', true],
        ['no box', false],
      ] as const) {
        it(`ticks back the box of the first click over ${name}`, async () => {
          const { made, press, aim } = await on(above, engine);
          await press(1, true);
          aim('two');
          expect(await press(2, under)).toBe(true);
          expect(made.doc).toBe(above.rest);
        });
      }

      const states = [
        ['a box kept', above, 'number'],
        ['a box gone', gone, 'object'],
        ['none kept', above, 'undefined'],
      ] as const;
      for (const [name, note, type] of states) {
        for (const detail of [2, 1]) {
          it(`takes a press of detail ${detail} with ${name}`, async () => {
            const { made, view, press, aim } = await on(note, engine);
            const fresh = type === 'undefined';
            if (!fresh) {
              await press(1, true);
            }
            expect(typeof pressedBox(view)).toBe(type);
            const before = made.doc;
            const other = note === gone ? 'y' : 'two';
            aim(other);
            expect(await press(detail, true)).toBe(true);
            const own = detail === 2 && !fresh;
            if (own) {
              // The box of the first click, or nothing where it is gone.
              expect(made.doc).toBe(note === gone ? before : note.rest);
            } else {
              const rest = fresh ? note.rest : before;
              expect(made.doc).toBe(
                rest.replace(`[ ] ${other}`, `[x] ${other}`),
              );
            }
          });
        }
      }

      it('ticks nothing by any further click of a box that is gone', async () => {
        const { made, view, press, aim } = await on(gone, engine);
        await press(1, true);
        expect(made.doc).toBe(gone.rest);
        expect(pressedBox(view)).toBeNull();
        aim('y');
        expect(await press(2, true)).toBe(true);
        expect(await press(3, false)).toBe(true);
        expect(made.doc).toBe(gone.rest);
      });
    });
  }

  // The composition's end reads the text before the wait for it is over.
  it('follows the box while the last text is read', async () => {
    const { made, press, aim } = await on(
      { ...above, unread: true },
      'running',
    );
    expect(made.doc).toBe(above.doc);
    expect(await press(1, true)).toBe(true);
    expect(made.doc).toBe(ticked(above, 'one'));
    aim('two');
    expect(await press(2, true)).toBe(true);
    expect(made.doc).toBe(above.rest);
  });

  it('keeps that a box went with the last text read', async () => {
    const whole: Note = {
      doc: 'ab\n- [ ] x\n- [ ] y',
      caret: 0,
      over: [[3, 10]],
      box: 'x',
      rest: 'かab\nか\n- [ ] y',
    };
    const { made, view, press, aim } = await on(
      { ...whole, unread: true },
      'running',
    );
    expect(made.doc).toBe(whole.doc);
    expect(await press(1, true)).toBe(true);
    expect(made.doc).toBe(whole.rest);
    expect(pressedBox(view)).toBeNull();
    aim('y');
    expect(await press(2, true)).toBe(true);
    expect(made.doc).toBe(whole.rest);
  });

  // Nothing waits there, so a box kept would outlive its press.
  describe('webkit', () => {
    const engine = 'webkit';
    for (const [name, note, after] of [
      ['an item above', items, items.rest],
      ['a line that is no item', plain, plain.rest],
      ['lines above it', above, ticked(above, 'one')],
      ['lines above and below it', around, ticked(around, 'one')],
    ] as const) {
      it(`follows the box of one press with ${name}`, async () => {
        const { made, press } = await on(note, engine);
        expect(await press(1, true)).toBe(true);
        expect(made.doc).toBe(after);
      });
    }

    it('ticks the box that an item below joins', async () => {
      const { made, press, aim } = await on(items, engine);
      aim('ab');
      await press(1, true);
      expect(made.doc).toBe('- [x] abか- [ ] efかgh');
    });

    for (const [name, note] of [
      ['a box that stays', above],
      ['a box that is gone', gone],
    ] as const) {
      it(`remembers nothing of ${name}`, async () => {
        const { view, press } = await on(note, engine);
        await press(1, true);
        expect(pressedBox(view)).toBeUndefined();
      });
    }

    it('gives a press of detail 2 to the box under the pointer', async () => {
      const { made, press, aim } = await on(gone, engine);
      await press(1, true);
      expect(made.doc).toBe(gone.rest);
      aim('y');
      expect(await press(2, true)).toBe(true);
      expect(made.doc).toBe(ticked(gone, 'y'));
    });

    it('does not take a press of detail 2 on no box', async () => {
      const { made, press } = await on(above, engine);
      await press(1, true);
      expect(await press(2, false)).toBe(false);
      expect(made.doc).toBe(ticked(above, 'one'));
    });

    // The first click in a window that is not active is not heard.
    it('leaves a tick alone at a double click after another window', async () => {
      const { made, press, aim } = await on(above, engine);
      await press(1, true);
      aim('two');
      expect(await press(2, false)).toBe(false);
      expect(made.doc).toBe(ticked(above, 'one'));
      expect(await press(2, true)).toBe(true);
      expect(made.doc).toBe(ticked(above, 'one').replace('[ ] two', '[x] two'));
    });
  });

  it('takes a first click for the box pressed, whatever is kept', async () => {
    const note = '- [ ] a\n- [ ] b';
    const setup: Setup = { caret: note.length, over: [], engine: 'none' };
    const { made, view } = await composed(note, 8, setup);
    keepBox(view, 3);
    // The handler alone, with no reset by the listener on the document.
    boxHandlers.mousedown(
      {
        button: 0,
        detail: 1,
        target: { closest: () => ({}) },
        preventDefault: () => {},
      } as unknown as MouseEvent,
      view,
    );
    expect(made.doc).toBe('- [ ] a\n- [x] b');
  });

  for (const [name, button] of [
    ['middle', 1],
    ['right', 2],
  ] as const) {
    it(`takes no press of the ${name} button`, async () => {
      const note = '- [ ] a\n- [ ] b';
      const setup: Setup = { caret: note.length, over: [], engine: 'none' };
      const { made, view } = await composed(note, 8, setup);
      const preventDefault = vi.fn();
      const handled = boxHandlers.mousedown(
        {
          button,
          detail: 1,
          target: { closest: () => ({}) },
          preventDefault,
        } as unknown as MouseEvent,
        view,
      );
      expect(handled).toBe(false);
      expect(preventDefault).not.toHaveBeenCalled();
      expect(made.doc).toBe(note);
    });
  }

  it('ticks and unticks by a double click without a composition', async () => {
    const note = '  - [ ] a\n- [ ] b';
    const { made, view, press } = await composed(note, 2, {
      caret: note.length,
      over: [],
      engine: 'none',
    });
    await press(1, true);
    expect(made.doc).toBe('  - [x] a\n- [ ] b');
    await press(2, true);
    expect(made.doc).toBe(note);
    expect(pressedBox(view)).toBeUndefined();
  });
});

describe('numbers', () => {
  /** A line break typed at the end of the first line. */
  const addLine = (marked: string, insert: string): string => {
    const made = editor(marked);
    const at = made.state.doc.line(1).to;
    made.dispatch({ changes: { from: at, insert }, userEvent: 'input' });
    return made.doc;
  };
  const remove = (marked: string): string => {
    const made = editor(marked);
    const { from, to } = made.state.selection.main;
    made.dispatch({ changes: { from, to }, userEvent: 'delete' });
    return made.doc;
  };

  it('follow an added line in a list that was in order', () => {
    expect(addLine('3. a\n4. b', '\n9. n')).toBe('3. a\n4. n\n5. b');
  });

  it('follow a removed line', () => {
    expect(remove('1. a\n|2. b\n|3. c')).toBe('1. a\n2. c');
    expect(remove('|1. a\n|2. b\n3. c')).toBe('1. b\n2. c');
  });

  it('leave a list that was not in order', () => {
    expect(addLine('1. a\n5. b', '\n2. n')).toBe('1. a\n2. n\n5. b');
    expect(addLine('1. a\n1. b', '\n2. n')).toBe('1. a\n2. n\n1. b');
    expect(remove('1. a\n|2. b\n|2. c\n3. d')).toBe('1. a\n2. c\n3. d');
  });

  it('leave a number changed by hand', () => {
    const made = editor('1. a\n2. b\n3. c');
    made.dispatch({
      changes: { from: 5, to: 6, insert: '7' },
      userEvent: 'input.type',
    });
    expect(made.doc).toBe('1. a\n7. b\n3. c');
    made.dispatch({ changes: { from: 14, insert: '\n' }, userEvent: 'input' });
    expect(made.doc).toBe('1. a\n7. b\n3. c\n');
  });

  it('leave text that only looks like a list', () => {
    expect(addLine('2024. a good year\n1999. another', '\n2000. so')).toBe(
      '2024. a good year\n2000. so\n1999. another',
    );
  });

  it('join two lists into one', () => {
    expect(remove('1. a\n2. b\n|\n|1. c\n2. d')).toBe('1. a\n2. b\n3. c\n4. d');
  });

  it('keep the tail of a split list counting from where it was', () => {
    expect(addLine('1. a\n2. b', '\ntext')).toBe('1. a\ntext\n2. b');
  });

  it('count each indent for itself across deeper lines', () => {
    expect(addLine('1. a\n  1. x\n  more\n  2. y\n2. b', '\n2. n')).toBe(
      '1. a\n2. n\n  1. x\n  more\n  2. y\n3. b',
    );
    const made = editor('1. a\n  1. x|\n  2. y\n2. b');
    made.press('Enter');
    expect(made.doc).toBe('1. a\n  1. x\n  2. \n  3. y\n2. b');
  });

  it('reach the next item over a long deeper part', () => {
    expect(remove('1. a\n  p\n|foo\n|  q\n  r\n  s\n5. b')).toBe(
      '1. a\n  p\n  q\n  r\n  s\n2. b',
    );
    expect(remove('1. a\n  p\n|foo\n|  q\n  r\n  s\n2. b\n3. c')).toBe(
      '1. a\n  p\n  q\n  r\n  s\n2. b\n3. c',
    );
    expect(remove('5. a\n  p\n|foo\n|  q\n  r\n  s\n1. b')).toBe(
      '5. a\n  p\n  q\n  r\n  s\n6. b',
    );
  });

  it('are not changed by composing input', () => {
    const made = editor('1. a\n2. b');
    made.dispatch({
      changes: { from: 4, insert: '\n2. n' },
      userEvent: 'input.type.compose',
    });
    expect(made.doc).toBe('1. a\n2. n\n2. b');
  });

  it('read a long list a fixed number of times', () => {
    const size = 20_000;
    const before = Text.of(
      Array.from({ length: size }, (_, i) => `${i + 1}. item`),
    );
    const changes = EditorState.create({ doc: before }).changes({
      from: before.line(1).to,
      insert: '\n2. new',
    });
    const after = changes.apply(before);
    let read = 0;
    const counted = (doc: Text) => ({
      lines: doc.lines,
      line: (n: number): Line => {
        read += 1;
        return doc.line(n);
      },
      lineAt: (pos: number): Line => {
        read += 1;
        return doc.lineAt(pos);
      },
    });
    const made = renumberChanges(counted(before), changes, counted(after), 4);
    expect(made).toHaveLength(size - 1);
    expect(read).toBeLessThan(size * 10);
  });
});

describe('the drawn marks', () => {
  const view = (made: TestEditor) => ({
    state: made.state,
    compositionStarted: made.composing,
    visibleRanges: [{ from: 0, to: made.state.doc.length }],
  });
  const drawn = (set: ListMarks['decorations'], length: number): unknown[] => {
    const out: unknown[] = [];
    set.between(0, length, (from, to, value) => {
      out.push([from, to, value.spec.class ?? '']);
    });
    return out;
  };
  const update = (
    marks: ListMarks,
    made: TestEditor,
    spec: TransactionSpec,
  ): void => {
    const tr = made.state.update(spec);
    made.state = tr.state;
    marks.update({
      view: view(made),
      docChanged: tr.docChanged,
      viewportChanged: false,
      changes: tr.changes,
      startState: tr.startState,
      state: tr.state,
    } as never);
  };

  it('cover the marker without its blank, and step over it with it', () => {
    const made = editor('- a\n- [ ] b\n  - [x] c\n1. d\ntext');
    const marks = new ListMarks(view(made) as never);
    expect(drawn(marks.decorations, made.state.doc.length)).toEqual([
      [0, 1, 'cm-list-bullet'],
      [4, 9, 'cm-list-check'],
      [14, 19, 'cm-list-check cm-list-checked'],
    ]);
    expect(drawn(marks.atomic, made.state.doc.length)).toEqual([
      [0, 2, ''],
      [4, 10, ''],
      [14, 20, ''],
    ]);
  });

  it('only move while composing, and are rebuilt once it has ended', () => {
    const made = editor('a\n- b');
    const marks = new ListMarks(view(made) as never);
    made.composing = true;
    update(marks, made, { changes: { from: 0, insert: '- x' } });
    expect(drawn(marks.decorations, made.state.doc.length)).toEqual([
      [5, 6, 'cm-list-bullet'],
    ]);
    made.composing = false;
    update(marks, made, {});
    expect(drawn(marks.decorations, made.state.doc.length)).toEqual([
      [0, 1, 'cm-list-bullet'],
      [5, 6, 'cm-list-bullet'],
    ]);
  });
  /** The marks as they are while the rest of a composition waits. */
  const waits = (
    marks: ListMarks,
    made: TestEditor,
    spec: TransactionSpec,
    viewport?: { from: number; to: number }[],
  ): void => {
    const tr = made.state.update(spec);
    made.state = tr.state;
    marks.update({
      view: {
        ...view(made),
        ...(viewport === undefined ? {} : { visibleRanges: viewport }),
        inputState: { composed: { waits: true } },
      },
      docChanged: tr.docChanged,
      viewportChanged: viewport !== undefined,
      changes: tr.changes,
      startState: tr.startState,
      state: tr.state,
    } as never);
  };

  for (const [name, spec] of [
    ['a change', { changes: { from: 0, insert: 'z' } }],
    ['none', {}],
  ] as const) {
    it(`only move while the rest waits, and are drawn after it, with ${name}`, () => {
      const made = editor('a\n- b');
      const marks = new ListMarks(view(made) as never);
      made.composing = true;
      update(marks, made, { changes: { from: 0, insert: '- x' } });
      made.composing = false;
      const moved = [[5, 6, 'cm-list-bullet']];
      waits(marks, made, { selection: { anchor: 1 } });
      expect(drawn(marks.decorations, made.state.doc.length)).toEqual(moved);
      waits(marks, made, { changes: { from: 2, insert: 'q' } });
      expect(drawn(marks.decorations, made.state.doc.length)).toEqual([
        [6, 7, 'cm-list-bullet'],
      ]);
      update(marks, made, spec);
      expect(drawn(marks.decorations, made.state.doc.length)).toEqual(
        'changes' in spec
          ? [[7, 8, 'cm-list-bullet']]
          : [
              [0, 1, 'cm-list-bullet'],
              [6, 7, 'cm-list-bullet'],
            ],
      );
    });
  }

  it('draw the lines that come into view while the rest waits', () => {
    const made = editor('a\n- b\n- c\n- [ ] d');
    const shown = [{ from: 0, to: 5 }];
    const marks = new ListMarks({
      ...view(made),
      visibleRanges: shown,
    } as never);
    // A marker the composition made on a line that was looked at already.
    made.composing = true;
    update(marks, made, { changes: { from: 0, insert: '- ' } });
    made.composing = false;
    const all = (): unknown[] =>
      drawn(marks.decorations, made.state.doc.length);
    expect(all()).toEqual([[4, 5, 'cm-list-bullet']]);
    const wider = [{ from: 0, to: made.state.doc.length }];
    waits(marks, made, {}, wider);
    const after = [
      [4, 5, 'cm-list-bullet'],
      [8, 9, 'cm-list-bullet'],
      [12, 17, 'cm-list-check'],
    ];
    expect(all()).toEqual(after);
    expect(drawn(marks.atomic, made.state.doc.length)).toHaveLength(3);
    // Looked at once: nothing comes twice.
    waits(marks, made, {}, wider);
    expect(all()).toEqual(after);
  });

  it('move the lines looked at with the text while the rest waits', () => {
    const made = editor('xxxxxxxx\n- b\n- c\n- d');
    const marks = new ListMarks({
      ...view(made),
      visibleRanges: [{ from: 9, to: 16 }],
    } as never);
    const all = (): unknown[] =>
      drawn(marks.decorations, made.state.doc.length);
    // Not moved, the lines looked at would be `d`, and not `b` and `c`.
    waits(marks, made, { changes: { from: 0, to: 8 } });
    waits(marks, made, {}, [{ from: 0, to: made.state.doc.length }]);
    expect(all()).toEqual([
      [1, 2, 'cm-list-bullet'],
      [5, 6, 'cm-list-bullet'],
      [9, 10, 'cm-list-bullet'],
    ]);
  });

  it('take the size of the text they cover', () => {
    const made = editor('- a', {
      format: { runs: [{ from: 0, to: 3, size: 24 }] },
    });
    const marks = new ListMarks(view(made) as never);
    const styles: unknown[] = [];
    marks.decorations.between(0, 3, (_from, _to, value) => {
      styles.push(value.spec.attributes);
    });
    expect(styles).toEqual([{ style: 'font-size: 24px;' }]);
  });
});

describe('a note from before the lists', () => {
  it('is drawn as a list with its text unchanged', () => {
    const doc = '- a\n5. b\n9. c';
    const made = editor(doc);
    const marks = new ListMarks({
      state: made.state,
      visibleRanges: [{ from: 0, to: doc.length }],
    } as never);
    expect(marks.decorations.size).toBe(1);
    made.dispatch({ selection: EditorSelection.cursor(0) });
    expect(made.doc).toBe(doc);
  });
});

describe('a selection that a change replaces', () => {
  /** Selects `from`..`to`, acts, then types and deletes over the selection. */
  const after = (
    doc: string,
    from: number,
    to: number,
    act: (made: TestEditor) => void,
  ): TestEditor => {
    const made = editor(doc);
    made.dispatch({ selection: EditorSelection.range(from, to) });
    act(made);
    for (const range of made.state.selection.ranges) {
      expect(range.from).toBeLessThanOrEqual(range.to);
    }
    made.dispatch(made.state.replaceSelection('z'), { userEvent: 'input' });
    return made;
  };

  it('stays the right way round under a list button', () => {
    const made = after('12. abc', 1, 2, (e) =>
      e.dispatch(toggleList(e.state, 'bullet') ?? {}),
    );
    expect(made.doc).toBe('zabc');
  });

  it('stays the right way round after undo and redo', () => {
    const made = after('12. abc', 1, 2, (e) => {
      e.dispatch(toggleList(e.state, 'bullet') ?? {});
      e.undo();
      e.redo();
    });
    expect(made.doc).toBe('zabc');
  });

  it('stays the right way round under Tab', () => {
    const made = after('1. a\n2. b', 5, 6, (e) => e.press('Tab'));
    expect(made.doc).toBe('1. a\n  z. b');
  });

  it('stays the right way round under a checkbox click', () => {
    const made = after('- [x] a', 3, 4, (e) =>
      e.dispatch(toggleCheck(e.state, 1) ?? {}),
    );
    expect(made.doc).toBe('- [z] a');
  });
});

describe('the keys that move by screen direction', () => {
  // A list line and a plain one of each direction.
  const doc = '- abcd\nefgh\n- אבגד\nהוזח';
  const [ltrList, ltrPlain, rtlList, rtlPlain] = [5, 10, 17, 22];
  /** The heads after each of three presses, the first caret the main one. */
  const heads = (
    carets: number[],
    key: string,
    shift = false,
    command?: Command,
  ): number[][] => {
    const made = editor(doc);
    made.dispatch({
      selection: EditorSelection.create(
        carets.map((at) => EditorSelection.cursor(at)),
        0,
      ),
    });
    return [1, 2, 3].map(() => {
      if (command === undefined) {
        made.press(key, shift);
      } else {
        command(made.view);
      }
      return made.state.selection.ranges.map((r) => r.head);
    });
  };

  it('keep the marker stop on a left-to-right line, to its start only', () => {
    expect(heads([ltrList!], 'Cmd-ArrowLeft')).toEqual([[2], [0], [2]]);
    expect(heads([ltrList!], 'Cmd-ArrowLeft', true)).toEqual([[2], [0], [2]]);
    expect(heads([ltrList!], 'Cmd-ArrowRight')).toEqual(
      heads([ltrList!], '', false, cursorLineBoundaryRight),
    );
  });

  it("go CodeMirror's way on a right-to-left line", () => {
    // Left is towards the end of the line: nothing of the list's.
    for (const shift of [false, true]) {
      const command = shift ? selectLineBoundaryLeft : cursorLineBoundaryLeft;
      expect(heads([rtlList!], 'Cmd-ArrowLeft', shift)).toEqual(
        heads([rtlList!], '', false, command),
      );
      expect(heads([rtlList!], 'Cmd-ArrowLeft', shift)[0]).toEqual([18]);
    }
    // Right is towards the start: the marker stop, then the line start, and
    // no step back.
    const line = doc.indexOf('- א');
    for (const shift of [false, true]) {
      expect(heads([rtlList!], 'Cmd-ArrowRight', shift)).toEqual([
        [line + 2],
        [line],
        [line],
      ]);
    }
  });

  it('leave Home and Control-A going by the text, on both', () => {
    const line = doc.indexOf('- א');
    for (const key of ['Home', 'Ctrl-a']) {
      expect(heads([rtlList!], key), key).toEqual([
        [line + 2],
        [line],
        [line + 2],
      ]);
    }
  });

  it("go by the main caret's direction on mixed lines, as CodeMirror does", () => {
    const line = doc.indexOf('- א');
    // Main on a left-to-right line: left is towards the start for every caret.
    expect(heads([ltrPlain!, rtlList!], 'Cmd-ArrowLeft')[0]).toEqual([
      7,
      line + 2,
    ]);
    expect(heads([ltrPlain!, rtlList!], 'Cmd-ArrowRight')).toEqual(
      heads([ltrPlain!, rtlList!], '', false, cursorLineBoundaryRight),
    );
    // Main on a right-to-left line: right is towards the start.
    expect(heads([rtlPlain!, ltrList!], 'Cmd-ArrowRight')[0]).toEqual([
      2,
      doc.indexOf('ה'),
    ]);
    expect(heads([rtlPlain!, ltrList!], 'Cmd-ArrowLeft')).toEqual(
      heads([rtlPlain!, ltrList!], '', false, cursorLineBoundaryLeft),
    );
  });
});
