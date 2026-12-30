// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import { readFileSync } from 'node:fs';
import { describe, expect, it } from 'vitest';
import { LIST_MAX_HEIGHT, placeList, placeTool, placeToolIn } from './place';
import {
  afterAction,
  focusAfter,
  holdsFocus,
  holdsPress,
  inSight,
  passesFocusOn,
  returnsFocus,
  toolShows,
  type ToolConditions,
} from './toolState';

describe('toolShows', () => {
  const shows: ToolConditions = {
    full: true,
    selected: true,
    mouseDown: false,
    composing: false,
    locked: false,
    dialog: false,
    dismissed: false,
    inSight: true,
  };

  it('shows for a selection in the full version', () => {
    expect(toolShows(shows)).toBe(true);
  });

  it('is hidden by each condition on its own', () => {
    for (const change of [
      { full: false },
      { selected: false },
      { mouseDown: true },
      { composing: true },
      { locked: true },
      { dialog: true },
      { dismissed: true },
      { inSight: false },
    ]) {
      expect(toolShows({ ...shows, ...change }), JSON.stringify(change)).toBe(
        false,
      );
    }
  });
});

describe('placeTool', () => {
  // The smallest note, below its top strip.
  const area = { width: 280, height: 132 };
  const row = { width: 220, height: 30 };
  const caret = (left: number, top: number) => ({
    left,
    top,
    bottom: top + 16,
  });
  const inside = (
    place: { left: number; top: number },
    size: { width: number; height: number },
  ): void => {
    expect(place.left).toBeGreaterThanOrEqual(0);
    expect(place.left + size.width).toBeLessThanOrEqual(area.width);
    expect(place.top).toBeGreaterThanOrEqual(0);
    expect(place.top + size.height).toBeLessThanOrEqual(area.height);
  };

  it('goes above the caret line when it fits', () => {
    const place = placeTool(caret(140, 80), row, area);
    expect(place).toEqual({ left: 30, top: 46 });
    // Above, even with more room below.
    expect(placeTool(caret(140, 40), row, area).top).toBe(6);
  });

  it('goes below when there is no room above', () => {
    expect(placeTool(caret(140, 10), row, area).top).toBe(30);
  });

  it('takes the roomier side, moved inside, when it fits neither', () => {
    const tall = { width: 180, height: 100 };
    const high = placeTool(caret(140, 40), tall, area);
    expect(high.top).toBe(32);
    const low = placeTool(caret(140, 76), tall, area);
    expect(low.top).toBe(0);
    inside(high, tall);
    inside(low, tall);
  });

  it('stays inside near each edge', () => {
    for (const [left, top] of [
      [0, 0],
      [279, 0],
      [0, 116],
      [279, 116],
    ] as const) {
      inside(placeTool(caret(left, top), row, area), row);
    }
  });
});

describe('placeToolIn', () => {
  // The smallest note, and a panel of 40 px below or above its text.
  const area = { left: 0, top: 0, width: 280, height: 132 };
  const panelBelow = { left: 0, top: 0, width: 280, height: 92 };
  const panelAbove = { left: 0, top: 40, width: 280, height: 92 };
  const row = { width: 278, height: 30 };
  const caret = (top: number) => ({ left: 140, top, bottom: top + 16 });

  it('is placeTool where nothing takes part of the area', () => {
    for (let top = 0; top <= 116; top += 4) {
      expect(placeToolIn(caret(top), row, area)).toEqual(
        placeTool(caret(top), row, area),
      );
    }
  });

  it('keeps the row in the text, off a panel', () => {
    for (const box of [panelBelow, panelAbove]) {
      for (let top = box.top; top <= box.top + box.height - 16; top += 2) {
        const at = placeToolIn(caret(top), row, box);
        expect(at.top, String(top)).toBeGreaterThanOrEqual(box.top);
        expect(at.top + row.height, String(top)).toBeLessThanOrEqual(
          box.top + box.height,
        );
      }
    }
    // Below the line there is room in the area, but the panel has it.
    expect(placeToolIn(caret(30), row, panelBelow).top).toBe(50);
    expect(placeToolIn(caret(10), row, panelBelow).top).toBe(30);
    // Above the line there is room in the area, but the panel has it.
    expect(placeToolIn(caret(50), row, panelAbove).top).toBe(70);
    expect(placeToolIn(caret(90), row, panelAbove).top).toBe(56);
  });

  it('counts from the left of the part', () => {
    const box = { left: 20, top: 0, width: 300, height: 92 };
    expect(placeToolIn(caret(40), row, box).left).toBe(20);
  });
});

describe('placeList', () => {
  const small = { width: 280, height: 132 };
  const HEIGHT = 30;
  /** The list's top and bottom at its greatest height. */
  const span = (
    top: number,
    list: { side: string; maxHeight: number },
  ): [number, number] =>
    list.side === 'below'
      ? [top + HEIGHT + 2, top + HEIGHT + 2 + list.maxHeight]
      : [top - 2 - list.maxHeight, top - 2];
  const inside = (
    top: number,
    buttonLeft: number,
    width: number,
    area: { width: number; height: number },
  ) => {
    const list = placeList({ top, height: HEIGHT }, buttonLeft, width, area);
    const note = `${area.height} ${top} ${buttonLeft}`;
    const [from, to] = span(top, list);
    expect(from, note).toBeGreaterThanOrEqual(0);
    expect(to, note).toBeLessThanOrEqual(area.height);
    expect(from >= top + HEIGHT || to <= top, note).toBe(true);
    expect(list.left, note).toBeGreaterThanOrEqual(0);
    expect(list.left + width, note).toBeLessThanOrEqual(area.width);
    expect(list.maxHeight, note).toBeLessThanOrEqual(LIST_MAX_HEIGHT);
    return list;
  };

  it('takes the roomier side of the smallest note, at every row top', () => {
    for (let top = 0; top <= small.height - HEIGHT; top += 1) {
      const list = inside(top, 100, 186, small);
      // 100 - top below and top - 2 above; below when they are equal.
      expect(list.side, String(top)).toBe(top <= 51 ? 'below' : 'above');
      expect(list.maxHeight).toBe(Math.max(100 - top, top - 2));
      expect(list.maxHeight).toBeGreaterThanOrEqual(49);
    }
  });

  it('goes below where it has its full height, else above where it has', () => {
    for (const [height, top, side, maxHeight] of [
      [600, 50, 'below', 220],
      [600, 500, 'above', 220],
      // Both have it, or only below, though above is the larger.
      [600, 300, 'below', 220],
      [500, 248, 'below', 220],
      // Only above has it.
      [500, 249, 'above', 220],
      // Neither has it.
      [400, 180, 'below', 188],
      [400, 200, 'above', 198],
    ] as const) {
      const list = inside(top, 10, 62, { width: 600, height });
      expect([list.side, list.maxHeight], `${height} ${top}`).toEqual([
        side,
        maxHeight,
      ]);
    }
  });

  it('is under its button, moved inside at the edges', () => {
    expect(inside(0, 40, 186, small).left).toBe(40);
    expect(inside(0, 250, 186, small).left).toBe(94);
    expect(inside(0, 250, 62, small).left).toBe(218);
    expect(placeList({ top: 0, height: HEIGHT }, -5, 62, small).left).toBe(0);
  });
});

describe('the open list', () => {
  it('closes for its own button and changes for the other', () => {
    for (const [open, button, next] of [
      [null, 'font', 'font'],
      [null, 'size', 'size'],
      ['font', 'font', null],
      ['size', 'size', null],
      ['font', 'size', 'size'],
      ['size', 'font', 'font'],
    ] as const) {
      expect(afterAction(open, button), `${open} ${button}`).toEqual({
        open: next,
        dismisses: false,
      });
    }
  });

  it('closes for a choice, a command and the toolbar going', () => {
    for (const action of ['choice', 'command', 'hide'] as const) {
      for (const open of ['font', 'size', null] as const) {
        expect(afterAction(open, action), `${open} ${action}`).toEqual({
          open: null,
          dismisses: false,
        });
      }
    }
  });

  it('takes the first Escape, and the next puts the toolbar away', () => {
    for (const open of ['font', 'size'] as const) {
      const first = afterAction(open, 'escape');
      expect(first).toEqual({ open: null, dismisses: false });
      expect(afterAction(first.open, 'escape')).toEqual({
        open: null,
        dismisses: true,
      });
    }
  });
});

describe('the focus after a list', () => {
  const element = (tagName: string) => ({ tagName }) as Element;
  const inner = element('BUTTON');
  const tool = element('DIV');
  const root = {
    contains: (node: unknown) => node === tool || node === inner,
  };

  it('goes back to the editor from the toolbar or from nowhere', () => {
    for (const active of [tool, inner, element('BODY'), null]) {
      expect(returnsFocus(active, root)).toBe(true);
    }
  });

  it('stays in a field or on a button elsewhere', () => {
    for (const tag of ['INPUT', 'BUTTON', 'DIV']) {
      expect(returnsFocus(element(tag), root), tag).toBe(false);
    }
    expect(returnsFocus(element('BUTTON'), undefined)).toBe(false);
  });
});

describe('a focus that arrives in the toolbar', () => {
  it('goes on to the editor, except from a button', () => {
    for (const tagName of ['DIV', 'SPAN', 'svg']) {
      expect(passesFocusOn({ tagName }), tagName).toBe(true);
    }
    expect(passesFocusOn({ tagName: 'BUTTON' })).toBe(false);
  });
});

describe('the focus as the toolbar goes by itself', () => {
  const element = (tagName: string) => ({ tagName }) as Element;
  const inner = element('BUTTON');
  const tool = element('DIV');
  const root = {
    contains: (node: unknown) => node === tool || node === inner,
  };

  it('has to move when it is on the toolbar or inside it', () => {
    expect(holdsFocus(tool, root, true)).toBe(true);
    expect(holdsFocus(inner, root, true)).toBe(true);
  });

  it('is left where it is anywhere else, the body included', () => {
    for (const tag of ['INPUT', 'BUTTON', 'DIV', 'BODY']) {
      expect(holdsFocus(element(tag), root, true), tag).toBe(false);
    }
    expect(holdsFocus(null, root, true)).toBe(false);
    expect(holdsFocus(tool, undefined, true)).toBe(false);
  });

  it('is not asked for in a window without the focus', () => {
    expect(holdsFocus(tool, root, false)).toBe(false);
    expect(holdsFocus(inner, root, false)).toBe(false);
  });
});

describe('a press on the toolbar', () => {
  const on = (...classes: string[]) => ({
    classList: { contains: (name: string) => classes.includes(name) },
  });

  it('is held back everywhere but on the scrollbar of an open list', () => {
    expect(holdsPress(on('format-tool'))).toBe(true);
    expect(holdsPress(on('list-box', 'fonts'))).toBe(true);
    expect(holdsPress(on('item'))).toBe(true);
    expect(holdsPress(on('list'))).toBe(false);
  });

  it('is what the toolbar asks for the whole of itself', () => {
    const source = readFileSync('src/lib/sticky/FormatTool.svelte', 'utf8');
    expect(source).toMatch(
      /onmousedown=\{\(e\) => \{\s*if \(holdsPress\(e\.target as Element\)\) \{\s*e\.preventDefault\(\);/,
    );
  });
});

describe('the focus after a command or a choice', () => {
  it('goes to the editor unless the toolbar had it', () => {
    expect(focusAfter('command', false)).toBe('editor');
    expect(focusAfter('choice', false)).toBe('editor');
  });

  it('stays on the button, or goes back to the one of the list', () => {
    expect(focusAfter('command', true)).toBe('stay');
    expect(focusAfter('choice', true)).toBe('listButton');
  });
});

describe('a caret in sight', () => {
  const scroller = { top: 100, bottom: 200 };

  it('is one with any of it in the part that shows', () => {
    for (const [top, bottom, expected] of [
      [60, 100, false],
      [200, 216, false],
      [90, 106, true],
      [190, 206, true],
      [120, 136, true],
    ] as const) {
      expect(inSight({ top, bottom }, scroller), `${top}`).toBe(expected);
    }
    expect(inSight(null, scroller)).toBe(false);
  });
});
