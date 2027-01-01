// Copyright © 2026 - 2027 Lonshaus
// SPDX-License-Identifier: GPL-3.0-only
// Source checks for the line count comparisons of the windowed editor.
// Components are not mounted in these tests, so what the three places compare is
// read from the file.

import { readFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';
import { describe, expect, it } from 'vitest';

const here = dirname(fileURLToPath(import.meta.url));
const windowed = readFileSync(
  join(here, '..', 'windowed', 'WindowedEditor.svelte'),
  'utf8',
);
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

describe('the line count comparisons', () => {
  it('takes the core side of an apply from coreLineDelta', () => {
    const apply = body('function enqueueApply(');
    expect(apply).toContain(
      'const coreDelta = coreLineDelta(linesBefore, res.total_lines);',
    );
    expect(apply).toContain('if (coreDelta !== lineDelta) {');
    expect(apply).toContain('junctionMismatch(coreDelta, lineDelta);');
  });

  it('takes the core side of a mirrored undo from coreLineDelta', () => {
    const undo = body('function applyUndoResult(');
    expect(undo).toContain(
      'const coreDelta = coreLineDelta(linesBefore, res.total_lines);',
    );
    expect(undo).toContain(
      'if (coreDelta !== g.endLine - g.startLine - windowLines) {',
    );
    expect(undo).toContain(
      'junctionMismatch(coreDelta, g.endLine - g.startLine - windowLines);',
    );
  });

  it('takes the core side of a shadow undo from coreLineDelta', () => {
    const undo = body('async function shadowUndo(');
    expect(undo).toContain(
      'const coreDelta = coreLineDelta(out.linesBefore, res.total_lines);',
    );
    expect(undo).toContain('coreDelta !== windowDelta;');
    expect(undo).toContain('junctionMismatch(coreDelta, windowDelta);');
  });

  it('subtracts no line counts directly', () => {
    expect(windowed).not.toMatch(/total_lines\s*-\s/);
  });
});
