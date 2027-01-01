// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// Lets what is drawn beside an editor hear of its updates.

import type { Extension } from '@codemirror/state';
import { EditorView, type ViewUpdate } from '@codemirror/view';

type Watcher = (update: ViewUpdate) => void;
const watchers = new WeakMap<EditorView, Set<Watcher>>();

export const viewWatch: Extension = EditorView.updateListener.of((update) => {
  watchers.get(update.view)?.forEach((watcher) => watcher(update));
});
export function watchView(view: EditorView, watcher: Watcher): () => void {
  const set = watchers.get(view) ?? new Set<Watcher>();
  set.add(watcher);
  watchers.set(view, set);
  return () => {
    set.delete(watcher);
  };
}
