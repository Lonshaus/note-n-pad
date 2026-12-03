// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// The mirror keeps the base name and empty maps unless the core answers. Runes
// compiled for SSR do not run fine-grained reactivity, but plain field reads
// and writes and async methods work, which is all that is asserted here.
import { describe, expect, it, vi, beforeEach } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { NameVariantState } from './nameVariant.svelte';
import { BASE_NAME } from '../i18n/nameVariantText';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

const mockInvoke = vi.mocked(invoke);

beforeEach(() => {
  mockInvoke.mockReset();
  vi.spyOn(console, 'error').mockImplementation(() => {});
});

describe('NameVariantState', () => {
  it('starts with the base name and empty maps', () => {
    const state = new NameVariantState();
    expect(state.name).toBe(BASE_NAME);
    expect(state.ui).toEqual({});
    expect(state.base).toEqual({});
  });

  it('keeps the defaults when the command rejects', async () => {
    mockInvoke.mockRejectedValue(new Error('no such command'));
    const state = new NameVariantState();
    await state.load();
    expect(state.name).toBe(BASE_NAME);
    expect(state.ui).toEqual({});
    expect(state.base).toEqual({});
  });

  it('takes what name_variant_ui returns', async () => {
    mockInvoke.mockResolvedValue({
      name: 'Other',
      ui: { en: { k: 'v' } },
      base: { de: { k: 'seed' } },
    });
    const state = new NameVariantState();
    await state.load();
    expect(mockInvoke).toHaveBeenCalledWith('name_variant_ui');
    expect(state.name).toBe('Other');
    expect(state.ui).toEqual({ en: { k: 'v' } });
    expect(state.base).toEqual({ de: { k: 'seed' } });
  });

  it('shares one load between every caller', async () => {
    mockInvoke.mockResolvedValue({ name: BASE_NAME, ui: {}, base: {} });
    const state = new NameVariantState();
    await Promise.all([state.load(), state.load()]);
    expect(mockInvoke).toHaveBeenCalledTimes(1);
  });
});
