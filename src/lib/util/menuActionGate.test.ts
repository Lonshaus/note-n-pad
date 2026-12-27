// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import { describe, expect, it } from 'vitest';
import { menuActionAllowed } from './menuActionGate';

describe('the menu actions of a tab on its way', () => {
  it('refuses the ones that change the tab', () => {
    for (const action of [
      'save',
      'save-as',
      'set-encoding:Big5',
      'set-line-ending:CRLF',
      'set-language:JavaScript',
      'set-language:',
      'undo',
      'redo',
      'cut',
      'paste',
    ]) {
      expect(
        menuActionAllowed(action, { transferring: true, dialog: false }),
        action,
      ).toBe(false);
    }
  });

  it('allows the others', () => {
    for (const action of [
      'copy',
      'select-all',
      'find',
      'find-replace',
      'find-next',
      'find-prev',
      'new-tab',
      'open',
      'show-in-finder',
      'copy-path',
    ]) {
      expect(
        menuActionAllowed(action, { transferring: true, dialog: false }),
        action,
      ).toBe(true);
    }
  });

  it('allows everything while no tab is on its way', () => {
    for (const action of ['save', 'paste', 'set-encoding:Big5', 'undo']) {
      expect(
        menuActionAllowed(action, { transferring: false, dialog: false }),
        action,
      ).toBe(true);
    }
  });
});

describe('the menu actions of a window with a dialog over it', () => {
  const dialog = { transferring: false, dialog: true };

  it('refuses the ones that change the document or take the focus there', () => {
    for (const action of [
      'save',
      'save-as',
      'set-encoding:Big5',
      'set-line-ending:CRLF',
      'set-language:JavaScript',
      'set-language:',
      'undo',
      'redo',
      'cut',
      'paste',
      'select-all',
      'find',
      'find-replace',
      'find-next',
      'find-prev',
      'goto-line',
    ]) {
      expect(menuActionAllowed(action, dialog), action).toBe(false);
    }
  });

  it('allows the others', () => {
    for (const action of [
      'copy',
      'copy-path',
      'show-in-finder',
      'open',
      'new-tab',
    ]) {
      expect(menuActionAllowed(action, dialog), action).toBe(true);
    }
  });

  it('keeps the transferring rule when both hold', () => {
    const both = { transferring: true, dialog: true };
    expect(menuActionAllowed('save', both)).toBe(false);
    expect(menuActionAllowed('copy', both)).toBe(true);
  });

  it('allows everything while neither holds', () => {
    const none = { transferring: false, dialog: false };
    for (const action of ['save', 'select-all', 'find', 'goto-line']) {
      expect(menuActionAllowed(action, none), action).toBe(true);
    }
  });

  it('lets select-all and the find actions run while a tab is on its way', () => {
    const away = { transferring: true, dialog: false };
    for (const action of ['select-all', 'find', 'goto-line']) {
      expect(menuActionAllowed(action, away), action).toBe(true);
    }
  });
});
