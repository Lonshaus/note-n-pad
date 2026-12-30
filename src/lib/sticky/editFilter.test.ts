// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import { describe, expect, it } from 'vitest';
import {
  copyLineDown,
  copyLineUp,
  moveLineDown,
  moveLineUp,
  transposeChars,
} from '@codemirror/commands';
import { EditorSelection, type StateCommand } from '@codemirror/state';
import { copyWithFormat } from './clip';
import { setDrag } from './editFilter';
import type { FormatRun } from './format';
import { setFormat } from './formatField';
import { defaultFormat } from './format';
import { TestEditor, type TestOptions } from './testEditor';
/** Runs over whole lines, one font each; '' leaves a line plain. */
function byLine(marked: string, ...fonts: string[]): TestOptions {
  const runs: FormatRun[] = [];
  let at = 0;
  marked
    .replaceAll('|', '')
    .split('\n')
    .forEach((line, i) => {
      const font = fonts[i] ?? '';
      if (font !== '' && line !== '') {
        runs.push({ from: at, to: at + line.length, font });
      }
      at += line.length + 1;
    });
  return { format: { runs } };
}
/** Runs the command and checks that one undo gives everything back. */
function edit(
  editor: TestEditor,
  command: StateCommand | (() => void),
): string[] {
  const before = { doc: editor.doc, format: editor.format };
  if (command.length === 0) {
    (command as () => void)();
  } else {
    editor.run(command as StateCommand);
  }
  const after = editor.lines;
  editor.undo();
  expect({ doc: editor.doc, format: editor.format }).toEqual(before);
  editor.redo();
  expect(editor.lines).toEqual(after);
  return after;
}
const list = (marked: string, ...fonts: string[]): TestEditor =>
  new TestEditor(marked, byLine(marked, ...fonts));

describe('a numbered line moved or copied', () => {
  const doc = '8. a\n9. |b\n10. c';

  it('moves up with its font', () => {
    expect(edit(list(doc, 'A', 'B', 'C'), moveLineUp)).toEqual([
      '{B|8. b}',
      '{A|9. a}',
      '{C|10. c}',
    ]);
  });

  it('moves down with its font', () => {
    expect(edit(list(doc, 'A', 'B', 'C'), moveLineDown)).toEqual([
      '{A|8. a}',
      '{C|9. c}',
      '{B|10. b}',
    ]);
  });

  it('copies up, turning 9 into 10', () => {
    expect(edit(list(doc, 'A', 'B', 'C'), copyLineUp)).toEqual([
      '{A|8. a}',
      '{B|9. b}',
      '{B|10. b}',
      '{C|11. c}',
    ]);
  });

  it('copies down, turning 9 into 10', () => {
    expect(edit(list(doc, 'A', 'B', 'C'), copyLineDown)).toEqual([
      '{A|8. a}',
      '{B|9. b}',
      '{B|10. b}',
      '{C|11. c}',
    ]);
  });

  it('moves and copies beside an empty line', () => {
    const empty = '|\n1. a';
    expect(edit(list(empty, '', 'A'), moveLineDown)).toEqual(['{A|1. a}', '']);
    expect(edit(list('1. a\n|', 'A'), moveLineUp)).toEqual(['', '{A|1. a}']);
    expect(edit(list(empty, '', 'A'), copyLineDown)).toEqual([
      '',
      '',
      '{A|1. a}',
    ]);
    expect(edit(list(empty, '', 'A'), copyLineUp)).toEqual([
      '',
      '',
      '{A|1. a}',
    ]);
  });
});

describe('plain and formatted lines', () => {
  it('leaves a plain line plain when it moves past a line that is one run', () => {
    expect(edit(list('|plain\nbold', '', 'A'), moveLineDown)).toEqual([
      '{A|bold}',
      'plain',
    ]);
    expect(edit(list('bold\n|plain', 'A'), moveLineUp)).toEqual([
      'plain',
      '{A|bold}',
    ]);
  });

  it('copies a partly formatted line as it is', () => {
    const format = { runs: [{ from: 1, to: 3, size: 20 }] };
    for (const command of [copyLineDown, copyLineUp]) {
      expect(edit(new TestEditor('a|bcd', { format }), command)).toEqual([
        'a{20|bc}d',
        'a{20|bc}d',
      ]);
    }
  });

  it('moves a line over a block inside a run of several lines', () => {
    const format = { runs: [{ from: 0, to: 13, font: 'A' }] };
    const up = new TestEditor('one\n|two\nthree\nfour|', {
      format: { runs: [{ from: 0, to: 18, font: 'A' }] },
    });
    expect(edit(up, moveLineUp)).toEqual([
      '{A|two}',
      '{A|three}',
      '{A|four}',
      '{A|one}',
    ]);
    const past = new TestEditor('o|ne\ntwo|\nthree\nend', { format });
    expect(edit(past, moveLineDown)).toEqual([
      '{A|three}',
      '{A|one}',
      '{A|two}',
      'end',
    ]);
    const plain = new TestEditor('new\n|one\ntwo|', {
      format: { runs: [{ from: 4, to: 11, font: 'A' }] },
    });
    expect(edit(plain, moveLineUp)).toEqual(['{A|one}', '{A|two}', 'new']);
  });

  it('copies a block of several lines with its runs', () => {
    const format = { runs: [{ from: 1, to: 3, size: 20 }] };
    for (const command of [copyLineDown, copyLineUp]) {
      expect(edit(new TestEditor('|\nfoo|', { format }), command)).toEqual([
        '',
        '{20|fo}o',
        '',
        '{20|fo}o',
      ]);
    }
  });
});

describe('a drop', () => {
  // As CodeMirror's: the dragged range is deleted when the drag moves it.
  const drop = (
    editor: TestEditor,
    drag: [number, number] | null,
    at: number,
    text: string,
    move: boolean,
  ): string[] =>
    edit(editor, () => {
      if (drag !== null) {
        editor.dispatch({
          effects: setDrag.of({ from: drag[0], to: drag[1] }),
        });
      }
      const changes = [{ from: at, insert: text }];
      editor.dispatch({
        changes:
          move && drag !== null
            ? [{ from: drag[0], to: drag[1], insert: '' }, ...changes]
            : changes,
        userEvent: move ? 'move.drop' : 'input.drop',
      });
    });
  const bold = (): TestEditor =>
    new TestEditor('ab cd ef', {
      format: { runs: [{ from: 3, to: 5, font: 'A' }] },
    });

  it('that moves takes the format along', () => {
    expect(drop(bold(), [3, 5], 8, 'cd', true)).toEqual(['ab  ef{A|cd}']);
  });

  it('that copies takes the format too', () => {
    expect(drop(bold(), [3, 5], 0, 'cd', false)).toEqual([
      '{A|cd}ab {A|cd} ef',
    ]);
  });

  it('from elsewhere takes the format of its place, same text or not', () => {
    expect(drop(bold(), null, 0, 'cd', false)).toEqual(['cdab {A|cd} ef']);
    expect(drop(bold(), null, 5, 'cd', false)).toEqual(['ab {A|cdcd} ef']);
  });

  it('of plain text stays plain at the end of a run and inside it', () => {
    expect(drop(bold(), [0, 2], 5, 'ab', false)).toEqual(['ab {A|cd}ab ef']);
    expect(drop(bold(), [0, 2], 4, 'ab', false)).toEqual([
      'ab {A|c}ab{A|d} ef',
    ]);
  });

  it('uses the dragged range once', () => {
    const editor = bold();
    drop(editor, [3, 5], 0, 'cd', false);
    editor.dispatch({
      changes: { from: 0, insert: 'cd' },
      userEvent: 'input.drop',
    });
    expect(editor.lines).toEqual(['cd{A|cd}ab {A|cd} ef']);
  });
});

describe('a paste and renumbering together', () => {
  it('keeps every run on its text when a later number gets a second digit', () => {
    const editor = list('8. a\n9. z|', 'A', 'Z');
    const after = edit(editor, () => {
      editor.dispatch({
        changes: { from: 4, insert: '\n9. p\n10. q' },
        userEvent: 'input.paste',
        effects: setFormat.of({
          ...defaultFormat(),
          runs: [
            { from: 0, to: 4, font: 'A' },
            { from: 5, to: 9, font: 'P' },
            { from: 10, to: 15, font: 'Q' },
            { from: 16, to: 20, font: 'Z' },
          ],
        }),
      });
    });
    expect(after).toEqual(['{A|8. a}', '{P|9. p}', '{Q|10. q}', '{Z|11. z}']);
  });

  it('keeps a run that ends at the last character as 9 turns into 10', () => {
    const editor = list('|8. a\n9. z', '', 'Z');
    const after = edit(editor, () => {
      editor.dispatch({
        changes: { from: 4, insert: '\n9. new' },
        userEvent: 'input.paste',
      });
    });
    expect(after).toEqual(['8. a', '9. new', '{Z|10. z}']);
    expect(edit(list('|8. a\n9. z', '', 'Z'), copyLineDown)).toEqual([
      '8. a',
      '9. a',
      '{Z|10. z}',
    ]);
  });
});

describe('the free edition', () => {
  it('carries runs and changes no number', () => {
    const marked = '8. a\n9. |b\n10. c';
    const editor = new TestEditor(marked, {
      ...byLine(marked, 'A', 'B', 'C'),
      full: false,
    });
    expect(edit(editor, moveLineUp)).toEqual([
      '{B|9. b}',
      '{A|8. a}',
      '{C|10. c}',
    ]);
  });
});

describe('a copy of lines with a selection that ends past them', () => {
  it('formats both copies, up and down, in both editions', () => {
    const format = { runs: [{ from: 0, to: 3, size: 20 }] };
    for (const full of [true, false]) {
      for (const command of [copyLineUp, copyLineDown]) {
        const editor = new TestEditor('one|\n|two', { format, full });
        expect(edit(editor, command)).toEqual(['{20|one}', '{20|one}', 'two']);
      }
    }
  });

  it('tells a block that starts empty from one that ends empty', () => {
    // The same change in both: only the selection says which block was copied.
    const format = {
      runs: [
        { from: 0, to: 1, size: 20 },
        { from: 3, to: 4, size: 24 },
      ],
    };
    const down = new TestEditor('x\n\nx', { format });
    down.dispatch({ selection: EditorSelection.range(2, 4) });
    expect(edit(down, copyLineDown)).toEqual([
      '{20|x}',
      '',
      '{24|x}',
      '',
      '{24|x}',
    ]);
    const up = new TestEditor('x\n\nx', { format });
    // An empty last line is in the block only with a range of its own.
    up.dispatch({
      selection: EditorSelection.create([
        EditorSelection.range(0, 1),
        EditorSelection.cursor(2),
      ]),
    });
    expect(edit(up, copyLineUp)).toEqual([
      '{20|x}',
      '',
      '{20|x}',
      '',
      '{24|x}',
    ]);
  });
});

describe('a transpose', () => {
  const format = { runs: [{ from: 0, to: 1, size: 20 }] };

  it('swaps each character with its format', () => {
    expect(edit(new TestEditor('a|b', { format }), transposeChars)).toEqual([
      'b{20|a}',
    ]);
  });

  it('does across a line break', () => {
    expect(edit(new TestEditor('a\n|b', { format }), transposeChars)).toEqual([
      '{20|a}b',
      '',
    ]);
    const marked = new TestEditor('ab|\nc', {
      format: { runs: [{ from: 1, to: 2, size: 20 }] },
    });
    expect(edit(marked, transposeChars)).toEqual(['a', '{20|b}c']);
  });

  it('does at several carets, neighbours too', () => {
    for (const carets of [
      [1, 4],
      [1, 2],
      [1, 2, 3],
    ]) {
      const doc = 'abcde';
      const editor = new TestEditor(doc, {
        format: {
          runs: [...doc].map((font, i) => ({ from: i, to: i + 1, font })),
        },
      });
      editor.dispatch({
        selection: EditorSelection.create(
          carets.map((at) => EditorSelection.cursor(at)),
        ),
      });
      edit(editor, transposeChars);
      expect(editor.lines.join(), String(carets)).toBe(
        [...editor.doc].map((c) => `{${c}|${c}}`).join(''),
      );
    }
  });
});

describe('a cut that renumbers', () => {
  it('leaves a selection that can be typed over', () => {
    const editor = new TestEditor('10. a\n11. b\n12. c\n13. d');
    editor.dispatch({ selection: EditorSelection.range(7, 13) });
    copyWithFormat(
      { state: editor.state, dispatch: (spec) => editor.dispatch(spec) },
      { type: 'cut', clipboardData: { clearData() {}, setData() {} } },
    );
    const { from, to } = editor.state.selection.main;
    expect(from).toBe(to);
    editor.dispatch(editor.state.replaceSelection('z'), {
      userEvent: 'input.type',
    });
    editor.undo();
    editor.undo();
    expect(editor.doc).toBe('10. a\n11. b\n12. c\n13. d');
  });
});

describe('a list made of moved or copied lines', () => {
  /** Carets at the starts of lines `numbers`, then `command`. */
  const moved = (
    doc: string,
    numbers: number[],
    command: StateCommand,
  ): string => {
    const editor = new TestEditor(doc);
    editor.dispatch({
      selection: EditorSelection.create(
        numbers.map((n) =>
          EditorSelection.cursor(editor.state.doc.line(n).from),
        ),
      ),
    });
    editor.run(command);
    return editor.doc;
  };

  it('is renumbered when every line of it moved', () => {
    expect(
      moved('    2. d\n3.  f\n- g\n7 \n8. j', [1, 3, 4], moveLineDown),
    ).toBe('3.  f\n    2. d\n4. j\n- g\n7 ');
  });

  it('is left alone when one of the old lists was not in order', () => {
    expect(moved('x\n3. f\n- g\n8. j\n9. k\n2. l', [3], moveLineDown)).toBe(
      'x\n3. f\n8. j\n- g\n9. k\n2. l',
    );
  });

  it('keeps the tail of a split list when the line above it moved', () => {
    expect(moved('text\n1. a\n2. b', [1], moveLineDown)).toBe(
      '1. a\ntext\n2. b',
    );
  });

  it('counts from the first number when its head was moved away below', () => {
    const editor = new TestEditor('1. a\n2. b\n3. c\n\nx\n');
    editor.dispatch({ effects: setDrag.of({ from: 0, to: 5 }) });
    const changes = editor.state.changes([
      { from: 0, to: 5 },
      { from: 18, insert: '1. a\n' },
    ]);
    editor.dispatch({ changes, userEvent: 'move.drop' });
    expect(editor.doc).toBe('1. b\n2. c\n\nx\n1. a\n');
  });

  it('counts a dragged copy that stands alone as the start of its list', () => {
    const editor = new TestEditor('x\ny\n1. a\n2. b\n3. c\n');
    editor.dispatch({ effects: setDrag.of({ from: 14, to: 19 }) });
    editor.dispatch({
      changes: { from: 2, insert: '3. c\n' },
      userEvent: 'input.drop',
    });
    expect(editor.doc).toBe('x\n1. c\ny\n1. a\n2. b\n3. c\n');
  });
});
