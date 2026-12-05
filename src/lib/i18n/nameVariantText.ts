// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// Pure rules for a name variant's UI texts, kept free of Svelte state and Tauri
// so they stay unit-testable.

/** The name the app has without a variant. Equals `productName` in `tauri.conf.json`. */
export const BASE_NAME = 'Note&Pad';

/** Texts by locale id, then by key. */
export type VariantTexts = Record<string, Record<string, string>>;

export interface TemplateSources {
  /** The value in the locale's data file, if it has one. */
  stored: string | undefined;
  /** The compiled value of a built-in locale. */
  builtin: string | undefined;
  english: string;
  /** The variant's text for this locale and key. */
  variant: string | undefined;
  /** The bundled seed value of a data locale. */
  base: string | undefined;
}

/** The text to show. A variant text wins over a missing value and over a stored
 *  value that still equals the base value; a value the user edited wins over it.
 *  Without a variant text this is `stored ?? builtin ?? english`. */
export function pickTemplate(s: TemplateSources): string {
  if (s.variant !== undefined) {
    const baseValue = s.builtin ?? s.base;
    if (s.stored === undefined || s.stored === baseValue) {
      return s.variant;
    }
  }
  return s.stored ?? s.builtin ?? s.english;
}

/** `source` (a locale's stored or compiled strings) with every variant key it
 *  holds resolved by `pickTemplate`. Returns `source` itself when the locale has
 *  no variant text. */
export function applyVariant<S extends Record<string, string>>(
  id: string,
  source: S,
  builtin: Record<string, string> | undefined,
  english: Record<string, string>,
  variant: VariantTexts,
  base: VariantTexts,
): S {
  const texts = variant[id];
  if (texts === undefined) {
    return source;
  }
  const out: Record<string, string> = { ...source };
  for (const [key, text] of Object.entries(texts)) {
    const stored = source[key];
    if (stored === undefined) {
      continue;
    }
    out[key] = pickTemplate({
      stored,
      builtin: builtin?.[key],
      english: english[key] ?? stored,
      variant: text,
      base: base[id]?.[key],
    });
  }
  return out as S;
}
