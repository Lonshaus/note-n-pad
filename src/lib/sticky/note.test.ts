// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import {
  documentRecord,
  stickyNote,
  type NoteSnapshot,
} from '../state/stickyNote.svelte';
import { cleanFormat, defaultFormat, storedFormat } from './format';
import fixture from './__fixtures__/note-before-format.json';
import { stickyPreview } from './title';
import { TestEditor } from './testEditor';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

const stored = fixture as unknown as NoteSnapshot;

describe('the note with a format', () => {
  beforeEach(() => {
    vi.useFakeTimers();
    vi.mocked(invoke).mockReset();
    vi.mocked(invoke).mockImplementation((command) =>
      Promise.resolve(command === 'get_note' ? { ...stored } : undefined),
    );
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  const saved = (): NoteSnapshot[] =>
    vi
      .mocked(invoke)
      .mock.calls.filter(([command]) => command === 'upsert_note')
      .map(([, args]) => (args as { note: NoteSnapshot }).note);

  it('is saved after a change of format alone', async () => {
    await stickyNote.init(stored.id);
    const format = { ...defaultFormat(), font: 'A' };
    stickyNote.updateFormat(format);
    await vi.advanceTimersByTimeAsync(500);
    expect(saved()).toHaveLength(1);
    expect(saved()[0]?.sticky_format).toEqual(format);
    expect(saved()[0]?.content).toBe(stored.content);
  });

  it('gives the document record none', () => {
    const record = documentRecord(
      { ...stored, sticky_format: { ...defaultFormat(), font: 'A' } },
      '/tmp/a.md',
    );
    expect(record.sticky_format).toBeNull();
    expect(record).toMatchObject({
      kind: 'document',
      file_path: '/tmp/a.md',
      pin_mode: 'none',
      window_group: stored.id,
      content: stored.content,
    });
  });
});

describe('a note from before the format', () => {
  it('opens with the same text, the default look, and stays without one', () => {
    const format = cleanFormat(stored.sticky_format, stored.content.length);
    expect(format).toEqual(defaultFormat());
    expect(storedFormat(format)).toBeNull();
    const editor = new TestEditor(stored.content, { format });
    editor.dispatch({ selection: { anchor: 0 } });
    expect(editor.doc).toBe(stored.content);
    // Saving as a file writes the record's content.
    expect(documentRecord(stored, '/tmp/a.md').content).toBe(stored.content);
  });
});

describe('the listed line', () => {
  it('drops a bullet or checkbox marker in the full version only', () => {
    for (const [content, full, free] of [
      ['- milk', 'milk', '- milk'],
      ['  - milk', 'milk', '- milk'],
      ['- [ ] eggs', 'eggs', '- [ ] eggs'],
      ['- [x] eggs', 'eggs', '- [x] eggs'],
      ['\t- [X] eggs', 'eggs', '- [X] eggs'],
      ['1. bread', '1. bread', '1. bread'],
      ['2) bread', '2) bread', '2) bread'],
      ['-5 degrees', '-5 degrees', '-5 degrees'],
      ['- [ ]', '[ ]', '- [ ]'],
      ['- \nsecond', '', '-'],
      ['- [x] ', '', '- [x]'],
      ['', '', ''],
    ] as const) {
      expect(stickyPreview(content, false), content).toBe(full);
      expect(stickyPreview(content, true), content).toBe(free);
    }
  });
});
