// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only

import fs from 'node:fs';
import path from 'node:path';
import { describe, expect, it } from 'vitest';
import {
  ChangeSet,
  EditorSelection,
  EditorState,
  Text,
} from '@codemirror/state';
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

describe('attributes stay dirty on reuse', () => {
  const DIRTY = 4;
  // The two methods as patched, run on stand-ins for tiles and elements.
  interface StandInTile {
    flags: number;
    dom?: StandInElement;
  }
  interface StandInElement {
    cmTile?: StandInTile;
  }

  function method(within: string, head: string): string {
    const patched = patchViewScaler(VIEW_SOURCE);
    const from = patched.indexOf(within);
    const start = patched.indexOf(head, from);
    const end = patched.indexOf('\n    }\n', start);
    expect(from).toBeGreaterThan(-1);
    expect(start).toBeGreaterThan(-1);
    return patched.slice(start, end + '\n    }'.length);
  }

  const Tile = { get: (dom: StandInElement) => dom.cmTile };
  const element = (flags: number | null): StandInElement =>
    flags === null ? {} : { cmTile: { flags } };
  const cases: [string, number | null, number][] = [
    ['a dirty tile', DIRTY, DIRTY],
    ['a clean tile', 0, 0],
    ['no tile', null, 0],
  ];

  function markTileOf() {
    class MarkTile {
      flags = 0;
      constructor(dom: StandInElement) {
        dom.cmTile = this;
      }
    }
    const source = method(
      'class MarkTile extends CompositeTile {',
      '    static of(mark, dom) {',
    ).replace('static ', '');
    const of = new Function(
      'Tile',
      'MarkTile',
      'document',
      `return ({\n${source}\n}).of;`,
    )(Tile, MarkTile, { createElement: () => element(null) }) as (
      mark: { tagName: string },
      dom?: StandInElement,
    ) => StandInTile;
    return (dom?: StandInElement) => of({ tagName: 'span' }, dom).flags;
  }

  it.each(cases)('MarkTile.of on an element with %s', (_, had, flags) => {
    expect(markTileOf()(element(had))).toBe(flags);
  });

  it('MarkTile.of with no element', () => {
    expect(markTileOf()()).toBe(DIRTY);
  });

  it.each(cases)('setDOM on an element with %s', (_, had, flags) => {
    const source = method('class Tile {', '    setDOM(dom) {');
    const { setDOM } = new Function('Tile', `return ({\n${source}\n});`)(
      Tile,
    ) as { setDOM: (this: StandInTile, dom: StandInElement) => void };
    const tile: StandInTile = { flags: 0 };
    const dom = element(had);
    setDOM.call(tile, dom);
    expect(tile.flags).toBe(flags);
    expect(tile.dom).toBe(dom);
    expect(dom.cmTile).toBe(tile);
  });
});

describe('composed text', () => {
  /** A text node, the tile of which has `drawn`. */
  interface Node {
    nodeValue: string;
    drawn: string;
    /** Set where the node has no tile, or one that is not a text. */
    tile?: 'none' | 'not text';
  }
  /** The two text nodes at a caret, either may be absent. */
  interface Caret {
    before?: Node;
    after?: Node;
    /** The offset in the node before. */
    offset: number;
  }
  const text = (nodeValue: string, drawn = nodeValue): Node => ({
    nodeValue,
    drawn,
  });
  const textNodeBefore = (caret: Caret) =>
    caret.before ? { node: caret.before, offset: caret.offset } : null;
  const textNodeAfter = (caret: Caret) =>
    caret.after ? { node: caret.after, offset: 0 } : null;
  const Tile = {
    get: (node: Node) =>
      node.tile === 'none'
        ? undefined
        : { isText: () => node.tile !== 'not text', text: node.drawn },
  };
  /** The source between `head` and `tail`, with `head`. */
  function cut(source: string, head: string, tail: string): string {
    const from = source.indexOf(head);
    const to = source.indexOf(tail, from);
    expect(from, head).toBeGreaterThan(-1);
    expect(to, tail).toBeGreaterThan(from);
    return source.slice(from, to);
  }

  type Found = { from: number; to: number; node: Node } | null;
  interface Where {
    composed?: { from: number } | null;
    /** The selection CodeMirror has on record, and the live one. */
    record: Caret | null;
    live?: Caret | null;
    outside?: boolean;
    head: number;
  }
  function find(source: string, where: Where): Found {
    const code = cut(
      source,
      'function findCompositionNode(view, headPos) {',
      'function findCompositionRange(',
    );
    const selection = (caret: Caret | null | undefined) => ({
      focusNode: caret ?? null,
      focusOffset: 0,
    });
    const run = new Function(
      'getSelection',
      'textNodeBefore',
      'textNodeAfter',
      'Tile',
      `${code}\nreturn findCompositionNode;`,
    )(
      () => selection(where.live === undefined ? where.record : where.live),
      textNodeBefore,
      textNodeAfter,
      Tile,
    ) as (view: object, head: number) => Found;
    return run(
      {
        inputState: { composed: where.composed },
        observer: { selectionRange: selection(where.record) },
        docView: { lastCompositionAfterCursor: false },
        contentDOM: { contains: () => where.outside !== true },
      },
      where.head,
    );
  }

  describe('findCompositionNode', () => {
    const before = text('ab');
    const after = text('cde');
    const both: Caret = { before, after, offset: 2 };
    const elsewhere: Caret = { before: text('xyz'), offset: 1 };
    const patched = () => patchViewScaler(VIEW_SOURCE);

    it('takes the node before a caret beyond the start', () => {
      expect(
        find(patched(), { composed: { from: 3 }, record: both, head: 5 }),
      ).toEqual({ from: 3, to: 5, node: before });
    });

    it('takes the node after a caret at the start', () => {
      expect(
        find(patched(), { composed: { from: 5 }, record: both, head: 5 }),
      ).toEqual({ from: 5, to: 8, node: after });
    });

    it('asks the live selection, not the one on record', () => {
      expect(
        find(patched(), {
          composed: { from: 0 },
          record: elsewhere,
          live: both,
          head: 5,
        }),
      ).toEqual({ from: 3, to: 5, node: before });
    });

    it('finds none with the live selection outside the content', () => {
      expect(
        find(patched(), {
          composed: { from: 0 },
          record: both,
          outside: true,
          head: 5,
        }),
      ).toBeNull();
    });

    const stale: Caret = {
      before: text('ab'),
      after: text('cdeX', 'cde'),
      offset: 2,
    };
    for (const composed of [null, undefined, { from: -1 }]) {
      it(`does as upstream with ${JSON.stringify(composed) ?? 'nothing'}`, () => {
        for (const record of [both, elsewhere, stale, null]) {
          const where: Where = {
            composed: composed ?? null,
            record,
            live: elsewhere,
            outside: true,
            head: 5,
          };
          expect(find(patched(), where)).toEqual(find(VIEW_SOURCE, where));
        }
      });
    }
  });

  describe('the position the redraw reads the composed node at', () => {
    interface Redraw {
      composed?: { from: number; moved: number } | null;
      /** As CodeMirror leaves it after reading a DOM change. */
      domChanged: { newSel: { head: number } | null } | null;
      live?: Caret | null;
      outside?: boolean;
      /** What `posFromDOM` says of the live focus. */
      at?: number;
      changes?: ChangeSet;
      selectionSet?: boolean;
    }
    function read(source: string, redraw: Redraw): number {
      const code = cut(
        source,
        '        let readCompositionAt = -1;',
        '        let composition = readCompositionAt',
      );
      const run = new Function(
        'getSelection',
        'textNodeBefore',
        'textNodeAfter',
        'Tile',
        'touchesComposition',
        `return function (update) { let _a;\n${code}\nreturn readCompositionAt; };`,
      )(
        () => ({ focusNode: redraw.live ?? null, focusOffset: 0 }),
        textNodeBefore,
        textNodeAfter,
        Tile,
        () => false,
      ) as (this: object, update: object) => number;
      return run.call(
        {
          view: {
            inputState: { composing: 1, composed: redraw.composed },
            observer: { editContext: null },
            contentDOM: { contains: () => redraw.outside !== true },
            root: {},
          },
          domChanged: redraw.domChanged,
          posFromDOM: () => redraw.at ?? 0,
        },
        {
          changes: redraw.changes ?? ChangeSet.empty(3),
          selectionSet: redraw.selectionSet ?? false,
          state: { selection: { main: { head: 9 } } },
        },
      );
    }
    const patched = () => patchViewScaler(VIEW_SOURCE);
    const composed = { from: 1, moved: 2 };

    it('is the head of the DOM change, moved', () => {
      expect(
        read(patched(), { composed, domChanged: { newSel: { head: 5 } } }),
      ).toBe(7);
    });

    it('is none for a DOM change without a selection', () => {
      expect(
        read(patched(), {
          composed,
          domChanged: { newSel: null },
          live: { before: text('abc'), offset: 1 },
          at: 1,
        }),
      ).toBe(-1);
    });

    it('is the live focus, in the new document, without a DOM change', () => {
      expect(
        read(patched(), {
          composed,
          domChanged: null,
          live: { before: text('ab'), after: text('c'), offset: 2 },
          at: 2,
          changes: ChangeSet.of({ from: 0, insert: 'xx' }, 3),
          selectionSet: true,
        }),
      ).toBe(4);
    });

    it('is none for a caret at the end with the DOM one character ahead', () => {
      // `posFromDOM` is then past the end of the document.
      expect(
        read(patched(), {
          composed,
          domChanged: null,
          live: { before: text('abcd', 'abc'), offset: 4 },
          at: 4,
        }),
      ).toBe(-1);
    });

    it('is none when the node across the caret has another text', () => {
      expect(
        read(patched(), {
          composed,
          domChanged: null,
          live: { before: text('ab'), after: text('cX', 'c'), offset: 2 },
          at: 2,
        }),
      ).toBe(-1);
    });

    const unread: [string, Caret][] = [
      ['with no text node at the focus', { offset: 0 }],
      [
        'for a text node without a tile',
        { before: { ...text('abc'), tile: 'none' }, offset: 1 },
      ],
      [
        'for a tile that is not a text',
        { before: { ...text('abc'), tile: 'not text' }, offset: 1 },
      ],
    ];
    for (const [name, live] of unread) {
      it(`is none ${name}`, () => {
        expect(
          read(patched(), { composed, domChanged: null, live, at: 1 }),
        ).toBe(-1);
      });
    }

    it('is none with the live focus outside the content', () => {
      expect(
        read(patched(), {
          composed,
          domChanged: null,
          live: { before: text('abc'), offset: 1 },
          outside: true,
          at: 1,
        }),
      ).toBe(-1);
    });

    for (const unset of [null, { from: -1, moved: 2 }]) {
      it(`is as upstream with ${JSON.stringify(unset)}`, () => {
        for (const domChanged of [
          null,
          { newSel: null },
          { newSel: { head: 5 } },
        ]) {
          for (const selectionSet of [false, true]) {
            const redraw: Redraw = {
              composed: unset,
              domChanged,
              selectionSet,
              live: { before: text('abc'), offset: 1 },
              at: 1,
            };
            expect(read(patched(), redraw)).toBe(read(VIEW_SOURCE, redraw));
          }
        }
      });
    }
  });

  describe('the composed text as it stays drawn', () => {
    interface Range {
      from: number;
      to: number;
    }
    interface Update {
      composed?: { waits: boolean } | null;
      drawn: Range | null;
      changes?: ChangeSet;
      /** A composition found by this update. */
      found?: Range;
    }
    /** `hasComposition` after the update, and the ranges it redraws. */
    function run(source: string, update: Update) {
      const code = cut(
        source,
        '        let composition = readCompositionAt',
        '        // When the DOM nodes around the selection',
      );
      const redrawn: Range[] = [];
      class ChangedRange {
        readonly from: number;
        readonly to: number;
        constructor(from: number, to: number) {
          this.from = from;
          this.to = to;
        }
        addToSet(set: Range[]): Range[] {
          redrawn.push({ from: this.from, to: this.to });
          return set;
        }
      }
      const apply = new Function(
        'ChangedRange',
        'findCompositionRange',
        `return function (update) { let changedRanges = [], readCompositionAt = this.at;\n${code}\n};`,
      )(ChangedRange, () => ({
        range: { fromB: update.found!.from, toB: update.found!.to },
      })) as (this: object, update: object) => void;
      const view = {
        view: { inputState: { composed: update.composed } },
        hasComposition: update.drawn,
        domChanged: {},
        at: update.found ? 1 : -1,
      };
      apply.call(view, { changes: update.changes ?? ChangeSet.empty(9) });
      expect(view.domChanged).toBeNull();
      return { drawn: view.hasComposition, redrawn };
    }
    const patched = () => patchViewScaler(VIEW_SOURCE);
    const drawn = { from: 1, to: 3 };
    const waiting = { waits: true };

    it('is kept while waiting, through an update without changes', () => {
      expect(run(patched(), { composed: waiting, drawn })).toEqual({
        drawn,
        redrawn: [],
      });
      expect(run(patched(), { composed: waiting, drawn: null })).toEqual({
        drawn: null,
        redrawn: [],
      });
    });

    it('is dropped with a change', () => {
      const changes = ChangeSet.of({ from: 0, insert: 'x' }, 9);
      expect(
        run(patched(), { composed: waiting, drawn, changes }),
      ).toMatchObject({ drawn: null, redrawn: [{ from: 1, to: 3 }] });
    });

    it('gives way to a composition that is found', () => {
      const found = { from: 4, to: 6 };
      expect(run(patched(), { composed: waiting, drawn, found })).toMatchObject(
        { drawn: found, redrawn: [drawn] },
      );
    });

    for (const composed of [null, undefined, { waits: false }]) {
      it(`is as upstream with ${JSON.stringify(composed) ?? 'nothing'}`, () => {
        const update = { composed: composed ?? null, drawn };
        expect(run(patched(), update)).toEqual(run(VIEW_SOURCE, update));
        expect(run(patched(), update).drawn).toBeNull();
      });
    }
  });

  describe('at a DOM change', () => {
    interface Composed {
      sel: unknown;
      node: unknown;
    }
    /** The patched `applyDOMChange` on a note of one `あ` with the caret after
     *  it, the DOM having `typed` in its place; `head` is the DOM's caret, null
     *  when it was not read, and `found` whether there is a composed node. */
    function change(
      typed: string,
      head: number | null,
      composed: Composed | null,
      found = true,
    ): { selection: number | undefined } {
      const source = patchViewScaler(VIEW_SOURCE);
      const code = [
        cut(
          source,
          'function applyDOMChange(view, domChange) {',
          'function applyDOMChangeInner(',
        ),
        cut(source, 'function findDiff(', 'function selectionPoints('),
        cut(source, 'function sameSelPos(', '\n}\n') + '\n}',
      ].join('\n');
      let applied: { main: { head: number } } | undefined;
      const run = new Function(
        'browser',
        'EditorSelection',
        'Text',
        'LineBreakPlaceholder',
        'editable',
        'applyDOMChangeInner',
        'findCompositionNode',
        `${code}\nreturn applyDOMChange;`,
      )(
        { mac: true, android: false, chrome: false },
        EditorSelection,
        Text,
        '\uffff',
        null,
        (_view: unknown, _change: unknown, newSel: typeof applied) => {
          applied = newSel;
          return true;
        },
        (_view: unknown, headPos: number) =>
          found ? { from: headPos - typed.length, to: headPos } : null,
      ) as (view: object, domChange: object) => boolean;
      run(
        {
          state: EditorState.create({
            doc: 'あ',
            selection: EditorSelection.cursor(1),
          }),
          inputState: { lastKeyTime: 0, lastKeyCode: 0, composed },
          contentDOM: { getAttribute: () => 'off' },
        },
        {
          bounds: { from: 0, to: 1 },
          text: typed,
          newSel: head === null ? null : EditorSelection.single(head),
          typeOver: false,
        },
      );
      return { selection: applied?.main.head };
    }

    it('keeps the selection as read and the node at its head', () => {
      const composed: Composed = { sel: null, node: null };
      change('あい', 2, composed);
      expect(composed.sel).toMatchObject({ anchor: 2, head: 2 });
      expect(composed.node).toEqual({ from: 0, to: 2 });
    });

    it('keeps it before `. ` is taken for the double-space shortcut', () => {
      const composed: Composed = { sel: null, node: null };
      const { selection } = change('. あ', 3, composed);
      // CodeMirror puts its own selection one back.
      expect(selection).toBe(2);
      expect(composed.sel).toMatchObject({ anchor: 3, head: 3 });
      expect(composed.node).toEqual({ from: 0, to: 3 });
    });

    it('has neither for a change read without a selection', () => {
      const composed: Composed = { sel: 'before', node: 'before' };
      change('あい', null, composed);
      expect(composed).toEqual({ sel: null, node: null });
    });

    it('has no node where none is found', () => {
      const composed: Composed = { sel: null, node: 'before' };
      change('あい', 2, composed, false);
      expect(composed.sel).toMatchObject({ anchor: 2, head: 2 });
      expect(composed.node).toBeNull();
    });

    it('does nothing without a session', () => {
      expect(change('あい', 2, null).selection).toBe(2);
    });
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
