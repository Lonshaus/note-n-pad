// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import { describe, it, expect, beforeEach, afterEach, vi } from 'vitest';
import {
  docLabel,
  drainQueued,
  groupOpenDocuments,
  OpenChain,
  parseInitialTab,
  pickedWindowEmpty,
  resolveTabPosition,
  routedOpenLeftEmpty,
  shouldCollapseEmptyWindow,
} from './openDocuments';
import type { NoteSnapshot } from '../state/stickyNote.svelte';
import { settingsState } from '../state/settings.svelte';
import { t } from '../i18n';

function note(over: Partial<NoteSnapshot>): NoteSnapshot {
  return {
    id: 'id',
    content: '',
    file_path: null,
    language: null,
    explicit: false,
    x: null,
    y: null,
    width: null,
    height: null,
    pin_mode: 'none',
    pin_app: null,
    opacity: 1,
    paper: 'classic',
    kind: 'document',
    dirty: false,
    window_group: null,
    tab_index: 0,
    line_ending: 'LF',
    had_bom: false,
    encoding: 'UTF-8',
    project: null,
    large: null,
    range_source: null,
    range_start: null,
    range_end: null,
    range_fp_size: null,
    range_fp_mtime: null,
    range_start_line: null,
    range_end_line: null,
    range_trailing_break: null,
    windowed_index: null,
    windowed_fp_size: null,
    windowed_fp_mtime: null,
    windowed_digest: null,
    windowed_top_line: null,
    windowed_encoding: null,
    windowed_bom: false,
    ...over,
  };
}

describe('groupOpenDocuments', () => {
  it('groups tabs by window_group and keeps first-appearance order', () => {
    const groups = groupOpenDocuments(
      [
        note({ id: 'a', window_group: 'g1', file_path: '/x/a.txt' }),
        note({ id: 'b', window_group: 'g2', file_path: '/x/b.txt' }),
        note({ id: 'c', window_group: 'g1', file_path: '/x/c.txt' }),
      ],
      docLabel,
    );
    expect(groups.map((g) => g.group)).toEqual(['g1', 'g2']);
    expect(groups[0]!.rows.map((r) => r.id)).toEqual(['a', 'c']);
  });

  it('sorts rows within a group by tab_index', () => {
    const groups = groupOpenDocuments(
      [
        note({ id: 'a', window_group: 'g', tab_index: 2, file_path: '/a.txt' }),
        note({ id: 'b', window_group: 'g', tab_index: 0, file_path: '/b.txt' }),
        note({ id: 'c', window_group: 'g', tab_index: 1, file_path: '/c.txt' }),
      ],
      docLabel,
    );
    expect(groups[0]!.rows.map((r) => r.tabIndex)).toEqual([0, 1, 2]);
    expect(groups[0]!.rows.map((r) => r.id)).toEqual(['b', 'c', 'a']);
  });

  it('sorts rows by tab_order, a record without one counting as its tab_index', () => {
    const groups = groupOpenDocuments(
      [
        note({ id: 'a', window_group: 'g', tab_index: 30 }),
        note({ id: 'b', window_group: 'g', tab_index: 31, tab_order: 29 }),
        note({ id: 'c', window_group: 'g', tab_index: 32, tab_order: 30.5 }),
      ],
      docLabel,
    );
    expect(groups[0]!.rows.map((r) => r.id)).toEqual(['b', 'a', 'c']);
    // The identity of a row is still its tab_index.
    expect(groups[0]!.rows.map((r) => r.tabIndex)).toEqual([31, 30, 32]);
  });

  it('falls back to the note id when window_group is null', () => {
    const groups = groupOpenDocuments(
      [note({ id: 'solo', window_group: null, file_path: '/s.txt' })],
      docLabel,
    );
    expect(groups).toHaveLength(1);
    expect(groups[0]!.group).toBe('solo');
  });

  it('names a tab by its basename and empty/null path as the translated Untitled', () => {
    const groups = groupOpenDocuments(
      [
        note({
          id: 'a',
          window_group: 'g',
          tab_index: 0,
          file_path: '/dir/a.txt',
        }),
        note({ id: 'b', window_group: 'g', tab_index: 1, file_path: null }),
        note({ id: 'c', window_group: 'g', tab_index: 2, file_path: '' }),
        note({
          id: 'd',
          window_group: 'g',
          tab_index: 3,
          file_path: 'C:\\docs\\d.md',
        }),
      ],
      docLabel,
    );
    expect(groups[0]!.rows.map((r) => r.name)).toEqual([
      'a.txt',
      t('doc.untitled'),
      t('doc.untitled'),
      'd.md',
    ]);
  });

  it('names rows with the label function it is given', () => {
    const groups = groupOpenDocuments(
      [note({ id: 'a', window_group: 'g', file_path: '/x/a.txt' })],
      (n) => `<${n.id}>`,
    );
    expect(groups[0]!.rows[0]!.name).toBe('<a>');
  });

  it('carries the raw file path for context-menu reveal', () => {
    const groups = groupOpenDocuments(
      [
        note({
          id: 'a',
          window_group: 'g',
          tab_index: 0,
          file_path: '/x/a.txt',
        }),
        note({ id: 'b', window_group: 'g', tab_index: 1, file_path: null }),
      ],
      docLabel,
    );
    expect(groups[0]!.rows.map((r) => r.filePath)).toEqual(['/x/a.txt', null]);
  });

  it('carries the dirty flag', () => {
    const groups = groupOpenDocuments(
      [
        note({ id: 'a', window_group: 'g', tab_index: 0, dirty: true }),
        note({ id: 'b', window_group: 'g', tab_index: 1, dirty: false }),
      ],
      docLabel,
    );
    expect(groups[0]!.rows.map((r) => r.dirty)).toEqual([true, false]);
  });

  it('ignores non-document notes', () => {
    const groups = groupOpenDocuments(
      [
        note({ id: 'sticky', kind: 'sticky' }),
        note({
          id: 'doc',
          kind: 'document',
          window_group: 'g',
          file_path: '/d.txt',
        }),
      ],
      docLabel,
    );
    expect(groups).toHaveLength(1);
    expect(groups[0]!.rows).toHaveLength(1);
    expect(groups[0]!.rows[0]!.id).toBe('doc');
  });
});

describe('shouldCollapseEmptyWindow', () => {
  it('stays open while a failed-open report is on screen', () => {
    // Closing here would take the report with it and the open would look like
    // nothing happened — the same flash-close the long-line flag exists for.
    expect(shouldCollapseEmptyWindow(true, 0, false, false, true)).toBe(false);
  });

  it('collapses a fresh single-file window that opened nothing', () => {
    expect(shouldCollapseEmptyWindow(true, 0, false, false, false)).toBe(true);
  });
  it('keeps the window alive while the long-line dialog is pending', () => {
    // The flash-close regression: a long-line file staged its confirm (tabs 0)
    // and the window must survive so the user can answer it.
    expect(shouldCollapseEmptyWindow(true, 0, false, true, false)).toBe(false);
  });
  it('keeps the window alive while the large-file confirm is pending', () => {
    expect(shouldCollapseEmptyWindow(true, 0, true, false, false)).toBe(false);
  });
  it('never collapses once a tab opened', () => {
    expect(shouldCollapseEmptyWindow(true, 1, false, false, false)).toBe(false);
  });
  it('does not collapse a window with no initial path', () => {
    expect(shouldCollapseEmptyWindow(false, 0, false, false, false)).toBe(
      false,
    );
  });
});

describe('drainQueued', () => {
  const now = (): Promise<void> => Promise.resolve();

  it('opens the items in order', async () => {
    const seen: string[] = [];
    await drainQueued(
      ['a', 'b', 'c'],
      async (item) => {
        seen.push(item);
      },
      now,
      () => {},
    );
    expect(seen).toEqual(['a', 'b', 'c']);
  });

  it('opens the next item only once settled resolves', async () => {
    const seen: string[] = [];
    let release: () => void = () => {};
    let waits = 0;
    const settled = (): Promise<void> => {
      waits += 1;
      if (waits !== 2) {
        return Promise.resolve();
      }
      return new Promise<void>((resolve) => {
        release = resolve;
      });
    };
    const done = drainQueued(
      ['a', 'b'],
      async (item) => {
        seen.push(item);
      },
      settled,
      () => {},
    );
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(seen).toEqual(['a']);
    release();
    await done;
    expect(seen).toEqual(['a', 'b']);
  });

  it('keeps going when the given open absorbs a failure', async () => {
    const seen: string[] = [];
    await drainQueued(
      ['a', 'bad', 'c'],
      async (item) => {
        try {
          if (item === 'bad') {
            throw new Error('unreadable');
          }
          seen.push(item);
        } catch {
          // Each item handles its own failure, as the window does.
        }
      },
      now,
      () => {},
    );
    expect(seen).toEqual(['a', 'c']);
  });

  it('reports the items not yet started', async () => {
    let latest = -1;
    const insideSettled: number[] = [];
    const insideOpen: number[] = [];
    await drainQueued(
      ['a', 'b', 'c'],
      async () => {
        insideOpen.push(latest);
      },
      async () => {
        insideSettled.push(latest);
      },
      (n) => {
        latest = n;
      },
    );
    expect(insideSettled).toEqual([3, 2, 1]);
    expect(insideOpen).toEqual([2, 1, 0]);
    expect(latest).toBe(0);
  });

  it('counts a queue of one as 0 while it opens', async () => {
    let latest = -1;
    let insideOpen = -1;
    await drainQueued(
      ['a'],
      async () => {
        insideOpen = latest;
      },
      now,
      (n) => {
        latest = n;
      },
    );
    expect(insideOpen).toBe(0);
  });

  it('ends at 0 when open throws', async () => {
    let latest = -1;
    await expect(
      drainQueued(
        ['a', 'b'],
        async () => {
          throw new Error('boom');
        },
        now,
        (n) => {
          latest = n;
        },
      ),
    ).rejects.toThrow('boom');
    expect(latest).toBe(0);
  });
});

describe('OpenChain', () => {
  const now = (): Promise<void> => Promise.resolve();
  const turn = (): Promise<void> => new Promise((r) => setTimeout(r, 0));
  /** A promise and the call that resolves it. */
  function gate(): { opened: Promise<void>; release: () => void } {
    let release: () => void = () => {};
    const opened = new Promise<void>((resolve) => {
      release = resolve;
    });
    return { opened, release };
  }

  it('runs the tasks in the order given and never at the same time', async () => {
    const chain = new OpenChain(now, () => {});
    const seen: string[] = [];
    let running = 0;
    let overlap = false;
    const task = (name: string, slow: boolean) => async (): Promise<void> => {
      running += 1;
      overlap ||= running > 1;
      seen.push(`${name} start`);
      if (slow) {
        await turn();
      }
      seen.push(`${name} end`);
      running -= 1;
    };
    void chain.run(task('a', true));
    void chain.open(task('b', false));
    void chain.run(task('c', true));
    await chain.idle();
    expect(seen).toEqual([
      'a start',
      'a end',
      'b start',
      'b end',
      'c start',
      'c end',
    ]);
    expect(overlap).toBe(false);
  });

  it('starts an open task only after settled resolves, and a run task without it', async () => {
    const hold = gate();
    const seen: string[] = [];
    const chain = new OpenChain(
      () => hold.opened,
      () => {},
    );
    void chain.run(async () => {
      seen.push('run');
    });
    void chain.open(async () => {
      seen.push('open');
    });
    await turn();
    expect(seen).toEqual(['run']);
    hold.release();
    await chain.idle();
    expect(seen).toEqual(['run', 'open']);
  });

  it('logs a task that rejects and runs the next one', async () => {
    const error = vi.spyOn(console, 'error').mockImplementation(() => {});
    try {
      const chain = new OpenChain(now, () => {});
      const seen: string[] = [];
      void chain.run(async () => {
        throw new Error('boom');
      });
      void chain.open(async () => {
        throw new Error('open boom');
      });
      void chain.open(async () => {
        seen.push('next');
      });
      await chain.idle();
      expect(seen).toEqual(['next']);
      expect(error).toHaveBeenCalledTimes(2);
    } finally {
      error.mockRestore();
    }
  });

  it('reports the open tasks that have not started', async () => {
    const hold = gate();
    const reported: number[] = [];
    let release: () => void = () => {};
    let waits = 0;
    const settled = (): Promise<void> => {
      waits += 1;
      return waits === 1
        ? hold.opened
        : new Promise<void>((resolve) => {
            release = resolve;
          });
    };
    const chain = new OpenChain(settled, (n) => {
      reported.push(n);
    });
    void chain.open(async () => {});
    void chain.open(async () => {});
    expect(reported).toEqual([1, 2]);
    hold.release();
    await turn();
    expect(reported).toEqual([1, 2, 1]);
    release();
    await chain.idle();
    expect(reported).toEqual([1, 2, 1, 0]);
  });

  it('starts an open added while a run task is still going after that task', async () => {
    const chain = new OpenChain(now, () => {});
    const hold = gate();
    const seen: string[] = [];
    void chain.run(async () => {
      await hold.opened;
      seen.push('run end');
    });
    void chain.open(async () => {
      seen.push('open');
    });
    await turn();
    expect(seen).toEqual([]);
    hold.release();
    await chain.idle();
    expect(seen).toEqual(['run end', 'open']);
  });

  it('starts an open added while the run task awaits its first promise after that task', async () => {
    const chain = new OpenChain(now, () => {});
    const hold = gate();
    const seen: string[] = [];
    // The way `announceReady` uses it: the task opens with an `await`, and the
    // routed open is appended before that first promise settles.
    const first = chain.run(async () => {
      await hold.opened;
      await turn();
      seen.push('run end');
    });
    void chain.open(async () => {
      seen.push('open');
    });
    hold.release();
    await first;
    await chain.idle();
    expect(seen).toEqual(['run end', 'open']);
  });

  it('idle waits for a task added while it was waiting', async () => {
    const chain = new OpenChain(now, () => {});
    const hold = gate();
    const seen: string[] = [];
    void chain.run(async () => {
      await hold.opened;
      seen.push('first');
    });
    let idled = false;
    const idle = chain.idle().then(() => {
      idled = true;
    });
    await turn();
    void chain.run(async () => {
      await turn();
      seen.push('late');
    });
    hold.release();
    await idle;
    expect(idled).toBe(true);
    expect(seen).toEqual(['first', 'late']);
  });

  it('idle resolves at once when nothing was added', async () => {
    await new OpenChain(now, () => {}).idle();
  });
});
describe('routedOpenLeftEmpty', () => {
  const clear = {
    tabCount: 0,
    incoming: 0,
    queuedLeft: 0,
    opensWaiting: 0,
    pendingLargeOpen: null,
    pendingLongLineOpen: null,
    openFailed: null,
    restoreUnreadable: [] as string[],
  };

  it('is true when nothing is in the window or on screen', () => {
    expect(routedOpenLeftEmpty(clear)).toBe(true);
  });

  it.each([
    ['a tab', { tabCount: 1 }],
    ['a tab on its way in', { incoming: 1 }],
    ['a queued item', { queuedLeft: 1 }],
    ['a waiting open', { opensWaiting: 1 }],
    ['a large-file confirm', { pendingLargeOpen: { path: '/a', size: 1 } }],
    [
      'a long-line confirm',
      { pendingLongLineOpen: { path: '/a', formatAvailable: false } },
    ],
    ['a failed-open message', { openFailed: '/a' }],
    ['an unreadable-restore report', { restoreUnreadable: ['/a'] }],
  ])('is false with %s', (_name, over) => {
    expect(routedOpenLeftEmpty({ ...clear, ...over })).toBe(false);
  });
});
describe('pickedWindowEmpty', () => {
  it('is true only when picked files left nothing at all', () => {
    expect(pickedWindowEmpty(2, 0, false, 0, false, false, false)).toBe(true);
  });
  it('is false for each condition flipped alone', () => {
    expect(pickedWindowEmpty(0, 0, false, 0, false, false, false)).toBe(false);
    expect(pickedWindowEmpty(2, 1, false, 0, false, false, false)).toBe(false);
    expect(pickedWindowEmpty(2, 0, true, 0, false, false, false)).toBe(false);
    expect(pickedWindowEmpty(2, 0, false, 1, false, false, false)).toBe(false);
    expect(pickedWindowEmpty(2, 0, false, 0, true, false, false)).toBe(false);
    expect(pickedWindowEmpty(2, 0, false, 0, false, true, false)).toBe(false);
    expect(pickedWindowEmpty(2, 0, false, 0, false, false, true)).toBe(false);
  });
});

describe('parseInitialTab', () => {
  it('reads an integer tab parameter', () => {
    expect(parseInitialTab('2')).toBe(2);
  });

  it('keeps tab 0 distinct from an absent parameter', () => {
    expect(parseInitialTab('0')).toBe(0);
    expect(parseInitialTab(null)).toBeNull();
  });

  it('rejects a non-integer parameter', () => {
    expect(parseInitialTab('later')).toBeNull();
    expect(parseInitialTab('1.5')).toBeNull();
  });
});

describe('resolveTabPosition', () => {
  it('finds the array position of a stored tab_index', () => {
    expect(resolveTabPosition([0, 1, 2], 2)).toBe(2);
  });

  it('does not confuse tab_index with array position', () => {
    // Tab 0 was closed, so the surviving tabs carry 1 and 2.
    expect(resolveTabPosition([1, 2], 2)).toBe(1);
  });

  it('falls back to the first tab without a request', () => {
    expect(resolveTabPosition([0, 1], null)).toBe(0);
  });

  it('falls back to the first tab when the requested tab is gone', () => {
    expect(resolveTabPosition([0, 1], 7)).toBe(0);
  });
});

describe('docLabel', () => {
  let languageBefore: string;
  beforeEach(() => {
    languageBefore = settingsState.language;
  });
  afterEach(() => {
    settingsState.language = languageBefore;
  });

  it('shows an untitled tab as the translated label, whatever the language', () => {
    const expected: Record<string, string> = {
      'zh-TW': '未命名',
      en: 'Untitled',
      ja: '無題',
    };
    for (const [language, label] of Object.entries(expected)) {
      settingsState.language = language;
      expect(docLabel(note({ file_path: null }))).toBe(label);
      expect(docLabel(note({ file_path: '' }))).toBe(label);
    }
  });

  it('shows a clean range record (empty content) as its source and line span', () => {
    const clean = note({
      file_path: '',
      content: '',
      range_source: '/x/big.log',
      range_start: 0,
      range_end: 10,
      range_start_line: 2,
      range_end_line: 4,
    });
    const expected: Record<string, string> = {
      'zh-TW': 'big.log（第 2–4 行）',
      en: 'big.log (lines 2–4)',
      ja: 'big.log（2–4 行目）',
    };
    for (const [language, label] of Object.entries(expected)) {
      settingsState.language = language;
      expect(docLabel(clean)).toBe(label);
    }
  });

  it('shows a range record without an end line as the source name alone', () => {
    expect(
      docLabel(
        note({
          file_path: '',
          range_source: 'C:\\logs\\big.log',
          range_start_line: 2,
          range_end_line: null,
        }),
      ),
    ).toBe('big.log');
    expect(
      docLabel(
        note({
          file_path: '',
          range_source: '/x/big.log',
          range_start_line: null,
          range_end_line: 4,
        }),
      ),
    ).toBe('big.log');
  });
});
