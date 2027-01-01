// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import { describe, expect, it } from 'vitest';
import { refusedBehindDialog, type GuardedEvent } from './dialogGuard';

function key(k: string, mods: Partial<GuardedEvent> = {}): GuardedEvent {
  return {
    type: 'keydown',
    key: k,
    keyCode: k.length === 1 ? k.toUpperCase().charCodeAt(0) : 0,
    ctrlKey: false,
    altKey: false,
    metaKey: false,
    shiftKey: false,
    ...mods,
  };
}

describe('refusedBehindDialog for keys', () => {
  it('refuses undo, redo and Select All on every platform', () => {
    expect(refusedBehindDialog(key('z', { metaKey: true }), 'macos')).toBe(
      true,
    );
    expect(
      refusedBehindDialog(key('z', { metaKey: true, shiftKey: true }), 'macos'),
    ).toBe(true);
    expect(refusedBehindDialog(key('a', { metaKey: true }), 'macos')).toBe(
      true,
    );
    for (const os of ['windows', 'linux']) {
      expect(refusedBehindDialog(key('z', { ctrlKey: true }), os), os).toBe(
        true,
      );
      expect(refusedBehindDialog(key('y', { ctrlKey: true }), os), os).toBe(
        true,
      );
      expect(refusedBehindDialog(key('a', { ctrlKey: true }), os), os).toBe(
        true,
      );
    }
  });

  it('refuses Select All on a layout whose a key types another letter', () => {
    expect(
      refusedBehindDialog(key('ф', { keyCode: 65, ctrlKey: true }), 'windows'),
    ).toBe(true);
  });

  it('leaves the dialog keys and other keys alone', () => {
    for (const e of [
      key('Escape'),
      key('Tab'),
      key('Enter'),
      key(' '),
      key('b'),
      key('s', { ctrlKey: true }),
      key('w', { ctrlKey: true }),
    ]) {
      expect(refusedBehindDialog(e, 'windows'), e.key).toBe(false);
    }
  });
});

describe('refusedBehindDialog for input and clipboard events', () => {
  const input = (inputType: string): GuardedEvent => ({
    type: 'beforeinput',
    inputType,
  });

  it('refuses the browser undo and redo', () => {
    expect(refusedBehindDialog(input('historyUndo'), 'linux')).toBe(true);
    expect(refusedBehindDialog(input('historyRedo'), 'linux')).toBe(true);
  });

  it('leaves the input that ends a composition alone', () => {
    for (const type of [
      'insertCompositionText',
      'insertFromComposition',
      'insertText',
      'deleteContentBackward',
    ]) {
      expect(refusedBehindDialog(input(type), 'linux'), type).toBe(false);
    }
  });

  it('refuses cut and paste but not copy', () => {
    expect(refusedBehindDialog({ type: 'cut' }, 'linux')).toBe(true);
    expect(refusedBehindDialog({ type: 'paste' }, 'linux')).toBe(true);
    expect(refusedBehindDialog({ type: 'copy' }, 'linux')).toBe(false);
  });
});
