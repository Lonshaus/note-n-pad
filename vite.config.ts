// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import { defineConfig } from 'vite';
import { svelte } from '@sveltejs/vite-plugin-svelte';
import { codemirrorScalerPatch } from './scripts/codemirror-scaler-patch.ts';

// https://vite.dev/config/
export default defineConfig({
  plugins: [svelte(), codemirrorScalerPatch()],
  build: {
    // A @lezer package only defines parsers, so an import nothing uses can go.
    rolldownOptions: {
      treeshake: {
        moduleSideEffects: [
          { test: /[\\/]node_modules[\\/]@lezer[\\/]/, sideEffects: false },
        ],
      },
    },
  },
  optimizeDeps: {
    rolldownOptions: {
      plugins: [codemirrorScalerPatch()],
    },
    // Parsers reach the dev server only through the dynamic import() in
    // src/lib/highlight/languages.ts, so vite discovers them the first time a
    // document is highlighted and forces a client reload right then, which
    // takes window.__auto with it. Naming them up front pre-bundles them at
    // server start. `vite build` does not read optimizeDeps.
    include: [
      '@lezer/common',
      '@lezer/cpp',
      '@lezer/css',
      '@lezer/go',
      '@lezer/highlight',
      '@lezer/html',
      '@lezer/java',
      '@lezer/javascript',
      '@lezer/json',
      '@lezer/markdown',
      '@lezer/php',
      '@lezer/python',
      '@lezer/rust',
      '@lezer/sass',
      '@lezer/xml',
      '@lezer/yaml',
    ],
  },
  server: {
    port: 1420,
    strictPort: true,
    // Never watch cargo's own output: `tauri dev` recompiles into
    // src-tauri/target while vite is running, and without this vite's
    // watcher races the linker and kills the dev server (EBUSY on the
    // freshly-linked .dll). `vite build`, what the packaged app ships,
    // never reads `server` at all.
    watch: {
      ignored: ['**/src-tauri/**'],
    },
  },
});
