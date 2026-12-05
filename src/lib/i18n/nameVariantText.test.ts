// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import { describe, expect, it } from 'vitest';
import { applyVariant, pickTemplate } from './nameVariantText';
import { en } from './en';
import { ja } from './ja';
import { zhTW } from './zh-TW';

const dicts: Record<string, Record<string, string>> = {
  'zh-TW': zhTW,
  ja,
  en,
};

describe('pickTemplate without a variant text', () => {
  it('is stored ?? builtin ?? english for every key of the three dictionaries', () => {
    for (const [id, dict] of Object.entries(dicts)) {
      for (const [key, builtin] of Object.entries(dict)) {
        for (const stored of [undefined, 'edited', builtin]) {
          expect(
            pickTemplate({
              stored,
              builtin,
              english: en[key as keyof typeof en],
              variant: undefined,
              base: 'seed',
            }),
            `${id} ${key}`,
          ).toBe(stored ?? builtin);
        }
      }
    }
  });

  it('falls back to english for a data locale without the key', () => {
    expect(
      pickTemplate({
        stored: undefined,
        builtin: undefined,
        english: 'english',
        variant: undefined,
        base: undefined,
      }),
    ).toBe('english');
  });
});

describe('pickTemplate with a variant text', () => {
  it('beats a seeded locale value that still equals the seed', () => {
    const pick = (stored: string | undefined) =>
      pickTemplate({
        stored,
        builtin: undefined,
        english: 'english',
        variant: 'variant',
        base: 'seed',
      });
    expect(pick(undefined)).toBe('variant');
    expect(pick('seed')).toBe('variant');
    expect(pick('edited')).toBe('edited');
  });

  it('beats a compiled locale value that still equals the compiled one', () => {
    const pick = (stored: string | undefined) =>
      pickTemplate({
        stored,
        builtin: en['about.desc'],
        english: en['about.desc'],
        variant: 'variant',
        base: undefined,
      });
    expect(pick(undefined)).toBe('variant');
    expect(pick(en['about.desc'])).toBe('variant');
    expect(pick('edited')).toBe('edited');
  });

  it('beats the english fallback of a locale that lacks the key', () => {
    expect(
      pickTemplate({
        stored: undefined,
        builtin: undefined,
        english: 'english',
        variant: 'variant',
        base: undefined,
      }),
    ).toBe('variant');
  });

  it('keeps a stored value when no base value is known', () => {
    expect(
      pickTemplate({
        stored: 'imported',
        builtin: undefined,
        english: 'english',
        variant: 'variant',
        base: undefined,
      }),
    ).toBe('imported');
  });
});

describe('applyVariant', () => {
  const variant = { de: { a: 'a variant', b: 'b variant', c: 'c variant' } };
  const base = { de: { a: 'a seed', b: 'b seed', c: 'c seed' } };
  const english = { a: 'a en', b: 'b en', c: 'c en' };

  it('replaces only unedited fields the draft holds', () => {
    const stored = { a: 'a seed', b: 'b edited', d: 'other' };
    expect(
      applyVariant('de', stored, undefined, english, variant, base),
    ).toEqual({
      a: 'a variant',
      b: 'b edited',
      d: 'other',
    });
  });

  it('returns the source itself for a locale without variant texts', () => {
    const stored = { a: 'a seed' };
    expect(applyVariant('fr', stored, undefined, english, variant, base)).toBe(
      stored,
    );
    expect(applyVariant('de', stored, undefined, english, {}, {})).toBe(stored);
  });

  it('starts a built-in locale from the variant text', () => {
    const builtin = { a: 'a en', b: 'b en' };
    const texts = { en: { a: 'a variant' } };
    expect(applyVariant('en', builtin, builtin, english, texts, {})).toEqual({
      a: 'a variant',
      b: 'b en',
    });
  });
});
