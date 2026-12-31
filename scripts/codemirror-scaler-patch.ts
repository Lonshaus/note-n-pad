// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// Upstream ViewState.measure rebuilds the height scaler only when the viewport
// changes, so a height change alone leaves the gutter on pre-measure heights.
// Remove this patch once @codemirror/view fixes that: the match then fails.
// The remaining replacements keep the viewport and the wrapped-gap height
// estimate stable so wheel scrolling stays even in documents that need the
// scaler. The constants are measured values, do not tune them.
// With a BigScaler each viewport change maps the same scrollTop to a different
// height, so the scroll anchor is corrected in every measure iteration that
// changes the viewport, not only in the ones that do not.
// Upstream reads the scroll offset before the scroll target is applied, so the
// next anchor is picked away from the target and a centered jump drifts.
// Upstream merges a point that starts before the redraw into the previous widget whatever its widget; remove 'widget continuation only for the same widget' once @codemirror/view fixes that: its match then fails.
// Upstream 6.44.4 never moves past a widget in isAtDocEnd; remove 'document end walk moves on' once a release has the fix: its match then fails.
// The four 'composed text' replacements serve the sticky's composedText: while it sets `inputState.composed`, the composed node is found from the live DOM selection and where that module says the text is, and, once it sets `waits`, the composed text stays drawn until the text changes; without it they do as upstream. Remove one when upstream no longer guesses or redraws there, or its match fails.
// A redraw that puts a new tile on an element drops AttrsDirty, so what the input method took off is never written again. Remove the two 'attributes stay dirty on reuse' replacements once a release of @codemirror/view keeps the flag: their match then fails.
const E1_OLD = `        if (viewportChange) {
            if (result & 2 /* UpdateFlag.Height */)
                result |= this.updateScaler();
            this.viewport = this.getViewport(bias, this.scrollTarget);
            result |= this.updateForViewport();
        }
`;

const E1_NEW = `        if (result & 2 /* UpdateFlag.Height */)
            result |= this.updateScaler();
        if (viewportChange) {
            this.viewport = this.getViewport(bias, this.scrollTarget);
            result |= this.updateForViewport();
        }
`;

const VIEW_MODULE = /\/@codemirror\/view\/dist\/index\.js$/;
// Same formula as the expression injected into HeightOracle.heightForGap.
export function wrappedGapHeight(
  lines: number,
  span: number,
  heightForLine: (length: number) => number,
): number {
  return lines * heightForLine(Math.max(0, (span - (lines - 1)) / lines));
}

export interface Replacement {
  name: string;
  old: string;
  new: string;
}

export const REPLACEMENTS: Replacement[] = [
  { name: 'scaler rebuild on height change', old: E1_OLD, new: E1_NEW },
  {
    name: 'viewportIsAppropriate cover margins and outer bound',
    old: `        return (from == 0 || top <= visibleTop - Math.max(10 /* VP.MinCoverMargin */, Math.min(-bias, 250 /* VP.MaxCoverMargin */))) &&
            (to == this.state.doc.length ||
                bottom >= visibleBottom + Math.max(10 /* VP.MinCoverMargin */, Math.min(bias, 250 /* VP.MaxCoverMargin */))) &&
            (top > visibleTop - 2 * 1000 /* VP.Margin */ && bottom < visibleBottom + 2 * 1000 /* VP.Margin */);
`,
    new: `        return (from == 0 || top <= visibleTop - 600) &&
            (to == this.state.doc.length ||
                bottom >= visibleBottom + 600) &&
            (top > visibleTop - 4000 && bottom < visibleBottom + 4000);
`,
  },
  {
    name: 'getViewport margins',
    old: `        let viewport = new Viewport(map.lineAt(visibleTop - marginTop * 1000 /* VP.Margin */, QueryType.ByHeight, oracle, 0, 0).from, map.lineAt(visibleBottom + (1 - marginTop) * 1000 /* VP.Margin */, QueryType.ByHeight, oracle, 0, 0).to);
`,
    new: `        let viewport = new Viewport(map.lineAt(visibleTop - 1200, QueryType.ByHeight, oracle, 0, 0).from, map.lineAt(visibleBottom + 1200, QueryType.ByHeight, oracle, 0, 0).to);
`,
  },
  {
    name: 'heightForGap wrapped estimate',
    old: `        if (this.lineWrapping)
            lines += Math.max(0, Math.ceil(((to - from) - (lines * this.lineLength * 0.5)) / this.lineLength));
        return this.lineHeight * lines;
`,
    new: `        if (this.lineWrapping)
            return lines * this.heightForLine(Math.max(0, (to - from - (lines - 1)) / lines));
        return this.lineHeight * lines;
`,
  },
  {
    name: 'scroll anchor correction on viewport change',
    old: `                if (!update.viewportChanged && this.measureRequests.length == 0) {
`,
    new: `                if (update.viewportChanged && this.viewState.scaler.scale != 1 &&
                    !this.viewState.scrollTarget && scroll == this.scrollDOM &&
                    scrollAnchorPos >= 0 && this.viewState.editorHeight) {
                    let diff = this.viewState.lineBlockAt(scrollAnchorPos).top / this.viewState.scaleY - scrollAnchorHeight / scrollScale;
                    if (diff > 1 || diff < -1) {
                        scrollOffset = scrollOffset + diff;
                        scroll.scrollTop += diff;
                        scrollAnchorHeight = -1;
                    }
                }
                if (!update.viewportChanged && this.measureRequests.length == 0) {
`,
  },
  {
    name: 'scroll offset refresh after scroll target',
    old: `                            this.docView.scrollIntoView(this.viewState.scrollTarget);
                            this.viewState.scrollTarget = null;
                            scrollAnchorHeight = -1;
`,
    new: `                            this.docView.scrollIntoView(this.viewState.scrollTarget);
                            this.viewState.scrollTarget = null;
                            scrollAnchorHeight = -1;
                            scrollOffset = this.viewState.getScrollOffset();
`,
  },
  {
    name: 'widget continuation only for the same widget',
    old: `                    if (openStart > active.length) {
                        b.continueWidget(to - from);
`,
    new: `                    let prevWidget = b.afterWidget || b.lastBlock;
                    if (openStart > active.length && prevWidget && prevWidget.isWidget() &&
                        prevWidget.widget.compare(deco.widget || (deco.block ? NullWidget.block : NullWidget.inline))) {
                        b.continueWidget(to - from);
`,
  },
  {
    name: 'document end walk moves on',
    old: `            let tile = Tile.get(next);
            if (!(tile === null || tile === void 0 ? void 0 : tile.isWidget()))
                return false;
            if (tile)
                (widgets || (widgets = [])).push(tile);
        }
`,
    new: `            let tile = Tile.get(next);
            if (!(tile === null || tile === void 0 ? void 0 : tile.isWidget()))
                return false;
            if (tile)
                (widgets || (widgets = [])).push(tile);
            cur = next;
        }
`,
  },
  {
    name: 'attributes stay dirty on reuse (MarkTile.of)',
    old: `        let tile = new MarkTile(dom || document.createElement(mark.tagName), mark);
        if (!dom)
            tile.flags |= 4 /* TileFlag.AttrsDirty */;
`,
    new: `        let had = dom && Tile.get(dom);
        let tile = new MarkTile(dom || document.createElement(mark.tagName), mark);
        if (!dom || (had && had.flags & 4 /* TileFlag.AttrsDirty */))
            tile.flags |= 4 /* TileFlag.AttrsDirty */;
`,
  },
  {
    name: 'attributes stay dirty on reuse (Tile.setDOM)',
    old: `    setDOM(dom) {
        this.dom = dom;
`,
    new: `    setDOM(dom) {
        let had = Tile.get(dom);
        if (had && had.flags & 4 /* TileFlag.AttrsDirty */)
            this.flags |= 4 /* TileFlag.AttrsDirty */;
        this.dom = dom;
`,
  },
  {
    name: 'composed text node from the live caret',
    old: `    let sel = view.observer.selectionRange;
    if (!sel.focusNode)
        return null;
    let textBefore = textNodeBefore(sel.focusNode, sel.focusOffset);
    let textAfter = textNodeAfter(sel.focusNode, sel.focusOffset);
    let textNode = textBefore || textAfter;
    if (textAfter && textBefore && textAfter.node != textBefore.node) {
`,
    new: `    let composed = view.inputState.composed, start = composed ? composed.from : -1;
    let sel = start > -1 ? getSelection(view.root) : view.observer.selectionRange;
    if (!sel.focusNode || start > -1 && !view.contentDOM.contains(sel.focusNode))
        return null;
    let textBefore = textNodeBefore(sel.focusNode, sel.focusOffset);
    let textAfter = textNodeAfter(sel.focusNode, sel.focusOffset);
    let textNode = textBefore || textAfter;
    if (start > -1 && textAfter && textBefore && textAfter.node != textBefore.node) {
        if (headPos <= start)
            textNode = textAfter;
    }
    else if (textAfter && textBefore && textAfter.node != textBefore.node) {
`,
  },
  {
    name: 'composed text position in the redraw',
    old: `        if (this.view.inputState.composing >= 0 && !this.view.observer.editContext) {
            if ((_a = this.domChanged) === null || _a === void 0 ? void 0 : _a.newSel)
`,
    new: `        if (this.view.inputState.composing >= 0 && !this.view.observer.editContext) {
            let composed = this.view.inputState.composed;
            if (composed && composed.from > -1) {
                if (this.domChanged) {
                    if (this.domChanged.newSel)
                        readCompositionAt = this.domChanged.newSel.head + composed.moved;
                }
                else {
                    let sel = getSelection(this.view.root), node = sel.focusNode;
                    if (node && this.view.contentDOM.contains(node)) {
                        let before = textNodeBefore(node, sel.focusOffset), after = textNodeAfter(node, sel.focusOffset);
                        let current = text => { let tile = Tile.get(text.node); return tile && tile.isText() && tile.text == text.node.nodeValue; };
                        if ((before || after) && (!before || current(before)) && (!after || current(after)))
                            readCompositionAt = update.changes.mapPos(this.posFromDOM(node, sel.focusOffset));
                    }
                }
            }
            else if ((_a = this.domChanged) === null || _a === void 0 ? void 0 : _a.newSel)
`,
  },
  {
    name: 'composed text stays drawn while waiting',
    old: `        this.domChanged = null;
        if (this.hasComposition) {
            let { from, to } = this.hasComposition;
            changedRanges = new ChangedRange(from, to, update.changes.mapPos(from, -1), update.changes.mapPos(to, 1))
                .addToSet(changedRanges.slice());
        }
        this.hasComposition = composition ? { from: composition.range.fromB, to: composition.range.toB } : null;
`,
    new: `        this.domChanged = null;
        let waiting = this.view.inputState.composed;
        let drawn = !composition && update.changes.empty && waiting && waiting.waits;
        if (this.hasComposition && !drawn) {
            let { from, to } = this.hasComposition;
            changedRanges = new ChangedRange(from, to, update.changes.mapPos(from, -1), update.changes.mapPos(to, 1))
                .addToSet(changedRanges.slice());
        }
        if (!drawn)
            this.hasComposition = composition ? { from: composition.range.fromB, to: composition.range.toB } : null;
`,
  },
  {
    name: 'composed text selection and node at a DOM change',
    old: `function applyDOMChange(view, domChange) {
    let change;
`,
    new: `function applyDOMChange(view, domChange) {
    let composed = view.inputState.composed;
    if (composed) {
        let read = domChange.newSel;
        composed.sel = read ? read.main : null;
        let found = read && findCompositionNode(view, read.main.head);
        composed.node = found ? { from: found.from, to: found.to } : null;
    }
    let change;
`,
  },
];

export function patchViewScaler(code: string): string {
  let out = code;
  for (const r of REPLACEMENTS) {
    const parts = out.split(r.old);
    if (parts.length !== 2) {
      throw new Error(
        `@codemirror/view scaler patch (${r.name}): expected exactly 1 match, found ${parts.length - 1}`,
      );
    }
    out = parts.join(r.new);
  }
  return out;
}

export function codemirrorScalerPatch() {
  return {
    name: 'codemirror-scaler-patch',
    transform(code: string, id: string) {
      if (!VIEW_MODULE.test(id.split('?')[0]!.replaceAll('\\', '/'))) {
        return null;
      }
      return { code: patchViewScaler(code), map: null };
    },
  };
}
