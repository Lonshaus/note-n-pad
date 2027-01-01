// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import { describe, it, expect } from 'vitest';
import type { KeyLike } from './replayKeys';
import type { FieldLike } from './menuBar';
import { overlayKeyAction, strayHistoryKey } from './overlayKeys';

function key(k: string, mods: Partial<KeyLike> = {}): KeyLike {
  return {
    key: k,
    keyCode: k.length === 1 ? k.toUpperCase().charCodeAt(0) : 0,
    ctrlKey: false,
    shiftKey: false,
    altKey: false,
    metaKey: false,
    ...mods,
  };
}

describe('overlayKeyAction undo and redo', () => {
  it('undoes on Cmd+Z (macOS) and Ctrl+Z (Windows)', () => {
    expect(overlayKeyAction(key('z', { metaKey: true }), 'macos')).toBe('undo');
    expect(overlayKeyAction(key('z', { ctrlKey: true }), 'windows')).toBe(
      'undo',
    );
  });

  it('redoes on Shift+Cmd+Z and on Ctrl+Shift+Z', () => {
    expect(
      overlayKeyAction(key('Z', { metaKey: true, shiftKey: true }), 'macos'),
    ).toBe('redo');
    expect(
      overlayKeyAction(key('Z', { ctrlKey: true, shiftKey: true }), 'windows'),
    ).toBe('redo');
  });

  it('redoes on Ctrl+Y on Windows and Linux', () => {
    expect(overlayKeyAction(key('y', { ctrlKey: true }), 'windows')).toBe(
      'redo',
    );
    expect(overlayKeyAction(key('y', { ctrlKey: true }), 'linux')).toBe('redo');
  });

  it('leaves Cmd+Y and Ctrl+Shift+Y alone', () => {
    expect(overlayKeyAction(key('y', { metaKey: true }), 'macos')).toBeNull();
    expect(
      overlayKeyAction(key('y', { ctrlKey: true, shiftKey: true }), 'windows'),
    ).toBeNull();
    expect(overlayKeyAction(key('y'), 'windows')).toBeNull();
    expect(overlayKeyAction(key('y', { ctrlKey: true }), 'macos')).toBeNull();
  });
});

describe('overlayKeyAction on other layouts and with Caps Lock', () => {
  const russian = (k: string, code: number, mods: Partial<KeyLike> = {}) =>
    key(k, { keyCode: code, ...mods });

  it('reads undo, redo and select all by the key code', () => {
    const ctrl = { ctrlKey: true };
    expect(overlayKeyAction(russian('я', 90, ctrl), 'windows')).toBe('undo');
    expect(
      overlayKeyAction(russian('я', 90, { ...ctrl, shiftKey: true }), 'linux'),
    ).toBe('redo');
    expect(overlayKeyAction(russian('н', 89, ctrl), 'windows')).toBe('redo');
    expect(overlayKeyAction(russian('ф', 65, ctrl), 'linux')).toBe(
      'select-all',
    );
    expect(overlayKeyAction(russian('ф', 65, { metaKey: true }), 'macos')).toBe(
      'select-all',
    );
  });

  it('reads them with Caps Lock, with and without Shift', () => {
    const ctrl = { ctrlKey: true };
    expect(overlayKeyAction(russian('Я', 90, ctrl), 'windows')).toBe('undo');
    expect(
      overlayKeyAction(
        russian('я', 90, { ...ctrl, shiftKey: true }),
        'windows',
      ),
    ).toBe('redo');
    expect(overlayKeyAction(russian('Ф', 65, ctrl), 'linux')).toBe(
      'select-all',
    );
    expect(
      overlayKeyAction(russian('ф', 65, { ...ctrl, shiftKey: true }), 'linux'),
    ).toBeNull();
  });

  it('reads Shift from the event, not from the case of the letter', () => {
    const ctrl = { ctrlKey: true };
    expect(overlayKeyAction(key('Z', ctrl), 'windows')).toBe('undo');
    expect(
      overlayKeyAction(key('z', { ...ctrl, shiftKey: true }), 'windows'),
    ).toBe('redo');
    expect(
      overlayKeyAction(key('Z', { ...ctrl, shiftKey: true }), 'windows'),
    ).toBe('redo');
    expect(overlayKeyAction(key('A', ctrl), 'windows')).toBe('select-all');
    expect(
      overlayKeyAction(key('a', { ...ctrl, shiftKey: true }), 'windows'),
    ).toBeNull();
  });

  it('is none of them with Alt or both Ctrl and Meta', () => {
    expect(
      overlayKeyAction(key('z', { ctrlKey: true, altKey: true }), 'linux'),
    ).toBeNull();
    expect(
      overlayKeyAction(key('z', { metaKey: true, altKey: true }), 'macos'),
    ).toBeNull();
    expect(
      overlayKeyAction(key('z', { ctrlKey: true, metaKey: true }), 'linux'),
    ).toBeNull();
  });
});

describe('overlayKeyAction select all', () => {
  it('selects all on Cmd+A (macOS) and Ctrl+A (Windows)', () => {
    expect(overlayKeyAction(key('a', { metaKey: true }), 'macos')).toBe(
      'select-all',
    );
    expect(overlayKeyAction(key('A', { ctrlKey: true }), 'windows')).toBe(
      'select-all',
    );
  });

  it('ignores the other platform modifier and extra modifiers', () => {
    expect(overlayKeyAction(key('a', { ctrlKey: true }), 'macos')).toBeNull();
    expect(overlayKeyAction(key('a', { metaKey: true }), 'windows')).toBeNull();
    expect(
      overlayKeyAction(key('a', { ctrlKey: true, shiftKey: true }), 'windows'),
    ).toBeNull();
    expect(
      overlayKeyAction(key('a', { ctrlKey: true, altKey: true }), 'windows'),
    ).toBeNull();
    expect(overlayKeyAction(key('a'), 'windows')).toBeNull();
  });
});

describe('strayHistoryKey', () => {
  const el = (tagName: string, extra: Partial<FieldLike> = {}): FieldLike => ({
    tagName,
    closest: () => null,
    ...extra,
  });
  const button = el('BUTTON');
  const body = el('BODY');
  const input = el('INPUT', { type: 'text' });
  const content = el('DIV', {
    isContentEditable: true,
    closest: (selector: string) => (selector === '.cm-content' ? {} : null),
  });
  const undo = key('z', { ctrlKey: true });
  const redo = key('y', { ctrlKey: true });
  const redoShift = key('z', { ctrlKey: true, shiftKey: true });

  it('reads undo and redo on Windows with the focus outside a field', () => {
    for (const active of [button, body, null]) {
      expect(strayHistoryKey(undo, 'windows', active)).toBe('undo');
      expect(strayHistoryKey(redo, 'windows', active)).toBe('redo');
      expect(strayHistoryKey(redoShift, 'windows', active)).toBe('redo');
    }
  });

  it('leaves a text field and the editor content to their own history', () => {
    expect(strayHistoryKey(undo, 'windows', input)).toBeNull();
    expect(strayHistoryKey(undo, 'windows', content)).toBeNull();
  });

  it('reads no other key', () => {
    expect(
      strayHistoryKey(key('a', { ctrlKey: true }), 'windows', button),
    ).toBeNull();
  });

  it('reads nothing on macOS and Linux, where the menu delivers these', () => {
    expect(
      strayHistoryKey(key('z', { metaKey: true }), 'macos', button),
    ).toBeNull();
    expect(strayHistoryKey(undo, 'linux', button)).toBeNull();
    expect(strayHistoryKey(redo, 'linux', button)).toBeNull();
  });
});
