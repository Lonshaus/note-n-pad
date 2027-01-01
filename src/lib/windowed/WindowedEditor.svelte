<script lang="ts">
  // Copyright © 2026 - 2027 Lonshaus
  // SPDX-License-Identifier: GPL-3.0-only

  import { onMount, untrack } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import { devTrace } from '../dev/devTrace';
  import type { WindowedCharProbe } from '../dev/auto';
  import { listen, type UnlistenFn } from '@tauri-apps/api/event';
  import {
    Annotation,
    Compartment,
    EditorSelection,
    EditorState,
    Prec,
    Text,
    Transaction,
    ChangeSet,
    type Extension,
    type RangeSet,
    type TransactionSpec,
  } from '@codemirror/state';
  import {
    EditorView,
    highlightActiveLineGutter,
    highlightActiveLine,
    highlightSpecialChars,
    drawSelection,
    dropCursor,
    keymap,
    runScopeHandlers,
    type Command,
    type ViewUpdate,
  } from '@codemirror/view';
  import { selectAll, toggleTabFocusMode } from '@codemirror/commands';
  import { varEditorTheme } from '../editor/editorTheme';
  import {
    buildKeymap,
    keymapExtension,
    resolveCodeNamedKey,
  } from '../editor/keymap';
  import {
    COMPOSITION_END_TIMEOUT_MS,
    settleThenDrain,
    settleViewComposition,
  } from '../editor/composition';
  import { cmPhraseExtension } from '../editor/cmPhrases';
  import {
    deferredMove,
    offscreenMove,
    settleDeferredMove,
  } from '../editor/offscreenArrow';
  import { shortcutsState } from '../state/shortcuts.svelte';
  import { settingsState } from '../state/settings.svelte';
  import { platform } from '../state/platform.svelte';
  import { stickyLineNumbers } from '../editor/stickyLineNumbers';
  import { cssFontFamily } from '../util/font';
  import {
    byteLength,
    byteToChar,
    charToByte,
    coreLineDelta,
    detectBreakStyle,
    fullyVisibleLineSpan,
    globalFilters,
    inApplyOrder,
    junctionRewrites,
    mapChangesToEdits,
    mapThrough,
    mirrorRefused,
    mirrorStep,
    nextWindow,
    quietAfterFrames,
    reindentFilter,
    scanBreaks,
    selectionFilters,
    type ByteEdit,
    type RawChange,
    WINDOW_LINES,
    MARGIN_LINES,
    swapTarget,
    editorIdle,
  } from '../util/windowedEdit';
  import {
    clipboardBlocked,
    coreOp,
    gotoSelection,
    hiddenEnd as hasHiddenEnd,
    insideWindow,
    isImeKey,
    isModifierKey,
    isNativeSelectAll,
    placedGlobal,
    queuedSelectEnds,
    replayKind,
    replayReady,
    replaceRoute,
    sameSelection,
    selectAllTarget,
    selectionAfterChange,
    selectionAfterSwap,
    toGlobalSelection,
    toLiveSelection,
    windowStartFor,
    wholeFileSelection,
    type LinePos,
    type LineSelection,
    type ReachDecision,
    type SelectAllEntry,
    type WindowHoles,
  } from '../util/windowSelection';
  import {
    blockedWhilePending,
    bracketKeyAction,
    chordReplaysAtEdge,
    commandChain,
    composingInWindow,
    copiedRange,
    coreKeyBindings,
    decideKey,
    historyInput,
    inputWhileSelectAll,
    isSelectAllKey,
    keptScrollAfter,
    keyGuardPasses,
    matchesBinding,
    parkedUndoKey,
    pasteIsLinewise,
    pasteSpec,
    replayStartAction,
    replayWanted as replayStateWanted,
    resumeAction,
    stillOwed,
    settledState,
    swapEndAction,
    undoStart,
    type AltGrTable,
    type KeyLayers,
    type ReplayState,
  } from '../util/replayKeys';
  import {
    accumulate,
    finishCapture,
    imeKeyAction,
    captureStartAllowed,
    compositionStartAction,
    endCaptureMode,
    focusOutCaptureAction,
    imeCommitKey,
    revertSelection,
    selectQueued,
    staleCaptureKey,
    startCapture,
    toCaptureStart,
    updateActions,
    type CaptureEndReason,
    type ImeCapture,
  } from '../util/imeCapture';
  import {
    afterBracketAnswer,
    afterShadowStop,
    bracketOf,
    dequeueStep,
    docEdgeSelect,
    globalItemAction,
    globalSelectAction,
    globalStartAction,
    groupDecision,
    joinsComposition,
    inputOutside as inputOutsideOf,
    isReindentChain,
    joinAfterStep,
    keepsInput,
    needsEndPos,
    opText,
    reindentKey,
    shadowStep,
    trackOf,
    trackReason,
    undoJump,
    undoSelection,
    type ClipCopy,
    type ClipCut,
    type GlobalAction,
    type GlobalOp,
    type OwnCommands,
    type SelectSpec,
    type TrackReason,
    type WindowLines,
  } from '../util/globalRouting';
  import {
    clipCopyRoute,
    runClipCut,
    type ClipInfo,
    type ClipOutcome,
  } from '../util/clipRouting';
  import {
    budgetCheck,
    budgetPhase,
    clickCaretPos,
    clickMovesCaret,
    clickScrollSpan,
    cutLines,
    docPos,
    firstLineStart,
    forcedMoves,
    hiddenAt,
    hiddenEnds,
    holeExtensions,
    holeSetOf,
    holeSpans,
    holesOf,
    keptMarkerPos,
    keptRequest,
    keptSchedule,
    lineLength,
    linePieces,
    livePos,
    mapKeptRequests,
    markerRead,
    PLACEHOLDER,
    placeOffset,
    placedHoles,
    pointerMoves,
    reachDecision,
    reachGate,
    readForOf,
    readRequest,
    recordedCommand,
    reindentNeedsCore,
    replaceTarget,
    runKeptList,
    runsRecordedCommand,
    setHoles,
    setReadFor,
    spliceLineHoles,
    viewSelection,
    windowHoles,
    type BudgetPhase,
    type GotoTarget,
    type HoleDeps,
    type HoleValue,
    type KeepEntry,
    type KeptRequest,
    type ReadHole,
    type ReadMode,
  } from './holes';
  import {
    anchorArms,
    anchorDisarms,
    anchorStep,
    docHasGapLine,
    gapLineAfter,
    hasGapLine,
    heldEnds,
    panelGrowthCovers,
    panelInset,
    swapAllowed,
    type AnchorEvent,
    type HeldEvent,
  } from './lineAnchor';
  import {
    bracketScrollRange,
    bracketSel,
    bracketTransaction,
    gateBracket,
    heldSelection,
    liveRecord,
    partnerCheckAction,
    partnerShown,
    readyWithPartner,
    recordsAfterSet,
    recordsCarriedTo,
    retryTarget,
    viewPos,
    type BracketFocus,
    type BracketGate,
    type BracketHit,
    type PartnerOwed,
  } from './bracketScan';
  import { formatFileSize } from '../util/format';
  import { createSelectAllGate } from '../util/selectAllGate';
  import { lastLinewiseCopy, rememberCopy } from '../util/linewiseCopy';
  import { liveTokens } from '../util/liveTokens';
  import { convertController } from '../state/convertController.svelte';
  import { pasteEnv } from '../util/pasteEnv';
  import {
    hasClips,
    resolveClip,
    runWindowedPaste,
    windowedPasteAction,
    windowedTextVia,
    type MarkInput,
    type Resolved,
  } from '../util/pasteRouting';
  import {
    ReplayQueue,
    type FinishOutcome,
    type Reservation,
  } from '../util/replayQueue';
  import { focusEditorIfIdle } from '../util/editorFocus';
  import { readCspNonce } from '../util/cspNonce';
  import type { OnApplied } from '../util/windowedApplied';
  import {
    parkBracket,
    parkGlobalOp,
    parkWindowedRead,
    parkWindowedResult,
  } from '../dev/windowedHold';
  import { parseGotoRange, moveResultCursor } from '../util/largeSearch';
  import {
    endOfMatch,
    formatReplaced,
    gotoRangeSelection,
    hitSelection,
    orderedPositions,
    type FindHit,
  } from '../util/windowedFind';
  import type { OpGate } from '../util/windowedGate';
  import FindPanels, { type FindResult } from '../large/FindPanels.svelte';
  import { t } from '../i18n';
  /** Result of a Rust `windowed_read`: the window text plus its global byte span,
   *  its starting (0-based) line, and the live file totals. */
  interface WindowRead {
    text: string;
    start_offset: number;
    end_offset: number;
    start_line: number;
    total_lines: number;
    total_bytes: number;
    // The byte before the window is a lone `\r`; the byte after it is a `\n`.
    prev_lone_cr: boolean;
    next_is_lf: boolean;
    // The parts of lines the window does not hold, one placeholder character each.
    holes: ReadHole[];
  }
  /** Result of a Rust `windowed_apply`: the live file totals after the edit,
   *  whether the content equals the last save, and the content generation. */
  interface ApplyResult {
    total_bytes: number;
    total_lines: number;
    clean: boolean;
    generation: number;
  }
  /** Result of a Rust `windowed_undo`/`windowed_redo`: the global-byte edits just
   *  applied (in application order), the 0-based line of the first edit's start
   *  (for a jump-to-change window reload), and the live file totals. A replace
   *  all undone or redone has no edits: `reload_only` says to reload the window.
   *  A step that moved a spill file sets `reload_only` too, with its edits and no
   *  token. */
  interface UndoResult {
    edits: {
      start: number;
      end: number;
      text: string;
      keep_start?: boolean;
      // A run of break bytes the core rewrote in place to this byte; no text.
      fill?: string | null;
      // Text put back from a spill file: its byte length, with no text.
      len?: number;
    }[];
    first_line: number;
    total_bytes: number;
    total_lines: number;
    reload_only: boolean;
    clean: boolean;
    generation: number;
    // The change list of a replace all undone or redone, for mapping offsets
    // with `windowed_map_replace` until it is released.
    token: number | null;
    // With a `track` argument: its two ends after the change.
    tracked?: [LinePos, LinePos];
  }
  /** Result of a Rust `windowed_replace_all`. */
  interface ReplaceAllResult {
    count: number;
    total_bytes: number;
    total_lines: number;
    clean: boolean;
    generation: number;
    token: number | null;
    tracked?: [LinePos, LinePos];
  }
  /** Result of a Rust `windowed_replace_range` or `windowed_enter`. */
  interface RangeResult extends OpTotals {
    edits: UndoResult['edits'];
    cursor: LinePos;
  }
  /** Result of a Rust `windowed_indent_range`. */
  interface IndentResult extends OpTotals {
    edits: UndoResult['edits'];
    anchor: LinePos;
    head: LinePos;
  }
  /** What a global operation reports to the window swap that ran it: the edits
   *  it made, the selection it leaves and the file's totals. */
  interface GlobalResult extends OpTotals {
    edits: UndoResult['edits'];
    sel: LineSelection;
  }
  /** What a whole-file operation reports back. */
  interface OpTotals {
    total_bytes: number;
    total_lines: number;
    clean: boolean;
    generation: number;
  }
  /** A results-list row streamed by the Rust `windowed_search`. `line` is
   *  0-based and `col` counts UTF-16 units. */
  interface SearchHitPayload {
    search_id: string;
    offset: number;
    line: number;
    col: number;
    preview: string;
  }

  interface SearchDonePayload {
    search_id: string;
    hits: number;
    truncated: boolean;
    stale: boolean;
    error: boolean;
  }
  /** A result row with the column its hit starts at. */
  type EditResult = FindResult & { col: number };

  interface Props {
    sessionId: number;
    initialTotalLines: number;
    // 0-based line the first window should cover, so an in-place unlock continues
    // from the line the user was viewing in the read-only view.
    initialTopLine?: number;
    // Global 1-based line and column to put the caret at when that line is in
    // the first window; otherwise the caret stays on the top line.
    initialCaret?: { line: number; col: number } | undefined;
    // Separator typed line breaks are written with, once detected for the tab.
    // Undefined until then: the first window's text decides (see onMount).
    insertLineEnding?: '\r\n' | '\n' | undefined;
    dark: boolean;
    fontSize: number;
    fontFamily: string;
    wordWrap: boolean;
    lineNumbers: boolean;
    // True while any dialog/modal is up in the host window; suppresses the
    // automatic focus handoff so a gate/confirm keeps the keyboard.
    modalOpen?: boolean;
    // True while the tab is frozen on its way to another window: input is
    // dropped, and undo, redo and replace do nothing.
    frozen?: boolean;
    // Fired once with the first window's line-ending style when the tab has
    // none yet (null: no line break in the window). Returns the separator
    // typed breaks get: the detected one, or the user's default for a null.
    ondetectending: (
      style: ReturnType<typeof detectBreakStyle>,
    ) => '\r\n' | '\n';
    // Fired after each successful apply, undo or redo so the state layer records
    // the fresh totals and sets the tab's dirty flag. It names this editor's own
    // session: the active tab may be another one by the time a result arrives.
    onapplied: OnApplied;
    // Global cursor position, total line count, and the current window's
    // top-of-viewport line, mirrored into the status bar and (the last one)
    // persisted so a restart restores the same scroll position.
    onstatus: (info: {
      line: number;
      col: number;
      totalLines: number;
      windowStartLine: number;
    }) => void;
    // An apply/read failed: the editor has locked to avoid state divergence.
    onerror: (message: string) => void;
    // The session's pending-operation gate: a replace all (or its undo or redo)
    // can still be running when this editor mounts.
    gate: OpGate;
    // Runs a whole-file operation on the session through the state layer, which
    // keeps the gate and the tab's totals and dirty flag right even if this
    // editor is gone by the time it finishes.
    runop: <T extends OpTotals>(
      sessionId: number,
      run: () => Promise<T>,
      changed: (result: T) => boolean,
    ) => Promise<T>;
    // The global 0-based line at the top of the viewport, once per frame while
    // scrolling, so a remount can open at the same place.
    ontopline?: (line: number) => void;
  }

  let {
    sessionId,
    initialTotalLines,
    initialTopLine = 0,
    initialCaret,
    insertLineEnding,
    dark,
    fontSize,
    fontFamily,
    wordWrap,
    lineNumbers: showLineNumbers,
    modalOpen = false,
    frozen = false,
    ondetectending,
    onapplied,
    onstatus,
    onerror,
    gate,
    runop,
    ontopline,
  }: Props = $props();

  let container: HTMLDivElement;
  let view: EditorView | undefined;
  // Byte/line geometry of the currently loaded window. windowStartOffset is fixed
  // while editing inside a window (edits never move the window's start); the end
  // offset tracks the window text's byte length. Line bounds are 0-based, end
  // exclusive.
  let windowStartLine = 0;
  let windowEndLine = 0;
  // The selection's global ends, which outlive a window swap, and the live
  // (window-local) selection they were last reconciled with.
  let globalSel: LineSelection = {
    anchor: { line: 0, col: 0 },
    head: { line: 0, col: 0 },
  };
  let globalSelSeq = 0;
  let lastLive: LineSelection = globalSel;
  let windowStartOffset = 0;
  let windowEndOffset = 0;
  // The window ends the file: its last byte is the file's. Else its document
  // ends with an empty stand-in line for the next line of the file.
  let windowEndsFile = false;
  // The byte before the window is a lone `\r`, and the byte after it a `\n`: the
  // window's two edges, where an edit can join a lone `\r` to a `\n` that the
  // window does not hold. Set by every read of a window; see `junctionRewrites`.
  let windowPrevLoneCr = false;
  let windowNextIsLf = false;
  // The loaded window as CodeMirror holds it has every line break as one `\n`;
  // the file's real separator of each break (in order) lives here, so a position
  // in the document converts to the right byte offset in the file.
  let breaks: string[] = [];
  let insertSep = '\n';
  // Seeded from the prop in onMount, then kept authoritative by every read/apply.
  let totalLines = 0;
  let totalBytes = 0;
  // Serializes applies: each transaction's edits are enqueued behind the previous
  // apply so the Rust core sees them in order (coordinates of a later edit assume
  // earlier ones already landed).
  let applyChain: Promise<void> = Promise.resolve();
  // Terminal: an apply/read failed, so the buffer no longer matches the file.
  // The editor goes read-only and no further edits or swaps are attempted.
  let locked = false;
  // Set once the editor is unmounted, so work that outlives it stops touching it.
  let gone = false;
  // Whole-file work in flight (replace all, undo, redo): while it counts, the
  // editor is read-only. A replace all pass drops typed input; an undo or redo
  // queues it for the replay, which runs once the work is over.
  let holds = 0;
  // How many of those holds queue typed input instead of dropping it.
  let queuingHolds = 0;
  // Counts every edit and undo, so a find can tell the content moved under it.
  let editSeq = 0;
  // What the last bracket move with a partner left, each tied to the selection
  // it set and to the edit count it was made at (see `recordsAfterSet`): the
  // partner a window read must load and show, and the partner the next read
  // focuses on.
  let partnerOwed: PartnerOwed | null = null;
  let bracketFocus: BracketFocus | null = null;
  // The install epoch whose budget check still scrolls to the partner.
  let partnerBudget: number | null = null;
  // True while a programmatic window swap replaces the document, so the update
  // listener does not mistake the replacement for a user edit, and the scroll
  // handler ignores the scroll-position changes the swap causes.
  let swapping = false;
  // Whether the view held focus when the current swap began.
  let hadFocusAtSwap = false;
  // Set when an undo or redo changed the document while a swap was running,
  // which the update listener does not track; the swap folds it in.
  let docChangedDuringSwap = false;
  // Guards against re-entrant swaps while one is in flight.
  let swapInFlight = false;
  // The position the screen is kept on while CodeMirror redraws a very long
  // wrapped line (see lineAnchor.ts); null when the anchor is off.
  let anchorPos: number | null = null;
  const anchorKey = {};
  // True while a press on the scroll bar is held, which stops swaps over a gap
  // line (see `swapAllowed`).
  let scrollbarHeld = false;
  let heldTimer: ReturnType<typeof setTimeout> | undefined;
  const heldKey = {};
  // A held press with no scroll event for this long is taken as released.
  const HELD_IDLE_MS = 400;
  let selRaf = 0;
  let topRaf = 0;
  // True while an undo/redo result is being mirrored into the CM document, so the
  // update listener does not re-send those (already-in-core) changes back to Rust.
  let applyingRemote = false;
  // True while the editor sets the view's selection to where the queued input
  // acts, which is no move of the user's.
  let settingSelection = false;
  // While a click waits in the queue the view shows it, but the caret the queued
  // input acts at is where the view's selection was before it: that position,
  // followed through the changes made meanwhile.
  let heldCaret: { anchor: number; head: number } | null = null;
  // Grouping context of the previous applied edit, used to decide whether the next
  // edit opens a new undo group or coalesces into the current one.
  let lastApplyTime = 0;
  let lastEditKind: string | null = null;
  // Set for the one edit a Replace makes, so it opens its own undo group.
  let forceNewGroup = false;
  // Set after a global delete: the text typed over the selection joins its group.
  let joinNextApply = false;
  // A global operation of this editor runs; the gate it holds is its own.
  let ownGlobalOp = false;
  // DEV/E2E counters: window installs, `windowed_apply` calls, global commands.
  let windowInstalls = 0;
  let applyCalls = 0;
  let globalCalls = 0;
  let bracketCalls = 0;
  let prevComposing = false;
  // Whether that edit was the text of a replayed composition, and the head of
  // the change log in front of it.
  let prevReplayed = false;
  let prevLogHead = -1;
  // Applies queued or running, for the exits that must not leave with one in
  // flight.
  let pendingApplies = 0;
  // DEV/automation: bumped wherever follow-on work starts, for `idle`.
  let activity = 0;
  const IDLE_FRAME_CAP_MS = 1000;

  const wrapCompartment = new Compartment();
  const themeCompartment = new Compartment();
  const gutterCompartment = new Compartment();
  const readOnlyCompartment = new Compartment();
  const keymapCompartment = new Compartment();
  const coreKeysCompartment = new Compartment();
  // The rebindable commands' keys, rebuilt whenever the shortcuts change.
  function currentKeymap(): Extension {
    return keymapExtension('windowed', platform.os, (id) =>
      shortcutsState.accel(id),
    );
  }
  // While the swap back to the caret keeps the editor editable, its key
  // bindings are taken out: a key does there what it did on <body> during any
  // other swap, with its default action and the window's accelerators intact.
  let keysParked = false;
  function parkKeys(parked: boolean): void {
    keysParked = parked;
    view?.dispatch({
      effects: [
        keymapCompartment.reconfigure(parked ? [] : currentKeymap()),
        coreKeysCompartment.reconfigure(parked ? [] : coreKeys),
      ],
    });
  }
  // CodeMirror's own keydown handling ends the moment after Escape in which Tab
  // leaves the editor. A key that lands while the keys are parked leaves it as
  // it was. The field is internal to CodeMirror.
  let tabFocusBefore: { event: KeyboardEvent; mode: number } | null = null;
  function tabFocusState(v: EditorView): { tabFocusMode: number } {
    return (v as unknown as { inputState: { tabFocusMode: number } })
      .inputState;
  }
  // The gutter renders global line numbers by adding the window's start line to
  // CM's local (1-based) line number. The closure reads the live windowStartLine,
  // so a swap repaints with the correct offset without reconfiguring.
  function gutterExtension(
    on: boolean,
    startLine: () => number = () => windowStartLine,
  ): Extension {
    return on
      ? [
          stickyLineNumbers((n) => String(n + startLine())),
          highlightActiveLineGutter(),
        ]
      : [];
  }

  function readOnlyExtension(on: boolean): Extension {
    return on
      ? [EditorState.readOnly.of(true), EditorView.editable.of(false)]
      : [];
  }
  function isReadOnly(): boolean {
    return (
      frozen ||
      ((locked || swapping || holds > 0 || gate.readOnly()) &&
        !swapKeepsInput())
    );
  }
  // The swap back to the caret leaves the editor editable, so focus and the
  // input method stay put: a composition begun while it runs is captured, and
  // the swap's transaction filter still rejects every other edit.
  function swapKeepsInput(): boolean {
    return keepsInput({
      swapping,
      replaySwap: replaySwapActive,
      locked,
      holds,
      gateReadOnly: gate.readOnly(),
      ownGlobalOp,
    });
  }
  function syncReadOnly(): void {
    view?.dispatch({
      effects: readOnlyCompartment.reconfigure(readOnlyExtension(isReadOnly())),
    });
  }
  // Whether the view held focus when the first of the current holds began.
  let holdHadFocus = false;
  // Keep the editor read-only until the returned function is called. Typed
  // input is dropped meanwhile, or queued for the replay with `queueInput`.
  // The editor loses focus while it is not editable; the last release gives
  // it back, as a swap's end does.
  function hold(queueInput = false): () => void {
    if (holds === 0) {
      holdHadFocus = view?.hasFocus ?? false;
    }
    holds += 1;
    if (queueInput) {
      queuingHolds += 1;
    }
    syncReadOnly();
    let released = false;
    return () => {
      if (!released) {
        released = true;
        holds -= 1;
        if (queueInput) {
          queuingHolds -= 1;
        }
        syncReadOnly();
        if (holds === 0) {
          restoreFocusAfterHold();
          triggerBudget();
          if (keptList.length > 0) {
            scheduleKept(0, false);
          }
        }
        resumeReplay();
      }
    };
  }
  function restoreFocusAfterHold(): void {
    const had = holdHadFocus;
    holdHadFocus = false;
    if (!had || locked || view === undefined) {
      return;
    }
    if (swapping) {
      // A swap the hold's work started: its end gives focus back.
      hadFocusAtSwap = true;
      return;
    }
    const active = document.activeElement;
    if (active === null || active === document.body) {
      view.focus();
    }
  }
  // The document span of the lines fully on screen, or null when none is.
  function visibleSpan(v: EditorView): { from: number; to: number } | null {
    // clientHeight leaves out a horizontal scrollbar covering the last line.
    const el = v.scrollDOM;
    const top = el.getBoundingClientRect().top + el.clientTop;
    return fullyVisibleLineSpan(
      v.viewportLineBlocks.map((b) => ({
        from: b.from,
        to: b.to,
        top: v.documentTop + b.top,
        bottom: v.documentTop + b.bottom,
      })),
      top,
      top + el.clientHeight,
    );
  }
  // Marks the Select All transaction, which the outside-window filter lets pass.
  const selectVisibleMark = Annotation.define<boolean>();
  // Select All covers what is on screen, not the whole loaded window; under the
  // "file" setting it asks for the whole file and returns at once.
  function selectVisible(
    v: EditorView,
    entry: SelectAllEntry = 'key',
  ): boolean {
    if (selectAllTarget(settingsState.largeSelectAll, entry) === 'file') {
      selectAllGate.request();
      return true;
    }
    const span = visibleSpan(v);
    if (span === null) {
      return false;
    }
    v.dispatch({
      selection: { anchor: span.from, head: span.to },
      userEvent: 'select',
      annotations: selectVisibleMark.of(true),
    });
    return true;
  }
  // Set by a keydown for the rest of its task: selections made while it is
  // set come from a key command, not from the native select-all.
  let keyActive = false;
  // The keydown CodeMirror is handling, for the same span as keyActive.
  let currentKeydown: KeyboardEvent | undefined;
  // The native (menu) select-all arrives as a DOM selection covering the whole
  // rendered viewport; replace it with the on-screen span. Under the "file"
  // setting the Select All it asked for takes over (see `selectionFilters`).
  function narrowNativeSelectAll(
    tr: Transaction,
  ): TransactionSpec | Transaction {
    const v = view;
    if (
      v === undefined ||
      swapping ||
      tr.selection === undefined ||
      selectAllTarget(settingsState.largeSelectAll, 'native') === 'file'
    ) {
      return tr;
    }
    const main = tr.selection.main;
    if (
      !isNativeSelectAll({
        docChanged: tr.docChanged,
        isSelect: tr.isUserEvent('select'),
        isPointer: tr.isUserEvent('select.pointer'),
        keyActive:
          keyActive || replayingKey || tr.annotation(offscreenMove) === true,
        from: main.from,
        to: main.to,
        viewportFrom: v.viewport.from,
        viewportTo: v.viewport.to,
      })
    ) {
      return tr;
    }
    const span = visibleSpan(v);
    if (span === null) {
      return tr;
    }
    return {
      selection: { anchor: span.from, head: span.to },
      userEvent: 'select',
      annotations: selectVisibleMark.of(true),
    };
  }

  const undoCommand: Command = () => {
    runUndo('undo');
    return true;
  };
  const redoCommand: Command = () => {
    runUndo('redo');
    return true;
  };
  // No CodeMirror `history()`: undo/redo is owned by the Rust journal (the whole
  // document lives there, not in CM), so Mod-z / Mod-Shift-z route to runUndo. A
  // local CM history would fight it — undoing only the window's slice of edits.
  const coreSetup: Extension = [
    highlightSpecialChars(),
    drawSelection(),
    dropCursor(),
    highlightActiveLine(),
    EditorView.domEventHandlers({
      keydown(event) {
        keyActive = true;
        currentKeydown = event;
        queueMicrotask(() => {
          keyActive = false;
          currentKeydown = undefined;
        });
        return false;
      },
      beforeinput(event) {
        const dir = historyInput(event.inputType);
        if (dir === null) {
          return false;
        }
        event.preventDefault();
        runUndo(dir);
        return true;
      },
    }),
    EditorState.transactionFilter.of(narrowNativeSelectAll),
  ];
  // Without a full visible line Select All takes the whole loaded window.
  const selectVisibleKey: Command = (v) => selectVisible(v) || selectAll(v);
  const coreKeys: Extension = keymap.of(
    coreKeyBindings({
      closeBox,
      selectVisible: selectVisibleKey,
      undo: undoCommand,
      redo: redoCommand,
    }),
  );
  // The document of a window's text: the lines CodeMirror would split it into.
  function docOf(text: string): Text {
    return Text.of(text.split(/\r\n?|\n/));
  }
  // The text of the marker over a part of a line the window does not hold.
  function markerLabel(bytes: number): string {
    return t('large.notLoaded', { size: formatFileSize(bytes) });
  }
  // What the hole extensions ask of the editor: the command of the key being
  // handled, and for the main view whether an end of the selection is hidden.
  const holeDeps: HoleDeps = {
    onMarker: (v, pos) => onMarkerClick(v, pos),
    recordedCommand: () => keyCommand(),
    hiddenEnd: () => {
      const holes = mainHoles();
      return holes !== undefined && hasHiddenEnd(globalSel, holes);
    },
  };
  function buildState(
    doc: Text,
    holes: RangeSet<HoleValue>,
    readFor: LineSelection | null,
  ): EditorState {
    return EditorState.create({
      doc,
      extensions: [
        // Required in every view, see the note in Editor.svelte.
        EditorView.cspNonce.of(readCspNonce()),
        coreSetup,
        holeExtensions(holes, readFor, holeDeps),
        // A drop during the swap back to the caret is refused, as read-only
        // refuses it during any other swap.
        Prec.highest(
          EditorView.domEventHandlers({
            drop: (e) => {
              if (!swapKeepsInput()) {
                return false;
              }
              e.preventDefault();
              return true;
            },
          }),
        ),
        keymapCompartment.of(keysParked ? [] : currentKeymap()),
        coreKeysCompartment.of(keysParked ? [] : coreKeys),
        // Applied at creation only: a setState here can move the caret (see the
        // `swapping` filter below) and the one phrase used is the control-char
        // tooltip, which picks up a new language the next time a file opens.
        cmPhraseExtension(),
        gutterCompartment.of(gutterExtension(showLineNumbers)),
        wrapCompartment.of(wordWrap ? EditorView.lineWrapping : []),
        // The find panel floats over the bottom of the editor.
        EditorView.scrollMargins.of(() => ({ bottom: findPanelInset() })),
        themeCompartment.of(varEditorTheme(dark)),
        readOnlyCompartment.of(readOnlyExtension(isReadOnly())),
        // Re-indent's change on a window's first line that is not the file's.
        // Registered before the global filters, which so still see the
        // transaction first and queue the chord while input acts outside the
        // window.
        reindentFilter(() => windowStartLine),
        // Commands that ignore readOnly (insertTab) could still change the
        // document mid-swap, and the update listener would drop that change.
        // The filters run as: the rejection of what acts outside the window,
        // the late text of a composition, the refusal of a user edit under a
        // selection too large for one window, the swap's refusal, then
        // Re-indent's filter above. A composition captured during the swap
        // back to the caret passes.
        globalFilters<KeyboardEvent>({
          swapping: () => swapping,
          locked: () => locked,
          holds: () => holds,
          capturing: () => capture !== null,
          pendingIme: () => pendingIme,
          late: () => Date.now() < lateUntil,
          replayPending: () => replayPending,
          draining: () =>
            draining &&
            !(
              drainWaits &&
              lateBehind !== null &&
              replayQueue.includes(lateBehind)
            ),
          keyActive: () => keyActive,
          keydown: () => currentKeydown,
          globalSel: () => globalSel,
          outside: (state) => inputOutside(state),
          coreOp: (state) => coreOp(globalSel, windowFor(state).holes),
          exempt: (tr) =>
            tr.annotation(selectVisibleMark) === true ||
            tr.annotation(captureMark) === true,
          captureMark: (tr) => tr.annotation(captureMark) === true,
          chord: (e) => replayKind(e, platform.os) === 'chord',
          bound: (e) => matchesBinding(keyLayers(), e, platform.os),
          defer: (run) => run(),
          queueText: (text) =>
            queueDeferred({ kind: 'text', text, userEvent: 'input.type' }),
          queueKey: (e) => queueDeferred({ kind: 'key', event: e }),
        }),
        // A Select All waiting to run takes no new edit from the user.
        EditorState.transactionFilter.of((tr) =>
          blockedWhilePending({
            pending: selectAllGate.pending(),
            docChanged: tr.docChanged,
            userEvent: tr.annotation(Transaction.userEvent),
            replayDispatch: tr.annotation(replayDispatchMark) === true,
            replayingKey,
          })
            ? []
            : tr,
        ),
        // setState tears down the DOM of the old window while the browser
        // selection still points into it, so the selection collapses and the
        // DOM observer syncs that wreckage back as a plain 'select'
        // transaction, landing the caret on the new window's last line. The
        // swap has already put the caret where the caller asked for, so during
        // a swap the DOM is not a selection source. Only DOM-derived syncs are
        // dropped: our own dispatches carry no userEvent, a pointer selection
        // carries 'select.pointer'. A composition captured in the swap back
        // to the caret keeps its syncs (see dropSwapSelect). The same factory
        // builds the filter that notes a native select-all, which must run
        // before that one.
        selectionFilters({
          swapping: () => swapping,
          keep: () => capture !== null && swapKeepsInput(),
          mode: () => settingsState.largeSelectAll,
          keyActive: () => keyActive,
          replayingKey: () => replayingKey,
          viewport: () =>
            view === undefined
              ? null
              : { from: view.viewport.from, to: view.viewport.to },
          // A swap that starts while the editor has no focus moves the DOM
          // selection over the whole window; only a focused editor asks.
          request: () => {
            if (view?.hasFocus) {
              selectAllGate.request();
            }
          },
        }),
        EditorView.updateListener.of((update) => {
          activity += 1;
          anchorOnUpdate(update);
          if (update.docChanged && keptList.length > 0) {
            keptList = mapKeptRequests(keptList, update.changes);
          }
          // A click made while input is queued, or a composition is open,
          // joins the queue and takes effect in its place in the order.
          if (
            selectQueued({
              pointer:
                update.selectionSet &&
                !update.docChanged &&
                update.transactions.some((tr) =>
                  tr.isUserEvent('select.pointer'),
                ),
              replayPending,
              capturing: capture !== null,
            })
          ) {
            queueSelect(update);
            reportSelection();
            return;
          }
          const act = updateActions({
            docChanged: update.docChanged,
            selectionSet: update.selectionSet,
            swapping,
            applyingRemote,
            capturing: capture !== null,
          });
          if (act.accumulate) {
            captureUpdate(update);
          }
          if (act.edit) {
            handleUserEdit(update);
          }
          if (act.track && !settingSelection) {
            if (heldCaret === null) {
              trackSelection(
                update.state,
                update.docChanged,
                'listener',
                undefined,
                forcedMovesOf(update, globalSel, windowStartLine),
              );
            } else if (update.docChanged) {
              heldCaret = {
                anchor: update.changes.mapPos(heldCaret.anchor),
                head: update.changes.mapPos(heldCaret.head),
              };
              trackSelection(update.state, true, 'listenerHeld', {
                anchor: livePos(update.state, heldCaret.anchor),
                head: livePos(update.state, heldCaret.head),
              });
            }
          }
          if (update.docChanged || update.selectionSet) {
            reportSelection();
          }
        }),
      ],
    });
  }

  function liveSelection(state: EditorState): LineSelection {
    const main = state.selection.main;
    const live: LineSelection = {
      anchor: livePos(state, main.anchor),
      head: livePos(state, main.head),
    };
    return main.undirectional ? { ...live, undirectional: true } : live;
  }
  // The ends a pointer selection or a Select All moves whatever their live
  // position says, because a kept global end is hidden where it is drawn.
  function forcedMovesOf(
    update: ViewUpdate,
    sel: LineSelection,
    startLine: number,
  ): { anchor: boolean; head: boolean } | undefined {
    if (!update.selectionSet || update.docChanged) {
      return undefined;
    }
    return forcedMoves({
      pointer: update.transactions.some((tr) =>
        tr.isUserEvent('select.pointer'),
      ),
      selectAll: update.transactions.some(
        (tr) => tr.annotation(selectVisibleMark) === true,
      ),
      startState: update.startState,
      next: update.state.selection.main,
      sel,
      startLine,
    });
  }
  // The one writer of globalSel; DEV builds trace every write.
  function setGlobalSel(next: LineSelection, tag: string): void {
    const prev = globalSel;
    globalSel = next;
    ({ partnerOwed, bracketFocus } = recordsAfterSet(
      { partnerOwed, bracketFocus },
      next,
      tag,
    ));
    if (import.meta.env.DEV) {
      globalSelSeq += 1;
      devTrace(
        `globalSel#${globalSelSeq} ${tag} anchor ${prev.anchor.line}->${next.anchor.line} head ${prev.head.line}->${next.head.line}`,
      );
    }
  }
  // Fold the state's live selection into the global one: a document change
  // replaces it, a selection change replaces the ends the user moved (and the
  // ends `moved` names, which moved without their position changing).
  function trackSelection(
    state: EditorState,
    docChanged: boolean,
    tag: string,
    liveOverride?: LineSelection,
    moved?: { anchor: boolean; head: boolean },
  ): void {
    const live = liveOverride ?? liveSelection(state);
    setGlobalSel(
      selectionAfterChange(
        globalSel,
        lastLive,
        live,
        windowStartLine,
        docChanged,
        moved,
      ),
      tag,
    );
    lastLive = live;
  }
  // Report the global caret Ln/Col, coalesced to one update per frame.
  function reportSelection(): void {
    if (selRaf !== 0) {
      return;
    }
    selRaf = requestAnimationFrame(() => {
      selRaf = 0;
      if (view === undefined) {
        return;
      }
      // The global head, which may lie outside the window after a swap.
      const head = globalSel.head;
      onstatus({
        line: head.line + 1,
        col: head.col + 1,
        totalLines,
        windowStartLine,
      });
    });
  }

  function lock(message: string): void {
    if (locked) {
      return;
    }
    locked = true;
    view?.dispatch({
      effects: readOnlyCompartment.reconfigure(readOnlyExtension(true)),
    });
    onerror(message);
  }
  // The edit kind of a transaction batch, used for undo grouping: a paste, a
  // deletion, an ordinary insertion, or anything else (e.g. programmatic).
  function editKind(update: ViewUpdate): string {
    const trs = update.transactions;
    if (trs.some((t) => t.isUserEvent('input.paste'))) {
      return 'paste';
    }
    if (trs.some((t) => t.isUserEvent('delete'))) {
      return 'delete';
    }
    if (trs.some((t) => t.isUserEvent('input'))) {
      return 'input';
    }
    return 'other';
  }
  // The geometry that turns a view's positions into the core's bytes. The main
  // view keeps its own in the variables above, the shadow in its record.
  interface Geometry {
    startLine: number;
    startOffset: number;
    endLine: number;
    endOffset: number;
    breaks: string[];
    prevLoneCr: boolean;
    nextIsLf: boolean;
  }
  function mainGeometry(): Geometry {
    return {
      startLine: windowStartLine,
      startOffset: windowStartOffset,
      endLine: windowEndLine,
      endOffset: windowEndOffset,
      breaks,
      prevLoneCr: windowPrevLoneCr,
      nextIsLf: windowNextIsLf,
    };
  }
  function takeMainGeometry(g: Geometry): void {
    windowStartOffset = g.startOffset;
    windowEndLine = g.endLine;
    windowEndOffset = g.endOffset;
    breaks = g.breaks;
    windowPrevLoneCr = g.prevLoneCr;
    windowNextIsLf = g.nextIsLf;
  }
  // The transaction's changes as global byte edits in the window `g`, plus the
  // rewrite of every lone `\r` the changes would join to a `\n` (appended after
  // the changes, in the same pre-apply coordinates). The window's break list and
  // its end follow the post-change document; its start moves only when the
  // byte just before it is rewritten to a longer separator.
  function convertUpdate(g: Geometry, update: ViewUpdate): ByteEdit[] {
    const docBefore = update.startState.doc.toString();
    const changes: RawChange[] = [];
    update.changes.iterChanges((fromA, toA, _fromB, _toB, inserted) => {
      changes.push({ fromA, toA, inserted: inserted.toString() });
    });
    const holesBefore = holeSpans(update.startState);
    const edits = mapChangesToEdits(
      g.startOffset,
      docBefore,
      g.breaks,
      insertSep,
      changes,
      holesBefore,
    );
    const junction = junctionRewrites(
      docBefore,
      g.breaks,
      changes,
      insertSep,
      g.prevLoneCr,
      g.nextIsLf,
      holesBefore,
    );
    for (const rewrite of junction.rewrites) {
      const at = g.startOffset + rewrite.at;
      edits.push({
        start: at,
        end: at + 1,
        text: insertSep,
        keep_start: true,
        cascade: true,
      });
    }
    g.breaks = junction.breaksAfter;
    g.startOffset += junction.startShift;
    g.prevLoneCr = junction.prevLoneCr;
    const docAfter = update.state.doc.toString();
    g.endOffset =
      g.startOffset +
      charToByte(docAfter, g.breaks, docAfter.length, holeSpans(update.state));
    g.endLine = g.startLine + update.state.doc.lines;
    return edits;
  }
  // Whether the edit opens a new undo group, shared by both views.
  function groupFor(update: ViewUpdate, viewComposing: boolean): boolean {
    const now = Date.now();
    const replayed = update.transactions.some(
      (tr) => tr.annotation(composedMark) === true,
    );
    const composing = viewComposing || replayed;
    const joins = joinsComposition({
      prevComposing,
      replayed: replayed || prevReplayed,
      elapsed: now - lastApplyTime,
      // The edit before this one added a single entry to the log.
      coreChanged: logHead() !== prevLogHead + 1,
    });
    const kind = editKind(update);
    // A Replace is a step of its own, however soon it follows other typing; the
    // text typed over a selection joins the global delete that cleared it.
    const newGroup = groupDecision({
      joinNextApply,
      forceNewGroup,
      prev: {
        time: lastApplyTime,
        kind: lastEditKind,
        composing: prevComposing,
      },
      current: {
        time: now,
        kind,
        composing,
        compositionStart: composing && !joins,
      },
    });
    joinNextApply = false;
    forceNewGroup = false;
    lastApplyTime = now;
    lastEditKind = kind;
    prevComposing = composing;
    prevReplayed = replayed;
    prevLogHead = logHead();
    return newGroup;
  }
  // Hand edits made in a view to the core. `shown` is whether the main view
  // already holds them; `lineDelta` is how many lines they added to the window.
  function dispatchEdits(
    edits: ByteEdit[],
    newGroup: boolean,
    shown: boolean,
    lineDelta: number,
  ): void {
    editSeq += 1;
    scheduleResultsRefresh();
    logChange({ edits: inApplyOrder(edits) }, shown);
    enqueueApply(edits, newGroup, lineDelta);
  }
  // A step that moved the core's line count and the window's by different
  // amounts: the window and the file no longer agree on where lines are. The
  // caller reads the window again.
  function junctionMismatch(coreDelta: number, windowDelta: number): void {
    traceSwap({ at: 'junctionMismatch', coreDelta, windowDelta });
  }
  function lineDeltaOf(update: ViewUpdate): number {
    return update.state.doc.lines - update.startState.doc.lines;
  }
  // A user edit inside the current window: translate the transaction's changes to
  // global byte edits, decide its undo group, and enqueue an apply.
  function handleUserEdit(update: ViewUpdate): void {
    const g = mainGeometry();
    const edits = convertUpdate(g, update);
    takeMainGeometry(g);
    dispatchEdits(
      edits,
      groupFor(update, view?.composing ?? false),
      true,
      lineDeltaOf(update),
    );
  }

  function enqueueApply(
    edits: ByteEdit[],
    newGroup: boolean,
    lineDelta: number,
  ): void {
    // The prop reads the host's current tab, which is another one by the time a
    // result arrives after a tab switch.
    const owner = sessionId;
    pendingApplies += 1;
    applyChain = applyChain.then(async () => {
      try {
        if (locked) {
          return;
        }
        if (!gate.canApply()) {
          // Unreachable while the editor is read-only; refusing here would
          // leave the typed text out of the core, so say so instead of
          // drifting.
          lock(t('editor.locked.write', { detail: 'busy' }));
          return;
        }
        const linesBefore = totalLines;
        let res: ApplyResult;
        try {
          applyCalls += 1;
          res = await invoke<ApplyResult>('windowed_apply', {
            sessionId: owner,
            edits,
            newGroup,
          });
        } catch (e) {
          lock(t('editor.locked.write', { detail: String(e) }));
          return;
        }
        if (import.meta.env.DEV) {
          const parked = parkWindowedResult();
          if (parked !== null) {
            await parked;
          }
        }
        totalBytes = res.total_bytes;
        totalLines = res.total_lines;
        onapplied(
          owner,
          res.total_bytes,
          res.total_lines,
          res.clean,
          res.generation,
        );
        const coreDelta = coreLineDelta(linesBefore, res.total_lines);
        if (coreDelta !== lineDelta) {
          junctionMismatch(coreDelta, lineDelta);
          void reloadWindow({ noKeep: true });
        }
        reportSelection();
      } finally {
        pendingApplies -= 1;
        notifyFlushWaiters();
      }
    });
  }
  // Set around the synchronous call of a key command the drain replays, so an
  // undo bound to that key runs in its place in the queue.
  let replayingKey = false;
  // An undo or redo asked for. It joins the replay queue while input is queued,
  // a composition is open (captured, or held by the window until it ends), a
  // swap runs or the shadow does, so it runs in the order it was pressed in;
  // otherwise it runs now. The queue holds it until the composition ends.
  function runUndo(dir: 'undo' | 'redo'): void {
    if (locked || frozen) {
      return;
    }
    const start = undoStart({
      replayingKey,
      // An earlier undo's hold lasts until the window it leaves is in.
      queued:
        replayPending ||
        capture !== null ||
        swapping ||
        shadow !== null ||
        queuingHolds > 0,
      composing: composingInWindow({
        started: view?.compositionStarted === true,
        capturing: capture !== null,
        givenUp: compositionGen === releaseGen,
      }),
    });
    if (start === 'queue') {
      queueUndo(dir);
    } else if (start === 'front') {
      // The undo key being replayed waits in its place.
      replayQueue.insertFirst({ kind: dir });
      replayPending = true;
    } else {
      runUndoNow(dir);
    }
  }
  function queueUndo(dir: 'undo' | 'redo'): void {
    replayQueue.enqueue({ kind: dir });
    replayPending = true;
    wakeShadow();
    notifyFlushWaiters();
    // Anything running carries on with the queue when it ends.
    if (
      !swapping &&
      capture === null &&
      shadow === null &&
      !draining &&
      holds === 0 &&
      replayTimer === undefined
    ) {
      resumeReplay();
    }
  }
  // Run an undo or redo: serialized behind the apply chain (so it never races an
  // in-flight edit), it invokes the Rust journal command and mirrors the result.
  // A "nothing to undo/redo" is a silent no-op; any other failure locks the editor
  // via the same path an apply failure does.
  function runUndoNow(dir: 'undo' | 'redo'): void {
    if (locked || swapping) {
      return;
    }
    // Input typed from here to the end of the undo is queued: it replays at
    // the caret the undo leaves, instead of landing on content about to change.
    const release = hold(true);
    // Same as `enqueueApply`: the session this undo was asked of.
    const owner = sessionId;
    applyChain = applyChain.then(async () => {
      try {
        if (locked || view === undefined) {
          return;
        }
        const holes = mainHoles();
        const reason = trackReason(globalSel, holes);
        const res = await coreUndo(owner, dir, trackOf(globalSel, holes));
        if (res === null) {
          return;
        }
        if (!res.reload_only) {
          // Records the fresh totals and sets the tab's dirty flag.
          onapplied(
            owner,
            res.total_bytes,
            res.total_lines,
            res.clean,
            res.generation,
          );
        }
        applyUndoResult(res, reason);
      } finally {
        release();
      }
    });
  }
  // The core's undo or redo. Null when there is nothing to undo or the editor
  // locked on a failure.
  async function coreUndo(
    owner: number,
    dir: 'undo' | 'redo',
    track: [LinePos, LinePos] | undefined,
  ): Promise<UndoResult | null> {
    try {
      return await runop(
        owner,
        () =>
          invoke<UndoResult>(
            dir === 'undo' ? 'windowed_undo' : 'windowed_redo',
            {
              sessionId: owner,
              ...(track !== undefined ? { track } : {}),
            },
          ),
        (r) => r.reload_only,
      );
    } catch (e) {
      const msg = String(e);
      if (msg.includes('nothing-to-undo') || msg.includes('nothing-to-redo')) {
        return null;
      }
      lock(t('editor.locked.undo', { detail: msg }));
      return null;
    }
  }
  // Whether the edits lie inside the window `g`, tracking its end as each
  // shifts it.
  function editsInWindow(g: Geometry, edits: UndoResult['edits']): boolean {
    let end = g.endOffset;
    for (const e of edits) {
      if (e.start < g.startOffset || e.end > end) {
        return false;
      }
      end += e.fill ? 0 : (e.len ?? byteLength(e.text)) - (e.end - e.start);
    }
    return true;
  }
  // Dispatch undo/redo edits into a view as local changes, byte to char mapped
  // (a run of break bytes the core rewrote in place changes the break list
  // only). Returns how many landed: one whose boundary falls inside a CRLF has no
  // document position and stops the rest.
  function mirrorEdits(
    v: EditorView,
    g: Geometry,
    edits: UndoResult['edits'],
  ): number {
    let landed = 0;
    for (const e of edits) {
      const step = mirrorStep(
        v.state.doc.toString(),
        g.breaks,
        g.startOffset,
        e,
        holeSpans(v.state),
      );
      if (step === null) {
        break;
      }
      if (step.change !== null) {
        v.dispatch({ changes: step.change });
      }
      g.breaks = step.breaks;
      landed += 1;
    }
    const docAfter = v.state.doc.toString();
    g.endOffset =
      g.startOffset +
      charToByte(docAfter, g.breaks, docAfter.length, holeSpans(v.state));
    g.endLine = g.startLine + v.state.doc.lines;
    return landed;
  }
  // The change an undo made lies outside the window: show it. A tracked
  // selection is revealed at its head, not replaced by a caret at the change;
  // one tracked only for a hidden end is not, as no window shows that end.
  function jumpAfterUndo(res: UndoResult, reason: TrackReason | null): void {
    const jump = undoJump(res.tracked, reason);
    if (jump.sel !== null) {
      setGlobalSel(jump.sel, 'undoJump');
      void loadWindow(jump.sel.head.line, 'reveal');
    } else {
      void loadWindow(res.first_line, 'goto');
    }
  }
  // The window shows what an undo changed by reading the core again where it
  // is, or at the change when it lies outside the window.
  function reloadOrJump(res: UndoResult, reason: TrackReason | null): void {
    logChange({ edits: res.edits }, false);
    if (editsInWindow(mainGeometry(), res.edits)) {
      void reloadWindow();
    } else {
      jumpAfterUndo(res, reason);
    }
  }
  // Mirror an undo/redo result into the view. If every applied edit lands inside
  // the current window's byte range, dispatch them as local CM changes (byte→char
  // mapped, suppressing the re-send to Rust); otherwise the change is off-window,
  // so reload the window at the change (standard editor jump-to-undo behaviour).
  // Whatever the view does not show yet is kept for the clicks made on it.
  // `reason` is why the selection was tracked, null when it was not.
  function applyUndoResult(res: UndoResult, reason: TrackReason | null): void {
    if (view === undefined) {
      releaseToken(res.token);
      return;
    }
    editSeq += 1;
    scheduleResultsRefresh();
    if (res.reload_only) {
      // A replace all undone or redone: the state layer has recorded the totals
      // and the dirty flag; the window shows the content as it is now.
      totalLines = res.total_lines;
      totalBytes = res.total_bytes;
      // The selection a window does not mirror follows the change.
      const reloaded = undoSelection({
        tracked: res.tracked,
        branch: 'reload_only',
      });
      if (reloaded.sel !== null) {
        setGlobalSel(reloaded.sel, 'undoReload');
      }
      if (res.token !== null) {
        logChange({ token: res.token }, false);
        void reloadWindow();
        return;
      }
      // A step that moved a spill file: the text is not sent, so the window is
      // read again, at the change when it lies outside.
      reloadOrJump(res, reason);
      return;
    }
    const linesBefore = totalLines;
    totalLines = res.total_lines;
    totalBytes = res.total_bytes;
    const g = mainGeometry();
    if (mirrorRefused(res.edits)) {
      // A line longer than a window holds is put back: the window reads the
      // core again instead of mirroring it.
      const reloaded = undoSelection({
        tracked: res.tracked,
        branch: 'reload_only',
      });
      if (reloaded.sel !== null) {
        setGlobalSel(reloaded.sel, 'undoReload');
      }
      reloadOrJump(res, reason);
      return;
    }
    if (!editsInWindow(g, res.edits)) {
      logChange({ edits: res.edits }, false);
      jumpAfterUndo(res, reason);
      return;
    }
    const windowLines = g.endLine - g.startLine;
    let landed: number;
    applyingRemote = true;
    try {
      landed = mirrorEdits(view, g, res.edits);
    } finally {
      applyingRemote = false;
    }
    takeMainGeometry(g);
    // A selection tracked for a hidden end is not the one the swap's fold
    // would have to replace with the mirrored edits' selection.
    if (swapping && landed > 0 && reason !== 'hidden') {
      docChangedDuringSwap = true;
    }
    if (landed < res.edits.length) {
      // An edit boundary inside a CRLF has no document position; the window
      // is reloaded from the core instead of guessing one.
      if (landed > 0) {
        logChange({ edits: res.edits.slice(0, landed) }, true);
      }
      logChange({ edits: res.edits.slice(landed) }, false);
      jumpAfterUndo(res, reason);
      return;
    }
    logChange({ edits: res.edits }, true);
    // The mirrored edits moved the selection to the window's; it is the
    // tracked one.
    const mirrored = undoSelection({ tracked: res.tracked, branch: 'mirror' });
    if (mirrored.sel !== null) {
      setGlobalSel(mirrored.sel, 'undoMirror');
      alignViewToGlobal(view);
    }
    const coreDelta = coreLineDelta(linesBefore, res.total_lines);
    if (coreDelta !== g.endLine - g.startLine - windowLines) {
      junctionMismatch(coreDelta, g.endLine - g.startLine - windowLines);
      void reloadWindow({ noKeep: true });
    }
    reportSelection();
  }
  // Load the window covering `target` (0-based global line). `mode` decides how the
  // scroll position is set afterward: 'preserve' keeps the line at the viewport top
  // fixed (no visual jump — used by scroll-triggered swaps), 'goto' scrolls the
  // target line to the top (used by an explicit jump), 'reveal' keeps the global
  // selection like 'preserve' and scrolls its head into view, 'reload' keeps the
  // view where it is but reads the window again even if it covers the same lines
  // (the content under it changed).
  // Enter/leave the swap phase. The whole swap — including the awaits inside
  // loadWindow — runs with the editor read-only: a keystroke landing between the
  // apply flush and the setState would be applied against the old window's byte
  // offsets and then silently overwritten by the swapped-in text, and one landing
  // between setState and the anchor rAF would be dropped by the `swapping` guard
  // in the update listener. Read-only closes both gaps honestly (input is briefly
  // refused instead of silently lost). endSwap is idempotent and always restores
  // the flag, so no exit path can wedge the editor in the ignore-edits state.
  // The content is non-editable during a swap, which can move focus to <body>.
  // endSwap gives focus back when the editor had it and nothing else holds it.
  // User document changes are rejected during a swap, and Tab is blocked so it
  // cannot walk focus out of the editor. The swap back to the caret is the one
  // exception to read-only (see swapKeepsInput): only a captured composition
  // gets through, and the swap waits for it before the setState.
  function beginSwap(): void {
    hadFocusAtSwap = view?.hasFocus ?? false;
    docChangedDuringSwap = false;
    swapping = true;
    view?.dispatch({
      effects: readOnlyCompartment.reconfigure(
        readOnlyExtension(frozen || !swapKeepsInput()),
      ),
    });
    if (swapKeepsInput()) {
      parkKeys(true);
    }
  }
  function endSwap(): void {
    if (!swapping) {
      return;
    }
    swapping = false;
    if (keysParked) {
      parkKeys(false);
    }
    if (!locked) {
      syncReadOnly();
      // A pointer selection made after the swap's setState was not tracked,
      // unless it was queued.
      if (
        view !== undefined &&
        !replayPending &&
        capture === null &&
        !queueHasSelect()
      ) {
        trackSelection(view.state, false, 'endSwapFold');
      }
      const active = document.activeElement;
      if (
        view !== undefined &&
        hadFocusAtSwap &&
        (active === null || active === document.body)
      ) {
        // WebKit scrolls a refocused editor to its caret, which a swap may
        // have clamped to the window's first line; keep the restored view.
        const top = view.scrollDOM.scrollTop;
        view.focus();
        view.scrollDOM.scrollTop = top;
      }
    }
    const after = swapEndAction({
      replayPending,
      replaySwap: replaySwapActive,
      capturing: capture !== null,
    });
    replaySwapActive = false;
    if (after === 'drain') {
      void drainReplay();
    } else if (after === 'resume') {
      resumeReplay();
    }
    notifySettled();
    releaseBudgetHold();
  }
  // Input typed while the selection lies outside the window (and fits one) is
  // queued, the window is swapped back to the selection, and the queue is then
  // replayed there as ordinary user transactions.
  // A pointer selection made while input is queued waits in the queue as
  // global byte offsets, and takes effect in its place in the order.
  interface SelectEnd {
    off: number;
    // How many logged core changes `off` already reflects.
    at: number;
  }
  interface SelectItem {
    kind: 'select';
    anchor: SelectEnd;
    head: SelectEnd;
    // A double-click or triple-click range: a Shift key turns it first.
    undirectional: boolean;
    // The pass that brings the ends up to date with the core, while one runs.
    mapping: Promise<void> | null;
  }
  type ReplayItem =
    // `composed` marks what a captured composition committed.
    | { kind: 'text'; text: string; userEvent: string; composed?: true }
    | {
        kind: 'key';
        event: KeyboardEvent;
        // A selection key whose effect on the global selection is done: it
        // only needs its replay on the window holding the head.
        handled?: true;
        // The selection to put back when that replay does nothing.
        restore?: LineSelection;
        // Queued by the reaching-delete path to be run after a window read.
        reaching?: true;
      }
    | {
        kind: 'copy' | 'cut';
        supply: (text: string | null) => void;
        written: Promise<boolean>;
      }
    // A copy or cut of a selection too large for the web clipboard: it goes
    // through a clip file, and nothing waits for a write.
    | { kind: 'copy' | 'cut'; clip: true }
    // A paste: what the clipboard holds is asked of the core when it is taken
    // out. `mark` was taken at the event, and stays as it was.
    | { kind: 'clipPaste'; mark: MarkInput }
    | SelectItem
    | { kind: 'undo' | 'redo' }
    // Held by an open composition: nothing passes it until its commit takes
    // the place.
    | { kind: 'slot' };
  // The queue and, with it, the clip reservations of the copies and cuts in it.
  const replayQueue = new ReplayQueue<ReplayItem>({
    reserve: () => invoke<Reservation>('clip_copy_reserve'),
    release: (token) => {
      invoke('clip_copy_release', { token }).catch(() => {});
    },
  });
  // True from the first queued item until the queue has drained, so nothing
  // overtakes it.
  let replayPending = false;
  let draining = false;
  let replayTimer: ReturnType<typeof setTimeout> | undefined;
  // The swap now running is the one that brings the window back to the
  // selection for the queue.
  let replaySwapActive = false;
  // The composition running while the selection lies outside the window, and the
  // state it began from. Its changes stay out of the core and out of globalSel;
  // they are undone when it ends and the committed text is replayed.
  let capture: ImeCapture | null = null;
  let captureStart: EditorState | null = null;
  // Marks the transaction that undoes a capture.
  const captureMark = Annotation.define<boolean>();
  // Marks a transaction the replay dispatches for input accepted earlier.
  const replayDispatchMark = Annotation.define<boolean>();
  // Marks the replayed text of a composition.
  const composedMark = Annotation.define<boolean>();
  // An input method key came and no composition has started yet.
  let pendingIme = false;
  // Until then, the last text of a capture that ended may still arrive.
  let lateUntil = 0;
  const LATE_MS = 100;
  // The queue item that text stands behind. Once it has left the queue, the
  // composition is in the view and the text belongs there too.
  let lateBehind: ReplayItem | null = null;
  // A capture whose composition runs this long with focus away is ended.
  const FOCUS_OUT_CAPTURE_LIMIT_MS = 30_000;
  // Counts the captures started, so a timer can tell its capture from a later one.
  let captureGen = 0;
  // When focus first left the editor during the open capture.
  let captureFocusOutAt: number | null = null;
  // The capture whose focus-out timer is running.
  let focusOutTimerGen = -1;
  // How long after a commit the swap back to the caret waits for the next
  // composition of the run.
  const CHAIN_MS = 40;

  function isWindows(): boolean {
    return platform.os === 'windows';
  }
  // The state the window's positions belong to: while a composition is
  // captured the view holds text the core does not, so that is the state the
  // composition began from.
  function captureBase(state: EditorState): EditorState {
    return capture !== null && captureStart !== null ? captureStart : state;
  }
  // The loaded window as the routing looks at it, for the main view's `state`.
  function windowFor(state: EditorState): WindowLines {
    const base = captureBase(state);
    return {
      startLine: windowStartLine,
      lineCount: base.doc.lines,
      holes: windowHoles(base, windowStartLine),
      reindentCore: () => reindentNeedsCore(base, windowStartLine),
      endsFile: windowEndsFile,
    };
  }
  // What the main view's holes say about a global selection.
  function mainHoles(): WindowHoles | undefined {
    return view === undefined ? undefined : windowFor(view.state).holes;
  }
  // Whether input acts outside the loaded window of `state`: the selection lies
  // outside it or in a part of a line not loaded, or an operation on it runs
  // in the core.
  function inputOutside(state: EditorState): boolean {
    return inputOutsideOf(globalSel, windowFor(state));
  }
  // Whether an operation on the global selection runs in the core: it is too
  // large for one window, or has a hidden end the window was read for.
  function selectionIsCoreOp(state: EditorState): boolean {
    return coreOp(globalSel, windowFor(state).holes);
  }
  // --- Pointer selections in the queue ---------------------------------------
  // Every change made to the core's content, in order: the edits of either
  // view, an undo or redo result, a replace all as its token. A queued
  // selection brings its offsets up to date by passing the changes it has not
  // seen yet, each exactly once. An entry goes once nothing can need it, and a
  // token it holds is released to the core.
  type CoreChange = { edits: ByteEdit[] } | { token: number };
  let changeLog: CoreChange[] = [];
  let logBase = 0;
  // The first logged change the main view does not show yet. A click made on
  // that view converts its offsets in the frame before it.
  let unshownFrom: number | null = null;

  function logHead(): number {
    return logBase + changeLog.length;
  }
  function logChange(change: CoreChange, shown: boolean): void {
    if (!shown && unshownFrom === null) {
      unshownFrom = logHead();
    }
    changeLog.push(change);
    for (const item of replayQueue.items) {
      if (item.kind === 'select') {
        advanceItem(item);
      }
    }
    trimLog();
  }
  function releaseToken(token: number | null): void {
    if (token !== null) {
      invoke('windowed_release_replace', { sessionId, token }).catch(() => {});
    }
  }
  // Forget the changes no queued selection and no stale view can still need.
  function trimLog(): void {
    let keep = logHead();
    if (unshownFrom !== null) {
      keep = Math.min(keep, unshownFrom);
    }
    for (const item of replayQueue.items) {
      if (item.kind === 'select') {
        keep = Math.min(keep, item.anchor.at, item.head.at);
      }
    }
    while (logBase < keep) {
      const gone = changeLog.shift();
      if (gone !== undefined && 'token' in gone) {
        releaseToken(gone.token);
      }
      logBase += 1;
    }
  }
  // Pass the edits logged after the end, up to the first token (whose mapping
  // is the core's). True when the end is up to date.
  function advanceEnd(end: SelectEnd): boolean {
    while (end.at < logHead()) {
      const change = changeLog[end.at - logBase];
      if (change === undefined || 'token' in change) {
        return change === undefined;
      }
      end.off = mapThrough(end.off, change.edits);
      end.at += 1;
    }
    return true;
  }
  // Bring a queued selection up to date: edits at once, a token through the
  // core in a pass that runs until nothing is left to pass.
  function advanceItem(item: SelectItem): void {
    if (item.mapping !== null) {
      return;
    }
    const anchorDone = advanceEnd(item.anchor);
    const headDone = advanceEnd(item.head);
    if (!anchorDone || !headDone) {
      item.mapping = mapEnds(item);
    }
  }
  async function mapEnds(
    item: SelectItem,
    first?: Promise<void>,
  ): Promise<void> {
    try {
      await first;
      for (;;) {
        const waiting = [item.anchor, item.head].filter(
          (end) => end.at < logHead(),
        );
        const at = Math.min(...waiting.map((end) => end.at));
        const change = changeLog[at - logBase];
        if (waiting.length === 0 || change === undefined) {
          break;
        }
        const group = waiting.filter((end) => end.at === at);
        if ('token' in change) {
          const out = await invoke<number[]>('windowed_map_replace', {
            sessionId,
            token: change.token,
            offsets: group.map((end) => end.off),
          });
          group.forEach((end, i) => {
            end.off = out[i] ?? end.off;
            end.at += 1;
          });
        } else {
          for (const end of group) {
            end.off = mapThrough(end.off, change.edits);
            end.at += 1;
          }
        }
      }
    } catch (e) {
      // A selection that left the queue meanwhile may have lost its token.
      if (replayQueue.includes(item)) {
        lock(t('editor.locked.write', { detail: String(e) }));
      }
    } finally {
      item.mapping = null;
    }
  }
  // Resolves once the selection is up to date with every change logged so far.
  async function mapped(item: SelectItem): Promise<void> {
    for (;;) {
      advanceItem(item);
      if (item.mapping === null) {
        return;
      }
      await item.mapping;
    }
  }
  function lastSelect(): SelectItem | null {
    for (let i = replayQueue.length - 1; i >= 0; i -= 1) {
      const item = replayQueue.items[i];
      if (item !== undefined && item.kind === 'select') {
        return item;
      }
    }
    return null;
  }
  // A document position of the view as a global byte offset. While a
  // composition is open the view holds text the core does not, so the position
  // is first taken back to the document the composition began from.
  function viewOffset(pos: number): number {
    const v = view;
    if (v === undefined) {
      return windowStartOffset;
    }
    let state = v.state;
    let at = pos;
    if (capture !== null && captureStart !== null) {
      at = toCaptureStart(capture.changes, captureStart.doc, pos);
      state = captureStart;
    }
    return (
      windowStartOffset +
      charToByte(state.doc.toString(), breaks, at, holeSpans(state))
    );
  }
  // A global line and column as an end in the core's frame: from the view when
  // its window holds the position, else asked of the core behind the edits
  // typed so far (a position in a part of a line not loaded is not held).
  async function coreEndOf(pos: LinePos): Promise<SelectEnd> {
    const v = view;
    if (v !== undefined) {
      const state =
        capture !== null && captureStart !== null ? captureStart : v.state;
      const local = pos.line - windowStartLine;
      if (
        local >= 0 &&
        local < state.doc.lines &&
        !hiddenAt(state, { line: local, col: pos.col })
      ) {
        const at = docPos(state, { line: local, col: pos.col });
        return {
          off:
            windowStartOffset +
            charToByte(state.doc.toString(), breaks, at, holeSpans(state)),
          at: unshownFrom ?? logHead(),
        };
      }
    }
    // The read runs behind everything dispatched so far; the changes the core
    // has made by then are the ones already in what it reads.
    return behindApplies(async () => {
      const here = logHead();
      const off = await invoke<number>('windowed_pos_offset', {
        sessionId,
        pos,
      });
      return { off, at: here };
    });
  }
  // Queue a pointer selection of the main view.
  function queueSelect(update: ViewUpdate): void {
    const prev = update.startState.selection.main;
    const next = update.state.selection.main;
    const at = unshownFrom ?? logHead();
    const last = lastSelect();
    // Where a kept global end is hidden the click is made where it is drawn,
    // so its position does not tell whether the end moved.
    const moved = pointerMoves(
      prev,
      next,
      last === null
        ? hiddenEnds(
            capture !== null && captureStart !== null
              ? captureStart
              : update.startState,
            globalSel,
            windowStartLine,
          )
        : { anchor: false, head: false },
    );
    const ends = queuedSelectEnds<SelectEnd>(
      prev,
      next,
      (pos) => ({ off: viewOffset(pos), at }),
      last !== null
        ? { anchor: { ...last.anchor }, head: { ...last.head } }
        : { anchor: { off: 0, at }, head: { off: 0, at } },
      moved,
    );
    const item: SelectItem = {
      kind: 'select',
      anchor: ends.anchor,
      head: ends.head,
      undirectional: ends.undirectional,
      mapping: null,
    };
    // Without a queued selection the end a click left alone is the global one.
    const unmoved: ('anchor' | 'head')[] = [];
    if (last === null) {
      if (!moved.anchor) {
        unmoved.push('anchor');
      }
      if (!moved.head) {
        unmoved.push('head');
      }
    }
    if (heldCaret === null && last === null) {
      heldCaret = { anchor: prev.anchor, head: prev.head };
    }
    const tail = replayQueue.items[replayQueue.length - 1];
    replayQueue.enqueueSelect(item);
    if (lateBehind !== null && lateBehind === tail && tail.kind === 'select') {
      lateBehind = item;
    }
    if (unmoved.length > 0) {
      const jobs = unmoved.map((key) => coreEndOf(globalSel[key]));
      item.mapping = mapEnds(
        item,
        Promise.all(jobs).then((resolved) => {
          unmoved.forEach((key, i) => {
            const end = resolved[i];
            if (end !== undefined) {
              item[key] = end;
            }
          });
        }),
      );
    } else {
      advanceItem(item);
    }
    trimLog();
  }
  // The global line and column of a byte offset, asked of the core.
  function globalPosOf(off: number): Promise<LinePos> {
    return invoke<LinePos>('windowed_offset_pos', {
      sessionId,
      offset: off,
    });
  }
  // Where a pointer selection that is up to date lies for the view `v` with the
  // window `g`: document positions when both ends are inside it, and always
  // the global selection. `onLoadedLines` is set when both ends are on lines
  // the window holds, so that a missing document position means a hidden end.
  async function placeSelect(
    v: EditorView,
    g: Geometry,
    item: SelectItem,
  ): Promise<{
    doc: { anchor: number; head: number } | null;
    global: LineSelection;
    onLoadedLines: boolean;
  }> {
    const text = v.state.doc.toString();
    const spans = holeSpans(v.state);
    const place = async (
      off: number,
    ): Promise<{ pos: number | null; global: LinePos }> => {
      const pos = placeOffset(off, g, totalLines, text, g.breaks, spans);
      if (pos === null) {
        return { pos: null, global: await globalPosOf(off) };
      }
      const local = livePos(v.state, pos);
      return {
        pos,
        global: { line: local.line + g.startLine, col: local.col },
      };
    };
    const anchor = await place(item.anchor.off);
    const head = await place(item.head.off);
    const onLine = (pos: LinePos): boolean =>
      pos.line >= g.startLine && pos.line < g.startLine + v.state.doc.lines;
    return {
      doc:
        anchor.pos !== null && head.pos !== null
          ? { anchor: anchor.pos, head: head.pos }
          : null,
      global: { anchor: anchor.global, head: head.global },
      onLoadedLines: onLine(anchor.global) && onLine(head.global),
    };
  }

  function replayState(): ReplayState {
    const v = view;
    const active = document.activeElement;
    return {
      locked: v === undefined || locked,
      focusElsewhere:
        v !== undefined &&
        active !== null &&
        active !== document.body &&
        !v.dom.contains(active),
      dropHold: holds > queuingHolds,
      queueHold: queuingHolds > 0,
      swapping,
      replayPending,
      outside: v !== undefined && inputOutside(v.state),
      globalPath: coreOp(globalSel, mainHoles()),
    };
  }
  // Whether input should be handled by the replay: focus is in the editor (or
  // nowhere) and the selection is outside the window, or a replay is running,
  // or an undo or redo is under way.
  function replayWanted(): boolean {
    return replayStateWanted(replayState());
  }
  // A copy or cut that waits to write the web clipboard is told there is
  // nothing to write.
  function refuseSupply(item: ReplayItem): void {
    if ((item.kind === 'copy' || item.kind === 'cut') && 'supply' in item) {
      item.supply(null);
    }
  }
  function dropReplay(): void {
    for (const item of replayQueue.items) {
      refuseSupply(item);
    }
    replayQueue.dropAll();
    releaseResolved();
    heldCaret = null;
    reloadAsked = null;
    endQueue();
    replaySwapActive = false;
    partnerOwed = null;
    clearTimeout(replayTimer);
    replayTimer = undefined;
    trimLog();
    wakeShadow();
    notifySettled();
  }
  // The queue is through or dropped: nothing is owed to it any more.
  function endQueue(): void {
    replayPending = false;
    revealOwed = false;
    keptScroll = false;
  }
  // The line the window is read around to show the selection: a selection no
  // window holds, or one with an end the window cannot show, is shown at its
  // head.
  function replayTarget(): number {
    return !coreOp(globalSel, mainHoles())
      ? windowStartFor(globalSel, totalLines) + MARGIN_LINES
      : globalSel.head.line;
  }
  function startReplaySwap(): void {
    devTrace('startReplaySwap');
    replayTimer = undefined;
    replayPending = true;
    const action = replayStartAction({
      gone: view === undefined,
      locked,
      swapping,
      capturing: capture !== null,
      composing: view?.composing === true,
      holds,
    });
    if (action === 'drop') {
      dropReplay();
      return;
    }
    // The end of the swap, the capture or the undo carries on with the queue.
    if (action === 'wait') {
      return;
    }
    // An item judged by the selection alone needs no window on the caret.
    if (!draining && headRouted()) {
      void drainReplay();
      return;
    }
    // The layout may have changed since the table was last read.
    refreshAltGr();
    const target = replayTarget();
    // A key that must read the window around the caret first is judged again
    // once the read is in: it is not asked to read twice.
    const asked = replayQueue.head;
    if (
      asked !== undefined &&
      view !== undefined &&
      mainHeadDecision(view) === 'reload'
    ) {
      reloadAsked = asked;
    }
    replaySwapActive = true;
    keptScroll = false;
    void loadWindow(target, 'reveal');
    // The keys that got here may have come with focus on <body>.
    hadFocusAtSwap = true;
  }
  // The queue's head key, once the window was read around the caret for it.
  let reloadAsked: ReplayItem | null = null;
  // What the queue's head does at the selection `sel`, from a dry run on the
  // window `state` of the view `v` it runs in (see `reachDecision`). Asked only
  // when the step would otherwise be 'run': nothing busy (`busy`) and the
  // window holds the selection, and only of a key.
  function headDecision(
    v: EditorView,
    state: EditorState,
    head: ReplayItem | undefined,
    sel: LineSelection,
    win: WindowLines,
    busy: boolean,
  ): ReachDecision {
    if (
      head === undefined ||
      head.kind !== 'key' ||
      head.handled === true ||
      busy ||
      !insideWindow(sel, win.startLine, win.lineCount, win.holes, win.endsFile)
    ) {
      return 'run';
    }
    const command = commandOfKey(head.event);
    return command === null
      ? 'run'
      : reachDecision(
          state,
          command,
          sel,
          readForOf(state),
          (range, forward) => v.moveToLineBoundary(range, forward),
          win.startLine,
        );
  }
  // The same for the main view: a head that must read the window around the
  // caret first and still must after one such read is refused.
  function mainHeadDecision(v: EditorView): ReachDecision {
    const head = replayQueue.head;
    const decision = headDecision(
      v,
      captureBase(v.state),
      head,
      globalSel,
      windowFor(v.state),
      swapping || holds > 0,
    );
    return decision === 'reload' && head !== undefined && head === reloadAsked
      ? 'refuse'
      : decision;
  }
  // Whether the window holds the selection the queued input acts at, and the
  // queue's head may run there.
  function replayWindowReady(
    v: EditorView,
    decision: ReachDecision = mainHeadDecision(v),
  ): boolean {
    const win = windowFor(v.state);
    return readyWithPartner(
      replayReady(
        globalSel,
        win.startLine,
        win.lineCount,
        win.holes,
        decision,
        win.endsFile,
      ),
      partnerOwed,
      editSeq,
    );
  }
  // Whether the window `win` holds the selection `sel`, or shows its head when
  // an operation on it runs in the core.
  function windowHoldsSel(sel: LineSelection, win: WindowLines): boolean {
    return replayReady(
      sel,
      win.startLine,
      win.lineCount,
      win.holes,
      undefined,
      win.endsFile,
    );
  }
  // Whether the window has still to follow the selection.
  function owedNow(): boolean {
    return (
      revealOwed &&
      view !== undefined &&
      !windowHoldsSel(globalSel, windowFor(view.state))
    );
  }
  // Carry on with the queued input once nothing holds it back: swap back to
  // the selection when the queue's head needs the caret and the window does not
  // hold it, else drain the queue. Nothing runs in a view that a captured
  // composition is changing: its end carries on.
  function resumeReplay(): void {
    if (
      !replayPending ||
      capture !== null ||
      swapping ||
      draining ||
      shadow !== null ||
      holds > 0 ||
      replayTimer !== undefined
    ) {
      return;
    }
    if (view === undefined || locked) {
      dropReplay();
      return;
    }
    const action = resumeAction(
      replayQueue.head?.kind ?? null,
      replayWindowReady(view),
      keptScroll,
      owedNow(),
    );
    if (action === 'swap') {
      startReplaySwap();
    } else {
      void drainReplay();
    }
  }

  function queueReplay(item: ReplayItem): void {
    replayQueue.enqueue(item);
    wakeShadow();
    notifyFlushWaiters();
    if (!replayPending) {
      if (holds > 0) {
        replayPending = true;
      } else {
        startReplaySwap();
      }
    }
  }
  // Start the swap after `delay` ms, restarting a wait that is already running.
  function armReplaySwap(delay: number): void {
    replayPending = true;
    clearTimeout(replayTimer);
    replayTimer = setTimeout(startReplaySwap, delay);
  }
  // Never swap inside a filter: the swap starts in the next task.
  function queueDeferred(item: ReplayItem): void {
    replayQueue.enqueue(item);
    wakeShadow();
    notifyFlushWaiters();
    if (!replayPending) {
      armReplaySwap(0);
    }
  }
  // Run an item that acts at the caret in the view `v`. `current` says whether
  // the view is still the one the item belongs to once a clipboard write is
  // through.
  async function runReplayItem(
    v: EditorView,
    item: ReplayItem,
    current: () => boolean,
    restore: (sel: LineSelection) => void = restoreMainSelection,
  ): Promise<void> {
    if (item.kind === 'text') {
      v.dispatch(
        item.userEvent === 'input.paste'
          ? pasteSpec(v.state, item.text, lastLinewiseCopy())
          : v.state.replaceSelection(item.text),
        {
          userEvent: item.userEvent,
          scrollIntoView: true,
          annotations:
            item.composed === true
              ? [replayDispatchMark.of(true), composedMark.of(true)]
              : replayDispatchMark.of(true),
        },
      );
    } else if (item.kind === 'key') {
      replayingKey = true;
      recordedKey = { event: item.event };
      let handled = false;
      try {
        handled = runScopeHandlers(v, item.event, 'editor');
        // A key no binding names runs the command its layout resolves.
        if (
          runsRecordedCommand(
            handled,
            item.reaching === true,
            commandChain(keyLayers(), item.event, platform.os).length,
          )
        ) {
          handled = keyCommand()?.(v) === true;
        }
      } finally {
        replayingKey = false;
        recordedKey = null;
      }
      // A move that waits for a layout measure is part of this key.
      await deferredMove(v);
      if (!handled && item.restore !== undefined) {
        restore(item.restore);
      }
    } else if (
      (item.kind === 'copy' || item.kind === 'cut') &&
      'supply' in item
    ) {
      // The routing sent the ones whose selection grew past one window through
      // a clip, so this selection fits.
      const copied = copiedRange(v.state);
      rememberCopy(v.state);
      item.supply(copied.text === '' && !copied.linewise ? null : copied.text);
      if (!(await item.written)) {
        return;
      }
      // Delete only after the write succeeded, as editorCut does.
      if (item.kind === 'cut' && current()) {
        v.dispatch({
          changes: copied.ranges,
          userEvent: 'delete.cut',
          scrollIntoView: true,
          annotations: replayDispatchMark.of(true),
        });
      }
    }
  }
  // A Select Line or multi-click selection is shown undirectional only when
  // the window holds both of its ends.
  function viewFlag(
    sel: LineSelection,
    state: EditorState,
    startLine: number,
  ): boolean {
    return (
      sel.undirectional === true &&
      insideWindow(
        sel,
        startLine,
        state.doc.lines,
        windowHoles(state, startLine),
      )
    );
  }
  // Show the selection the queued input acts at in the view, which may have
  // been moved by a click meanwhile. Set only when it differs, so consecutive
  // vertical moves keep the goal column. Neither the global selection nor the
  // edit bookkeeping sees it.
  function setViewSelection(
    v: EditorView,
    anchor: number,
    head: number,
    undirectional = false,
  ): void {
    const main = v.state.selection.main;
    if (
      main.anchor === anchor &&
      main.head === head &&
      main.undirectional === undirectional
    ) {
      return;
    }
    settingSelection = true;
    try {
      v.dispatch({ selection: viewSelection(anchor, head, undirectional) });
    } finally {
      settingSelection = false;
    }
  }
  // The view's positions for the global selection: an end outside the window
  // sits on its edge, one in a part of a line not loaded at the nearest edge
  // of its marker.
  function viewEnds(state: EditorState): { anchor: number; head: number } {
    const live = toLiveSelection(globalSel, {
      startLine: windowStartLine,
      lineCount: state.doc.lines,
      lineLength: (local) => lineLength(state, local),
    });
    return {
      anchor: docPos(state, live.anchor),
      head: docPos(state, live.head),
    };
  }
  // Show the global selection in the view. The live selection is read back from
  // the view: the global one keeps the hidden end.
  function alignViewToGlobal(v: EditorView): void {
    const ends = viewEnds(v.state);
    setViewSelection(
      v,
      ends.anchor,
      ends.head,
      viewFlag(globalSel, v.state, windowStartLine),
    );
    lastLive = liveSelection(v.state);
    heldCaret = null;
  }
  // A bracket move whose partner the view has: the selection is set and shown
  // as CodeMirror's command does, also when the head stays. `replayingKey`
  // keeps the Select All filters from taking a selection that covers the
  // rendered range for the browser's select-all. `at` is the partner bracket.
  function bracketHere(v: EditorView, sel: LineSelection, at: LinePos): void {
    setGlobalSel(sel, 'bracket');
    bracketFocus = { at, sel, editSeq };
    const ends = viewEnds(v.state);
    replayingKey = true;
    settingSelection = true;
    try {
      v.dispatch(bracketTransaction(ends.anchor, ends.head));
    } finally {
      settingSelection = false;
      replayingKey = false;
    }
    lastLive = liveSelection(v.state);
    heldCaret = null;
  }
  // What a step of the drain does once it has waited with `item` left at the
  // queue's head: 'again' judges the queue anew, 'stop' leaves it to a captured
  // composition, 'go' carries on. Nothing may be awaited before what follows.
  function lookAfterWait(
    v: EditorView,
    item: ReplayItem,
  ): 'again' | 'stop' | 'go' {
    if (
      locked ||
      swapping ||
      holds > 0 ||
      view !== v ||
      replayQueue.head !== item
    ) {
      return 'again';
    }
    return capture !== null ? 'stop' : 'go';
  }
  // A pointer selection that has caught up with the core takes effect: the
  // view shows it when its window holds both ends, and the global selection is
  // set either way. Otherwise the next step brings the window to it.
  async function runSelect(
    v: EditorView,
    item: SelectItem,
  ): Promise<'again' | 'stop' | 'go'> {
    drainWaits = true;
    try {
      await applyChain;
      await mapped(item);
      // A view that holds a composition's preview must not be read.
      const before = lookAfterWait(v, item);
      if (before !== 'go') {
        return before;
      }
      const place = await placeSelect(v, mainGeometry(), item);
      const after = lookAfterWait(v, item);
      if (after !== 'go') {
        return after;
      }
      replayQueue.take();
      heldCaret = null;
      if (place.doc !== null) {
        setViewSelection(
          v,
          place.doc.anchor,
          place.doc.head,
          item.undirectional,
        );
        lastLive = liveSelection(v.state);
        setGlobalSel(
          toGlobalSelection(lastLive, windowStartLine),
          'runSelectA',
        );
      } else {
        setGlobalSel(
          placedGlobal(place.global, item.undirectional),
          'runSelectB',
        );
        if (place.onLoadedLines) {
          // An end is hidden: the view draws it at the edge of its marker.
          alignViewToGlobal(v);
        }
      }
      return 'go';
    } finally {
      drainWaits = false;
    }
  }
  // --- Global operations -----------------------------------------------------
  // A selection too large for one window is edited as an operation on the file
  // in the core, from the lines and columns of its ends. The window swap that
  // follows shows the result.
  // The editor's own key commands, which the table of selection commands has
  // no other way to know.
  const ownCommands: OwnCommands = {
    closeBox,
    selectVisible: selectVisibleKey,
    undo: undoCommand,
    redo: redoCommand,
  };
  function commandsOf(item: ReplayItem | undefined): Command[] {
    return item !== undefined && item.kind === 'key'
      ? commandChain(keyLayers(), item.event, platform.os)
      : [];
  }
  function mainWindow(): WindowLines {
    return view === undefined
      ? { startLine: windowStartLine, lineCount: 0 }
      : windowFor(view.state);
  }
  function routeOf(item: ReplayItem, sel: LineSelection): GlobalAction {
    return globalItemAction({
      item,
      sel,
      commands: commandsOf(item),
      panelOpen: panelOpen(),
      own: ownCommands,
      totalLines,
      win: mainWindow(),
    });
  }
  // Whether the queue's head is judged by the selection alone and so needs no
  // window on the caret first.
  function headRouted(): boolean {
    const item = replayQueue.head;
    if (item === undefined || capture !== null || shadow !== null) {
      return false;
    }
    const route = routeOf(item, globalSel);
    // A bracket key is judged by the selection once an earlier step has shown
    // it, and so is an undo key routed by a selection too large for a window.
    if (
      route.type === 'bracket' ||
      route.type === 'undo' ||
      route.type === 'redo'
    ) {
      return !owedNow();
    }
    return route.type !== 'normal';
  }
  function restoreMainSelection(sel: LineSelection): void {
    setGlobalSel(sel, 'restoreMain');
    if (view !== undefined) {
      alignViewToGlobal(view);
    }
  }
  function startOf(sel: LineSelection): LinePos {
    const { anchor, head } = sel;
    const headFirst =
      head.line < anchor.line ||
      (head.line === anchor.line && head.col < anchor.col);
    return headFirst ? head : anchor;
  }
  async function invokeGlobal(
    owner: number,
    op: GlobalOp,
    sel: LineSelection,
    text: string,
    sep: string,
    lines: [number, number],
  ): Promise<GlobalResult> {
    const ends = { sessionId: owner, anchor: sel.anchor, head: sel.head };
    if (op === 'reindentFirst') {
      const r = await invoke<IndentResult>('windowed_reindent_first', {
        ...ends,
        newGroup: true,
      });
      return { ...r, sel: { anchor: r.anchor, head: r.head } };
    }
    if (op === 'indent' || op === 'outdent') {
      const r = await invoke<IndentResult>('windowed_indent_range', {
        ...ends,
        outdent: op === 'outdent',
        insertSep: sep,
        mapLines: lines,
        newGroup: true,
      });
      return { ...r, sel: { anchor: r.anchor, head: r.head } };
    }
    if (op === 'enter') {
      const r = await invoke<RangeResult>('windowed_enter', {
        ...ends,
        insertSep: sep,
        newGroup: true,
      });
      return { ...r, sel: { anchor: r.cursor, head: r.cursor } };
    }
    const r = await invoke<RangeResult>('windowed_replace_range', {
      ...ends,
      text: opText(op, text, sep),
      insertSep: sep,
      newGroup: true,
    });
    // A split line leaves the caret where the selection began.
    const at = op === 'split' ? startOf(sel) : r.cursor;
    return { ...r, sel: { anchor: at, head: at } };
  }
  // One clip copy of a range of the session. It ends with an outcome that
  // shows no message, whatever it is.
  // `item` holds the reservation made when it was queued, which the core
  // releases when the copy ends, however it ends.
  async function copyToClip(
    owner: number,
    c: ClipCopy,
    item: ReplayItem,
  ): Promise<ClipOutcome> {
    traceSwap({ at: 'clipCopy' });
    const reservation = (await replayQueue.reservationOf(item)) ?? null;
    let outcome: FinishOutcome = 'drop';
    try {
      const done = await invoke<ClipOutcome>('clip_copy_session', {
        sessionId: owner,
        anchor: c.copy.anchor,
        head: c.copy.head,
        linewise: c.linewise,
        reservation,
      });
      outcome = 'clip';
      return done;
    } finally {
      // A reservation the command took is released there; one it never reached
      // is given back here.
      replayQueue.finish(item, outcome);
    }
  }
  // What an operation that changed nothing reports: the totals are the
  // editor's own and unused.
  function unchanged(): GlobalResult {
    return {
      edits: [],
      sel: globalSel,
      total_bytes: totalBytes,
      total_lines: totalLines,
      clean: true,
      generation: 0,
    };
  }
  // A cut through a clip: the selection leaves the file only if the clip was
  // offered, in the same operation, so no other edit comes in between.
  async function invokeClipCut(
    owner: number,
    cut: ClipCut,
    item: ReplayItem,
    sep: string,
  ): Promise<GlobalResult> {
    const { removed } = await runClipCut({
      offer: () => copyToClip(owner, cut, item),
      remove: async () => {
        const head =
          cut.remove.head === 'end'
            ? await invoke<LinePos>('windowed_end_pos', { sessionId: owner })
            : cut.remove.head;
        return invoke<RangeResult>('windowed_replace_range', {
          sessionId: owner,
          anchor: cut.remove.anchor,
          head,
          text: '',
          insertSep: sep,
          newGroup: true,
        });
      },
    });
    if (removed === null) {
      return unchanged();
    }
    return {
      ...removed,
      sel: { anchor: removed.cursor, head: removed.cursor },
    };
  }
  // Take `item` off the queue when it is its head.
  // Drop the queue's head without running it.
  function dropHead(): void {
    const item = replayQueue.take();
    if (item !== undefined) {
      replayQueue.finish(item, 'drop');
    }
    trimLog();
  }
  function takeItem(item: ReplayItem): void {
    if (replayQueue.takeIf(item)) {
      trimLog();
    }
  }
  // A copy through a clip, behind the edits typed so far. The file and the
  // window stay as they are; input meanwhile waits in the queue.
  async function runClipCopy(item: ReplayItem, c: ClipCopy): Promise<void> {
    if (c.refuseSupply) {
      refuseSupply(item);
    }
    const owner = sessionId;
    try {
      await behindApplies(() => copyToClip(owner, c, item));
    } catch {
      // A copy that failed shows no message, as a cut to the web clipboard.
    } finally {
      replayQueue.finish(item, 'drop');
    }
  }
  // Whether the editor has the focus, so that a paste the system sends to the
  // focused element reaches it.
  function editorFocused(): boolean {
    return (
      view !== undefined &&
      document.hasFocus() &&
      view.dom.contains(document.activeElement)
    );
  }
  // What the clipboard holds for a queued paste. The answer is kept while the
  // paste waits for a swap or a hold, so it is asked once.
  // A clip it holds is pinned: the pin goes back when the paste has run or is
  // dropped.
  const resolvedPastes = new Map<ReplayItem, Resolved>();
  function forgetResolved(item: ReplayItem): void {
    const known = resolvedPastes.get(item);
    resolvedPastes.delete(item);
    if (known?.kind === 'clip') {
      known.release();
    }
  }
  function releaseResolved(): void {
    for (const known of resolvedPastes.values()) {
      if (known.kind === 'clip') {
        known.release();
      }
    }
    resolvedPastes.clear();
  }
  async function resolvePaste(item: ReplayItem): Promise<Resolved> {
    if (item.kind !== 'clipPaste') {
      return { kind: 'none' };
    }
    const known = resolvedPastes.get(item);
    if (known !== undefined) {
      return known;
    }
    const v = view;
    const via = windowedTextVia({
      fits: !coreOp(globalSel, mainHoles()),
      editable:
        v !== undefined &&
        !locked &&
        v.state.facet(EditorView.editable) &&
        !v.state.readOnly,
      focused: editorFocused(),
    });
    let resolved: Resolved = { kind: 'none' };
    try {
      resolved = await resolveClip(
        { ...pasteEnv, focusStill: editorFocused },
        item.mark,
        via,
        // A read the focus leaving cuts off goes to the core, in order.
        { onFocusLeft: 'system' },
      );
    } catch {
      // Nothing is pasted.
    }
    if (resolved.kind === 'clip' || resolved.kind === 'system') {
      resolvedPastes.set(item, resolved);
    }
    return resolved;
  }
  // The text of another app that the page read goes on as typed text; a clip
  // or the system's text goes into the file in the core.
  function pasteCall(item: ReplayItem): (() => Promise<GlobalResult>) | null {
    if (item.kind !== 'clipPaste') {
      return null;
    }
    const owner = sessionId;
    const sep = insertSep;
    return async () => {
      const resolved = await resolvePaste(item);
      if (replayQueue.head !== item) {
        // The queue was dropped meanwhile.
        forgetResolved(item);
        return unchanged();
      }
      if (resolved.kind === 'text') {
        replayQueue.replaceAt(0, {
          kind: 'text',
          text: resolved.text,
          userEvent: 'input.paste',
        });
        return unchanged();
      }
      replayQueue.takeIf(item);
      trimLog();
      if (resolved.kind === 'none') {
        return unchanged();
      }
      // The paste lets go of the pin itself.
      resolvedPastes.delete(item);
      const sel = globalSel;
      const ends = { sessionId: owner, anchor: sel.anchor, head: sel.head };
      const caret =
        sel.anchor.line === sel.head.line && sel.anchor.col === sel.head.col;
      ownGlobalOp = true;
      try {
        globalCalls += 1;
        return await runop(
          owner,
          async () => {
            const r = await runWindowedPaste<RangeResult>(
              {
                pasteClip: (pin, info) =>
                  invoke<RangeResult>('windowed_paste_clip', {
                    ...ends,
                    pin,
                    linewise: info.linewise && caret,
                    insertSep: sep,
                    newGroup: true,
                  }),
                pasteSystem: () =>
                  invoke<RangeResult>('windowed_paste_system', {
                    ...ends,
                    insertSep: sep,
                    newGroup: true,
                  }),
                clipStatus: () =>
                  invoke<ClipInfo | null>('clip_status', { mark: null }),
                pin: (clipId) => invoke<number>('clip_pin', { clipId }),
                unpin: (pin) => {
                  invoke('clip_unpin', { pin }).catch(() => {});
                },
                report: (error) => {
                  convertController.report(t('convert.failed', { error }));
                },
              },
              resolved,
            );
            if (r.kind === 'gone') {
              return unchanged();
            }
            if (import.meta.env.DEV) {
              const parked = parkGlobalOp();
              if (parked !== null) {
                await parked;
              }
            }
            const done = r.value;
            return { ...done, sel: { anchor: done.cursor, head: done.cursor } };
          },
          (r) => r.edits.length > 0,
        );
      } finally {
        ownGlobalOp = false;
        notifyFlushWaiters();
      }
    };
  }
  // The call of the global operation `action` makes for `item`, on the
  // selection as it is when the call runs. Null for an action that is none.
  function callFor(
    action: GlobalAction,
    item: ReplayItem,
  ): (() => Promise<GlobalResult>) | null {
    if (action.type === 'clipPaste') {
      return pasteCall(item);
    }
    let op: GlobalOp;
    let text = '';
    let cut: ClipCut | null = null;
    if (action.type === 'deleteFirst') {
      op = 'delete';
    } else if (action.type === 'op') {
      op = action.op;
      if (action.op === 'clipCut') {
        cut = action.cut;
      }
      if (op === 'replace' && item.kind === 'text') {
        text = item.text;
      }
    } else {
      return null;
    }
    const clipCut = cut;
    const owner = sessionId;
    const sep = insertSep;
    const consumes = action.type === 'op';
    const joins = action.type === 'deleteFirst';
    return async () => {
      // The item is done with once its operation starts, except the text a
      // delete clears the selection for.
      if (consumes && replayQueue.takeIf(item)) {
        trimLog();
      }
      if (clipCut !== null && clipCut.refuseSupply) {
        refuseSupply(item);
      }
      const sel = globalSel;
      const lines: [number, number] = [windowStartLine, windowEndLine];
      ownGlobalOp = true;
      try {
        globalCalls += 1;
        const res = await runop(
          owner,
          async () => {
            const done =
              clipCut !== null
                ? await invokeClipCut(owner, clipCut, item, sep)
                : await invokeGlobal(owner, op, sel, text, sep, lines);
            if (import.meta.env.DEV) {
              const parked = parkGlobalOp();
              if (parked !== null) {
                await parked;
              }
            }
            return done;
          },
          (r) => r.edits.length > 0,
        );
        joinNextApply = joins;
        return res;
      } finally {
        ownGlobalOp = false;
        if (clipCut !== null) {
          replayQueue.finish(item, 'drop');
        }
        notifyFlushWaiters();
      }
    };
  }
  // The core has made the operation's change: queued clicks follow it, and the
  // selection is the operation's.
  function applyGlobalResult(res: GlobalResult): void {
    totalLines = res.total_lines;
    totalBytes = res.total_bytes;
    logChange({ edits: res.edits }, false);
    const seqBefore = editSeq;
    editSeq += 1;
    if (res.edits.length === 0) {
      // Nothing changed: the records made before still hold.
      ({ partnerOwed, bracketFocus } = recordsCarriedTo(
        { partnerOwed, bracketFocus },
        seqBefore,
        editSeq,
      ));
    }
    scheduleResultsRefresh();
    setGlobalSel(res.sel, 'globalResult');
    heldCaret = null;
    reportSelection();
  }
  // Run a global operation behind the edits typed so far. Its result, or null
  // when it failed (the editor is locked then) or the editor is gone.
  async function runGlobal(
    call: () => Promise<GlobalResult>,
  ): Promise<GlobalResult | null> {
    let result = null as GlobalResult | null;
    try {
      await behindApplies(async () => {
        const res = await call();
        if (!gone) {
          applyGlobalResult(res);
          result = res;
        }
      });
      return gone ? null : result;
    } catch (e) {
      if (!gone) {
        lock(t('editor.locked.write', { detail: String(e) }));
      }
      return null;
    }
  }
  // The window swap that runs a global operation and shows its result. The
  // editor stays open to a composition meanwhile, as in the swap back to the
  // caret.
  function startGlobalOp(action: GlobalAction, item: ReplayItem): void {
    const call = callFor(action, item);
    if (call === null) {
      return;
    }
    refreshAltGr();
    replaySwapActive = true;
    const keep = action.type === 'op' && action.op === 'reindentFirst';
    keptScroll = keep;
    void loadWindow(
      globalSel.head.line,
      'reveal',
      call,
      keep ? { keepScroll: true } : undefined,
    );
    hadFocusAtSwap = true;
  }
  // The end of the file, asked for only by the keys that need it.
  async function selectEnd(spec: SelectSpec): Promise<LinePos> {
    if (!needsEndPos(spec)) {
      return { line: 0, col: 0 };
    }
    await applyChain;
    return invoke<LinePos>('windowed_end_pos', { sessionId });
  }
  // Keep the selection key the outcome says is replayed at the head's window,
  // else take it out of the queue.
  function takeSelectOutcome(
    item: ReplayItem,
    out: { replay: boolean; restore: LineSelection | null },
  ): void {
    if (out.replay) {
      if (item.kind === 'key') {
        item.handled = true;
        if (out.restore !== null) {
          item.restore = out.restore;
        }
      }
    } else {
      replayQueue.takeIf(item);
      trimLog();
    }
  }
  // A selection key on a selection too large for one window, in the main view.
  async function runKeySelect(
    v: EditorView,
    item: ReplayItem,
    spec: SelectSpec,
  ): Promise<'again' | 'stop' | 'go'> {
    let end: LinePos;
    drainWaits = true;
    try {
      end = await selectEnd(spec);
    } finally {
      drainWaits = false;
    }
    const next = lookAfterWait(v, item);
    if (next !== 'go') {
      return next;
    }
    const out = globalSelectAction(spec, globalSel, end);
    heldCaret = null;
    setGlobalSel(out.sel, 'keySelect');
    takeSelectOutcome(item, out);
    if (!out.replay && replayWindowReady(v)) {
      alignViewToGlobal(v);
      v.dispatch({
        effects: EditorView.scrollIntoView(v.state.selection.main.head, {
          y: 'center',
        }),
      });
    }
    return 'go';
  }
  // Replay swaps in a row that left the selection outside the window.
  let swapStreak = 0;
  // The view was left where it is on purpose: an operation that keeps the
  // scroll ran, or a Re-indent key that does nothing was dropped. The drain's
  // empty queue then ends without a swap back to the selection.
  let keptScroll = false;
  // A step of the queue moved the selection, and no window has been read around
  // it since or holds it. Read through `owedNow`: a bracket key, an undo and a
  // redo then wait for the swap that shows it, and a Re-indent key that does
  // nothing does not keep the view where it is.
  let revealOwed = false;
  // The drain waits with its item still queued; a composition that starts
  // meanwhile is captured and keeps its place behind the item.
  let drainWaits = false;
  // Replay the queue in order once the swap is over. New input keeps being
  // queued until the queue is empty. A swap or an undo that begins meanwhile
  // pauses the drain; its end resumes it. An item that needs the caret finding
  // the selection outside the window stops it, and the resume after it swaps
  // the window to the selection. An item that works on a selection too large
  // for a window is judged here, by the selection as it is now, and a
  // whole-file operation stops the drain for the swap that runs it.
  async function drainReplay(): Promise<void> {
    if (draining || shadow !== null) {
      return;
    }
    draining = true;
    devTrace(`drainReplay start queue=${replayQueue.length}`);
    let resume = false;
    // What the drain starts once it has left its loop, besides a global op.
    let after: 'reveal' | 'swap' | null = null;
    let global: { action: GlobalAction; item: ReplayItem } | null = null;
    try {
      for (;;) {
        const v = view;
        if (v === undefined || locked) {
          dropReplay();
          return;
        }
        const head = replayQueue.head;
        if (head !== undefined && head.kind === 'select') {
          advanceItem(head);
        }
        const decision = mainHeadDecision(v);
        const { step, action } = dequeueStep({
          item: head,
          sel: globalSel,
          commands: commandsOf(head),
          panelOpen: panelOpen(),
          own: ownCommands,
          swapping,
          holds,
          headMapping: head?.kind === 'select' && head.mapping !== null,
          ready: replayWindowReady(v, decision),
          composing: composingInWindow({
            started: v.compositionStarted,
            capturing: capture !== null,
            givenUp: compositionGen === releaseGen,
          }),
          decision,
          totalLines,
          win: mainWindow(),
          keptScroll,
          revealOwed: owedNow(),
        });
        joinNextApply = joinAfterStep(joinNextApply, step);
        keptScroll = keptScrollAfter(
          step,
          action.type === 'drop' &&
            head?.kind === 'key' &&
            isReindentChain(commandsOf(head), panelOpen(), ownCommands),
          keptScroll,
          owedNow(),
        );
        if (step === 'wait') {
          return;
        }
        if (step === 'done') {
          swapStreak = 0;
          endQueue();
          return;
        }
        if (step === 'swap') {
          swapStreak += 1;
          if (swapStreak > 2) {
            // The swap cannot bring the selection inside: use what is there.
            swapStreak = 0;
            const clamped = toLiveSelection(globalSel, {
              startLine: windowStartLine,
              lineCount: v.state.doc.lines,
              lineLength: (local) => lineLength(v.state, local),
            });
            // Through the view's positions, which a hidden column has none of.
            const shown = {
              anchor: livePos(v.state, docPos(v.state, clamped.anchor)),
              head: livePos(v.state, docPos(v.state, clamped.head)),
            };
            setGlobalSel(
              toGlobalSelection(shown, windowStartLine),
              'drainClamp',
            );
            revealOwed = false;
            continue;
          }
          resume = true;
          return;
        }
        swapStreak = 0;
        if (head === undefined) {
          return;
        }
        if (step === 'drop') {
          dropHead();
        } else if (step === 'global') {
          if (action.type === 'clipPaste') {
            // The queue waits while the clipboard is asked.
            const resolved = await resolvePaste(head);
            if (replayQueue.head !== head) {
              continue;
            }
            if (resolved.kind === 'text') {
              replayQueue.replaceAt(0, {
                kind: 'text',
                text: resolved.text,
                userEvent: 'input.paste',
              });
              continue;
            }
            if (resolved.kind === 'none') {
              dropHead();
              continue;
            }
          }
          // A composition no capture covers holds the operation back; its end
          // carries on with the queue.
          const start = globalStartAction({
            gone: false,
            locked,
            swapping,
            capturing: capture !== null,
            composing: v.composing,
            holds,
          });
          if (start === 'wait') {
            return;
          }
          if (start === 'drop') {
            dropReplay();
            return;
          }
          global = { action, item: head };
          return;
        } else if (step === 'clipCopy') {
          takeItem(head);
          if (action.type === 'clipCopy') {
            await runClipCopy(head, action);
          }
          if (replayQueue.length === 0) {
            // A copy leaves the selection where it was, so with nothing
            // queued behind it the window stays too.
            swapStreak = 0;
            endQueue();
            return;
          }
        } else if (step === 'keySelect') {
          if (action.type === 'select') {
            const next = await runKeySelect(v, head, action.select);
            if (next === 'stop') {
              return;
            }
            if (next === 'again') {
              continue;
            }
          }
          revealOwed = !replayWindowReady(v);
        } else if (step === 'bracket') {
          if (action.type === 'bracket') {
            const next = await runBracket(v, head, action.extend);
            if (next === 'again') {
              continue;
            }
            if (next !== 'next') {
              after = next;
              return;
            }
          }
        } else if (step === 'map') {
          if (head.kind === 'select' && head.mapping !== null) {
            drainWaits = true;
            try {
              await head.mapping;
            } finally {
              drainWaits = false;
            }
            if (lookAfterWait(v, head) === 'stop') {
              return;
            }
          }
        } else if (step === 'select') {
          if (head.kind === 'select') {
            const next = await runSelect(v, head);
            if (next === 'stop') {
              return;
            }
            if (next === 'again') {
              continue;
            }
          }
          trimLog();
          revealOwed = !replayWindowReady(v);
        } else if (step === 'undo') {
          replayQueue.take();
          const dir =
            action.type === 'undo' || action.type === 'redo'
              ? action.type
              : head.kind;
          // The hold it takes pauses the drain; its release carries on.
          if (dir === 'undo' || dir === 'redo') {
            runUndoNow(dir);
          }
          return;
        } else {
          alignViewToGlobal(v);
          replayQueue.take();
          try {
            await runReplayItem(v, head, () => view === v && !swapping);
          } finally {
            replayQueue.finish(head, 'web');
          }
        }
      }
    } catch (e) {
      dropReplay();
      throw e;
    } finally {
      devTrace(`drainReplay end queue=${replayQueue.length}`);
      draining = false;
      notifySettled();
      notifyFlushWaiters();
      if (global !== null) {
        startGlobalOp(global.action, global.item);
      } else if (after === 'reveal') {
        startRevealSwap();
      } else if (after === 'swap') {
        startReplaySwap();
      } else if (resume) {
        resumeReplay();
      }
    }
  }
  // A bracket key at the queue's head, in the main view: the partner is looked
  // for in the view, or in the core when the window does not hold the text the
  // scan needs. 'next' carries on with the queue, 'again' judges the head
  // again, 'reveal' leaves the loop for the swap that reads the window around
  // the partner, 'swap' for the swap back to the selection (a composition is
  // captured, and the shadow replays the queue meanwhile).
  async function runBracket(
    v: EditorView,
    head: ReplayItem,
    extend: boolean,
  ): Promise<'next' | 'again' | 'reveal' | 'swap'> {
    if (capture !== null) {
      return 'swap';
    }
    if (replayWindowReady(v)) {
      alignViewToGlobal(v);
    }
    const gate = gateBracket(
      v.state,
      windowStartLine,
      globalSel,
      windowStartLine === 0,
      windowEndsFile,
    );
    let partner: BracketHit | null = gate.type === 'found' ? gate : null;
    if (gate.type === 'core') {
      const seq = editSeq;
      const asked = heldSelection(globalSel).head;
      drainWaits = true;
      try {
        await applyChain;
        if (locked || view !== v) {
          return 'again';
        }
        bracketCalls += 1;
        partner = await invoke<BracketHit | null>('windowed_bracket', {
          sessionId,
          head: asked,
        });
        if (import.meta.env.DEV) {
          const parked = parkBracket();
          if (parked !== null) {
            await parked;
          }
        }
      } catch (e) {
        if (!gone) {
          lock(t('editor.locked.read', { detail: String(e) }));
        }
        return 'again';
      } finally {
        drainWaits = false;
      }
      if (
        locked ||
        view !== v ||
        editSeq !== seq ||
        replayQueue.head !== head
      ) {
        return 'again';
      }
    }
    const capturing = capture !== null;
    const act = afterBracketAnswer({
      partner: partner !== null,
      held:
        partner !== null &&
        viewPos(v.state, windowStartLine, windowEndsFile, partner.head) !==
          null &&
        partnerShown(v.state, windowStartLine, windowEndsFile, partner.at),
      capturing,
      slotAtHead: replayQueue.items[1]?.kind === 'slot',
    });
    takeItem(head);
    if (partner === null) {
      // No partner: the view stays where it is.
      keptScroll = !capturing;
    } else {
      const sel = bracketSel(globalSel, extend, partner.head);
      partnerOwed = null;
      if (act === 'here') {
        bracketHere(v, sel, partner.at);
        if (!replayWindowReady(v)) {
          // The drain swaps back to the selection: that read shows the partner.
          partnerOwed = { at: partner.at, sel, editSeq, retried: false };
        }
      } else {
        setGlobalSel(sel, 'bracket');
        heldCaret = null;
        bracketFocus = { at: partner.at, sel, editSeq };
        partnerOwed = { at: partner.at, sel, editSeq, retried: false };
      }
    }
    if (act === 'reveal') {
      return 'reveal';
    }
    return act === 'captureSwap' ? 'swap' : 'next';
  }
  // The read of the window around the selection a bracket move left, which
  // shows its head: the swap of a global operation without the operation.
  function startRevealSwap(): void {
    const action = replayStartAction({
      gone: view === undefined,
      locked,
      swapping,
      capturing: capture !== null,
      composing: view?.composing === true,
      holds,
    });
    if (action === 'drop') {
      dropReplay();
      return;
    }
    if (action === 'wait') {
      return;
    }
    refreshAltGr();
    replaySwapActive = true;
    void loadWindow(replayTarget(), 'reveal');
    hadFocusAtSwap = true;
  }
  function queueHasSelect(): boolean {
    return replayQueue.some((item) => item.kind === 'select');
  }
  // --- The shadow ------------------------------------------------------------
  // While a composition stays open outside the window, the queue cannot wait
  // for the composition to end. The swap back to the caret reads the window as
  // usual; a shadow, an editor nobody sees, takes it and replays the queue into
  // the core, up to the slot the composition holds. The editor on screen keeps
  // showing the old window, open to the composition, until the swap installs
  // the new one. The shadow never sets `draining` and never takes a hold, so
  // the next composition of a run is still captured and late text still queued.
  interface Shadow {
    view: EditorView;
    host: HTMLElement;
    g: Geometry;
    // Its window ends the file (see `windowEndsFile`).
    endsFile: boolean;
    // Its own global selection and the live one it was last reconciled with.
    sel: LineSelection;
    live: LineSelection;
    // A selection or a document change that is not the user's.
    silent: boolean;
    remote: boolean;
    // Set while it waits for something to replay.
    wake: (() => void) | null;
    // An undo a replayed key started.
    keyUndo: Promise<void> | null;
    busy: boolean;
    // Its window has still to follow its selection (see `revealOwed`).
    left: boolean;
  }
  let shadow: Shadow | null = null;

  function wakeShadow(): void {
    const wake = shadow?.wake;
    if (wake !== null && wake !== undefined) {
      wake();
    }
  }
  function shadowUpdate(update: ViewUpdate): void {
    const sh = shadow;
    if (sh === null || sh.view !== update.view) {
      return;
    }
    if (update.docChanged && !sh.remote) {
      const edits = convertUpdate(sh.g, update);
      dispatchEdits(edits, groupFor(update, false), false, lineDeltaOf(update));
    }
    if ((update.docChanged || update.selectionSet) && !sh.silent) {
      const live = liveSelection(update.state);
      sh.sel = selectionAfterChange(
        sh.sel,
        sh.live,
        live,
        sh.g.startLine,
        update.docChanged,
        forcedMovesOf(update, sh.sel, sh.g.startLine),
      );
      sh.live = live;
    }
  }
  function buildShadowState(
    doc: Text,
    holes: RangeSet<HoleValue>,
    readFor: LineSelection | null,
  ): EditorState {
    return EditorState.create({
      doc,
      extensions: [
        EditorView.cspNonce.of(readCspNonce()),
        coreSetup,
        holeExtensions(holes, readFor, {
          onMarker: () => {},
          recordedCommand: () => keyCommand(),
        }),
        currentKeymap(),
        keymap.of(
          coreKeyBindings({
            closeBox: () => false,
            selectVisible: selectAll,
            undo: () => {
              startKeyUndo('undo');
              return true;
            },
            redo: () => {
              startKeyUndo('redo');
              return true;
            },
          }),
        ),
        cmPhraseExtension(),
        reindentFilter(() => shadow?.g.startLine ?? 0),
        gutterExtension(showLineNumbers, () => shadow?.g.startLine ?? 0),
        wordWrap ? EditorView.lineWrapping : [],
        varEditorTheme(dark),
        EditorView.updateListener.of(shadowUpdate),
      ],
    });
  }
  function startKeyUndo(dir: 'undo' | 'redo'): void {
    const sh = shadow;
    if (sh !== null) {
      sh.keyUndo = shadowUndo(sh, dir);
    }
  }
  // Put a freshly read window into the shadow, with the selection it holds
  // intersected with it, or at the start of `gotoLine` after an undo's jump.
  // `readFor` is the selection the read was focused on.
  function placeShadow(
    sh: Shadow,
    res: WindowRead,
    readFor: LineSelection | null,
    gotoLine?: number,
  ): void {
    sh.g = {
      startLine: res.start_line,
      startOffset: res.start_offset,
      endLine: res.start_line,
      endOffset: res.end_offset,
      breaks: scanBreaks(res.text),
      prevLoneCr: res.prev_lone_cr,
      nextIsLf: res.next_is_lf,
    };
    sh.endsFile = res.end_offset === res.total_bytes;
    totalLines = res.total_lines;
    totalBytes = res.total_bytes;
    const doc = docOf(res.text);
    const fresh = buildShadowState(
      doc,
      holeSetOf(doc, res.holes, markerLabel),
      readFor,
    );
    if (gotoLine !== undefined) {
      sh.sel = gotoSelection(
        res.start_line +
          clamp(gotoLine - res.start_line, 0, fresh.doc.lines - 1),
      );
    }
    const swapped = selectionAfterSwap(sh.sel, {
      startLine: res.start_line,
      lineCount: fresh.doc.lines,
      lineLength: (local) => lineLength(fresh, local),
    });
    sh.sel = swapped.global;
    sh.silent = true;
    try {
      sh.view.setState(
        fresh.update({
          selection: viewSelection(
            docPos(fresh, swapped.live.anchor),
            docPos(fresh, swapped.live.head),
            viewFlag(swapped.global, fresh, res.start_line),
          ),
        }).state,
      );
    } finally {
      sh.silent = false;
    }
    // Read back from the view: a hidden column has no position in it.
    sh.live = liveSelection(sh.view.state);
    sh.g.endLine = sh.g.startLine + sh.view.state.doc.lines;
  }
  function shadowHolds(sh: Shadow): boolean {
    return windowHoldsSel(sh.sel, {
      startLine: sh.g.startLine,
      lineCount: sh.view.state.doc.lines,
      holes: windowHoles(sh.view.state, sh.g.startLine),
      endsFile: sh.endsFile,
    });
  }
  function createShadow(
    res: WindowRead,
    readFor: LineSelection | null,
    owes: boolean,
  ): Shadow {
    devTrace(`createShadow start=${res.start_line} chars=${res.text.length}`);
    const host = document.createElement('div');
    const size = view?.dom.getBoundingClientRect();
    host.style.cssText =
      'position: absolute; left: -100000px; top: 0; opacity: 0; pointer-events: none; ' +
      `width: ${size?.width ?? 800}px; height: ${size?.height ?? 600}px;`;
    host.inert = true;
    container.appendChild(host);
    const doc = docOf(res.text);
    const v = new EditorView({
      parent: host,
      state: buildShadowState(
        doc,
        holeSetOf(doc, res.holes, markerLabel),
        readFor,
      ),
    });
    const sh: Shadow = {
      view: v,
      host,
      g: {
        startLine: res.start_line,
        startOffset: res.start_offset,
        endLine: res.start_line,
        endOffset: res.end_offset,
        breaks: [],
        prevLoneCr: res.prev_lone_cr,
        nextIsLf: res.next_is_lf,
      },
      endsFile: false,
      sel: globalSel,
      live: globalSel,
      silent: false,
      remote: false,
      wake: null,
      keyUndo: null,
      busy: false,
      left: owes,
    };
    shadow = sh;
    try {
      placeShadow(sh, res, readFor);
      sh.left = sh.left && !shadowHolds(sh);
    } catch (e) {
      // runShadow never gets the instance, so nothing else would remove it.
      shadow = null;
      v.destroy();
      host.remove();
      throw e;
    }
    return sh;
  }
  function destroyShadow(sh: Shadow): void {
    devTrace('destroyShadow');
    if (shadow === sh) {
      shadow = null;
    }
    settleDeferredMove(sh.view);
    sh.view.destroy();
    sh.host.remove();
    notifyFlushWaiters();
    triggerBudget();
  }
  // Read the shadow's window again around `target`, focused on the shadow's
  // selection, on a caret at `gotoLine`, or on nothing with `unfocused`. The
  // shadow has no screen and its windows are never installed in the main view,
  // so the read sends neither `view` nor `keep`.
  async function readShadowWindow(
    sh: Shadow,
    target: number,
    gotoLine?: number,
    unfocused = false,
  ): Promise<void> {
    await applyChain;
    if (locked || shadow !== sh) {
      return;
    }
    const w = nextWindow(target, totalLines, WINDOW_LINES, MARGIN_LINES);
    const req = readRequest({
      mode: gotoLine !== undefined ? 'goto' : unfocused ? 'reload' : 'reveal',
      range: w,
      screen: null,
      keepAllowed: false,
      cuts: [],
      shadow: true,
      ...(gotoLine !== undefined ? { target: gotoLine } : {}),
      sel: sh.sel,
    });
    let res: WindowRead;
    try {
      res = await invoke<WindowRead>('windowed_read', {
        sessionId,
        startLine: w.startLine,
        endLine: w.endLine,
        ...req.args,
      });
    } catch (e) {
      lock(t('editor.locked.read', { detail: String(e) }));
      return;
    }
    if (shadow === sh) {
      placeShadow(sh, res, req.readFor, gotoLine);
    }
  }
  // An undo or redo run by the shadow: straight at the core behind the edits
  // before it, with no hold, and the result mirrored into the shadow.
  async function shadowUndo(sh: Shadow, dir: 'undo' | 'redo'): Promise<void> {
    const owner = sessionId;
    const out: {
      res: UndoResult | null;
      linesBefore: number;
      reason: TrackReason | null;
    } = {
      res: null,
      linesBefore: 0,
      reason: null,
    };
    const step = applyChain.then(async () => {
      if (locked || shadow !== sh) {
        return;
      }
      const holes = windowHoles(sh.view.state, sh.g.startLine);
      out.reason = trackReason(sh.sel, holes);
      const res = await coreUndo(owner, dir, trackOf(sh.sel, holes));
      if (res === null) {
        return;
      }
      out.linesBefore = totalLines;
      if (!res.reload_only) {
        onapplied(
          owner,
          res.total_bytes,
          res.total_lines,
          res.clean,
          res.generation,
        );
      }
      editSeq += 1;
      scheduleResultsRefresh();
      totalLines = res.total_lines;
      totalBytes = res.total_bytes;
      if (!res.reload_only) {
        logChange({ edits: res.edits }, false);
      } else if (res.token !== null) {
        logChange({ token: res.token }, false);
      } else {
        logChange({ edits: res.edits }, false);
      }
      out.res = res;
    });
    applyChain = step;
    await step;
    const res = out.res;
    if (res === null || shadow !== sh) {
      return;
    }
    if (res.reload_only) {
      const reloaded = undoSelection({
        tracked: res.tracked,
        branch: 'reload_only',
      });
      if (reloaded.sel !== null) {
        sh.sel = reloaded.sel;
      }
      await readShadowWindow(
        sh,
        sh.g.startLine + MARGIN_LINES,
        undefined,
        true,
      );
      return;
    }
    // A jump to the change: the tracked selection is revealed at its head,
    // except one tracked only for a hidden end.
    const jump = async (): Promise<void> => {
      const target = undoJump(res.tracked, out.reason);
      if (target.sel !== null) {
        sh.sel = target.sel;
        await readShadowWindow(sh, target.sel.head.line);
      } else {
        await readShadowWindow(sh, res.first_line, res.first_line);
      }
    };
    if (mirrorRefused(res.edits)) {
      // A line longer than a window holds is put back: read the core again.
      const reloaded = undoSelection({
        tracked: res.tracked,
        branch: 'reload_only',
      });
      if (reloaded.sel !== null) {
        sh.sel = reloaded.sel;
      }
      if (editsInWindow(sh.g, res.edits)) {
        await readShadowWindow(
          sh,
          sh.g.startLine + MARGIN_LINES,
          undefined,
          true,
        );
      } else {
        await jump();
      }
      return;
    }
    let landed = 0;
    const windowLines = sh.g.endLine - sh.g.startLine;
    if (editsInWindow(sh.g, res.edits)) {
      sh.remote = true;
      try {
        landed = mirrorEdits(sh.view, sh.g, res.edits);
      } finally {
        sh.remote = false;
      }
    }
    const windowDelta = sh.g.endLine - sh.g.startLine - windowLines;
    const coreDelta = coreLineDelta(out.linesBefore, res.total_lines);
    const mismatch = landed === res.edits.length && coreDelta !== windowDelta;
    if (mismatch) {
      junctionMismatch(coreDelta, windowDelta);
    }
    if (landed < res.edits.length || mismatch) {
      await jump();
      return;
    }
    const mirrored = undoSelection({ tracked: res.tracked, branch: 'mirror' });
    if (mirrored.sel !== null) {
      sh.sel = mirrored.sel;
      alignShadow(sh);
    }
  }
  function alignShadow(sh: Shadow): void {
    const state = sh.view.state;
    const live = toLiveSelection(sh.sel, {
      startLine: sh.g.startLine,
      lineCount: state.doc.lines,
      lineLength: (local) => lineLength(state, local),
    });
    sh.silent = true;
    try {
      setViewSelection(
        sh.view,
        docPos(state, live.anchor),
        docPos(state, live.head),
        viewFlag(sh.sel, state, sh.g.startLine),
      );
    } finally {
      sh.silent = false;
    }
    sh.live = liveSelection(sh.view.state);
  }
  async function shadowSelect(sh: Shadow, item: SelectItem): Promise<void> {
    await applyChain;
    await mapped(item);
    if (locked || shadow !== sh) {
      return;
    }
    const place = await placeSelect(sh.view, sh.g, item);
    if (locked || shadow !== sh) {
      return;
    }
    if (place.doc !== null) {
      sh.silent = true;
      try {
        setViewSelection(
          sh.view,
          place.doc.anchor,
          place.doc.head,
          item.undirectional,
        );
      } finally {
        sh.silent = false;
      }
      sh.live = liveSelection(sh.view.state);
      sh.sel = toGlobalSelection(sh.live, sh.g.startLine);
    } else {
      sh.sel = placedGlobal(place.global, item.undirectional);
      if (place.onLoadedLines) {
        // An end is hidden: the shadow draws it at the edge of its marker.
        alignShadow(sh);
      }
    }
  }
  // A bracket key at the queue's head, in the shadow: the partner is looked
  // for in the shadow's window, or in the core when it does not hold the text
  // the scan needs. Nothing is scrolled: the window the swap installs shows the
  // selection. False when the shadow or the editor is gone.
  async function shadowBracket(
    sh: Shadow,
    head: ReplayItem,
    extend: boolean,
  ): Promise<boolean> {
    const gate = gateBracket(
      sh.view.state,
      sh.g.startLine,
      sh.sel,
      sh.g.startLine === 0,
      sh.endsFile,
    );
    let partner: BracketHit | null = gate.type === 'found' ? gate : null;
    if (gate.type === 'core') {
      const asked = heldSelection(sh.sel).head;
      await applyChain;
      if (locked || shadow !== sh) {
        return false;
      }
      try {
        bracketCalls += 1;
        partner = await invoke<BracketHit | null>('windowed_bracket', {
          sessionId,
          head: asked,
        });
        if (import.meta.env.DEV) {
          const parked = parkBracket();
          if (parked !== null) {
            await parked;
          }
        }
      } catch (e) {
        lock(t('editor.locked.read', { detail: String(e) }));
        return false;
      }
      if (locked || shadow !== sh) {
        return false;
      }
    }
    takeItem(head);
    if (partner !== null) {
      sh.sel = bracketSel(sh.sel, extend, partner.head);
      // The shadow's end sets this selection as the global one, keeping both.
      bracketFocus = { at: partner.at, sel: sh.sel, editSeq };
      partnerOwed = { at: partner.at, sel: sh.sel, editSeq, retried: false };
      if (
        viewPos(sh.view.state, sh.g.startLine, sh.endsFile, partner.head) !==
        null
      ) {
        alignShadow(sh);
      }
    }
    return true;
  }
  // A queued item that works on a selection too large for a window, which the
  // shadow cannot run: the read loop does.
  interface GlobalStop {
    action: GlobalAction;
    item: ReplayItem;
  }
  // Run what the shadow stopped at: a copy through a clip, or a whole-file
  // operation. False when it failed.
  async function runStop(stop: GlobalStop): Promise<boolean> {
    if (stop.action.type === 'clipCopy') {
      takeItem(stop.item);
      await runClipCopy(stop.item, stop.action);
      return true;
    }
    const call = callFor(stop.action, stop.item);
    return call !== null && (await runGlobal(call)) !== null;
  }
  // Replay the queue into the core through the shadow, up to the slot of an
  // open composition. The selection it reached becomes the global one. Stops at
  // a whole-file operation and hands it back.
  async function shadowDrain(sh: Shadow): Promise<GlobalStop | null> {
    sh.busy = true;
    let streak = 0;
    // The head key the shadow was read around the caret for.
    let asked: ReplayItem | undefined;
    try {
      for (;;) {
        if (locked || gone || shadow !== sh) {
          return null;
        }
        const head = replayQueue.head;
        if (head !== undefined && head.kind === 'select') {
          advanceItem(head);
        }
        const win: WindowLines = {
          startLine: sh.g.startLine,
          lineCount: sh.view.state.doc.lines,
          holes: windowHoles(sh.view.state, sh.g.startLine),
          reindentCore: () => reindentNeedsCore(sh.view.state, sh.g.startLine),
          endsFile: sh.endsFile,
        };
        // The shadow has no swap or hold of its own to wait for.
        let decision = headDecision(
          sh.view,
          sh.view.state,
          head,
          sh.sel,
          win,
          false,
        );
        if (decision === 'reload' && head !== undefined && head === asked) {
          decision = 'refuse';
        }
        const { step, action } = shadowStep({
          item: head,
          sel: sh.sel,
          commands: commandsOf(head),
          panelOpen: panelOpen(),
          own: ownCommands,
          headMapping: head?.kind === 'select' && head.mapping !== null,
          ready:
            head === undefined ||
            replayReady(
              sh.sel,
              win.startLine,
              win.lineCount,
              win.holes,
              decision,
              win.endsFile,
            ),
          decision,
          totalLines,
          win,
          revealOwed: sh.left,
        });
        joinNextApply = joinAfterStep(joinNextApply, step);
        if (step === 'wait' || step === 'done') {
          return null;
        }
        if (step === 'swap') {
          streak += 1;
          if (streak > 2) {
            return null;
          }
          if (decision === 'reload') {
            asked = head;
          }
          await readShadowWindow(
            sh,
            !coreOp(sh.sel, win.holes)
              ? windowStartFor(sh.sel, totalLines) + MARGIN_LINES
              : sh.sel.head.line,
          );
          sh.left = false;
          continue;
        }
        streak = 0;
        if (head === undefined) {
          return null;
        }
        if (step === 'drop') {
          dropHead();
        } else if (step === 'global') {
          return { action, item: head };
        } else if (step === 'keySelect') {
          if (action.type === 'select') {
            const end = await selectEnd(action.select);
            if (locked || shadow !== sh) {
              return null;
            }
            const out = globalSelectAction(action.select, sh.sel, end);
            sh.sel = out.sel;
            takeSelectOutcome(head, out);
          }
        } else if (step === 'bracket') {
          if (
            action.type === 'bracket' &&
            !(await shadowBracket(sh, head, action.extend))
          ) {
            return null;
          }
        } else if (step === 'map') {
          if (head.kind === 'select' && head.mapping !== null) {
            await head.mapping;
          }
        } else if (step === 'select') {
          replayQueue.take();
          if (head.kind === 'select') {
            await shadowSelect(sh, head);
          }
          trimLog();
        } else if (step === 'undo') {
          replayQueue.take();
          const dir =
            action.type === 'undo' || action.type === 'redo'
              ? action.type
              : head.kind;
          if (dir === 'undo' || dir === 'redo') {
            await shadowUndo(sh, dir);
          }
        } else {
          alignShadow(sh);
          replayQueue.take();
          try {
            await runReplayItem(
              sh.view,
              head,
              () => shadow === sh,
              (sel) => {
                sh.sel = sel;
                alignShadow(sh);
              },
            );
          } finally {
            replayQueue.finish(head, 'web');
          }
          const undone = sh.keyUndo;
          sh.keyUndo = null;
          if (undone !== null) {
            await undone;
          }
        }
        sh.left =
          (sh.left || step === 'keySelect' || step === 'select') &&
          !shadowHolds(sh);
        notifyFlushWaiters();
      }
    } finally {
      sh.busy = false;
      setGlobalSel(sh.sel, 'shadow');
      notifyFlushWaiters();
    }
  }
  // Run the shadow over a window read while a composition is open, until the
  // composition is over and everything queued has been replayed, or a
  // whole-file operation stops it.
  async function runShadow(
    res: WindowRead,
    readFor: LineSelection | null,
    owes: boolean,
  ): Promise<GlobalStop | null> {
    const sh = createShadow(res, readFor, owes);
    try {
      for (;;) {
        const stop = await shadowDrain(sh);
        if (stop !== null) {
          return stop;
        }
        if (locked || gone || capture === null) {
          return null;
        }
        // The composition is still open: wait for its commit or for anything
        // queued meanwhile.
        await new Promise<void>((resume) => {
          sh.wake = resume;
        });
        sh.wake = null;
      }
    } finally {
      destroyShadow(sh);
    }
  }
  // The layout's AltGr characters, as the core last reported them. Null until
  // the first answer, and always off Windows.
  let altGrTable: AltGrTable | null = null;
  function refreshAltGr(): void {
    if (isWindows()) {
      invoke<AltGrTable>('altgr_table').then(
        (table) => {
          altGrTable = table;
        },
        () => {},
      );
    }
  }
  const neverReplayed = new Set<Command>([
    toggleTabFocusMode,
    undoCommand,
    redoCommand,
  ]);
  // The editor's key bindings in the order CodeMirror ranks them: the
  // off-screen moves, the editor's own keys, then the shared keymap.
  function keyLayers(): KeyLayers {
    const { offscreen, normal } = buildKeymap('windowed', platform.os, (id) =>
      shortcutsState.accel(id),
    );
    return [
      offscreen,
      coreKeyBindings({
        closeBox,
        selectVisible: selectVisibleKey,
        undo: undoCommand,
        redo: redoCommand,
      }),
      normal,
    ];
  }

  function blockTabDuringSwap(e: KeyboardEvent): void {
    if (
      !swapping ||
      e.key !== 'Tab' ||
      e.ctrlKey ||
      e.metaKey ||
      e.altKey ||
      view === undefined
    ) {
      return;
    }
    const active = document.activeElement;
    if (
      active === null ||
      active === document.body ||
      view.dom.contains(active)
    ) {
      e.preventDefault();
    }
  }
  // Keydowns CodeMirror had already prevented when they bubbled out of the
  // editor, before any window-level accelerator handler.
  const claimedByEditor = new WeakSet<KeyboardEvent>();
  // The key being handled, from its keydown (a document capture listener, ahead
  // of CodeMirror's) until CodeMirror has run its command, and for a replayed
  // key until its replay ends. What may remove a placeholder depends on the
  // command it runs; most keys are never asked, so the command is resolved on
  // the first ask.
  let recordedKey: {
    event: KeyboardEvent;
    command?: Command | null;
  } | null = null;
  function commandOfKey(e: KeyboardEvent): Command | null {
    const { normal, completion } = buildKeymap('windowed', platform.os, (id) =>
      shortcutsState.accel(id),
    );
    return recordedCommand(
      commandChain(keyLayers(), e, platform.os),
      resolveCodeNamedKey([...completion, ...normal], e, platform.os),
    );
  }
  function keyCommand(): Command | null {
    const key = recordedKey;
    if (key === null) {
      return null;
    }
    key.command ??= commandOfKey(key.event);
    return key.command;
  }
  // Record a keydown. Not cleared in a microtask: for a trusted event one runs
  // between the document listener and CodeMirror's.
  function recordKey(e: KeyboardEvent): void {
    const key = { event: e };
    recordedKey = key;
    setTimeout(() => {
      if (recordedKey === key) {
        recordedKey = null;
      }
    }, 0);
  }
  function onViewKeydown(e: KeyboardEvent): void {
    endHold('keydown');
    recordedKey = null;
    if (e.defaultPrevented) {
      claimedByEditor.add(e);
    }
    const before = tabFocusBefore;
    tabFocusBefore = null;
    if (before !== null && before.event === e && view !== undefined) {
      tabFocusState(view).tabFocusMode = before.mode;
    }
  }
  // Select All takes the keydown before anything is queued, so a swap, an undo
  // or the native select-all of Windows cannot lose or reorder it; while one
  // waits to run, every other key is dropped. Not for a text field elsewhere.
  function selectAllKeydown(e: KeyboardEvent): boolean {
    if (view === undefined || clipboardFocus() === 'other') {
      return false;
    }
    if (!modalOpen && isSelectAllKey(e, platform.os)) {
      if (selectAllTarget(settingsState.largeSelectAll, 'key') === 'file') {
        e.preventDefault();
        e.stopPropagation();
        selectAllGate.request();
        return true;
      }
      // Select All of the key chain would take the whole loaded window. With
      // input queued the key waits its turn behind it instead.
      if (
        !swapping &&
        !keysParked &&
        !replayWanted() &&
        selectVisible(view, 'key')
      ) {
        e.preventDefault();
        e.stopPropagation();
        return true;
      }
    }
    const kind = isModifierKey(e.key) ? 'modifier' : 'keydown';
    if (inputWhileSelectAll(selectAllGate.pending(), kind) === 'drop') {
      e.preventDefault();
      e.stopPropagation();
      return true;
    }
    return false;
  }
  // Whether the key is a doc-edge move whose target the window does not hold,
  // typed where the replay takes the editor's input.
  function docEdgeKeyOutside(e: KeyboardEvent): boolean {
    if (!keyGuardPasses(replayState())) {
      return false;
    }
    return (
      docEdgeSelect({
        commands: commandChain(keyLayers(), e, platform.os),
        panelOpen: panelOpen(),
        own: ownCommands,
        totalLines,
        win: mainWindow(),
        sel: globalSel,
      }) !== undefined
    );
  }
  // Whether the key is a Re-indent the view must not run: the replay runs it on
  // the file's first line or drops it, wherever the window is. The view's own
  // command dispatches nothing when it has nothing to change, so the key would
  // be lost outside the window.
  function reindentKeyQueued(e: KeyboardEvent): boolean {
    if (!keyGuardPasses(replayState())) {
      return false;
    }
    return reindentKey({
      commands: commandChain(keyLayers(), e, platform.os),
      panelOpen: panelOpen(),
      own: ownCommands,
      sel: globalSel,
      win: mainWindow(),
    });
  }
  // A Go to Bracket or Select to Bracket key, taken before CodeMirror's command
  // runs on the window, which would look for the partner in the window alone.
  // The window's answer is applied at once; a key behind queued input, with the
  // view not showing the core as it is, or that only the core can answer, is
  // queued. True when the key was taken.
  function bracketKeydown(e: KeyboardEvent): boolean {
    const v = view;
    if (v === undefined) {
      return false;
    }
    const bracket = bracketOf(
      commandChain(keyLayers(), e, platform.os),
      panelOpen(),
      ownCommands,
    );
    const st = replayState();
    let answer: BracketGate | undefined;
    const gate = (): BracketGate => {
      answer ??= gateBracket(
        v.state,
        windowStartLine,
        globalSel,
        windowStartLine === 0,
        windowEndsFile,
      );
      return answer;
    };
    const action = bracketKeyAction({
      bracket: bracket !== undefined,
      focusElsewhere: st.focusElsewhere,
      imeKey: isImeKey(e),
      composing: v.compositionStarted,
      editorFocused: v.hasFocus,
      wanted: replayStateWanted(st),
      guard: keyGuardPasses(st),
      frozen,
      unshown: unshownFrom !== null,
      gate: () => gate().type,
    });
    if (action === 'leave' || bracket === undefined) {
      return false;
    }
    e.preventDefault();
    e.stopPropagation();
    if (action === 'queue') {
      queueReplay({ kind: 'key', event: e });
    } else if (action === 'apply') {
      const found = gate();
      if (found.type === 'found') {
        bracketHere(
          v,
          bracketSel(globalSel, bracket.extend, found.head),
          found.at,
        );
      }
    }
    return true;
  }
  // Judge a delete key at a caret next to a part of a line not loaded, before
  // it runs: one that would reach the hidden part first reads the window around
  // the caret (the key is replayed after the read), or does nothing. True when
  // the key was taken.
  function reachKeydown(e: KeyboardEvent): boolean {
    const v = view;
    const kind = replayKind(e, platform.os);
    if (
      v === undefined ||
      (kind !== 'key' && kind !== 'chord') ||
      holesOf(v.state).size === 0
    ) {
      return false;
    }
    const st = replayState();
    const win = windowFor(v.state);
    if (
      !reachGate({
        // A key behind queued input is judged when it is replayed.
        guard: keyGuardPasses(st) && !st.replayPending,
        focusInEditor: clipboardFocus() === 'editor',
        inside: insideWindow(
          globalSel,
          win.startLine,
          win.lineCount,
          win.holes,
          win.endsFile,
        ),
        imeKey: isImeKey(e),
        composing: v.compositionStarted,
        capturing: capture !== null,
      })
    ) {
      return false;
    }
    const command = keyCommand();
    if (command === null) {
      return false;
    }
    const decision = reachDecision(
      v.state,
      command,
      globalSel,
      readForOf(v.state),
      (range, forward) => v.moveToLineBoundary(range, forward),
      windowStartLine,
    );
    if (decision === 'run') {
      return false;
    }
    e.preventDefault();
    e.stopPropagation();
    if (decision === 'reload') {
      queueReplay({ kind: 'key', event: e, reaching: true });
    }
    return true;
  }
  // Set by a compositionend in the editor, cleared by the next keydown.
  let afterCompositionEnd = false;
  function onDocKeydown(e: KeyboardEvent): void {
    const afterEnd = afterCompositionEnd;
    afterCompositionEnd = false;
    // The input method's commit Enter must not also insert a newline.
    if (
      imeCommitKey({
        mac: platform.isMacOS,
        key: e.key,
        keyCode: e.keyCode,
        composing: e.isComposing,
        afterCompositionEnd: afterEnd,
        inEditor:
          e.target instanceof Node &&
          view?.contentDOM.contains(e.target) === true,
      })
    ) {
      e.preventDefault();
      e.stopPropagation();
      return;
    }
    // A typed key during an open capture means its compositionend was lost.
    if (
      staleCaptureKey({
        capturing: capture !== null,
        imeKey: isImeKey(e),
        modifier: isModifierKey(e.key),
        focused: view?.hasFocus === true,
      })
    ) {
      endCapture('stale-key');
    }
    if (selectAllKeydown(e)) {
      return;
    }
    recordKey(e);
    tabFocusBefore =
      keysParked && view !== undefined
        ? { event: e, mode: tabFocusState(view).tabFocusMode }
        : null;
    // While the keys are parked, an undo or redo key joins the queue instead
    // of doing nothing.
    if (keysParked) {
      const dir = parkedUndoKey(
        coreKeyBindings({
          closeBox,
          selectVisible: selectVisibleKey,
          undo: undoCommand,
          redo: redoCommand,
        }),
        e,
        platform.os,
        undoCommand,
        redoCommand,
      );
      if (dir !== null) {
        e.preventDefault();
        e.stopPropagation();
        queueUndo(dir);
        return;
      }
    }
    // An input method key leaves the view where it is: a composition is
    // captured where it starts, and text that comes without one is replayed.
    const ime = imeKeyAction({
      ime: isImeKey(e),
      wanted: replayWanted(),
      capturing: capture !== null,
    });
    if (ime !== 'keep') {
      pendingIme = ime === 'mark';
    }
    const action = decideKey({
      event: e,
      os: platform.os,
      state: replayState(),
      draining,
      altGr: altGrTable,
      layers: keyLayers,
    });
    if (action.type === 'text' || action.type === 'key') {
      e.preventDefault();
      e.stopPropagation();
      queueReplay(
        action.type === 'text'
          ? { kind: 'text', text: action.text, userEvent: 'input.type' }
          : { kind: 'key', event: e },
      );
      return;
    }
    // A move to the start or end of the file whose target is outside the
    // window goes through the replay, which moves the selection in the file.
    // So does a Re-indent that is not the view's to run.
    if (docEdgeKeyOutside(e) || reindentKeyQueued(e)) {
      e.preventDefault();
      e.stopPropagation();
      queueReplay({ kind: 'key', event: e });
      return;
    }
    if (bracketKeydown(e)) {
      return;
    }
    if (reachKeydown(e)) {
      return;
    }
    if (
      !replayPending &&
      e.isTrusted &&
      replayWanted() &&
      replayKind(e, platform.os) === 'chord'
    ) {
      // A chord that is a no-op at the window edge leaves no transaction:
      // replay it unless a menu accelerator took it after CodeMirror passed
      // on it. With an end of the selection in a part not loaded the line-edge
      // moves count too: their edge is drawn where the real one is not.
      setTimeout(() => {
        const v = view;
        const holes = mainHoles();
        if (
          (claimedByEditor.has(e) || !e.defaultPrevented) &&
          !replayPending &&
          v !== undefined &&
          inputOutside(v.state) &&
          chordReplaysAtEdge(
            keyLayers(),
            e,
            platform.os,
            neverReplayed,
            holes !== undefined && hasHiddenEnd(globalSel, holes),
          )
        ) {
          queueReplay({ kind: 'key', event: e });
        }
      }, 0);
    }
    blockTabDuringSwap(e);
  }

  function onDocCompositionStart(): void {
    compositionGen += 1;
    // Compositions do not nest: the open capture lost its compositionend.
    if (compositionStartAction({ capturing: capture !== null }) === 'end') {
      endCapture('stale-start');
    }
    // Judged on the state after that end, which may have started a drain.
    const v = view;
    if (
      v === undefined ||
      !captureStartAllowed({
        capturing: capture !== null,
        locked,
        swapping,
        replaySwap: swapping && replaySwapActive,
        draining,
        holds,
        wanted: replayWanted(),
        outside: inputOutside(v.state),
        selectAllPending: selectAllGate.pending(),
        drainWaits,
      })
    ) {
      return;
    }
    capture = startCapture(v.state.doc.length);
    captureStart = v.state;
    captureGen += 1;
    captureFocusOutAt = null;
    pendingIme = false;
    // Everything queued from here on waits behind the composition's commit.
    replayQueue.enqueue({ kind: 'slot' });
    replayPending = true;
  }
  // CodeMirror has read the composition's last text by the time this bubbles up
  // to the document; the capture ends in the next microtask.
  function onDocCompositionEnd(e: CompositionEvent): void {
    afterCompositionEnd =
      e.target instanceof Node && view?.contentDOM.contains(e.target) === true;
    // The requests kept for the composition's end run a moment after it.
    scheduleKept(LATE_MS, false);
    if (capture !== null) {
      queueMicrotask(() => endCapture('compositionend'));
    } else if (replayPending) {
      // A composition no capture covered held the queue back.
      queueMicrotask(resumeReplay);
    }
  }
  function captureUpdate(update: ViewUpdate): void {
    if (
      capture === null ||
      update.transactions.some((tr) => tr.annotation(captureMark) === true)
    ) {
      return;
    }
    if (capture.changes.newLength !== update.changes.length) {
      lock(t('editor.locked.write', { detail: 'ime' }));
      return;
    }
    capture = accumulate(capture, update.changes);
  }
  // Undo the composition's changes, put the caret back, and replay what it
  // committed at the real caret.
  function endCapture(reason: CaptureEndReason): void {
    const mode = endCaptureMode(reason);
    const v = view;
    const cap = capture;
    const start = captureStart;
    if (cap === null || start === null) {
      return;
    }
    let committed = '';
    if (v !== undefined && !locked) {
      const done = finishCapture(start.doc, start.selection.main, cap.changes);
      committed = done.committed;
      if (!cap.changes.empty) {
        // A composition over a placeholder dropped its hole: the revert puts the
        // character back, and the holes of the start go with it.
        v.dispatch({
          changes: done.revert,
          selection: revertSelection(
            v.state.selection,
            start.selection,
            done.revert,
            mode.keepSelection,
          ),
          effects: setHoles(holesOf(start)),
          annotations: captureMark.of(true),
        });
        if (!v.state.doc.eq(start.doc)) {
          lock(t('editor.locked.write', { detail: 'ime' }));
        }
      }
    }
    capture = null;
    captureStart = null;
    activity += 1;
    lateUntil = Date.now() + LATE_MS;
    // The lost compositionend: CodeMirror stops composing on it.
    if (mode.synthesizeEnd && v !== undefined) {
      v.contentDOM.dispatchEvent(
        new CompositionEvent('compositionend', { bubbles: true }),
      );
    }
    // A capture that ends with no compositionend (the view still composes)
    // releases the kept requests; the compositionend of one that had it
    // schedules them itself.
    scheduleKept(LATE_MS, v?.compositionStarted === true);
    // The commit takes the slot's place, ahead of what was queued during the
    // composition.
    const slot = replayQueue.findIndex((item) => item.kind === 'slot');
    const text: ReplayItem = {
      kind: 'text',
      text: committed,
      userEvent: 'input.type',
      composed: true,
    };
    lateBehind =
      committed !== '' ? text : (replayQueue.items[slot - 1] ?? null);
    if (slot === -1) {
      if (committed !== '') {
        replayQueue.enqueue(text);
      }
    } else if (committed !== '') {
      replayQueue.replaceAt(slot, text);
    } else {
      replayQueue.removeAt(slot);
    }
    if (
      replayQueue.length === 0 &&
      !swapping &&
      !draining &&
      holds === 0 &&
      replayTimer === undefined
    ) {
      endQueue();
    }
    wakeShadow();
    notifySettled();
    notifyFlushWaiters();
    // A run of compositions follows each commit within moments (the next key
    // commits one and starts the next): swap back to the caret after the run.
    // A swap or the shadow still running carries on with the queue. With the
    // window already on the caret the queue goes in now, so the next
    // composition of the run is typed after it as plain input. A drain that
    // waits with its item queued carries on itself.
    if (swapping || shadow !== null || drainWaits) {
      return;
    }
    if (replayQueue.length > 0 && v !== undefined && inputOutside(v.state)) {
      armReplaySwap(CHAIN_MS);
    } else {
      resumeReplay();
    }
  }
  // The capture opened by the given count ends after a moment unless the view
  // composes; with focus away it is ended at the limit.
  function armFocusOutTimer(gen: number): void {
    setTimeout(() => {
      const composing = view?.compositionStarted === true;
      const action = focusOutCaptureAction({
        sameCapture: capture !== null && captureGen === gen,
        composing,
        focused: view?.hasFocus === true,
        sinceFirstFocusOutMs: Date.now() - (captureFocusOutAt ?? Date.now()),
        limitMs: FOCUS_OUT_CAPTURE_LIMIT_MS,
      });
      if (action === 'wait') {
        armFocusOutTimer(gen);
        return;
      }
      if (focusOutTimerGen === gen) {
        focusOutTimerGen = -1;
      }
      if (action === 'end') {
        endCapture(composing ? 'limit' : 'focus-out');
      }
    }, 300);
  }
  // Focus leaving the editor ends the "input method key" state; a capture whose
  // compositionend never came is ended after a moment.
  function onViewFocusOut(): void {
    disarmAnchor('blur');
    pendingIme = false;
    if (capture !== null) {
      captureFocusOutAt ??= Date.now();
      if (focusOutTimerGen !== captureGen) {
        focusOutTimerGen = captureGen;
        armFocusOutTimer(captureGen);
      }
    } else if (view?.compositionStarted === true) {
      // A composition that never ends releases the kept requests, as the wait
      // of `settleComposition` is given up.
      const gen = compositionGen;
      setTimeout(() => {
        // A composition begun since runs the list at its own end.
        if (compositionGen === gen) {
          scheduleKept(0, true);
          resumeReplay();
        }
      }, COMPOSITION_END_TIMEOUT_MS);
    }
  }
  // Where focus is, as far as the clipboard rules care.
  function clipboardFocus(): 'editor' | 'none' | 'other' {
    const active = document.activeElement;
    if (active === null || active === document.body) {
      return 'none';
    }
    return view?.dom.contains(active) === true ? 'editor' : 'other';
  }
  // Whether the clipboard event is refused: a Select All waits to run, or the
  // selection is too large for one window to copy, cut or paste over.
  function clipboardRefused(
    e: ClipboardEvent,
    kind: 'copy' | 'cut' | 'paste',
  ): boolean {
    const focus = clipboardFocus();
    const waiting =
      focus !== 'other' &&
      inputWhileSelectAll(selectAllGate.pending(), kind) === 'drop';
    if (!waiting && !clipboardBlocked(kind, globalSel, focus)) {
      return false;
    }
    e.preventDefault();
    e.stopPropagation();
    return true;
  }

  function onDocPaste(e: ClipboardEvent): void {
    if (clipboardRefused(e, 'paste')) {
      return;
    }
    const focus = clipboardFocus();
    const clips = hasClips(platform.os);
    // The mark is taken now, at the event, and not awaited.
    const action = windowedPasteAction({
      focus,
      hasClips: clips,
      mark: clips && focus !== 'other' ? pasteEnv.clipPasteMark() : null,
    });
    if (action.kind === 'field') {
      return;
    }
    if (action.kind === 'queue') {
      // The clipboard may hold a clip of ours, which only the core can tell: the
      // page reads nothing, and the paste waits behind the input before it.
      e.preventDefault();
      e.stopPropagation();
      queueReplay(action.item);
      return;
    }
    const text = e.clipboardData?.getData('text/plain') ?? '';
    if (text === '') {
      return;
    }
    if (replayWanted()) {
      e.preventDefault();
      e.stopPropagation();
      queueReplay({ kind: 'text', text, userEvent: 'input.paste' });
      return;
    }
    // CodeMirror's own paste only knows the copies it made itself.
    const v = view;
    if (
      v !== undefined &&
      !v.state.readOnly &&
      v.dom.contains(document.activeElement) &&
      pasteIsLinewise(v.state, text, lastLinewiseCopy())
    ) {
      e.preventDefault();
      e.stopPropagation();
      v.dispatch(pasteSpec(v.state, text, lastLinewiseCopy()), {
        userEvent: 'input.paste',
        scrollIntoView: true,
      });
    }
  }
  // WebKit allows a clipboard write only while the copy event is handled, so
  // the write starts here and its text is supplied once the window is back.
  function onDocCopyCut(e: ClipboardEvent): void {
    if (clipboardRefused(e, e.type === 'cut' ? 'cut' : 'copy')) {
      return;
    }
    // A selection too large for one window goes through a clip file, made
    // when the item is taken out of the queue; the web clipboard is not used.
    const holes = mainHoles();
    const route = clipCopyRoute({
      mode: 'edit',
      focus: clipboardFocus(),
      globalSel,
      coreOp: coreOp(globalSel, holes),
      hiddenText: holes?.hiddenText(globalSel) ?? false,
      wholeFile: false,
      domSelection: false,
      sel: null,
      loadedRows: null,
    });
    if (route === 'session') {
      e.preventDefault();
      e.stopPropagation();
      queueReplay({ kind: e.type === 'cut' ? 'cut' : 'copy', clip: true });
      return;
    }
    if (replayWanted()) {
      e.preventDefault();
      e.stopPropagation();
      let supply: (text: string | null) => void = () => {};
      const blob = new Promise<Blob>((resolve, reject) => {
        supply = (text) => {
          if (text === null) {
            reject(new Error('nothing to copy'));
          } else {
            resolve(new Blob([text], { type: 'text/plain' }));
          }
        };
      });
      // A write that fails never reads this promise; that is not an error.
      void blob.catch(() => {});
      const written = navigator.clipboard
        .write([new ClipboardItem({ 'text/plain': blob })])
        .then(
          () => true,
          () => false,
        );
      queueReplay({ kind: e.type === 'cut' ? 'cut' : 'copy', supply, written });
      return;
    }
    const v = view;
    if (v !== undefined && v.dom.contains(document.activeElement)) {
      rememberCopy(v.state);
    }
  }
  // What a window load asks for besides its mode.
  interface LoadOpts {
    // The read follows a junction mismatch: byte offsets inside lines are stale.
    noKeep?: true;
    // The read is a budget re-read; `focused` repeats the focus on the selection.
    budget?: { focused: boolean };
    // The read is a click on a marker: the line, what to show of it, and
    // whether that is the part before the hole.
    click?: { line: number; entry: KeepEntry; fromEnd: boolean };
    // The operation leaves the view where it is: the window read after it is
    // the one already shown, and the screen keeps its top line.
    keepScroll?: true;
    // The partner bracket the install's frame scrolls to the centre.
    partner?: LinePos;
  }
  // The lines on screen, `[first, end)` as global lines; null without a view.
  function screenLines(): [number, number] | null {
    if (view === undefined) {
      return null;
    }
    const rect = view.scrollDOM.getBoundingClientRect();
    const top = lineAtViewportY(rect.top + 2);
    const bottom = lineAtViewportY(rect.bottom - 2);
    return [top, Math.max(top, bottom) + 1];
  }
  // The request of the read a load makes now, from the view as it is (from the
  // state a composition began from while one is captured: the view then holds
  // text the core does not).
  function windowRequest(
    mode: 'preserve' | 'goto' | 'reveal' | 'reload',
    target: number,
    w: { startLine: number; endLine: number },
    opts: LoadOpts | undefined,
  ): ReturnType<typeof readRequest> {
    const state =
      capture !== null && captureStart !== null ? captureStart : view?.state;
    let readMode: ReadMode = mode;
    if (mode === 'reload' && opts?.click !== undefined) {
      readMode = 'click';
    } else if (mode === 'reload' && opts?.budget !== undefined) {
      readMode = 'budget';
    }
    const focus = liveRecord(bracketFocus, editSeq);
    return readRequest({
      mode: readMode,
      range: w,
      focusAt:
        focus !== null && sameSelection(focus.sel, globalSel)
          ? focus.at
          : undefined,
      screen: screenLines(),
      // The core's line content moved under the view if it does not show it.
      keepAllowed: unshownFrom === null && opts?.noKeep !== true,
      cuts: state === undefined ? [] : cutLines(state, windowStartLine),
      target,
      sel: globalSel,
      focused: opts?.budget?.focused,
      click: opts?.click,
    });
  }
  // The window as it is, with a core Re-indent's change shown in place: only
  // the first line's leading whitespace goes, every other line keeps what it
  // shows. `selBefore` is the global selection before the operation. False
  // when the window has to be read again.
  async function showReindentInPlace(
    res: GlobalResult,
    selBefore: LineSelection,
  ): Promise<boolean> {
    const v = view;
    if (v === undefined) {
      return false;
    }
    const edit = res.edits[0];
    if (
      res.edits.length > 1 ||
      (edit !== undefined && (edit.start !== 0 || edit.text !== ''))
    ) {
      return false;
    }
    const w = edit?.end ?? 0;
    // The window's text is unchanged: its selection stays the one it was read
    // for, or becomes the one the operation leaves.
    if (edit === undefined || windowStartLine > 0) {
      windowStartOffset -= w;
      windowEndOffset -= w;
      if (sameSelection(readForOf(v.state), selBefore)) {
        v.dispatch({ effects: setReadFor(res.sel) });
      }
      return true;
    }
    if (placedHoles(v.state).every((h) => h.line > 0)) {
      const g = mainGeometry();
      let landed: number;
      applyingRemote = true;
      try {
        landed = mirrorEdits(v, g, res.edits);
      } finally {
        applyingRemote = false;
      }
      takeMainGeometry(g);
      return landed === 1;
    }
    // The first line has a hole: it is read alone, from where the text that
    // was shown after the whitespace begins.
    const seq = editSeq;
    let read: WindowRead;
    try {
      read = await invoke<WindowRead>('windowed_read', {
        sessionId,
        startLine: 0,
        endLine: 1,
        keep: [{ line: 0, start: firstLineStart(linePieces(v.state, 0), w) }],
        view: screenLines(),
      });
    } catch (e) {
      lock(t('editor.locked.read', { detail: String(e) }));
      return false;
    }
    if (capture !== null || locked || view !== v || editSeq !== seq) {
      return false;
    }
    const line = v.state.doc.line(1);
    const changes = ChangeSet.of(
      { from: 0, to: line.to, insert: read.text.replace(/(\r\n|\r|\n)$/, '') },
      v.state.doc.length,
    );
    applyingRemote = true;
    try {
      v.dispatch({
        changes,
        effects: setHoles(
          spliceLineHoles(
            holesOf(v.state),
            changes,
            0,
            read.holes,
            markerLabel,
          ),
        ),
      });
    } finally {
      applyingRemote = false;
    }
    const docAfter = v.state.doc.toString();
    windowEndOffset =
      windowStartOffset +
      charToByte(docAfter, breaks, docAfter.length, holeSpans(v.state));
    return true;
  }
  // `op`, a global operation, runs behind the edits typed so far before the
  // window is read, and the window is then the one around the head of the
  // selection it leaves.
  async function loadWindow(
    target: number,
    mode: 'preserve' | 'goto' | 'reveal' | 'reload',
    op?: () => Promise<GlobalResult>,
    opts?: LoadOpts,
  ): Promise<void> {
    activity += 1;
    // The swap back to the caret starts with a composition open: the editor
    // stays open to it and the queue drains in a shadow meanwhile.
    if (
      view === undefined ||
      locked ||
      swapping ||
      (capture !== null && !replaySwapActive)
    ) {
      traceSwap({
        at: 'skip',
        mode,
        target,
        windowStartLine,
        locked,
        swapping,
      });
      return;
    }
    let w = nextWindow(target, totalLines, WINDOW_LINES, MARGIN_LINES);
    if (
      op === undefined &&
      w.startLine === windowStartLine &&
      mode === 'preserve'
    ) {
      traceSwap({ at: 'same', mode, target, windowStartLine });
      return;
    }
    traceSwap({
      at: 'enter',
      mode,
      target,
      windowStartLine,
      want: w.startLine,
    });
    devTrace(
      `loadWindow enter mode=${mode} target=${target} rows=${w.endLine - w.startLine}`,
    );
    if (op !== undefined) {
      // Like the swap back to the caret: the editor stays open to a composition.
      replaySwapActive = true;
    }
    beginSwap();
    pendingIme = false;
    let pendingOp = op;
    let globalRan = false;
    // The selection the range was chosen around, when it was.
    let around: LineSelection | null =
      mode === 'reveal' && opts?.keepScroll !== true ? globalSel : null;
    // A shadow moves the selection, maybe after the range was chosen.
    let shadowRan = false;
    try {
      let res: WindowRead;
      let readFor: LineSelection | null = null;
      let anchor: { globalLine: number; pixelWithin: number } | null = null;
      let fresh: EditorState;
      // The partner bracket the install's frame scrolls to the centre: the one
      // a budget re-read is given, or the one the check below marks.
      let scrollTo: LinePos | null = opts?.partner ?? null;
      let marked = false;
      for (;;) {
        // Every in-flight apply must land before the read, or the read returns
        // stale bytes/lines that would desync the swapped-in window.
        await applyChain;
        if (locked || view === undefined) {
          endSwap();
          return;
        }
        if (pendingOp !== undefined) {
          const call = pendingOp;
          pendingOp = undefined;
          const unshownBefore = unshownFrom;
          const selBefore = globalSel;
          const done = await runGlobal(call);
          if (done === null) {
            endSwap();
            return;
          }
          globalRan = true;
          if (
            opts?.keepScroll === true &&
            capture === null &&
            unshownBefore === null &&
            !locked &&
            view !== undefined
          ) {
            if (await showReindentInPlace(done, selBefore)) {
              unshownFrom = null;
              trimLog();
              alignViewToGlobal(view);
              endSwap();
              reportSelection();
              return;
            }
            if (locked || view === undefined) {
              endSwap();
              return;
            }
          }
          w = nextWindow(
            opts?.keepScroll === true
              ? windowStartLine + MARGIN_LINES
              : globalSel.head.line,
            totalLines,
            WINDOW_LINES,
            MARGIN_LINES,
          );
          around = opts?.keepScroll === true ? null : globalSel;
        }
        const seq = editSeq;
        try {
          traceSwap({ at: 'read' });
          const req = windowRequest(mode, target, w, opts);
          readFor = req.readFor;
          res = await invoke<WindowRead>('windowed_read', {
            sessionId,
            startLine: w.startLine,
            endLine: w.endLine,
            ...req.args,
          });
          if (import.meta.env.DEV) {
            const parked = parkWindowedRead();
            if (parked !== null) {
              await parked;
            }
          }
        } catch (e) {
          // Locked first, so the swap's end does not refocus the editor just
          // before the error dialog shows.
          lock(t('editor.locked.read', { detail: String(e) }));
          endSwap();
          return;
        }
        if (capture !== null) {
          // A composition runs in the old window: the queue drains in a shadow
          // while it does, and the new window goes in once it is over. If
          // anything changed the core since the read, read again. A whole-file
          // operation the shadow stopped at runs here, and the window is read
          // again around the selection it leaves.
          const stop = await runShadow(
            res,
            readFor,
            stillOwed({
              pending: replayPending,
              owed: revealOwed,
              shadowRan,
              around: sameSelection(around, globalSel),
              ready: false,
            }),
          );
          shadowRan = true;
          await applyChain;
          if (locked || view === undefined) {
            endSwap();
            return;
          }
          if (stop !== null) {
            if (!(await runStop(stop))) {
              endSwap();
              return;
            }
            // A copy changes neither the file nor the selection.
            globalRan = globalRan || stop.action.type !== 'clipCopy';
            if (afterShadowStop(stop.action) === 'reread') {
              w = nextWindow(
                globalSel.head.line,
                totalLines,
                WINDOW_LINES,
                MARGIN_LINES,
              );
              around = globalSel;
              continue;
            }
          }
          if (capture !== null || editSeq !== seq) {
            continue;
          }
        }
        // Capture the anchor and the cursor's global position against the OLD
        // window before the vars are overwritten.
        anchor =
          mode === 'preserve' || mode === 'reload' || opts?.keepScroll === true
            ? captureAnchor()
            : null;
        // Selection moves made while the swap was waiting on the read were not
        // tracked (the swap ignores the listener); fold them in against the old
        // window before the window variables change. An undo applied meanwhile
        // changed the document, not just the selection. Queued input and a
        // queued click act on the selection the queue holds, not on the view's.
        if (
          !globalRan &&
          !replayPending &&
          capture === null &&
          !queueHasSelect()
        ) {
          trackSelection(view.state, docChangedDuringSwap, 'swapFold');
        }
        docChangedDuringSwap = false;
        const doc = docOf(res.text);
        fresh = buildState(
          doc,
          holeSetOf(doc, res.holes, markerLabel),
          readFor,
        );
        // A partner bracket a move left must be loaded and on screen in what
        // is installed: a read that lacks it is made once more around the
        // selection, with the bracket in focus.
        const owed = partnerOwed;
        const endsFile = res.end_offset === res.total_bytes;
        const verdict = partnerCheckAction({
          owed,
          editSeq,
          sel: globalSel,
          goto: mode === 'goto',
          mode,
          atLine: owed?.at.line ?? 0,
          readStart: res.start_line,
          docLines: fresh.doc.lines,
          endsFile,
          shownOnLine:
            owed !== null &&
            partnerShown(fresh, res.start_line, endsFile, owed.at),
          readForSel: sameSelection(readFor, globalSel),
        });
        if (import.meta.env.DEV) {
          traceSwap({
            at: 'partner',
            action: verdict,
            retried: owed?.retried ?? false,
          });
        }
        partnerOwed = null;
        if (verdict === 'retry' && owed !== null) {
          partnerOwed = { ...owed, retried: true };
          w = nextWindow(
            retryTarget(
              globalSel,
              res.total_lines,
              coreOp(globalSel, windowHoles(fresh, res.start_line)),
            ),
            res.total_lines,
            WINDOW_LINES,
            MARGIN_LINES,
          );
          around = globalSel;
          continue;
        }
        if (verdict === 'mark' && owed !== null) {
          scrollTo = owed.at;
          marked = true;
        }
        break;
      }
      windowStartLine = res.start_line;
      windowStartOffset = res.start_offset;
      windowEndOffset = res.end_offset;
      windowEndsFile = res.end_offset === res.total_bytes;
      windowPrevLoneCr = res.prev_lone_cr;
      windowNextIsLf = res.next_is_lf;
      breaks = scanBreaks(res.text);
      totalLines = res.total_lines;
      totalBytes = res.total_bytes;
      // The window shows the core as it is now: nothing is left unshown, and
      // the view shows the caret again.
      unshownFrom = null;
      heldCaret = null;
      trimLog();
      // buildState reads `swapping`, so the fresh state starts read-only (or,
      // in the swap back to the caret, open to a captured composition only)
      // and stays that way until endSwap runs in the anchor rAF below. The caret
      // goes in before the view ever sees the state, so no gap exists between
      // the new document and its selection.
      // A goto puts the caret at the target line. Otherwise the remembered
      // global selection is intersected with the new window; the global one is
      // kept so a later swap can bring a clamped end back.
      if (mode === 'goto') {
        setGlobalSel(
          gotoSelection(
            windowStartLine +
              clamp(target - windowStartLine, 0, fresh.doc.lines - 1),
          ),
          'gotoLoad',
        );
      }
      const swapped = selectionAfterSwap(globalSel, {
        startLine: windowStartLine,
        lineCount: fresh.doc.lines,
        lineLength: (local) => lineLength(fresh, local),
      });
      setGlobalSel(swapped.global, 'selectionAfterSwap');
      revealOwed = stillOwed({
        pending: replayPending,
        owed: revealOwed,
        shadowRan,
        around: sameSelection(around, globalSel),
        ready: windowHoldsSel(globalSel, {
          startLine: windowStartLine,
          lineCount: fresh.doc.lines,
          holes: windowHoles(fresh, windowStartLine),
          endsFile: windowEndsFile,
        }),
      });
      devTrace(
        `loadWindow setState before lines=${fresh.doc.lines} chars=${fresh.doc.length}`,
      );
      view.setState(
        fresh.update({
          selection: viewSelection(
            docPos(fresh, swapped.live.anchor),
            docPos(fresh, swapped.live.head),
            viewFlag(swapped.global, fresh, windowStartLine),
          ),
        }).state,
      );
      devTrace('loadWindow setState after');
      disarmAnchor('install');
      // Read back from the view: a hidden column has no position in it.
      lastLive = liveSelection(view.state);
      windowEndLine = windowStartLine + view.state.doc.lines;
      windowInstalls += 1;
      const budgetEpochNow = budgetInstalled();
      partnerBudget = marked ? budgetEpochNow : null;
      traceSwap({
        at: 'placed',
        mode,
        target,
        windowStartLine,
        caretLine: windowStartLine + swapped.live.head.line + 1,
      });

      requestAnimationFrame(() => {
        try {
          if (view !== undefined) {
            if (mode === 'goto') {
              scrollLineToTop(target);
            } else if (mode === 'reveal' && opts?.keepScroll !== true) {
              view.dispatch({
                effects: EditorView.scrollIntoView(
                  view.state.selection.main.head,
                  { y: 'center' },
                ),
              });
              armAnchor(view.state.selection.main.head);
            } else if (anchor !== null) {
              restoreAnchor(anchor);
            }
            if (opts?.click !== undefined) {
              scrollToNewPart(opts.click);
            }
            if (scrollTo !== null) {
              showPartner(scrollTo);
            }
          }
        } finally {
          endSwap();
          reportSelection();
          budgetFrame(budgetEpochNow);
        }
      });
    } catch (e) {
      // The swap died mid-flight (possibly after setState): the buffer/offset
      // pairing is no longer trustworthy, so surface it as a lock rather than
      // limping on with silently misaligned coordinates.
      lock(t('editor.locked.swap', { detail: String(e) }));
      endSwap();
    } finally {
      devTrace(
        `loadWindow end mode=${mode} start=${windowStartLine} chars=${view?.state.doc.length ?? -1}`,
      );
    }
  }
  // Scroll the partner bracket of a bracket move to the centre. The move's head
  // is one of the bracket's ends, so the anchor follows it as a reveal does.
  function showPartner(at: LinePos): void {
    if (view === undefined) {
      return;
    }
    const pos = viewPos(view.state, windowStartLine, windowEndsFile, at);
    if (pos === null) {
      return;
    }
    view.dispatch({
      effects: EditorView.scrollIntoView(bracketScrollRange(pos), {
        y: 'center',
      }),
    });
    armAnchor(view.state.selection.main.head);
  }
  // After a marker click: the first character the read newly shows (the part
  // starts at the hole's start) or the last (it ends at the hole's end). A caret
  // hidden in the new hole goes there too.
  function scrollToNewPart(click: { line: number; fromEnd: boolean }): void {
    if (view === undefined) {
      return;
    }
    const local = clamp(
      click.line - windowStartLine + 1,
      1,
      view.state.doc.lines,
    );
    const line = view.state.doc.line(local);
    const pos = clickCaretPos(view.state, line, click.fromEnd);
    const head = globalSel.head;
    const moves = clickMovesCaret({
      empty:
        globalSel.anchor.line === head.line &&
        globalSel.anchor.col === head.col,
      onClickedLine: head.line === click.line,
      hidden: hasHiddenEnd(globalSel, windowHoles(view.state, windowStartLine)),
    });
    const span = clickScrollSpan(view.state, line, click.fromEnd);
    const effects = [
      EditorView.scrollIntoView(EditorSelection.range(span.anchor, span.head)),
    ];
    if (!moves) {
      view.dispatch({ effects });
      armAnchor(pos);
      return;
    }
    // The caret hidden in the new left hole moves to where the part begins.
    const live = livePos(view.state, pos);
    view.dispatch({ selection: { anchor: pos }, effects });
    armAnchor(pos);
    setGlobalSel(
      toGlobalSelection({ anchor: live, head: live }, windowStartLine),
      'clickCaret',
    );
    lastLive = liveSelection(view.state);
  }
  // --- Marker clicks and the budget re-read -----------------------------------
  // Whether the editor is busy with something that a swap must not break into.
  function swapBlocked(): boolean {
    return (
      view === undefined ||
      swapInFlight ||
      swapping ||
      replayPending ||
      holds > 0 ||
      locked ||
      view.composing
    );
  }
  // A click on the marker of the hole at `pos` shows the next part of its line.
  // During a composition it is kept, as the placeholder's position, for the end
  // of the composition (see the list of kept requests).
  function onMarkerClick(v: EditorView, pos: number): void {
    if (v !== view) {
      return;
    }
    if (composingNow()) {
      // The position follows the text as the composition edits it.
      keepRequest({
        kind: 'marker',
        pos,
        unmatched: false,
        installs: windowInstalls,
      });
      return;
    }
    void openMarker(v, pos);
  }
  // Show the next part of the line of the hole at `pos`: not while the window
  // is busy, nor while the view shows something the core has not made yet (the
  // byte offsets inside the lines are stale then).
  async function openMarker(v: EditorView, pos: number): Promise<void> {
    if (swapBlocked() || unshownFrom !== null) {
      return;
    }
    const read = markerRead(v.state, pos, windowStartLine);
    if (read !== null) {
      await reloadWindow({
        click: { line: read.line, entry: read.entry, fromEnd: read.fromEnd },
      });
    }
  }
  // --- Requests kept for the end of a composition ------------------------------
  // Go To, a find hit, Replace and a marker click change the window and the
  // selection, which a composition must not see: while one is open or captured
  // they wait here, in the form they were made, and run in order once it is
  // over. They change nothing in the core before they run.
  let keptList: readonly KeptRequest[] = [];
  let keptRunning: Promise<void> | null = null;
  // Counts compositions begun, and the count when the list was last released, so
  // a released list tells a new composition from the stale composing flag.
  let compositionGen = 0;
  let releaseGen = 0;
  // Whether the editor is in a composition, captured or not.
  function composingNow(): boolean {
    return capture !== null || view?.compositionStarted === true;
  }
  // True when `request` was kept for the end of a composition, false when none
  // is open and it runs now. A request run from the list is never kept again.
  function keepRequest(request: KeptRequest, fromList = false): boolean {
    const next = keptRequest(keptList, request, composingNow(), fromList);
    keptList = next.list;
    return next.kept;
  }
  // Run the list a moment after a composition's end, so its last text has
  // arrived; at once when a hold ends. `released` is set for a composition that
  // ended without a `compositionend`.
  const keptTimer = keptSchedule((released) => void runKept(released));
  function scheduleKept(delay: number, released: boolean): void {
    activity += 1;
    if (released) {
      releaseGen = compositionGen;
    }
    keptTimer.schedule(delay, released);
  }
  function runKept(released: boolean): Promise<void> {
    keptRunning ??= runKeptList(
      {
        get: () => keptList,
        set: (list) => {
          keptList = list;
        },
        settled,
        gone: () => gone,
        locked: () => locked || view === undefined,
        held: () => holds > 0,
        composing: () => view?.compositionStarted === true,
        capturing: () => capture !== null,
        renewed: () => compositionGen !== releaseGen,
        run: runKeptRequest,
      },
      released,
    ).finally(() => {
      keptRunning = null;
      triggerBudget();
    });
    return keptRunning;
  }
  async function runKeptRequest(request: KeptRequest): Promise<void> {
    switch (request.kind) {
      case 'goto':
        await loadWindow(request.line, 'goto');
        break;
      case 'panel':
        await startGoto(request.target, true);
        break;
      case 'find':
        await findStep(request.backward, true);
        break;
      case 'result':
        await jumpToResult(request.index, true);
        break;
      case 'replace':
        await replaceOne(true);
        break;
      case 'marker': {
        const v = view;
        const pos =
          v === undefined
            ? null
            : keptMarkerPos(request, v.state, windowStartLine, windowInstalls);
        if (v !== undefined && pos !== null) {
          await openMarker(v, pos);
        }
        break;
      }
    }
  }
  // The budget check: pending after an install, due once the frames after it
  // have run, and then run again by every event that can free the editor.
  let budgetState: BudgetPhase = 'idle';
  // Counts installs, so a timer queued after an older one makes nothing due.
  let budgetEpoch = 0;
  let budgetTimer: ReturnType<typeof setTimeout> | undefined;
  // The hold a budget re-read keeps until its swap has ended.
  let budgetRelease: (() => void) | null = null;
  function budgetInstalled(): number {
    budgetEpoch += 1;
    budgetState = budgetPhase(budgetState, 'install');
    return budgetEpoch;
  }
  // The install's frame has been drawn: after the next frame's measure cycle
  // (in which CodeMirror applies a reveal install's scroll) the check is due.
  // It never runs inside CodeMirror's measure or update phase, where a dispatch
  // throws.
  function budgetFrame(epoch: number): void {
    activity += 1;
    requestAnimationFrame(() => {
      setTimeout(() => {
        if (gone || epoch !== budgetEpoch) {
          return;
        }
        budgetState = budgetPhase(budgetState, 'timer');
        runBudget();
      }, 0);
    });
  }
  // Run a due check in a task of its own.
  function triggerBudget(): void {
    if (budgetState !== 'due' || budgetTimer !== undefined || gone) {
      return;
    }
    activity += 1;
    budgetTimer = setTimeout(() => {
      budgetTimer = undefined;
      runBudget();
    }, 0);
  }
  function runBudget(): void {
    const v = view;
    if (
      budgetState !== 'due' ||
      gone ||
      v === undefined ||
      swapBlocked() ||
      v.compositionStarted ||
      capture !== null ||
      pendingIme ||
      selectAllGate.pending()
    ) {
      return;
    }
    const verdict = budgetCheck(
      screenLines(),
      placedHoles(v.state).map((h) => ({
        line: windowStartLine + h.line,
        budget: h.value.budget,
        inView: h.value.inView,
      })),
      readForOf(v.state),
      globalSel,
    );
    // Only the check an install that scrolled to a partner schedules scrolls
    // to it again.
    const focus = liveRecord(bracketFocus, editSeq);
    const partner =
      partnerBudget === budgetEpoch &&
      focus !== null &&
      sameSelection(focus.sel, globalSel)
        ? focus.at
        : null;
    partnerBudget = null;
    if (verdict.reread) {
      void budgetReread(verdict.focused, partner);
    }
  }
  // Read the window again with the lines on screen first. Input typed
  // meanwhile is queued and replayed when the swap ends, as during an undo.
  async function budgetReread(
    focused: boolean,
    partner: LinePos | null,
  ): Promise<void> {
    budgetRelease = hold(true);
    try {
      await reloadWindow({
        budget: { focused },
        ...(partner !== null ? { partner } : {}),
      });
    } finally {
      if (!swapping) {
        releaseBudgetHold();
      }
    }
  }
  function releaseBudgetHold(): void {
    const release = budgetRelease;
    budgetRelease = null;
    release?.();
  }
  /** Global 0-based line at the top of the viewport, and how many pixels its top is
   *  scrolled above the viewport edge, so a swap can restore the same view. */
  function captureAnchor(): { globalLine: number; pixelWithin: number } | null {
    if (view === undefined) {
      return null;
    }
    // The height map, not posAtCoords: right after a scroll jump the lines at
    // the viewport are not drawn yet and posAtCoords has no answer.
    const top =
      view.scrollDOM.getBoundingClientRect().top + 2 - view.documentTop;
    const block = view.lineBlockAtHeight(top);
    return {
      globalLine:
        windowStartLine + (view.state.doc.lineAt(block.from).number - 1),
      pixelWithin: top - 2 - block.top,
    };
  }

  function restoreAnchor(anchor: {
    globalLine: number;
    pixelWithin: number;
  }): void {
    if (view === undefined) {
      return;
    }
    const localNo = clamp(
      anchor.globalLine - windowStartLine + 1,
      1,
      view.state.doc.lines,
    );
    const line = view.state.doc.line(localNo);
    // Block tops are measured below the content's top padding, which
    // captureAnchor took off.
    view.scrollDOM.scrollTop =
      view.lineBlockAt(line.from).top +
      view.documentPadding.top +
      anchor.pixelWithin;
  }

  function scrollLineToTop(globalLine: number): void {
    if (view === undefined) {
      return;
    }
    const localNo = clamp(
      globalLine - windowStartLine + 1,
      1,
      view.state.doc.lines,
    );
    const line = view.state.doc.line(localNo);
    view.scrollDOM.scrollTop = view.lineBlockAt(line.from).top;
  }

  function clamp(n: number, lo: number, hi: number): number {
    return Math.max(lo, Math.min(hi, n));
  }
  /** Global 0-based line at the given y (viewport-relative) coordinate. */
  function lineAtViewportY(y: number): number {
    if (view === undefined) {
      return windowStartLine;
    }
    // The height map, as in captureAnchor: an undrawn viewport must not read
    // as the window's first line, or every swap would chain back to line 0.
    const block = view.lineBlockAtHeight(y - view.documentTop);
    return windowStartLine + (view.state.doc.lineAt(block.from).number - 1);
  }
  // --- Scroll anchor on a very long line --------------------------------------
  // The window's gap-line answer for one document, kept up to date by edits.
  let gapCache: { doc: Text; has: boolean } | null = null;
  function windowGapLine(doc: Text): boolean {
    if (gapCache === null || gapCache.doc !== doc) {
      gapCache = { doc, has: docHasGapLine(doc) };
    }
    return gapCache.has;
  }
  // Whether the window holds a line CodeMirror gives line gaps.
  function anchorWanted(state: EditorState): boolean {
    return anchorArms({
      wrapping: wordWrap,
      windowHasGapLine: wordWrap && windowGapLine(state.doc),
      scrolled: true,
    });
  }
  function armAnchor(pos: number): void {
    if (view === undefined || !anchorWanted(view.state)) {
      return;
    }
    anchorPos = pos;
    requestAnchorMeasure();
  }
  function disarmAnchor(event: AnchorEvent): void {
    if (anchorDisarms(event)) {
      anchorPos = null;
    }
  }
  // The anchor's view of one update: it maps with the text, follows a scroll to
  // the caret, ends on a pointer selection or a caret on another line, and
  // corrects whenever the line was redrawn.
  function anchorOnUpdate(update: ViewUpdate): void {
    if (update.view !== view) {
      return;
    }
    if (update.docChanged) {
      if (!wordWrap) {
        gapCache = null;
      } else if (gapCache?.doc === update.startState.doc) {
        gapCache = {
          doc: update.state.doc,
          has: gapLineAfter({
            before: gapCache.has,
            oldDoc: update.startState.doc,
            newDoc: update.state.doc,
            changes: update.changes,
            rescan: docHasGapLine,
          }),
        };
      }
    }
    if (update.transactions.some((tr) => tr.isUserEvent('select.pointer'))) {
      disarmAnchor('pointer');
      return;
    }
    let measure = false;
    if (anchorPos !== null) {
      anchorPos = update.changes.mapPos(anchorPos);
    }
    const head = update.state.selection.main.head;
    if (update.transactions.some((tr) => tr.scrollIntoView)) {
      if (anchorWanted(update.state)) {
        anchorPos = head;
        measure = true;
      } else {
        disarmAnchor('rearmFalse');
      }
    } else if (
      anchorPos !== null &&
      update.selectionSet &&
      update.state.doc.lineAt(head).number !==
        update.state.doc.lineAt(anchorPos).number
    ) {
      disarmAnchor('leftLine');
    }
    if (
      anchorPos !== null &&
      (measure ||
        update.viewportChanged ||
        update.heightChanged ||
        update.geometryChanged)
    ) {
      requestAnchorMeasure();
    }
  }
  // Layout is read in the read phase and scrollTop written in the write phase;
  // an update inside a measure is refused, so a reveal waits for a microtask.
  function requestAnchorMeasure(): void {
    activity += 1;
    view?.requestMeasure({
      key: anchorKey,
      read: (v) => {
        const pos = anchorPos;
        if (pos === null) {
          return null;
        }
        const caret = v.coordsAtPos(pos);
        const rect = v.scrollDOM.getBoundingClientRect();
        return {
          pos,
          step: anchorStep({
            armed: true,
            caretTop: caret?.top ?? null,
            caretBottom: caret?.bottom ?? null,
            viewTop: rect.top,
            viewBottom: rect.bottom - findPanelInset(),
            margin: v.state.facet(EditorView.cursorScrollMargin).y,
          }),
        };
      },
      write: (m, v) => {
        if (m === null) {
          return;
        }
        if (m.step.kind === 'scroll') {
          v.scrollDOM.scrollTop += m.step.by;
        } else if (m.step.kind === 'reveal') {
          queueMicrotask(() => {
            if (view === v && anchorPos === m.pos) {
              v.dispatch({ effects: EditorView.scrollIntoView(m.pos) });
            }
          });
        }
      },
    });
  }
  // How far the find panel covers the bottom of the editor.
  function findPanelInset(): number {
    return panelInset(panel === 'search', panels?.searchPanelHeight() ?? 0);
  }
  let shownInset = 0;
  // A caret the growing find panel newly covers is centred again above it.
  function onSearchResize(first: boolean): void {
    if (first) {
      shownInset = findPanelInset();
      return;
    }
    view?.requestMeasure({
      read: (v) => {
        const before = shownInset;
        const after = findPanelInset();
        shownInset = after;
        const head = v.state.selection.main.head;
        const caret = v.coordsAtPos(head);
        const rect = v.scrollDOM.getBoundingClientRect();
        return panelGrowthCovers({
          caretTop: caret?.top ?? null,
          caretBottom: caret?.bottom ?? null,
          viewTop: rect.top,
          viewBottom: rect.bottom,
          before,
          after,
        });
      },
      write: (covered, v) => {
        if (!covered) {
          return;
        }
        queueMicrotask(() => {
          if (view === v) {
            v.dispatch({
              effects: EditorView.scrollIntoView(v.state.selection.main.head, {
                y: 'center',
              }),
            });
          }
        });
      },
    });
  }
  function holdTimer(): void {
    heldTimer = setTimeout(() => endHold('idle'), HELD_IDLE_MS);
  }
  // The end of a press on the scroll bar, or a scroll that keeps it; after an
  // end one measured swap check runs, as the thumb moved the screen unseen.
  function endHold(event: HeldEvent): void {
    if (!scrollbarHeld) {
      return;
    }
    clearTimeout(heldTimer);
    if (!heldEnds(event)) {
      holdTimer();
      return;
    }
    scrollbarHeld = false;
    view?.requestMeasure({
      key: heldKey,
      read: () => null,
      write: () => queueMicrotask(() => void maybeSwap()),
    });
  }
  function onHeldPointerEnd(e: PointerEvent): void {
    endHold(e.type === 'pointercancel' ? 'pointercancel' : 'pointerup');
  }
  function onAnchorWheel(): void {
    endHold('wheel');
    disarmAnchor('wheel');
  }
  function onAnchorTouch(): void {
    disarmAnchor('touch');
  }
  // A press in the text is a pointer selection, one on the scroll bar or the
  // gutter is a scroll.
  function onAnchorPointerDown(e: PointerEvent): void {
    endHold('pointerdown');
    // A press on the scroll bar itself has the scroller as its target.
    if (e.target === view?.scrollDOM) {
      scrollbarHeld = true;
      holdTimer();
    }
    disarmAnchor(
      e.target instanceof Node && view?.contentDOM.contains(e.target) === true
        ? 'pointer'
        : 'scrollbar',
    );
  }
  // On scroll, load the neighbouring window once the viewport nears a window edge.
  // IME composition defers the swap (full handling lands next segment): a swap
  // mid-composition would tear the composing text out from under the input.
  async function maybeSwap(): Promise<void> {
    devTrace('maybeSwap');
    if (view === undefined || swapBlocked()) {
      return;
    }
    // Over a gap line the height map is not to be trusted.
    const doc = view.state.doc;
    const pos = anchorPos;
    const armed = pos !== null;
    if (
      !swapAllowed({
        armed,
        anchoredOnGapLine: armed && hasGapLine(doc, pos, pos),
        gapLineInViewport:
          armed && hasGapLine(doc, view.viewport.from, view.viewport.to),
        scrollbarHeld,
        gapLineInWindow: scrollbarHeld && wordWrap && windowGapLine(doc),
        wrapping: wordWrap,
      })
    ) {
      return;
    }
    const rect = view.scrollDOM.getBoundingClientRect();
    const top = lineAtViewportY(rect.top + 2);
    const bottom = lineAtViewportY(rect.bottom - 2);
    const target = swapTarget(
      top,
      bottom,
      windowStartLine,
      windowEndLine,
      totalLines,
    );
    if (target === null) {
      return;
    }
    swapInFlight = true;
    try {
      await loadWindow(target, 'preserve');
    } finally {
      swapInFlight = false;
    }
  }

  function onScroll(): void {
    activity += 1;
    endHold('scroll');
    if (!swapping) {
      void maybeSwap();
      triggerBudget();
      reportTopLine();
    }
  }
  // Report the viewport's top line, coalesced to one call per frame.
  function reportTopLine(): void {
    if (ontopline === undefined || topRaf !== 0) {
      return;
    }
    topRaf = requestAnimationFrame(() => {
      topRaf = 0;
      if (view !== undefined && !swapping) {
        // The inverse of scrollLineToTop. scrollTop is rounded, so probe a
        // couple of pixels in or a line's own top would read as the line above.
        const block = view.lineBlockAtHeight(view.scrollDOM.scrollTop + 2);
        ontopline?.(
          windowStartLine + view.state.doc.lineAt(block.from).number - 1,
        );
      }
    });
  }
  // --- Find, replace and go to line ------------------------------------------
  // The search itself runs in the Rust core over the edited content. Every
  // selection set here is the global selection, then a window load that reveals
  // it (never a selection dispatched straight into CodeMirror, which a later
  // window swap would overwrite with the old global selection).
  // Cap on results-list rows, as in the viewer.
  const SEARCH_MAX = 5000;
  // How long after the last edit the results list is searched again.
  const REFRESH_MS = 500;

  let panel = $state<'none' | 'goto' | 'search'>('none');
  let panels = $state<ReturnType<typeof FindPanels> | null>(null);
  let gotoValue = $state('');
  let findQuery = $state('');
  let findCase = $state(false);
  let replaceText = $state('');
  // The query and case the shown results were searched with.
  let resultQuery = $state('');
  let resultCase = $state(false);
  let results = $state<EditResult[]>([]);
  let cursor = $state(-1);
  let searching = $state(false);
  let searchFinished = $state(false);
  let searchFailed = $state(false);
  let truncated = $state(false);
  // A line under the results: the outcome of the last replace or find.
  let statusNote = $state('');
  // Id of the running results search; hits and done for any other id are
  // ignored.
  let currentSearchId: string | null = null;
  let refreshTimer: ReturnType<typeof setTimeout> | undefined;
  let unlistenHit: UnlistenFn | null = null;
  let unlistenDone: UnlistenFn | null = null;

  const searchStatus = $derived(
    statusNote !== ''
      ? statusNote
      : searching
        ? t('large.search.searching', { count: results.length })
        : searchFailed
          ? t('large.search.failed')
          : searchFinished
            ? t('large.search.results', { count: results.length }) +
              (truncated ? t('large.search.truncatedSuffix') : '')
            : '',
  );
  // Callers waiting for the queue to be through (see `flushed`).
  let flushWaiters: (() => void)[] = [];
  function notifyFlushWaiters(): void {
    const waiting = flushWaiters;
    flushWaiters = [];
    for (const wake of waiting) {
      wake();
    }
  }
  // Callers waiting for no swap to run and the replay queue to be empty.
  let settleWaiters: (() => void)[] = [];
  function isSettled(): boolean {
    return !swapping && !replayPending;
  }
  function notifySettled(): void {
    notifyFlushWaiters();
    triggerBudget();
    if (!isSettled()) {
      return;
    }
    const waiting = settleWaiters;
    settleWaiters = [];
    for (const wake of waiting) {
      wake();
    }
  }
  function releaseSettleWaiters(): void {
    const waiting = settleWaiters;
    settleWaiters = [];
    for (const wake of waiting) {
      wake();
    }
  }
  // Resolves once no window swap is running and the replay queue is empty, so
  // a find never retargets queued typing and a window load is never skipped
  // because a swap is in flight. False when the editor cannot take the
  // operation: it is gone, locked, or busy with whole-file work.
  async function settled(): Promise<boolean> {
    while (!isSettled() && !gone) {
      await new Promise<void>((resolve) => settleWaiters.push(resolve));
    }
    return view !== undefined && !locked && !gone && holds === 0;
  }
  // Like `settled`, and takes the input hold in the same step, so nothing can
  // start in between. Null when the editor cannot take the operation.
  async function settledHold(): Promise<(() => void) | null> {
    for (;;) {
      if (!(await settled())) {
        return null;
      }
      const release = hold();
      if (isSettled()) {
        return release;
      }
      release();
    }
  }
  // A Select All over the file waits here until nothing is in flight: input
  // queued, a swap, the shadow, whole-file work and edits on their way to the
  // core must all be over. Input that arrives meanwhile is dropped.
  const selectAllGate = createSelectAllGate({
    settled: () =>
      settledState({
        queueEmpty: replayQueue.length === 0,
        replayPending,
        swapping,
        shadow,
        holds,
        pendingApplies,
      }),
    run: runSelectAll,
    interval: 20,
  });
  // Select from the start of the file to its end. The part of the selection
  // inside the window is live in the view, the rest is the global selection.
  async function runSelectAll(): Promise<void> {
    const release = await settledHold();
    if (release === null) {
      return;
    }
    try {
      await applyChain;
      const end = await invoke<LinePos>('windowed_end_pos', { sessionId });
      const v = view;
      if (v === undefined || locked || gone) {
        return;
      }
      const state = v.state;
      const whole = wholeFileSelection(end, {
        startLine: windowStartLine,
        lineCount: state.doc.lines,
        lineLength: (local) => lineLength(state, local),
      });
      setViewSelection(
        v,
        docPos(state, whole.live.anchor),
        docPos(state, whole.live.head),
      );
      setGlobalSel(whole.globalSel, 'runSelectAll');
      // Read back from the view: a hidden column has no position in it.
      lastLive = liveSelection(v.state);
      heldCaret = null;
      reportSelection();
    } finally {
      release();
    }
  }
  // Run `run` after every edit typed so far has reached the core, and keep
  // later edits behind it.
  function behindApplies<T>(run: () => Promise<T>): Promise<T> {
    const result = applyChain.then(run);
    applyChain = result.then(
      () => undefined,
      () => undefined,
    );
    return result;
  }
  // Read the window again where it is: the content under it changed.
  function reloadWindow(opts?: LoadOpts): Promise<void> {
    devTrace('reloadWindow');
    return loadWindow(
      windowStartLine + MARGIN_LINES,
      'reload',
      undefined,
      opts,
    );
  }

  function cancelSearch(): void {
    if (currentSearchId !== null) {
      const id = currentSearchId;
      currentSearchId = null;
      void invoke('windowed_search_cancel', { searchId: id });
    }
  }
  function resetResults(): void {
    cancelSearch();
    results = [];
    cursor = -1;
    searching = false;
    searchFinished = false;
    searchFailed = false;
    truncated = false;
  }
  // Start a fresh results search. Each run gets a unique id, cancelling the
  // previous one.
  function runSearch(
    query: string = findQuery,
    caseSensitive: boolean = findCase,
  ): void {
    if (query === '') {
      return;
    }
    resetResults();
    statusNote = '';
    resultQuery = query;
    resultCase = caseSensitive;
    const id = crypto.randomUUID();
    currentSearchId = id;
    searching = true;
    void behindApplies(() =>
      invoke('windowed_search', {
        sessionId,
        query,
        caseSensitive,
        maxResults: SEARCH_MAX,
        searchId: id,
      }),
    ).catch(() => {
      if (currentSearchId === id) {
        searching = false;
        searchFailed = true;
      }
    });
  }
  // An edit makes the list out of date: cancel the scan and search again once
  // the edits stop. Only while the find bar shows a list.
  function scheduleResultsRefresh(): void {
    if (panel !== 'search' || (!searching && !searchFinished)) {
      return;
    }
    cancelSearch();
    clearTimeout(refreshTimer);
    refreshTimer = setTimeout(() => {
      if (panel === 'search' && !gone) {
        runSearch(resultQuery, resultCase);
      }
    }, REFRESH_MS);
  }

  async function listenForResults(isDisposed: () => boolean): Promise<void> {
    const hit = await listen<SearchHitPayload>('windowed-search-hit', (e) => {
      if (e.payload.search_id !== currentSearchId) {
        return;
      }
      results.push({
        line: e.payload.line + 1,
        col: e.payload.col,
        preview: e.payload.preview,
      });
    });
    const done = await listen<SearchDonePayload>(
      'windowed-search-done',
      (e) => {
        if (e.payload.search_id !== currentSearchId) {
          return;
        }
        searching = false;
        if (e.payload.error) {
          searchFailed = true;
        } else if (!e.payload.stale) {
          searchFinished = true;
          truncated = e.payload.truncated;
        }
      },
    );
    if (isDisposed()) {
      hit();
      done();
      return;
    }
    unlistenHit = hit;
    unlistenDone = done;
  }
  // Select a hit: the global selection, then the window that shows it. During a
  // composition `again`, the call that found the hit, is kept instead.
  async function showHit(
    hit: FindHit,
    again: KeptRequest,
    fromList: boolean,
  ): Promise<void> {
    if (keepRequest(again, fromList)) {
      return;
    }
    setGlobalSel(hitSelection(hit), 'findHit');
    await loadWindow(hit.start.line, 'reveal');
  }
  // Find the next (or previous) hit from the caret, over the content as the core
  // has it: queued behind the edits already typed. Looks again once if more was
  // typed meanwhile.
  async function findStep(backward: boolean, fromList = false): Promise<void> {
    const query = findQuery;
    if (query === '') {
      openFind();
      return;
    }
    if (keepRequest({ kind: 'find', backward }, fromList)) {
      return;
    }
    for (let attempt = 0; attempt < 2; attempt += 1) {
      if (!(await settled())) {
        return;
      }
      const { first, last } = orderedPositions(globalSel);
      const from = backward ? first : last;
      const seq = editSeq;
      let hit: FindHit | null;
      try {
        hit = await behindApplies(() =>
          invoke<FindHit | null>('windowed_find', {
            sessionId,
            query,
            caseSensitive: findCase,
            line: from.line,
            col: from.col,
            backward,
          }),
        );
      } catch {
        statusNote = t('large.search.failed');
        return;
      }
      if (seq !== editSeq) {
        continue;
      }
      if (hit === null) {
        statusNote = t('large.search.results', { count: 0 });
        return;
      }
      if (!(await settled())) {
        return;
      }
      statusNote = '';
      await showHit(hit, { kind: 'find', backward }, fromList);
      return;
    }
  }
  // Replace the hit the selection covers, then go on to the next one. Acts on
  // the global selection: when that is outside the window the window is brought
  // to it first, and what is selected must still match the query. If it does
  // not, Replace acts as Find Next.
  async function replaceOne(fromList = false): Promise<void> {
    if (frozen) {
      return;
    }
    const query = findQuery;
    if (query === '') {
      openFind();
      return;
    }
    if (keepRequest({ kind: 'replace' }, fromList)) {
      return;
    }
    if (!(await settled()) || keepRequest({ kind: 'replace' }, fromList)) {
      return;
    }
    let v = view;
    if (v === undefined) {
      return;
    }
    // A selection outside the window, or one with an end in a part not loaded
    // that no read was focused on, is first brought in by a read focused on it.
    let route = replaceRoute(globalSel, windowFor(v.state), false);
    if (route === 'reveal') {
      await loadWindow(
        windowStartFor(globalSel, totalLines) + MARGIN_LINES,
        'reveal',
      );
      if (!(await settled())) {
        return;
      }
      v = view;
      if (v === undefined) {
        return;
      }
      route = replaceRoute(globalSel, windowFor(v.state), true);
    }
    const main =
      route === 'here' ? replaceTarget(v.state, query, findCase) : null;
    if (main === null) {
      void findStep(false, fromList);
      return;
    }
    // The normal edit path: a user-annotated transaction, which the
    // outside-window filter lets through because the selection is inside the
    // window now, and which reaches the core like typing and undoes like it.
    // A transaction a filter refuses leaves the flag as it was.
    const docBefore = v.state.doc;
    const flagBefore = forceNewGroup;
    forceNewGroup = true;
    v.dispatch({
      changes: { from: main.from, to: main.to, insert: replaceText },
      selection: { anchor: main.from + replaceText.length },
      userEvent: 'replace',
    });
    if (v.state.doc === docBefore) {
      forceNewGroup = flagBefore;
    }
    void findStep(false, fromList);
  }
  // Replace every hit in the core as one undoable step. The editor is
  // read-only from here until the window has been read again, and nothing typed
  // meanwhile is queued.
  async function replaceAll(): Promise<void> {
    if (frozen) {
      return;
    }
    const owner = sessionId;
    const query = findQuery;
    if (query === '') {
      openFind();
      return;
    }
    const release = await settledHold();
    if (release === null) {
      return;
    }
    try {
      const res = await behindApplies(() => {
        // A selection no window mirrors follows the replace in the core.
        const track = trackOf(globalSel, mainHoles());
        return runop(
          owner,
          () =>
            invoke<ReplaceAllResult>('windowed_replace_all', {
              sessionId: owner,
              query,
              caseSensitive: findCase,
              replacement: replaceText,
              insertSep,
              ...(track !== undefined ? { track } : {}),
            }),
          (r) => r.count > 0,
        );
      });
      if (gone) {
        releaseToken(res.token);
        return;
      }
      totalLines = res.total_lines;
      totalBytes = res.total_bytes;
      // The window does not show the replaced content until it is read again.
      if (res.token !== null) {
        logChange({ token: res.token }, false);
      }
      cancelSearch();
      results = [];
      cursor = -1;
      searching = false;
      searchFinished = false;
      statusNote = formatReplaced(t('cm.replacedMany'), res.count);
      if (res.count > 0) {
        editSeq += 1;
        if (res.tracked !== undefined) {
          setGlobalSel(
            { anchor: res.tracked[0], head: res.tracked[1] },
            'replaceAll',
          );
        }
        await reloadWindow();
      }
    } catch (e) {
      if (!gone) {
        lock(t('editor.locked.write', { detail: String(e) }));
      }
    } finally {
      release();
    }
  }

  async function jumpToResult(index: number, fromList = false): Promise<void> {
    const r = results[index];
    if (r === undefined || keepRequest({ kind: 'result', index }, fromList)) {
      return;
    }
    cursor = index;
    if (!(await settled())) {
      return;
    }
    const start = { line: r.line - 1, col: r.col };
    await showHit(
      { start, end: endOfMatch(start, resultQuery) },
      { kind: 'result', index },
      fromList,
    );
  }

  function stepResult(delta: number): void {
    const next = moveResultCursor(cursor, results.length, delta);
    if (next >= 0) {
      void jumpToResult(next);
    }
  }
  // Enter in the query field looks up the list when the query changed, and goes
  // to the next hit; Shift+Enter goes to the previous one.
  function searchOrNext(backward: boolean): void {
    if (
      findQuery !== resultQuery ||
      findCase !== resultCase ||
      (!searching && !searchFinished)
    ) {
      runSearch();
    }
    void findStep(backward);
  }

  function onSearchKeydown(e: KeyboardEvent): void {
    if (e.key === 'Escape') {
      e.preventDefault();
      closePanel();
    } else if (e.key === 'ArrowDown') {
      e.preventDefault();
      stepResult(1);
    } else if (e.key === 'ArrowUp') {
      e.preventDefault();
      stepResult(-1);
    } else if (e.key === 'Enter') {
      e.preventDefault();
      if (panels?.isReplaceFocused() === true) {
        void replaceOne();
      } else if (panels?.isQueryFocused() === true) {
        searchOrNext(e.shiftKey);
      } else {
        stepResult(1);
      }
    }
  }

  function openGoto(): void {
    resetResults();
    panel = 'goto';
    gotoValue = '';
    requestAnimationFrame(() => panels?.focusGoto());
  }

  function closePanel(): void {
    if (panel === 'none') {
      return;
    }
    if (panel === 'search') {
      resetResults();
      clearTimeout(refreshTimer);
      statusNote = '';
    }
    panel = 'none';
    view?.focus();
  }

  async function submitGoto(): Promise<void> {
    const target = parseGotoRange(gotoValue, totalLines);
    closePanel();
    if (target !== null) {
      await startGoto(target);
    }
  }
  // Go to what the goto box asked for, once the editor is settled; kept for the
  // end of a composition when one is open.
  async function startGoto(
    target: GotoTarget,
    fromList = false,
  ): Promise<void> {
    if (keepRequest({ kind: 'panel', target }, fromList)) {
      return;
    }
    if (
      !(await settled()) ||
      keepRequest({ kind: 'panel', target }, fromList)
    ) {
      return;
    }
    if (target.kind === 'line') {
      setGlobalSel(gotoSelection(target.line), 'gotoPanelA');
      await loadWindow(target.line, 'reveal');
    } else {
      // A range is selected only as far as one window holds.
      setGlobalSel(
        gotoRangeSelection(target.range.start, target.range.end),
        'gotoPanelB',
      );
      await loadWindow(target.range.start, 'reveal');
    }
  }

  function onGotoKeydown(e: KeyboardEvent): void {
    if (e.key === 'Escape') {
      e.preventDefault();
      closePanel();
    } else if (e.key === 'Enter') {
      e.preventDefault();
      void submitGoto();
    }
  }
  // Esc closes whichever box is open, from the editor too.
  function closeBox(): boolean {
    if (panel === 'none') {
      return false;
    }
    closePanel();
    return true;
  }

  onMount(() => {
    devTrace('onMount start');
    let disposed = false;
    // The reservations of the copies and cuts in the queue are renewed by the
    // window's timer for as long as this editor holds them.
    const forgetTokens = liveTokens.add('reservation', () =>
      replayQueue.liveTokens(),
    );
    const caret = initialCaret;
    void (async (): Promise<void> => {
      let target = 0;
      let res: WindowRead;
      let mountReadFor: LineSelection | null = null;
      try {
        // A replace all (or its undo) may still be running from before this
        // editor mounted: the first read waits for it, so it never shows
        // content that is about to change.
        res = await gate.whenIdle(() => {
          totalLines = initialTotalLines;
          target = Math.min(
            Math.max(0, initialTopLine),
            Math.max(0, totalLines - 1),
          );
          const w = nextWindow(target, totalLines, WINDOW_LINES, MARGIN_LINES);
          // Focused on the restored caret when the read holds its line, else
          // on the start of the target line.
          const req = readRequest({
            mode: 'mount',
            range: w,
            screen: null,
            keepAllowed: false,
            cuts: [],
            target,
            caret:
              caret === undefined
                ? undefined
                : { line: caret.line - 1, col: Math.max(0, caret.col - 1) },
          });
          mountReadFor = req.readFor;
          return invoke<WindowRead>('windowed_read', {
            sessionId,
            startLine: w.startLine,
            endLine: w.endLine,
            ...req.args,
          });
        });
      } catch (e) {
        onerror(t('editor.locked.read', { detail: String(e) }));
        return;
      }
      if (disposed) {
        return;
      }
      windowStartLine = res.start_line;
      windowStartOffset = res.start_offset;
      windowEndOffset = res.end_offset;
      windowEndsFile = res.end_offset === res.total_bytes;
      windowPrevLoneCr = res.prev_lone_cr;
      windowNextIsLf = res.next_is_lf;
      breaks = scanBreaks(res.text);
      // The tab's line ending is read from the first window when it has none
      // yet, before the editor accepts any input.
      insertSep =
        insertLineEnding ?? ondetectending(detectBreakStyle(res.text));
      totalLines = res.total_lines;
      totalBytes = res.total_bytes;
      const mountDoc = docOf(res.text);
      const v = new EditorView({
        parent: container,
        state: buildState(
          mountDoc,
          holeSetOf(mountDoc, res.holes, markerLabel),
          mountReadFor,
        ),
      });
      view = v;
      windowEndLine = windowStartLine + v.state.doc.lines;
      lastLive = liveSelection(v.state);
      setGlobalSel(toGlobalSelection(lastLive, windowStartLine), 'mount');
      // Continue from the line the user was viewing: place the caret there and
      // scroll it to the top so the unlock feels like the same view kept its place.
      if (target > windowStartLine || caret !== undefined) {
        const localNo = clamp(
          target - windowStartLine + 1,
          1,
          v.state.doc.lines,
        );
        const cLine = v.state.doc.line(localNo);
        let anchor = cLine.from;
        // A remount puts the caret back where it was when that line is in the
        // window; the scroll below still decides what is on screen.
        if (
          caret !== undefined &&
          caret.line > windowStartLine &&
          caret.line <= windowEndLine
        ) {
          anchor = docPos(v.state, {
            line: caret.line - 1 - windowStartLine,
            col: Math.max(0, caret.col - 1),
          });
        }
        v.dispatch({ selection: { anchor } });
        requestAnimationFrame(() => scrollLineToTop(target));
      }
      // The budget check runs once the first frames have been drawn, whether or
      // not a scroll was asked for above.
      const mountEpoch = budgetInstalled();
      requestAnimationFrame(() => budgetFrame(mountEpoch));
      v.scrollDOM.addEventListener('scroll', onScroll);
      v.scrollDOM.addEventListener('wheel', onAnchorWheel, { passive: true });
      v.scrollDOM.addEventListener('touchmove', onAnchorTouch, {
        passive: true,
      });
      v.scrollDOM.addEventListener('pointerdown', onAnchorPointerDown);
      window.addEventListener('pointerup', onHeldPointerEnd, true);
      window.addEventListener('pointercancel', onHeldPointerEnd, true);
      v.dom.addEventListener('keydown', onViewKeydown);
      v.dom.addEventListener('focusout', onViewFocusOut);
      document.addEventListener('keydown', onDocKeydown, true);
      document.addEventListener(
        'compositionstart',
        onDocCompositionStart,
        true,
      );
      document.addEventListener('compositionend', onDocCompositionEnd);
      document.addEventListener('paste', onDocPaste, true);
      document.addEventListener('cut', onDocCopyCut, true);
      document.addEventListener('copy', onDocCopyCut, true);
      window.addEventListener('focus', refreshAltGr);
      refreshAltGr();
      reportSelection();
      // Claim keyboard focus on load so an unlocked/restored windowed tab types
      // without a click.
      focusEditorIfIdle(v, modalOpen);
      if (import.meta.env.DEV) {
        void import('../dev/editorRegistry').then((m) => m.setActiveView(v));
      }
      devTrace('onMount end');
    })();
    void listenForResults(() => disposed);
    return () => {
      disposed = true;
      gone = true;
      budgetState = budgetPhase(budgetState, 'gone');
      clearTimeout(budgetTimer);
      keptTimer.cancel();
      keptList = [];
      forgetTokens();
      releaseSettleWaiters();
      selectAllGate.cancel();
      cancelSearch();
      clearTimeout(refreshTimer);
      unlistenHit?.();
      unlistenDone?.();
      window.removeEventListener('focus', refreshAltGr);
      if (selRaf !== 0) {
        cancelAnimationFrame(selRaf);
      }
      if (topRaf !== 0) {
        cancelAnimationFrame(topRaf);
      }
      view?.scrollDOM.removeEventListener('scroll', onScroll);
      view?.scrollDOM.removeEventListener('wheel', onAnchorWheel);
      view?.scrollDOM.removeEventListener('touchmove', onAnchorTouch);
      view?.scrollDOM.removeEventListener('pointerdown', onAnchorPointerDown);
      window.removeEventListener('pointerup', onHeldPointerEnd, true);
      window.removeEventListener('pointercancel', onHeldPointerEnd, true);
      clearTimeout(heldTimer);
      scrollbarHeld = false;
      view?.dom.removeEventListener('keydown', onViewKeydown);
      view?.dom.removeEventListener('focusout', onViewFocusOut);
      document.removeEventListener('keydown', onDocKeydown, true);
      document.removeEventListener(
        'compositionstart',
        onDocCompositionStart,
        true,
      );
      document.removeEventListener('compositionend', onDocCompositionEnd);
      capture = null;
      captureStart = null;
      document.removeEventListener('paste', onDocPaste, true);
      document.removeEventListener('cut', onDocCopyCut, true);
      document.removeEventListener('copy', onDocCopyCut, true);
      dropReplay();
      // Whatever tokens the log still holds go back to the core.
      for (const change of changeLog) {
        if ('token' in change) {
          releaseToken(change.token);
        }
      }
      changeLog = [];
      unshownFrom = null;
      wakeShadow();
      notifyFlushWaiters();
      if (import.meta.env.DEV) {
        void import('../dev/editorRegistry').then((m) => m.setActiveView(null));
      }
      if (view !== undefined) {
        settleDeferredMove(view);
        view.destroy();
      }
      view = undefined;
    };
  });
  // A tab frozen for a move to another window takes no input, and takes it
  // again when it comes back.
  $effect(() => {
    void frozen;
    untrack(syncReadOnly);
  });
  // Live theme toggle.
  $effect(() => {
    const isDark = dark;
    if (view !== undefined) {
      view.dispatch({
        effects: themeCompartment.reconfigure(varEditorTheme(isDark)),
      });
    }
  });
  // Live word-wrap toggle.
  $effect(() => {
    const wrap = wordWrap;
    if (!wrap) {
      disarmAnchor('wrapOff');
    }
    if (view !== undefined) {
      view.dispatch({
        effects: wrapCompartment.reconfigure(
          wrap ? EditorView.lineWrapping : [],
        ),
      });
    }
  });
  // Live line-numbers (gutter) toggle.
  $effect(() => {
    const on = showLineNumbers;
    if (view !== undefined) {
      view.dispatch({
        effects: gutterCompartment.reconfigure(gutterExtension(on)),
      });
    }
  });
  // Rebind the customizable commands when the effective shortcuts change.
  $effect(() => {
    const accels = shortcutsState.accelerators;
    const os = platform.os;
    // Parked keys come back from the current shortcuts when the swap ends.
    if (view !== undefined && !keysParked) {
      view.dispatch({
        effects: keymapCompartment.reconfigure(
          keymapExtension('windowed', os, (id) => accels[id] ?? null),
        ),
      });
    }
  });
  // DEV/E2E surface. Every window swap appends one entry, so a caret that ends
  // up somewhere the caller did not ask for can be traced to the swap that put
  // it there. Read with `__auto.windowedTrace()`; a CI failure is the only
  // place the interleaving has ever shown up.
  const trace: unknown[] = [];
  function traceSwap(entry: Record<string, unknown>): void {
    if (import.meta.env.DEV) {
      trace.push(entry);
    }
  }
  // DEV/E2E surface, driven by DocumentApp's hooks.
  export function windowedTrace(): unknown[] {
    return trace;
  }
  // DEV/automation: the character at global (line, col) as the window has it,
  // where it is drawn and the visible text area.
  export function charAt(line: number, col: number): WindowedCharProbe | null {
    if (!import.meta.env.DEV || view === undefined) {
      return null;
    }
    const scroller = view.scrollDOM;
    const rect = scroller.getBoundingClientRect();
    const gutters = scroller
      .querySelector('.cm-gutters')
      ?.getBoundingClientRect();
    const left = rect.left + scroller.clientLeft;
    const top = rect.top + scroller.clientTop;
    const area = {
      left: gutters === undefined ? left : Math.max(left, gutters.right),
      right: left + scroller.clientWidth,
      top,
      bottom: top + scroller.clientHeight,
    };
    const pos = viewPos(view.state, windowStartLine, windowEndsFile, {
      line,
      col,
    });
    if (pos === null) {
      return { char: null, box: null, area };
    }
    let hole = false;
    holesOf(view.state).between(pos, pos + 1, (from) => {
      if (from === pos) {
        hole = true;
      }
    });
    const drawn = view.coordsForChar(pos);
    return {
      char: hole ? PLACEHOLDER : view.state.doc.sliceString(pos, pos + 1),
      box:
        drawn === null
          ? null
          : {
              left: drawn.left,
              right: drawn.right,
              top: drawn.top,
              bottom: drawn.bottom,
            },
      area,
    };
  }
  // DEV/automation: takes or releases one input hold, as a work that parks the
  // editor does.
  let inputHold: (() => void) | null = null;
  export function holdInput(on: boolean): void {
    if (!import.meta.env.DEV) {
      return;
    }
    if (on) {
      inputHold ??= hold(true);
    } else if (inputHold !== null) {
      inputHold();
      inputHold = null;
    }
  }

  export function info(): {
    windowStartLine: number;
    totalLines: number;
    totalBytes: number;
  } {
    return { windowStartLine, totalLines, totalBytes };
  }
  // Menu surface: Find, Find and Replace, Find Next, Find Previous, Go to Line.
  export function openFind(): void {
    panel = 'search';
    requestAnimationFrame(() => panels?.focusQuery());
  }
  export function openFindReplace(): void {
    panel = 'search';
    requestAnimationFrame(() => panels?.focusReplace());
  }
  export function findNext(): void {
    void findStep(false);
  }
  export function findPrevious(): void {
    void findStep(true);
  }
  export function openGotoBox(): void {
    openGoto();
  }
  // Whether the find bar or the goto box is open.
  export function panelOpen(): boolean {
    return panel !== 'none';
  }
  export function closeFindPanel(): void {
    closePanel();
  }

  export function goto(line: number): void {
    const target = clamp(Math.round(line) - 1, 0, Math.max(0, totalLines - 1));
    if (!keepRequest({ kind: 'goto', line: target })) {
      void loadWindow(target, 'goto');
    }
  }

  export function undo(): void {
    runUndo('undo');
  }

  export function redo(): void {
    runUndo('redo');
  }
  // Edit > Select All (the macOS item is custom): the on-screen span, or the
  // whole file under the "file" setting, same as Mod-a.
  export function selectAllVisible(): void {
    if (view !== undefined) {
      selectVisible(view, 'menu');
    }
  }
  // DEV/automation: the global selection, the end of the file, the length of
  // the replay queue and whether the swap now running leaves the editor open to
  // input.
  export function swapKeepsInputNow(): boolean {
    return swapKeepsInput();
  }
  export function globalSelection(): LineSelection {
    return globalSel;
  }
  export function endPos(): Promise<LinePos> {
    return invoke<LinePos>('windowed_end_pos', { sessionId });
  }
  export function replayLength(): number {
    return replayQueue.length;
  }
  // DEV/automation: every input `captureStartAllowed` reads.
  export function imeState(): {
    capturing: boolean;
    locked: boolean;
    outside: boolean | null;
    selectAllPending: boolean;
    swapping: boolean;
    replaySwapActive: boolean;
    draining: boolean;
    holds: number;
    wanted: boolean;
    replayLength: number;
  } {
    return {
      capturing: capture !== null,
      locked,
      outside: view === undefined ? null : inputOutside(view.state),
      selectAllPending: selectAllGate.pending(),
      swapping,
      replaySwapActive,
      draining,
      holds,
      wanted: replayWanted(),
      replayLength: replayQueue.length,
    };
  }
  // DEV/automation: the global selection and what the editor is doing with it.
  export function globalInfo(): {
    globalSel: LineSelection;
    windowStartLine: number;
    swapping: boolean;
    settled: boolean;
    keepsInput: boolean;
    ownGlobalOp: boolean;
    windowInstalls: number;
    applies: number;
    globalOps: number;
    bracketCalls: number;
  } {
    return {
      globalSel,
      windowStartLine,
      swapping,
      settled: isSettled() && replayQueue.length === 0,
      keepsInput: swapKeepsInput(),
      ownGlobalOp,
      windowInstalls,
      applies: applyCalls,
      globalOps: globalCalls,
      bracketCalls,
    };
  }
  // DEV/automation: resolves true when nothing is running, armed or held and
  // nothing started during the last two frames. It changes no state.
  export async function idle(): Promise<boolean> {
    const quiet = await quietAfterFrames({
      frame: (cb) => requestAnimationFrame(() => cb()),
      task: (cb, ms) => void setTimeout(cb, ms),
      activity: () => activity,
      capMs: IDLE_FRAME_CAP_MS,
    });
    return editorIdle({
      settled: isSettled() && replayQueue.length === 0,
      swapInFlight,
      pendingApplies,
      budgetTimerArmed: budgetTimer !== undefined,
      lateOpen: Date.now() < lateUntil,
      keptArmed: keptTimer.armed(),
      shadowActive: shadow !== null,
      globalOpRunning: ownGlobalOp,
      draining,
      holds,
      quiet,
    });
  }
  // DEV/automation: what the view has drawn, and how far it is scrolled.
  export function viewGeometry(): {
    viewport: { from: number; to: number };
    lines: number;
    scrollTop: number;
    clientHeight: number;
    scrollHeight: number;
    visible: { from: number; to: number } | null;
  } | null {
    if (view === undefined) {
      return null;
    }
    const el = view.scrollDOM;
    return {
      viewport: { from: view.viewport.from, to: view.viewport.to },
      lines: view.state.doc.lines,
      scrollTop: el.scrollTop,
      clientHeight: el.clientHeight,
      scrollHeight: el.scrollHeight,
      visible: visibleSpan(view),
    };
  }
  // DEV/automation: a click at global byte `offset`, which lies in the loaded
  // window, made the way the pointer makes it; with `anchorOffset`, a drag from
  // there. False when either does not lie in the window.
  export function pointerSelect(
    offset: number,
    anchorOffset?: number,
  ): boolean {
    if (view === undefined) {
      return false;
    }
    const docText = view.state.doc.toString();
    const holes = holeSpans(view.state);
    const toChar = (global: number): number | null => {
      if (global < windowStartOffset || global > windowEndOffset) {
        return null;
      }
      return byteToChar(docText, breaks, global - windowStartOffset, holes);
    };
    const head = toChar(offset);
    const anchor = anchorOffset === undefined ? head : toChar(anchorOffset);
    if (head === null || anchor === null) {
      return false;
    }
    view.dispatch({ selection: { anchor, head }, userEvent: 'select.pointer' });
    return true;
  }
  // DEV/automation: a click on the `index`th marker of global line `line`, as
  // the marker's mousedown handles it. The marker need not be drawn: a long
  // line without wrapping draws only its part near the view. False when the
  // line has no such marker.
  export function markerClick(line: number, index: number): boolean {
    const local = line - windowStartLine;
    if (view === undefined || local < 0 || local >= view.state.doc.lines) {
      return false;
    }
    const hole = placedHoles(view.state).filter((h) => h.line === local)[index];
    if (hole === undefined) {
      return false;
    }
    onMarkerClick(view, hole.from);
    return true;
  }
  // Called by the host before a tab switch: ends an IME composition and
  // resolves once its text has been read into the document and applied.
  export function endComposition(): Promise<void> {
    // The text of a composition that ended outside the window reaches the
    // core only once its swap back to the caret has replayed it.
    return settleThenDrain(
      () =>
        view === undefined ? Promise.resolve() : settleViewComposition(view),
      async () => {
        // The requests kept for the composition's end run now, so the host
        // switches tabs only after a kept Replace has been applied.
        releaseGen = compositionGen;
        resumeReplay();
        await runKept(true);
        await settled();
        await applyChain;
      },
    );
  }
  // Whether an IME composition is running in this editor.
  export function isComposing(): boolean {
    return view?.compositionStarted ?? false;
  }
  // Resolves once every edit typed so far has been applied; leaves any
  // composition alone.
  export function applied(): Promise<void> {
    return applyChain;
  }
  // Whether input has not reached the core yet or might not have: a
  // composition is open, input is queued, the shadow runs or an apply is in
  // flight. Closing now could lose it.
  export function pendingInput(): boolean {
    return (
      capture !== null ||
      view?.composing === true ||
      replayPending ||
      shadow !== null ||
      pendingApplies > 0
    );
  }
  // Resolves once everything queued before the open composition (all of it,
  // with none open) is in the core, leaving the composition open. Starts the
  // swap back to the caret when input is queued and nothing runs; with a
  // composition captured its shadow is what runs the queue. What is
  // queued behind the composition's slot follows its commit.
  export async function flushed(): Promise<void> {
    for (;;) {
      if (gone || locked || view === undefined) {
        return;
      }
      await applyChain;
      const head = replayQueue.head;
      const through = head === undefined || head.kind === 'slot';
      if (
        through &&
        !draining &&
        shadow?.busy !== true &&
        pendingApplies === 0 &&
        !ownGlobalOp
      ) {
        return;
      }
      if (
        !through &&
        !swapping &&
        !draining &&
        shadow === null &&
        holds === 0
      ) {
        if (replayTimer !== undefined) {
          clearTimeout(replayTimer);
          replayTimer = undefined;
          startReplaySwap();
        } else if (capture !== null) {
          startReplaySwap();
        } else {
          resumeReplay();
        }
      }
      await new Promise<void>((resolve) => {
        flushWaiters.push(resolve);
      });
    }
  }
  // Called by the host when the window regains focus, so a windowed tab types
  // without a click. Idle-gated like every other handoff.
  export function focus(): void {
    focusEditorIfIdle(view, modalOpen);
  }
</script>

<div
  class="windowed-wrap"
  style="--doc-font-size: {fontSize}px; --doc-font-family: {cssFontFamily(
    fontFamily,
  )}"
>
  <div class="editor" bind:this={container}></div>
  <FindPanels
    bind:this={panels}
    {panel}
    bind:gotoValue
    ongotokeydown={onGotoKeydown}
    bind:query={findQuery}
    bind:caseSensitive={findCase}
    bind:replacement={replaceText}
    showReplace
    status={searchStatus}
    {results}
    {cursor}
    {resultQuery}
    {resultCase}
    onsearch={() => searchOrNext(false)}
    onjump={(i) => void jumpToResult(i)}
    onclose={closePanel}
    onsearchkeydown={onSearchKeydown}
    onreplace={() => void replaceOne()}
    onreplaceall={() => void replaceAll()}
    onsearchresize={onSearchResize}
  />
</div>

<style>
  .windowed-wrap {
    position: relative;
    height: 100%;
  }
  .editor {
    height: 100%;
    overflow: hidden;
  }
  .editor :global(.cm-editor) {
    height: 100%;
    font-size: var(--doc-font-size);
  }
  .editor :global(.cm-scroller) {
    overflow: auto;
    font-family: var(--doc-font-family);
  }
</style>
