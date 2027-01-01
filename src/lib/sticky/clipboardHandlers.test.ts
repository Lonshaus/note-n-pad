// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import { describe, expect, it, vi } from 'vitest';
import { EditorState, type TransactionSpec } from '@codemirror/state';
import type { EditorView } from '@codemirror/view';
import {
  clipboardHandlers,
  handOver,
  type ClipboardHandlers,
} from './clipboardHandlers';

const KINDS = ['paste', 'copy', 'cut'] as const;
/** The editor's handlers, each answering `done`. */
function handlers(done: boolean) {
  return {
    paste: vi.fn(() => done),
    copy: vi.fn(() => done),
    cut: vi.fn(() => done),
  };
}
/** A view over `a|bc|d`, and an event of `kind` at it. */
function at(kind: string, offered: ClipboardHandlers | null, readOnly = false) {
  const made = {
    state: EditorState.create({
      doc: 'abcd',
      selection: { anchor: 1, head: 3 },
      extensions: [
        offered === null ? [] : clipboardHandlers.of(offered),
        EditorState.readOnly.of(readOnly),
      ],
    }),
    dispatch: (spec: TransactionSpec) => {
      made.state = made.state.update(spec).state;
    },
  };
  const data: Record<string, string> = {};
  const event = {
    type: kind,
    clipboardData: {
      clearData: () => {},
      setData: (type: string, value: string) => (data[type] = value),
    },
  } as unknown as ClipboardEvent;
  const view = made as unknown as EditorView;
  handOver(event, view);
  return { made, data, event, view };
}

describe('an event the editor does not hear', () => {
  it("goes once to the editor's handler of its kind", () => {
    for (const kind of KINDS) {
      const offered = handlers(true);
      const { event, view, data, made } = at(kind, offered);
      for (const other of KINDS) {
        expect(offered[other], `${kind} ${other}`).toHaveBeenCalledTimes(
          other === kind ? 1 : 0,
        );
      }
      expect(offered[kind]).toHaveBeenCalledWith(event, view);
      // The handler did the work.
      expect(data).toEqual({});
      expect(made.state.doc.toString()).toBe('abcd');
    }
  });

  it("is copied or cut as CodeMirror would where the sticky's declines", () => {
    for (const offered of [handlers(false), null]) {
      const copied = at('copy', offered);
      expect(copied.data).toEqual({ 'text/plain': 'bc' });
      expect(copied.made.state.doc.toString()).toBe('abcd');
      const cut = at('cut', offered);
      expect(cut.data).toEqual({ 'text/plain': 'bc' });
      expect(cut.made.state.doc.toString()).toBe('ad');
      const held = at('cut', offered, true);
      expect(held.data).toEqual({ 'text/plain': 'bc' });
      expect(held.made.state.doc.toString()).toBe('abcd');
    }
  });

  it('is nothing more for a paste, whatever the handler says', () => {
    const { data, made } = at('paste', handlers(false));
    expect(data).toEqual({});
    expect(made.state.doc.toString()).toBe('abcd');
  });
});
