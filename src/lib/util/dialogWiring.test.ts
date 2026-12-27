// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// Source checks for what an open dialog shuts out. Components are not mounted
// in these tests, so the order of the calls is read from their files.

import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

const here = dirname(fileURLToPath(import.meta.url));
function read(...parts: string[]): string {
  return readFileSync(join(here, '..', ...parts), 'utf8');
}
const document = read('..', 'DocumentApp.svelte');
const sticky = read('..', 'StickyApp.svelte');
const workspace = read('..', 'WorkspaceApp.svelte');
const modal = read('ConfirmModal.svelte');
const windowed = read('windowed', 'WindowedEditor.svelte');
/** The text of the function whose declaration starts with `head`, up to the
 *  closing brace at the same indent. */
function body(source: string, head: string): string {
  const at = source.indexOf(head);
  expect(at, head).toBeGreaterThan(-1);
  const indent = /^ */.exec(source.slice(source.lastIndexOf('\n', at) + 1))![0];
  const end = source.indexOf(`\n${indent}}`, at);
  expect(end, head).toBeGreaterThan(-1);
  return source.slice(at, end);
}
const GATE_CALL =
  /menuActionAllowed\(\s*action,\s*\{\s*transferring: [^,]+,\s*dialog: isModalOpen\(\),?\s*\}\s*\)/;

describe('the menu gate', () => {
  it('is the first statement of the document window and sticky handlers, with the dialog', () => {
    for (const source of [document, sticky]) {
      const run = body(
        source,
        'function runMenuAction(action: string): void {',
      );
      const gate = run.search(GATE_CALL);
      expect(gate).toBeGreaterThan(-1);
      expect(run.slice(0, gate)).toMatch(/\{(\s*\/\/[^\n]*)*\s*if \(\s*!$/);
    }
  });

  it('is asked first in the workspace listener, before any action runs', () => {
    const at = workspace.indexOf("win.listen<string>('menu-action'");
    expect(at).toBeGreaterThan(-1);
    const listener = workspace.slice(at, workspace.indexOf('});', at));
    const gate = listener.indexOf('menuActionAllowed(');
    expect(gate).toBeGreaterThan(-1);
    expect(gate).toBeLessThan(listener.indexOf("event.payload === 'open'"));
    expect(listener).toContain('dialog: dialogUp()');
  });
});

describe('the workspace tree', () => {
  it('counts a mounted dialog as well as a queued one', () => {
    const up = body(workspace, 'function dialogUp(): boolean {');
    expect(up).toContain('dialogs.length > 0');
    expect(up).toContain('isModalOpen()');
  });

  it('yields to a dialog for paste, a row drag and its clipboard keys', () => {
    expect(body(workspace, 'function canPaste(): boolean {')).toContain(
      'dialogUp()',
    );
    expect(
      body(workspace, 'function onRowPointerDown(e: PointerEvent'),
    ).toContain('dialogUp()');
    const clip = body(
      workspace,
      'function onClipKey(e: KeyboardEvent): void {',
    );
    const ask = clip.indexOf('dialogUp()');
    expect(ask).toBeGreaterThan(-1);
    expect(ask).toBeLessThan(clip.indexOf('pasteInto('));
    expect(ask).toBeLessThan(clip.indexOf('clip = '));
  });
});

describe('the dialog guard', () => {
  const effect = body(modal, '  onMount(() => {');
  const focus = effect.indexOf('defaultButton(root)?.focus()');
  const restore = effect.indexOf('restoreTo.focus()');
  const queued = effect.indexOf('afterClose = []');

  it('guards the four event types, in the capture phase', () => {
    expect(modal).toMatch(
      /GUARDED_EVENTS = \['keydown', 'beforeinput', 'cut', 'paste'\] as const/,
    );
    expect(effect).toContain('window.addEventListener(type, guard, true)');
    expect(effect).toContain('window.removeEventListener(type, guard, true)');
  });

  it('adds the listener before the dialog takes the focus', () => {
    const add = effect.indexOf('window.addEventListener(');
    expect(add).toBeGreaterThan(-1);
    expect(add).toBeLessThan(focus);
  });

  it('removes it before the focus is given back and the callbacks run', () => {
    const remove = effect.indexOf('window.removeEventListener(');
    expect(remove).toBeGreaterThan(-1);
    expect(remove).toBeLessThan(restore);
    expect(remove).toBeLessThan(queued);
  });

  it('stops and prevents a refused event', () => {
    const guard = body(modal, '  function guard(e: Event): void {');
    expect(guard).toContain('e.preventDefault()');
    expect(guard).toContain('e.stopPropagation()');
  });
});

describe('the large-file editor', () => {
  it('prevents the browser history input before it runs the editor undo', () => {
    const at = windowed.indexOf('beforeinput(event) {');
    expect(at).toBeGreaterThan(-1);
    const handler = windowed.slice(at, windowed.indexOf('\n      },', at));
    expect(handler).toContain('historyInput(event.inputType)');
    expect(handler.indexOf('event.preventDefault()')).toBeGreaterThan(-1);
    expect(handler.indexOf('event.preventDefault()')).toBeLessThan(
      handler.indexOf('runUndo(dir)'),
    );
  });
});

describe('the undo and redo keys outside an editor', () => {
  it('are taken by the document window before its overlay check', () => {
    const run = body(
      document,
      'function onWindowKeydown(e: KeyboardEvent): void {',
    );
    const ask = run.indexOf('strayHistoryKey(e, platform.os');
    expect(ask).toBeGreaterThan(-1);
    expect(ask).toBeLessThan(run.indexOf('overlayKeyAction(e, platform.os)'));
    expect(run.indexOf('e.preventDefault()', ask)).toBeLessThan(
      run.indexOf('runMenuAction(stray)', ask),
    );
  });

  it('are taken by the sticky before its own shortcuts', () => {
    const run = body(
      sticky,
      'function onStickyKeydown(event: KeyboardEvent): void {',
    );
    const ask = run.indexOf('strayHistoryKey(event, platform.os');
    expect(ask).toBeGreaterThan(-1);
    expect(ask).toBeLessThan(run.indexOf('matchStickyShortcut('));
    expect(run.indexOf('event.preventDefault()', ask)).toBeLessThan(
      run.indexOf('runMenuAction(stray)', ask),
    );
  });
});

describe('a row drag when a dialog opens', () => {
  it('ends before the dialog is set, for a drop dialog and a failed reveal', () => {
    const show = body(
      workspace,
      'function showDialogs(models: DropDialog[]): void {',
    );
    expect(show.indexOf('models.length === 0')).toBeGreaterThan(-1);
    expect(show.indexOf('models.length === 0')).toBeLessThan(
      show.indexOf('abortDrag()'),
    );
    expect(show.indexOf('abortDrag()')).toBeGreaterThan(-1);
    expect(show.indexOf('abortDrag()')).toBeLessThan(show.indexOf('dialogs ='));
    const reveal = body(workspace, 'function reveal(path: string): void {');
    expect(reveal.indexOf('abortDrag()')).toBeGreaterThan(-1);
    expect(reveal.indexOf('abortDrag()')).toBeLessThan(
      reveal.indexOf('revealFailed ='),
    );
  });
});
