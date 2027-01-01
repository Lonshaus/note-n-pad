// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import { invoke } from '@tauri-apps/api/core';

/** The name the app has without a variant. Equals `productName` in `tauri.conf.json`. */
export const BASE_NAME = 'Note&Pad';
/** `name` as shown where the app explains itself: followed by the base name
 *  when it is another one. */
export function fullName(name: string): string {
  return name === BASE_NAME ? name : `${name} (${BASE_NAME})`;
}

/** The app's name as the Rust core read it at startup. It is what texts show
 *  where they hold `{app}`. */
export class NameVariantState {
  name = $state(BASE_NAME);
  #loaded: Promise<void> | null = null;

  /** Idempotent: every window and every caller shares one load. */
  load(): Promise<void> {
    this.#loaded ??= this.#load();
    return this.#loaded;
  }

  async #load(): Promise<void> {
    try {
      this.name = await invoke<string>('name_variant_ui');
    } catch (e) {
      // Stays on the base name.
      console.error('name variant: could not read it', e);
    }
  }
}

export const nameVariant = new NameVariantState();
