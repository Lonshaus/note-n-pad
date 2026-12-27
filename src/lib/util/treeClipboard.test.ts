// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import { describe, expect, it } from 'vitest';
import type { VisibleRow } from './projectTree';
import {
  afterPaste,
  clipRenamed,
  clipKey,
  clipRows,
  clipWithout,
  dropOpOf,
  isCut,
  pathGone,
  pathRenamed,
  pathText,
  selectionRows,
  type TreeClip,
} from './treeClipboard';
import type { DragItem } from './treeMove';

function row(path: string, over: Partial<VisibleRow> = {}): VisibleRow {
  return {
    name: path.split('/').pop() ?? path,
    path,
    isDir: false,
    depth: 1,
    expanded: false,
    expandable: false,
    root: false,
    project: '/p',
    isError: false,
    ...over,
  };
}
function item(path: string, over: Partial<DragItem> = {}): DragItem {
  return {
    path,
    root: '/p',
    isDir: false,
    volume: 1,
    volumeError: null,
    ...over,
  };
}
function clip(op: TreeClip['op'], ...paths: string[]): TreeClip {
  return { op, items: paths.map((p) => item(p)) };
}

const rows = [
  row('/p', { root: true, isDir: true, depth: 0 }),
  row('/p/a', { isDir: true }),
  row('/p/a/x.txt', { depth: 2 }),
  row('/p/b.txt'),
  row('/p/c.txt'),
];
const paths = (picked: readonly { path: string }[]) =>
  picked.map((r) => r.path);

describe('clipRows', () => {
  it('takes only the clicked row when it is not selected', () => {
    const picked = clipRows(rows[3]!, rows, new Set(['/p/c.txt']), false);
    expect(paths(picked)).toEqual(['/p/b.txt']);
  });

  it('takes the whole selection when the clicked row is in it', () => {
    const selected = new Set(['/p/b.txt', '/p/c.txt']);
    const picked = clipRows(rows[3]!, rows, selected, false);
    expect(paths(picked)).toEqual(['/p/b.txt', '/p/c.txt']);
  });

  it('never takes a project root', () => {
    expect(clipRows(rows[0]!, rows, new Set(['/p']), false)).toEqual([]);
  });
});

describe('pathText', () => {
  it('writes the clicked row alone when it is not selected', () => {
    expect(pathText(rows[3]!, rows, new Set(['/p/c.txt']))).toBe('/p/b.txt');
  });

  it('writes every selected row in visible order, one per line', () => {
    const selected = new Set(['/p/c.txt', '/p/a', '/p/b.txt']);
    expect(pathText(rows[4]!, rows, selected)).toBe('/p/a\n/p/b.txt\n/p/c.txt');
  });

  it('allows a project root', () => {
    expect(pathText(rows[0]!, rows, new Set())).toBe('/p');
    expect(pathText(rows[0]!, rows, new Set(['/p', '/p/b.txt']))).toBe(
      '/p\n/p/b.txt',
    );
  });
});

describe('dropOpOf', () => {
  it('moves a cut and copies a copy', () => {
    expect(dropOpOf('cut')).toBe('move');
    expect(dropOpOf('copy')).toBe('copy');
  });
});

describe('afterPaste', () => {
  const moved = [{ from: '/p/a', to: '/q/a' }];

  it('spends a cut that moved something', () => {
    const a = clip('cut', '/p/a');
    expect(afterPaste(a, a, moved)).toBeNull();
  });

  it('keeps a cut that moved nothing, so the paste can be retried', () => {
    const a = clip('cut', '/p/a');
    expect(afterPaste(a, a, [])).toBe(a);
  });

  it('keeps a copy', () => {
    const a = clip('copy', '/p/a');
    expect(afterPaste(a, a, moved)).toBe(a);
  });

  it('leaves a clip set while the paste was pending', () => {
    const a = clip('cut', '/p/a');
    const b = clip('cut', '/p/b.txt');
    expect(afterPaste(b, a, moved)).toBe(b);
    expect(afterPaste(null, a, moved)).toBeNull();
  });
});

describe('clipRenamed', () => {
  it('renames the items inside a renamed folder', () => {
    const c = clip('cut', '/p/a', '/p/a/x.txt', '/p/b.txt');
    const next = clipRenamed(c, '/p/a', '/p/z', false);
    expect(next?.op).toBe('cut');
    expect(paths(next?.items ?? [])).toEqual([
      '/p/z',
      '/p/z/x.txt',
      '/p/b.txt',
    ]);
  });

  it('returns the same object when nothing matches', () => {
    const c = clip('copy', '/p/b.txt');
    expect(clipRenamed(c, '/p/a', '/p/z', false)).toBe(c);
    expect(clipRenamed(null, '/p/a', '/p/z', false)).toBeNull();
  });

  it('does not mistake a name that starts the same', () => {
    const c = clip('cut', '/p/ab.txt');
    expect(clipRenamed(c, '/p/a', '/p/z', false)).toBe(c);
  });

  it('matches without regard to case when asked', () => {
    const c = clip('cut', '/p/A/x.txt');
    expect(clipRenamed(c, '/p/a', '/p/z', false)).toBe(c);
    expect(paths(clipRenamed(c, '/p/a', '/p/z', true)?.items ?? [])).toEqual([
      '/p/z/x.txt',
    ]);
  });
});

describe('clipWithout', () => {
  it('drops the items inside a removed folder', () => {
    const c = clip('cut', '/p/a/x.txt', '/p/b.txt');
    const next = clipWithout(c, '/p/a', false);
    expect(paths(next?.items ?? [])).toEqual(['/p/b.txt']);
  });

  it('empties the clip when an ancestor folder goes', () => {
    expect(clipWithout(clip('cut', '/p/a/x.txt'), '/p', false)).toBeNull();
  });

  it('returns the same object when nothing matches', () => {
    const c = clip('copy', '/p/b.txt');
    expect(clipWithout(c, '/p/a', false)).toBe(c);
    expect(clipWithout(null, '/p/a', false)).toBeNull();
  });

  it('matches without regard to case when asked', () => {
    const c = clip('cut', '/p/A/x.txt');
    expect(clipWithout(c, '/p/a', false)).toBe(c);
    expect(clipWithout(c, '/p/a', true)).toBeNull();
  });
});

describe('isCut', () => {
  it('is true only for the items of a cut', () => {
    const c = clip('cut', '/p/a');
    expect(isCut(c, '/p/a', false)).toBe(true);
    expect(isCut(c, '/p/b.txt', false)).toBe(false);
    expect(isCut(c, '/p/a/x.txt', false)).toBe(false);
  });

  it('is false for a copy and for no clip', () => {
    expect(isCut(clip('copy', '/p/a'), '/p/a', false)).toBe(false);
    expect(isCut(null, '/p/a', false)).toBe(false);
  });

  it('matches without regard to case when asked', () => {
    const c = clip('cut', '/p/A');
    expect(isCut(c, '/p/a', false)).toBe(false);
    expect(isCut(c, '/p/a', true)).toBe(true);
  });
});

function press(key: string, over: Record<string, unknown> = {}) {
  return {
    key,
    code: `Key${key.toUpperCase()}`,
    metaKey: false,
    ctrlKey: false,
    altKey: false,
    shiftKey: false,
    ...over,
  };
}

describe('clipKey', () => {
  it('maps C, X and V with Cmd on macOS', () => {
    expect(clipKey(press('c', { metaKey: true }), 'macos')).toBe('copy');
    expect(clipKey(press('x', { metaKey: true }), 'macos')).toBe('cut');
    expect(clipKey(press('v', { metaKey: true }), 'macos')).toBe('paste');
  });

  it('maps C, X and V with Ctrl on Windows', () => {
    expect(clipKey(press('c', { ctrlKey: true }), 'windows')).toBe('copy');
    expect(clipKey(press('x', { ctrlKey: true }), 'windows')).toBe('cut');
    expect(clipKey(press('v', { ctrlKey: true }), 'windows')).toBe('paste');
  });

  it('ignores the other platform modifier', () => {
    expect(clipKey(press('c', { ctrlKey: true }), 'macos')).toBeNull();
    expect(clipKey(press('c', { metaKey: true }), 'windows')).toBeNull();
  });

  it('ignores a press with an extra modifier', () => {
    expect(
      clipKey(press('c', { metaKey: true, shiftKey: true }), 'macos'),
    ).toBeNull();
    expect(
      clipKey(press('c', { metaKey: true, altKey: true }), 'macos'),
    ).toBeNull();
    expect(
      clipKey(press('c', { metaKey: true, ctrlKey: true }), 'macos'),
    ).toBeNull();
    expect(
      clipKey(press('v', { ctrlKey: true, shiftKey: true }), 'windows'),
    ).toBeNull();
    expect(
      clipKey(press('v', { ctrlKey: true, metaKey: true }), 'windows'),
    ).toBeNull();
  });

  it('ignores other keys and a bare letter', () => {
    expect(clipKey(press('a', { metaKey: true }), 'macos')).toBeNull();
    expect(clipKey(press('c'), 'macos')).toBeNull();
  });

  it('ignores a press while composing', () => {
    expect(
      clipKey(press('c', { metaKey: true, isComposing: true }), 'macos'),
    ).toBeNull();
    expect(
      clipKey(press('Process', { metaKey: true, code: 'KeyC' }), 'macos'),
    ).toBeNull();
  });

  it('names a key on a non-Latin layout by its position', () => {
    expect(
      clipKey(press('\u0441', { metaKey: true, code: 'KeyC' }), 'macos'),
    ).toBe('copy');
  });
});

describe('selectionRows', () => {
  it('takes the selection in visible order', () => {
    const selected = new Set(['/p/c.txt', '/p/b.txt']);
    expect(paths(selectionRows(rows, selected, false))).toEqual([
      '/p/b.txt',
      '/p/c.txt',
    ]);
  });

  it('leaves out a project root', () => {
    const selected = new Set(['/p', '/p/b.txt']);
    expect(paths(selectionRows(rows, selected, false))).toEqual(['/p/b.txt']);
  });

  it('leaves out an error row', () => {
    const withError = [...rows, row('/p/bad', { isError: true })];
    const selected = new Set(['/p/bad', '/p/b.txt']);
    expect(paths(selectionRows(withError, selected, false))).toEqual([
      '/p/b.txt',
    ]);
  });

  it('keeps only the folder when something inside it is selected too', () => {
    const selected = new Set(['/p/a', '/p/a/x.txt', '/p/b.txt']);
    expect(paths(selectionRows(rows, selected, false))).toEqual([
      '/p/a',
      '/p/b.txt',
    ]);
  });

  it('matches the folder without regard to case when asked', () => {
    const cased = [
      row('/p', { root: true, isDir: true, depth: 0 }),
      row('/p/a', { isDir: true }),
      row('/p/A/x.txt', { depth: 2 }),
    ];
    const selected = new Set(['/p/a', '/p/A/x.txt']);
    expect(paths(selectionRows(cased, selected, true))).toEqual(['/p/a']);
    expect(paths(selectionRows(cased, selected, false))).toEqual([
      '/p/a',
      '/p/A/x.txt',
    ]);
  });

  it('is empty for only roots, nothing selected, or a hidden row', () => {
    expect(selectionRows(rows, new Set(['/p']), false)).toEqual([]);
    expect(selectionRows(rows, new Set(), false)).toEqual([]);
    expect(selectionRows(rows, new Set(['/p/hidden.txt']), false)).toEqual([]);
  });
});

describe('pathRenamed', () => {
  it('renames the path itself and a descendant', () => {
    expect(pathRenamed('/p/a', '/p/a', '/p/z', false)).toBe('/p/z');
    expect(pathRenamed('/p/a/x.txt', '/p/a', '/p/z', false)).toBe('/p/z/x.txt');
  });

  it('leaves an unrelated path alone', () => {
    expect(pathRenamed('/p/ab.txt', '/p/a', '/p/z', false)).toBe('/p/ab.txt');
  });

  it('matches without regard to case when asked', () => {
    expect(pathRenamed('/p/A/x.txt', '/p/a', '/p/z', false)).toBe('/p/A/x.txt');
    expect(pathRenamed('/p/A/x.txt', '/p/a', '/p/z', true)).toBe('/p/z/x.txt');
  });

  it('keeps null', () => {
    expect(pathRenamed(null, '/p/a', '/p/z', false)).toBeNull();
  });
});

describe('pathGone', () => {
  it('drops the path itself and a descendant', () => {
    expect(pathGone('/p/a', '/p/a', false)).toBeNull();
    expect(pathGone('/p/a/x.txt', '/p/a', false)).toBeNull();
  });

  it('keeps an unrelated path', () => {
    expect(pathGone('/p/ab.txt', '/p/a', false)).toBe('/p/ab.txt');
  });

  it('matches without regard to case when asked', () => {
    expect(pathGone('/p/A/x.txt', '/p/a', false)).toBe('/p/A/x.txt');
    expect(pathGone('/p/A/x.txt', '/p/a', true)).toBeNull();
  });

  it('keeps null', () => {
    expect(pathGone(null, '/p/a', false)).toBeNull();
  });
});
