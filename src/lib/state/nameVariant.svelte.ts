// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import { invoke } from '@tauri-apps/api/core';
import { BASE_NAME, type VariantTexts } from '../i18n/nameVariantText';

interface NameVariantUi {
  name: string;
  ui: VariantTexts;
  base: VariantTexts;
}

/** The name variant the Rust core read at startup: the app's name and the UI
 *  texts that replace the ones naming the app. Without a variant it holds the
 *  base name and empty maps, which changes nothing. */
export class NameVariantState {
  name = $state(BASE_NAME);
  ui = $state<VariantTexts>({});
  /** The bundled seed value of each variant key, per data locale. */
  base = $state<VariantTexts>({});
  #loaded: Promise<void> | null = null;

  /** Idempotent: every window and every caller shares one load. */
  load(): Promise<void> {
    this.#loaded ??= this.#load();
    return this.#loaded;
  }

  async #load(): Promise<void> {
    try {
      const loaded = await invoke<NameVariantUi>('name_variant_ui');
      this.name = loaded.name;
      this.ui = loaded.ui;
      this.base = loaded.base;
    } catch (e) {
      // Stays on the base name and texts.
      console.error('name variant: could not read it', e);
    }
  }
}

export const nameVariant = new NameVariantState();
