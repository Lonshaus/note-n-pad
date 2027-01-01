// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import { describe, expect, it } from 'vitest';
import {
  editionStatus,
  featureRows,
  storeControls,
  storeMessage,
} from './editionFeatures';
import { en } from '../i18n/en';
import { ja } from '../i18n/ja';
import { zhTW } from '../i18n/zh-TW';

const seeds = import.meta.glob<{ strings: Record<string, string> }>(
  '../../../src-tauri/resources/locales/*.json',
  { eager: true, import: 'default' },
);

const labels = (os: string): string[] => featureRows(os).map((r) => r.label);

describe('featureRows', () => {
  it('lists what only the full version has first, then what both have', () => {
    const rows = featureRows('macos');
    const firstShared = rows.findIndex((r) => r.lite);
    expect(rows.slice(0, firstShared).every((r) => !r.lite)).toBe(true);
    expect(rows.slice(firstShared).every((r) => r.lite)).toBe(true);
    expect(rows.slice(0, firstShared).map((r) => r.label)).toEqual([
      'edition.row.largeFiles',
      'edition.row.syntax',
      'edition.row.treeViews',
      'edition.row.tableEdit',
      'edition.row.markdown',
      'edition.row.themes',
      'edition.row.languageFiles',
      'edition.row.workspace',
      'edition.row.stickyPinApp',
      'edition.row.stickyFormat',
    ]);
  });

  it('has no row under the old table key', () => {
    expect(labels('macos')).not.toContain('edition.row.table');
  });

  it('notes that files over 100 MB open in the ordinary editor', () => {
    const large = featureRows('windows').find(
      (r) => r.label === 'edition.row.largeFiles',
    );
    expect(large?.note).toBe('edition.row.largeFilesNote');
    expect(en['edition.row.largeFilesNote']).toContain('100 MB');
  });

  it('shows the Dock menu on macOS only', () => {
    expect(labels('macos')).toContain('edition.row.dockMenu');
    expect(labels('windows')).not.toContain('edition.row.dockMenu');
    expect(labels('linux')).not.toContain('edition.row.dockMenu');
  });

  it('shows the Jump List on Windows only', () => {
    expect(labels('windows')).toContain('edition.row.jumpList');
    expect(labels('macos')).not.toContain('edition.row.jumpList');
    expect(labels('linux')).not.toContain('edition.row.jumpList');
  });

  it('is otherwise the same on every platform, and never repeats a row', () => {
    const common = (os: string): string[] =>
      labels(os).filter(
        (l) => l !== 'edition.row.dockMenu' && l !== 'edition.row.jumpList',
      );
    expect(common('macos')).toEqual(common('windows'));
    expect(common('macos')).toEqual(common('linux'));
    for (const os of ['macos', 'windows', 'linux']) {
      expect(new Set(labels(os)).size).toBe(labels(os).length);
    }
  });

  it('keeps every shared feature of the Lite list and gives it no cross', () => {
    for (const label of [
      'edition.row.stickies',
      'edition.row.documents',
      'edition.row.tableView',
      'edition.row.interfaceMode',
      'edition.row.languageEdit',
      'edition.row.trayIcon',
      'edition.row.globalShortcuts',
    ]) {
      expect(featureRows('macos').find((r) => r.label === label)?.lite).toBe(
        true,
      );
    }
  });
});

describe('the sticky pin rows', () => {
  it('lists pin to app as a full-version feature, not the menu key', () => {
    const rows = featureRows('macos');
    const index = rows.findIndex((r) => r.label === 'edition.row.stickyPinApp');
    expect(rows[index]?.lite).toBe(false);
    expect(index).toBeLessThan(rows.findIndex((r) => r.lite));
    expect(labels('macos')).not.toContain('sticky.pin.toApp');
  });

  it('lists pin on top as a shared feature right after the basics', () => {
    const rows = featureRows('macos');
    const index = rows.findIndex((r) => r.label === 'edition.row.stickies');
    expect(rows[index + 1]?.label).toBe('edition.row.stickyPinTop');
    expect(rows[index + 1]?.lite).toBe(true);
  });

  it('has no separate paper colour row; the basics row covers it', () => {
    expect(labels('macos')).not.toContain('sticky.paperColor');
    expect(
      featureRows('macos').find((r) => r.label === 'edition.row.stickies')
        ?.note,
    ).toBe('edition.row.stickiesNote');
  });
});

describe('the strings the table uses', () => {
  const keys = [
    'edition.col.feature',
    'edition.col.lite',
    'edition.col.full',
    'edition.mark.yes',
    'edition.mark.no',
    'edition.status.free',
    'edition.status.full',
    'edition.store.buy',
    'edition.store.buyPrice',
    'edition.store.restore',
    'edition.store.retry',
    'edition.store.unreachable',
    'edition.store.pending',
    'edition.store.nothing',
    'edition.store.failed',
    ...new Set(
      ['macos', 'windows', 'linux'].flatMap((os) =>
        featureRows(os).flatMap((r) => [
          r.label,
          ...(r.note === undefined ? [] : [r.note]),
        ]),
      ),
    ),
  ];

  it('are in all 15 locales, none empty', () => {
    const dictionaries: [string, Record<string, string>][] = [
      ['zh-TW', zhTW],
      ['ja', ja],
      ['en', en],
      ...Object.entries(seeds).map(
        ([path, seed]): [string, Record<string, string>] => [
          path,
          seed.strings,
        ],
      ),
    ];
    expect(dictionaries).toHaveLength(15);
    for (const [id, strings] of dictionaries) {
      for (const key of keys) {
        expect(strings[key], `${id} ${key}`).toBeTruthy();
      }
    }
  });

  it('keep the format names as they are', () => {
    for (const strings of [zhTW, ja, en]) {
      expect(strings['edition.row.treeViews']).toContain('JSON');
      expect(strings['edition.row.treeViews']).toContain('XML');
      expect(strings['edition.row.markdown']).toContain('Markdown');
      expect(strings['edition.row.tableView']).toContain('CSV / TSV');
      expect(strings['edition.row.tableEdit']).toContain('CSV / TSV');
    }
    for (const seed of Object.values(seeds)) {
      expect(seed.strings['edition.row.tableView']).toContain('CSV / TSV');
      expect(seed.strings['edition.row.tableEdit']).toContain('CSV / TSV');
      expect(seed.strings['edition.row.markdown']).toContain('Markdown');
    }
  });

  it('name the two editions as decided', () => {
    expect(zhTW['edition.col.lite']).toBe('免費版');
    expect(zhTW['edition.col.full']).toBe('完整版');
    expect(zhTW['edition.status.free']).toBe('目前版本：免費版');
    expect(zhTW['edition.status.full']).toBe('目前版本：完整版');
    expect(en['edition.col.lite']).toBe('Free version');
    expect(en['edition.col.full']).toBe('Full version');
    expect(en['edition.status.free']).toBe('Current version: Free');
    expect(en['edition.status.full']).toBe('Current version: Full');
    expect(ja['edition.col.lite']).toBe('無料版');
    expect(ja['edition.col.full']).toBe('完全版');
    expect(ja['edition.status.free']).toBe('現在のバージョン：無料版');
    expect(ja['edition.status.full']).toBe('現在のバージョン：完全版');
  });

  it('keep the price placeholder in every locale', () => {
    for (const strings of [
      zhTW,
      ja,
      en,
      ...Object.values(seeds).map((s) => s.strings),
    ]) {
      expect(strings['edition.store.buyPrice']).toContain('{price}');
    }
  });
});

describe('editionStatus', () => {
  it('names the free version when lite and the full version otherwise', () => {
    expect(editionStatus(true)).toBe('edition.status.free');
    expect(editionStatus(false)).toBe('edition.status.full');
  });
});

describe('storeControls', () => {
  const info = { available: true, price: '¥800', originalKnown: true };

  it('shows nothing in a build without the store', () => {
    for (const lite of [true, false]) {
      expect(
        storeControls(
          { available: false, price: null, originalKnown: true },
          lite,
        ),
      ).toBe('none');
    }
  });

  it('shows nothing before the store has answered', () => {
    expect(storeControls(null, true)).toBe('none');
  });

  it('shows nothing once full', () => {
    expect(storeControls(info, false)).toBe('none');
    expect(storeControls({ ...info, originalKnown: false }, false)).toBe(
      'none',
    );
  });

  it('offers a retry instead of a purchase while the original version is unknown', () => {
    expect(storeControls({ ...info, originalKnown: false }, true)).toBe(
      'retry',
    );
  });

  it('offers Buy and Restore otherwise', () => {
    expect(storeControls(info, true)).toBe('buy');
    expect(storeControls({ ...info, price: null }, true)).toBe('buy');
  });
});

describe('storeMessage', () => {
  it('has a line for pending, nothing found and failure only', () => {
    expect(storeMessage('pending')).toBe('edition.store.pending');
    expect(storeMessage('nothing')).toBe('edition.store.nothing');
    expect(storeMessage('failed')).toBe('edition.store.failed');
    expect(storeMessage('cancelled')).toBeNull();
    expect(storeMessage('purchased')).toBeNull();
    expect(storeMessage('restored')).toBeNull();
  });
});
