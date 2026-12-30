// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// Lists in the sticky editor: their keys, typing rules, checkbox clicks and
// drawing. The text stays as typed; bullets and boxes are drawn over it. The
// runs of the format are drawn here too, as the marker's own characters take
// another format than the stored one.

import {
  EditorSelection,
  Prec,
  RangeSetBuilder,
  type ChangeDesc,
  type EditorState,
  type Extension,
  type SelectionRange,
  type Transaction,
  type TransactionSpec,
} from '@codemirror/state';
import {
  Decoration,
  Direction,
  EditorView,
  keymap,
  ViewPlugin,
  type Command,
  type DecorationSet,
  type ViewUpdate,
} from '@codemirror/view';
import {
  cursorLineBoundaryBackward,
  cursorLineStart,
  selectLineBoundaryBackward,
} from '@codemirror/commands';
import { settleViewComposition } from '../editor/composition';
import { pasteLocks } from '../util/pasteLock';
import { STICKY_KEY } from '../util/pasteFlow';
import { replaceRuns, runStyle, sliceRuns, type FormatAttrs } from './format';
import { formatField, runDecorations } from './formatField';
import {
  backspaceInList,
  enterInList,
  homeInList,
  indentList,
  toggleCheck,
  typedMarker,
} from './lists';
import { parseMarker } from './marker';
import { renewCaret } from './redraw';

function run(command: (view: EditorView) => TransactionSpec | null): Command {
  return (view) => {
    const spec = command(view);
    if (spec === null) {
      return false;
    }
    view.dispatch(spec);
    return true;
  };
}
/** What CodeMirror's `command` makes of `range` alone. */
function ownMotion(
  view: EditorView,
  command: Command,
  range: SelectionRange,
): SelectionRange {
  let moved = range;
  const alone = view.state.update({
    selection: EditorSelection.create([range]),
  }).state;
  command(
    Object.create(view, {
      state: { value: alone },
      dispatch: {
        value: (tr: Transaction) => {
          moved = tr.newSelection.main;
        },
      },
    }) as EditorView,
  );
  return moved;
}
const home = (
  own: Command,
  extend: boolean,
  returns = true,
  byRow = true,
): Command =>
  run((view) =>
    homeInList(
      view.state,
      (range) => view.moveToLineBoundary(range, false, byRow),
      extend,
      (range) => ownMotion(view, own, range),
      returns,
    ),
  );
/** Command-Left and Command-Right move across the screen: each points at the
 *  line start on lines of one direction, `startOn`, and is left to CodeMirror
 *  on the other. As in CodeMirror's commands, the main caret's line decides. */
function across(startOn: Direction, extend: boolean): Command {
  const own = extend ? selectLineBoundaryBackward : cursorLineBoundaryBackward;
  // Going right, a step back from the line start would be to the left.
  const action = home(own, extend, startOn === Direction.LTR);
  return (view) =>
    view.textDirectionAt(view.state.selection.main.head) === startOn &&
    action(view);
}
/** Ahead of the Markdown language's own Enter and Backspace. */
export const listKeys: Extension = Prec.highest(
  keymap.of([
    { key: 'Enter', run: run((view) => enterInList(view.state)) },
    { key: 'Backspace', run: run((view) => backspaceInList(view.state)) },
    {
      key: 'Tab',
      run: run((view) => indentList(view.state, false)),
      shift: run((view) => indentList(view.state, true)),
    },
    {
      key: 'Home',
      run: home(cursorLineBoundaryBackward, false),
      shift: home(selectLineBoundaryBackward, true),
    },
    {
      mac: 'Cmd-ArrowLeft',
      run: across(Direction.LTR, false),
      shift: across(Direction.LTR, true),
    },
    {
      mac: 'Cmd-ArrowRight',
      run: across(Direction.RTL, false),
      shift: across(Direction.RTL, true),
    },
    // Like CodeMirror's Control-A, this one ignores wrapping.
    { mac: 'Ctrl-a', run: home(cursorLineStart, false, true, false) },
  ]),
);
const typingRules = EditorView.inputHandler.of(
  (view, from, to, text, insert) => {
    if (view.compositionStarted || text !== ' ' || from !== to) {
      return false;
    }
    const typed = insert();
    const follow = typedMarker(typed.state);
    if (follow === null) {
      return false;
    }
    view.dispatch(typed);
    view.dispatch(follow);
    return true;
  },
);
/** A click on the box of line `number`. A composition is ended first, and the
 *  box found again by its line. */
export async function clickCheckbox(
  view: EditorView,
  number: number,
): Promise<void> {
  const locked = (): boolean => pasteLocks.has(STICKY_KEY);
  if (locked()) {
    return;
  }
  if (view.compositionStarted) {
    await settleViewComposition(view);
    view.focus();
  }
  const spec = locked() ? null : toggleCheck(view.state, number);
  if (spec !== null) {
    view.dispatch(spec);
  }
}
const boxClicks = EditorView.domEventHandlers({
  mousedown: (event, view) => {
    const box = (event.target as Element).closest?.('.cm-list-check');
    if (event.button !== 0 || box === null || box === undefined) {
      return false;
    }
    event.preventDefault();
    void clickCheckbox(view, view.state.doc.lineAt(view.posAtDOM(box)).number);
    return true;
  },
});
/** The hidden characters of a bullet or box, and the format they are drawn in.
 */
interface DrawnMarker {
  from: number;
  to: number;
  attrs: FormatAttrs;
}
function movedMarkers(
  markers: readonly DrawnMarker[],
  changes: ChangeDesc,
): DrawnMarker[] {
  return markers.flatMap((marker) => {
    const from = changes.mapPos(marker.from, 1);
    const to = changes.mapPos(marker.to, -1);
    return from < to ? [{ ...marker, from, to }] : [];
  });
}
/** The marks over the markers of the visible lines, the runs of the format with
 *  the markers' own, and the ranges the cursor steps over. While composing the
 *  markers only move with the text. */
export class ListMarks {
  decorations: DecorationSet = Decoration.none;
  runs: DecorationSet = Decoration.none;
  atomic: DecorationSet = Decoration.none;
  private markers: DrawnMarker[] = [];
  private stale = false;
  private renew = false;

  constructor(view: EditorView) {
    this.build(view);
  }

  update(update: ViewUpdate): void {
    const changed =
      update.docChanged ||
      update.viewportChanged ||
      update.startState.field(formatField, false) !==
        update.state.field(formatField, false);
    this.renew = false;
    if (update.view.compositionStarted) {
      if (changed) {
        this.decorations = this.decorations.map(update.changes);
        this.atomic = this.atomic.map(update.changes);
        this.markers = movedMarkers(this.markers, update.changes);
        this.draw(update.state);
        this.stale = true;
      }
    } else if (changed || this.stale) {
      this.rebuild(update);
    }
  }

  docViewUpdate(view: EditorView): void {
    if (this.renew) {
      this.renew = false;
      renewCaret(view);
    }
  }
  /** Builds anew, and notes whether the marker on the caret's line is now drawn
   *  in another format. */
  private rebuild(update: ViewUpdate): void {
    const { state } = update;
    const line = state.doc.lineAt(state.selection.main.head);
    const onLine = (at: number): boolean => at >= line.from && at <= line.to;
    const held = movedMarkers(this.markers, update.changes).find((marker) =>
      onLine(marker.from),
    );
    this.build(update.view);
    const next = this.markers.find((marker) => onLine(marker.from));
    if (next === undefined) {
      return;
    }
    // Characters that were no marker until now were drawn as stored.
    const runs = state.field(formatField).runs;
    const before =
      held?.attrs ?? sliceRuns(runs, next.from, next.from + 1)[0] ?? {};
    this.renew = runStyle(before) !== runStyle(next.attrs);
  }

  private build(view: EditorView): void {
    const marks = new RangeSetBuilder<Decoration>();
    const atomic = new RangeSetBuilder<Decoration>();
    const markers: DrawnMarker[] = [];
    const { doc } = view.state;
    const { runs } = view.state.field(formatField);
    let next = 1;
    for (const visible of view.visibleRanges) {
      const last = doc.lineAt(visible.to).number;
      let n = Math.max(next, doc.lineAt(visible.from).number);
      for (; n <= last; n += 1) {
        const line = doc.line(n);
        const marker = parseMarker(line.text);
        if (marker === null || marker.kind === 'number') {
          continue;
        }
        const from = line.from + marker.indent;
        const to = line.from + marker.length;
        // The format of the first character after the marker; without one, of
        // the blank, which is what text typed there takes.
        const at = to < line.to ? to : to - 1;
        const attrs: FormatAttrs = sliceRuns(runs, at, at + 1)[0] ?? {};
        markers.push({ from, to: to - 1, attrs });
        const { size } = attrs;
        const kind =
          marker.kind === 'bullet'
            ? 'cm-list-bullet'
            : marker.checked
              ? 'cm-list-check cm-list-checked'
              : 'cm-list-check';
        marks.add(
          from,
          to - 1,
          Decoration.mark({
            class: kind,
            ...(size === undefined
              ? {}
              : { attributes: { style: `font-size: ${size}px;` } }),
          }),
        );
        atomic.add(from, to, Decoration.mark({}));
      }
      next = n;
    }
    this.decorations = marks.finish();
    this.atomic = atomic.finish();
    this.markers = markers;
    this.stale = false;
    this.draw(view.state);
  }
  /** The runs as stored, with each marker's own format in place of what is
   *  there. */
  private draw(state: EditorState): void {
    const format = state.field(formatField);
    const spans = this.markers.map(({ from, to, attrs }) => ({
      from,
      to,
      runs: [{ ...attrs, from, to }],
    }));
    this.runs = runDecorations({
      ...format,
      runs: replaceRuns(format.runs, spans),
    });
  }
}
const listMarks = ViewPlugin.fromClass(ListMarks, {
  provide: (plugin) => [
    EditorView.decorations.of(
      (view) => view.plugin(plugin)?.runs ?? Decoration.none,
    ),
    // Outer, so that highlighting never splits a mark in two.
    EditorView.outerDecorations.of(
      (view) => view.plugin(plugin)?.decorations ?? Decoration.none,
    ),
    EditorView.atomicRanges.of(
      (view) => view.plugin(plugin)?.atomic ?? Decoration.none,
    ),
  ],
});
export const listExtension: Extension = [
  listKeys,
  typingRules,
  boxClicks,
  listMarks,
];
