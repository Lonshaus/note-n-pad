#!/bin/bash
# Copyright © 2026 - 2027 Lonshaus
# SPDX-License-Identifier: GPL-3.0-only
# E2E: Go to Bracket and Select to Bracket in large-file edit mode. One fixture
# of 12,000 one-character lines with brackets on chosen lines is opened once in
# an ordinary tab (CodeMirror alone: the reference) and once in a windowed tab.
# The same caret, screen and keys go to both, and the selection (and the text of
# the head's line, where something is typed) is compared in every case. The
# windowed tab must also decide where the window holds the text the scan needs
# (no core call, no window install), ask the core where it does not
# (bracketCalls), and read a window where the partner is not loaded
# (windowInstalls), with the head on screen. Also: no partner, Go to File End
# followed by a bracket key, queued keys and text behind a held answer, a key
# while a scroll swap's read is held, compositions that open while the answer is
# held (the editor's synthetic composition, __auto.windowedCompose) and keys the
# shadow replays, the part of a line over 1 MiB that is not loaded, the window
# that stops one line before the file's end, and that the partner a move finds
# in a part of a line that was not loaded is loaded and drawn inside the text
# area afterwards (a composition that ends with no text, a read parked, input
# held).
# Select to Bracket has no default key: it is bound through set_shortcut and
# reset in the trap. Go to Bracket is Cmd+Shift+\ (Darwin) or Ctrl+Shift+\.
# Line wrapping is switched off. Every line is one character and a break, so a
# scan reaches 5,000 lines; the fixture's brackets are lines of their own.
# LESSON: never put `await` inside an eval string; use `.then((r)=>{window.__x=r;})`
# and end a fire-and-forget eval with `;1` so it does not wait for the promise.
# A real Ctrl-C sends SIGINT to the whole process group, so app and node get
# interrupted at once. The trap resets the shortcut and restores the word wrap,
# patching settings.json directly once the app is dead, and wipes this suite's
# own document snapshots (matched by the fixture path).
set -u
source "$(dirname "${BASH_SOURCE[0]}")/lib.sh"
WORK="$OUT/bracket-fixture"
PASS=0
FAIL=0
N_LINES=12000
SELECT_ID="editor.select-to-bracket"
mkdir -p "$OUT"
: >"$OUT/dev-bracket.log"

ok() {
  PASS=$((PASS + 1))
  echo "PASS: $1"
}
bad() {
  FAIL=$((FAIL + 1))
  echo "FAIL: $1"
}
check() {
  if [ "$2" = "$3" ]; then
    ok "$1"
  else
    bad "$1 (got: [$(e2e_show "$2")], want: [$(e2e_show "$3")])"
  fi
}
count_kind() {
  local n=0
  for f in "$STORE"/*.json; do
    if [ "$(jq -r '.kind' "$f" 2>/dev/null)" = "$1" ]; then
      n=$((n + 1))
    fi
  done
  echo "$n"
}
wipe_test_docs() {
  for f in "$STORE"/*.json; do
    if [ "$(jq -r '.kind' "$f" 2>/dev/null)" = "document" ]; then
      FP=$(jq -r '.file_path // empty' "$f" 2>/dev/null)
      case "$FP" in
        *bracket-fixture*)
          rm -f "$f"
          ;;
      esac
    fi
  done
}

cd "$REPO" || exit 1
source "$HOME/.cargo/env" 2>/dev/null
doc_label() {
  auto '{"id":3,"cmd":"list_windows"}' | jq -r '.data[]|select(.label|startswith("doc-"))|.label' | head -1
}
doc_label_ready() {
  [ -n "$(doc_label)" ]
}
boot_label() {
  auto '{"id":1,"cmd":"list_windows"}' | jq -r '.data[]|select(.label|startswith("note-") or startswith("doc-"))|.label' | head -1
}
evl() {
  auto "{\"id\":$(e2e_next_id),\"cmd\":\"eval\",\"label\":\"$1\",\"js\":$(jq -Rn --arg js "$2" '$js')}" | jq -r '.data'
}
launch() {
  e2e_require_clean_slate
  NOTE_N_PAD_AUTOMATION=1 npm run tauri dev >>"$OUT/dev-bracket.log" 2>&1 7>&- 8<&- &
  auto_ensure
  e2e_report_port_holders
  local tries=0
  until e2e_automation_up; do
    sleep 1
    tries=$((tries + 1))
    if [ "$tries" -gt 240 ]; then
      e2e_report_port_holders
      echo "FATAL: automation port never opened"
      exit 1
    fi
  done
  e2e_require_automation_listener "$OUT/dev-bracket.log"
  # The dev server binds 1420 while the app is coming up, so this is the
  # first moment a leftover holding it is visible; the app answering on
  # the automation port does not mean vite got its port.
  e2e_report_port_holders
  sleep 4
  auto_ensure
}
quit_app() {
  if ! e2e_app_running && _e2e_owned_ports_free; then
    return 0
  fi
  auto '{"id":99,"cmd":"quit"}' >/dev/null 2>&1
  local tries=0
  while e2e_app_running; do
    sleep 1
    tries=$((tries + 1))
    if [ "$tries" -gt 20 ]; then
      break
    fi
  done
  e2e_kill_owned_ports
  sleep 4
}
# Cmd on Darwin, Ctrl elsewhere (Git Bash on Windows included), and the keys of
# the platform that move to the start and the end of the file and to a bracket.
case "$(uname -s)" in
  Darwin)
    MODPROP="metaKey"
    IS_MAC="true"
    SELECT_ACCEL="Shift+Cmd+J"
    ;;
  *)
    MODPROP="ctrlKey"
    IS_MAC="false"
    SELECT_ACCEL="Ctrl+Shift+J"
    ;;
esac
# The page-side helpers every step below calls as __b.*.
read -r -d '' HELPERS <<'JS'
window.__errs = [];
window.addEventListener('error', (e) => { window.__errs.push(String(e.message)); });
window.addEventListener('unhandledrejection', (e) => { window.__errs.push(String(e.reason)); });
window.__b = (() => {
  const isMac = __ISMAC__;
  const frames = (n) => new Promise((resolve) => {
    const step = (k) => {
      if (k === 0) {
        resolve();
      } else {
        requestAnimationFrame(() => step(k - 1));
      }
    };
    step(n);
  });
  const windowed = () => __auto.isWindowedTab();
  const settle = async () => {
    for (let i = 0; i < 100; i += 1) {
      if (await __auto.windowedIdle()) {
        break;
      }
      await frames(2);
    }
    await frames(2);
  };
  const visible = (selector) => {
    const all = [...document.querySelectorAll(selector)];
    return all.find((el) => el.getClientRects().length > 0) || all[0];
  };
  const content = () => visible('.cm-content');
  const press = (k, mods) => __auto.windowedPressKey(k, mods || {});
  const go = () => press('\\', { __MOD__: true, shiftKey: true });
  const sto = () => press('J', { __MOD__: true, shiftKey: true });
  const keyOf = (extend) => (extend ? sto() : go());
  const docEnd = () => (isMac ? press('ArrowDown', { metaKey: true }) : press('End', { ctrlKey: true }));
  const docStart = () => (isMac ? press('ArrowUp', { metaKey: true }) : press('Home', { ctrlKey: true }));
  // Where each line starts in the ordinary tab's text, read at the start of a
  // case there: in UTF-16 units for that tab (offChar) and in UTF-8 bytes for
  // the windowed tab (offByte).
  const init = () => {
    const t = __auto.getContent();
    const enc = new TextEncoder();
    const starts = [0];
    const bytes = [0];
    let b = 0;
    t.split('\n').forEach((line) => {
      starts.push(starts[starts.length - 1] + line.length + 1);
      b += enc.encode(line).length + 1;
      bytes.push(b);
    });
    window.__text = t;
    window.__starts = starts;
    window.__byteStarts = bytes;
  };
  const offChar = (l, c) => window.__starts[l] + c;
  const offByte = (l, c) => window.__byteStarts[l] + new TextEncoder().encode(window.__text.slice(window.__starts[l], window.__starts[l] + c)).length;
  const sel = () => (windowed() ? __auto.windowedGlobalSel() : __auto.getDocSelection());
  const firstLine = () => (windowed() ? __auto.windowedInfo().windowStartLine : 0);
  const lineText = (l) => __auto.getContent().split('\n')[l - firstLine()];
  const info = (k) => (windowed() ? __auto.windowedGlobalInfo()[k] : null);
  const rows = () => {
    const el = visible('.cm-scroller');
    const line = visible('.cm-line');
    return Math.floor(el.clientHeight / line.getBoundingClientRect().height);
  };
  const onScreen = (l) => {
    const t = __auto.editorViewTop();
    return l >= t.line && l <= t.line + rows();
  };
  const snap = () => {
    const s = sel();
    return {
      sel: { anchor: s.anchor, head: s.head },
      top: __auto.editorViewTop(),
      line: lineText(s.head.line),
      installs: info('windowInstalls'),
      calls: info('bracketCalls'),
      onScreen: onScreen(s.head.line),
    };
  };
  const caret = (l, c) => {
    if (windowed()) {
      return __auto.windowedPointerSelect(offByte(l, c));
    }
    __auto.setDocSelection(offChar(l, c), offChar(l, c));
    return true;
  };
  const range = (al, ac, hl, hc) => {
    if (!windowed()) {
      __auto.setDocSelection(offChar(al, ac), offChar(hl, hc));
      return true;
    }
    return __auto.windowedPointerSelect(offByte(hl, hc), offByte(al, ac));
  };
  // Puts the caret (or the selection), the window and the screen as the case asks.
  const prepare = async (s) => {
    if (!windowed()) {
      init();
    } else if (s.goto !== undefined) {
      __auto.windowedGoto(s.goto + 1);
      await settle();
    }
    if (s.anchor) {
      range(s.anchor[0], s.anchor[1], s.caret[0], s.caret[1]);
    } else {
      caret(s.caret[0], s.caret[1]);
    }
    await settle();
    if (s.top !== undefined) {
      __auto.editorScrollTo(s.top);
      await settle();
    }
    content().focus();
    await frames(2);
    return 'ok';
  };
  // The keys of a case, all in one task: the bracket key (twice), the text.
  const keys = (s) => {
    if (s.fileEnd) {
      docEnd();
    }
    keyOf(s.extend);
    if (s.twice) {
      keyOf(s.extend);
    }
    if (s.typed) {
      // Where the replay takes the input a keydown is queued; elsewhere a
      // synthetic keydown types nothing, so the text goes in as the input
      // method makes it.
      if (windowed() && __auto.windowedImeState().wanted) {
        press(s.typed);
      } else {
        document.execCommand('insertText', false, s.typed);
      }
    }
  };
  const run = async (s) => {
    await prepare(s);
    const before = snap();
    if (s.hold && windowed()) {
      __auto.holdBracket(true);
      keys(s);
      for (let i = 0; i < 200 && __auto.heldBracket() < 1; i += 1) {
        await frames(1);
      }
      __auto.holdBracket(false);
      __auto.releaseBracket();
    } else {
      keys(s);
    }
    await settle();
    return JSON.stringify({ before, after: snap() });
  };
  // The ordinary tab's side of a composition case: the keys, then a composition
  // that commits one character.
  const refCompose = async (s) => {
    await prepare(s);
    keys(s);
    await __auto.windowedCompose({ target: 'editor', updates: ['か'], endData: 'か' });
    await settle();
    return JSON.stringify({ after: snap() });
  };
  // The ordinary tab's side of the shadow cases: the caret at the start of the
  // file, `down` lines lower, one character typed, the bracket key, a composition.
  const refShadow = async (s) => {
    init();
    caret(0, 0);
    __auto.editorScrollTo(0);
    await settle();
    content().focus();
    await frames(2);
    for (let i = 0; i < s.down; i += 1) {
      press('ArrowDown');
    }
    document.execCommand('insertText', false, 'Y');
    keyOf(false);
    await __auto.windowedCompose({ target: 'editor', updates: ['か'], endData: 'か' });
    await settle();
    return JSON.stringify({ after: snap() });
  };
  // The ordinary tab's side of the retried-read case: the caret at the start of
  // the file, two lines down and one to the right, the bracket key and a
  // composition that ends with no text.
  const refRetry = async () => {
    init();
    caret(0, 0);
    __auto.editorScrollTo(0);
    await settle();
    content().focus();
    await frames(2);
    press('ArrowDown');
    press('ArrowDown');
    press('ArrowRight');
    keyOf(false);
    await __auto.windowedCompose({ target: 'editor', updates: [], endData: '' });
    await settle();
    return JSON.stringify({ after: snap() });
  };
  // The character the window has at a global position: '<none>' where it has
  // no position for it, '<hole>' where a placeholder starts, '<null>' when the
  // hook gives no answer.
  const charAt = (l, c) => {
    const p = __auto.windowedCharAt(l, c);
    if (p === null) {
      return '<null>';
    }
    if (p.char === null) {
      return '<none>';
    }
    return p.char === '\uFFFC' ? '<hole>' : p.char;
  };
  // Whether the character `ch` at a global position is loaded and drawn inside
  // the visible text area.
  const shown = (l, c, ch) => {
    const p = __auto.windowedCharAt(l, c);
    if (p === null || p.char !== ch || p.box === null) {
      return 'false';
    }
    const tol = 0.5;
    return String(
      p.box.left >= p.area.left - tol && p.box.right <= p.area.right + tol
      && p.box.top >= p.area.top - tol && p.box.bottom <= p.area.bottom + tol,
    );
  };
  const cursorInView = () => {
    const cursor = visible('.cm-cursor');
    const scroller = visible('.cm-scroller').getBoundingClientRect();
    if (!cursor) {
      return false;
    }
    const r = cursor.getBoundingClientRect();
    return r.left >= scroller.left && r.right <= scroller.right;
  };
  return { press, docEnd, docStart, go, sto, keyOf, init, caret, prepare, keys, run, refCompose, refShadow, refRetry, charAt, shown, lineText, snap, settle, onScreen, cursorInView, content, windowed };
})();
'ok'
JS
HELPERS="${HELPERS//__MOD__/$MODPROP}"
HELPERS="${HELPERS//__ISMAC__/$IS_MAC}"
ORD_TAB=2
WIN_TAB=3
# Make tab $1 (1-based) the active one.
tab() {
  evl "$DL" "__auto.switchTab($(($1 - 1)))" >/dev/null
  e2e_wait_eval "$DL" "String(__auto.getTabs()[$(($1 - 1))].active)" "true"
  # The large-file editor is made after the tab turns active.
  if [ "$1" = "$WIN_TAB" ]; then
    e2e_wait_eval "$DL" "String(__auto.windowedViewGeometry()!==null)" "true"
  fi
}
# Evaluate $1, a promise of a string, and print the string.
run_json() {
  evl "$DL" "window.__r=undefined;$1.then((r)=>{window.__r=r;},(e)=>{window.__r='ERR '+String(e);});1" >/dev/null
  e2e_wait_until 240 _e2e_eval_equals "$DL" "String(window.__r!==undefined)" "true"
  e2e_read "$DL" "window.__r"
}
ginfo() {
  e2e_read "$DL" "String(__auto.windowedGlobalInfo().$1)"
}
jqs() {
  printf '%s' "$1" | jq -c "$2"
}
# The global selection as [anchor line, anchor col, head line, head col].
gsel() {
  e2e_read "$DL" "JSON.stringify(__auto.windowedGlobalSel())" | jq -c '[.anchor.line, .anchor.col, .head.line, .head.col]'
}
# The character the window has at global line $1, column $2: '<none>', '<hole>',
# '<null>' or the character itself.
char_at() {
  e2e_read "$DL" "__b.charAt($1,$2)"
}
# Check $1: within 20 s, character $4 at global line $2, column $3 is loaded and
# drawn inside the visible text area.
char_shown() {
  wait_fix "$1" "__b.shown($2,$3,'$4')" "true"
}
# How many entries the windowed editor's trace holds, and how many of them are
# window reads begun (enter).
trace_len() {
  e2e_read "$DL" "String(__auto.windowedTrace().length)"
}
enters() {
  e2e_read "$DL" "String(__auto.windowedTrace().filter((e) => e.at === 'enter').length)"
}
# What the installs made from trace entry $1 on did about the partner: retry and
# mark in order, clear left out.
partner_actions() {
  e2e_read "$DL" "JSON.stringify(__auto.windowedTrace().slice($1).filter((e) => e.at === 'partner' && e.action !== 'clear').map((e) => e.action))" | jq -r 'join(" ")'
}
# A check on an event the fix produces: $1 name, $2 a page expression that must
# come to equal $3 within 20 s.
wait_fix() {
  if e2e_wait_until 20 _e2e_eval_equals "$DL" "$2" "$3"; then
    ok "$1"
  else
    bad "$1 (got: [$(e2e_show "$(e2e_read "$DL" "$2")")], want: [$3])"
  fi
}
# The got tab's screen position, or the ordinary tab's when the two differ by
# at most 1 px of offset (same line and scrollLeft).
screen_got() {
  local got_top ref_top
  got_top="$(jqs "$1" '.after.top')"
  ref_top="$(jqs "$2" '.after.top')"
  if jq -n -e --argjson g "$got_top" --argjson r "$ref_top" '$g.line == $r.line and $g.scrollLeft == $r.scrollLeft and (($g.offset - $r.offset) | fabs) <= 1' >/dev/null; then
    printf '%s' "$ref_top"
  else
    printf '%s' "$got_top"
  fi
}
# The windowed tab's answer $3 against the ordinary tab's $2, for case $1. $4 is
# what the windowed tab must show: held (the window decided: no core call, no
# install), core (one core call, no install), install (a window read, the head
# on screen), none (one core call, nothing moved on screen), same (nothing else
# is checked).
compare() {
  local name="$1" ref="$2" got="$3" kind="$4" installs calls
  check "$name: the selection is the ordinary tab's" "$(jqs "$got" '.after.sel')" "$(jqs "$ref" '.after.sel')"
  check "$name: the head's line holds the ordinary tab's text" "$(jqs "$got" '.after.line')" "$(jqs "$ref" '.after.line')"
  installs=$(jqs "$got" '.after.installs - .before.installs')
  calls=$(jqs "$got" '.after.calls - .before.calls')
  case "$kind" in
    held)
      check "$name: no core call" "$calls" "0"
      check "$name: no window installed" "$installs" "0"
      check "$name: the screen is the ordinary tab's" "$(screen_got "$got" "$ref")" "$(jqs "$ref" '.after.top')"
      ;;
    core)
      check "$name: one core call" "$calls" "1"
      check "$name: no window installed" "$installs" "0"
      check "$name: the screen is the ordinary tab's" "$(screen_got "$got" "$ref")" "$(jqs "$ref" '.after.top')"
      ;;
    install)
      if [ "$installs" -ge 1 ] 2>/dev/null; then
        ok "$name: a window was read"
      else
        bad "$name: no window was read (installs +$installs)"
      fi
      check "$name: the head's line is on screen" "$(jqs "$got" '.after.onScreen')" "true"
      ;;
    none)
      check "$name: one core call" "$calls" "1"
      check "$name: no window installed" "$installs" "0"
      check "$name: the screen did not move" "$(jqs "$got" '.after.top')" "$(jqs "$got" '.before.top')"
      ;;
    same) ;;
  esac
}
# One case in both tabs: $1 name, $2 a JS object (see __b.run), $3 the kind.
pair() {
  local ref got
  tab "$ORD_TAB"
  ref="$(run_json "__b.run($2)")"
  tab "$WIN_TAB"
  got="$(run_json "__b.run($2)")"
  compare "$1" "$ref" "$got" "$3"
}
# Wait for no swap and an empty queue, then for the editor's idle signal.
settle() {
  if ! poll_until "${1:-300}" _e2e_eval_equals "$DL" "String(__auto.windowedGlobalInfo().settled)" "true"; then
    bad "settle: the editor did not settle in ${1:-300} s"
  fi
  if ! poll_until "${1:-300}" _e2e_eval_equals "$DL" "__auto.windowedIdle().then(String)" "true"; then
    bad "settle: the editor did not go idle in ${1:-300} s"
  fi
}
live_selection_differs() {
  [ "$(e2e_read "$DL" "JSON.stringify(__auto.windowedLiveSelection())")" != "$1" ]
}
# A composition that opens while the bracket answer is held. $1 name, $2 the
# case (a JS object for __b.prepare and __b.keys), $3 1 to commit it before the
# answer is released. The ordinary tab makes the keys and the composition
# without any wait: the windowed tab must end where it ends.
compose_case() {
  local name="$1" spec="$2" first="$3" ref got want livePre live0 installs0 live1 installs1
  tab "$ORD_TAB"
  ref="$(run_json "__b.refCompose($spec)")"
  tab "$WIN_TAB"
  run_json "__b.prepare($spec)" >/dev/null
  evl "$DL" "__auto.holdBracket(true);__b.keys($spec);1" >/dev/null
  e2e_wait_eval "$DL" "String(__auto.heldBracket()>=1)" "true"
  if [ "$first" = "1" ]; then
    evl "$DL" "window.__cd=undefined;__auto.windowedCompose({target:'editor',updates:['か'],endData:'か',delays:{afterStart:200,beforeEnd:300}}).then(()=>{window.__cd=1;});1" >/dev/null
    e2e_wait_eval "$DL" "String(window.__cd===1)" "true"
    evl "$DL" "__auto.holdBracket(false);__auto.releaseBracket();1" >/dev/null
  else
    livePre=$(e2e_read "$DL" "JSON.stringify(__auto.windowedLiveSelection())")
    evl "$DL" "window.__cd=undefined;__auto.windowedCompose({target:'editor',updates:['か'],endData:'か',delays:{afterStart:200,beforeEnd:6000}}).then(()=>{window.__cd=1;});1" >/dev/null
    e2e_wait_eval "$DL" "String(__auto.windowedImeState().capturing)" "true"
    # The composition's text is in the view once its selection has moved.
    e2e_wait_until 20 live_selection_differs "$livePre"
    live0=$(e2e_read "$DL" "JSON.stringify(__auto.windowedLiveSelection())")
    installs0=$(ginfo windowInstalls)
    evl "$DL" "__auto.holdBracket(false);__auto.releaseBracket();window.__fl=undefined;__auto.windowedFlushed().then(()=>{window.__fl=1;});1" >/dev/null
    # The queue is in the core up to the composition's slot, while it is open.
    e2e_wait_eval "$DL" "String(window.__fl===1)" "true"
    check "$name: the composition is still open" "$(e2e_read "$DL" "String(window.__cd===undefined)")" "true"
    check "$name: it is captured" "$(e2e_read "$DL" "String(__auto.windowedImeState().capturing)")" "true"
    live1=$(e2e_read "$DL" "JSON.stringify(__auto.windowedLiveSelection())")
    installs1=$(ginfo windowInstalls)
    check "$name: the view's selection is as before the release" "$live1" "$live0"
    check "$name: no window was installed" "$installs1" "$installs0"
    want=$(jqs "$ref" '.after.sel.head | {line, col: (.col - 1)}')
    check "$name: the global selection holds the partner" "$(e2e_read "$DL" "JSON.stringify(__auto.windowedGlobalSel().head)")" "$want"
    check "$name: only the composition's slot is queued" "$(e2e_read "$DL" "String(__auto.windowedReplayLength())")" "1"
  fi
  e2e_wait_eval "$DL" "String(window.__cd===1)" "true"
  settle
  got="$(run_json "Promise.resolve(JSON.stringify({after:__b.snap()}))")"
  check "$name: the selection is the ordinary tab's" "$(jqs "$got" '.after.sel')" "$(jqs "$ref" '.after.sel')"
  check "$name: the head's line holds the ordinary tab's text" "$(jqs "$got" '.after.line')" "$(jqs "$ref" '.after.line')"
  check "$name: the head's line is on screen" "$(jqs "$got" '.after.onScreen')" "true"
}
# A bracket key the shadow replays: the caret goes to the start of the file (the
# window is read for it, held), moves $2 lines down, one character is typed, the
# bracket key and a composition follow, and the read is released. $1 name.
shadow_case() {
  local name="$1" down="$2" ref got want i
  tab "$ORD_TAB"
  ref="$(run_json "__b.refShadow({down:$down})")"
  tab "$WIN_TAB"
  run_json "__b.prepare({goto:6000,caret:[6000,0]})" >/dev/null
  evl "$DL" "__auto.holdWindowedReads(true);__b.docStart();1" >/dev/null
  e2e_wait_eval "$DL" "String(__auto.heldWindowedReads()>=1)" "true"
  for i in $(seq 1 "$down"); do
    evl "$DL" "__b.press('ArrowDown');1" >/dev/null
  done
  evl "$DL" "__b.press('Y');__b.go();1" >/dev/null
  evl "$DL" "window.__cd=undefined;__auto.windowedCompose({target:'editor',updates:['か'],endData:'か',delays:{afterStart:200,beforeEnd:6000}}).then(()=>{window.__cd=1;});1" >/dev/null
  e2e_wait_eval "$DL" "String(__auto.windowedImeState().capturing)" "true"
  evl "$DL" "__auto.holdWindowedReads(false);__auto.releaseWindowedReads();window.__fl=undefined;__auto.windowedFlushed().then(()=>{window.__fl=1;});1" >/dev/null
  e2e_wait_eval "$DL" "String(window.__fl===1)" "true"
  check "$name: the composition is still open" "$(e2e_read "$DL" "String(window.__cd===undefined)")" "true"
  check "$name: only the composition's slot is queued" "$(e2e_read "$DL" "String(__auto.windowedReplayLength())")" "1"
  want=$(jqs "$ref" '.after.sel.head | {line, col: (.col - 1)}')
  check "$name: the global selection holds the partner" "$(e2e_read "$DL" "JSON.stringify(__auto.windowedGlobalSel().head)")" "$want"
  e2e_wait_eval "$DL" "String(window.__cd===1)" "true"
  settle
  got="$(run_json "Promise.resolve(JSON.stringify({after:__b.snap()}))")"
  check "$name: the selection is the ordinary tab's" "$(jqs "$got" '.after.sel')" "$(jqs "$ref" '.after.sel')"
  check "$name: the head's line holds the ordinary tab's text" "$(jqs "$got" '.after.line')" "$(jqs "$ref" '.after.line')"
  check "$name: the head's line is on screen" "$(jqs "$got" '.after.onScreen')" "true"
}

echo "=== preflight ==="
for f in "$STORE"/*.json; do
  if [ "$(jq -r '.kind' "$f" 2>/dev/null)" = "document" ]; then
    FP=$(jq -r '.file_path // empty' "$f" 2>/dev/null)
    case "$FP" in
      *note-n-pad-e2e* | *note-n-pad-test*)
        rm -f "$f"
        echo "preflight: removed test snapshot"
        ;;
    esac
  fi
done
DOCS_NOW=$(count_kind document)
if [ "$DOCS_NOW" != "0" ]; then
  echo "FATAL: store already has $DOCS_NOW document snapshot(s); refusing to run"
  exit 1
fi

echo "=== fixtures ==="
rm -rf "$WORK"
mkdir -p "$WORK"
# bracket.txt (the ordinary tab) and bracket.log (the windowed tab) are the same
# 12,000 lines of one character, the brackets being lines of their own:
#   100 ( 110 )            held in the view, both on screen
#   300 [ 700 ]            held, the partner off screen; 500 holds ()
#   900 { 905 }            a selection longer than the rendered range ends here
#   1 ( 2 ( 4 ) 3000 )     the shadow cases, the partner in and beyond the window
#   5501 )( 5502 )         a partner the window holds, which only the core can
#                          tell for a window that starts at 4500 (the scan back
#                          from line 5501 runs out of distance in the file)
#   7490 ( 7600 )          the partner below a window that ends at 7500
#   8400 ( 8510 )          the partner above a window that starts at 8500
#   10470 10480 10490 (    no partner in the file
# e2.log has 2,001 lines, the last one not empty; long.log's first line is
# "(", 1,100,000 "x" and ")", over a window's 1 MiB for a line; fit.log is "(",
# 1,048,573 "x", ")" and "xxx": 2 bytes over 1 MiB, the ")" the last byte but 3.
python3 - <<PYEOF
n = $N_LINES
lines = ['x'] * n
for at, text in {
    100: '(', 110: ')', 300: '[', 700: ']', 500: '()', 900: '{', 905: '}',
    1: '(', 2: '(', 4: ')', 3000: ')',
    5501: ')(', 5502: ')', 7490: '(', 7600: ')', 8400: '(', 8510: ')',
    10470: '(', 10480: '(', 10490: '(',
}.items():
    lines[at] = text
body = '\n'.join(lines)
for name in ('bracket.txt', 'bracket.log'):
    with open('$WORK/' + name, 'w', newline='') as f:
        f.write(body)
with open('$WORK/e2.log', 'w', newline='') as f:
    f.write('\n'.join(f'L{i:04d}' for i in range(1, 2002)))
with open('$WORK/long.log', 'w', newline='') as f:
    f.write('(' + 'x' * 1100000 + ')\ntail')
with open('$WORK/fit.log', 'w', newline='') as f:
    f.write('(' + 'x' * 1048573 + ')xxx')
PYEOF
printf 'seed\n' >"$WORK/seed.txt"

restore_state() {
  trap '' INT TERM
  local dl
  dl=$(doc_label 2>/dev/null)
  if [ -n "$dl" ]; then
    evl "$dl" "window.__TAURI_INTERNALS__.invoke('reset_shortcut',{id:'$SELECT_ID'});1" >/dev/null 2>&1
    if [ -n "${ORIG_WRAP:-}" ]; then
      evl "$dl" "__auto.setWordWrap($ORIG_WRAP);1" >/dev/null 2>&1
    fi
    sleep 1
  fi
  quit_app
  auto_stop
  # Fallback: the app is dead now, so patch settings.json directly in case the
  # app-side restore above never reached a live automation port.
  if [ -f "$APPDIR/settings.json" ]; then
    jq --arg id "$SELECT_ID" 'del(.shortcut_overrides[$id])' "$APPDIR/settings.json" >"$APPDIR/settings.json.tmp" \
      && mv "$APPDIR/settings.json.tmp" "$APPDIR/settings.json"
    if [ -n "${ORIG_WRAP:-}" ]; then
      jq --argjson w "$ORIG_WRAP" '.editor_word_wrap = $w' "$APPDIR/settings.json" >"$APPDIR/settings.json.tmp" \
        && mv "$APPDIR/settings.json.tmp" "$APPDIR/settings.json"
    fi
  fi
  wipe_test_docs
  e2e_kill_owned_ports
}
trap restore_state EXIT
trap 'exit 1' INT TERM
launch
BOOT=$(boot_label)
evl "$BOOT" "window.__TAURI_INTERNALS__.invoke('open_document_window',{path:'$WORK/seed.txt'})" >/dev/null
e2e_wait_until doc_label_ready
DL=$(doc_label)
if [ -z "$DL" ]; then
  echo "FATAL: no document window appeared"
  exit 1
fi
e2e_wait_eval "$DL" "String(typeof __auto!=='undefined' && typeof __auto.windowedOpen==='function' && __auto.getTabs().length===1)" "true"
# The wrap setting is the user's real one: capture it for the trap to restore.
ORIG_WRAP=$(e2e_read "$DL" "String(__auto.getEditorState().wordWrap)")
echo "original word wrap: $ORIG_WRAP"
evl "$DL" "__auto.setWordWrap(false);1" >/dev/null
# Xvfb has no window manager, so the window must be given focus or CodeMirror ignores DOM selections.
auto "{\"id\":2,\"cmd\":\"focus\",\"label\":\"$DL\"}" >/dev/null
sleep 1
check "setup: the window has OS focus" "$(e2e_read "$DL" "String(document.hasFocus())")" "true"
evl "$DL" "$HELPERS" >/dev/null
check "helpers installed" "$(e2e_read "$DL" "typeof __b")" "object"
# Select to Bracket has no default key.
evl "$DL" "window.__ss=undefined;window.__TAURI_INTERNALS__.invoke('set_shortcut',{id:'$SELECT_ID',accel:'$SELECT_ACCEL'}).then(()=>{window.__ss='ok';},(e)=>{window.__ss=String(e);});1" >/dev/null
e2e_wait_eval "$DL" "String(window.__ss!==undefined)" "true"
check "Select to Bracket is bound to $SELECT_ACCEL" "$(e2e_read "$DL" "String(window.__ss)")" "ok"
sleep 2

echo "=== open the same text in an ordinary tab and a windowed tab ==="
evl "$DL" "__auto.openTab('$WORK/bracket.txt')" >/dev/null
e2e_wait_eval "$DL" "String(__auto.getTabs().length===2 && __auto.getTabs()[1].active && !__auto.isWindowedTab() && __auto.getContent().length>20000)" "true"
evl "$DL" "window.__ow=undefined;__auto.windowedOpen('$WORK/bracket.log').then((r)=>{window.__ow=r;});1" >/dev/null
e2e_wait_eval "$DL" "String(__auto.getTabs().length===3 && __auto.getTabs()[2].active && __auto.isWindowedTab() && __auto.windowedInfo().windowStartLine===0)" "true"
e2e_wait_eval "$DL" "String(window.__ow!==undefined)" "true"
check "bracket.log opened without refusal" "$(e2e_read "$DL" "String(window.__ow===null)")" "true"
check "bracket.log has the lines" "$(e2e_read "$DL" "String(__auto.windowedInfo().totalLines)")" "$N_LINES"

echo "=== 1. the partner is held and the view decides ==="
pair "both on screen" "{goto:0,caret:[100,0],top:95}" held
pair "Go to Bracket, the partner off screen" "{goto:0,caret:[300,0],top:295}" held
pair "a caret between () off screen is scrolled into view" "{goto:0,caret:[500,1],top:800}" held
pair "Select to Bracket from a caret" "{goto:0,caret:[100,0],top:95,extend:true}" held
pair "Select to Bracket over more than the rendered range" "{goto:0,anchor:[200,0],caret:[900,0],top:890,extend:true}" held
pair "typed text lands at the partner" "{goto:0,caret:[100,0],top:95,typed:'Z'}" held

echo "=== 2. the window holds the partner and only the core can tell ==="
# The window starts at line 4500: the scan back from line 5501 reaches its start
# within the distance and the file has more behind it.
pair "a caret between )( near the window's start" "{goto:5000,caret:[5501,1],top:5495}" core
pair "the same with text typed behind it" "{goto:5000,caret:[5501,1],top:5495,typed:'Z'}" core

echo "=== 3. the partner lies beyond the window ==="
pair "below the window" "{goto:6000,caret:[7490,0],top:7000}" install
pair "above the window" "{goto:9000,caret:[8510,1],top:9000}" install
pair "below the window, Select to Bracket from a far anchor" "{goto:6000,anchor:[7000,0],caret:[7490,0],top:7000,extend:true}" install

echo "=== 4. no partner, and the screen stays ==="
pair "no partner in the file, the caret scrolled out of the window" "{goto:9000,caret:[10490,0],top:9600}" none

echo "=== 5. Go to File End, then a bracket key with no partner, in one task ==="
pair "the end of the file is on screen" "{goto:0,caret:[100,0],top:95,fileEnd:true}" install
check "the caret is at the end of the file" "$(e2e_read "$DL" "JSON.stringify(__auto.windowedGlobalSel().head.line)")" "$((N_LINES - 1))"

echo "=== 6. keys and text queued behind one held answer ==="
pair "two bracket keys behind one held answer" "{goto:5000,caret:[5501,1],top:5495,twice:true,hold:true}" same
pair "one bracket key and a character behind a held answer" "{goto:5000,caret:[5501,1],top:5495,typed:'Z',hold:true}" same

echo "=== 7. a bracket key while a scroll swap's read is held does nothing ==="
tab "$WIN_TAB"
run_json "__b.prepare({goto:6000,caret:[5501,1],top:5900})" >/dev/null
settle
SEL_BEFORE=$(e2e_read "$DL" "JSON.stringify(__auto.windowedGlobalSel())")
CALLS_BEFORE=$(ginfo bracketCalls)
evl "$DL" "__auto.holdWindowedReads(true);__auto.editorScrollTo(7300);1" >/dev/null
e2e_wait_eval "$DL" "String(__auto.heldWindowedReads()>=1)" "true"
evl "$DL" "__b.content().focus();__b.go();1" >/dev/null
evl "$DL" "__auto.holdWindowedReads(false);__auto.releaseWindowedReads();1" >/dev/null
settle
check "nothing moved after the release" "$(e2e_read "$DL" "JSON.stringify(__auto.windowedGlobalSel())")" "$SEL_BEFORE"
check "the core was not asked" "$(ginfo bracketCalls)" "$CALLS_BEFORE"

echo "=== 8. a composition that opens while the answer is held ==="
# The partner the window holds, the partner beyond it and no partner, each also
# with a character typed between the key and the composition.
compose_case "held partner" "{goto:5000,caret:[5501,1],top:5495}" 0
compose_case "held partner, a character between" "{goto:5000,caret:[5501,1],top:5495,typed:'Z'}" 0
compose_case "partner beyond the window" "{goto:6000,caret:[7490,0],top:7000}" 0
compose_case "partner beyond the window, a character between" "{goto:6000,caret:[7490,0],top:7000,typed:'Z'}" 0
compose_case "no partner" "{goto:9000,caret:[10480,0],top:9600}" 0
compose_case "no partner, a character between" "{goto:9000,caret:[10490,0],top:9600,typed:'Z'}" 0
compose_case "held partner, the composition committed before the release" "{goto:5000,caret:[5501,1],top:5495}" 1

echo "=== 9. a bracket key the shadow replays ==="
shadow_case "the partner in the window the swap reads" 2
shadow_case "the partner beyond the window the swap reads" 1

echo "=== 10. the window that stops one line before the file's end ==="
evl "$DL" "window.__ow=undefined;__auto.windowedOpen('$WORK/e2.log').then((r)=>{window.__ow=r;});1" >/dev/null
e2e_wait_eval "$DL" "String(__auto.getTabs().length===4 && __auto.getTabs()[3].active && __auto.isWindowedTab() && __auto.windowedInfo().windowStartLine===0)" "true"
e2e_wait_eval "$DL" "String(window.__ow!==undefined)" "true"
check "e2.log opened without refusal" "$(e2e_read "$DL" "String(window.__ow===null)")" "true"
check "e2.log has 2001 lines" "$(e2e_read "$DL" "String(__auto.windowedInfo().totalLines)")" "2001"
evl "$DL" "__b.content().focus();__b.docEnd();1" >/dev/null
settle
check "Go to File End lands at the end of the last line" "$(e2e_read "$DL" "JSON.stringify(__auto.windowedGlobalSel().head)")" '{"line":2000,"col":5}'
evl "$DL" "document.execCommand('insertText',false,'Q');1" >/dev/null
settle
check "a typed character lands at the end of the file" "$(e2e_read "$DL" "JSON.stringify(__auto.windowedGlobalSel().head)")" '{"line":2000,"col":6}'
evl "$DL" "window.__wr=undefined;__auto.windowedSave().then((r)=>{window.__wr=r;});1" >/dev/null
e2e_wait_until 120 _e2e_eval_equals "$DL" "String(window.__wr!==undefined)" "true"
check "the saved file ends with the typed character" "$(tail -c 6 "$WORK/e2.log")" "L2001Q"

echo "=== 11. the part of a line over 1 MiB that is not loaded ==="
evl "$DL" "window.__ow=undefined;__auto.windowedOpen('$WORK/long.log').then((r)=>{window.__ow=r;});1" >/dev/null
e2e_wait_eval "$DL" "String(__auto.getTabs().length===5 && __auto.getTabs()[4].active && __auto.isWindowedTab())" "true"
e2e_wait_eval "$DL" "String(window.__ow!==undefined)" "true"
check "long.log opened without refusal" "$(e2e_read "$DL" "String(window.__ow===null)")" "true"
evl "$DL" "__b.content().focus();__auto.editorScrollTo(0);1" >/dev/null
settle
check "E1: the caret starts at the head of the line" "$(gsel)" "[0,0,0,0]"
check "E1: the partner is not loaded before the key" "$(char_at 0 1100001)" "<none>"
INSTALLS_BEFORE=$(ginfo windowInstalls)
TR0=$(trace_len)
evl "$DL" "__b.go();1" >/dev/null
settle
INSTALLS_AFTER=$(ginfo windowInstalls)
if [ "$INSTALLS_AFTER" -gt "$INSTALLS_BEFORE" ]; then
  ok "the window was read for the partner"
else
  bad "the window was not read for the partner ($INSTALLS_BEFORE, $INSTALLS_AFTER)"
fi
check "the head is after the partner" "$(e2e_read "$DL" "JSON.stringify(__auto.windowedGlobalSel().head)")" '{"line":0,"col":1100002}'
check "the head's line is on screen" "$(e2e_read "$DL" "String(__b.onScreen(0))")" "true"
check "the caret is inside the scroller's horizontal range" "$(e2e_read "$DL" "String(__b.cursorInView())")" "true"
check "E1: the caret is after the partner" "$(gsel)" "[0,1100002,0,1100002]"
char_shown "E1: the partner is loaded and drawn inside the text area" 0 1100001 ')'
ACTS=$(partner_actions "$TR0")
check "E1: the last check of the partner marked it" "${ACTS##* }" "mark"

echo "=== 12. the partner after a composition that ends with no text, a read parked ==="
# Go to Bracket twice behind a parked read, then a composition that ends with no
# text. The first move's partner is the start of the line, where a placeholder
# starts, so the read the move makes is parked; the second move goes back to the
# end and the window must be read again for it.
check "E2: the caret starts after the partner" "$(gsel)" "[0,1100002,0,1100002]"
check "E2: a placeholder starts at the line's start" "$(char_at 0 0)" "<hole>"
INSTALLS_BEFORE=$(ginfo windowInstalls)
TR0=$(trace_len)
evl "$DL" "__b.content().focus();__auto.holdWindowedReads(true);__b.go();1" >/dev/null
wait_fix "E2: the first move's read is parked" "String(__auto.heldWindowedReads()>=1)" "true"
evl "$DL" "__b.go();1" >/dev/null
evl "$DL" "window.__cd=undefined;__auto.windowedCompose({target:'editor',updates:[],endData:'',delays:{afterStart:200,beforeEnd:6000}}).then(()=>{window.__cd=1;});1" >/dev/null
e2e_wait_eval "$DL" "String(__auto.windowedImeState().capturing)" "true"
evl "$DL" "__auto.holdWindowedReads(false);__auto.releaseWindowedReads();window.__fl=undefined;__auto.windowedFlushed().then(()=>{window.__fl=1;});1" >/dev/null
e2e_wait_eval "$DL" "String(window.__fl===1)" "true"
check "E2: the composition is still open" "$(e2e_read "$DL" "String(window.__cd===undefined)")" "true"
check "E2: only the composition's slot is queued" "$(e2e_read "$DL" "String(__auto.windowedReplayLength())")" "1"
check "E2: the global head is after the partner while it is open" "$(e2e_read "$DL" "JSON.stringify(__auto.windowedGlobalSel().head)")" '{"line":0,"col":1100002}'
e2e_wait_eval "$DL" "String(window.__cd===1)" "true"
settle
check "E2: the caret is after the partner" "$(gsel)" "[0,1100002,0,1100002]"
char_shown "E2: the partner is loaded and drawn inside the text area" 0 1100001 ')'
check "E2: the read was repeated, then marked the partner" "$(partner_actions "$TR0")" "retry mark"
check "E2: one window was installed after the release" "$(($(ginfo windowInstalls) - INSTALLS_BEFORE))" "1"

echo "=== 13. Go to Bracket to a partner at the right edge of the loaded part ==="
# The caret is after the "(" and the partner ")" is where the head goes: the
# range scroll has the head and the partner at the same place.
settle
evl "$DL" "__auto.windowedGoto(1);1" >/dev/null
settle
check "E3: the caret is picked after the (" "$(e2e_read "$DL" "String(__auto.windowedPointerSelect(1))")" "true"
settle
check "E3: the caret starts after the (" "$(gsel)" "[0,1,0,1]"
check "E3: the partner is not loaded before the key" "$(char_at 0 1100001)" "<none>"
INSTALLS_BEFORE=$(ginfo windowInstalls)
evl "$DL" "__b.content().focus();__b.go();1" >/dev/null
wait_fix "E3: a window was read for the partner" "String(__auto.windowedGlobalInfo().windowInstalls>$INSTALLS_BEFORE)" "true"
settle
check "E3: the caret is before the partner" "$(gsel)" "[0,1100001,0,1100001]"
char_shown "E3: the partner is loaded and drawn inside the text area" 0 1100001 ')'

echo "=== 14. Select to Bracket over a span that does not fit in a window ==="
evl "$DL" "__auto.windowedGoto(1);1" >/dev/null
settle
check "E4: the caret starts at the head of the line" "$(gsel)" "[0,0,0,0]"
check "E4: the partner is not loaded before the key" "$(char_at 0 1100001)" "<none>"
INSTALLS_BEFORE=$(ginfo windowInstalls)
evl "$DL" "__b.content().focus();__b.sto();1" >/dev/null
wait_fix "E4: a window was read for the partner" "String(__auto.windowedGlobalInfo().windowInstalls>$INSTALLS_BEFORE)" "true"
settle
check "E4: the selection runs to after the partner" "$(gsel)" "[0,0,0,1100002]"
char_shown "E4: the partner is loaded and drawn inside the text area" 0 1100001 ')'

echo "=== 15. Select to Bracket over a span that fills a window exactly ==="
evl "$DL" "window.__ow=undefined;__auto.windowedOpen('$WORK/fit.log').then((r)=>{window.__ow=r;});1" >/dev/null
e2e_wait_eval "$DL" "String(__auto.getTabs().length===6 && __auto.getTabs()[5].active && __auto.isWindowedTab())" "true"
e2e_wait_eval "$DL" "String(window.__ow!==undefined)" "true"
check "fit.log opened without refusal" "$(e2e_read "$DL" "String(window.__ow===null)")" "true"
settle
check "E5: the tail marker was clicked" "$(e2e_read "$DL" "String(__auto.windowedMarkerClick(0,0))")" "true"
settle
check "E5: the part loaded starts after the (" "$(char_at 0 0)" "<hole>"
check "E5: the caret is picked before the partner" "$(e2e_read "$DL" "String(__auto.windowedPointerSelect(1048574))")" "true"
settle
check "E5: the caret starts before the )" "$(gsel)" "[0,1048574,0,1048574]"
INSTALLS_BEFORE=$(ginfo windowInstalls)
evl "$DL" "__b.content().focus();__b.sto();1" >/dev/null
wait_fix "E5: a window was read for the partner" "String(__auto.windowedGlobalInfo().windowInstalls>$INSTALLS_BEFORE)" "true"
settle
check "E5: the selection runs back to after the (" "$(gsel)" "[0,1048574,0,1]"
char_shown "E5: the partner is loaded and drawn inside the text area" 0 0 '('

echo "=== 16. a reveal deferred while input is held, resumed when the hold ends ==="
# The answer arrives with the editor held: the read that shows the partner must
# wait for the hold and then be made.
tab 5
e2e_wait_until 20 _e2e_eval_equals "$DL" "String(__auto.isWindowedTab() && __auto.windowedViewGeometry() !== null && __auto.windowedInfo().totalLines === 2)" "true"
settle
evl "$DL" "__auto.windowedGoto(1);1" >/dev/null
settle
check "E6: the caret starts at the head of the line" "$(gsel)" "[0,0,0,0]"
check "E6: the partner is not loaded before the key" "$(char_at 0 1100001)" "<none>"
ENTERS0=$(enters)
TR0=$(trace_len)
evl "$DL" "__b.content().focus();__auto.holdBracket(true);__b.go();1" >/dev/null
e2e_wait_eval "$DL" "String(__auto.heldBracket()>=1)" "true"
evl "$DL" "__auto.windowedHoldInput(true);__auto.holdBracket(false);__auto.releaseBracket();1" >/dev/null
wait_fix "E6: the head is after the partner" "JSON.stringify(__auto.windowedGlobalSel().head)" '{"line":0,"col":1100002}'
# Nothing can be waited for: a read that is wrongly made now has had its time.
sleep 2
check "E6: no read began while input was held" "$(enters)" "$ENTERS0"
check "E6: no swap runs while input is held" "$(ginfo swapping)" "false"
evl "$DL" "__auto.windowedHoldInput(false);1" >/dev/null
wait_fix "E6: a read began when the hold ended" "String(__auto.windowedTrace().filter((e) => e.at === 'enter').length>$ENTERS0)" "true"
settle
check "E6: the caret is after the partner" "$(gsel)" "[0,1100002,0,1100002]"
char_shown "E6: the partner is loaded and drawn inside the text area" 0 1100001 ')'
ACTS=$(partner_actions "$TR0")
check "E6: the last check of the partner marked it" "${ACTS##* }" "mark"

echo "=== 17. a read made for another selection is repeated for the bracket key's ==="
# The shadow case of block 9 on the text it left in both tabs, with no typed
# character and a composition that ends with no text: the caret goes two lines
# down and one to the right, the bracket key follows, and the read held was made
# for the start of the file.
tab "$ORD_TAB"
check "E7: lines 2 to 4 are as block 9 left them" "$(e2e_read "$DL" "__auto.getContent().split('\n').slice(2,5).join('|')")" 'Y(|x|)か'
ref="$(run_json "__b.refRetry()")"
tab "$WIN_TAB"
run_json "__b.prepare({goto:0,caret:[0,0]})" >/dev/null
check "E7: lines 2 to 4 of the windowed tab are as block 9 left them" "$(e2e_read "$DL" "[2,3,4].map((l) => __b.lineText(l)).join('|')")" 'Y(|x|)か'
run_json "__b.prepare({goto:6000,caret:[6000,0]})" >/dev/null
check "E7: the partner is not loaded before the keys" "$(char_at 4 0)" "<none>"
INSTALLS_BEFORE=$(ginfo windowInstalls)
TR0=$(trace_len)
evl "$DL" "__auto.holdWindowedReads(true);__b.docStart();1" >/dev/null
e2e_wait_eval "$DL" "String(__auto.heldWindowedReads()>=1)" "true"
evl "$DL" "__b.press('ArrowDown');1" >/dev/null
evl "$DL" "__b.press('ArrowDown');1" >/dev/null
evl "$DL" "__b.press('ArrowRight');__b.go();1" >/dev/null
evl "$DL" "window.__cd=undefined;__auto.windowedCompose({target:'editor',updates:[],endData:'',delays:{afterStart:200,beforeEnd:6000}}).then(()=>{window.__cd=1;});1" >/dev/null
e2e_wait_eval "$DL" "String(__auto.windowedImeState().capturing)" "true"
evl "$DL" "__auto.holdWindowedReads(false);__auto.releaseWindowedReads();window.__fl=undefined;__auto.windowedFlushed().then(()=>{window.__fl=1;});1" >/dev/null
e2e_wait_eval "$DL" "String(window.__fl===1)" "true"
check "E7: the composition is still open" "$(e2e_read "$DL" "String(window.__cd===undefined)")" "true"
e2e_wait_eval "$DL" "String(window.__cd===1)" "true"
settle
got="$(run_json "Promise.resolve(JSON.stringify({after:__b.snap()}))")"
check "E7: the selection is the ordinary tab's" "$(jqs "$got" '.after.sel')" "$(jqs "$ref" '.after.sel')"
check "E7: the head is after the partner" "$(gsel)" "[4,1,4,1]"
check "E7: the head's line holds the ordinary tab's text" "$(jqs "$got" '.after.line')" "$(jqs "$ref" '.after.line')"
char_shown "E7: the partner is loaded and drawn inside the text area" 4 0 ')'
check "E7: the read was repeated, then marked the partner" "$(partner_actions "$TR0")" "retry mark"
wait_fix "E7: a window was read for the keys" "String(__auto.windowedGlobalInfo().windowInstalls>$INSTALLS_BEFORE)" "true"
check "no error was raised in the page" "$(e2e_read "$DL" "String(window.__errs.length)")" "0"

echo "=== teardown ==="
quit_app
wipe_test_docs
rm -rf "$WORK"
echo "=== result: PASS=$PASS FAIL=$FAIL ==="
if [ "$FAIL" != "0" ]; then
  exit 1
fi