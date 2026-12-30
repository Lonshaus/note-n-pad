// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest';
import {
  focusTopmostModal,
  isModalOpen,
  whenNoModal,
} from '../ConfirmModal.svelte';
import { keepingScroll, takeUnheldFocus, windowFocused } from './editorTurn';

vi.mock('../ConfirmModal.svelte', () => ({
  focusTopmostModal: vi.fn(),
  isModalOpen: vi.fn(),
  whenNoModal: vi.fn(),
}));

const element = (tagName: string): Element =>
  ({
    tagName,
    isContentEditable: false,
    getAttribute: () => null,
  }) as unknown as Element;
const page = { focused: true, active: null as Element | null };
/** An editor scrolled away from its selection, which it goes to on focus. */
function editor() {
  const scrollDOM = { scrollTop: 40, scrollLeft: 7 };
  const focus = vi.fn(() => {
    scrollDOM.scrollTop = 0;
    scrollDOM.scrollLeft = 0;
  });
  return { scrollDOM, focus };
}
function dialog(open: boolean): void {
  vi.mocked(isModalOpen).mockReturnValue(open);
  vi.mocked(focusTopmostModal).mockReturnValue(open);
}
/** Closes the dialog, which runs what waited for that. */
function closeDialog(): void {
  dialog(false);
  for (const [run] of vi.mocked(whenNoModal).mock.calls) {
    run();
  }
}

beforeEach(() => {
  page.focused = true;
  page.active = element('BODY');
  vi.stubGlobal('document', {
    hasFocus: () => page.focused,
    get activeElement() {
      return page.active;
    },
  });
  vi.mocked(whenNoModal).mockReset();
  dialog(false);
});
afterEach(() => {
  vi.unstubAllGlobals();
});

describe('a focus that keeps the scroll position', () => {
  it('leaves both positions as they were', () => {
    const view = editor();
    keepingScroll(view.scrollDOM, view.focus);
    expect(view.focus).toHaveBeenCalledTimes(1);
    expect(view.scrollDOM).toEqual({ scrollTop: 40, scrollLeft: 7 });
  });
});

describe('the focus after a dialog', () => {
  it('goes to the editor from the body and from nowhere', () => {
    for (const active of [element('BODY'), null]) {
      page.active = active;
      const view = editor();
      takeUnheldFocus(view);
      expect(view.focus).toHaveBeenCalledTimes(1);
      expect(view.scrollDOM).toEqual({ scrollTop: 40, scrollLeft: 7 });
    }
  });

  it('is left with a field or a button', () => {
    for (const tag of ['INPUT', 'BUTTON']) {
      page.active = element(tag);
      const view = editor();
      takeUnheldFocus(view);
      expect(view.focus, tag).not.toHaveBeenCalled();
    }
  });

  it('is not taken in a window without the focus', () => {
    page.focused = false;
    const view = editor();
    takeUnheldFocus(view);
    expect(view.focus).not.toHaveBeenCalled();
  });
});

describe('the window getting the focus', () => {
  it('gives it to the editor, the note where it was', () => {
    const view = editor();
    windowFocused(view, false);
    expect(view.focus).toHaveBeenCalledTimes(1);
    expect(view.scrollDOM).toEqual({ scrollTop: 40, scrollLeft: 7 });
    expect(whenNoModal).not.toHaveBeenCalled();
  });
  // The window passes only whether its own close dialog is up.
  for (const modalOpen of [true, false]) {
    it(`looks again after a dialog, passed ${modalOpen}`, () => {
      dialog(true);
      page.active = element('BUTTON');
      const view = editor();
      windowFocused(view, modalOpen);
      expect(view.focus).not.toHaveBeenCalled();
      expect(whenNoModal).toHaveBeenCalledTimes(1);
      page.active = element('BODY');
      closeDialog();
      expect(view.focus).toHaveBeenCalledTimes(1);
      expect(view.scrollDOM).toEqual({ scrollTop: 40, scrollLeft: 7 });
    });
  }

  it('takes nothing after a dialog from what has the focus by then', () => {
    dialog(true);
    const view = editor();
    windowFocused(view, true);
    page.active = element('BUTTON');
    closeDialog();
    expect(view.focus).not.toHaveBeenCalled();
  });
});
