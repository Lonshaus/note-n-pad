// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import { describe, expect, it } from 'vitest';
import {
  ChangeSet,
  EditorState,
  Text,
  type TransactionSpec,
} from '@codemirror/state';
import { EditorView } from '@codemirror/view';
import { copyLineDown, moveLineDown, undoDepth } from '@codemirror/commands';
import { setDrag } from './editFilter';
import { toggleList } from './lists';
import {
  applyToSelection,
  cleanFormat,
  defaultFormat,
  fontChoices,
  fontFamilyCss,
  mapRuns,
  noteStyle,
  runStyle,
  sameFormat,
  selectionValues,
  storedFormat,
  toggledAttr,
  type StickyFormat,
} from './format';
import {
  formatCommand,
  formatDrawing,
  formatField,
  runDecorations,
  setFormat,
} from './formatField';
import { TestEditor } from './testEditor';

describe('cleanFormat', () => {
  it('is the default for anything that is not a format', () => {
    for (const value of [null, undefined, 3, 'x', []]) {
      expect(cleanFormat(value, 10)).toEqual(defaultFormat());
    }
    expect(cleanFormat({ font: 2, size: 'a', runs: 'no' }, 10)).toEqual(
      defaultFormat(),
    );
  });

  it('clips runs to the text, holds sizes to the range and drops broken ones', () => {
    const cleaned = cleanFormat(
      {
        font: 'Menlo',
        size: 40,
        runs: [
          { from: 8, to: 20, size: 4 },
          { from: -3, to: 2, size: 15.6 },
          { from: 3, to: 3, size: 20 },
          { from: 5, to: 4, size: 20 },
          { from: 'a', to: 4, size: 20 },
          { from: 4, to: 5.5, size: 20 },
          { from: 4, to: 6, font: 7 },
          { from: 4, to: 6, size: 'big' },
          { from: 20, to: 30, size: 20 },
          null,
        ],
      },
      10,
    );
    expect(cleaned).toEqual({
      font: 'Menlo',
      size: 32,
      bold: false,
      italic: false,
      runs: [
        { from: 0, to: 2, size: 16 },
        { from: 8, to: 10, size: 9 },
      ],
    });
  });

  it('sorts, removes overlaps and joins equal neighbours', () => {
    const cleaned = cleanFormat(
      {
        font: 'A',
        size: 13,
        runs: [
          { from: 4, to: 8, font: 'B' },
          { from: 0, to: 5, font: 'B' },
          { from: 8, to: 9, font: 'A', size: 13 },
          { from: 9, to: 10, font: '' },
        ],
      },
      10,
    );
    expect(cleaned.runs).toEqual([
      { from: 0, to: 8, font: 'B' },
      { from: 9, to: 10, font: '' },
    ]);
  });

  it('stores the default look as null', () => {
    expect(storedFormat(defaultFormat())).toBeNull();
    for (const change of [
      { font: 'A' },
      { size: 14 },
      { runs: [{ from: 0, to: 1, size: 14 }] },
    ]) {
      expect(storedFormat({ ...defaultFormat(), ...change })).not.toBeNull();
    }
  });
});

describe('mapRuns', () => {
  const run = [{ from: 2, to: 4, size: 20 }];
  const after = (from: number, to: number, insert: string): unknown =>
    mapRuns(run, ChangeSet.of({ from, to, insert }, 8)).map((r) => [
      r.from,
      r.to,
    ]);

  it('takes in text typed at the end of a run, not at its start', () => {
    expect(after(4, 4, 'xx')).toEqual([[2, 6]]);
    expect(after(2, 2, 'xx')).toEqual([[4, 6]]);
  });

  it('keeps replaced text in the run it was in', () => {
    expect(after(2, 4, 'xyz')).toEqual([[2, 5]]);
    expect(after(2, 3, 'xyz')).toEqual([[2, 6]]);
    expect(after(3, 6, 'x')).toEqual([[2, 4]]);
    expect(after(4, 6, 'x')).toEqual([[2, 4]]);
    expect(after(1, 5, 'x')).toEqual([]);
  });

  it('joins equal runs that come to touch', () => {
    const two = [
      { from: 0, to: 2, size: 20 },
      { from: 4, to: 6, size: 20 },
    ];
    expect(mapRuns(two, ChangeSet.of({ from: 2, to: 4 }, 8))).toEqual([
      { from: 0, to: 4, size: 20 },
    ]);
  });

  it('asks no position of an empty set shorter than the runs', () => {
    const value = { ...defaultFormat(), runs: [{ from: 5, to: 9, size: 20 }] };
    const effect = setFormat.of(value).map(ChangeSet.empty(2));
    expect(effect?.value).toBe(value);
  });
});

describe('font and size on a selection', () => {
  it('covers every non-empty range and keeps the other value', () => {
    const format = {
      ...defaultFormat(),
      runs: [{ from: 1, to: 3, size: 20 }],
    };
    const next = applyToSelection(
      format,
      [
        { from: 0, to: 2 },
        { from: 4, to: 4 },
        { from: 5, to: 6 },
      ],
      { font: 'A' },
      8,
    );
    expect(next.runs).toEqual([
      { from: 0, to: 1, font: 'A' },
      { from: 1, to: 2, font: 'A', size: 20 },
      { from: 2, to: 3, size: 20 },
      { from: 5, to: 6, font: 'A' },
    ]);
  });

  it("sets the note's own value when the whole text is selected", () => {
    const format = {
      ...defaultFormat(),
      runs: [{ from: 1, to: 3, size: 20, font: 'B' }],
    };
    const next = applyToSelection(
      format,
      [{ from: 0, to: 8 }],
      { size: 16 },
      8,
    );
    expect(next).toEqual({
      ...defaultFormat(),
      size: 16,
      runs: [{ from: 1, to: 3, font: 'B' }],
    });
  });

  it('is one undo step that redo puts back, and typed text follows', () => {
    const editor = new TestEditor('|abc|def');
    const spec = formatCommand(editor.state, { size: 24 });
    editor.dispatch(spec ?? {});
    expect(editor.lines).toEqual(['{24|abc}def']);
    editor.undo();
    expect(editor.lines).toEqual(['abcdef']);
    editor.redo();
    expect(editor.lines).toEqual(['{24|abc}def']);
  });

  it('gives nothing when nothing would change', () => {
    const editor = new TestEditor('|abc|', { format: { font: 'A' } });
    expect(formatCommand(editor.state, { font: 'A' })).toBeNull();
    expect(formatCommand(new TestEditor('abc').state, { size: 9 })).toBeNull();
  });
});

describe('the format in the history', () => {
  const format = { runs: [{ from: 1, to: 3, size: 20 }] };

  it('comes back with deleted text', () => {
    const editor = new TestEditor('abcd', { format });
    editor.dispatch({ changes: { from: 0, to: 4 }, userEvent: 'delete' });
    expect(editor.format.runs).toEqual([]);
    editor.undo();
    expect(editor.doc).toBe('abcd');
    expect(editor.format.runs).toEqual([{ from: 1, to: 3, size: 20 }]);
    editor.redo();
    expect(editor.format.runs).toEqual([]);
  });

  it('is the oldest one for typing joined into one step', () => {
    const editor = new TestEditor('abc|', { format });
    for (const [at, insert] of [
      [3, 'x'],
      [4, 'y'],
    ] as const) {
      editor.dispatch({
        changes: { from: at, insert },
        selection: { anchor: at + 1 },
        userEvent: 'input.type',
      });
    }
    expect(editor.format.runs).toEqual([{ from: 1, to: 5, size: 20 }]);
    editor.undo();
    expect(editor.doc).toBe('abc');
    expect(editor.format.runs).toEqual([{ from: 1, to: 3, size: 20 }]);
  });

  it('keeps a format change a step apart from the typing after it', () => {
    const editor = new TestEditor('|abc|');
    editor.dispatch(formatCommand(editor.state, { size: 24 }) ?? {});
    editor.dispatch({
      changes: { from: 3, insert: 'z' },
      userEvent: 'input.type',
    });
    editor.undo();
    expect(editor.doc).toBe('abc');
    expect(editor.format.size).toBe(24);
    editor.undo();
    expect(editor.format.size).toBe(13);
  });
});

describe('what a selection shows', () => {
  const doc = Text.of(['ab', 'cd']);
  const format = {
    ...defaultFormat(),
    runs: [
      { from: 0, to: 2, size: 20 },
      { from: 3, to: 5, size: 20 },
    ],
  };

  it('is the value of all its characters, line breaks not counted', () => {
    expect(selectionValues(format, [{ from: 0, to: 5 }], doc)).toEqual({
      font: '',
      size: 20,
      bold: false,
      italic: false,
    });
  });

  it('is null where they differ', () => {
    const mixed = { ...format, runs: [{ from: 0, to: 1, size: 20 }] };
    expect(selectionValues(mixed, [{ from: 0, to: 2 }], doc).size).toBeNull();
    expect(selectionValues(mixed, [{ from: 2, to: 3 }], doc).size).toBe(13);
  });

  it('lists a font in use that this computer lacks', () => {
    expect(fontChoices(['A', 'B'], ['', 'Gone', 'A', 'Gone'])).toEqual([
      'A',
      'B',
      'Gone',
    ]);
  });
});

describe('the styles', () => {
  it('quotes a family and escapes quotes and backslashes', () => {
    expect(fontFamilyCss("It's \\ here")).toBe(
      "'It\\'s \\\\ here', system-ui, sans-serif",
    );
    expect(fontFamilyCss('')).toBe('system-ui, sans-serif');
  });

  it('gives a run what it changes', () => {
    expect(runStyle({ font: 'A', size: 20 })).toBe(
      "font-family: 'A', system-ui, sans-serif; font-size: 20px;",
    );
    expect(runStyle({ font: '' })).toBe('font-family: system-ui, sans-serif;');
  });

  it("gives the note's own values only when they differ from today's look", () => {
    expect(noteStyle(defaultFormat())).toBe('');
    expect(noteStyle({ ...defaultFormat(), size: 18 })).toBe(
      'font-size: 18px;',
    );
  });

  it('draws the note, and makes marks of the runs', () => {
    const state = EditorState.create({
      doc: 'abc',
      extensions: [
        formatField.init(() => ({
          ...defaultFormat(),
          font: 'A',
          runs: [{ from: 1, to: 2, size: 20 }],
        })),
        formatDrawing,
      ],
    });
    const drawn: [number, number, unknown][] = [];
    runDecorations(state.field(formatField)).between(0, 3, (from, to, deco) => {
      drawn.push([from, to, deco.spec.attributes]);
    });
    expect(drawn).toEqual([[1, 2, { style: 'font-size: 20px;' }]]);
    expect(state.facet(EditorView.contentAttributes)).toEqual([
      { style: "font-family: 'A', system-ui, sans-serif;" },
    ]);
    // The list marks draw the runs.
    expect(state.facet(EditorView.decorations)).toHaveLength(0);
  });
});

describe('bold and italic in the format', () => {
  const FLAGS = ['bold', 'italic'] as const;
  const plain = defaultFormat();

  it('are off in a new format, and either one alone is stored', () => {
    expect([plain.bold, plain.italic]).toEqual([false, false]);
    for (const name of FLAGS) {
      const format = { ...plain, [name]: true };
      expect(storedFormat(format), name).toBe(format);
    }
  });

  it("leave out what equals the note's own", () => {
    for (const name of FLAGS) {
      const runs = (own: boolean, value: boolean): unknown =>
        cleanFormat(
          { [name]: own, runs: [{ from: 0, to: 2, [name]: value }] },
          4,
        ).runs;
      expect(runs(false, false), name).toEqual([]);
      expect(runs(true, true), name).toEqual([]);
      expect(runs(false, true), name).toEqual([
        { from: 0, to: 2, [name]: true },
      ]);
      // Plain text in a note that has it as a whole.
      expect(runs(true, false), name).toEqual([
        { from: 0, to: 2, [name]: false },
      ]);
    }
  });

  it('join neighbours only when all four are equal', () => {
    const base = { font: 'A', size: 20, bold: true, italic: true };
    const joined = (other: object): number =>
      cleanFormat(
        {
          runs: [
            { from: 0, to: 2, ...base },
            { from: 2, to: 4, ...base, ...other },
          ],
        },
        4,
      ).runs.length;
    expect(joined({})).toBe(1);
    for (const other of [
      { font: 'B' },
      { size: 24 },
      { bold: undefined },
      { italic: undefined },
    ]) {
      expect(joined(other), JSON.stringify(Object.keys(other))).toBe(2);
    }
  });

  it('are compared, with font and size', () => {
    const format: StickyFormat = {
      ...plain,
      runs: [{ from: 0, to: 2, size: 20 }],
    };
    expect(sameFormat(format, { ...format })).toBe(true);
    for (const change of [
      { font: 'A' },
      { size: 20 },
      { bold: true },
      { italic: true },
    ]) {
      expect(
        sameFormat(format, { ...format, ...change }),
        JSON.stringify(change),
      ).toBe(false);
      expect(
        sameFormat(format, {
          ...format,
          runs: [{ from: 0, to: 2, ...change, size: 24 }],
        }),
      ).toBe(false);
      expect(
        sameFormat(format, {
          ...format,
          runs: [{ from: 0, to: 2, size: 20, ...change }],
        }),
        JSON.stringify(change),
      ).toBe('size' in change);
    }
  });

  it('load as off or absent when missing, and drop a broken run', () => {
    for (const name of FLAGS) {
      const loaded = (value: unknown) =>
        cleanFormat(
          {
            [name]: value,
            runs: [{ from: 0, to: 2, size: 20, [name]: value }],
          },
          4,
        );
      for (const value of [undefined, null]) {
        expect(loaded(value)[name], name).toBe(false);
        expect(loaded(value).runs, name).toEqual([
          { from: 0, to: 2, size: 20 },
        ]);
      }
      for (const value of ['yes', 1, {}]) {
        expect(loaded(value)[name], name).toBe(false);
        expect(loaded(value).runs, name).toEqual([]);
      }
      expect(loaded(true)[name], name).toBe(true);
      const run = { from: 0, to: 2, [name]: true };
      expect(cleanFormat({ runs: [run] }, 4).runs, name).toEqual([run]);
    }
    // A format stored before them.
    expect(
      cleanFormat(
        { font: 'A', size: 20, runs: [{ from: 0, to: 2, size: 24 }] },
        4,
      ),
    ).toEqual({
      ...plain,
      font: 'A',
      size: 20,
      runs: [{ from: 0, to: 2, size: 24 }],
    });
  });

  it('are set on a part, keeping the other values', () => {
    const format = { ...plain, runs: [{ from: 1, to: 3, size: 20 }] };
    for (const name of FLAGS) {
      const next = applyToSelection(
        format,
        [{ from: 0, to: 2 }],
        { [name]: true },
        8,
      );
      expect(next[name], name).toBe(false);
      expect(next.runs, name).toEqual([
        { from: 0, to: 1, [name]: true },
        { from: 1, to: 2, size: 20, [name]: true },
        { from: 2, to: 3, size: 20 },
      ]);
    }
  });

  it("are the note's own when the whole text is selected", () => {
    for (const name of FLAGS) {
      const format = {
        ...plain,
        runs: [{ from: 1, to: 3, size: 20, [name]: true }],
      };
      const on = applyToSelection(
        format,
        [{ from: 0, to: 8 }],
        { [name]: true },
        8,
      );
      expect(on, name).toEqual({
        ...plain,
        [name]: true,
        runs: [{ from: 1, to: 3, size: 20 }],
      });
      // A run that says otherwise gives way, either way round.
      for (const value of [true, false]) {
        const next = applyToSelection(
          { ...plain, runs: [{ from: 1, to: 3, [name]: !value }] },
          [{ from: 0, to: 8 }],
          { [name]: value },
          8,
        );
        expect(next, `${name} ${value}`).toEqual({ ...plain, [name]: value });
      }
    }
  });

  it('show as on, off or mixed for a selection', () => {
    const doc = Text.of(['ab', 'cd']);
    for (const name of FLAGS) {
      const format = {
        ...plain,
        runs: [
          { from: 0, to: 2, [name]: true },
          { from: 3, to: 5, [name]: true },
        ],
      };
      const value = (from: number, to: number) =>
        selectionValues(format, [{ from, to }], doc)[name];
      // The line break does not count.
      expect(value(0, 5), name).toBe(true);
      expect(
        selectionValues({ ...plain }, [{ from: 0, to: 5 }], doc)[name],
      ).toBe(false);
      expect(
        selectionValues(
          { ...plain, runs: [{ from: 0, to: 1, [name]: true }] },
          [{ from: 0, to: 2 }],
          doc,
        )[name],
        name,
      ).toBeNull();
      // Off in a run of a note that is on as a whole.
      expect(
        selectionValues(
          { ...plain, [name]: true, runs: [{ from: 0, to: 2, [name]: false }] },
          [{ from: 0, to: 2 }],
          doc,
        )[name],
        name,
      ).toBe(false);
    }
  });

  it("show the note's own where a run or no run says nothing", () => {
    const doc = Text.of(['abc']);
    const own = { ...plain, font: 'A', size: 20, bold: true, italic: true };
    const values = (format: StickyFormat, from: number, to: number) =>
      selectionValues(format, [{ from, to }], doc);
    const expected = { font: 'A', size: 20, bold: true, italic: true };
    expect(values(own, 0, 3)).toEqual(expected);
    // A run that has only one of the four.
    for (const [name, value] of [
      ['font', 'B'],
      ['size', 24],
    ] as const) {
      const format = { ...own, runs: [{ from: 0, to: 1, [name]: value }] };
      expect(values(format, 0, 1), name).toEqual({
        ...expected,
        [name]: value,
      });
      expect(values(format, 1, 3), name).toEqual(expected);
    }
  });

  it('are taken off a note that has them as a whole by a press', () => {
    for (const name of FLAGS) {
      const editor = new TestEditor('|abc|', { format: { [name]: true } });
      const value = selectionValues(
        editor.format,
        editor.state.selection.ranges,
        editor.state.doc,
      )[name];
      editor.dispatch(
        formatCommand(editor.state, toggledAttr(name, value)) ?? {},
      );
      expect(editor.format[name], name).toBe(false);
      expect(editor.lines, name).toEqual(['abc']);
    }
  });

  it('are turned off by a press only when all the selection has them', () => {
    for (const name of FLAGS) {
      expect(toggledAttr(name, true)).toEqual({ [name]: false });
      expect(toggledAttr(name, false)).toEqual({ [name]: true });
      expect(toggledAttr(name, null)).toEqual({ [name]: true });
    }
  });

  it('are written as styles: a run either way, the note only when on', () => {
    expect(runStyle({ bold: true, italic: true })).toBe(
      'font-weight: bold; font-style: italic;',
    );
    expect(runStyle({ bold: false, italic: false })).toBe(
      'font-weight: normal; font-style: normal;',
    );
    expect(noteStyle({ ...plain, bold: true })).toBe('font-weight: bold;');
    expect(noteStyle({ ...plain, italic: true })).toBe('font-style: italic;');
  });

  it('are undone and redone', () => {
    const editor = new TestEditor('|abc|def');
    editor.dispatch(formatCommand(editor.state, { bold: true }) ?? {});
    editor.dispatch(formatCommand(editor.state, { italic: true }) ?? {});
    expect(editor.lines).toEqual(['{b i|abc}def']);
    editor.undo();
    expect(editor.lines).toEqual(['{b|abc}def']);
    editor.undo();
    expect(editor.lines).toEqual(['abcdef']);
    editor.redo();
    editor.redo();
    expect(editor.lines).toEqual(['{b i|abc}def']);
  });

  it('go with a moved, a copied and a dragged line', () => {
    const format = { runs: [{ from: 0, to: 2, bold: true, italic: true }] };
    const made = () => new TestEditor('|ab\ncd', { format });
    const moved = made();
    moved.run(moveLineDown);
    expect(moved.lines).toEqual(['cd', '{b i|ab}']);
    const copied = made();
    copied.run(copyLineDown);
    expect(copied.lines).toEqual(['{b i|ab}', '{b i|ab}', 'cd']);
    const dragged = made();
    dragged.dispatch({ effects: setDrag.of({ from: 0, to: 2 }) });
    dragged.dispatch({
      changes: [
        { from: 0, to: 2 },
        { from: 5, insert: 'ab' },
      ],
      userEvent: 'move.drop',
    });
    expect(dragged.lines).toEqual(['', 'cd{b i|ab}']);
  });
});

describe('a command of the toolbar', () => {
  const commands: [string, (state: EditorState) => TransactionSpec | null][] = [
    ['font', (state) => formatCommand(state, { font: 'A' })],
    ['size', (state) => formatCommand(state, { size: 24 })],
    ['bold', (state) => formatCommand(state, { bold: true })],
    ['italic', (state) => formatCommand(state, { italic: true })],
    ['bullets', (state) => toggleList(state, 'bullet')],
    ['numbers', (state) => toggleList(state, 'number')],
    ['checkboxes', (state) => toggleList(state, 'check')],
  ];

  it('asks for the selection to stay in sight, as one undo step', () => {
    for (const [name, command] of commands) {
      for (const marked of ['ab\nc|d|e\nfg', '|ab\ncde\nfg|']) {
        const note = `${name} ${JSON.stringify(marked)}`;
        const editor = new TestEditor(marked);
        const before = editor.state;
        const tr = before.update(command(before) ?? {});
        expect(tr.scrollIntoView, note).toBe(true);
        const { from, to } = before.selection.main;
        const { main } = tr.newSelection;
        // Markers go in around the selection; its text stays selected.
        expect(tr.newDoc.sliceString(main.from, main.to), note).toContain(
          before.sliceDoc(from, to).split('\n').at(-1),
        );
        if (!tr.docChanged) {
          expect(tr.newSelection.eq(before.selection), note).toBe(true);
        }
        editor.dispatch(tr);
        expect(undoDepth(editor.state), note).toBe(1);
        editor.undo();
        expect(editor.doc, note).toBe(before.doc.toString());
        expect(editor.format, note).toEqual(before.field(formatField));
        expect(editor.state.selection.eq(before.selection), note).toBe(true);
      }
    }
  });
});
