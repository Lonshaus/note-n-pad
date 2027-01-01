// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// Source checks for how the windowed editor's replay waits, reads and resumes.
// Components are not mounted in these tests, so the order of the statements is
// read from the file.

import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

const here = dirname(fileURLToPath(import.meta.url));
const windowed = readFileSync(join(here, 'WindowedEditor.svelte'), 'utf8');
/** The text of the function whose declaration starts with `head`, up to the
 *  closing brace at the same indent. */
function body(head: string): string {
  const at = windowed.indexOf(head);
  expect(at, head).toBeGreaterThan(-1);
  const indent = /^ */.exec(
    windowed.slice(windowed.lastIndexOf('\n', at) + 1),
  )![0];
  const end = windowed.indexOf(`\n${indent}}`, at);
  expect(end, head).toBeGreaterThan(-1);
  return windowed.slice(at, end);
}
/** How often `pattern` is found in `text`. */
function count(text: string, pattern: RegExp): number {
  return [...text.matchAll(new RegExp(pattern, 'g'))].length;
}

describe('the waits of the drain with the item still queued', () => {
  it('looks at everything that may have changed meanwhile', () => {
    const looks = body('function lookAfterWait(');
    for (const look of [
      /\blocked \|\|/,
      /\bswapping \|\|/,
      /\bholds > 0 \|\|/,
      /\bview !== v \|\|/,
      /\breplayQueue\.head !== item\b/,
      /return capture !== null \? 'stop' : 'go';/,
    ]) {
      expect(looks).toMatch(look);
    }
  });

  it('looks in front of placing a queued selection, and behind it', () => {
    const run = body('async function runSelect(');
    expect(run).toMatch(
      /await mapped\(item\);[^;]*const before = lookAfterWait\(v, item\);\s*if \(before !== 'go'\) \{\s*return before;\s*\}\s*const place = await placeSelect\(/,
    );
    expect(run).toMatch(
      /await placeSelect\([^;]*\);\s*const after = lookAfterWait\(v, item\);\s*if \(after !== 'go'\) \{\s*return after;\s*\}\s*replayQueue\.take\(\);/,
    );
    expect(run).toMatch(/drainWaits = true;\s*try \{\s*await applyChain;/);
    expect(run).toMatch(/finally \{\s*drainWaits = false;/);
  });

  it('looks behind the question for the file\u2019s end', () => {
    const run = body('async function runKeySelect(');
    expect(run).toMatch(
      /drainWaits = true;\s*try \{\s*end = await selectEnd\(spec\);\s*\} finally \{\s*drainWaits = false;\s*\}\s*const next = lookAfterWait\(v, item\);\s*if \(next !== 'go'\) \{\s*return next;\s*\}\s*const out = globalSelectAction\(/,
    );
  });

  it('looks behind the wait for a mapping, and stops where told to', () => {
    const drain = body('async function drainReplay(');
    expect(drain).toMatch(
      /drainWaits = true;\s*try \{\s*await head\.mapping;\s*\} finally \{\s*drainWaits = false;\s*\}\s*if \(lookAfterWait\(v, head\) === 'stop'\) \{\s*return;/,
    );
    expect(count(drain, /if \(next === 'stop'\) \{\s*return;/)).toBe(2);
    expect(count(drain, /if \(next === 'again'\) \{\s*continue;/)).toBe(3);
  });

  it('is waited through for a bracket key too', () => {
    const bracket = body('async function runBracket(');
    expect(bracket).toMatch(/drainWaits = true;/);
    expect(bracket).toMatch(/finally \{\s*drainWaits = false;/);
  });
});

describe('a queue behind a captured composition', () => {
  it('is not resumed in the view the composition changes', () => {
    expect(body('function resumeReplay(')).toMatch(
      /if \(\s*!replayPending \|\|\s*capture !== null \|\|/,
    );
  });

  it('is run by the swap\u2019s shadow when a save asks for it', () => {
    expect(body('export async function flushed(')).toMatch(
      /else if \(capture !== null\) \{\s*startReplaySwap\(\);\s*\} else \{\s*resumeReplay\(\);/,
    );
  });
});

describe('a second undo and the screen it leaves', () => {
  it('queues behind the undo that holds the editor', () => {
    expect(body('function runUndo(')).toMatch(
      /queued:[^}]*queuingHolds > 0,\s*composing:/,
    );
  });

  it('goes back to the selection once a swap to it starts', () => {
    expect(body('function startReplaySwap(')).toMatch(
      /replaySwapActive = true;\s*keptScroll = false;/,
    );
  });

  it('lets an empty queue end where the screen is', () => {
    expect(body('function resumeReplay(')).toMatch(
      /resumeAction\([^;]*keptScroll,\s*owedNow\(\),\s*\);/,
    );
  });
});

describe('whether the window has followed', () => {
  const load = body('async function loadWindow(');

  it('is decided by the install, not cleared by it', () => {
    expect(load).toMatch(/revealOwed = stillOwed\(\{/);
    expect(load).not.toMatch(/revealOwed = false/);
  });

  it('knows the selection each range was chosen around', () => {
    expect(load).toMatch(
      /mode === 'reveal' && opts\?\.keepScroll !== true \? globalSel : null;/,
    );
    expect(load).toContain(
      'around = opts?.keepScroll === true ? null : globalSel;',
    );
    expect(count(load, /\baround = globalSel;/)).toBe(2);
  });

  it('is handed to each shadow of one window read', () => {
    expect(load).toMatch(
      /await runShadow\(\s*res,\s*readFor,\s*stillOwed\(\{[^}]*shadowRan,\s*around: sameSelection\(around, globalSel\),[^}]*\}\),\s*\);\s*shadowRan = true;/,
    );
  });

  it('owes nothing once the queue is through', () => {
    expect(count(windowed, /(?<!let )\breplayPending = false\b/)).toBe(1);
    const end = body('function endQueue(');
    for (const line of [
      'replayPending = false;',
      'revealOwed = false;',
      'keptScroll = false;',
    ]) {
      expect(end).toContain(line);
    }
    expect(count(windowed, /(?<!function )\bendQueue\(\);/)).toBe(4);
    expect(body('function dropReplay(')).toContain('endQueue();');
    expect(count(body('async function drainReplay('), /endQueue\(\);/)).toBe(2);
    expect(body('function endCapture(')).toContain('endQueue();');
  });

  it('is asked of the window by every reader', () => {
    expect(body('function owedNow(')).toMatch(
      /revealOwed &&[^;]*!windowHoldsSel\(globalSel, windowFor\(view\.state\)\)/,
    );
    const drain = body('async function drainReplay(');
    expect(drain).toContain('revealOwed: owedNow(),');
    expect(drain).toMatch(/keptScroll,\s*owedNow\(\),\s*\);/);
    expect(drain).not.toMatch(/\brevealOwed\b(?! =|: owedNow\(\))/);
    for (const head of ['function headRouted(', 'function resumeReplay(']) {
      expect(body(head), head).not.toMatch(/\brevealOwed\b/);
    }
  });

  it('holds back an undo key routed by the selection', () => {
    expect(body('function headRouted(')).toMatch(
      /route\.type === 'bracket' \|\|\s*route\.type === 'undo' \|\|\s*route\.type === 'redo'\s*\) \{\s*return !owedNow\(\);/,
    );
  });

  it('is kept by the shadow for its own window', () => {
    expect(body('function createShadow(')).toMatch(
      /placeShadow\(sh, res, readFor\);\s*sh\.left = sh\.left && !shadowHolds\(sh\);/,
    );
    const drain = body('async function shadowDrain(');
    expect(drain).toContain('revealOwed: sh.left,');
    expect(drain).toMatch(
      /await readShadowWindow\([^;]*\);\s*sh\.left = false;\s*continue;/,
    );
    expect(drain).toMatch(
      /sh\.left =\s*\(sh\.left \|\| step === 'keySelect' \|\| step === 'select'\) &&\s*!shadowHolds\(sh\);\s*notifyFlushWaiters\(\);/,
    );
    expect(windowed).not.toMatch(/\bleft: false\b/);
  });
});

describe('the text of a captured composition', () => {
  const end = body('function endCapture(');
  const group = body('function groupFor(');

  it('is marked where it is queued and where it is replayed', () => {
    expect(end).toMatch(/userEvent: 'input\.type',\s*composed: true,/);
    expect(body('async function runReplayItem(')).toMatch(
      /item\.composed === true\s*\? \[replayDispatchMark\.of\(true\), composedMark\.of\(true\)\]/,
    );
  });

  it('is grouped as a composition', () => {
    expect(group).toMatch(
      /const replayed = update\.transactions\.some\(\s*\(tr\) => tr\.annotation\(composedMark\) === true,\s*\);\s*const composing = viewComposing \|\| replayed;/,
    );
    expect(group).toMatch(
      /replayed: replayed \|\| prevReplayed,\s*elapsed: now - lastApplyTime,[^}]*coreChanged: logHead\(\) !== prevLogHead \+ 1,/,
    );
    expect(group).toContain('compositionStart: composing && !joins,');
    expect(group).toMatch(
      /prevReplayed = replayed;\s*prevLogHead = logHead\(\);/,
    );
  });

  it('keeps its late text behind it while the drain waits', () => {
    expect(windowed).toMatch(
      /draining: \(\) =>\s*draining &&\s*!\(\s*drainWaits &&\s*lateBehind !== null &&\s*replayQueue\.includes\(lateBehind\)\s*\),/,
    );
    expect(end).toMatch(
      /lateBehind =\s*committed !== '' \? text : \(replayQueue\.items\[slot - 1\] \?\? null\);/,
    );
  });

  it('hands the place on to the click that replaces another', () => {
    expect(windowed).toMatch(
      /replayQueue\.enqueueSelect\(item\);\s*if \(lateBehind !== null && lateBehind === tail && tail\.kind === 'select'\) \{\s*lateBehind = item;/,
    );
  });
});
