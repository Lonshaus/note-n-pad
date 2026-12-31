// Copyright © 2026 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// Source checks for what the editor component puts in a sticky note. It is not
// mounted in these tests, so the wiring is read from its file.

import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';
import { EditorState } from '@codemirror/state';
import { en } from '../i18n/en';
import { ja } from '../i18n/ja';
import { zhTW } from '../i18n/zh-TW';
import { clipboardHandlers } from './clipboardHandlers';
import { LIST_GAP } from './place';

const here = dirname(fileURLToPath(import.meta.url));
/** A component's source without its comments. */
const source = (...path: string[]): string =>
  readFileSync(join(here, '..', '..', ...path), 'utf8')
    .replace(/^\s*\/\/.*$/gm, '')
    .replace(/<!--[\s\S]*?-->/g, '');
const editor = source('lib', 'editor', 'Editor.svelte');
const shell = source('lib', 'editor', 'EditorShell.svelte');
const sticky = source('StickyApp.svelte');
const tool = source('lib', 'sticky', 'FormatTool.svelte');
/** The style rules of a component, each under its selectors. */
function rules(component: string): Map<string, string> {
  const style = component
    .slice(component.indexOf('<style>') + '<style>'.length)
    .replace('</style>', '')
    .replace(/\/\*[\s\S]*?\*\//g, '');
  return new Map(
    [...style.matchAll(/([^{}]+)\{([^{}]*)\}/g)].map(([, selectors, body]) => [
      selectors!
        .split(',')
        .map((selector) => selector.trim())
        .join(', '),
      body!,
    ]),
  );
}
/** The text of the function whose declaration starts with `head`, up to the
 *  closing brace at the same indent. */
function body(head: string): string {
  const at = editor.indexOf(head);
  expect(at, head).toBeGreaterThan(-1);
  const indent = /^ */.exec(editor.slice(editor.lastIndexOf('\n', at) + 1))![0];
  const end = editor.indexOf(`\n${indent}}`, at);
  expect(end, head).toBeGreaterThan(-1);
  return editor.slice(at, end);
}

describe("the sticky's editor", () => {
  it('follows the format in both editions', () => {
    const sticky = body('function stickyExtension(): Extension {');
    for (const part of [
      'formatField.init(',
      'formatHistory,',
      'editFilter,',
      'dragTracking,',
      'keepUpright,',
      'viewWatch,',
      'composedText,',
      'fullCompartment.of(fullExtension(isLite())),',
    ]) {
      expect(sticky).toContain(part);
    }
    expect(editor).toMatch(/minimalSetup,\s*stickyExtension\(\),/);
  });

  it("starts from the note's format, cleaned", () => {
    expect(body('function stickyExtension(): Extension {')).toMatch(
      /formatField\.init\(\(\) => cleanFormat\(format, value\.length\)\),/,
    );
  });

  it('draws formats and lists in the full version', () => {
    expect(body('function fullExtension(lite: boolean): Extension {')).toMatch(
      /return lite\s*\? \[\]\s*: \[\s*fullFeatures\.of\(true\),\s*formatDrawing,\s*listExtension,\s*redrawAfterComposition,\s*\];/,
    );
  });

  it('takes a composition ahead of every other extension', () => {
    expect(source('lib', 'sticky', 'composedText.ts')).toMatch(
      /export const composedText: Extension = Prec\.highest\(\[\s*plugin,\s*EditorView\.inputHandler\.of\(\s*\(view\) => view\.plugin\(plugin\)\?\.take\(true\) \?\? false,?\s*\),\s*EditorView\.domEventObservers\(composedObservers\),\s*\]\);/,
    );
  });

  it('writes the composed text before a paste from the menu', () => {
    expect(editor).toMatch(
      /registerPasteTarget\(v, \(text\) => \{\s*settleComposed\(v\);\s*paste\.pasteText\(STICKY_KEY, v\.state, text\);/,
    );
  });

  it('ends a composition before the phrases set the state anew', () => {
    expect(editor).toMatch(
      /if \(view !== undefined && sig !== appliedPhrases\) \{\s*void applyPhrases\(view, ext, sig\);/,
    );
    const apply = body('async function applyPhrases(');
    // A composition is ended first, and a waiting one is left to a microtask.
    expect(apply).toMatch(
      /const composing = shown\.compositionStarted;\s*const waits = !composing && composedWaits\(shown\);\s*if \(composing\) \{\s*if \(shown\.root\.activeElement === shown\.contentDOM\) \{\s*phraseFocus = true;\s*\}\s*await settleViewComposition\(shown\);\s*\} else if \(waits\) \{\s*await Promise\.resolve\(\);\s*\}/,
    );
    expect(apply).toMatch(
      /if \(sig === cmPhraseSignature\(\) && sig !== appliedPhrases\) \{\s*if \(composing \|\| waits\) \{\s*settleComposed\(shown\);\s*\}\s*appliedPhrases = sig;[\s\S]*shown\.dispatch\(\{ effects: phraseCompartment\.reconfigure\(ext\) \}\);/,
    );
  });

  it('gives the focus back on every way out for the shown view', () => {
    const apply = body('async function applyPhrases(');
    // Kept beyond one call, so that the first to come to its end gives it back.
    expect(editor).toMatch(/\n  let phraseFocus = false;\n/);
    expect(apply).not.toContain('let phraseFocus');
    // The one early way out is for a view no longer shown.
    expect(apply.match(/return/g)).toHaveLength(1);
    expect(apply).toMatch(
      /if \(view !== shown\) \{\s*phraseFocus = false;\s*return;\s*\}/,
    );
    // Outside the branch that applies the phrases, at the end.
    expect(apply).toMatch(
      /\n    \}\s*if \(phraseFocus\) \{\s*phraseFocus = false;\s*refocusEditor\(\);\s*\}$/,
    );
    expect(apply).not.toContain('focus();');
  });

  it('puts the scroll position back after the phrases', () => {
    expect(body('async function applyPhrases(')).toMatch(
      /const top = shown\.scrollDOM\.scrollTop;\s*shown\.dispatch\([^;]*;\s*requestAnimationFrame\(\(\) => \{\s*shown\.scrollDOM\.scrollTop = top;/,
    );
  });

  it('writes the composed text before Undo, Redo and Cut of the menu', () => {
    for (const command of ['undo(view);', 'redo(view);']) {
      expect(sticky).toContain(`settleComposed(view);\n            ${command}`);
    }
    expect(sticky).toMatch(
      /case 'cut':\s*settleComposed\(view\);\s*void editorCut\(view\);/,
    );
  });

  it('takes the format of a drag along, and of a drop in', () => {
    expect(source('lib', 'sticky', 'editFilter.ts')).toContain(
      'EditorView.domEventHandlers(dragHandlers),',
    );
  });

  it('follows the edition while a note is open', () => {
    expect(editor).toMatch(
      /\$effect\(\(\) => \{\s*const ext = fullExtension\(isLite\(\)\);\s*if \(view !== undefined && minimal\) \{\s*view\.dispatch\(\{ effects: fullCompartment\.reconfigure\(ext\) \}\);/,
    );
  });

  it('reports the format after a change and after a cancelled composition', () => {
    expect(editor).toMatch(
      /compositionCancel\(isUndoKey, \(v\) => \{\s*onchange\(v\.state\.doc\.toString\(\)\);\s*if \(minimal\) \{\s*reportFormat\(v\.state\);/,
    );
    const listener = body('EditorView.updateListener.of((update) => {');
    expect(listener).toMatch(
      /update\.startState\.field\(formatField, false\) !==\s*update\.state\.field\(formatField, false\)\s*\) \{\s*reportFormat\(update\.state\);/,
    );
    expect(body('function reportFormat(state: EditorState): void {')).toContain(
      'onformat?.(storedFormat(state.field(formatField)));',
    );
  });

  it('takes the focus back after a paste lock that found it over the note', () => {
    const lock = body(
      'showLock: (id: string, lock: PasteLock | undefined) => {',
    );
    expect(lock).toMatch(
      /const active = document\.activeElement;\s*const unheld =\s*!document\.hasFocus\(\) && \(active === null \|\| active === document\.body\);/,
    );
    expect(lock).toMatch(
      /if \(\s*lock !== undefined &&\s*view !== undefined &&\s*\(active === view\.contentDOM \|\|\s*active\?\.closest\('\.format-tool'\) \|\|\s*unheld\)\s*\) \{\s*refocusIds\.add\(id\);/,
    );
    expect(body('function refocusEditor(): void {')).toContain(
      'keepingScroll(shown.scrollDOM, () => shown.focus());',
    );
  });

  it('takes it as the lock comes off, once no dialog is over the note', () => {
    expect(
      body('showLock: (id: string, lock: PasteLock | undefined) => {'),
    ).toMatch(
      /if \(lock === undefined && refocusIds\.delete\(id\)\) \{\s*setTimeout\(\(\) => \{\s*whenNoModal\(refocusEditor\);\s*\}, 0\);\s*\}/,
    );
    const refocus = body('function refocusEditor(): void {');
    expect(refocus).toContain('const active = document.activeElement;');
    expect(refocus).toMatch(
      /focusOnBody: active === null \|\| active === document\.body,\s*modalOpen: isModalOpen\(\),/,
    );
  });

  it('offers its own clipboard handlers to what is drawn beside it', () => {
    expect(body('function onPaste(')).toContain(
      'return paste.onPaste(STICKY_KEY, v, event);',
    );
    expect(editor).toContain(
      'const onClipboard = { paste: onPaste, copy: onCopy, cut: onCopy };',
    );
    expect(editor).toMatch(
      /EditorView\.domEventHandlers\(onClipboard\),\s*clipboardHandlers\.of\(onClipboard\),/,
    );
    const offered = {
      paste: () => true,
      copy: () => true,
      cut: () => true,
    };
    const state = EditorState.create({
      extensions: clipboardHandlers.of(offered),
    });
    expect(state.facet(clipboardHandlers)).toBe(offered);
    expect(EditorState.create().facet(clipboardHandlers)).toBeUndefined();
  });

  it("copies and cuts with the format in the sticky's own handlers", () => {
    expect(editor).toContain('copy: onCopy, cut: onCopy');
    // Recorded before a cut takes the line away.
    expect(body('function onCopy(')).toMatch(
      /rememberCopy\(v\.state\);\s*return v\.state\.facet\(fullFeatures\) && copyWithFormat\(v, event\);/,
    );
  });
});

describe('the way to the editor and back', () => {
  it('is passed through by the shell', () => {
    const tag = /<Editor\b[\s\S]*?\/>/.exec(shell)?.[0];
    expect(tag).toMatch(/\s\{format\}\s/);
    expect(tag).toMatch(/\s\{onformat\}\s/);
  });

  it('loads and stores the format of the note', () => {
    const tag = /<EditorShell\b[\s\S]*?\/>/.exec(sticky)?.[0];
    expect(tag).toMatch(
      /\sformat=\{stickyNote\.note\.sticky_format \?\? null\}\s/,
    );
    expect(tag).toMatch(
      /\sonformat=\{\(format\) => stickyNote\.updateFormat\(format\)\}\s/,
    );
  });

  it('gets the focus back with the window, by the view', () => {
    expect(sticky).toMatch(
      /win\.onFocusChanged\(\(\{ payload: focused \}\) => \{\s*if \(focused\) \{\s*if \(editorView !== null\) \{\s*windowFocused\(editorView, showModal\);\s*\} else \{\s*focusEditorIfIdle\(editorView, showModal\);\s*\}\s*\} else \{\s*showSwatches = false;\s*showPinMenu = false;/,
    );
  });

  it('has the format tool once there is a view', () => {
    expect(sticky).toMatch(
      /\{#if editorView !== null\}\s*<FormatTool view=\{editorView\} \/>\s*\{\/if\}/,
    );
  });
});

describe('the markers as drawn', () => {
  const marker = (selector: string): string =>
    rules(editor).get(`.editor.minimal :global(${selector}`) ?? '';

  it('has a plain pointer over a checkbox', () => {
    expect(marker('.cm-list-check)')).toMatch(/\scursor: default;/);
  });

  it('rounds a small checkbox by the share of its side', () => {
    expect(marker('.cm-list-check)::before')).toMatch(
      /\sborder-radius: min\(3px, 0\.2715em\);/,
    );
  });

  it('keeps the hidden characters as wide ticked or not', () => {
    const hidden =
      rules(editor).get(
        '.editor.minimal :global(.cm-list-check), .editor.minimal :global(.cm-list-check *)',
      ) ?? '';
    for (const declaration of [
      /\sfont-family: ui-monospace, Menlo, Consolas, monospace !important;/,
      /\sline-height: 0;/,
      /\sletter-spacing: calc\(0\.2em - 1ch\);/,
    ]) {
      expect(hidden).toMatch(declaration);
    }
  });

  it('look the same whatever the format of the line', () => {
    for (const selector of [
      '.cm-list-bullet)::before',
      '.cm-list-check)::before',
    ]) {
      expect(marker(selector), selector).toMatch(/\sfont-weight: normal;/);
      expect(marker(selector), selector).toMatch(/\sfont-style: normal;/);
    }
  });
});

describe('the bullet as drawn', () => {
  const rule = (selectors: string): string =>
    rules(editor).get(selectors) ?? '';

  it('stands in the line, on the baseline', () => {
    const drawn = rule('.editor.minimal :global(.cm-list-bullet)::before');
    for (const declaration of [
      /\sdisplay: inline-block;/,
      /\swidth: 0;/,
      /\sline-height: 0;/,
    ]) {
      expect(drawn).toMatch(declaration);
    }
    expect(drawn).not.toMatch(/position:|left:/);
  });

  it('gives the line none of its height', () => {
    expect(
      rule(
        '.editor.minimal :global(.cm-list-bullet), .editor.minimal :global(.cm-list-bullet *)',
      ),
    ).toMatch(/\sline-height: 0;/);
  });
});

describe('the toolbar beside a panel', () => {
  it('is placed in the box of the text, its lists in the whole area', () => {
    expect(tool).toMatch(
      /const scroller = view\.scrollDOM\.getBoundingClientRect\(\);/,
    );
    expect(tool).toMatch(
      /text: \{\s*left: scroller\.left - box\.left,\s*top: scroller\.top - box\.top,\s*width: scroller\.width,\s*height: scroller\.height,\s*\},/,
    );
    expect(tool).toContain('area: { width: box.width, height: box.height },');
    expect(tool).toContain(
      ': placeToolIn(shown.caret, { width, height }, shown.text),',
    );
  });

  it('looks again when a panel opens or closes', () => {
    expect(tool).toContain('resized.observe(view.scrollDOM);');
  });

  it("lies over CodeMirror's panels", () => {
    expect(rules(tool).get('.format-tool')).toMatch(/\sz-index: 301;/);
    expect(tool).toMatch(/\/\*[^*]*\b300\b[^*]*\*\/\s*z-index: 301;/);
  });
});

describe("the font button's name of the system font", () => {
  const seeds = import.meta.glob<{ strings: Record<string, string> }>(
    '../../../src-tauri/resources/locales/*.json',
    { eager: true, import: 'default' },
  );
  const KEY = 'sticky.format.systemFontShort';

  it('is used by the button alone', () => {
    expect(tool).toMatch(
      /const fontLabel = \$derived\(\s*shown === null \|\| shown\.font === null\s*\? '—'\s*: shown\.font \|\| t\('sticky\.format\.systemFontShort'\),\s*\);/,
    );
    expect(tool).toContain(
      "name === '' ? t('sticky.format.systemFont') : name;",
    );
    expect(tool.match(/systemFontShort/g)).toHaveLength(1);
    expect(source('SettingsApp.svelte')).not.toContain('systemFontShort');
  });

  it('is the agreed one in every language', () => {
    expect([en[KEY], zhTW[KEY], ja[KEY]]).toEqual([
      'System font',
      '系統字型',
      'システム',
    ]);
    const agreed: Record<string, string> = {
      de: 'System',
      es: 'Sistema',
      fr: 'Système',
      it: 'Sistema',
      ko: '시스템',
      pl: 'Systemowa',
      'pt-BR': 'Sistema',
      ru: 'Система',
      th: 'ระบบ',
      tr: 'Sistem',
      vi: 'Hệ thống',
    };
    expect(Object.keys(seeds)).toHaveLength(12);
    for (const [path, seed] of Object.entries(seeds)) {
      const language = path.slice(path.lastIndexOf('/') + 1, -'.json'.length);
      // The one language not listed repeats its full text. Booleans only, so a
      // failure prints none of the strings.
      const expected =
        agreed[language] ?? seed.strings['sticky.format.systemFont'];
      expect(seed.strings[KEY] === expected, path).toBe(true);
    }
  });

  it('fits the button', () => {
    const labels = [
      en[KEY],
      zhTW[KEY],
      ja[KEY],
      ...Object.values(seeds).map((seed) => seed.strings[KEY]!),
    ];
    labels.forEach((label, i) => {
      const wide = /[\u3000-\u9fff\uac00-\ud7af\uff00-\uff60]/.test(label);
      expect([...label].length <= (wide ? 7 : 12), String(i)).toBe(true);
    });
  });
});

describe('the toolbar', () => {
  const markup = tool.slice(
    tool.indexOf('{#if placement !== null'),
    tool.indexOf('<style>'),
  );
  /** The text of the script's function `name`. */
  const fn = (name: string): string => {
    const at = tool.search(
      new RegExp(`(function ${name}\\(|const ${name} = )`),
    );
    expect(at, name).toBeGreaterThan(-1);
    return tool.slice(at, tool.indexOf('\n  }', at) + 4);
  };
  it('has its buttons in order, in a row that stays with an open list', () => {
    const at = [
      '<div class="row">',
      "pressList('font'",
      "pressList('size'",
      "toggledAttr('bold'",
      "toggledAttr('italic'",
      '{#each LIST_BUTTONS',
      '{#if open !== null && list !== null}',
      "class={['list-box'",
    ].map((part) => markup.indexOf(part));
    expect(at.every((i) => i > -1)).toBe(true);
    expect(at).toEqual([...at].sort((a, b) => a - b));
    // Nothing about an open list comes before the row.
    expect(markup.slice(0, at[0])).not.toMatch(/\{#if open|\{:else/);
    expect(tool).toMatch(
      /const LIST_BUTTONS[^=]*= \[\s*\{ kind: 'bullet'[^}]*\},\s*\{ kind: 'number'[^}]*\},\s*\{ kind: 'check'/,
    );
  });

  it('holds the row and the list in its one root', () => {
    expect(tool.match(/bind:this=/g)).toHaveLength(1);
    const start = markup.indexOf('class="format-tool"');
    const end = markup.lastIndexOf('\n  </div>\n{/if}');
    expect(start).toBeGreaterThan(-1);
    for (const part of ['<div class="row">', "class={['list-box'"]) {
      const at = markup.indexOf(part);
      expect(at > start && at < end, part).toBe(true);
    }
    // No other element at the root's own depth.
    expect(markup.match(/^ {2}<\/?div/gm)).toEqual(['  <div', '  </div']);
  });

  it('sets bold and italic by the toggle rule, as commands', () => {
    for (const name of ['bold', 'italic']) {
      expect(markup).toMatch(
        new RegExp(
          `setAttr\\(toggledAttr\\('${name}', shown\\?\\.${name} \\?\\? null\\), 'command'\\)`,
        ),
      );
    }
  });

  it('closes a list after a choice or a command', () => {
    expect(fn('run')).toContain('open = afterAction(open, action).open;');
    expect(markup).toContain("run(toggleList(view.state, kind), 'command')");
    expect(markup).toContain("setAttr({ font: name }, 'choice')");
    expect(markup).toContain("setAttr({ size }, 'choice')");
    expect(fn('refresh')).toContain("open = afterAction(open, 'hide').open;");
  });

  it('places the list by its button and constants, not by its size', () => {
    expect(tool).toMatch(
      /placeList\(\s*\{ top: placement\.top, height \},\s*placement\.left \+ buttonOffset,\s*LIST_WIDTH\[open\],\s*shown\.area,\s*\)/,
    );
    expect(fn('pressList')).toContain('buttonOffset = button.offsetLeft;');
    // The row alone is measured.
    expect(tool.match(/bind:offset\w+=\{\w+\}/g)).toEqual([
      'bind:offsetWidth={width}',
      'bind:offsetHeight={height}',
    ]);
    expect(markup.indexOf('bind:offsetHeight')).toBeLessThan(
      markup.indexOf('<div class="row">'),
    );
    expect(markup).toContain('style:left="{list.left - placement.left}px"');
    expect(markup).toContain('style:max-height="{list.maxHeight}px"');
    for (const [edge, side] of [
      ['top', 'below'],
      ['bottom', 'above'],
    ]) {
      expect(markup).toContain(
        `style:${edge}={list.side === '${side}' ? 'calc(100% + ${LIST_GAP}px)' : null}`,
      );
    }
  });

  it('has the constants of the widths its style sets', () => {
    const [, font, size] =
      /const LIST_WIDTH[^=]*= \{ font: (\d+), size: (\d+) \};/.exec(tool) ?? [];
    expect([font, size]).toEqual(['186', '62']);
    const style = rules(tool);
    expect(style.get('.list-box.fonts')).toContain(`width: ${font}px;`);
    expect(style.get('.list-box.sizes')).toContain(`width: ${size}px;`);
    expect(style.get('.list-box')).toContain('box-sizing: border-box;');
  });

  it('gives the focus back only from the toolbar or nowhere', () => {
    expect(fn('giveBackFocus')).toMatch(
      /if \(returnsFocus\(document\.activeElement, root\)\) \{\s*keepingScroll\(view\.scrollDOM, \(\) =>\s*focusEditorIfIdle\(view, isModalOpen\(\)\),?\s*\);/,
    );
  });

  it('gives the focus back on a press it holds', () => {
    expect(markup).toMatch(
      /onmousedown=\{\(e\) => \{\s*if \(holdsPress\(e\.target as Element\)\) \{\s*e\.preventDefault\(\);\s*giveBackFocus\(\);\s*\}\s*\}\}/,
    );
  });

  it('moves no focus for a list button, and keeps the button', () => {
    expect(fn('pressList')).not.toMatch(/giveBackFocus|focus\(|focusEditor/);
    expect(fn('pressList')).toMatch(
      /if \(next !== null\) \{\s*buttonOffset = button\.offsetLeft;\s*listButton = button;\s*\}/,
    );
  });

  it('decides the focus before a list closes, and does what was decided', () => {
    expect(fn('run')).toMatch(
      /const next = focusAfter\(\s*action,\s*root\?\.contains\(document\.activeElement\) === true,\s*\);\s*open = afterAction\(open, action\)\.open;/,
    );
    expect(fn('run')).toMatch(
      /if \(next === 'editor'\) \{\s*keepingScroll\(view\.scrollDOM, \(\) => view\.focus\(\)\);\s*\} else if \(next === 'listButton'\) \{\s*listButton\?\.focus\(\{ preventScroll: true \}\);\s*\}/,
    );
    // Nothing else there touches the focus.
    expect(fn('run').match(/focus\(/g)).toHaveLength(2);
  });

  it('scrolls to the current entry on opening and when the families arrive', () => {
    expect(markup).toContain('<div class="list" {@attach showCurrentFont}>');
    expect(markup).toContain('<div class="list" {@attach showCurrent}>');
    expect(fn('showCurrentFont')).toMatch(
      /void families;\s*showCurrent\(scroller\);/,
    );
    expect(fn('showCurrent')).toContain(
      "scroller.querySelector<HTMLElement>('.current')",
    );
    // In the middle of the list.
    expect(fn('showCurrent')).toMatch(
      /scroller\.scrollTop =\s*current\.offsetTop - \(scroller\.clientHeight - current\.offsetHeight\) \/ 2;/,
    );
    // Where the entries' own offsets count from.
    expect(rules(tool).get('.list')).toContain('position: relative;');
  });

  it('gives the focus back as it goes, before its elements are removed', () => {
    expect(fn('refresh')).toMatch(
      /const next = read\(\);[^=]*if \(\s*next === null &&\s*holdsFocus\(document\.activeElement, root, document\.hasFocus\(\)\)\s*\) \{\s*giveBackFocus\(\);\s*\}/,
    );
    expect(fn('refresh').indexOf('giveBackFocus()')).toBeLessThan(
      fn('refresh').indexOf('shown = next;'),
    );
    // Nothing else takes the elements down.
    expect(tool.match(/(?<!let )\bshown = /g)).toHaveLength(1);
  });

  it('hands on a focus that arrives at the toolbar', () => {
    expect(markup).toMatch(
      /onfocusin=\{\(e\) => \{\s*if \(passesFocusOn\(e\.target as Element\)\) \{\s*giveBackFocus\(\);/,
    );
    // On the root, so from any part of the toolbar.
    expect(markup.indexOf('onfocusin=')).toBeLessThan(
      markup.indexOf('<div class="row">'),
    );
  });

  it('takes the focus after a dialog that hid it, if nothing has it', () => {
    expect(fn('refresh')).toMatch(
      /if \(next === null && shown !== null && isModalOpen\(\)\) \{\s*whenNoModal\(\(\) => takeUnheldFocus\(view\)\);\s*\}\s*shown = next;/,
    );
  });

  it('opens the list of its button, scrollable', () => {
    expect(fn('pressList')).toContain('open = next;');
    const list = rules(tool).get('.list');
    expect(list).toContain('overflow-y: auto;');
    expect(list).toContain('min-height: 0;');
  });

  it('reads bold and italic each as itself', () => {
    expect(fn('read')).toMatch(/bold: values\.bold,\s*italic: values\.italic,/);
  });

  it('asks every condition whether it shows', () => {
    expect(fn('read')).toMatch(
      /const \{ mouseDown, dismissed \} = events\.state\(\);\s*const shows = toolShows\(\{\s*full: !isLite\(\),\s*selected: !main\.empty,\s*mouseDown,\s*composing: view\.compositionStarted,\s*locked: pasteLocks\.has\(STICKY_KEY\) \|\| state\.readOnly,\s*dialog: isModalOpen\(\),\s*dismissed,\s*inSight: inSight\(coords, scroller\),\s*\}\);/,
    );
  });

  it('listens from when it is mounted until it goes', () => {
    const mounted = tool.slice(tool.indexOf('onMount(() => {'));
    expect(mounted).toMatch(
      /events = watchTool\(\s*\{\s*document,\s*window,\s*scroller: view\.scrollDOM,\s*inTool: \(target\) => root\?\.contains\(target as Node\) === true,\s*inEditor: \(target\) => view\.dom\.contains\(target as Node\),\s*inContent: \(target\) => view\.contentDOM\.contains\(target as Node\),\s*focused: \(\) => document\.activeElement,\s*\},\s*\{\s*schedule,\s*refresh,\s*giveBackFocus,\s*clipboard: \(event\) => handOver\(event, view\),/,
    );
    expect(mounted).toMatch(
      /escape: \(event\) =>\s*escapeTool\(event, \{\s*shown: shown !== null,\s*dialog: isModalOpen\(\),\s*open,\s*setOpen: \(next\) => \(open = next\),\s*giveBackFocus,\s*\}\),/,
    );
    expect(mounted.indexOf('watchTool(')).toBeLessThan(
      mounted.indexOf('watchView('),
    );
    expect(mounted).toMatch(
      /watchView\(view, \(update\) => \{\s*if \(!update\.startState\.selection\.eq\(update\.state\.selection\)\) \{\s*events\.selectionChanged\(\);\s*\}\s*schedule\(\);\s*\}\);/,
    );
    expect(mounted).toContain('resized.observe(view.dom);');
    expect(mounted).toMatch(
      /return \(\) => \{\s*unwatch\(\);\s*events\.stop\(\);/,
    );
  });

  it('looks once as it is mounted', () => {
    expect(tool).toMatch(/resized\.observe\(view\.dom\);\s*schedule\(\);/);
  });

  it('watches no size and waits for no frame once it goes', () => {
    const cleanup = tool.slice(
      tool.indexOf('return () => {\n      unwatch();'),
    );
    expect(cleanup).toContain('resized.disconnect();');
    // No frame is left booked, so a later look is not taken for one.
    expect(cleanup).toMatch(/cancelAnimationFrame\(frame\);\s*frame = 0;/);
  });

  it('looks again after a command or a choice', () => {
    expect(fn('run')).toMatch(
      /listButton\?\.focus\(\{ preventScroll: true \}\);\s*\}\s*schedule\(\);\s*\}/,
    );
  });

  it('can take the focus itself, out of the order of Tab', () => {
    expect(markup).toMatch(
      /class="format-tool"\s*role="toolbar"\s*tabindex="-1"/,
    );
  });

  it('dispatches the command it is given', () => {
    expect(fn('run')).toMatch(
      /if \(spec !== null\) \{\s*view\.dispatch\(spec\);\s*\}/,
    );
  });

  it('says what its buttons do and are', () => {
    expect(markup.match(/aria-haspopup="true"/g)).toHaveLength(2);
    for (const attribute of [
      "aria-expanded={open === 'font'}",
      "aria-expanded={open === 'size'}",
      'aria-pressed={shown.bold === true}',
      'aria-pressed={shown.italic === true}',
      'aria-pressed={shown.lists[kind]}',
      "aria-label={t('sticky.format.bold')}",
      "aria-label={t('sticky.format.italic')}",
      "title={t('sticky.format.bold')}",
      "title={t('sticky.format.italic')}",
      "class={['tool-btn icon', { current: shown.bold === true }]}",
      "class={['tool-btn icon', { current: shown.italic === true }]}",
    ]) {
      expect(markup).toContain(attribute);
    }
  });
});

describe('the texts for bold and italic', () => {
  const seeds = import.meta.glob<{ strings: Record<string, string> }>(
    '../../../src-tauri/resources/locales/*.json',
    { eager: true, import: 'default' },
  );

  it('are the agreed ones in the built-in languages', () => {
    expect(
      [en, ja, zhTW].map((strings) => [
        strings['sticky.format.bold'],
        strings['sticky.format.italic'],
        strings['edition.row.stickyFormat'],
      ]),
    ).toEqual([
      [
        'Bold',
        'Italic',
        'Sticky note fonts, bold, italic, lists and checkboxes',
      ],
      [
        '太字',
        '斜体',
        '付箋のフォント、サイズ、太字、斜体、リスト、チェックボックス',
      ],
      ['粗體', '斜體', '便利貼字型、大小、粗體、斜體、清單與核取方塊'],
    ]);
  });

  it('are named in the edition row of every other language', () => {
    expect(Object.keys(seeds)).toHaveLength(12);
    for (const [path, seed] of Object.entries(seeds)) {
      const language = path.slice(path.lastIndexOf('/') + 1, -'.json'.length);
      const row = seed.strings['edition.row.stickyFormat']!;
      for (const key of ['sticky.format.bold', 'sticky.format.italic']) {
        const word = seed.strings[key] ?? '';
        const named = row
          .toLocaleLowerCase(language)
          .includes(word.toLocaleLowerCase(language));
        // Booleans only, so a failure prints none of the strings.
        expect(word !== '' && named, `${path} ${key}`).toBe(true);
      }
    }
  });
});
