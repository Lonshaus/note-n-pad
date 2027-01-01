// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// Lists in the sticky editor: their keys, typing rules, checkbox clicks and
// drawing. The text stays as typed; bullets and boxes are drawn over it. The
// runs of the format are drawn here too, as the marker's own characters take
// another format than the stored one.

import {
  EditorSelection,
  MapMode,
  Prec,
  type Range,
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
import {
  composedWaits,
  keepBox,
  pressedBox,
  writeWaiting,
} from './composedText';
import { renewCaret } from './redraw';
import { watchView } from './viewWatch';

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
/** A click on the box whose character is at `box`. A composition is ended and
 *  its rest written first, and the box followed: what is written then can join
 *  lines. */
export async function clickCheckbox(
  view: EditorView,
  box: number,
): Promise<void> {
  const locked = (): boolean => pasteLocks.has(STICKY_KEY);
  if (locked()) {
    return;
  }
  // While it is there.
  let at: number | null = box;
  if (view.compositionStarted || composedWaits(view)) {
    const unwatch = watchView(view, (update) => {
      at = at === null ? null : update.changes.mapPos(at, 1, MapMode.TrackDel);
    });
    if (view.compositionStarted) {
      await settleViewComposition(view);
      view.focus();
    }
    // WebKit never waits: a box kept there would outlive its press.
    if (composedWaits(view)) {
      keepBox(view, at);
    }
    writeWaiting(view);
    unwatch();
  }
  if (at === null || locked()) {
    return;
  }
  const line = view.state.doc.lineAt(at);
  const marker = parseMarker(line.text);
  // Joined to another line, the box pressed is plain text.
  if (marker === null || line.from + marker.indent + 3 !== at) {
    return;
  }
  const spec = toggleCheck(view.state, line.number);
  if (spec !== null) {
    view.dispatch(spec);
  }
}
export const boxHandlers = {
  mousedown: (event: MouseEvent, view: EditorView): boolean => {
    if (event.button !== 0) {
      return false;
    }
    // A further click is for the box of the first, which may have moved.
    let at = event.detail > 1 ? pressedBox(view) : undefined;
    if (at === undefined) {
      const box = (event.target as Element).closest?.('.cm-list-check');
      if (box === null || box === undefined) {
        return false;
      }
      // The mark starts at the marker; the character in the box is 3 on.
      at = view.posAtDOM(box) + 3;
    }
    event.preventDefault();
    if (at !== null) {
      void clickCheckbox(view, at);
    }
    return true;
  },
};
const boxClicks = EditorView.domEventHandlers(boxHandlers);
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
 *  the markers' own, and the ranges the cursor steps over. While composing, and
 *  until its rest is written, the markers only move with the text. */
export class ListMarks {
  decorations: DecorationSet = Decoration.none;
  runs: DecorationSet = Decoration.none;
  atomic: DecorationSet = Decoration.none;
  private markers: DrawnMarker[] = [];
  /** The lines the markers were looked for in. */
  private built: { from: number; to: number }[] = [];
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
    const waits = composedWaits(update.view);
    if (update.view.compositionStarted || waits) {
      if (changed) {
        this.decorations = this.decorations.map(update.changes);
        this.atomic = this.atomic.map(update.changes);
        this.markers = movedMarkers(this.markers, update.changes);
        this.built = this.built.map(({ from, to }) => ({
          from: update.changes.mapPos(from, -1),
          to: update.changes.mapPos(to, 1),
        }));
        // Lines newly in view have no marker yet.
        if (waits && update.viewportChanged) {
          this.join(update.view);
        }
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
  /** Adds the markers of the lines outside those looked at before. */
  private join(view: EditorView): void {
    const found = this.scan(view, (at) =>
      this.built.every(({ from, to }) => at < from || at > to),
    );
    this.decorations = this.decorations.update({
      add: found.marks,
      sort: true,
    });
    this.atomic = this.atomic.update({ add: found.atomic, sort: true });
    this.markers = [...this.markers, ...found.markers].sort(
      (a, b) => a.from - b.from,
    );
    this.built = [...this.built, ...found.built];
  }

  private build(view: EditorView): void {
    const found = this.scan(view);
    this.decorations = Decoration.set(found.marks);
    this.atomic = Decoration.set(found.atomic);
    this.markers = found.markers;
    this.built = found.built;
    this.stale = false;
    this.draw(view.state);
  }
  /** The markers of the visible lines that `wanted` takes. */
  private scan(
    view: EditorView,
    wanted: (lineFrom: number) => boolean = () => true,
  ): {
    marks: Range<Decoration>[];
    atomic: Range<Decoration>[];
    markers: DrawnMarker[];
    built: { from: number; to: number }[];
  } {
    const marks: Range<Decoration>[] = [];
    const atomic: Range<Decoration>[] = [];
    const markers: DrawnMarker[] = [];
    const built: { from: number; to: number }[] = [];
    const { doc } = view.state;
    const { runs } = view.state.field(formatField);
    let next = 1;
    for (const visible of view.visibleRanges) {
      const last = doc.lineAt(visible.to).number;
      let n = Math.max(next, doc.lineAt(visible.from).number);
      built.push({
        from: doc.lineAt(visible.from).from,
        to: doc.lineAt(visible.to).to,
      });
      for (; n <= last; n += 1) {
        const line = doc.line(n);
        const marker = parseMarker(line.text);
        if (marker === null || marker.kind === 'number' || !wanted(line.from)) {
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
        marks.push(
          Decoration.mark({
            class: kind,
            ...(size === undefined
              ? {}
              : { attributes: { style: `font-size: ${size}px;` } }),
          }).range(from, to - 1),
        );
        atomic.push(Decoration.mark({}).range(from, to));
      }
      next = n;
    }
    return { marks, atomic, markers, built };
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
