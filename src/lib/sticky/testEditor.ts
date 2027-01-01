// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// An editor without a page, for the sticky's tests.

import {
  EditorSelection,
  EditorState,
  Transaction,
  type Extension,
  type StateCommand,
  type TransactionSpec,
} from '@codemirror/state';
import {
  Direction,
  EditorView,
  keymap,
  type ViewUpdate,
} from '@codemirror/view';
import { history, redo, undo } from '@codemirror/commands';
import { defaultFormat, sliceRuns, type StickyFormat } from './format';
import { formatField, formatHistory, fullFeatures } from './formatField';
import { dragField, editFilter } from './editFilter';
import { keepUpright } from './selection';

export interface TestOptions {
  full?: boolean;
  format?: Partial<StickyFormat>;
  extensions?: Extension;
}

export class TestEditor {
  state: EditorState;
  composing = false;
  /** Characters to a visual row, for the commands that ask where one starts. */
  wrap = Infinity;
  private made: EditorView | null = null;
  /** `|` marks the caret, or the two ends of a selection. */
  constructor(marked: string, options: TestOptions = {}) {
    const first = marked.indexOf('|');
    const second = marked.indexOf('|', first + 1) - 1;
    const doc = marked.replaceAll('|', '');
    this.state = EditorState.create({
      doc,
      selection:
        first < 0
          ? EditorSelection.cursor(doc.length)
          : EditorSelection.range(first, second < 0 ? first : second),
      extensions: [
        history(),
        EditorState.allowMultipleSelections.of(true),
        formatField.init(() => ({ ...defaultFormat(), ...options.format })),
        formatHistory,
        editFilter,
        dragField,
        keepUpright,
        options.full === false ? [] : fullFeatures.of(true),
        options.extensions ?? [],
      ],
    });
  }

  get doc(): string {
    return this.state.doc.toString();
  }
  /** The text with the caret or selection marked. */
  get marked(): string {
    const { from, to } = this.state.selection.main;
    const doc = this.doc;
    return from === to
      ? `${doc.slice(0, from)}|${doc.slice(from)}`
      : `${doc.slice(0, from)}|${doc.slice(from, to)}|${doc.slice(to)}`;
  }

  get format(): StickyFormat {
    return this.state.field(formatField);
  }
  /** The lines, each run shown as `{value|text}`. */
  get lines(): string[] {
    const lines: string[] = [];
    for (let n = 1; n <= this.state.doc.lines; n += 1) {
      const line = this.state.doc.line(n);
      let out = '';
      let at = line.from;
      for (const run of sliceRuns(this.format.runs, line.from, line.to)) {
        const flag = (on: boolean | undefined, name: string): string[] =>
          on === undefined ? [] : [on ? name : `-${name}`];
        const value = [
          ...[run.font, run.size].filter((v) => v !== undefined),
          ...flag(run.bold, 'b'),
          ...flag(run.italic, 'i'),
        ];
        out += this.state.sliceDoc(at, run.from);
        out += `{${value.join(' ')}|${this.state.sliceDoc(run.from, run.to)}}`;
        at = run.to;
      }
      lines.push(out + this.state.sliceDoc(at, line.to));
    }
    return lines;
  }

  dispatch = (...specs: (Transaction | TransactionSpec)[]): void => {
    const only = specs[0];
    const tr =
      specs.length === 1 && only instanceof Transaction
        ? only
        : this.state.update(...(specs as TransactionSpec[]));
    this.state = tr.state;
    const { changes } = tr;
    // As a view calls its update listeners.
    for (const listener of this.state.facet(EditorView.updateListener)) {
      listener({ state: this.state, view: this.view, changes } as ViewUpdate);
    }
  };

  run(command: StateCommand): boolean {
    return command({ state: this.state, dispatch: this.dispatch });
  }

  undo(): void {
    this.run(undo);
  }

  redo(): void {
    this.run(redo);
  }
  /** What the list commands see of a view; one object for each editor. */
  get view(): EditorView {
    const editor = (): TestEditor => this;
    this.made ??= {
      get state() {
        return editor().state;
      },
      get compositionStarted() {
        return editor().composing;
      },
      dispatch: this.dispatch,
      // As CodeMirror's: a caret at a wrap is on the row its `assoc` says.
      // A line with Hebrew in it reads from the right.
      textDirectionAt: (pos: number) =>
        /[\u0590-\u05ff]/.test(editor().state.doc.lineAt(pos).text)
          ? Direction.RTL
          : Direction.LTR,
      lineBlockAt: (pos: number) => editor().state.doc.lineAt(pos),
      moveToLineBoundary: (
        range: { head: number; assoc: number },
        forward: boolean,
        includeWrap = true,
      ) => {
        const line = editor().state.doc.lineAt(range.head);
        const offset = range.head - line.from;
        const wrap = includeWrap ? editor().wrap : Infinity;
        let row = Number.isFinite(wrap) ? Math.floor(offset / wrap) : 0;
        if (range.assoc < 0 && offset > 0 && offset % wrap === 0) {
          row -= 1;
        }
        const start = row === 0 ? line.from : line.from + row * wrap;
        return forward
          ? EditorSelection.cursor(Math.min(line.to, start + wrap), -1)
          : EditorSelection.cursor(start, 1);
      },
    } as unknown as EditorView;
    return this.made;
  }
  /** A key press, offered to the bindings in the order the editor asks them. */
  press(key: string, shift = false): boolean {
    const view = this.view;
    for (const bindings of this.state.facet(keymap)) {
      for (const binding of bindings) {
        if (binding.key !== key && binding.mac !== key) {
          continue;
        }
        const command = shift ? binding.shift : binding.run;
        if (command?.(view) === true) {
          return true;
        }
      }
    }
    return false;
  }
}
