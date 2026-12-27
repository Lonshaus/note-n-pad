// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import fs from 'node:fs';
import path from 'node:path';
import { describe, expect, it } from 'vitest';
import {
  patchViewScaler,
  REPLACEMENTS,
  wrappedGapHeight,
} from './codemirror-scaler-patch.ts';

const VIEW_SOURCE = fs.readFileSync(
  path.join(
    import.meta.dirname,
    '..',
    'node_modules',
    '@codemirror',
    'view',
    'dist',
    'index.js',
  ),
  'utf8',
);

describe('patchViewScaler', () => {
  it('patches the installed file once and rebuilds the scaler before the viewport branch', () => {
    const patched = patchViewScaler(VIEW_SOURCE);
    expect(patched).not.toBe(VIEW_SOURCE);
    expect(patched).toContain(
      `        if (result & 2 /* UpdateFlag.Height */)
            result |= this.updateScaler();
        if (viewportChange) {
            this.viewport = this.getViewport(bias, this.scrollTarget);`,
    );
    expect(patched.split('result |= this.updateScaler();').length).toBe(
      VIEW_SOURCE.split('result |= this.updateScaler();').length,
    );
  });

  it('throws when the block is absent', () => {
    expect(() => patchViewScaler('let a = 1;\n')).toThrow('found 0');
  });

  it('throws when the block occurs twice', () => {
    expect(() => patchViewScaler(VIEW_SOURCE + VIEW_SOURCE)).toThrow('found 2');
  });

  it('throws on an already patched file', () => {
    expect(() => patchViewScaler(patchViewScaler(VIEW_SOURCE))).toThrow(
      'found 0',
    );
  });

  it('applies every replacement exactly once', () => {
    const patched = patchViewScaler(VIEW_SOURCE);
    for (const r of REPLACEMENTS) {
      expect(VIEW_SOURCE.split(r.old).length - 1, r.name).toBe(1);
      expect(patched.split(r.new).length - 1, r.name).toBe(1);
      expect(patched.split(r.old).length - 1, r.name).toBe(
        r.new.split(r.old).length - 1,
      );
    }
    expect(
      patched.split(
        'scrollOffset = scrollOffset + diff;\n                        scroll.scrollTop += diff;',
      ).length - 1,
    ).toBe(1);
  });

  it('refreshes the scroll offset right after the scroll target is applied', () => {
    const patched = patchViewScaler(VIEW_SOURCE);
    const refresh = `                            scrollAnchorHeight = -1;
                            scrollOffset = this.viewState.getScrollOffset();
                            continue;
`;
    expect(patched.split(refresh).length - 1).toBe(1);
  });

  it('continues a widget only with the widget the new-tile branch would draw', () => {
    const patched = patchViewScaler(VIEW_SOURCE);
    expect(
      patched.split(
        'prevWidget.widget.compare(deco.widget || (deco.block ? NullWidget.block : NullWidget.inline))',
      ).length - 1,
    ).toBe(1);
    expect(
      patched.split(
        'if (openStart > active.length) {\n                        b.continueWidget',
      ).length - 1,
    ).toBe(0);
  });

  it('uses the fixed viewport constants', () => {
    const patched = patchViewScaler(VIEW_SOURCE);
    expect(patched).toContain('top <= visibleTop - 600');
    expect(patched).toContain('bottom >= visibleBottom + 600');
    expect(patched).toContain(
      'top > visibleTop - 4000 && bottom < visibleBottom + 4000',
    );
    expect(patched).toContain(
      'map.lineAt(visibleTop - 1200, QueryType.ByHeight',
    );
    expect(patched).toContain(
      'map.lineAt(visibleBottom + 1200, QueryType.ByHeight',
    );
    expect(patched).toContain(
      'return lines * this.heightForLine(Math.max(0, (to - from - (lines - 1)) / lines));',
    );
  });

  it.each(REPLACEMENTS.map((r) => [r.name, r] as const))(
    'throws naming "%s" when its block is absent',
    (name, r) => {
      expect(() => patchViewScaler(VIEW_SOURCE.split(r.old).join(''))).toThrow(
        name,
      );
      expect(() => patchViewScaler(VIEW_SOURCE.split(r.old).join(''))).toThrow(
        'found 0',
      );
    },
  );

  it.each(REPLACEMENTS.map((r) => [r.name, r] as const))(
    'throws naming "%s" when its block occurs twice',
    (name, r) => {
      expect(() => patchViewScaler(VIEW_SOURCE + r.old)).toThrow(name);
      expect(() => patchViewScaler(VIEW_SOURCE + r.old)).toThrow('found 2');
    },
  );
});

describe('isAtDocEnd', () => {
  const STEP_LIMIT = 100;

  interface StandInTile {
    isWidget: () => boolean;
    overrideDOMText: { length: number } | null;
  }

  interface StandInNode {
    tile: StandInTile;
    parentNode: StandInNode | null;
    nextSibling: StandInNode | null;
  }

  type IsAtDocEnd = (this: { top: StandInNode }, node: StandInNode) => boolean;
  // Every step of the walk asks Tile.get once, so counting there stops a loop.
  function loadIsAtDocEnd(source: string) {
    const start = source.indexOf('    isAtDocEnd(node) {');
    const end = source.indexOf('\n    }\n', start);
    expect(start).toBeGreaterThan(-1);
    const method = source.slice(start, end + '\n    }'.length);
    const seen: StandInNode[] = [];
    const Tile = {
      get(node: StandInNode) {
        seen.push(node);
        if (seen.length > STEP_LIMIT) {
          throw new Error('step limit exceeded');
        }
        return node.tile;
      },
    };
    const isAtDocEnd = new Function(
      'Tile',
      `return ({\n${method}\n}).isAtDocEnd;`,
    )(Tile) as IsAtDocEnd;
    return { isAtDocEnd, seen };
  }

  function standIn(
    widget: boolean,
    overrideDOMText: { length: number } | null = null,
  ): StandInNode {
    return {
      tile: { isWidget: () => widget, overrideDOMText },
      parentNode: null,
      nextSibling: null,
    };
  }

  function siblings(parent: StandInNode, ...nodes: StandInNode[]) {
    nodes.forEach((node, i) => {
      node.parentNode = parent;
      node.nextSibling = nodes[i + 1] ?? null;
    });
  }

  function run(node: StandInNode, top: StandInNode) {
    const { isAtDocEnd, seen } = loadIsAtDocEnd(patchViewScaler(VIEW_SOURCE));
    return { result: isAtDocEnd.call({ top }, node), seen };
  }

  it('ends after one widget', () => {
    const [top, node, widget] = [standIn(false), standIn(false), standIn(true)];
    siblings(top, node, widget);
    expect(run(node, top).result).toBe(true);
  });

  it('looks at both of two widgets', () => {
    const top = standIn(false);
    const node = standIn(false);
    const first = standIn(true);
    const second = standIn(true);
    siblings(top, node, first, second);
    const { result, seen } = run(node, top);
    expect(result).toBe(true);
    expect(seen).toEqual([first, second]);
  });

  it('is false for a widget with text of its own', () => {
    const top = standIn(false);
    const node = standIn(false);
    siblings(top, node, standIn(true, { length: 3 }));
    expect(run(node, top).result).toBe(false);
  });

  it('is false for a widget followed by another node', () => {
    const top = standIn(false);
    const node = standIn(false);
    siblings(top, node, standIn(true), standIn(false));
    expect(run(node, top).result).toBe(false);
  });

  it('ends after a widget that follows the parent', () => {
    const top = standIn(false);
    const parent = standIn(false);
    const node = standIn(false);
    siblings(top, parent, standIn(true));
    siblings(parent, node);
    expect(run(node, top).result).toBe(true);
  });

  it('exceeds the step limit without the patch', () => {
    const top = standIn(false);
    const node = standIn(false);
    siblings(top, node, standIn(true));
    const { isAtDocEnd } = loadIsAtDocEnd(VIEW_SOURCE);
    expect(() => isAtDocEnd.call({ top }, node)).toThrow('step limit exceeded');
  });
});

describe('wrappedGapHeight', () => {
  const lineHeight = 18;
  const lineLength = 88.3;
  const heightForLine = (len: number) =>
    (1 +
      Math.max(
        0,
        Math.ceil((len - lineLength) / Math.max(1, lineLength - 5)),
      )) *
    lineHeight;

  it.each([1, 2, 10, 1000, 1000123])(
    'returns 36 * n for %i uniform 99-char lines',
    (n) => {
      expect(wrappedGapHeight(n, 100 * n - 1, heightForLine)).toBe(36 * n);
    },
  );

  it.each([
    [88, 18],
    [89, 36],
  ])('prices uniform %i-char lines at %i px each', (chars, px) => {
    for (const n of [1, 3]) {
      expect(wrappedGapHeight(n, (chars + 1) * n - 1, heightForLine)).toBe(
        px * n,
      );
    }
  });
});
