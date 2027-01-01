// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// The mirror keeps the base name unless the core answers. Runes compiled for
// SSR do not run fine-grained reactivity, but plain field reads and writes and
// async methods work, which is all that is asserted here.
import { describe, expect, it, vi, beforeEach } from 'vitest';
import { invoke } from '@tauri-apps/api/core';
import { BASE_NAME, fullName, NameVariantState } from './nameVariant.svelte';

vi.mock('@tauri-apps/api/core', () => ({ invoke: vi.fn() }));

const mockInvoke = vi.mocked(invoke);

beforeEach(() => {
  mockInvoke.mockReset();
  vi.spyOn(console, 'error').mockImplementation(() => {});
});

describe('NameVariantState', () => {
  it('starts with the base name', () => {
    expect(new NameVariantState().name).toBe(BASE_NAME);
  });

  it('keeps the base name when the command rejects', async () => {
    mockInvoke.mockRejectedValue(new Error('no such command'));
    const state = new NameVariantState();
    await state.load();
    expect(state.name).toBe(BASE_NAME);
  });

  it('takes what name_variant_ui returns', async () => {
    mockInvoke.mockResolvedValue('Other');
    const state = new NameVariantState();
    await state.load();
    expect(mockInvoke).toHaveBeenCalledWith('name_variant_ui');
    expect(state.name).toBe('Other');
  });

  it('shares one load between every caller', async () => {
    mockInvoke.mockResolvedValue(BASE_NAME);
    const state = new NameVariantState();
    await Promise.all([state.load(), state.load()]);
    expect(mockInvoke).toHaveBeenCalledTimes(1);
  });
});

describe('fullName', () => {
  it('adds the base name to another name only', () => {
    expect(fullName(BASE_NAME)).toBe('Note&Pad');
    expect(fullName('Memo&Pin')).toBe('Memo&Pin (Note&Pad)');
  });
});
