// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import { describe, expect, it, vi } from 'vitest';
import { escapeTool, watchTool, type EscapeParts } from './toolEvents';
import type { ToolList } from './toolState';
/** A target that tells what listens to it, and whether it captures. */
class Target extends EventTarget {
  added: [string, unknown][] = [];
  override addEventListener(
    ...[type, listener, options]: Parameters<EventTarget['addEventListener']>
  ): void {
    this.added.push([type, options]);
    super.addEventListener(type, listener, options);
  }
}
function watched(escapes = false) {
  const document = new Target();
  const window = new Target();
  const scroller = new Target();
  const at = {
    place: 'outside' as 'outside' | 'tool' | 'editor',
    /** Whether an event's target is in the editor's text. */
    content: true,
  };
  const asked: (EventTarget | null)[] = [];
  /** What `refresh` saw of `dismissed`. */
  const seen: boolean[] = [];
  /** A button of the toolbar, and what has the focus. */
  const button = new EventTarget();
  const held = { focused: null as EventTarget | null };
  const actions = {
    schedule: vi.fn(),
    giveBackFocus: vi.fn(),
    clipboard: vi.fn((_event: ClipboardEvent) => {}),
    refresh: vi.fn(() => {
      seen.push(tool.state().dismissed);
    }),
    escape: vi.fn((_event: KeyboardEvent) => escapes),
  };
  const tool = watchTool(
    {
      document,
      window,
      scroller,
      inTool: (target) => {
        asked.push(target);
        return target === button || (target !== null && at.place === 'tool');
      },
      inEditor: () => at.place === 'editor',
      inContent: () => at.content,
      focused: () => held.focused,
    },
    actions,
  );
  const send = (target: Target, type: string, more: object = {}): Event => {
    const event = Object.assign(new Event(type, { cancelable: true }), more);
    target.dispatchEvent(event);
    return event;
  };
  const press = (place: typeof at.place, button = 0): void => {
    at.place = place;
    send(document, 'pointerdown', { button });
  };
  return {
    document,
    window,
    scroller,
    tool,
    actions,
    at,
    button,
    held,
    asked,
    seen,
    send,
    press,
  };
}
/** Every event but a press and a key, and where it comes from. */
const QUIET = [
  ['document', 'pointerup'],
  ['document', 'pointercancel'],
  ['document', 'dragend'],
  ['document', 'compositionstart'],
  ['document', 'compositionend'],
  ['document', 'focusin'],
  ['document', 'focusout'],
  ['scroller', 'scroll'],
  ['window', 'blur'],
] as const;

describe('what the toolbar listens to', () => {
  it("is heard ahead of the page, the window's blur apart", () => {
    const made = watched();
    expect(made.document.added).toEqual(
      [
        'pointerdown',
        'keydown',
        'paste',
        'copy',
        'cut',
        'pointerup',
        'pointercancel',
        'dragend',
        'compositionstart',
        'compositionend',
        'focusin',
        'focusout',
      ].map((type) => [type, { capture: true }]),
    );
    expect(made.scroller.added).toEqual([['scroll', { capture: true }]]);
    expect(made.window.added).toEqual([['blur', { capture: false }]]);
  });

  it('takes no notice of a press on itself', () => {
    const made = watched();
    made.press('tool');
    expect(made.asked).toEqual([made.document]);
    expect(made.tool.state()).toEqual({ mouseDown: false, dismissed: false });
    expect(made.actions.schedule).not.toHaveBeenCalled();
  });

  it('is put away by a press outside, and waits out one in the editor', () => {
    for (const [place, button, mouseDown] of [
      ['outside', 0, false],
      ['editor', 0, true],
      ['editor', 2, false],
    ] as const) {
      const made = watched();
      made.press(place, button);
      expect(made.tool.state(), `${place} ${button}`).toEqual({
        mouseDown,
        dismissed: true,
      });
    }
  });

  it('knows the button is up after each way of ending a press', () => {
    for (const type of ['pointerup', 'pointercancel', 'dragend']) {
      const made = watched();
      made.press('editor');
      made.send(made.document, type);
      expect(made.tool.state().mouseDown, type).toBe(false);
    }
  });

  it('is put away as the window loses the focus', () => {
    const made = watched();
    made.press('editor');
    made.tool.selectionChanged();
    made.send(made.window, 'blur');
    expect(made.tool.state()).toEqual({ mouseDown: false, dismissed: true });
  });

  it('comes back for a new selection, with nothing scheduled by that', () => {
    const made = watched();
    made.press('outside');
    made.actions.schedule.mockClear();
    made.tool.selectionChanged();
    expect(made.tool.state().dismissed).toBe(false);
    expect(made.actions.schedule).not.toHaveBeenCalled();
  });

  it('looks again after each of its events', () => {
    const made = watched();
    made.press('outside');
    expect(made.actions.schedule).toHaveBeenCalledTimes(1);
    for (const [target, type] of QUIET) {
      made.actions.schedule.mockClear();
      made.send(made[target], type);
      expect(made.actions.schedule, type).toHaveBeenCalledTimes(1);
    }
  });

  it('is put away before it looks again, for a key that says so', () => {
    const made = watched(true);
    const event = made.send(made.document, 'keydown');
    expect(made.actions.escape).toHaveBeenCalledWith(event);
    expect(made.seen).toEqual([true]);
  });

  it('stays for a key that does not', () => {
    const made = watched();
    made.send(made.document, 'keydown');
    expect(made.actions.escape).toHaveBeenCalledTimes(1);
    expect(made.tool.state().dismissed).toBe(false);
    expect(made.actions.refresh).not.toHaveBeenCalled();
  });

  const CLIPBOARD = ['paste', 'copy', 'cut'];
  const stopped = (event: Event): boolean[] => [
    event.defaultPrevented,
    event.cancelBubble,
  ];

  it('lets by what the editor hears, its focus given but for a copy', () => {
    for (const type of CLIPBOARD) {
      const made = watched();
      made.held.focused = made.button;
      const event = made.send(made.document, type);
      expect(made.actions.giveBackFocus, type).toHaveBeenCalledTimes(
        type === 'copy' ? 0 : 1,
      );
      expect(made.actions.clipboard, type).not.toHaveBeenCalled();
      expect(stopped(event), type).toEqual([false, false]);
    }
  });

  it('hands what is sent to a button on to the editor, once', () => {
    for (const type of CLIPBOARD) {
      const made = watched();
      made.held.focused = made.button;
      made.at.content = false;
      const event = made.send(made.document, type);
      expect(made.actions.clipboard, type).toHaveBeenCalledTimes(1);
      expect(made.actions.clipboard).toHaveBeenCalledWith(event);
      // The browser is not to do anything of its own.
      expect(stopped(event), type).toEqual([true, true]);
      expect(made.actions.giveBackFocus, type).toHaveBeenCalledTimes(
        type === 'copy' ? 0 : 1,
      );
    }
  });

  it('has the focus given before the paste is handed on', () => {
    const made = watched();
    made.held.focused = made.button;
    made.at.content = false;
    made.send(made.document, 'paste');
    expect(made.actions.giveBackFocus.mock.invocationCallOrder[0]).toBeLessThan(
      made.actions.clipboard.mock.invocationCallOrder[0]!,
    );
  });

  it('has the focus given as soon as the cut is handed on', () => {
    const made = watched();
    made.held.focused = made.button;
    made.at.content = false;
    made.send(made.document, 'cut');
    expect(made.actions.clipboard.mock.invocationCallOrder[0]).toBeLessThan(
      made.actions.giveBackFocus.mock.invocationCallOrder[0]!,
    );
  });

  it('leaves the clipboard alone while the toolbar has no focus', () => {
    for (const type of CLIPBOARD) {
      for (const focused of [null, new EventTarget()]) {
        for (const content of [true, false]) {
          const made = watched();
          made.held.focused = focused;
          made.at.content = content;
          const event = made.send(made.document, type);
          expect(made.actions.giveBackFocus, type).not.toHaveBeenCalled();
          expect(made.actions.clipboard, type).not.toHaveBeenCalled();
          expect(stopped(event), type).toEqual([false, false]);
        }
      }
    }
  });

  it('hears nothing once stopped', () => {
    const made = watched(true);
    made.tool.stop();
    made.held.focused = made.button;
    made.at.content = false;
    for (const type of ['paste', 'copy', 'cut']) {
      made.send(made.document, type);
    }
    made.press('editor');
    made.send(made.document, 'keydown');
    for (const [target, type] of QUIET) {
      made.send(made[target], type);
    }
    expect(made.tool.state()).toEqual({ mouseDown: false, dismissed: false });
    for (const action of Object.values(made.actions)) {
      expect(action).not.toHaveBeenCalled();
    }
  });
});

describe('a key held from the toolbar', () => {
  /** A keydown at `place`; `repeat` for a key already held. */
  function down(
    made: ReturnType<typeof watched>,
    place: 'outside' | 'tool' | 'editor',
    repeat: boolean,
  ): Event {
    made.at.place = place;
    return made.send(made.document, 'keydown', { repeat });
  }
  const stopped = (event: Event): boolean[] => [
    event.defaultPrevented,
    event.cancelBubble,
  ];

  it('does nothing more once it arrives in the editor', () => {
    const made = watched(true);
    down(made, 'tool', false);
    made.actions.escape.mockClear();
    for (const repeat of [1, 2]) {
      const event = down(made, 'editor', true);
      expect(stopped(event), `${repeat}`).toEqual([true, true]);
    }
    expect(made.actions.escape).not.toHaveBeenCalled();
  });

  it('repeats as it did while it stays out of the editor', () => {
    const made = watched();
    down(made, 'tool', false);
    for (const place of ['tool', 'outside'] as const) {
      expect(stopped(down(made, place, true)), place).toEqual([false, false]);
    }
    expect(made.actions.escape).toHaveBeenCalledTimes(3);
  });

  it('is not one first pressed somewhere else', () => {
    for (const place of ['editor', 'outside'] as const) {
      const made = watched();
      down(made, place, false);
      expect(stopped(down(made, 'editor', true)), place).toEqual([
        false,
        false,
      ]);
    }
  });

  it('is forgotten at the next press of a key', () => {
    const made = watched();
    down(made, 'tool', false);
    expect(stopped(down(made, 'editor', false))).toEqual([false, false]);
    expect(stopped(down(made, 'editor', true))).toEqual([false, false]);
  });
});

describe('Escape on the toolbar', () => {
  function escape(
    open: ToolList | null,
    parts: Partial<EscapeParts> = {},
    key: object = {},
  ) {
    const log: string[] = [];
    const event = Object.assign(new Event('keydown', { cancelable: true }), {
      key: 'Escape',
      isComposing: false,
      ctrlKey: false,
      metaKey: false,
      altKey: false,
      shiftKey: false,
      ...key,
    }) as unknown as KeyboardEvent;
    for (const name of ['preventDefault', 'stopPropagation'] as const) {
      const real = event[name].bind(event);
      event[name] = () => {
        log.push(name);
        real();
      };
    }
    const dismisses = escapeTool(event, {
      shown: true,
      dialog: false,
      open,
      setOpen: (next) => log.push(`open ${next}`),
      giveBackFocus: () => log.push('focus'),
      ...parts,
    });
    return { dismisses, log, event };
  }
  const STEPS = ['preventDefault', 'stopPropagation', 'open null', 'focus'];

  it('closes an open list first and keeps the toolbar', () => {
    for (const open of ['font', 'size'] as const) {
      const made = escape(open);
      expect(made.log).toEqual(STEPS);
      expect(made.dismisses).toBe(false);
      expect(made.event.defaultPrevented).toBe(true);
    }
  });

  it('puts the toolbar away when no list is open', () => {
    const made = escape(null);
    expect(made.log).toEqual(STEPS);
    expect(made.dismisses).toBe(true);
    expect(made.event.defaultPrevented).toBe(true);
  });

  it('leaves the event alone when it is not for the toolbar', () => {
    for (const [name, made] of [
      ['no toolbar', escape('font', { shown: false })],
      ["a dialog's key", escape(null, { dialog: true })],
      ['another key', escape('font', {}, { key: 'a' })],
    ] as const) {
      expect(made.log, name).toEqual([]);
      expect(made.dismisses, name).toBe(false);
      expect(made.event.defaultPrevented, name).toBe(false);
    }
  });
});
