// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import { readFileSync } from 'node:fs';
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import { EditorSelection } from '@codemirror/state';
import type { EditorView } from '@codemirror/view';
import { compositionRedraw, renewCaret } from './redraw';
import { TestEditor } from './testEditor';

function caretView(
  options: {
    focused?: boolean;
    selection?: [number, number];
    composing?: boolean;
  } = {},
) {
  const [anchor, head] = options.selection ?? [3, 3];
  const content = {
    ownerDocument: { getSelection: () => ({ collapse }) },
  };
  const node = {};
  const collapse = vi.fn();
  const domAtPos = vi.fn(() => ({ node, offset: 7 }));
  const view = {
    state: { selection: EditorSelection.single(anchor, head) },
    compositionStarted: options.composing === true,
    root: { activeElement: options.focused === false ? null : content },
    contentDOM: content,
    domAtPos,
  } as unknown as EditorView;
  return { view, node, collapse, domAtPos };
}

describe('the caret set anew', () => {
  it('is collapsed where it is', () => {
    const { view, node, collapse, domAtPos } = caretView();
    renewCaret(view);
    expect(domAtPos).toHaveBeenCalledWith(3, -1);
    expect(collapse).toHaveBeenCalledWith(node, 7);
  });

  it('is left without the focus, with a selection and while composing', () => {
    for (const options of [
      { focused: false },
      { selection: [1, 3] as [number, number] },
      { composing: true },
    ]) {
      const { view, collapse } = caretView(options);
      renewCaret(view);
      expect(collapse, JSON.stringify(options)).not.toHaveBeenCalled();
    }
  });
});

describe('the redraw after a composition', () => {
  beforeEach(() => void vi.useFakeTimers());
  afterEach(() => void vi.useRealTimers());
  const end = (view: EditorView): void =>
    compositionRedraw.compositionend(new Event('compositionend'), view);

  it('is one empty transaction, in a task', () => {
    const dispatch = vi.fn();
    end({ compositionStarted: false, dispatch } as unknown as EditorView);
    expect(dispatch).not.toHaveBeenCalled();
    vi.runAllTimers();
    expect(dispatch.mock.calls).toEqual([[{}]]);
  });

  it('is left to the next composition if that one has started', () => {
    const dispatch = vi.fn();
    const view = { compositionStarted: false, dispatch };
    end(view as unknown as EditorView);
    view.compositionStarted = true;
    vi.runAllTimers();
    expect(dispatch).not.toHaveBeenCalled();
  });

  it('is left to a composition whose rest still waits', () => {
    for (const waits of [true, false]) {
      const dispatch = vi.fn();
      end({
        compositionStarted: false,
        inputState: { composed: { waits } },
        dispatch,
      } as unknown as EditorView);
      vi.runAllTimers();
      expect(dispatch.mock.calls).toEqual(waits ? [] : [[{}]]);
    }
  });

  it('leaves undo and redo as they are without it', () => {
    const act = (redrawn: boolean): string[] => {
      const editor = new TestEditor('- a|');
      const typed = (from: number, insert: string): void => {
        editor.dispatch({
          changes: { from, insert },
          userEvent: 'input.type.compose',
        });
        if (redrawn) {
          end(editor.view);
          vi.runAllTimers();
        }
      };
      typed(3, 'b');
      typed(4, 'c');
      const seen = [editor.doc];
      editor.undo();
      seen.push(editor.doc);
      editor.redo();
      seen.push(editor.doc);
      return seen;
    };
    expect(act(true)).toEqual(act(false));
  });

  it('is heard from the editor', () => {
    expect(
      readFileSync(new URL('./redraw.ts', import.meta.url), 'utf8'),
    ).toContain('EditorView.domEventObservers(compositionRedraw)');
  });
});
