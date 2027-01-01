// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// A text that names the app holds `{app}`, and `translate` fills it in.

import { beforeEach, describe, expect, it, vi } from 'vitest';
import { translate, type I18nKey } from '.';
import { nameVariant } from '../state/nameVariant.svelte';
import { en } from './en';
import { ja } from './ja';
import { zhTW } from './zh-TW';

const mocks = vi.hoisted(() => ({
  stored: {} as Record<string, string>,
}));

vi.mock('../state/settings.svelte', () => ({
  settingsState: { resolvedLocale: 'en' },
}));
vi.mock('./localeRegistry.svelte', () => ({
  localeRegistry: { get: () => ({ strings: mocks.stored }) },
}));

const seeds = import.meta.glob<{ strings: Record<string, string> }>(
  '../../../src-tauri/resources/locales/*.json',
  { eager: true, import: 'default' },
);

const ALL: Record<string, Record<string, string>> = {
  en,
  ja,
  'zh-TW': zhTW,
};
for (const [path, seed] of Object.entries(seeds)) {
  ALL[path.slice(path.lastIndexOf('/') + 1, -'.json'.length)] = seed.strings;
}

const NAMING_KEYS: I18nKey[] = [
  'skipped.windowHint',
  'settings.general.snapshotMoveBody',
  'acknowledgements.intro',
];

beforeEach(() => {
  mocks.stored = {};
  nameVariant.name = 'Memo&Pin';
});

describe('translate', () => {
  it('fills the app name without params', () => {
    expect(translate('skipped.windowHint', undefined)).toBe(
      en['skipped.windowHint'].replace('{app}', 'Memo&Pin'),
    );
  });

  it('fills the app name beside the params', () => {
    mocks.stored = { 'settings.general.snapshotMoveBody': '{count} in {app}' };
    expect(translate('settings.general.snapshotMoveBody', { count: 3 })).toBe(
      '3 in Memo&Pin',
    );
  });

  it('lets the caller give the app name', () => {
    mocks.stored = { 'acknowledgements.intro': 'About {app}' };
    expect(
      translate('acknowledgements.intro', { app: 'Memo&Pin (Note&Pad)' }),
    ).toBe('About Memo&Pin (Note&Pad)');
  });
});

describe('texts that name the app', () => {
  it('are checked in every language', () => {
    expect(Object.keys(ALL).length).toBe(15);
  });

  it('hold the variable and no written-out name', () => {
    for (const [locale, strings] of Object.entries(ALL)) {
      for (const key of NAMING_KEYS) {
        expect(strings[key]?.split('{app}').length, `${locale} ${key}`).toBe(2);
      }
      for (const [key, text] of Object.entries(strings)) {
        expect(text.includes('Note&Pad'), `${locale} ${key}`).toBe(false);
      }
    }
  });
});
