<script lang="ts">
  // Copyright © 2026 - 2027 Lonshaus
  // SPDX-License-Identifier: GPL-3.0-only

  import { onMount, tick, untrack } from 'svelte';
  import { SvelteMap } from 'svelte/reactivity';
  import { invoke } from '@tauri-apps/api/core';
  import { getCurrentWindow } from '@tauri-apps/api/window';
  import { listen } from '@tauri-apps/api/event';
  import { open } from '@tauri-apps/plugin-dialog';
  import DocumentEditor from './lib/editor/DocumentEditor.svelte';
  import TableView from './lib/table/TableView.svelte';
  import JsonView from './lib/preview/JsonView.svelte';
  import XmlView from './lib/preview/XmlView.svelte';
  import MarkdownView from './lib/preview/markdown/MarkdownView.svelte';
  import type { ViewMode } from './lib/util/viewModes';
  import type { DsvChange } from './lib/util/csv';
  import {
    defaultViewModeFor,
    modeBlockedBy,
    viewModesFor,
  } from './lib/util/viewModes';
  import LargeFileView from './lib/large/LargeFileView.svelte';
  import type { LargeStatus } from './lib/large/LargeFileView.svelte';
  import RangeEditBox from './lib/large/RangeEditBox.svelte';
  import WindowedEditor from './lib/windowed/WindowedEditor.svelte';
  import StatusBar from './lib/StatusBar.svelte';
  import ConfirmModal from './lib/ConfirmModal.svelte';
  import {
    settingsState,
    type LargeOpenMode,
    type LargeSelectAll,
    type OpenTarget,
  } from './lib/state/settings.svelte';
  import { loadChrome, revealWhenThemed } from './lib/util/reveal';
  import { onFileDragOver, onFileDrop } from './lib/util/fileDrop';
  import { applyTheme, applyChrome } from './lib/theme/applyTheme';
  import { themeRegistry } from './lib/theme/themeRegistry.svelte';
  import { localeRegistry } from './lib/i18n/localeRegistry.svelte';
  import {
    isWorkerHighlightActive,
    isWorkerHighlightEnabled,
  } from './lib/highlight/workerHighlight.svelte';
  import {
    availableLanguageNames,
    effectiveLanguage,
  } from './lib/editor/language';
  import { editionState, isLite } from './lib/state/edition.svelte';
  import { editionUi } from './lib/util/editionUi';
  import { resolveLanguageId } from './lib/highlight/languages';
  import {
    drainQueued,
    OpenChain,
    parseInitialTab,
    pickedWindowEmpty,
    routedOpenLeftEmpty,
    shouldCollapseEmptyWindow,
  } from './lib/util/openDocuments';
  import { ENCODINGS } from './lib/util/text';
  import {
    splitMenuAction,
    languageArg,
    readOnlyTableShown,
    tabReportEntry,
    isEditAction,
    editActionSurface,
    isNativeUndoField,
    nativeFieldHistory,
    nativeSelectAll,
  } from './lib/util/menuBar';
  import { overlayKeyAction, strayHistoryKey } from './lib/util/overlayKeys';
  import {
    editorCopy,
    editorCut,
    editorPaste,
  } from './lib/util/editorClipboard';
  import {
    parseDsv,
    serializeDsv,
    dsvDelimiterFor,
    setCell,
    insertRow,
    deleteRow,
    insertCol,
    deleteCol,
    widestRow,
  } from './lib/util/csv';
  import { debounce } from './lib/util/debounce';
  import { rememberStep, type DocumentSize } from './lib/util/documentSize';
  import {
    documentWindow,
    LARGE_EDIT_MAX,
    RANGE_SPLICED_EVENT,
    type ClaimedHandoff,
    type DocTab,
  } from './lib/state/documentWindow.svelte';
  import { CloseGate } from './lib/state/closeGate.svelte';
  import { MissingFiles } from './lib/state/missingFiles.svelte';
  import { READ_ONLY_DESTINATION } from './lib/util/protocol';
  import { fileName } from './lib/util/filePath';
  import { reboundProject } from './lib/util/projectRoots';
  import { formatFileSize } from './lib/util/format';
  import { textFromString } from './lib/util/text';
  import { focusEditorIfIdle } from './lib/util/editorFocus';
  import { focusTopmostModal, isModalOpen } from './lib/ConfirmModal.svelte';
  import type { WindowedCharProbe, WindowedViewGeometry } from './lib/dev/auto';
  import { t } from './lib/i18n';
  import { isOrdinaryTab } from './lib/state/heldTab';
  import { remountTopLine } from './lib/util/largeIndex';
  import { platform } from './lib/state/platform.svelte';
  import { installPasteWindow } from './lib/util/pasteEnv';
  import ConvertDialogs from './lib/ConvertDialogs.svelte';
  import { convertController } from './lib/state/convertController.svelte';
  import { pasteLocks } from './lib/util/pasteLock';
  import { shortcutsState } from './lib/state/shortcuts.svelte';
  import { matchWindowShortcut } from './lib/util/windowShortcut';
  import {
    IDLE,
    GHOST_CLASS,
    TAB_SELECTOR,
    canTearOff,
    dragStep,
    dropSlot,
    ghostLeft,
    hoverAccepted,
    hoverAck,
    hoverCall,
    hoverGap,
    hoverShift,
    isFollowing,
    slideOffset,
    tearOffStart,
    translateXOf,
    type CancelReason,
    type DragInput,
    type DragOutcome,
    type DragState,
    type TabBarGeometry,
    type TearOffInput,
  } from './lib/util/tabDrag';
  import {
    dragModalOpen,
    keepsBoxFocus,
    tabBarAllowed,
  } from './lib/util/rangeBoxTabBar';
  import { closeDocumentWindow } from './lib/state/windowClose';
  import { IncomingTransfers } from './lib/state/incomingTransfer.svelte';
  import { tearOffCloseCalledOff } from './lib/util/tearOff';
  import { menuActionAllowed } from './lib/util/menuActionGate';
  import {
    composingGotoSurface,
    gotoLineSurface,
  } from './lib/util/gotoLineSurface';
  import {
    HOVER_EVENT,
    QUEUED_TRANSFER,
    TEAROFF_EVENT,
    TRANSFER_EVENT,
    type HoverPayload,
    type SendPayload,
    type StartResult,
    type TearOffEndPayload,
    type TearOffTarget,
    type TransferEventPayload,
    type QueuedItem,
    type WindowReady,
  } from './lib/util/tabTransferWire';
  import type { PasteLock } from './lib/util/pasteLock';
  import type { ScrollRecord } from './lib/editor/editorSeed';
  import type { EditorState } from '@codemirror/state';
  import { settleViewComposition } from './lib/editor/composition';
  import { isSaveKey } from './lib/editor/imeShortcuts';
  import { dropFocusWhenInert } from './lib/util/inertFocus.svelte';
  import type { EditorView } from '@codemirror/view';
  import { undo, redo, selectAll } from '@codemirror/commands';
  import {
    openSearchPanel,
    closeSearchPanel,
    findNext,
    findPrevious,
    gotoLine,
    searchPanelOpen,
  } from '@codemirror/search';
  import {
    getSearchInSelection,
    setSearchInSelection,
  } from './lib/editor/searchPanel';

  const win = getCurrentWindow();
  const params = new URLSearchParams(window.location.search);
  const group = params.get('group') ?? crypto.randomUUID();
  const initialPath = params.get('path');
  const initialProject = params.get('project');
  // Stored `tab_index` to activate on restore (workspace click on a group whose
  // window was closed). Absent means the group's first tab.
  const initialTab = parseInitialTab(params.get('tab'));
  // A window made by New Window starts with one blank tab.
  const startBlank = params.get('blank') === '1';
  // A window made for a tab dropped outside every window: it shows itself once
  // the tab is in it, and closes if it never gets it.
  const receive = params.get('receive') === '1';
  // A window made for a tab torn off its bar: on screen under the pointer from
  // the start, and shown by the core once the drag is over.
  const tearOff = params.get('tearoff') === '1';
  // The gate before a quit, a window close or a tab close that would lose what no
  // snapshot can carry; see CloseGate. Its host callbacks are function
  // declarations below, so they are ready by the time a handshake runs.
  const gate: CloseGate = new CloseGate(documentWindow, {
    label: win.label,
    finishWindowClose: () => finishWindowClose(),
    finishTabClose: (tab, keepWindow) => finishTabClose(tab, keepWindow),
    // The window may be invisible, hidden by a tab that follows the pointer: it is
    // shown before it is asked to take focus, key window or not.
    focusWindow: async () => {
      await invoke('tab_window_restore').catch((error: unknown) => {
        console.error('tab_window_restore failed', error);
      });
      await win.setFocus();
    },
    promptBlocked: () => missing.current() !== null,
    promptRefused: () => missing.otherDialogUp(),
  });
  // A tear-off whose close or quit was called off is still waiting in its role:
  // the core shows it.
  gate.onCallOff = () => {
    // Any window a follow made invisible is shown again, in its role or not.
    invoke('tab_window_restore').catch((error: unknown) => {
      console.error('tab_window_restore failed', error);
    });
    tearOffCloseCalledOff(documentWindow.tearOffRole, () => {
      invoke('tab_tearoff_close_vetoed').catch((error: unknown) => {
        console.error('tab_tearoff_close_vetoed failed', error);
      });
    });
  };
  // The tabs whose file is gone, and the close confirmation they share a rule
  // with; see MissingFiles.
  const missing: MissingFiles = new MissingFiles(documentWindow, gate, {
    finishTabClose: (tab, keepWindow) => finishTabClose(tab, keepWindow),
    closeEmptyWindow: () => closeThisWindow(),
    dialogOpen: () => dialogOpen,
  });
  // The dialog for the first tab whose file is gone, if it is showing.
  const missingItem = $derived(missing.current());
  // Set when a windowed apply/read fails: the editor has locked itself and the
  // message is shown so the divergence is visible rather than silent.
  let windowedError = $state<string | null>(null);
  // True while the active editor tab's document holds a line past the long-line
  // threshold (synchronous highlighting off; worker highlighting takes over).
  // Reported by DocumentEditor; the status bar shows an honest marker off it.
  let longLineActive = $state(false);

  const active = $derived(documentWindow.activeTab);
  const title = $derived(active ? tabName(active.path) : t('doc.untitled'));
  // Only the tabs the ordinary editor shows keep a state in it: a tab that a
  // paste made a large file, and that is discarded back to an ordinary tab,
  // starts from what it is then.
  const openIds = $derived(
    documentWindow.tabs.filter((t) => isOrdinaryTab(t)).map((t) => t.id),
  );
  // Whether the active tab renders through the ordinary editor.
  const activeOrdinary = $derived(
    documentWindow.ready && active !== null && isOrdinaryTab(active),
  );
  let editorSlot = $state<HTMLDivElement | null>(null);
  dropFocusWhenInert(
    () => editorSlot,
    () => !activeOrdinary,
  );
  // The ordinary tab the editor holds: the active tab, or while a windowed or
  // large tab is active, the last active ordinary one (editor hidden).
  const heldTab = $derived(
    documentWindow.ready ? documentWindow.heldTab : null,
  );
  // Honest long-line status for the status bar: shown only for a normal editor
  // tab whose long-line gate is active. `workerColoring` is true when worker
  // highlighting will actually run (the setting is on and a Lezer parser covers
  // the language) and false when it cannot (setting off, or no parser), which
  // the bar renders as "highlighting disabled". Derived purely, so it stays
  // reactive to the setting and the active language.
  const longLineStatus = $derived(
    longLineActive &&
      active !== null &&
      active.large === undefined &&
      active.windowed === undefined
      ? {
          workerColoring:
            !isLite() &&
            settingsState.workerHighlight &&
            active.language !== null &&
            resolveLanguageId(active.language) !== null,
        }
      : null,
  );
  // Report this window's open tabs to the core so the Dock menu can list and
  // mark them and the app menu's Format/File items can track the active tab.
  // Untitled tabs are never persisted, so this live report is the only source
  // that includes them. Fires on tab open/close/switch/rename and whenever the
  // active tab's line ending / encoding / syntax / saved path changes (each read
  // below makes the effect reactive to it).
  $effect(() => {
    if (!documentWindow.ready) {
      return;
    }
    const tabs = documentWindow.tabs.map((tb) =>
      tabReportEntry({
        tabIndex: tb.tabIndex,
        name: tabName(tb.path),
        path: tb.path,
        lineEnding: tb.lineEnding,
        encoding: tb.encoding,
        language: effectiveLanguage(tb.language),
        readOnlyTable: readOnlyTableShown({
          isActive: tb === documentWindow.activeTab,
          ordinary: activeOrdinary,
          showTable,
          tableEditable,
        }),
      }),
    );
    const active = documentWindow.activeTab?.tabIndex ?? null;
    void invoke('report_doc_tabs', { group, active, tabs });
  });
  // Large-file open confirm: the state layer stages the pending open; this
  // window renders the modal and collapses an empty window on cancel.
  const pendingLarge = $derived(documentWindow.pendingLargeOpen);
  // An editable pending file (under the edit cap) offers the Edit button; an
  // oversized one shows only View/Cancel.
  const largeCanEdit = $derived(
    pendingLarge !== null && pendingLarge.size < LARGE_EDIT_MAX,
  );
  // Neutral copy: the confirm no longer predicts a single mode, it just states
  // the size and lets the buttons decide.
  const largeMessage = $derived(
    pendingLarge !== null
      ? t('doc.large.confirm', {
          name: tabName(pendingLarge.path),
          size: formatFileSize(pendingLarge.size),
        })
      : '',
  );
  // The mounted large-file view (only while a large tab is active) and its live
  // status, mirrored into the status bar and the DEV surface.
  let largeRef = $state<{
    scrollToLine: (n: number) => Promise<void>;
    visibleText: () => string;
    largeGotoOpen: () => void;
    largeGotoVisible: () => boolean;
    largeGoto: (line: number) => void;
    largeSearchOpen: () => void;
    largeSearchVisible: () => boolean;
    largeSearch: (query: string, caseSensitive: boolean) => void;
    largeSearchResults: () => { line: number; preview: string }[];
    largeSearchDone: () => boolean;
    largeSearchJump: (index: number) => void;
    largeSearchClose: () => void;
    largeSelectRange: (startLine: number, endLine: number) => void;
    largeGetRange: () => { startLine: number; endLine: number } | null;
    largeRangeEdit: () => void;
    largeRangeSaveAs: (path: string) => Promise<boolean>;
    selectAllVisible: () => void;
    largeWholeFile: () => boolean;
  } | null>(null);
  // The mounted windowed editor (only while a windowed tab is active), exposing
  // its window/goto surface to the DEV automation hooks.
  let windowedRef = $state<{
    info: () => {
      windowStartLine: number;
      totalLines: number;
      totalBytes: number;
    };
    goto: (line: number) => void;
    windowedTrace: () => unknown[];
    charAt: (line: number, col: number) => WindowedCharProbe | null;
    holdInput: (on: boolean) => void;
    undo: () => void;
    redo: () => void;
    selectAllVisible: () => void;
    globalSelection: () => {
      anchor: { line: number; col: number };
      head: { line: number; col: number };
    };
    endPos: () => Promise<{ line: number; col: number }>;
    replayLength: () => number;
    imeState: () => {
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
    };
    globalInfo: () => {
      globalSel: {
        anchor: { line: number; col: number };
        head: { line: number; col: number };
      };
      windowStartLine: number;
      swapping: boolean;
      settled: boolean;
      keepsInput: boolean;
      ownGlobalOp: boolean;
      windowInstalls: number;
      applies: number;
      globalOps: number;
      bracketCalls: number;
    };
    idle: () => Promise<boolean>;
    viewGeometry: () => WindowedViewGeometry | null;
    pointerSelect: (offset: number, anchorOffset?: number) => boolean;
    markerClick: (line: number, index: number) => boolean;
    swapKeepsInputNow: () => boolean;
    focus: () => void;
    endComposition: () => Promise<void>;
    isComposing: () => boolean;
    applied: () => Promise<void>;
    pendingInput: () => boolean;
    flushed: () => Promise<void>;
    openFind: () => void;
    openFindReplace: () => void;
    openGotoBox: () => void;
    findNext: () => void;
    findPrevious: () => void;
    panelOpen: () => boolean;
    closeFindPanel: () => void;
  } | null>(null);
  let largeStatus = $state<LargeStatus>({
    totalLines: null,
    indexedLines: 0,
    firstLine: 1,
    indexing: true,
    readFailed: false,
  });
  const largeBar = $derived(
    active !== null && active.large !== undefined
      ? {
          size: active.large.size,
          totalLines: largeStatus.totalLines,
          indexedLines: largeStatus.indexedLines,
          firstLine: largeStatus.firstLine,
          indexing: largeStatus.indexing,
          readFailed: largeStatus.readFailed,
        }
      : null,
  );
  // Close a window that never showed a document. The core hears of it first: a
  // window opened for the launch's file may be the only one the app has.
  async function collapseWindow(): Promise<void> {
    try {
      await invoke('launch_window_collapsing', { label: win.label });
    } catch (err) {
      console.warn('launch_window_collapsing failed', err);
    }
    await closeThisWindow();
  }
  // Close this window. The transfers it has are settled first, and the close is
  // one: asked for twice it is still one.
  let windowClosing: Promise<void> | null = null;
  function closeThisWindow(): Promise<void> {
    windowClosing ??= closeDocumentWindow(documentWindow, () =>
      win.destroy(),
    ).catch((error: unknown) => {
      windowClosing = null;
      throw error;
    });
    return windowClosing;
  }

  function onLargeCancel(): void {
    documentWindow.cancelLargeOpen();
    // A window opened solely for this file has no other tab; close it rather
    // than leave an empty shell.
    if (documentWindow.isEmpty) {
      void collapseWindow();
    }
  }
  // The open dialog: the staged over-long-line open, and its cancel (mirroring
  // the large-file confirm — a window opened solely for this file collapses).
  const pendingLongLine = $derived(documentWindow.pendingLongLineOpen);

  function onLongLineCancel(): void {
    documentWindow.cancelLongLineOpen();
    if (documentWindow.isEmpty) {
      void collapseWindow();
    }
  }
  // Same collapse as the two confirms above: a window opened solely for a file
  // that could not be read has nothing left to show once the report is closed.
  function onOpenFailedClose(): void {
    documentWindow.dismissOpenFailed();
    if (documentWindow.isEmpty) {
      void collapseWindow();
    }
  }
  // Same collapse: a restored window whose every tab was unreadable has nothing
  // left once the report is closed.
  function onRestoreUnreadableClose(): void {
    documentWindow.dismissRestoreUnreadable();
    if (documentWindow.isEmpty) {
      void closeThisWindow();
    }
  }
  // Unlike the failed-open report above, the tab whose encoding change failed
  // stays open with its previous content — there is nothing to collapse.
  function onEncodingFailedClose(): void {
    documentWindow.dismissEncodingFailed();
  }
  // The pencil after a large-file tab's name: the action that starts editing
  // it. Four states: editable (title Edit, clickable), oversized (disabled,
  // view-only), a lazy restore still in flight (disabled, its own wording —
  // the file may well be under the ceiling), and refused after a failed unlock
  // (disabled, carrying the reason). Returns null for every other tab. A file
  // the filesystem marks read-only gets the padlock before the name and no
  // pencil at all, because nothing in the app can lift that lock.
  function largeLock(tab: DocTab): { disabled: boolean; title: string } | null {
    const l = tab.large;
    if (l === undefined) {
      return null;
    }
    if (l.size >= LARGE_EDIT_MAX) {
      return { disabled: true, title: t('doc.lock.oversized') };
    }
    // The fallback viewer is up while a lazy restore's reopen is still running
    // in the background (see `beginWindowedRestore`'s slow path); disable the
    // lock so a click can't race it with a second windowed_open of the same
    // file. It re-enables once the restore settles one way or the other. The
    // file may be well under the ceiling — the oversized wording would be
    // wrong here, so this state carries its own.
    if (tab.windowedRestore !== undefined) {
      return { disabled: true, title: t('doc.lock.restoring') };
    }
    if (l.unlockRefused !== undefined) {
      return { disabled: true, title: l.unlockRefused };
    }
    return { disabled: false, title: t('doc.lock.edit') };
  }
  // Unlock the active large tab in place, continuing from the line at the top of
  // its viewport. Returns null on success or a short reason on refusal (the tab
  // stays read-only and its lock reflects the reason).
  function unlockActiveLarge(): Promise<string | null> {
    const tab = documentWindow.activeTab;
    if (tab?.large === undefined) {
      return Promise.resolve(null);
    }
    return documentWindow.unlockLargeTab(
      tab,
      Math.max(0, largeStatus.firstLine - 1),
    );
  }
  // Whether the active tab's lock can unlock (DEV surface + status). Mirrors the
  // enabled state of largeLock for the active tab.
  function activeLargeUnlockAvailable(): boolean {
    const tab = documentWindow.activeTab;
    const l = tab?.large;
    return (
      editionUi(isLite()).largeUnlock &&
      l !== undefined &&
      l.size < LARGE_EDIT_MAX &&
      l.unlockRefused === undefined &&
      tab?.windowedRestore === undefined
    );
  }
  // Tab-lock click. A background tab's lock switches to that tab first, then
  // unlocks from its top; the active tab's lock unlocks from the viewed line.
  async function unlockTab(i: number): Promise<void> {
    const tab = documentWindow.tabs[i];
    if (tab?.large === undefined) {
      return;
    }
    if (i !== documentWindow.activeIndex) {
      await documentWindow.switchTo(i);
      // Another switch or a reorder may have won while this one waited.
      if (documentWindow.activeTab !== tab) {
        return;
      }
      await documentWindow.unlockLargeTab(tab, 0);
    } else {
      await unlockActiveLarge();
    }
  }
  // Per-tab view mode, keyed by tab id. Runtime-only (never persisted); the
  // starting mode comes from the file's extension. A SvelteMap keeps it
  // reactive, and `finishTabClose` drops the entry when the tab goes away.
  const viewModes = new SvelteMap<string, ViewMode>();
  // Modes this app can actually render. A mode listed by `viewModesFor` but
  // missing here is filtered out entirely rather than offered as a dead option.
  const IMPLEMENTED_MODES: readonly ViewMode[] = [
    'source',
    'table',
    'json',
    'xml',
    'markdown',
  ];
  // The active tab's delimiter (',' / '\t') or null when it is not tabular.
  const activeDelimiter = $derived(
    active !== null ? dsvDelimiterFor(active.path) : null,
  );
  const isTabular = $derived(activeDelimiter !== null);
  // A windowed tab renders through its own editor, so every view that draws on
  // top of the normal editor — the table included — has nothing to attach to.
  const viewsUnavailable = $derived(
    active !== null &&
      (active.windowed !== undefined || active.windowedRestore !== undefined),
  );
  const availableModes = $derived<ViewMode[]>(
    active === null
      ? ['source']
      : viewModesFor(active.path, isLite()).filter((m) =>
          IMPLEMENTED_MODES.includes(m),
        ),
  );
  // A mode the edition no longer offers (a JSON, XML or Markdown view after a switch to lite)
  // gives way to the file's default one.
  const activeViewMode = $derived.by<ViewMode>(() => {
    if (active === null || viewsUnavailable) {
      return 'source';
    }
    const chosen = viewModes.get(active.id);
    return chosen !== undefined && availableModes.includes(chosen)
      ? chosen
      : defaultViewModeFor(active.path, isLite());
  });
  const showTable = $derived(isTabular && activeViewMode === 'table');
  const showJson = $derived(activeViewMode === 'json');
  const showXml = $derived(activeViewMode === 'xml');
  const showMarkdown = $derived(activeViewMode === 'markdown');
  // A view other than the source editor is drawn over the active tab's editor.
  // The editor stays mounted behind it but must not be typed into.
  const overlayShown = $derived(
    activeOrdinary && (showTable || showJson || showXml || showMarkdown),
  );
  // The folder the Markdown preview may load images from: the document's own.
  // Null for an unsaved tab, which gets no images at all.
  const previewBaseDir = $derived(
    showMarkdown && active !== null ? dirOf(active.path) : null,
  );
  // The folder the core has confirmed for this webview. The preview waits for
  // it: an image requested before the registration lands is refused, and the
  // node latches that refusal, so it would show alt text forever.
  let registeredBase = $state<string | null>(null);
  // Registered with the Rust core, which is what an image request is resolved
  // against — the URL itself never carries a folder. One effect for the whole
  // window: driving it from MarkdownView's own mount would let a remount for
  // the next tab race the previous one's clear.
  $effect(() => {
    const dir = previewBaseDir;
    // Written from the continuation, never from the effect body. The guard
    // drops a reply that lost a race to a later registration.
    void invoke('set_preview_base', { dir })
      .then(() => {
        if (previewBaseDir === dir) {
          registeredBase = dir;
        }
      })
      // A rejected registration just means no images, which the alt-text
      // fallback already shows; nothing here can usefully recover.
      .catch(() => {
        if (previewBaseDir === dir) {
          registeredBase = null;
        }
      });
  });
  // The switcher's entries. `source` is always usable; the rest explain
  // themselves when they are not. A tab past the preview ceiling keeps its
  // table option — the table view has never had a size limit of its own.
  // The rule itself lives in viewModes.ts so it can be tested without a window;
  // this only turns its answer into words.
  function modeDisabledReason(mode: ViewMode): string | null {
    const blocked = modeBlockedBy(mode, {
      windowed: viewsUnavailable,
      length: active?.content.length ?? 0,
    });
    if (blocked === null) {
      return null;
    }
    return blocked === 'windowed'
      ? t('status.viewUnavailableHere')
      : t('status.viewTooLarge');
  }
  const modeOptions = $derived(
    availableModes.map((mode) => ({
      mode,
      disabledReason: modeDisabledReason(mode),
    })),
  );

  function setViewMode(mode: ViewMode): void {
    if (active === null || active.transferring === true) {
      return;
    }
    const leavingTable = activeViewMode === 'table' && mode === 'source';
    viewModes.set(active.id, mode);
    // Table edits now dispatch straight into CM, so its doc already tracks the
    // buffer and a reload would push a redundant history step (breaking stepwise
    // undo). Only re-sync when the defensive fallback left the hidden CM stale.
    if (leavingTable) {
      const view = liveView();
      // Reference compare (both ropes): equal means CM already tracks the buffer,
      // so no reload. They diverge only if the direct-write fallback ran.
      if (view === null || view.state.doc !== active.content) {
        documentWindow.forceEditorReload();
      }
    }
  }
  // The status-bar switcher: a mode picked there also moves the keyboard. An
  // overlay takes focus in the effect below; leaving one for the source hands
  // it back to the editor once that is editable again. Direct focus, not
  // `focusEditorIfIdle`, which would leave it on the switcher's <select>.
  function switchViewMode(mode: ViewMode): void {
    const leavingOverlay = overlayShown && mode === 'source';
    setViewMode(mode);
    if (leavingOverlay) {
      void tick().then(() => liveView()?.focus());
    }
  }
  // Table mutations operate on the active tab's buffer through the same pure
  // csv engine the TableView uses, so DEV hooks and the UI stay in lockstep.
  function tableRows(): string[][] {
    if (active === null || activeDelimiter === null) {
      return [];
    }
    // Table-mode-only cost: the DSV parser needs a string, so materialize the
    // rope here (accepted per-keystroke overhead while the table view is open).
    return parseDsv(active.content.toString(), activeDelimiter).rows;
  }

  function emitTable(next: string[][]): void {
    if (active === null || activeDelimiter === null) {
      return;
    }
    // Table-mode-only cost: materialize the rope for the DSV parser.
    const { trailingNewline } = parseDsv(
      active.content.toString(),
      activeDelimiter,
    );
    applyTableEdit([
      {
        from: 0,
        to: active.content.length,
        insert: serializeDsv(next, activeDelimiter, { trailingNewline }),
      },
    ]);
  }
  // Push table-side changes through the still-mounted (but hidden) CM view so
  // they land in CM's undo history as one step and fire the change listener →
  // updateActiveContent → buffer/table redraw along the normal reaction chain.
  // Falls back to a direct buffer write only if CM is missing.
  function applyTableEdit(changes: DsvChange[]): void {
    if (changes.length === 0) {
      return;
    }
    const view = liveView();
    if (view === null) {
      if (active === null) {
        return;
      }
      // Applied back to front so an earlier change cannot shift a later one's
      // offsets out from under it.
      let doc = active.content;
      for (let i = changes.length - 1; i >= 0; i -= 1) {
        const c = changes[i]!;
        doc = doc.replace(c.from, c.to, textFromString(c.insert));
      }
      documentWindow.updateActiveContent(doc);
      return;
    }
    view.dispatch({ changes });
  }
  const tableEditable = $derived(editionUi(isLite()).tableEdit);
  // Table-view undo/redo drive CM's history so table edits and source edits
  // share one timeline. Selection indices may be stale after the doc changes, so
  // clear any selection first (the deselect convention used by every mutation).
  function tableUndo(): void {
    if (!tableEditable) {
      return;
    }
    const view = liveView();
    if (view === null) {
      return;
    }
    tableRef?.deselect();
    undo(view);
  }

  function tableRedo(): void {
    if (!tableEditable) {
      return;
    }
    const view = liveView();
    if (view === null) {
      return;
    }
    tableRef?.deselect();
    redo(view);
  }
  // The JSON, XML and Markdown views change nothing themselves: undo/redo run
  // the source editor's history and the view redraws from the new text.
  function previewUndo(): void {
    const view = liveView();
    if (view !== null) {
      undo(view);
    }
  }

  function previewRedo(): void {
    const view = liveView();
    if (view !== null) {
      redo(view);
    }
  }
  // Window-level fallback so undo/redo and Select All work in any non-source
  // view even when focus sits outside it (e.g. right after opening, or on the
  // mode switcher). The table's own handler runs first and preventDefaults, so
  // skip those. A windowed tab owns its own Cmd+Z (routed to the Rust journal
  // by the editor's keymap), so this fallback must never steal it. Select All
  // leaves a focused text field (a cell being edited) to select its own text.
  // Without an overlay, or on a windowed tab, only an undo or redo key pressed
  // outside the editor is taken, as the menu action.
  function onWindowKeydown(e: KeyboardEvent): void {
    if (e.key === 'Escape' && dragState.phase !== 'idle') {
      e.preventDefault();
      cancelDrag('escape');
      return;
    }
    if (e.defaultPrevented) {
      return;
    }
    if (!overlayShown || active?.windowed !== undefined) {
      const stray = strayHistoryKey(e, platform.os, document.activeElement);
      if (stray !== null) {
        e.preventDefault();
        runMenuAction(stray);
      }
      return;
    }
    const action = overlayKeyAction(e, platform.os);
    if (action === null) {
      return;
    }
    if (action === 'select-all') {
      if (!isNativeUndoField(document.activeElement)) {
        e.preventDefault();
        overlaySelectAll();
      }
      return;
    }
    e.preventDefault();
    if (showTable) {
      if (action === 'redo') {
        tableRedo();
      } else {
        tableUndo();
      }
    } else if (action === 'redo') {
      previewRedo();
    } else {
      previewUndo();
    }
  }

  function tabName(path: string): string {
    return fileName(path) || t('doc.untitled');
  }
  /** The message of the missing-file dialog now showing, or an empty string. */
  function missingMessage(): string {
    return missingItem === null
      ? ''
      : t('doc.missing.message', { name: tabName(missingItem.path) });
  }
  /** The button labels of the dialog showing `message`, or null when none shows
   *  it (DEV/E2E surface, read from what is drawn). */
  function buttonsOf(message: string): string[] | null {
    for (const modal of document.querySelectorAll('.modal')) {
      if (modal.querySelector('p')?.textContent === message) {
        return [...modal.querySelectorAll('button')].map(
          (button) =>
            (
              button.querySelector('.marquee > :first-child') ?? button
            ).textContent?.trim() ?? '',
        );
      }
    }
    return null;
  }
  /** The folder holding `path`, or null when there is none (an unsaved tab, or
   *  a bare file name). There is no dirname helper in this codebase; this
   *  splits on the same `[/\\]` as `tabName`. */
  function dirOf(path: string): string | null {
    const cut = Math.max(path.lastIndexOf('/'), path.lastIndexOf('\\'));
    if (cut < 0) {
      return null;
    }
    // Keep the separator when the file sits directly at a root: `/a.md` is `/`,
    // and `C:\a.md` is `C:\` — never `C:`, which Windows reads as
    // drive-relative rather than as the drive root.
    const dir = path.slice(0, cut);
    return dir === '' || dir.endsWith(':') ? path.slice(0, cut + 1) : dir;
  }
  // CotEditor-style: the window title follows the active tab's file name.
  $effect(() => {
    void win.setTitle(title);
  });
  // Reflect the editor theme and the interface chrome onto the document root.
  $effect(() => {
    applyTheme(settingsState.themeId);
    applyChrome(settingsState.interfaceMode, settingsState.prefersDark);
  });
  // Cmd+O / File > Open. The current open-target setting is read live so a
  // change takes effect on the next open with no broadcast handling. "window"
  // opens each picked file in its own document window (multi-select allowed);
  // "tab" keeps the historical single-select new-tab behavior.
  async function openInThisWindow(): Promise<void> {
    if (settingsState.openTarget === 'window') {
      const selected = await open({ multiple: true, directory: false });
      if (selected === null) {
        return;
      }
      const paths = Array.isArray(selected) ? selected : [selected];
      for (const path of paths) {
        await invoke('open_document_window', { path });
      }
      return;
    }
    const selected = await open({ multiple: false, directory: false });
    if (typeof selected !== 'string') {
      return;
    }
    await documentWindow.openTab(selected);
  }
  // The ordinary editor's CodeMirror view, supplied by DocumentEditor so
  // menu-driven find/replace commands run against the real editor without
  // global state. The editor stays mounted (hidden) while a windowed or large
  // tab is active, so every use goes through `liveView`.
  let heldView: EditorView | null = null;
  // The editor component, for what the window state asks of it when a tab is
  // frozen for a move to another window.
  let editorRef = $state<{
    showLock: (id: string, lock: PasteLock | undefined) => void;
    editorStateOf: (id: string) => EditorState | null;
    scrollOf: (id: string) => ScrollRecord | null;
  } | null>(null);
  function liveView(): EditorView | null {
    return activeOrdinary ? heldView : null;
  }
  // The range edit box's CodeMirror view, supplied by RangeEditBox while it is
  // open. The box is modal, so it takes the menu's edit, find and save actions.
  let boxView: EditorView | null = null;
  // Path of a reveal that could not be carried out, awaiting the user's
  // acknowledgement. A tab outlives the file it was opened from, and a reveal
  // that quietly does nothing (or, on Windows, opens some unrelated folder) is
  // indistinguishable from a broken menu item.
  let revealFailed = $state<string | null>(null);
  // Path of a large-file tab whose background line-index scan failed (open
  // error or a mid-scan I/O error), awaiting the user's acknowledgement. A
  // failed scan used to leave the status bar spinning "indexing…" forever
  // with no other sign anything had gone wrong.
  let indexFailed = $state<string | null>(null);
  // The dialogs that neither the close confirmation, the close gate nor the
  // missing-file dialog own.
  const otherDialogs = $derived(
    pendingLarge !== null ||
      pendingLongLine !== null ||
      documentWindow.openFailed !== null ||
      documentWindow.discardFailed !== null ||
      documentWindow.restoreUnreadable.length > 0 ||
      documentWindow.saveFailed !== null ||
      documentWindow.windowedConflict !== null ||
      documentWindow.encodingFailed !== null ||
      revealFailed !== null ||
      indexFailed !== null,
  );
  // Any dialog/modal currently up. The automatic focus handoff is suppressed
  // while one is open so a gate/confirm keeps the keyboard.
  const anyModalOpen = $derived(
    missing.confirmClose ||
      missingItem !== null ||
      gate.visible ||
      windowedError !== null ||
      documentWindow.rangeBox !== null ||
      otherDialogs,
  );
  const rangeBoxOpen = $derived(documentWindow.rangeBox !== null);
  // A dialog the tabs must not move under: the ones above and the conversion
  // and edit-box conflict dialogs. Not the close confirmation, the close gate or
  // the missing-file dialog (MissingFiles judges those itself), the error banner
  // or the edit box.
  const dialogOpen = $derived(
    otherDialogs ||
      convertController.dialog !== null ||
      documentWindow.rangeBox?.conflict === true,
  );
  // Hand keyboard focus to the active editor when the window regains focus, so a
  // programmatically opened or restored window types without a click. Large
  // read-only viewer tabs have no editor to focus, so they are skipped.
  function focusActiveEditor(): void {
    if (documentWindow.rangeBox !== null) {
      focusEditorIfIdle(boxView, false);
    } else if (documentWindow.activeTab?.windowed !== undefined) {
      windowedRef?.focus();
    } else if (overlayShown) {
      focusEditorIfIdle({ focus: focusOverlay }, anyModalOpen);
    } else {
      focusEditorIfIdle(liveView(), anyModalOpen);
    }
  }
  // The mounted TableView (only while the table view is shown), exposing its
  // menu API to the DEV automation surface.
  let tableRef = $state<{
    openMenu: (r: number, c: number) => Promise<void>;
    menuOpen: () => boolean;
    selectRow: (r: number) => void;
    selectCol: (c: number) => void;
    selectAll: () => void;
    getSelection: () =>
      { kind: 'row' | 'col'; index: number } | { kind: 'all' } | null;
    copySelection: () => string;
    clearSelection: () => void;
    deselect: () => void;
    setHeaderRow: (on: boolean) => void;
    getHeaderRow: () => boolean;
    focus: () => void;
    selectedText: () => string | null;
  } | null>(null);
  // The mounted JSON, XML or Markdown view (only while that view is shown).
  // JSON renders its whole tree, so its Select All is a DOM range; the XML and
  // Markdown views draw only what is near the viewport, so theirs is view state
  // and `selectedText` is the whole content built from their own model.
  let jsonRef = $state<{
    focus: () => void;
    selectAll: () => void;
  } | null>(null);
  let xmlRef = $state<{
    focus: () => void;
    selectAll: () => void;
    selectedText: () => string | null;
  } | null>(null);
  let markdownRef = $state<{
    focus: () => void;
    selectAll: () => void;
    selectedText: () => string | null;
  } | null>(null);
  // The shown view's handle, whichever kind it is.
  const overlayRef = $derived(
    showTable
      ? tableRef
      : showJson
        ? jsonRef
        : showXml
          ? xmlRef
          : showMarkdown
            ? markdownRef
            : null,
  );

  function focusOverlay(): void {
    overlayRef?.focus();
  }
  // Every way into a view moves the keyboard onto it, so nothing typed or
  // deleted lands in the editor underneath: a mode switch, a tab switch, a
  // window opening or being restored, and returning from a windowed tab all
  // mount or re-key the view or change the active tab. The window regaining
  // focus is `focusActiveEditor`. Directly rather than through
  // `focusEditorIfIdle`, which leaves the mode switcher's <select> alone.
  $effect(() => {
    const target = overlayRef;
    void active?.id;
    if (target === null) {
      return;
    }
    untrack(() => {
      if (!anyModalOpen && !focusTopmostModal()) {
        target.focus();
      }
    });
  });
  // Select All in the shown view. The table selects every cell; JSON selects
  // its rendered content; XML and Markdown select every row or block.
  function overlaySelectAll(): void {
    if (isNativeUndoField(document.activeElement)) {
      document.execCommand('selectAll');
    } else {
      // The table's cells are <input>s and XML/Markdown draw only what is on
      // screen, so a DOM range cannot hold their selection: drop any DOM range
      // and select through the model.
      if (showTable || showXml || showMarkdown) {
        document.getSelection()?.removeAllRanges();
      }
      overlayRef?.selectAll();
    }
  }
  // The text a copy must write because the shown view holds a selection that
  // has no DOM range: a table selection (its cells are <input>s) or the XML /
  // Markdown whole-content selection. Null means "nothing of that kind": the
  // browser's own copy applies, as it does for a cell being edited.
  function overlayCopyText(): string | null {
    if (isNativeUndoField(document.activeElement)) {
      return null;
    }
    if (showTable) {
      return tableRef?.selectedText() ?? null;
    }
    if (showXml) {
      return xmlRef?.selectedText() ?? null;
    }
    if (showMarkdown) {
      return markdownRef?.selectedText() ?? null;
    }
    return null;
  }
  // With no DOM selection a clipboard event's target is <body>, so these live
  // on the document. `beforecopy` is what makes WebKit enable the Copy menu
  // item when nothing is selected in the DOM.
  function onBeforeCopy(e: Event): void {
    if (overlayCopyText() !== null) {
      e.preventDefault();
    }
  }

  function onOverlayCopy(e: ClipboardEvent): void {
    const text = overlayCopyText();
    if (text !== null && e.clipboardData !== null) {
      e.preventDefault();
      e.clipboardData.setData('text/plain', text);
    }
  }

  $effect(() => {
    if (!overlayShown) {
      return;
    }
    document.addEventListener('beforecopy', onBeforeCopy);
    document.addEventListener('copy', onOverlayCopy);
    return () => {
      document.removeEventListener('beforecopy', onBeforeCopy);
      document.removeEventListener('copy', onOverlayCopy);
    };
  });
  // Find/replace acts on the CM view, which any other view is drawn on top of.
  // Switching the active tab back to source first is the least-surprising
  // fallback (the panel then opens on the real editor), so all find entry
  // points route through here. Every non-source mode covers the editor, not
  // just the table, so the check is on the mode rather than on `showTable`.
  function ensureSourceView(): void {
    if (activeViewMode !== 'source') {
      setViewMode('source');
    }
  }

  function openFind(): void {
    if (active?.windowed !== undefined) {
      windowedRef?.openFind();
      return;
    }
    ensureSourceView();
    const view = liveView();
    if (view !== null) {
      openSearchPanel(view);
    }
  }
  // Same panel as Find (CM's default panel always carries the replace row); focus
  // the replace field so Find and Replace lands the caret there.
  function openFindReplace(): void {
    if (active?.windowed !== undefined) {
      windowedRef?.openFindReplace();
      return;
    }
    ensureSourceView();
    const view = liveView();
    if (view === null) {
      return;
    }
    openSearchPanel(view);
    requestAnimationFrame(() => {
      const input =
        view.dom.querySelector<HTMLInputElement>('[name="replace"]');
      input?.focus();
    });
  }
  // Go to Line on whichever surface the tab, or the open range edit box, shows.
  function currentGotoSurface(): ReturnType<typeof gotoLineSurface> {
    return gotoLineSurface({
      boxOpen: documentWindow.rangeBox !== null,
      windowed: active?.windowed !== undefined,
      large: active?.large !== undefined,
    });
  }
  function gotoLineAction(): void {
    const surface = currentGotoSurface();
    if (surface === 'box') {
      if (boxView !== null) {
        gotoLine(boxView);
      }
    } else if (surface === 'windowed') {
      windowedRef?.openGotoBox();
    } else if (surface === 'large') {
      largeRef?.largeGotoOpen();
    } else {
      ensureSourceView();
      const view = liveView();
      if (view !== null) {
        gotoLine(view);
      }
    }
  }

  function findNextMatch(): void {
    if (active?.windowed !== undefined) {
      windowedRef?.findNext();
      return;
    }
    ensureSourceView();
    const view = liveView();
    if (view !== null) {
      findNext(view);
    }
  }

  function findPrevMatch(): void {
    if (active?.windowed !== undefined) {
      windowedRef?.findPrevious();
      return;
    }
    ensureSourceView();
    const view = liveView();
    if (view !== null) {
      findPrevious(view);
    }
  }

  function closeFind(): void {
    if (active?.windowed !== undefined) {
      windowedRef?.closeFindPanel();
      return;
    }
    const view = liveView();
    if (view !== null) {
      closeSearchPanel(view);
    }
  }

  function isSearchOpen(): boolean {
    if (active?.windowed !== undefined) {
      return windowedRef?.panelOpen() ?? false;
    }
    const view = liveView();
    return view !== null && searchPanelOpen(view.state);
  }
  // Copy the active tab's file path to the clipboard (File > Copy File Path).
  function copyActivePath(): void {
    const path = active?.path;
    if (path !== undefined && path !== '') {
      void navigator.clipboard.writeText(path);
    }
  }
  // Reveal the active tab's file in the OS file browser (File > Show in Finder).
  function showActiveInFinder(): void {
    const path = active?.path;
    if (path !== undefined && path !== '') {
      void invoke('reveal_in_finder', { path }).catch(() => {
        revealFailed = path;
      });
    }
  }
  // The menu actions the open range edit box takes besides the edits: save
  // writes it back, find and go to line drive its own editor. Everything else
  // waits.
  function runBoxAction(action: string): void {
    const view = boxView;
    switch (action) {
      case 'save':
        void documentWindow.rangeBoxSave();
        break;
      case 'find':
      case 'find-replace':
        if (view !== null) {
          openSearchPanel(view);
        }
        break;
      case 'find-next':
        if (view !== null) {
          findNext(view);
        }
        break;
      case 'find-prev':
        if (view !== null) {
          findPrevious(view);
        }
        break;
      case 'goto-line':
        gotoLineAction();
        break;
    }
  }
  // Route a menu accelerator (emitted from the Rust menu to the focused window)
  // to its handler. Parameterized Format actions (set-line-ending / set-encoding
  // / set-language) carry their argument after a colon. Unknown actions ignored.
  function runMenuAction(action: string): void {
    // Neither a tab on its way nor a dialog's window is changed from the menu.
    if (
      !menuActionAllowed(action, {
        transferring: active?.transferring === true,
        dialog: isModalOpen(),
      })
    ) {
      return;
    }
    // The range edit box is modal: only the actions below act while it is open.
    if (documentWindow.rangeBox !== null && !isEditAction(action)) {
      runBoxAction(action);
      return;
    }
    const parsed = splitMenuAction(action);
    if (parsed !== null) {
      switch (parsed.command) {
        case 'set-line-ending':
          documentWindow.setLineEnding(parsed.arg === 'CRLF' ? 'CRLF' : 'LF');
          break;
        case 'set-encoding':
          void documentWindow.setEncoding(parsed.arg);
          break;
        case 'set-language':
          documentWindow.setActiveLanguage(languageArg(parsed.arg));
          break;
      }
      return;
    }
    if (isEditAction(action)) {
      // Under the box the tab's own surface is out of reach; its edits go to
      // the box's editor.
      const boxOpen = documentWindow.rangeBox !== null;
      const view = boxOpen ? boxView : liveView();
      const surface = editActionSurface(action, {
        isTable: showTable && !boxOpen,
        isWindowed: active?.windowed !== undefined && !boxOpen,
        hasEditorView: view !== null,
        isOverlay: (showJson || showXml || showMarkdown) && !boxOpen,
        isViewer:
          active?.large !== undefined &&
          active.windowed === undefined &&
          !boxOpen,
        fieldFocused: isNativeUndoField(document.activeElement),
        tableEditable,
        tableFocused: document.activeElement?.closest('.table-view') != null,
      });
      if (surface === 'field') {
        if (action === 'select-all') {
          nativeSelectAll();
        } else {
          nativeFieldHistory(action === 'redo' ? 'redo' : 'undo');
        }
      } else if (surface === 'table') {
        if (action === 'undo') {
          tableUndo();
        } else if (action === 'redo') {
          tableRedo();
        } else if (action === 'select-all') {
          overlaySelectAll();
        } else if (action === 'copy') {
          if (isNativeUndoField(document.activeElement)) {
            document.execCommand('copy');
          } else {
            tableRef?.copySelection();
          }
        }
      } else if (surface === 'overlay') {
        if (action === 'undo') {
          previewUndo();
        } else if (action === 'redo') {
          previewRedo();
        } else if (action === 'select-all') {
          overlaySelectAll();
        } else if (action === 'copy') {
          const text = overlayCopyText();
          if (text !== null) {
            void navigator.clipboard.writeText(text);
          } else {
            document.execCommand('copy');
          }
        }
      } else if (surface === 'windowed') {
        if (action === 'select-all') {
          windowedRef?.selectAllVisible();
        } else if (action === 'undo') {
          windowedRef?.undo();
        } else {
          windowedRef?.redo();
        }
      } else if (surface === 'viewer') {
        largeRef?.selectAllVisible();
      } else if (surface === 'editor' && view !== null) {
        // A paste in flight holds the tab: neither history step may run.
        if (action === 'undo' || action === 'redo') {
          if (boxOpen || active === null || !pasteLocks.has(active.id)) {
            (action === 'undo' ? undo : redo)(view);
          }
        } else if (action === 'select-all') {
          selectAll(view);
        } else if (action === 'copy') {
          editorCopy(view);
        } else if (action === 'cut') {
          void editorCut(view);
        } else if (action === 'paste') {
          void editorPaste(view);
        }
      }
      return;
    }
    switch (action) {
      case 'new-tab':
        if (!missing.tabsLocked()) {
          void documentWindow.newTab();
        }
        break;
      case 'open':
        if (!missing.tabsLocked()) {
          void openInThisWindow();
        }
        break;
      case 'save':
        void documentWindow.saveActive();
        break;
      case 'save-as':
        void documentWindow.saveAs();
        break;
      case 'show-in-finder':
        showActiveInFinder();
        break;
      case 'copy-path':
        copyActivePath();
        break;
      case 'find':
        // Large tabs have no CM view; Cmd+F opens the streaming-search panel.
        if (active !== null && active.large !== undefined) {
          largeRef?.largeSearchOpen();
        } else {
          openFind();
        }
        break;
      case 'find-replace':
        openFindReplace();
        break;
      case 'find-next':
        findNextMatch();
        break;
      case 'find-prev':
        findPrevMatch();
        break;
      case 'goto-line':
        gotoLineAction();
        break;
    }
  }
  // Close the current active tab; its store entry is removed and the window
  // closes when it was the last tab, unless a held-back quit or close is about
  // to end it (`keepWindow`).
  async function finishTabClose(
    tab: DocTab,
    keepWindow = false,
  ): Promise<void> {
    const index = documentWindow.tabs.indexOf(tab);
    if (index === -1) {
      return;
    }
    // A tab that stayed (edited meanwhile, closed by another call, or on its way
    // to another window) is left as it is, and its view mode with it.
    if (!(await documentWindow.deleteTab(index))) {
      return;
    }
    viewModes.delete(tab.id);
    if (documentWindow.isEmpty && !keepWindow) {
      await closeThisWindow();
    }
  }

  function closeActive(): void {
    const tab = documentWindow.activeTab;
    if (tab !== null) {
      missing.requestClose(tab);
    }
  }
  // A sticky note handed over as a tab: the window claims the handoff, opens the
  // tab over the file the note's text was written to, and says it is done. A
  // window the handoff does not fit (late, taken, sent elsewhere) is refused and
  // does nothing. A window that was opened only for it and cannot show it closes.
  async function openHandoff(handoffId: number): Promise<void> {
    let claimed: ClaimedHandoff;
    try {
      claimed = await invoke<ClaimedHandoff>('convert_claim', { handoffId });
    } catch {
      return;
    }
    let tabId: string | null = null;
    try {
      tabId = await documentWindow.openClaimed(claimed);
    } catch {
      tabId = null;
    }
    if (tabId === null) {
      await invoke('convert_failed', { handoffId }).catch(() => {});
      if (documentWindow.isEmpty) {
        void collapseWindow();
      }
      return;
    }
    try {
      await invoke('convert_done', { handoffId, tabId }).catch(() => {});
    } finally {
      documentWindow.endHandingOver(tabId);
    }
  }

  function requestCloseTab(index: number): Promise<void> {
    return missing.requestCloseAt(index);
  }
  // Tab drag. The state machine in tabDrag.ts decides; this forwards the pointer
  // events to it and acts on what it decides.
  let tabbarEl = $state<HTMLElement | null>(null);
  // The tab bar's height with its border: the range edit box starts below it.
  let tabbarHeight = $state(0);
  // Tell the core where this window's tab bar is, in client CSS pixels: a tab
  // that follows the pointer over it is over a bar.
  function reportTabBar(): void {
    const bar = tabbarEl;
    if (bar === null) {
      return;
    }
    const box = bar.getBoundingClientRect();
    invoke('report_tab_bar', {
      top: box.top,
      bottom: box.bottom,
      left: box.left,
      right: box.right,
      dpr: window.devicePixelRatio,
    }).catch((error: unknown) => {
      console.error('report_tab_bar failed', error);
    });
  }
  // On mount, and whenever the bar's height changes; the size and the pixel
  // ratio are watched where the window listeners are.
  $effect(() => {
    void tabbarEl;
    void tabbarHeight;
    reportTabBar();
  });
  let dragState = $state.raw<DragState>(IDLE);
  // How far the pressed tab follows the pointer, in CSS pixels.
  let dragDx = $state(0);
  let dragPointer = -1;
  // The kind of pointer that pressed the tab: only a mouse tears a tab off.
  let dragPointerType = 'mouse';
  let dragTab: DocTab | null = null;
  // Whether the window is full screen, kept current on every resize.
  let fullscreen = false;
  // Esc came before the core answered the start of a tear-off, and whether it has.
  let pendingTearOffCancel = false;
  let tearOffStarted = false;
  // The tab boxes in the bar's content coordinates, measured at the press: a
  // slide transform would otherwise move them under the pointer.
  let dragRects: { left: number; width: number }[] = [];
  // The tab boxes in the bar's content coordinates (the scroll offset not
  // applied), laid out: a tab's current translation is taken off.
  function tabRects(bar: HTMLElement): { left: number; width: number }[] {
    const box = bar.getBoundingClientRect();
    return [...bar.querySelectorAll<HTMLElement>(TAB_SELECTOR)].map((el) => {
      const tabBox = el.getBoundingClientRect();
      const shift = translateXOf(getComputedStyle(el).transform);
      return {
        left: tabBox.left - shift - box.left + bar.scrollLeft,
        width: tabBox.width,
      };
    });
  }
  // Where the tabs are drawn now, for a tab dropped on this window.
  function currentGeometry(): TabBarGeometry | null {
    const bar = tabbarEl;
    if (bar === null) {
      return null;
    }
    const box = bar.getBoundingClientRect();
    return {
      tabs: tabRects(bar),
      scrollLeft: bar.scrollLeft,
      bar: {
        left: box.left,
        right: box.right,
        top: box.top,
        bottom: box.bottom,
      },
    };
  }
  function dragGeometry(bar: HTMLElement): TabBarGeometry {
    const box = bar.getBoundingClientRect();
    return {
      tabs: dragRects,
      scrollLeft: bar.scrollLeft,
      bar: {
        left: box.left,
        right: box.right,
        top: box.top,
        bottom: box.bottom,
      },
    };
  }
  function feedDrag(input: DragInput): DragOutcome | null {
    const result = dragStep(dragState, input);
    dragState = result.state;
    return result.outcome;
  }
  function onTabPointerDown(e: PointerEvent, index: number): void {
    const bar = tabbarEl;
    // The compatibility mousedown would extend a text selection from the press
    // into the editor; a press on a tab never selects.
    if (e.button === 0) {
      e.preventDefault();
    }
    if (keepsBoxFocus(rangeBoxOpen)) {
      // No compatibility mousedown: the tab must not take focus from the box.
      e.preventDefault();
    }
    if (
      bar === null ||
      e.button !== 0 ||
      !e.isPrimary ||
      documentWindow.dragLocked()
    ) {
      return;
    }
    dragRects = tabRects(bar);
    dragPointer = e.pointerId;
    dragPointerType = e.pointerType;
    dragTab = documentWindow.tabs[index] ?? null;
    dragDx = 0;
    feedDrag({ kind: 'down', x: e.clientX, y: e.clientY, index });
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
  }
  // Whether a drag may take its tab out of the bar, and what it needs for that.
  function tearOffInput(): TearOffInput {
    const tab = dragTab;
    return {
      canTearOff: canTearOff(dragPointerType, platform.os, fullscreen),
      onlyTab: documentWindow.tabs.length === 1,
      blocked: tab === null || documentWindow.transferBlockerOf(tab) !== null,
      mintId: () => crypto.randomUUID(),
    };
  }
  function onTabPointerMove(e: PointerEvent): void {
    const bar = tabbarEl;
    if (bar === null || e.pointerId !== dragPointer) {
      return;
    }
    // The pointer is the core's while it follows.
    if (isFollowing(dragState)) {
      return;
    }
    const outcome = feedDrag({
      kind: 'move',
      x: e.clientX,
      y: e.clientY,
      geometry: dragGeometry(bar),
      tearOff: tearOffInput(),
    });
    if (outcome?.kind === 'detach' || outcome?.kind === 'moveWindow') {
      void startTearOff(outcome.kind, outcome.id);
      return;
    }
    hoverPoint = { x: e.clientX, y: e.clientY };
    if (dragState.phase === 'dragging' && hoverFrame === 0) {
      hoverFrame = requestAnimationFrame(onHoverFrame);
    }
    const mine = dragRects[dragState.index];
    const first = dragRects[0];
    const last = dragRects[dragRects.length - 1];
    if (dragState.phase === 'dragging' && mine && first && last) {
      // The tab stays inside the bar.
      const lowest = first.left - mine.left;
      const highest = last.left + last.width - (mine.left + mine.width);
      dragDx = Math.min(
        highest,
        Math.max(lowest, e.clientX - dragState.startX),
      );
    }
  }
  // The tab left its bar: the core is asked to follow the pointer with a window
  // of its own, or with this one. Esc before it answers is held until it has.
  async function startTearOff(
    kind: 'detach' | 'moveWindow',
    id: string,
  ): Promise<void> {
    const tab = dragTab;
    const bar = tabbarEl;
    if (tab === null || bar === null) {
      return;
    }
    pendingTearOffCancel = false;
    tearOffStarted = false;
    hover = null;
    const start = tearOffStart({
      id,
      pressed: { x: dragState.startX, y: dragState.startY },
      geometry: dragGeometry(bar),
      index: dragState.index,
      dpr: window.devicePixelRatio,
      title: tabName(tab.path),
    });
    // No page hover is in flight when the core takes the pointer.
    await endHover();
    let result: StartResult;
    try {
      result =
        kind === 'detach'
          ? await documentWindow.detachTab(
              tab,
              start,
              () => pendingTearOffCancel,
            )
          : await followWindow(tab, start);
    } catch (error) {
      console.error('starting a tear-off failed', error);
      result = 'notStarted';
    }
    if (result === 'started') {
      tearOffStarted = true;
      if (pendingTearOffCancel) {
        pendingTearOffCancel = false;
        sendTearOffCancel(id);
      }
      return;
    }
    // The button is still down: the release behaves as it always did.
    feedDrag({ kind: 'notStarted' });
  }
  // The only tab moves its window with the pointer.
  async function followWindow(
    tab: DocTab,
    start: TearOffTarget,
  ): Promise<StartResult> {
    try {
      const started = await invoke<boolean>('tab_window_follow_start', {
        id: start.id,
        pressed: { x: dragState.startX, y: dragState.startY },
        escOffset: start.escOffset,
        dpr: start.dpr,
        width: start.width,
        note: tab.id,
        title: start.title,
        // The press point within the tab, as for a tab that is torn off.
        tabGrabX: start.grab.x,
      });
      return started ? 'started' : 'notStarted';
    } catch (error) {
      console.error('tab_window_follow_start failed', error);
      return 'notStarted';
    }
  }
  function sendTearOffCancel(id: string): void {
    invoke('tab_tearoff_cancel', { id }).catch((error: unknown) => {
      console.error('tab_tearoff_cancel failed', error);
    });
  }
  // Esc has one road: before the core has answered the start it is held, after
  // it the core is told.
  function dispatchTearOffCancel(id: string): void {
    if (tearOffStarted) {
      sendTearOffCancel(id);
    } else {
      pendingTearOffCancel = true;
    }
  }
  // What a drag leaves behind when it ends: the range edit box gets its focus
  // back, as for every other exit.
  function afterDragExit(): void {
    dragTab = null;
    dragPointer = -1;
    hover = null;
    void endHover();
    if (rangeBoxOpen) {
      focusActiveEditor();
    }
  }
  function onTabPointerUp(e: PointerEvent): void {
    const bar = tabbarEl;
    if (bar === null || e.pointerId !== dragPointer) {
      return;
    }
    const following = isFollowing(dragState);
    const outcome = feedDrag({
      kind: 'up',
      x: e.clientX,
      y: e.clientY,
      geometry: dragGeometry(bar),
    });
    const tab = dragTab;
    dragTab = null;
    dragPointer = -1;
    hover = null;
    void endHover();
    if ((outcome !== null || following) && rangeBoxOpen) {
      focusActiveEditor();
    }
    if (outcome?.kind === 'releaseSeen') {
      invoke('tab_tearoff_release_seen', { id: outcome.id }).catch(
        (error: unknown) => {
          console.error('tab_tearoff_release_seen failed', error);
        },
      );
    }
    // Every release asks the core where it landed: the own window reorders the
    // tab or returns it to its slot, anything else moves it.
    if (outcome?.kind === 'release' && tab !== null) {
      void documentWindow.releaseTab(tab, {
        x: e.clientX,
        y: e.clientY,
        dpr: window.devicePixelRatio,
        slot: outcome.slot,
        overBar: outcome.overBar,
      });
    }
  }
  function cancelDrag(reason: CancelReason): void {
    const following = isFollowing(dragState);
    const outcome = feedDrag({ kind: 'cancel', reason });
    dragTab = null;
    dragPointer = -1;
    hover = null;
    void endHover();
    if (outcome?.kind === 'tearOffCancel') {
      dispatchTearOffCancel(outcome.id);
    }
    if ((outcome !== null || following) && rangeBoxOpen) {
      focusActiveEditor();
    }
  }
  // `tab-tearoff-end`: the core is done with the follow of this drag.
  function onTearOffEnd(id: string): void {
    const following = isFollowing(dragState);
    feedDrag({ kind: 'end', id });
    if (following && !isFollowing(dragState)) {
      afterDragExit();
    }
  }
  function onTabClick(index: number): void {
    const result = dragStep(dragState, { kind: 'click' });
    dragState = result.state;
    if (!result.swallowed && tabBarAllowed('switch', rangeBoxOpen)) {
      void documentWindow.switchTo(index, false, true);
    }
  }
  // The hover feedback this window sends while its dragged tab is over another
  // window: at most one call per frame, and an end after the last hover.
  let hovering = false;
  let hoverFrame = 0;
  let hoverPoint = { x: 0, y: 0 };
  function onHoverFrame(): void {
    hoverFrame = 0;
    const call = hoverCall({
      dragging: dragState.phase === 'dragging',
      overBar: dragState.overBar,
      hovering,
      transferable:
        dragTab !== null && documentWindow.transferBlockerOf(dragTab) === null,
    });
    if (call === 'hover') {
      hovering = true;
      invoke('tab_drag_hover', {
        clientX: hoverPoint.x,
        clientY: hoverPoint.y,
        dpr: window.devicePixelRatio,
        onlyTab: documentWindow.tabs.length === 1,
        width: dragRects[dragState.index]?.width ?? 0,
      }).catch((error: unknown) => {
        console.error('tab_drag_hover failed', error);
      });
    } else if (call === 'end') {
      endHover();
    }
  }
  function endHover(): Promise<void> {
    cancelAnimationFrame(hoverFrame);
    hoverFrame = 0;
    if (!hovering) {
      return Promise.resolve();
    }
    hovering = false;
    return invoke<void>('tab_drag_hover_end').catch((error: unknown) => {
      console.error('tab_drag_hover_end failed', error);
    });
  }
  // The gap a tab dragged from another window opens here, and for a tab that a
  // follow of the core carries, the tab drawn in it under the pointer.
  let hover = $state.raw<{
    slot: number;
    width: number;
    ghost: { title: string; left: number; top: number; height: number } | null;
  } | null>(null);
  function onHover(payload: HoverPayload): void {
    const ready = documentWindow.ready;
    const locked = documentWindow.dragLocked();
    // The core hides its follower while this window takes the tab, so it asks on
    // every hover, as things are now.
    const ack = hoverAck(payload, ready, locked);
    if (ack !== null) {
      invoke('tab_hover_ack', { ...ack }).catch((error: unknown) => {
        console.error('tab_hover_ack failed', error);
      });
    }
    if (!hoverAccepted({ ready, locked })) {
      hover = null;
      return;
    }
    const geometry = currentGeometry();
    const gap = hoverGap(payload, platform.os, window.devicePixelRatio);
    const slot = geometry === null ? null : dropSlot(gap.point, geometry);
    if (geometry === null || slot === null) {
      hover = null;
      return;
    }
    const follow = payload.follow;
    hover = {
      slot,
      width: gap.width,
      ghost:
        follow === undefined
          ? null
          : {
              title: follow.title,
              left: ghostLeft(gap.point, follow.grabX, gap.width, geometry.bar),
              top: geometry.bar.top,
              height: geometry.bar.bottom - geometry.bar.top,
            },
    };
  }
  const hoverShown = $derived(hover !== null && dragState.phase !== 'dragging');
  // The transform of the tab at `index` while a drag is over the own tab bar, or
  // while another window's tab hovers over this one.
  function tabTransform(index: number): string | undefined {
    if (hover !== null && hoverShown) {
      const shift = hoverShift(index, hover.slot, hover.width);
      return shift === 0 ? undefined : `translateX(${shift}px)`;
    }
    if (dragState.phase !== 'dragging' || !dragState.overBar) {
      return undefined;
    }
    if (index === dragState.index) {
      return `translateX(${dragDx}px)`;
    }
    const width = dragRects[dragState.index]?.width ?? 0;
    const shift = slideOffset(index, dragState.index, dragState.slot, width);
    return shift === 0 ? undefined : `translateX(${shift}px)`;
  }
  // Finish closing this window: clean tabs leave the store (a closed document
  // must not reopen on the next launch), dirty ones keep their snapshot, then
  // the backend destroys the window.
  async function finishWindowClose(): Promise<void> {
    await closeDocumentWindow(
      documentWindow,
      async () => {
        convertController.cancelAll();
        await documentWindow.dropClosedTabs(win.label);
        await invoke('confirm_close', { label: win.label });
      },
      () => gate.abandonClose(),
    );
  }

  onMount(() => {
    const unlistenTheme = settingsState.listen();
    const unlistenChanges = settingsState.listenChanges();
    const unlistenThemes = themeRegistry.listen();
    const unlistenLocales = localeRegistry.listen();
    // Push the encoding and syntax lists (the frontend is their single source of
    // truth) so the Format submenus build from them. Idempotent in the core: only
    // the first push that changes the stored lists rebuilds the menu. The syntax
    // list is empty in lite, so it is pushed once the edition is settled and
    // again whenever it changes.
    const pushMenuLists = (): void => {
      void invoke('set_menu_lists', {
        encodings: [...ENCODINGS],
        languages: availableLanguageNames(),
      });
    };
    void editionState.ready().then(pushMenuLists);
    const offEdition = editionState.onChanged(pushMenuLists);
    // Reveal the window only after the theme is loaded and applied, so a
    // dark-theme window never flashes its default white background. File
    // content is loaded separately below and paints onto the themed surface.
    // A window made for a tab on its way waits for the tab. A tear-off is on
    // screen already and loads what the first paint of its chrome waits for; the
    // core shows it, never this page, while its role lasts.
    documentWindow.tearOffRole = tearOff;
    documentWindow.revealSelf = () => invoke('reveal_self').then(() => {});
    if (!receive) {
      void revealWhenThemed();
    } else if (tearOff) {
      void loadChrome();
    }
    // Settles once the `open-file-here` listener below is registered.
    let openFileListening: Promise<unknown> = Promise.resolve();
    // Files routed here after the window is ready open one after another, and
    // only after the queued ones: the ready announcement below is the first task.
    const chain = new OpenChain(
      () => documentWindow.openSettled(),
      (n) => {
        documentWindow.opensWaiting = n;
      },
    );
    // Announce the window to the core and open the files it queued meanwhile.
    // Each path opens on its own, so one failure leaves the rest.
    const announceReady = async (): Promise<void> => {
      // Set once the whole queue was drained; a task that threw leaves it null.
      let ready = null as WindowReady | null;
      await chain.run(async () => {
        const answer = await invoke<WindowReady>('doc_window_ready', {
          label: win.label,
        });
        const openQueued = async (item: QueuedItem): Promise<void> => {
          if (item.kind === 'handoff') {
            await openHandoff(item.value);
            return;
          }
          if (item.kind === QUEUED_TRANSFER) {
            // The tab a tear-off was made for is the one the role lets through.
            if (tearOff && documentWindow.tearOffFirst === null) {
              documentWindow.tearOffFirst = item.value;
            }
            await incomingTransfers.take(item.value);
            return;
          }
          await documentWindow.openTab(item.value).catch((err: unknown) => {
            console.error('opening a queued file failed', err);
          });
        };
        // Each item waits for the confirm or message the one before it left up.
        await drainQueued(
          answer.queued,
          openQueued,
          () => documentWindow.openSettled(),
          (n) => {
            documentWindow.queuedLeft = n;
          },
        );
        ready = answer;
      });
      if (ready === null) {
        return;
      }
      // The role ended before this page could hear of it: it ends now, with the
      // tab in, and the window is shown as the core decided.
      if (tearOff && ready.tearOffRoleEnded) {
        documentWindow.endTearOffRole();
        if (ready.revealed) {
          await invoke('reveal_self');
        }
      }
      // Files routed here meanwhile open after the queued ones; the decision
      // below reads the window once they are done.
      await chain.idle();
      const queuedPaths = ready.queued.filter(
        (item) => item.kind === 'path',
      ).length;
      if (
        pickedWindowEmpty(
          queuedPaths,
          ready.queued.length - queuedPaths,
          initialPath !== null,
          documentWindow.tabs.length,
          documentWindow.pendingLargeOpen !== null,
          documentWindow.pendingLongLineOpen !== null,
          documentWindow.openFailed !== null ||
            documentWindow.restoreUnreadable.length > 0,
        )
      ) {
        void collapseWindow();
      }
    };
    // The size the window last had; null until the mount-time read resolves, so
    // opening a window (restored or new) never counts as a resize by the user.
    let knownSize: DocumentSize | null = null;
    void (async (): Promise<void> => {
      const scale = await win.scaleFactor();
      const size = (await win.innerSize()).toLogical(scale);
      knownSize = { width: size.width, height: size.height };
    })();
    // Persist logical bounds after the user finishes moving or resizing.
    const captureBounds = debounce(() => {
      void (async (): Promise<void> => {
        const scale = await win.scaleFactor();
        const pos = (await win.outerPosition()).toLogical(scale);
        const size = (await win.innerSize()).toLogical(scale);
        documentWindow.setBounds(pos.x, pos.y, size.width, size.height);
        const skip =
          (await win.isMaximized()) ||
          (await win.isFullscreen()) ||
          (await win.isMinimized());
        if (knownSize === null) {
          return;
        }
        const step = rememberStep(
          knownSize,
          { width: size.width, height: size.height },
          skip,
        );
        knownSize = step.known;
        if (step.write) {
          void settingsState.save({
            document_width: size.width,
            document_height: size.height,
          });
        }
      })();
    }, 300);
    // The tabs that arrive from other windows, and the events that tell this
    // window of a transfer. Registered before the window announces itself, so it
    // never misses what the core tells it.
    const incomingTransfers = new IncomingTransfers(documentWindow, {
      receive,
      modalOpen: () => anyModalOpen,
      arrived: (tab) => {
        missing.enqueue(tab);
        void missing.check();
        captureBounds();
      },
      reveal: () =>
        receive ? revealWhenThemed() : invoke('reveal_self').then(() => {}),
      closeWindow: () => closeThisWindow(),
    });
    const transferListeners = Promise.all([
      win.listen<TransferEventPayload>(TRANSFER_EVENT.in, (event) => {
        hover = null;
        void incomingTransfers.take(event.payload.t);
      }),
      win.listen<HoverPayload>(HOVER_EVENT.hover, (event) => {
        onHover(event.payload);
      }),
      win.listen(HOVER_EVENT.end, () => {
        hover = null;
      }),
      win.listen<TransferEventPayload>(TRANSFER_EVENT.release, (event) => {
        documentWindow.onTransferRelease(event.payload.t);
      }),
      win.listen<TransferEventPayload>(TRANSFER_EVENT.cancel, (event) => {
        documentWindow.onTransferCancel(event.payload.t);
      }),
      win.listen<TransferEventPayload>(TRANSFER_EVENT.abort, (event) => {
        incomingTransfers.onAbort(event.payload.t);
      }),
      win.listen<SendPayload>(TEAROFF_EVENT.send, (event) => {
        void documentWindow.onTransferSend(event.payload);
      }),
      win.listen<TearOffEndPayload>(TEAROFF_EVENT.end, (event) => {
        if (event.payload.id === null) {
          documentWindow.endTearOffRole();
        } else {
          onTearOffEnd(event.payload.id);
        }
      }),
    ]).then((unlisten) => {
      documentWindow.transferListening = true;
      return unlisten;
    });
    void (async (): Promise<void> => {
      let collapsing = false;
      try {
        await documentWindow.init(
          group,
          initialPath,
          initialProject,
          initialTab,
        );
        if (startBlank && documentWindow.tabs.length === 0) {
          // The new tab's line ending and encoding come from the settings.
          await settingsState.ready;
          await documentWindow.newTab();
        }
        // A fresh window opened for a single file whose open routed elsewhere (it
        // was already showing in another live window) has no tab and no pending
        // prompt; close the empty shell rather than leave it hanging. A pending
        // open-mode confirm (large-file OR long-line) must keep the window alive
        // so the user can answer it — omitting the long-line flag flash-closed the
        // window mid-dialog when a long-line file opened into a fresh window.
        if (
          shouldCollapseEmptyWindow(
            initialPath !== null,
            documentWindow.tabs.length,
            documentWindow.pendingLargeOpen !== null,
            documentWindow.pendingLongLineOpen !== null,
            documentWindow.openFailed !== null ||
              documentWindow.restoreUnreadable.length > 0,
          )
        ) {
          collapsing = true;
          void collapseWindow();
          return;
        }
      } finally {
        // Files routed here while the window was loading were queued by the
        // core, which keeps queueing until this call: opening them any earlier
        // would hand a launched tab an index that collides with a restored one.
        // Also reached when init throws, so later files are not queued forever.
        if (!collapsing) {
          await openFileListening;
          await transferListeners;
          await announceReady();
        }
      }
    })();
    // New Tab / Open / Save / Find and New Sticky are all menu accelerators now,
    // so each fires exactly once through the menu path. Only tab cycling stays
    // keydown-only (it is deliberately not a menu item); its keys are the
    // `window.next-tab` and `window.prev-tab` rows of the shortcut registry.
    const onKeydown = (e: KeyboardEvent): void => {
      // macOS: the menu does not fire while an IME composes; save anyway and
      // leave the composition running, as TextEdit does.
      if (platform.isMacOS && isSaveKey(e)) {
        if (documentWindow.rangeBox !== null) {
          if (boxView?.composing === true) {
            e.preventDefault();
            void documentWindow.rangeBoxSave();
          }
          return;
        }
        if (liveView()?.composing === true) {
          e.preventDefault();
          void documentWindow.saveActive();
          return;
        }
        const windowed = windowedRef;
        if (windowed !== null && windowed.isComposing()) {
          e.preventDefault();
          // What was typed so far must be in the Rust buffer before it is saved;
          // the composition stays open.
          void windowed.flushed().then(() => documentWindow.saveActive());
          return;
        }
      }
      // macOS: the menu does not fire while an IME composes, and the large-file
      // editor and viewer have no key handler of their own for Go to Line.
      const gotoKey = shortcutsState.accel('goto-line');
      if (
        composingGotoSurface({
          mac: platform.isMacOS,
          composing: e.isComposing,
          matches:
            gotoKey !== null && matchWindowShortcut(e, gotoKey, platform.os),
          surface: currentGotoSurface(),
        })
      ) {
        e.preventDefault();
        gotoLineAction();
        return;
      }
      // The box covers the tab bar: the tabs stay as they are until it closes.
      if (missing.tabsLocked()) {
        return;
      }
      const next = shortcutsState.accel('window.next-tab');
      const prev = shortcutsState.accel('window.prev-tab');
      if (next !== null && matchWindowShortcut(e, next, platform.os)) {
        e.preventDefault();
        documentWindow.cycle(1);
      } else if (prev !== null && matchWindowShortcut(e, prev, platform.os)) {
        e.preventDefault();
        documentWindow.cycle(-1);
      }
    };
    // Window close handshake. The OS close of a document window is intercepted
    // in Rust, which asks this webview to flush before destroying it, so unsaved
    // edits are never dropped. Dirty tabs are snapshotted (a restart restores
    // them), then the backend destroys the window. A dirty tab too large to
    // snapshot cannot ride along, so it raises the same gate quit uses; here the
    // gate resumes by closing the window instead of quitting.
    const unlistenCloseFlush = win.listen('close-flush-request', () =>
      gate.onCloseFlushRequest(),
    );
    const unlistenMoved = win.onMoved(() => captureBounds());
    const unlistenResized = win.onResized(() => captureBounds());
    // The core needs the tab bar's box wherever it is, and the drag needs to know
    // whether the window is full screen: both follow the size and the pixel ratio.
    const refreshFullscreen = (): void => {
      void win
        .isFullscreen()
        .then((on) => {
          fullscreen = on;
        })
        .catch(() => {});
    };
    const onWindowResize = (): void => {
      refreshFullscreen();
      reportTabBar();
    };
    let ratioQuery: MediaQueryList | null = null;
    const onRatioChange = (): void => {
      reportTabBar();
      watchRatio();
    };
    const watchRatio = (): void => {
      ratioQuery?.removeEventListener('change', onRatioChange);
      ratioQuery = window.matchMedia(
        `(resolution: ${window.devicePixelRatio}dppx)`,
      );
      ratioQuery.addEventListener('change', onRatioChange);
    };
    window.addEventListener('resize', onWindowResize);
    refreshFullscreen();
    watchRatio();
    // When the window regains OS focus, keyboard focus can be left on BODY (the
    // WebView then silently drops keystrokes); hand it back to the active editor
    // unless a dialog or an input field is holding it.
    const unlistenFocus = win.onFocusChanged(({ payload: focused }) => {
      if (focused) {
        focusActiveEditor();
      } else {
        hover = null;
      }
    });
    // Some window of the app came to the front: a file that was open here may
    // have been deleted or moved meanwhile.
    const unlistenAppFocused = win.listen('app-focused', () => {
      void missing.check();
    });
    // A file or folder was renamed: tabs on it follow.
    const unlistenPathsMoved = listen<{ from: string; to: string }>(
      'paths-moved',
      (event) => {
        documentWindow.retargetPaths(event.payload.from, event.payload.to);
        incomingTransfers.retargetPaths(event.payload.from, event.payload.to);
      },
    );
    // Cmd+W (routed from the app menu) closes the active tab, not the window.
    const unlistenMenuClose = win.listen('menu-close', () => closeActive());
    // File/Edit menu accelerators arrive here as a single string payload.
    const unlistenMenuAction = win.listen<string>('menu-action', (event) =>
      runMenuAction(event.payload),
    );
    // Workspace click: focus the tab whose stored tabIndex matches (controller
    // tabs carry tabIndex, which is not the array position after closes/reorders).
    const unlistenSwitchTab = win.listen<number>(
      'workspace-switch-tab',
      (event) => {
        if (missing.tabsLocked()) {
          return;
        }
        const index = documentWindow.tabs.findIndex(
          (t) => t.tabIndex === event.payload,
        );
        if (index !== -1) {
          void documentWindow.switchTo(index, false, true);
        }
      },
    );
    // Workspace context menu → Close Tab: close the tab whose stored tabIndex
    // matches, running the same dirty-confirm flow as its own close button.
    const unlistenCloseTab = win.listen<number>(
      'workspace-close-tab',
      (event) => {
        if (missing.tabsLocked()) {
          return;
        }
        const index = documentWindow.tabs.findIndex(
          (t) => t.tabIndex === event.payload,
        );
        if (index !== -1) {
          void requestCloseTab(index);
        }
      },
    );
    // A sticky note handed over, to a ready window.
    const unlistenOpenConverted = win.listen<{ handoff_id: number }>(
      'open-converted',
      (event) => {
        void openHandoff(event.payload.handoff_id);
      },
    );
    // The tab a handed-over sticky note became, asked for (the note's row of the
    // workspace, the Dock or the Jump List): the window is raised already.
    const unlistenFocusTab = win.listen<{ tab_id: string }>(
      'convert-focus-tab',
      (event) => {
        if (missing.tabsLocked()) {
          return;
        }
        const index = documentWindow.tabs.findIndex(
          (t) => t.id === event.payload.tab_id,
        );
        if (index !== -1) {
          void documentWindow.switchTo(index, false, true);
        }
      },
    );
    // Open a path as a tab in this window. Two producers: the workspace project
    // tree, and the shell handing over a file when the open target is "tab".
    const unlistenOpenFile = win.listen<string>('open-file-here', (event) => {
      void chain.open(async () => {
        try {
          await missing.openFile(event.payload);
        } finally {
          // The callers that collapse an empty window held off while this open
          // waited, so it makes that decision itself.
          if (
            routedOpenLeftEmpty({
              tabCount: documentWindow.tabs.length,
              incoming: documentWindow.incoming.size,
              queuedLeft: documentWindow.queuedLeft,
              opensWaiting: documentWindow.opensWaiting,
              pendingLargeOpen: documentWindow.pendingLargeOpen,
              pendingLongLineOpen: documentWindow.pendingLongLineOpen,
              openFailed: documentWindow.openFailed,
              restoreUnreadable: documentWindow.restoreUnreadable,
            })
          ) {
            void collapseWindow();
          }
        }
      });
    });
    openFileListening = unlistenOpenFile;
    // The project this window's tabs belong to was folded into the one above it.
    const unlistenRebound = listen<{ from: string; to: string }>(
      'project-rebound',
      (event) => {
        documentWindow.project = reboundProject(
          documentWindow.project,
          event.payload.from,
          event.payload.to,
        );
      },
    );
    // A splice rewrote a source file (this window or another): if a large-file
    // viewer of that path is open here, rebuild its stale line index.
    const unlistenSpliced = listen<string>(RANGE_SPLICED_EVENT, (event) => {
      documentWindow.refreshLargeTabs(event.payload);
    });
    // Quit handshake: flush every dirty tab, then ack. Quit stays silent;
    // restore reopens unsaved tabs afterward.
    const unlistenFlush = win.listen('flush-request', () =>
      gate.onFlushRequest(),
    );
    // Companion to `flush-request`: emitted when any window (this one or
    // another) vetoes the quit. The handshake never completes, so undo the
    // latch — `close-flush-request` must work normally again afterward.
    const unlistenFlushCancelled = win.listen('flush-cancelled', () =>
      gate.onFlushCancelled(),
    );

    window.addEventListener('keydown', onKeydown);
    const uninstallPaste = installPasteWindow();
    convertController.attachDoc(documentWindow.convertHost());
    // A tab switch waits for the active editor's IME composition to end.
    documentWindow.endComposition = (): Promise<void> => {
      const view = liveView();
      if (view !== null) {
        return settleViewComposition(view);
      }
      return windowedRef?.endComposition() ?? Promise.resolve();
    };
    documentWindow.windowedPending = (): boolean =>
      windowedRef?.pendingInput() ?? false;
    documentWindow.windowedFlushed = (): Promise<void> =>
      windowedRef?.flushed() ?? Promise.resolve();
    documentWindow.dragHost = {
      navigationLocked: () => missing.navigationLocked(),
      gateVisible: () => gate.visible,
      modalOpen: () =>
        dragModalOpen({
          confirmClose: missing.confirmClose,
          missingItem: missingItem !== null,
          gateVisible: gate.visible,
          windowedError: windowedError !== null,
          otherDialogs,
          boxConflict: documentWindow.rangeBox?.conflict === true,
        }),
      closing: () => gate.closing,
      quitting: () => gate.quitting,
    };
    documentWindow.transferHost = {
      showLock: (id, lock) => editorRef?.showLock(id, lock),
      editorStateOf: (id) => editorRef?.editorStateOf(id) ?? null,
      scrollOf: (id) => editorRef?.scrollOf(id) ?? null,
      viewModeOf: (id) => viewModes.get(id),
      setViewMode: (id, mode) => {
        viewModes.set(id, mode);
      },
      forgetTab: (id) => {
        viewModes.delete(id);
      },
      dropGeometry: () => currentGeometry(),
      modalOpen: () => anyModalOpen,
      closeWindow: () => closeThisWindow(),
    };
    // DEV-only automation hook; dynamic import keeps it out of production.
    if (import.meta.env.DEV) {
      void import('./lib/dev/auto').then((m) =>
        m.installDocumentAuto({
          getTitle: () => title,
          getTabs: () =>
            documentWindow.tabs.map((t, i) => ({
              id: t.id,
              windowed: t.windowed !== undefined,
              converted: t.converted ?? null,
              path: t.path,
              dirty: documentWindow.isDirty(t),
              active: i === documentWindow.activeIndex,
              tabIndex: t.tabIndex,
              order: t.order,
              lineEnding: t.lineEnding,
              hadBom: t.hadBom,
              encoding: t.encoding,
              lossy: t.lossy,
              language: t.language,
              project: documentWindow.project,
            })),
          switchTab: (i: number) => void documentWindow.switchTo(i),
          switchTabNow: (i: number) => {
            documentWindow.activeIndex = i;
          },
          openTab: (p: string) => void documentWindow.openTab(p),
          openTabSettled: (p: string) => documentWindow.openTab(p),
          newTab: () => void documentWindow.newTab(),
          closeActiveTab: () => closeActive(),
          answerCloseConfirm: (choice: 'save' | 'discard' | 'cancel') => {
            if (!missing.confirmClose) {
              return false;
            }
            if (choice === 'save') {
              void missing.confirmSave();
            } else if (choice === 'discard') {
              void missing.confirmDiscard();
            } else {
              missing.cancelClose();
            }
            return true;
          },
          openFailed: () => documentWindow.openFailed,
          toggleLineEnding: () => documentWindow.toggleLineEnding(),
          setEncoding: (label: string) =>
            void documentWindow.setEncoding(label),
          saveActive: (path?: string) => documentWindow.saveActive(path),
          getCursor: () => ({
            line: documentWindow.line,
            col: documentWindow.col,
          }),
          openFind: () => openFind(),
          openFindReplace: () => openFindReplace(),
          findNext: () => findNextMatch(),
          searchPanelOpen: () => isSearchOpen(),
          closeFind: () => closeFind(),
          setSearchInSelection: (on: boolean) => {
            const view = liveView();
            if (view !== null) {
              setSearchInSelection(view, on);
            }
          },
          getSearchInSelection: () => {
            const view = liveView();
            return view !== null && getSearchInSelection(view);
          },
          setDocSelection: (from: number, to: number) => {
            liveView()?.dispatch({ selection: { anchor: from, head: to } });
          },
          getDocSelection: () => {
            const view = liveView();
            if (view === null) {
              return null;
            }
            const main = view.state.selection.main;
            const at = (pos: number): { line: number; col: number } => {
              const line = view.state.doc.lineAt(pos);
              return { line: line.number - 1, col: pos - line.from };
            };
            return { anchor: at(main.anchor), head: at(main.head) };
          },
          getViewMode: () => activeViewMode,
          setViewMode: (m: ViewMode) => setViewMode(m),
          viewModeEntryCount: () => viewModes.size,
          activeContentLength: () => active?.content.length ?? 0,
          getTableCell: (r: number, c: number) => tableRows()[r]?.[c] ?? '',
          setTableCell: (r: number, c: number, v: string) => {
            tableRef?.deselect();
            emitTable(setCell(tableRows(), r, c, v));
          },
          tableDims: () => {
            const rows = tableRows();
            return {
              rows: rows.length,
              cols: rows.length > 0 ? widestRow(rows, 0) : 0,
            };
          },
          insertTableRow: (at: number) => {
            tableRef?.deselect();
            emitTable(insertRow(tableRows(), at));
          },
          deleteTableRow: (at: number) => {
            tableRef?.deselect();
            emitTable(deleteRow(tableRows(), at));
          },
          insertTableCol: (at: number) => {
            tableRef?.deselect();
            emitTable(insertCol(tableRows(), at));
          },
          deleteTableCol: (at: number) => {
            tableRef?.deselect();
            emitTable(deleteCol(tableRows(), at));
          },
          openTableMenu: (r: number, c: number) => {
            // Off-screen rows are scrolled into the window first, so this
            // resolves a frame later; automation polls `tableMenuOpen`.
            void tableRef?.openMenu(r, c);
          },
          tableMenuOpen: () => tableRef?.menuOpen() ?? false,
          selectRow: (r: number) => tableRef?.selectRow(r),
          selectCol: (c: number) => tableRef?.selectCol(c),
          selectAll: () => tableRef?.selectAll(),
          getSelection: () => tableRef?.getSelection() ?? null,
          copySelection: () => tableRef?.copySelection() ?? '',
          clearSelection: () => tableRef?.clearSelection(),
          deselect: () => tableRef?.deselect(),
          setHeaderRow: (on: boolean) => tableRef?.setHeaderRow(on),
          getHeaderRow: () => tableRef?.getHeaderRow() ?? false,
          tableUndo: () => tableUndo(),
          tableRedo: () => tableRedo(),
          largeConfirmVisible: () => documentWindow.pendingLargeOpen !== null,
          largeConfirmAccept: () => documentWindow.confirmLargeOpen(false),
          largeConfirmEdit: () => documentWindow.confirmLargeOpen(true),
          largeConfirmCancel: () => onLargeCancel(),
          longLineActive: () => longLineActive,
          longLineConfirmVisible: () =>
            documentWindow.pendingLongLineOpen !== null,
          longLineFormatAvailable: () =>
            documentWindow.pendingLongLineOpen?.formatAvailable ?? false,
          longLineConfirmAsIs: () => documentWindow.confirmLongLineOpen('asis'),
          longLineConfirmFormat: () =>
            documentWindow.confirmLongLineOpen('format'),
          longLineConfirmSoftWrap: () =>
            documentWindow.confirmLongLineOpen('softwrap'),
          longLineConfirmCancel: () => onLongLineCancel(),
          largeUnlockAvailable: () => activeLargeUnlockAvailable(),
          largeUnlockEdit: () => unlockActiveLarge(),
          isLargeTab: () => documentWindow.activeTab?.large !== undefined,
          largeInfo: () => ({
            size: documentWindow.activeTab?.large?.size ?? 0,
            totalLines: largeStatus.totalLines,
          }),
          largeVisibleFirstLine: () => largeStatus.firstLine,
          largeScrollToLine: (n: number) =>
            largeRef?.scrollToLine(n) ?? Promise.resolve(),
          largeVisibleText: () => largeRef?.visibleText() ?? '',
          largeGotoOpen: () => largeRef?.largeGotoOpen(),
          largeGotoVisible: () => largeRef?.largeGotoVisible() ?? false,
          largeGoto: (line: number) => largeRef?.largeGoto(line),
          largeSearchOpen: () => largeRef?.largeSearchOpen(),
          largeSearchVisible: () => largeRef?.largeSearchVisible() ?? false,
          largeSearch: (query: string, caseSensitive: boolean) =>
            largeRef?.largeSearch(query, caseSensitive),
          largeSearchResults: () => largeRef?.largeSearchResults() ?? [],
          largeSearchDone: () => largeRef?.largeSearchDone() ?? false,
          largeSearchJump: (index: number) => largeRef?.largeSearchJump(index),
          largeSearchClose: () => largeRef?.largeSearchClose(),
          largeSelectRange: (startLine: number, endLine: number) =>
            largeRef?.largeSelectRange(startLine, endLine),
          largeGetRange: () => largeRef?.largeGetRange() ?? null,
          largeRangeEdit: () => largeRef?.largeRangeEdit(),
          largeRangeSaveAs: (path: string) =>
            largeRef?.largeRangeSaveAs(path) ?? Promise.resolve(false),
          rangeBoxVisible: () => documentWindow.rangeBox !== null,
          rangeBoxInfo: () => documentWindow.rangeBoxInfo(),
          rangeBoxDirty: () => documentWindow.rangeBoxDirty(),
          rangeBoxSave: () => documentWindow.rangeBoxSave(),
          rangeBoxCancel: () => documentWindow.rangeBoxCancel(),
          rangeConflictVisible: () => documentWindow.rangeConflictVisible(),
          rangeConflictForce: () => documentWindow.rangeConflictForce(),
          rangeConflictSaveAs: (path: string) =>
            documentWindow.rangeConflictSaveAs(path),
          rangeConflictCancel: () => documentWindow.rangeConflictCancel(),
          windowedConflictSaveAs: (path: string) =>
            documentWindow.windowedConflictSaveAs(path),
          oversizedGateVisible: () => gate.visible,
          oversizedGateSave: () => gate.save(),
          oversizedGateDiscard: () => gate.discard(),
          oversizedGateCancel: () => gate.cancel(),
          windowedOpen: (path: string) => documentWindow.openWindowedTab(path),
          isWindowedTab: () => documentWindow.isWindowedTab(),
          windowedRestoreRescanned: () =>
            documentWindow.windowedRestoreRescanned(),
          windowedInfo: () => {
            const w = documentWindow.activeTab?.windowed;
            const view = windowedRef?.info() ?? null;
            return {
              windowStartLine: view?.windowStartLine ?? 0,
              totalLines: view?.totalLines ?? w?.totalLines ?? 0,
              totalBytes: view?.totalBytes ?? w?.totalBytes ?? 0,
              dirty: w?.dirty ?? false,
            };
          },
          windowedGoto: (line: number) => windowedRef?.goto(line),
          windowedViewGeometry: () => windowedRef?.viewGeometry() ?? null,
          windowedGlobalSel: () => windowedRef?.globalSelection() ?? null,
          windowedEndPos: () => windowedRef?.endPos() ?? Promise.resolve(null),
          windowedReplayLength: () => windowedRef?.replayLength() ?? 0,
          windowedImeState: () => windowedRef?.imeState() ?? null,
          windowedGlobalInfo: () => windowedRef?.globalInfo() ?? null,
          windowedFlushed: () => windowedRef?.flushed() ?? Promise.resolve(),
          windowedIdle: () => windowedRef?.idle() ?? Promise.resolve(true),
          windowedPointerSelect: (offset: number, anchorOffset?: number) =>
            windowedRef?.pointerSelect(offset, anchorOffset) ?? false,
          windowedMarkerClick: (line: number, index: number) =>
            windowedRef?.markerClick(line, index) ?? false,
          windowedSwapKeepsInput: () =>
            windowedRef?.swapKeepsInputNow() ?? false,
          largeWholeFile: () => largeRef?.largeWholeFile() ?? false,
          menuAction: (action: string) => runMenuAction(action),
          largeSelectAllMode: () => settingsState.largeSelectAll,
          setLargeSelectAll: (m: LargeSelectAll) =>
            settingsState.setLargeSelectAll(m),
          windowedTrace: () => windowedRef?.windowedTrace() ?? [],
          windowedCharAt: (line: number, col: number) =>
            windowedRef?.charAt(line, col) ?? null,
          windowedHoldInput: (on: boolean) => windowedRef?.holdInput(on),
          windowedUndo: () => windowedRef?.undo(),
          windowedRedo: () => windowedRef?.redo(),
          windowedSave: () => documentWindow.saveWindowedActive(),
          windowedSaveForce: () => documentWindow.saveWindowedForce(),
          windowedDiscard: () => documentWindow.discardWindowedActive(),
          windowedConflictVisible: () =>
            documentWindow.windowedConflictVisible(),
          convertTabInfo: () => documentWindow.convertTabInfo(),
          setWorkerHighlight: (on: boolean) =>
            settingsState.setWorkerHighlight(on),
          getWorkerHighlight: () => isWorkerHighlightEnabled(),
          workerHighlightActive: () => isWorkerHighlightActive(),
          getLargeOpenMode: () => settingsState.largeOpenMode,
          setLargeOpenMode: (m: LargeOpenMode) =>
            settingsState.setLargeOpenMode(m),
          setOpenTarget: (t: OpenTarget) => settingsState.setOpenTarget(t),
          windowFocusGained: () => focusActiveEditor(),
          missingVisible: () =>
            missingItem === null ? null : tabName(missingItem.path),
          missingButtons: () => buttonsOf(missingMessage()),
          missingSaveAs: (path: string) => missing.saveAs(path),
          missingDiscard: () => missing.discard(),
          conflictButtons: () =>
            buttonsOf(
              documentWindow.rangeBox?.conflict === true
                ? t('doc.rangeConflict.message')
                : t('doc.windowedConflict.message'),
            ),
        }),
      );
    }
    return () => {
      window.removeEventListener('keydown', onKeydown);
      window.removeEventListener('resize', onWindowResize);
      ratioQuery?.removeEventListener('change', onRatioChange);
      void endHover();
      documentWindow.revealSelf = null;
      uninstallPaste();
      convertController.attachDoc(null);
      documentWindow.endComposition = null;
      documentWindow.windowedPending = null;
      documentWindow.windowedFlushed = null;
      documentWindow.dragHost = null;
      documentWindow.transferHost = null;
      documentWindow.transferListening = false;
      void transferListeners.then((unlisten) => {
        for (const off of unlisten) {
          off();
        }
      });
      offEdition();
      unlistenTheme();
      void unlistenChanges.then((u) => u());
      void unlistenThemes.then((u) => u());
      void unlistenLocales.then((u) => u());
      void unlistenCloseFlush.then((u) => u());
      void unlistenMoved.then((u) => u());
      void unlistenResized.then((u) => u());
      void unlistenFocus.then((u) => u());
      void unlistenAppFocused.then((u) => u());
      void unlistenPathsMoved.then((u) => u());
      void unlistenMenuClose.then((u) => u());
      void unlistenMenuAction.then((u) => u());
      void unlistenSwitchTab.then((u) => u());
      void unlistenCloseTab.then((u) => u());
      void unlistenOpenFile.then((u) => u());
      void unlistenOpenConverted.then((u) => u());
      void unlistenFocusTab.then((u) => u());
      void unlistenRebound.then((u) => u());
      void unlistenSpliced.then((u) => u());
      void unlistenFlush.then((u) => u());
      void unlistenFlushCancelled.then((u) => u());
    };
  });
</script>

<svelte:window
  ondragovercapture={onFileDragOver}
  ondropcapture={onFileDrop}
  onkeydown={onWindowKeydown}
  onblur={() => cancelDrag('blur')}
/>
<div class={['app', { 'tab-held': dragState.phase !== 'idle' }]}>
  <div
    class="tabbar"
    role="tablist"
    bind:this={tabbarEl}
    bind:offsetHeight={tabbarHeight}
  >
    {#each documentWindow.tabs as tab, i (tab.id)}
      {const lock = $derived(largeLock(tab))}
      <div
        class={[
          'tab',
          {
            active: i === documentWindow.activeIndex,
            dragged:
              dragState.phase === 'dragging' &&
              i === dragState.index &&
              dragState.overBar,
            dim:
              tab.transferring === true ||
              (dragState.phase === 'dragging' &&
                i === dragState.index &&
                !dragState.overBar),
            sliding:
              hoverShown ||
              (dragState.phase === 'dragging' &&
                dragState.overBar &&
                i !== dragState.index),
          },
        ]}
        role="tab"
        tabindex="-1"
        aria-selected={i === documentWindow.activeIndex}
        title={tab.path}
        style:transform={tabTransform(i)}
        onpointerdown={(e) => onTabPointerDown(e, i)}
        onpointermove={onTabPointerMove}
        onpointerup={onTabPointerUp}
        onpointercancel={() => cancelDrag('pointercancel')}
        onlostpointercapture={() => cancelDrag('lostcapture')}
        ondragstart={(e) => e.preventDefault()}
        onclick={() => onTabClick(i)}
        onkeydown={(e) => {
          if (e.key === 'Enter' && tabBarAllowed('switch', rangeBoxOpen)) {
            void documentWindow.switchTo(i, false, true);
          }
        }}
      >
        {#if lock !== null || tab.readOnlyFile}
          <!-- Read-only status badge (a padlock BEFORE the name). For a large
               file the pencil after the name is the action that lifts it, and
               both disappear once the tab is unlocked into editing; a file the
               filesystem marks read-only gets the badge alone, because there is
               no such action to offer -- that lock is lifted outside the app.
               Carries its own tooltip so hovering it never surfaces the tab's
               file-path title. -->
          {const readonlyLabel = $derived(
            lock !== null ? t('doc.tab.readonly') : t('doc.lock.readOnlyFile'),
          )}
          <span
            class="tab-readonly"
            title={readonlyLabel}
            role="img"
            aria-label={readonlyLabel}
          >
            <svg
              viewBox="0 0 24 24"
              width="11"
              height="11"
              fill="none"
              stroke="currentColor"
              stroke-width="2"
              stroke-linecap="round"
              stroke-linejoin="round"
            >
              <rect x="5" y="11" width="14" height="9" rx="2" />
              <path d="M8 11V8a4 4 0 0 1 8 0v3" />
            </svg>
          </span>
        {/if}
        <span class="tab-name">{tabName(tab.path)}</span>
        {#if documentWindow.isDirty(tab)}
          <span class="tab-dirty" title={t('doc.tab.unsaved')}>•</span>
        {/if}
        {#if lock !== null && editionUi(isLite()).largeUnlock}
          <button
            class={['tab-lock', { disabled: lock.disabled }]}
            title={lock.title}
            aria-label={lock.title}
            disabled={lock.disabled}
            onpointerdown={(e) => {
              if (keepsBoxFocus(rangeBoxOpen)) {
                e.preventDefault();
              }
              e.stopPropagation();
            }}
            onclick={(e) => {
              e.stopPropagation();
              if (tabBarAllowed('unlock', rangeBoxOpen)) {
                void unlockTab(i);
              }
            }}
          >
            <!-- Pencil = "start editing" (an action, matching the 編輯 tooltip);
                 disabled states add a slash across it. A padlock read as a
                 status ("locked"), not as the action this button performs. -->
            <svg
              viewBox="0 0 24 24"
              width="12"
              height="12"
              fill="none"
              stroke="currentColor"
              stroke-width="2"
              stroke-linecap="round"
              stroke-linejoin="round"
            >
              <path d="M17 3a2.8 2.8 0 0 1 4 4L7.5 20.5 3 22l1.5-4.5Z" />
              {#if lock.disabled}
                <path d="M2 2l20 20" />
              {/if}
            </svg>
          </button>
        {/if}
        <button
          class="tab-close"
          title={t('doc.tab.close')}
          aria-label={t('doc.tab.close')}
          onpointerdown={(e) => {
            if (keepsBoxFocus(rangeBoxOpen)) {
              e.preventDefault();
            }
            e.stopPropagation();
          }}
          onclick={(e) => {
            e.stopPropagation();
            void requestCloseTab(i);
          }}
        >
          <svg
            viewBox="0 0 24 24"
            width="11"
            height="11"
            fill="none"
            stroke="currentColor"
            stroke-width="2.4"
            stroke-linecap="round"
          >
            <path d="M6 6l12 12M18 6L6 18" />
          </svg>
        </button>
      </div>
    {/each}
    <button
      class="tab-new"
      title={t('doc.tab.new')}
      aria-label={t('doc.tab.new')}
      onpointerdown={(e) => {
        if (keepsBoxFocus(rangeBoxOpen)) {
          e.preventDefault();
        }
      }}
      onclick={() => {
        if (tabBarAllowed('new', rangeBoxOpen)) {
          void documentWindow.newTab();
        }
      }}
    >
      <svg
        viewBox="0 0 24 24"
        width="13"
        height="13"
        fill="none"
        stroke="currentColor"
        stroke-width="2.4"
        stroke-linecap="round"
      >
        <path d="M12 5v14M5 12h14" />
      </svg>
    </button>
  </div>
  {#if hover !== null && hover.ghost !== null && hoverShown}
    <!-- The tab of another window's follow, drawn in the gap under the pointer. It
         is outside the bar, and not a tab for its geometry. -->
    <div
      class="tab-ghost"
      aria-hidden="true"
      style:left="{hover.ghost.left}px"
      style:top="{hover.ghost.top}px"
      style:width="{hover.width}px"
      style:height="{hover.ghost.height}px"
    >
      <span class="tab-name">{hover.ghost.title}</span>
    </div>
  {/if}

  <main class="body">
    {#if documentWindow.ready && active !== null && active.windowed !== undefined}
      {#key active.windowed.sessionId}
        <WindowedEditor
          bind:this={windowedRef}
          sessionId={active.windowed.sessionId}
          initialTotalLines={active.windowed.totalLines}
          initialTopLine={remountTopLine(
            documentWindow.viewTopLine(active.id),
            active.windowed.initialLine,
          )}
          initialCaret={documentWindow.viewCaret(active.id)}
          insertLineEnding={active.insertLineEnding}
          ondetectending={(style) => {
            const t = documentWindow.activeTab;
            return documentWindow.windowedEndingDetected(
              t?.windowed?.sessionId ?? -1,
              style,
            );
          }}
          dark={settingsState.isDark}
          fontSize={settingsState.editorFontSize}
          fontFamily={settingsState.editorFontFamily}
          wordWrap={settingsState.editorWordWrap}
          lineNumbers={settingsState.editorLineNumbers}
          modalOpen={anyModalOpen}
          frozen={active.transferring === true}
          onapplied={(sessionId, totalBytes, totalLines, clean, generation) =>
            documentWindow.windowedApplied(
              sessionId,
              totalBytes,
              totalLines,
              clean,
              generation,
            )}
          onstatus={(info) => {
            documentWindow.setCursor(info.line, info.col);
            documentWindow.windowedTopLineChanged(info.windowStartLine);
            const t = documentWindow.activeTab;
            if (t?.windowed !== undefined) {
              documentWindow.setViewCaret(t.id, info.line, info.col);
            }
          }}
          ontopline={(line) => {
            const t = documentWindow.activeTab;
            if (t?.windowed !== undefined) {
              documentWindow.setViewTopLine(t.id, line);
            }
          }}
          onerror={(message) => (windowedError = message)}
          gate={documentWindow.windowedGate(active.windowed.sessionId)}
          runop={(id, run, changed) =>
            documentWindow.runWindowedOp(id, run, changed)}
        />
      {/key}
    {:else if documentWindow.ready && active !== null && active.large !== undefined}
      {#key `${active.id}:${documentWindow.largeReloadSeq}`}
        <LargeFileView
          bind:this={largeRef}
          tabId={active.id}
          initialTopLine={remountTopLine(
            documentWindow.viewTopLine(active.id),
            undefined,
          )}
          indexRef={documentWindow.largeIndex(active.id)}
          onindexchange={(id, ref) => documentWindow.setLargeIndex(id, ref)}
          ontopline={(line) => {
            const t = documentWindow.activeTab;
            if (t?.large !== undefined) {
              documentWindow.setViewTopLine(t.id, line);
            }
          }}
          path={active.path}
          size={active.large.size}
          fontSize={settingsState.editorFontSize}
          fontFamily={settingsState.editorFontFamily}
          onstatus={(s) => (largeStatus = s)}
          ondetectending={(style) =>
            documentWindow.largeEndingDetected(active?.path ?? '', style)}
          onextract={(info) => {
            const active = documentWindow.activeTab;
            return active !== null
              ? documentWindow.openRangeBox(active, info)
              : Promise.resolve(null);
          }}
          onsaverange={(info) => {
            const active = documentWindow.activeTab;
            return active !== null
              ? documentWindow.saveRangeAs(active.path, info)
              : Promise.resolve(false);
          }}
          onindexerror={() => (indexFailed = active?.path ?? null)}
        />
      {/key}
    {/if}
    <!-- A `windowedRestore` tab with neither `windowed` nor `large` set yet is
         mid lazy-restore (see `beginWindowedRestore`): it is not ordinary, so
         the editor stays hidden and nothing else renders for it.
         The ordinary editor stays mounted while a windowed or large tab is
         active (hidden, not unmounted) so every ordinary tab keeps its caret,
         scroll and undo history; its props follow the held tab, never the
         active one. -->
    {#if heldTab !== null}
      {const held = $derived(heldTab)}
      <div
        bind:this={editorSlot}
        class={['editor-slot', { hidden: !activeOrdinary }]}
        inert={!activeOrdinary}
      >
        <DocumentEditor
          bind:this={editorRef}
          activeId={held.id}
          content={held.content}
          language={effectiveLanguage(held.language)}
          dark={settingsState.isDark}
          fontSize={settingsState.editorFontSize}
          fontFamily={settingsState.editorFontFamily}
          wordWrap={settingsState.editorWordWrap}
          lineNumbers={settingsState.editorLineNumbers}
          modalOpen={anyModalOpen}
          hidden={!activeOrdinary}
          overlay={overlayShown}
          {openIds}
          reloadSeq={documentWindow.reloadSeq}
          reloadTarget={documentWindow.reloadTargetId}
          onchange={(v) => documentWindow.updateContentById(held.id, v)}
          oncontentof={(id, v) => documentWindow.updateContentById(id, v)}
          lineEndingOf={(id) =>
            documentWindow.tabs.find((t) => t.id === id)?.lineEnding === 'CRLF'
              ? '\r\n'
              : '\n'}
          onselection={(line, col) => {
            if (activeOrdinary) {
              documentWindow.setCursor(line, col);
            }
          }}
          onview={(v) => (heldView = v)}
          takeSeed={(id) => documentWindow.takeSeed(id)}
          onseeded={(id, doc) => documentWindow.seededDoc(id, doc)}
          onlongline={(on) => (longLineActive = on)}
        />
      </div>
    {/if}
    {#if activeOrdinary && active !== null}
      {#if showJson}
        <div class="table-overlay">
          <JsonView
            bind:this={jsonRef}
            doc={active.content}
            dark={settingsState.isDark}
          />
        </div>
      {/if}
      {#if showXml}
        <div class="table-overlay">
          <XmlView
            bind:this={xmlRef}
            doc={active.content}
            dark={settingsState.isDark}
          />
        </div>
      {/if}
      {#if showMarkdown}
        <div class="table-overlay">
          <!-- Keyed on the tab for the same reason as the table: the scroll
               container is otherwise shared and a new tab would inherit
               wherever the previous one was left. -->
          {#key active.id}
            <MarkdownView
              bind:this={markdownRef}
              doc={active.content}
              dark={settingsState.isDark}
              baseDir={previewBaseDir}
              {registeredBase}
            />
          {/key}
        </div>
      {/if}
      {#if showTable && activeDelimiter !== null}
        <div class="table-overlay">
          <!-- Keyed on the tab: one instance per document. The scroll container
               is otherwise shared, so a new tab inherited wherever the previous
               one was left — opening a short file right after scrolling a long
               one landed at its bottom. Remounting also makes the header-row
               toggle per-tab, which is what it always claimed to be. -->
          {#key active.id}
            <TableView
              bind:this={tableRef}
              content={active.content}
              delimiter={activeDelimiter}
              dark={settingsState.isDark}
              editable={tableEditable}
              onchange={(changes) => applyTableEdit(changes)}
              onundo={tableUndo}
              onredo={tableRedo}
              oncursor={(row, col) => documentWindow.setCursor(row, col)}
            />
          {/key}
        </div>
      {/if}
    {/if}
  </main>

  {#if active !== null}
    <StatusBar
      lineEnding={active.lineEnding}
      fixedFormat={active.windowed !== undefined}
      hadBom={active.hadBom}
      encoding={active.encoding}
      encodings={ENCODINGS}
      lossy={active.lossy}
      language={effectiveLanguage(active.language)}
      languages={availableLanguageNames()}
      line={documentWindow.line}
      col={documentWindow.col}
      {modeOptions}
      viewMode={activeViewMode}
      large={largeBar}
      longLine={longLineStatus}
      onlineending={(ending) => documentWindow.setLineEnding(ending)}
      onencoding={(label) => documentWindow.setEncoding(label)}
      onlanguage={(name) => documentWindow.setActiveLanguage(name)}
      onviewmode={(mode) => switchViewMode(mode)}
    />
  {/if}

  {#if documentWindow.rangeBox !== null}
    <RangeEditBox
      box={documentWindow.rangeBox}
      top={tabbarHeight}
      dark={settingsState.isDark}
      fontSize={settingsState.editorFontSize}
      fontFamily={settingsState.editorFontFamily}
      wordWrap={settingsState.editorWordWrap}
      lineNumbers={settingsState.editorLineNumbers}
      onchange={(content) => documentWindow.rangeBoxEdited(content)}
      onsave={async () => {
        await documentWindow.rangeBoxSave();
      }}
      oncancel={() => documentWindow.rangeBoxCancel()}
      onview={(v) => (boxView = v)}
    />
  {/if}

  {#if missing.confirmClose}
    <ConfirmModal
      message={t('dialog.saveBeforeClose')}
      primaryLabel={t('common.save')}
      secondaryLabel={t('dialog.dontSave')}
      cancelLabel={t('common.cancel')}
      onprimary={() => missing.confirmSave()}
      onsecondary={() => missing.confirmDiscard()}
      oncancel={() => missing.cancelClose()}
    />
  {/if}

  {#if documentWindow.openFailed !== null}
    <!-- No primary button: there is no action to offer, only the fact that the
         file was not opened. Reported rather than swallowed — a failed open
         used to present as a blank document. -->
    <ConfirmModal
      message={t('doc.openFailed', {
        name: tabName(documentWindow.openFailed),
      })}
      cancelLabel={t('common.close')}
      oncancel={onOpenFailedClose}
    />
  {/if}

  {#if documentWindow.discardFailed !== null}
    <!-- Report only: the tab was left as it was. -->
    <ConfirmModal
      message={t('doc.discardFailed', {
        name: documentWindow.discardFailed.name,
        error: documentWindow.discardFailed.error,
      })}
      cancelLabel={t('common.close')}
      oncancel={() => documentWindow.dismissDiscardFailed()}
    />
  {/if}

  {#if documentWindow.restoreUnreadable.length > 0}
    <!-- Report only, like the failed open above: the files were not reopened. -->
    <ConfirmModal
      message={t('doc.restoreUnreadable', {
        names: documentWindow.restoreUnreadable.map(tabName).join(', '),
      })}
      cancelLabel={t('common.close')}
      oncancel={onRestoreUnreadableClose}
    />
  {/if}

  {#if documentWindow.encodingFailed !== null}
    <!-- Report only, like the failed open above: the tab keeps its previous
         content and encoding, there is only the fact to show. -->
    <ConfirmModal
      message={t('doc.encodingFailed', {
        name: tabName(documentWindow.encodingFailed),
      })}
      cancelLabel={t('common.close')}
      oncancel={onEncodingFailedClose}
    />
  {/if}

  {#if revealFailed !== null}
    <!-- Report only, like the failed open above: there is no action to offer
         once the file is gone from where the tab remembers it. -->
    <ConfirmModal
      message={t('doc.revealFailed', { name: tabName(revealFailed) })}
      cancelLabel={t('common.close')}
      oncancel={() => (revealFailed = null)}
    />
  {/if}

  {#if indexFailed !== null}
    <!-- Report only: the scan already failed in the background, there is
         nothing to retry from here. Line count and jump-to-line stay
         unavailable for this tab. -->
    <ConfirmModal
      message={t('large.index.failed', { name: tabName(indexFailed) })}
      cancelLabel={t('common.close')}
      oncancel={() => (indexFailed = null)}
    />
  {/if}

  {#if pendingLarge !== null}
    <ConfirmModal
      message={largeMessage}
      primaryLabel={t('settings.general.largeOpenModeView')}
      secondaryLabel={largeCanEdit
        ? t('settings.general.largeOpenModeEdit')
        : undefined}
      cancelLabel={t('common.cancel')}
      onprimary={() => documentWindow.confirmLargeOpen(false)}
      onsecondary={largeCanEdit
        ? () => documentWindow.confirmLargeOpen(true)
        : undefined}
      oncancel={onLargeCancel}
    />
  {/if}

  {#if pendingLongLine !== null}
    <ConfirmModal
      message={t('doc.longLine.confirm', {
        name: tabName(pendingLongLine.path),
      })}
      primaryLabel={t('doc.longLine.openAsIs')}
      secondaryLabel={pendingLongLine.formatAvailable
        ? t('doc.longLine.format')
        : undefined}
      tertiaryLabel={t('doc.longLine.softWrap')}
      cancelLabel={t('common.cancel')}
      onprimary={() => documentWindow.confirmLongLineOpen('asis')}
      onsecondary={pendingLongLine.formatAvailable
        ? () => documentWindow.confirmLongLineOpen('format')
        : undefined}
      ontertiary={() => documentWindow.confirmLongLineOpen('softwrap')}
      oncancel={onLongLineCancel}
    />
  {/if}

  {#if documentWindow.rangeBox?.conflict === true}
    <!-- No "write anyway" once the source is gone: it would not be rewritten
         but made again. -->
    <ConfirmModal
      message={t('doc.rangeConflict.message')}
      primaryLabel={documentWindow.rangeBox.missing
        ? undefined
        : t('doc.conflict.writeAnyway')}
      secondaryLabel={t('doc.conflict.saveAsNew')}
      cancelLabel={t('common.cancel')}
      onprimary={async () => {
        await documentWindow.rangeConflictForce();
      }}
      onsecondary={async () => {
        await documentWindow.rangeConflictSaveAs();
      }}
      oncancel={() => documentWindow.rangeConflictCancel()}
    />
  {/if}

  {#if documentWindow.windowedConflict !== null}
    <ConfirmModal
      message={t('doc.windowedConflict.message')}
      primaryLabel={documentWindow.windowedConflict.missing === true
        ? undefined
        : t('doc.conflict.writeAnyway')}
      secondaryLabel={t('doc.conflict.saveAsNew')}
      cancelLabel={t('common.cancel')}
      onprimary={async () => {
        await documentWindow.windowedConflictForce();
      }}
      onsecondary={async () => {
        await documentWindow.windowedConflictSaveAs();
      }}
      oncancel={() => documentWindow.windowedConflictCancel()}
    />
  {/if}

  {#if windowedError !== null}
    <div class="windowed-error" role="alert">
      <span>{windowedError}</span>
      <button
        class="windowed-error-close"
        title={t('common.close')}
        aria-label={t('common.close')}
        onclick={() => (windowedError = null)}
      >
        ×
      </button>
    </div>
  {/if}

  {#if gate.visible}
    <ConfirmModal
      message={t(
        gate.reason === 'rangeBox'
          ? 'doc.rangeBox.unsaved'
          : gate.reason === 'unwritable'
            ? 'doc.snapshotFailed.message'
            : 'doc.oversized.message',
      )}
      primaryLabel={t('common.save')}
      secondaryLabel={t('doc.oversized.discard')}
      cancelLabel={t('common.cancel')}
      onprimary={async () => {
        await gate.save();
      }}
      onsecondary={async () => {
        await gate.discard();
      }}
      oncancel={() => gate.cancel()}
    />
  {/if}

  {#if missingItem !== null}
    <!-- Answered through its two buttons only: the tab keeps its unsaved
         content, and a save dialog that is cancelled comes back here, so the
         tab can never be written to the path that is gone. -->
    <ConfirmModal
      dismissable={false}
      message={t('doc.missing.message', { name: tabName(missingItem.path) })}
      primaryLabel={t('doc.missing.saveAs')}
      secondaryLabel={t('doc.missing.discard')}
      onprimary={async () => {
        await missing.saveAs();
      }}
      onsecondary={() => missing.discard()}
    />
  {/if}

  <ConvertDialogs />

  {#if documentWindow.saveFailed !== null}
    <!-- Report only, and deliberately the last dialog in this section. Every
         ConfirmModal carries the same z-index, so DOM order alone decides which
         one is on top, and a failure reported from underneath the write-back
         conflict dialogs was invisible: the user saw the same conflict again
         with no word of why. The tab is left dirty by the caller either way, so
         there is nothing to offer beyond acknowledging the failure and
         returning to whatever is still open behind it. -->
    <ConfirmModal
      message={documentWindow.saveFailed.error === READ_ONLY_DESTINATION
        ? t('doc.saveReadOnly', {
            name: tabName(documentWindow.saveFailed.path),
          })
        : t('doc.saveFailed', {
            name: tabName(documentWindow.saveFailed.path),
            error: documentWindow.saveFailed.error,
          })}
      cancelLabel={t('common.close')}
      oncancel={() => documentWindow.dismissSaveFailed()}
    />
  {/if}
</div>

<style>
  .app {
    position: relative;
    display: flex;
    flex-direction: column;
    height: 100vh;
    overflow: hidden;
    --modal-surface: var(--bg);
    --modal-fg: var(--fg);
    --modal-accent: var(--accent);
    --modal-border: var(--topbar-border);
    --modal-hover: var(--topbar-border);
  }
  /* A held tab owns the pointer: nothing under it shows its own cursor. */
  .app.tab-held,
  .app.tab-held :global(*) {
    cursor: default !important;
  }
  .tabbar {
    display: flex;
    align-items: stretch;
    flex: 0 0 auto;
    height: 30px;
    overflow-x: auto;
    overflow-y: hidden;
    border-bottom: 1px solid var(--topbar-border);
    scrollbar-width: thin;
    user-select: none;
    -webkit-user-select: none;
  }
  .tab,
  .tab-ghost {
    display: flex;
    align-items: center;
    gap: 0.3rem;
    padding: 0 0.4rem 0 0.7rem;
    max-width: 200px;
    border-right: 1px solid var(--topbar-border);
    font-size: 0.78rem;
    white-space: nowrap;
    cursor: default;
    opacity: 0.7;
  }
  /* The tab of another window's follow, over the gap it opened. */
  .tab-ghost {
    position: absolute;
    z-index: 2;
    box-sizing: border-box;
    max-width: none;
    background: var(--topbar-border);
    opacity: 1;
    pointer-events: none;
  }
  .tab:hover {
    opacity: 0.9;
  }
  .tab.active {
    opacity: 1;
    background: var(--topbar-border);
  }
  /* Over the own tab bar the pressed tab follows the pointer and the others
     slide aside; elsewhere it stays in its slot, dimmed. */
  .tab.dragged {
    position: relative;
    z-index: 1;
    opacity: 1;
    background: var(--topbar-border);
  }
  .tab.sliding {
    transition: transform 0.12s ease;
  }
  .tab.dim {
    opacity: 0.35;
  }
  .tab-name {
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .tab-dirty {
    color: #e0a500;
    font-size: 1rem;
    line-height: 1;
  }
  /* Padlock on a read-only large-file tab: click unlocks the file for in-place
     editing. Dimmed and non-clickable when editing is unavailable (oversized or
     non-UTF-8). Disappears once the tab is unlocked (it looks like any tab then). */
  .tab-lock {
    display: flex;
    align-items: center;
    justify-content: center;
    width: 16px;
    height: 16px;
    padding: 0;
    border: none;
    background: none;
    color: inherit;
    opacity: 0.65;
    cursor: default;
  }
  .tab-lock:hover:not(:disabled) {
    opacity: 1;
    color: var(--accent);
  }
  .tab-lock:disabled {
    opacity: 0.3;
  }
  /* Read-only status badge before the tab name. Receives pointer events so its
     own 唯讀 tooltip shows instead of the tab's file-path title. */
  .tab-readonly {
    display: flex;
    align-items: center;
    opacity: 0.55;
  }
  .tab-close {
    display: flex;
    align-items: center;
    justify-content: center;
    width: 16px;
    height: 16px;
    padding: 0;
    border: none;
    border-radius: 50%;
    background: none;
    color: inherit;
    opacity: 0.6;
    cursor: default;
  }
  .tab-close:hover {
    opacity: 1;
    color: var(--danger);
    background: rgba(127, 127, 127, 0.3);
  }
  .tab-new {
    display: flex;
    align-items: center;
    justify-content: center;
    flex: 0 0 auto;
    width: 30px;
    padding: 0;
    border: none;
    background: none;
    color: inherit;
    opacity: 0.6;
    cursor: default;
  }
  .tab-new:hover {
    opacity: 1;
    background: rgba(127, 127, 127, 0.3);
  }
  /* Keeps the editors' own layers under the window's dialogs. */
  .body {
    position: relative;
    isolation: isolate;
    flex: 1 1 auto;
    min-height: 0;
  }
  .editor-slot {
    position: absolute;
    inset: 0;
  }
  /* Kept in layout (not display: none) so the hidden editor keeps its scroll
     position and measurements. */
  .editor-slot.hidden {
    visibility: hidden;
  }
  /* The table view overlays the (still-mounted) CodeMirror editor so its
     per-tab state survives a view toggle. */
  .table-overlay {
    position: absolute;
    inset: 0;
    z-index: 1;
  }
  /* Locked-editor banner: a windowed apply/read failed, so the buffer no longer
     matches the file. Docked at the top, above the editor. */
  .windowed-error {
    position: absolute;
    top: 34px;
    left: 8px;
    right: 8px;
    z-index: 4;
    display: flex;
    align-items: center;
    gap: 0.6rem;
    padding: 0.5rem 0.7rem;
    border: 1px solid var(--danger);
    border-radius: 6px;
    background: var(--bg);
    color: var(--danger);
    font-size: 0.8rem;
    box-shadow: 0 4px 16px rgba(0, 0, 0, 0.25);
  }
  .windowed-error span {
    flex: 1 1 auto;
  }
  .windowed-error-close {
    flex: 0 0 auto;
    border: none;
    background: none;
    color: inherit;
    font-size: 1rem;
    line-height: 1;
    cursor: default;
  }
</style>
