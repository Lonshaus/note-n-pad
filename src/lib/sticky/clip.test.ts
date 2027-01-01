// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import { beforeEach, describe, expect, it, vi } from 'vitest';
import {
  Compartment,
  EditorSelection,
  EditorState,
  type Transaction,
  type TransactionSpec,
} from '@codemirror/state';
import { historyField, undoDepth } from '@codemirror/commands';
import { LiveTokens } from '../util/liveTokens';
import {
  lastLinewiseCopy,
  rememberCopy,
  resetLinewiseCopy,
} from '../util/linewiseCopy';
import { PasteFlow, type PasteEvent, type PasteHost } from '../util/pasteFlow';
import { PasteLocks, editableWith } from '../util/pasteLock';
import {
  PASTE_SLOW_MS,
  RedispatchWaiter,
  type FieldDeps,
} from '../util/pasteRouting';
import {
  CLIP_FORMAT_TYPE,
  copyPlain,
  copyWithFormat,
  parseClipFormat,
  type ClipFormat,
  type CopyEvent,
} from './clip';
import { formatField } from './formatField';
import { TestEditor, type TestOptions } from './testEditor';

interface Written {
  handled: boolean;
  data: Record<string, string>;
  cleared: boolean;
}
function copy(editor: TestEditor, type = 'copy'): Written {
  const written: Written = { handled: false, data: {}, cleared: false };
  const event: CopyEvent = {
    type,
    clipboardData: {
      clearData: () => {
        written.cleared = true;
        written.data = {};
      },
      setData: (kind, data) => {
        written.data[kind] = data;
      },
    },
  };
  // As a view does, the state is the one after whatever was dispatched.
  const view = {
    get state() {
      return editor.state;
    },
    dispatch: (spec: TransactionSpec) => editor.dispatch(spec),
  };
  written.handled = copyWithFormat(view, event);
  return written;
}
const ours = (written: Written): unknown =>
  JSON.parse(written.data[CLIP_FORMAT_TYPE] ?? 'null');

describe('copy and cut', () => {
  const options: TestOptions = {
    format: { font: 'N', runs: [{ from: 1, to: 2, size: 20 }] },
  };

  it('writes the text and every run with both values', () => {
    const written = copy(new TestEditor('|abc|', options));
    expect(written.handled).toBe(true);
    expect(written.cleared).toBe(true);
    expect(written.data['text/plain']).toBe('abc');
    expect(ours(written)).toEqual({
      length: 3,
      runs: [
        { from: 0, to: 1, font: 'N', size: 13, bold: false, italic: false },
        { from: 1, to: 2, font: 'N', size: 20, bold: false, italic: false },
        { from: 2, to: 3, font: 'N', size: 13, bold: false, italic: false },
      ],
    });
  });

  it('counts the runs of several selections in the copied text', () => {
    const editor = new TestEditor('ab\ncd', {
      format: { runs: [{ from: 3, to: 5, size: 24 }] },
    });
    editor.dispatch({
      selection: EditorSelection.create([
        EditorSelection.range(0, 1),
        EditorSelection.range(4, 5),
      ]),
    });
    const written = copy(editor);
    expect(written.data['text/plain']).toBe('a\nd');
    expect(ours(written)).toEqual({
      length: 3,
      runs: [
        { from: 0, to: 1, font: '', size: 13, bold: false, italic: false },
        { from: 2, to: 3, font: '', size: 24, bold: false, italic: false },
      ],
    });
  });

  it('takes the caret line with nothing selected', () => {
    const written = copy(new TestEditor('ab\nc|d\nef', options));
    expect(written.data['text/plain']).toBe('cd');
    expect(ours(written)).toEqual({
      length: 2,
      runs: [
        { from: 0, to: 2, font: 'N', size: 13, bold: false, italic: false },
      ],
    });
  });

  it('cuts as one deletion, and not in a locked note', () => {
    const editor = new TestEditor('a|bc|d', options);
    expect(copy(editor, 'cut').data['text/plain']).toBe('bc');
    expect(editor.doc).toBe('ad');
    editor.undo();
    expect(editor.doc).toBe('abcd');
    const lock = new PasteLocks().begin('sticky', 'wait');
    const locked = new TestEditor('a|bc|d', {
      extensions: editableWith(true, lock),
    });
    expect(copy(locked, 'cut').handled).toBe(true);
    expect(locked.doc).toBe('abcd');
  });

  it('renumbers the list a line is cut from', () => {
    const editor = new TestEditor('1. a\n|2. b\n|3. c');
    copy(editor, 'cut');
    expect(editor.doc).toBe('1. a\n2. c');
  });

  it('writes the format the text had before the cut', () => {
    const editor = new TestEditor('a|bc|d', {
      format: { runs: [{ from: 1, to: 3, bold: true }] },
    });
    expect(ours(copy(editor, 'cut'))).toEqual({
      length: 2,
      runs: [{ from: 0, to: 2, font: '', size: 13, bold: true, italic: false }],
    });
  });

  it('brings the place of a cut into sight', () => {
    const editor = new TestEditor('a|bc|d');
    const made: Transaction[] = [];
    copyWithFormat(
      {
        state: editor.state,
        dispatch: (spec) => made.push(editor.state.update(spec)),
      },
      { type: 'cut', clipboardData: { clearData() {}, setData() {} } },
    );
    expect(made[0]?.scrollIntoView).toBe(true);
  });
  // No real state has a selection without text, so this one stands in for it.
  it('leaves the event alone with no text and no caret line', () => {
    const state = {
      selection: { ranges: [{ empty: false, from: 0, to: 0 }] },
      sliceDoc: () => '',
      lineBreak: '\n',
    } as unknown as EditorState;
    const data = { clearData: vi.fn(), setData: vi.fn() };
    const dispatch = vi.fn();
    expect(
      copyPlain({ state, dispatch }, { type: 'cut', clipboardData: data }),
    ).toBe(false);
    expect(data.clearData).not.toHaveBeenCalled();
    expect(data.setData).not.toHaveBeenCalled();
    expect(dispatch).not.toHaveBeenCalled();
  });

  it('deletes nothing of a note that is read only', () => {
    const editor = new TestEditor('a|bc|d', {
      extensions: EditorState.readOnly.of(true),
    });
    const dispatch = vi.fn();
    copyWithFormat(
      { state: editor.state, dispatch },
      { type: 'cut', clipboardData: { clearData() {}, setData() {} } },
    );
    expect(dispatch).not.toHaveBeenCalled();
  });

  it('leaves an event without clipboard data to the editor', () => {
    const editor = new TestEditor('|a|');
    const event = { type: 'cut', clipboardData: null };
    expect(
      copyWithFormat({ state: editor.state, dispatch: () => {} }, event),
    ).toBe(false);
  });
});

describe('bold and italic on the clipboard', () => {
  it("are written for every run, the note's own included", () => {
    const written = copy(
      new TestEditor('|abc|', {
        format: {
          bold: true,
          runs: [{ from: 1, to: 2, bold: false, italic: true }],
        },
      }),
    );
    expect(
      (ours(written) as ClipFormat).runs.map((r) => [r.bold, r.italic]),
    ).toEqual([
      [true, false],
      [false, true],
      [true, false],
    ]);
  });

  it('read as off where a clip has none', () => {
    const run = { from: 0, to: 2, font: 'A', size: 10 };
    expect(
      parseClipFormat(JSON.stringify({ length: 2, runs: [run] }))?.runs,
    ).toEqual([{ ...run, bold: false, italic: false }]);
  });
});

describe('parseClipFormat', () => {
  it('refuses what is not ours and checks what is', () => {
    for (const raw of [
      '',
      '{',
      'null',
      '3',
      '{"length":-1,"runs":[]}',
      '{"length":1.5,"runs":[]}',
      '{"length":2,"runs":{}}',
    ]) {
      expect(parseClipFormat(raw), raw).toBeNull();
    }
    expect(
      parseClipFormat(
        JSON.stringify({
          length: 3,
          runs: [
            { from: 0, to: 9, font: 'A', size: 99, bold: false, italic: false },
            { from: 0, to: 1, size: 10 },
            { from: 'x', to: 1, font: 'A', size: 10 },
          ],
        }),
      ),
    ).toEqual({
      length: 3,
      runs: [
        { from: 0, to: 3, font: 'A', size: 32, bold: false, italic: false },
      ],
    });
  });
});
/** A sticky that pastes, its filter and format on. */
function sticky(
  marked: string,
  options: TestOptions & { platform?: string; lite?: boolean } = {},
) {
  const compartment = new Compartment();
  const locks = new PasteLocks();
  const editor = new TestEditor(marked, {
    ...options,
    full: options.lite !== true,
    extensions: compartment.of(editableWith(true, undefined)),
  });
  const applied: TransactionSpec[] = [];
  const host: PasteHost = {
    dest: 'sticky',
    stateOf: () => editor.state,
    apply: (_tab, spec) => {
      applied.push(spec);
      editor.dispatch(spec);
    },
    showLock: (_tab, lock) => {
      editor.dispatch({
        effects: compartment.reconfigure(editableWith(true, lock)),
      });
    },
    eolOf: () => '\n',
  };
  const readText = vi.fn(() => Promise.resolve(''));
  const clipStatus = vi.fn<FieldDeps['clipStatus']>(() =>
    Promise.resolve(null),
  );
  const env: FieldDeps = {
    platform: options.platform ?? 'linux',
    clipStatus,
    textBegin: () => Promise.resolve({ kind: 'gate', token: 1 }),
    textEnd: () => Promise.resolve(true),
    onGateRevoked: () => () => {},
    pin: () => Promise.resolve(1),
    unpin: () => {},
    readSystemText: () => Promise.resolve({ kind: 'other' }),
    redispatchPaste: () => Promise.resolve('send'),
    readText,
    waiter: new RedispatchWaiter(),
    userInput: () => () => {},
    tokens: new LiveTokens(),
    sleep: (ms) => new Promise((r) => setTimeout(r, ms)),
    clipPasteMark: () => Promise.resolve(9),
    hasFocus: () => true,
    activeElement: () => editor,
    insertText: () => {},
  };
  const clip = { text: '' };
  const flow = new PasteFlow(host, {
    env,
    readChunk: () =>
      Promise.resolve({ text: clip.text, next: clip.text.length }),
    isLite: () => options.lite === true,
    startConversion: () => {},
    locks,
    lastLinewise: lastLinewiseCopy,
    reportFailure: () => {},
  });
  const paste = (text: string, format: string): ReturnType<typeof vi.fn> => {
    const getData = vi.fn((type: string) =>
      type === 'text/plain' ? text : type === CLIP_FORMAT_TYPE ? format : '',
    );
    const event: PasteEvent = {
      clipboardData: { getData },
      preventDefault: () => {},
    };
    flow.onPaste('sticky', { state: editor.state, contentDOM: editor }, event);
    return getData;
  };
  return {
    applied,
    editor,
    flow,
    locks,
    paste,
    readText,
    /** The clipboard holds a clip of ours with this text. */
    holdClip: (text: string) => {
      clip.text = text;
      clipStatus.mockResolvedValue({
        id: 'c',
        bytes: text.length,
        lines: 1,
        utf16_len: text.length,
        crlf: 0,
        linewise: false,
      });
    },
  };
}
/** Our type for `text` in one size. */
const sized = (text: string, size: number): string =>
  JSON.stringify({
    length: text.length,
    runs: [{ from: 0, to: text.length, font: '', size }],
  });

describe('a paste with our type', () => {
  beforeEach(resetLinewiseCopy);

  it('brings the format with the text, as one undo step', () => {
    const s = sticky('ab|');
    s.paste('cd', sized('cd', 24));
    expect(s.editor.lines).toEqual(['ab{24|cd}']);
    s.editor.undo();
    expect(s.editor.lines).toEqual(['ab']);
    s.editor.redo();
    expect(s.editor.lines).toEqual(['ab{24|cd}']);
  });

  it('is pasted as today when the value is missing, damaged or for other text', () => {
    for (const format of ['', '{', sized('cde', 24)]) {
      const s = sticky('ab|', {
        format: { runs: [{ from: 0, to: 2, size: 18 }] },
      });
      s.paste('cd', format);
      expect(s.editor.lines, format).toEqual(['{18|abcd}']);
    }
  });

  it('matches the length with the line breaks counted as one', () => {
    const s = sticky('|');
    s.paste('a\r\nb', sized('a\nb', 24));
    expect(s.editor.lines).toEqual(['{24|a}', '{24|b}']);
  });

  it("puts text in the note's own values into the middle of a run", () => {
    const s = sticky('a|b', {
      format: { runs: [{ from: 0, to: 2, size: 24 }] },
    });
    s.paste('xy', sized('xy', 13));
    expect(s.editor.lines).toEqual(['{24|a}xy{24|b}']);
  });

  it('leaves a part without a run in the source without one', () => {
    const s = sticky('a|b', {
      format: { runs: [{ from: 0, to: 2, size: 24 }] },
    });
    s.paste(
      'x\ny',
      JSON.stringify({
        length: 3,
        runs: [
          { from: 0, to: 1, font: '', size: 24 },
          { from: 2, to: 3, font: '', size: 24 },
        ],
      }),
    );
    expect(s.editor.format.runs).toEqual([
      { from: 0, to: 2, size: 24 },
      { from: 3, to: 5, size: 24 },
    ]);
  });

  it('puts the whole text in each selection', () => {
    const s = sticky('ab cd');
    s.editor.dispatch({
      selection: EditorSelection.create([
        EditorSelection.range(0, 2),
        EditorSelection.range(3, 5),
      ]),
    });
    s.paste('xyz', sized('xyz', 24));
    expect(s.editor.lines).toEqual(['{24|xyz} {24|xyz}']);
  });

  it('formats each copy at a caret that touches the next selection', () => {
    const s = sticky('de');
    s.editor.dispatch({
      selection: EditorSelection.create([
        EditorSelection.cursor(1),
        EditorSelection.range(1, 2),
      ]),
    });
    s.paste('xy', sized('xy', 24));
    expect(s.editor.lines).toEqual(['d{24|xyxy}']);
  });

  it('that puts nothing anywhere only brings the caret into view', () => {
    for (const lite of [false, true]) {
      for (const format of ['', sized('\n', 24)]) {
        const s = sticky('ab|', {
          lite,
          format: { runs: [{ from: 0, to: 2, size: 18 }] },
        });
        s.editor.dispatch({
          selection: EditorSelection.create([
            EditorSelection.cursor(0),
            EditorSelection.cursor(2),
          ]),
        });
        const before = s.editor.state;
        s.paste('\n', format);
        const note = `${lite} ${format}`;
        expect(s.applied, note).toEqual([{ scrollIntoView: true }]);
        expect(s.editor.state.doc, note).toBe(before.doc);
        expect(s.editor.state.selection, note).toBe(before.selection);
        expect(s.editor.format, note).toBe(before.field(formatField));
        expect(s.editor.state.field(historyField), note).toBe(
          before.field(historyField),
        );
        expect(s.locks.any()).toBe(false);
      }
    }
  });

  it('that puts nothing anywhere does the same after the clipboard was asked', async () => {
    const s = sticky('ab|', { platform: 'windows' });
    s.editor.dispatch({
      selection: EditorSelection.create([
        EditorSelection.cursor(0),
        EditorSelection.cursor(2),
      ]),
    });
    s.readText.mockResolvedValue('\n');
    s.paste('\n', sized('\n', 24));
    await vi.waitFor(() => expect(s.readText).toHaveBeenCalled());
    await vi.waitFor(() => expect(s.locks.any()).toBe(false));
    expect(s.applied).toEqual([
      expect.objectContaining({ scrollIntoView: true }),
    ]);
    expect(undoDepth(s.editor.state)).toBe(0);
    expect(s.editor.doc).toBe('ab');
  });

  it('that puts nothing anywhere does the same from a clip', async () => {
    const s = sticky('ab|', { platform: 'windows' });
    s.editor.dispatch({
      selection: EditorSelection.create([
        EditorSelection.cursor(0),
        EditorSelection.cursor(2),
      ]),
    });
    s.holdClip('\n');
    const before = s.editor.state;
    s.paste('\n', '');
    await vi.waitFor(() => expect(s.applied).toHaveLength(1));
    await vi.waitFor(() => expect(s.locks.any()).toBe(false));
    expect(s.applied[0]?.scrollIntoView).toBe(true);
    expect(s.applied[0]?.changes).toBeUndefined();
    expect(s.editor.state.field(historyField)).toBe(before.field(historyField));
  });

  it('leaves text that was not bold plain in a bold note', () => {
    const [text, format] = (() => {
      const data = copy(new TestEditor('|xy|')).data;
      return [data['text/plain']!, data[CLIP_FORMAT_TYPE]!];
    })();
    const old = JSON.stringify({
      length: 2,
      runs: [{ from: 0, to: 2, font: '', size: 13 }],
    });
    for (const raw of [format, old]) {
      const s = sticky('ab|', { format: { bold: true, italic: true } });
      s.paste(text, raw);
      expect(s.editor.lines, raw).toEqual(['ab{-b -i|xy}']);
    }
  });

  it('brings bold and italic along', () => {
    const made = new TestEditor('|xy|', {
      format: { runs: [{ from: 0, to: 1, bold: true, italic: true }] },
    });
    const data = copy(made).data;
    const s = sticky('ab|');
    s.paste(data['text/plain']!, data[CLIP_FORMAT_TYPE]!);
    expect(s.editor.lines).toEqual(['ab{b i|x}y']);
  });

  it('gives each selection its line', () => {
    const s = sticky('ab cd');
    s.editor.dispatch({
      selection: EditorSelection.create([
        EditorSelection.range(0, 2),
        EditorSelection.range(3, 5),
      ]),
    });
    s.paste(
      'x\ny',
      JSON.stringify({
        length: 3,
        runs: [
          { from: 0, to: 1, font: '', size: 24 },
          { from: 2, to: 3, font: '', size: 9 },
        ],
      }),
    );
    expect(s.editor.lines).toEqual(['{24|x} {9|y}']);
  });

  it('puts a copied caret line above the caret line', () => {
    const source = new TestEditor('li|ne', {
      format: { runs: [{ from: 0, to: 4, size: 24 }] },
    });
    const written = copy(source);
    const s = sticky('one\ntw|o', { platform: 'linux' });
    // What the copy handler of the editor records.
    rememberCopy(source.state);
    s.paste(
      written.data['text/plain'] ?? '',
      written.data[CLIP_FORMAT_TYPE] ?? '',
    );
    expect(s.editor.lines).toEqual(['one', '{24|line}', 'two']);
  });

  it('pastes an empty copied line', () => {
    const source = new TestEditor('a\n|');
    rememberCopy(source.state);
    const s = sticky('x|y');
    s.paste('', sized('', 13));
    expect(s.editor.doc).toBe('\nxy');
  });

  it('keeps the format when the lock is released before the text arrives', async () => {
    vi.useFakeTimers();
    const s = sticky('abc', { platform: 'windows' });
    let release: (t: string) => void = () => {};
    s.readText.mockImplementation(
      () => new Promise<string>((r) => (release = r)),
    );
    s.paste('cd', sized('cd', 24));
    await vi.advanceTimersByTimeAsync(PASTE_SLOW_MS);
    expect(s.locks.any()).toBe(false);
    s.editor.dispatch({ selection: { anchor: 1 } });
    release('cd');
    await vi.advanceTimersByTimeAsync(0);
    expect(s.editor.lines).toEqual(['a{24|cd}bc']);
    vi.useRealTimers();
  });

  it('keeps the format of a paste that waits for the clipboard', async () => {
    const s = sticky('ab|', { platform: 'windows' });
    s.readText.mockResolvedValue('cd');
    s.paste('cd', sized('cd', 24));
    await vi.waitFor(() => expect(s.editor.doc).toBe('abcd'));
    expect(s.editor.lines).toEqual(['ab{24|cd}']);
  });

  it('brings the format with a clip read back from the core', async () => {
    const s = sticky('ab|', { platform: 'macos' });
    s.holdClip('cd');
    s.paste('cd', sized('cd', 24));
    await vi.waitFor(() => expect(s.editor.doc).toBe('abcd'));
    expect(s.editor.lines).toEqual(['ab{24|cd}']);
  });

  it('is not read in the free edition', () => {
    const s = sticky('ab|', { lite: true });
    const getData = s.paste('cd', sized('cd', 24));
    expect(getData.mock.calls.map((c) => c[0])).not.toContain(CLIP_FORMAT_TYPE);
    expect(s.editor.lines).toEqual(['abcd']);
  });

  it('renumbers as any paste does', () => {
    const s = sticky('8. a\n9. z|');
    s.paste('\n9. p', sized('\n9. p', 24));
    expect(s.editor.lines).toEqual(['8. a', '9. z', '{24|10. p}']);
  });
});
