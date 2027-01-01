<script lang="ts">
  // Copyright © 2026 - 2027 Lonshaus
  // SPDX-License-Identifier: GPL-3.0-only

  import { onMount, untrack } from 'svelte';
  import {
    settingsState,
    snapshotDirErrorText,
    type LargeOpenMode,
    type LargeSelectAll,
    type OpenTarget,
  } from './lib/state/settings.svelte';
  import { platform } from './lib/state/platform.svelte';
  import { revealWhenThemed } from './lib/util/reveal';
  import LoadProblems from './lib/LoadProblems.svelte';
  import { applyTheme, applyChrome } from './lib/theme/applyTheme';
  import { themeRegistry } from './lib/theme/themeRegistry.svelte';
  import ThemePreview from './lib/theme/ThemePreview.svelte';
  import { THEME_COLOR_FIELDS, type Theme } from './lib/theme/themes';
  import type { InterfaceMode } from './lib/theme/chrome';
  import { getColor, setColor } from './lib/theme/themeColor';
  import { open, save, ask } from '@tauri-apps/plugin-dialog';
  import { debounce } from './lib/util/debounce';
  import { marquee } from './lib/util/marquee';
  import { recordAccelerator, formatKeyDisplay } from './lib/util/accelerator';
  import {
    shortcutsState,
    type ShortcutRow,
  } from './lib/state/shortcuts.svelte';
  import {
    groupShortcutRows,
    recorderScope,
    shownOtherGroups,
  } from './lib/util/shortcutRows';
  import {
    rejectionMessage,
    setErrorMessage,
    type ShortcutMessage,
  } from './lib/util/shortcutMessages';
  import {
    FONT_CANDIDATES,
    availableFonts,
    dropdownFontFamilies,
    filterInstalledFonts,
    makeCanvasMeasurer,
    pickableFontFamilies,
  } from './lib/util/font';
  import { invoke } from '@tauri-apps/api/core';
  import { clampSize, fontChoices } from './lib/sticky/format';
  import { getCurrentWindow } from '@tauri-apps/api/window';
  import { nativeFieldHistory, nativeSelectAll } from './lib/util/menuBar';
  import { ENCODINGS, type LineEnding } from './lib/util/text';
  import { t, type I18nKey } from './lib/i18n';
  import { BUILTIN_IDS, BUILTIN_LABELS } from './lib/i18n/locale';
  import { localeRegistry } from './lib/i18n/localeRegistry.svelte';
  import LocaleEditor from './lib/i18n/LocaleEditor.svelte';
  import { isLite } from './lib/state/edition.svelte';
  import { installPasteWindow, pasteEnv } from './lib/util/pasteEnv';
  import { fieldPaste } from './lib/util/pasteRouting';
  import {
    editionUi,
    editorTabsFor,
    shownEditorTab,
    type EditorTab,
  } from './lib/util/editionUi';

  type Section = 'sticky' | 'editor' | 'shortcuts' | 'general' | 'language';
  // The editor section has two sub-tabs: its own settings, and the theme editor
  // (a theme only colors the editor, so it belongs here, not a top-level tab).
  // Lite has no theme editor, so no sub-tabs.
  // Theme colors only the editor surface, so the color editor drops the
  // interface chrome group (that is the interface mode's job now).
  const COLOR_GROUPS = ['editor', 'syntax'] as const;
  // Labels resolve through `t()` in the template, so section/theme/language
  // rows carry a stable id plus their dictionary key (never a captured string),
  // keeping every label reactive to a live language change.
  const SECTIONS: { id: Section; key: I18nKey }[] = [
    { id: 'general', key: 'settings.section.general' },
    { id: 'sticky', key: 'settings.section.sticky' },
    { id: 'editor', key: 'settings.section.editor' },
    { id: 'shortcuts', key: 'settings.section.shortcuts' },
    { id: 'language', key: 'settings.section.language' },
  ];
  // Sub-tabs of the editor section (reusing the General label for the first).
  const EDITOR_TAB_KEYS: Record<EditorTab, I18nKey> = {
    general: 'settings.section.general',
    theme: 'settings.editor.tabTheme',
  };
  // Interface (chrome) appearance options, shown in the General section.
  const INTERFACE_MODES: { id: InterfaceMode; key: I18nKey }[] = [
    { id: 'system', key: 'settings.interface.system' },
    { id: 'light', key: 'settings.theme.light' },
    { id: 'dark', key: 'settings.theme.dark' },
  ];

  let section = $state<Section>('general');
  let editorTab = $state<EditorTab>('general');
  // What the edition has of this window; read in the template so a license
  // change shows or hides it live.
  const ui = $derived(editionUi(isLite()));
  const editorTabs = $derived(editorTabsFor(isLite()));
  const shownTab = $derived(shownEditorTab(editorTab, isLite()));
  // Shortcut recorder state: the row being recorded, the last message and the
  // row it belongs to, and whether the read-only key list is open.
  let recordingId = $state<string | null>(null);
  let notice = $state<{ id: string; message: ShortcutMessage } | null>(null);
  let otherExpanded = $state(false);
  const shortcutGroups = $derived(groupShortcutRows(shortcutsState.rows));

  let snapshotDirError = $state('');
  // Windows-only row, and only on builds where the Default apps deep link
  // understands its app parameter. The Rust check answers false everywhere
  // else, so this stays false and the row never renders.
  let defaultAppsSupported = $state(false);
  // A small in-app choice dialog (message + arbitrary buttons), used for the
  // two snapshot-folder-switch prompts below: `ask()`'s system dialog only
  // ever offers OK/Cancel, and these need three and four labeled choices.
  // Mirrors the modal-overlay/modal-card mechanism already used for "save as
  // new theme" above.
  let choiceModal = $state<{
    titleKey: I18nKey;
    titleParams: Record<string, string | number> | undefined;
    bodyKey: I18nKey | undefined;
    bodyParams: Record<string, string | number> | undefined;
    buttons: { id: string; labelKey: I18nKey }[];
    resolve: (id: string) => void;
  } | null>(null);

  function askChoice(
    titleKey: I18nKey,
    buttons: { id: string; labelKey: I18nKey }[],
    options?: {
      titleParams?: Record<string, string | number>;
      bodyKey?: I18nKey;
      bodyParams?: Record<string, string | number>;
    },
  ): Promise<string> {
    return new Promise((resolve) => {
      choiceModal = {
        titleKey,
        titleParams: options?.titleParams,
        bodyKey: options?.bodyKey,
        bodyParams: options?.bodyParams,
        buttons,
        resolve,
      };
    });
  }

  function answerChoice(id: string): void {
    choiceModal?.resolve(id);
    choiceModal = null;
  }
  /** Switch the active snapshot folder to `dir` (null = default location),
   *  asking first when the current folder actually has something to lose. */
  async function switchSnapshotDir(dir: string | null): Promise<void> {
    try {
      snapshotDirError = '';
      const preview = await settingsState.previewSnapshotDirMove(dir);
      if (preview.sourceCount === 0) {
        // Nothing to strand: switch straight away, no prompt.
        await settingsState.setSnapshotDir(dir, true, 'source');
        return;
      }
      const first = await askChoice(
        'settings.general.snapshotMoveTitle',
        [
          { id: 'move', labelKey: 'settings.general.snapshotMoveConfirm' },
          { id: 'skip', labelKey: 'settings.general.snapshotMoveSkip' },
          { id: 'cancel', labelKey: 'common.cancel' },
        ],
        {
          bodyKey: 'settings.general.snapshotMoveBody',
          bodyParams: { count: preview.sourceCount },
        },
      );
      if (first === 'cancel') {
        return;
      }
      if (first === 'skip') {
        await settingsState.setSnapshotDir(dir, false, 'source');
        return;
      }
      let policy: 'source' | 'dest' | 'both' = 'source';
      if (preview.collisionCount > 0) {
        const resolved = await askChoice(
          'settings.general.snapshotCollisionTitle',
          [
            {
              id: 'source',
              labelKey: 'settings.general.snapshotCollisionSource',
            },
            { id: 'dest', labelKey: 'settings.general.snapshotCollisionDest' },
            { id: 'both', labelKey: 'settings.general.snapshotCollisionBoth' },
            { id: 'cancel', labelKey: 'common.cancel' },
          ],
          { titleParams: { count: preview.collisionCount } },
        );
        if (resolved === 'cancel') {
          return;
        }
        policy = resolved as 'source' | 'dest' | 'both';
      }
      await settingsState.setSnapshotDir(dir, true, policy);
    } catch (err) {
      snapshotDirError = snapshotDirErrorText(err, t);
    }
  }

  async function chooseSnapshotDir(): Promise<void> {
    const picked = await open({ directory: true, multiple: false });
    if (typeof picked !== 'string') {
      return;
    }
    await switchSnapshotDir(picked);
  }

  async function resetSnapshotDir(): Promise<void> {
    await switchSnapshotDir(null);
  }

  function onRecorderKeydown(e: KeyboardEvent, row: ShortcutRow): void {
    e.preventDefault();
    const button = e.currentTarget as HTMLButtonElement;
    // Esc (with no modifiers) cancels recording and restores the display.
    if (e.key === 'Escape' && !e.metaKey && !e.ctrlKey && !e.altKey) {
      button.blur();
      return;
    }
    void recordShortcut(e, row, button);
  }
  /** The letter the keyboard layout types on a physical key (macOS). */
  async function layoutChar(code: string): Promise<string | null> {
    return await invoke<string | null>('layout_char_for_code', { code });
  }

  async function recordShortcut(
    e: KeyboardEvent,
    row: ShortcutRow,
    button: HTMLButtonElement,
  ): Promise<void> {
    const result = await recordAccelerator(e, {
      os: platform.os,
      scope: recorderScope(row.scopes),
      layoutChar,
    });
    // Ended (blur) while the lookup ran: the keystroke no longer belongs here.
    if (recordingId !== row.id) {
      return;
    }
    // A bare modifier press: keep waiting for the rest of the combo.
    if (result.status === 'ignore') {
      return;
    }
    if (result.status === 'rejected') {
      notice = {
        id: row.id,
        message: rejectionMessage(result.reason, platform.isMacOS),
      };
      return;
    }
    await changeShortcut(row.id, 'set_shortcut', {
      id: row.id,
      accel: result.accel,
    });
    button.blur();
  }
  /** Run a shortcut command; a refusal is shown under the row `id` and the old
   *  key stays in effect. */
  async function changeShortcut(
    id: string,
    command: 'set_shortcut' | 'reset_shortcut' | 'reset_all_shortcuts',
    args: Record<string, unknown>,
  ): Promise<void> {
    try {
      await invoke<void>(command, args);
      notice = null;
    } catch (err) {
      notice = {
        id,
        message: setErrorMessage(err, platform.isMacOS, shortcutsState.rows),
      };
    }
    await shortcutsState.load();
  }

  function recorderText(row: ShortcutRow): string {
    if (recordingId === row.id) {
      return t('settings.sticky.recording');
    }
    if (row.accelerator === '') {
      return t('settings.shortcuts.notSet');
    }
    return formatKeyDisplay(row.accelerator, platform.isMacOS);
  }

  function keysText(row: ShortcutRow): string {
    return row.keys
      .map((k) => formatKeyDisplay(k, platform.isMacOS))
      .join(', ');
  }

  function commitFontSize(raw: string): void {
    const n = Number(raw);
    if (Number.isNaN(n)) {
      return;
    }
    const clamped = Math.min(32, Math.max(9, Math.round(n)));
    void settingsState.setFontSize(clamped);
  }

  function stepFontSize(delta: number): void {
    commitFontSize(String(settingsState.editorFontSize + delta));
  }
  // Every installed family, asked for when the sticky page first shows it.
  let stickyFamilies = $state.raw<string[] | null>(null);
  const stickyFonts = $derived(
    fontChoices(stickyFamilies ?? [], [settingsState.stickyFontFamily]),
  );

  function loadStickyFamilies(): void {
    void invoke<string[]>('list_font_families')
      .catch(() => [] as string[])
      .then((found) => {
        stickyFamilies = found;
      });
  }

  function commitStickyFontSize(raw: string): void {
    const n = Number(raw);
    if (Number.isNaN(n)) {
      return;
    }
    void settingsState.setStickyFontSize(clampSize(n));
  }

  function stepStickyFontSize(delta: number): void {
    commitStickyFontSize(String(settingsState.stickyFontSize + delta));
  }
  // Font picker rows. '' is the built-in stack whose label is translated; the
  // built-in faces are detected per host in onMount (only the ones actually
  // installed are listed), then come the families the user added, so brand face
  // names stay verbatim.
  let installedFonts = $state<string[]>([]);
  const fontFamilies = $derived(
    dropdownFontFamilies(
      installedFonts,
      settingsState.editorExtraFonts,
      settingsState.editorFontFamily,
    ),
  );
  const PICK_FONT = '__pick__';
  // Whether the second list of every installed family is open. It is filled on
  // opening; null while the host is being asked.
  let pickingFont = $state(false);
  let hostFonts = $state<string[] | null>(null);
  const pickableFonts = $derived(
    pickableFontFamilies(hostFonts ?? [], fontFamilies),
  );
  const fontSelectValue = $derived(
    pickingFont ? PICK_FONT : settingsState.editorFontFamily,
  );

  function onFontSelect(value: string): void {
    if (value === PICK_FONT) {
      pickingFont = true;
      hostFonts = null;
      // A failed call reads as an empty list: the second list then says so.
      void invoke<string[]>('list_font_families')
        .catch(() => [] as string[])
        .then((families) => {
          hostFonts = families;
        });
    } else {
      pickingFont = false;
      void settingsState.setFontFamily(value);
    }
  }

  function onPickFont(value: string): void {
    pickingFont = false;
    if (value !== '') {
      void settingsState.addFontFamily(value);
    }
  }

  let mainFontSelect = $state<HTMLSelectElement | null>(null);
  let pickFontSelect = $state<HTMLSelectElement | null>(null);
  // Clicking a label or an empty part of the pane never blurs the select, so
  // while the second list is open any press outside both font selects closes it.
  // The main select closes it through its own change path.
  $effect(() => {
    if (!pickingFont) {
      return;
    }
    const closeOnOutsidePress = (e: PointerEvent): void => {
      const target = e.target;
      if (
        target instanceof Node &&
        !mainFontSelect?.contains(target) &&
        !pickFontSelect?.contains(target)
      ) {
        pickingFont = false;
      }
    };
    document.addEventListener('pointerdown', closeOnOutsidePress, true);
    return () => {
      document.removeEventListener('pointerdown', closeOnOutsidePress, true);
    };
  });
  // Reflect the resolved theme onto the document root.
  $effect(() => {
    applyTheme(settingsState.themeId);
    applyChrome(settingsState.interfaceMode, settingsState.prefersDark);
  });

  onMount(() => {
    const unlistenTheme = settingsState.listen();
    const unlistenChanges = settingsState.listenChanges();
    const unlistenThemes = themeRegistry.listen();
    const unlistenLocales = localeRegistry.listen();
    // Edit > Undo/Redo/Select All reach the focused window as menu actions (the
    // macOS items are no longer native); the theme-name and locale fields keep
    // their own history and selection.
    const unlistenMenuAction = getCurrentWindow().listen<string>(
      'menu-action',
      (event) => {
        if (event.payload === 'undo' || event.payload === 'redo') {
          nativeFieldHistory(event.payload);
        } else if (event.payload === 'select-all') {
          nativeSelectAll();
        }
      },
    );
    const uninstallPaste = installPasteWindow();
    void platform.init();
    void invoke<boolean>('default_apps_page_supported')
      .catch(() => false)
      .then((supported) => {
        defaultAppsSupported = supported;
      });
    void settingsState.refreshResolvedSnapshotDir();
    // On Linux, fontconfig substitutes missing families with a metric-compatible
    // one, so the rendered-width heuristic below can't tell "installed" from
    // "substituted". Where `fc-list` is available it is authoritative; other
    // platforms fall back to the width heuristic.
    // A rejected call has to land on the heuristic too: without the catch the
    // rejection is silent and the picker keeps only its default entry forever.
    void invoke<string[] | null>('installed_font_families')
      .catch(() => null)
      .then((installed) => {
        installedFonts =
          installed === null
            ? availableFonts(FONT_CANDIDATES, makeCanvasMeasurer())
            : filterInstalledFonts(FONT_CANDIDATES, installed);
      });
    // Reveal the window only after the theme is loaded and applied, so a
    // dark-theme window never flashes its default white background. The
    // unset-default notice counts as shown only once the reveal succeeded: a
    // failed reveal leaves it unseen, so it is reported again next launch.
    void revealWhenThemed().then(() => settingsState.ackUnsetDefaults());
    // DEV-only automation hook; dynamic import keeps it out of production.
    if (import.meta.env.DEV) {
      void import('./lib/dev/auto').then((m) =>
        m.installSettingsAuto({
          switchSnapshotDir,
          exportTheme: (path: string) => exportTheme(path),
          setThemeColor: (path, value) =>
            setSelectedColor(
              path as (typeof THEME_COLOR_FIELDS)[number]['path'],
              value,
            ),
          themeColor: (path) =>
            selectedTheme === undefined
              ? ''
              : getColor(
                  selectedTheme,
                  path as (typeof THEME_COLOR_FIELDS)[number]['path'],
                ),
        }),
      );
    }
    return () => {
      uninstallPaste();
      unlistenTheme();
      void unlistenChanges.then((u) => u());
      void unlistenThemes.then((u) => u());
      void unlistenLocales.then((u) => u());
      void unlistenMenuAction.then((u) => u());
    };
  });
  // The currently selected theme object, resolved through the registry so its
  // live edits (below) are visible immediately.
  const selectedTheme = $derived(themeRegistry.get(settingsState.themeId));
  // A default theme (has a bundled seed) can be restored (復原); the others can't.
  const selectedIsDefault = $derived(selectedTheme?.isDefault === true);
  // A default that has been edited carries the "（自訂）" marker in its name, so
  // there is something to restore; a pristine default has nothing to 復原.
  const selectedModified = $derived(
    selectedIsDefault &&
      selectedTheme !== undefined &&
      selectedTheme.name.endsWith(t('settings.theme.customSuffix')),
  );

  let importError = $state('');
  // Name typed for "save as new theme" (a named copy of the current colors),
  // entered in a small modal opened by the button.
  let newThemeName = $state('');
  let saveAsOpen = $state(false);
  // Any theme action dismisses a lingering import error.
  function selectTheme(id: string): void {
    importError = '';
    void settingsState.setThemeId(id);
  }

  function openSaveAs(): void {
    importError = '';
    newThemeName = '';
    saveAsOpen = true;
  }

  function cancelSaveAs(): void {
    saveAsOpen = false;
  }

  async function confirmSaveAs(): Promise<void> {
    if (newThemeName.trim() === '') {
      return;
    }
    await saveAsNewTheme();
    saveAsOpen = false;
  }

  function onSaveAsKeydown(e: KeyboardEvent): void {
    if (e.key === 'Enter') {
      void confirmSaveAs();
    } else if (e.key === 'Escape') {
      cancelSaveAs();
    }
  }
  // Focus the element as soon as it mounts.
  function autofocus(node: HTMLElement): void {
    // Focus handlers run at once; their reads must not re-run the attachment.
    untrack(() => node.focus());
  }

  function newThemeId(): string {
    return `custom-${crypto.randomUUID()}`;
  }

  async function importTheme(): Promise<void> {
    importError = '';
    const path = await open({
      multiple: false,
      filters: [{ name: 'Theme', extensions: ['json'] }],
    });
    if (typeof path !== 'string') {
      return;
    }
    try {
      const imported = await themeRegistry.importFile(path);
      imported.id = newThemeId();
      await themeRegistry.save(imported);
      await settingsState.setThemeId(imported.id);
    } catch {
      importError = t('settings.theme.importError');
    }
  }
  // Any theme exports (defaults included) — a theme is just data.
  // `pathOverride` skips the dialog (automation/E2E), like the document saves.
  async function exportTheme(pathOverride?: string): Promise<void> {
    importError = '';
    const theme = selectedTheme;
    if (theme === undefined) {
      return;
    }
    const path =
      pathOverride ??
      (await save({
        defaultPath: `${theme.name}.json`,
        filters: [{ name: 'Theme', extensions: ['json'] }],
      }));
    if (typeof path !== 'string') {
      return;
    }
    try {
      await themeRegistry.exportFile(theme, path);
    } catch {
      importError = t('settings.theme.exportError');
    }
  }
  // Save the current colors as a new, user-named theme (a separate entry; the
  // theme it was copied from is untouched).
  async function saveAsNewTheme(): Promise<void> {
    const theme = selectedTheme;
    const name = newThemeName.trim();
    if (theme === undefined || name === '') {
      return;
    }
    const copy: Theme = structuredClone($state.snapshot(theme));
    copy.id = newThemeId();
    copy.name = name;
    delete copy.isDefault;
    newThemeName = '';
    await themeRegistry.save(copy);
    await settingsState.setThemeId(copy.id);
  }
  // 復原: restore a default theme to its seeded colors and name (dropping the
  // "（自訂）" marker). Only meaningful for defaults; the id is unchanged so the
  // selection stays put.
  async function resetSelected(): Promise<void> {
    importError = '';
    const theme = selectedTheme;
    if (theme === undefined || !selectedModified) {
      return;
    }
    // Restoring discards the current edits, so confirm first.
    const ok = await ask(
      t('settings.theme.resetConfirm', { name: theme.name }),
      {
        title: t('settings.theme.reset'),
        kind: 'warning',
        okLabel: t('settings.theme.reset'),
        cancelLabel: t('common.cancel'),
      },
    );
    if (!ok) {
      return;
    }
    await themeRegistry.restoreDefault(theme.id);
  }
  // 刪除: permanently remove the selected theme's file, freeing the space it
  // used. Any theme is deletable (defaults are seeded data files too), but the
  // picker always keeps at least one — the button is disabled at the last theme.
  async function deleteSelected(): Promise<void> {
    importError = '';
    const theme = selectedTheme;
    if (theme === undefined || themeRegistry.themes.length <= 1) {
      return;
    }
    // Deleting removes the file for good, so confirm first.
    const ok = await ask(
      t('settings.theme.deleteConfirm', { name: theme.name }),
      {
        title: t('settings.theme.delete'),
        kind: 'warning',
        okLabel: t('settings.theme.delete'),
        cancelLabel: t('common.cancel'),
      },
    );
    if (!ok) {
      return;
    }
    const wasSelected = settingsState.themeId === theme.id;
    const next = themeRegistry.themes.find((t) => t.id !== theme.id);
    await themeRegistry.remove(theme.id);
    if (wasSelected && next !== undefined) {
      await settingsState.setThemeId(next.id);
    }
  }
  // Live-editing mutates the registry's reactive entry in place (so applyTheme's
  // $effect recolors instantly), then debounces persistence so rapid drags don't
  // spam the core.
  const persistSelected = debounce((theme: Theme) => {
    void themeRegistry.persist(theme);
  }, 300);
  // Every theme edits in place. Editing a default the first time appends the
  // "（自訂）" marker to its name so the list shows it has diverged from the
  // seed; 復原 restores the seeded name and colors.
  function setSelectedColor(
    path: (typeof THEME_COLOR_FIELDS)[number]['path'],
    value: string,
  ): void {
    importError = '';
    const theme = selectedTheme;
    if (theme === undefined) {
      return;
    }
    setColor(theme, path, value);
    const suffix = t('settings.theme.customSuffix');
    if (theme.isDefault && !theme.name.endsWith(suffix)) {
      theme.name = theme.name + suffix;
    }
    persistSelected(theme);
  }
  // Language: the list mirrors the theme list. The three compiled locales sit
  // above the divider — always present and never deletable, they are the floor
  // the UI falls back to — and the pure-data locales below it can be imported
  // and deleted to free space. Every language is editable, including the
  // compiled three: editing one writes a data file that shadows its compiled
  // dictionary, and restoring drops that file again.
  //
  // Selecting a row applies that language and opens it in the editor; per-locale
  // actions (save / update / export / restore) live in the editor's own toolbar.
  /** The language open in the editor: any concrete id, or '' while following
   *  the system (nothing concrete to edit). */
  const editingId = $derived(
    settingsState.language === 'system' ? '' : settingsState.language,
  );
  /** Data locales excluding the compiled three, whose rows are rendered above
   *  the divider — an override file must not list its language twice. */
  const dataLocales = $derived(
    localeRegistry.locales.filter(
      (l) => !(BUILTIN_IDS as readonly string[]).includes(l.id),
    ),
  );
  /** Only a pure-data locale is deletable; the compiled three are the floor. */
  const canDeleteSelected = $derived(
    editingId !== '' &&
      !(BUILTIN_IDS as readonly string[]).includes(editingId) &&
      localeRegistry.get(editingId) !== undefined,
  );
  /** Row label: an override's own label (which may carry "（自訂）") wins over
   *  the constant native name. */
  function localeLabel(id: string): string {
    return localeRegistry.get(id)?.label ?? BUILTIN_LABELS[id] ?? id;
  }
  // Unsaved-edit state, reported up by the editor so switching away can warn.
  let langDirty = $state(false);
  /** Switch language. Edits are buffered in the editor, so leaving with unsaved
   *  changes would silently discard them — confirm first. */
  async function selectLanguage(lang: string): Promise<void> {
    importError = '';
    if (lang === settingsState.language) {
      return;
    }
    if (langDirty) {
      const ok = await ask(t('settings.language.discardConfirm'), {
        title: t('settings.language.unsaved'),
        kind: 'warning',
        // The question is whether to lose the edits, so the confirming button
        // says exactly that rather than "yes".
        okLabel: t('dialog.dontSave'),
        cancelLabel: t('common.cancel'),
      });
      if (!ok) {
        return;
      }
      langDirty = false;
    }
    await settingsState.setLanguage(lang);
  }

  async function importLocale(): Promise<void> {
    importError = '';
    const path = await open({
      multiple: false,
      filters: [{ name: 'Locale', extensions: ['json'] }],
    });
    if (typeof path !== 'string') {
      return;
    }
    try {
      const imported = await localeRegistry.importFile(path);
      await settingsState.setLanguage(imported.id);
    } catch {
      importError = t('settings.language.importError');
    }
  }

  async function deleteLocale(): Promise<void> {
    importError = '';
    const locale = localeRegistry.get(editingId);
    if (locale === undefined || !canDeleteSelected) {
      return;
    }
    // Deleting removes the file for good (freeing its space), so confirm first.
    const ok = await ask(
      t('settings.language.deleteConfirm', { name: locale.label }),
      {
        title: t('settings.language.delete'),
        kind: 'warning',
        okLabel: t('settings.language.delete'),
        cancelLabel: t('common.cancel'),
      },
    );
    if (!ok) {
      return;
    }
    const wasActive = settingsState.language === locale.id;
    await localeRegistry.remove(locale.id);
    langDirty = false;
    if (wasActive) {
      // The compiled floor guarantees a readable language remains; follow system.
      await settingsState.setLanguage('system');
    }
  }
</script>

<div class="settings">
  <div class="rail" role="tablist">
    {#each SECTIONS as s (s.id)}
      <button
        class={['rail-item', { active: section === s.id }]}
        role="tab"
        aria-selected={section === s.id}
        onclick={() => (section = s.id)}
      >
        <span class="marquee" {@attach marquee(() => t(s.key))}>
          <span>{t(s.key)}</span>
        </span>
      </button>
    {/each}
  </div>

  <div class="pane">
    <!-- Every settings write funnels through `settingsState.save`, so one banner
         covers the whole window: a change that did not reach disk is reported
         here instead of leaving the control showing an edit that was lost. -->
    {#if settingsState.saveFailed}
      <p class="error save-failed" role="alert">{t('settings.saveFailed')}</p>
    {/if}
    {#if settingsState.settingsRepaired}
      <p class="error save-failed" role="alert">{t('settings.loadRepaired')}</p>
    {/if}
    {#if settingsState.snapshotDirUnavailable}
      <p class="error save-failed" role="alert">
        {t('settings.snapshotDirUnavailable')}
      </p>
    {/if}
    {#if settingsState.snapshotDirInUse}
      <p class="error save-failed" role="alert">
        {t('settings.snapshotDirInUse')}
      </p>
    {/if}
    {#if choiceModal !== null}
      {const modal = $derived(choiceModal)}
      <div class="modal-overlay" role="presentation">
        <div class="modal-card" role="presentation">
          <div class="modal-scroll">
            <span class="modal-title">
              {t(modal.titleKey, modal.titleParams)}
            </span>
            {#if modal.bodyKey !== undefined}
              <span class="modal-body">
                {t(modal.bodyKey, modal.bodyParams)}
              </span>
            {/if}
          </div>
          <div class="modal-actions">
            {#each modal.buttons as button (button.id)}
              <button class="btn" onclick={() => answerChoice(button.id)}>
                <span
                  class="marquee"
                  {@attach marquee(() => t(button.labelKey))}
                >
                  <span>{t(button.labelKey)}</span>
                </span>
              </button>
            {/each}
          </div>
        </div>
      </div>
    {/if}
    {#if section === 'editor' && editorTabs.length > 1}
      <div class="subtabs" role="tablist">
        {#each editorTabs as tab (tab)}
          <button
            class={['subtab', { active: shownTab === tab }]}
            role="tab"
            aria-selected={shownTab === tab}
            onclick={() => (editorTab = tab)}
          >
            <span
              class="marquee"
              {@attach marquee(() => t(EDITOR_TAB_KEYS[tab]))}
            >
              <span>{t(EDITOR_TAB_KEYS[tab])}</span>
            </span>
          </button>
        {/each}
      </div>
    {/if}
    {#if section === 'editor' && shownTab === 'theme'}
      <div class="theme-layout">
        <div class="theme-side">
          <!-- An open listbox: optgroup headers + tight option rows, like an
               expanded <select>. Only this box scrolls (import can add many
               themes later), never the whole pane. -->
          <div
            class="theme-listbox"
            role="listbox"
            aria-label={t('settings.editor.tabTheme')}
          >
            {#if themeRegistry.dark().length > 0}
              <div class="theme-optgroup-label">{t('settings.theme.dark')}</div>
              {#each themeRegistry.dark() as th (th.id)}
                <button
                  class={[
                    'theme-option',
                    { selected: settingsState.themeId === th.id },
                  ]}
                  role="option"
                  aria-selected={settingsState.themeId === th.id}
                  onclick={() => selectTheme(th.id)}
                >
                  <span class="marquee" {@attach marquee(() => th.name)}>
                    <span>{th.name}</span>
                  </span>
                </button>
              {/each}
            {/if}
            {#if themeRegistry.light().length > 0}
              <div class="theme-optgroup-label">
                {t('settings.theme.light')}
              </div>
              {#each themeRegistry.light() as th (th.id)}
                <button
                  class={[
                    'theme-option',
                    { selected: settingsState.themeId === th.id },
                  ]}
                  role="option"
                  aria-selected={settingsState.themeId === th.id}
                  onclick={() => selectTheme(th.id)}
                >
                  <span class="marquee" {@attach marquee(() => th.name)}>
                    <span>{th.name}</span>
                  </span>
                </button>
              {/each}
            {/if}
          </div>
          <div class="theme-actions">
            <button class="btn" onclick={() => void importTheme()}>
              <span
                class="marquee"
                {@attach marquee(() => t('settings.theme.import'))}
              >
                <span>{t('settings.theme.import')}</span>
              </span>
            </button>
          </div>
          {#if importError !== ''}
            <span class="error">{importError}</span>
          {/if}
          <!-- A theme that fails to load never reaches the list above, so this
               is the only place its file is named. No actions: a theme file
               that fails is one just placed in the folder by hand. -->
          <LoadProblems
            items={themeRegistry.skipped}
            kind="themes"
            actions={false}
          />
        </div>
        <!-- Preview + color editor. The color grid is always editable: every
             theme is data, edited in place; editing a default marks its name
             "（自訂）" and 復原 restores its seed. Changes recolor the window live. -->
        <div class="theme-detail">
          <ThemePreview
            isDark={settingsState.isDark}
            fontSize={settingsState.editorFontSize}
            fontFamily={settingsState.editorFontFamily}
          />
          {#if selectedTheme !== undefined}
            {const theme = $derived(selectedTheme)}
            <div class="theme-editor">
              <div class="theme-editor-actions">
                <button class="btn" onclick={() => void exportTheme()}>
                  <span
                    class="marquee"
                    {@attach marquee(() => t('settings.theme.export'))}
                  >
                    <span>{t('settings.theme.export')}</span>
                  </span>
                </button>
                {#if selectedIsDefault}
                  <button
                    class="btn"
                    disabled={!selectedModified}
                    onclick={() => void resetSelected()}
                  >
                    <span
                      class="marquee"
                      {@attach marquee(() => t('settings.theme.reset'))}
                    >
                      <span>{t('settings.theme.reset')}</span>
                    </span>
                  </button>
                {/if}
                <button
                  class="btn"
                  disabled={themeRegistry.themes.length <= 1}
                  onclick={() => void deleteSelected()}
                >
                  <span
                    class="marquee"
                    {@attach marquee(() => t('settings.theme.delete'))}
                  >
                    <span>{t('settings.theme.delete')}</span>
                  </span>
                </button>
                <button class="btn" onclick={openSaveAs}>
                  <span
                    class="marquee"
                    {@attach marquee(() => t('settings.theme.saveAsNew'))}
                  >
                    <span>{t('settings.theme.saveAsNew')}</span>
                  </span>
                </button>
              </div>
              {#if importError !== ''}
                <span class="error">{importError}</span>
              {/if}
              {#each COLOR_GROUPS as group (group)}
                <div class="color-group">
                  <div class="theme-optgroup-label">
                    {t(`settings.theme.group.${group}`)}
                  </div>
                  {#each THEME_COLOR_FIELDS.filter((f) => f.group === group) as field (field.path)}
                    {const value = $derived(getColor(theme, field.path))}
                    <div class="color-row">
                      <span class="color-label">
                        {field.group === 'syntax'
                          ? field.key
                          : t(`settings.theme.color.${field.key}` as I18nKey)}
                      </span>
                      <input
                        class="color-swatch"
                        type="color"
                        {value}
                        oninput={(e) =>
                          setSelectedColor(field.path, e.currentTarget.value)}
                      />
                      <span class="color-hex">{value}</span>
                    </div>
                  {/each}
                </div>
              {/each}
            </div>
          {/if}
        </div>
      </div>
      {#if saveAsOpen}
        <div class="modal-overlay" role="presentation" onclick={cancelSaveAs}>
          <div
            class="modal-card"
            role="presentation"
            onclick={(e) => e.stopPropagation()}
          >
            <span class="modal-title">{t('settings.theme.saveAsNew')}</span>
            <input
              class="text-input"
              type="text"
              placeholder={t('settings.theme.nameLabel')}
              bind:value={newThemeName}
              onkeydown={onSaveAsKeydown}
              onpaste={(e) => void fieldPaste(e, e.currentTarget, pasteEnv)}
              {@attach autofocus}
            />
            <div class="modal-actions">
              <button class="btn" onclick={cancelSaveAs}>
                <span
                  class="marquee"
                  {@attach marquee(() => t('common.cancel'))}
                >
                  <span>{t('common.cancel')}</span>
                </span>
              </button>
              <button
                class="btn"
                disabled={newThemeName.trim() === ''}
                onclick={() => void confirmSaveAs()}
              >
                <span class="marquee" {@attach marquee(() => t('common.save'))}>
                  <span>{t('common.save')}</span>
                </span>
              </button>
            </div>
          </div>
        </div>
      {/if}
    {:else if section === 'sticky'}
      <div class="field">
        <span class="field-label">{t('settings.sticky.defaultSize')}</span>
        <div class="size-row">
          <span class="size-value">
            {Math.round(settingsState.defaultStickyWidth)} ×
            {Math.round(settingsState.defaultStickyHeight)}
          </span>
          <button class="btn" onclick={() => settingsState.resetStickySize()}>
            <span
              class="marquee"
              {@attach marquee(() => t('settings.sticky.resetSize'))}
            >
              <span>{t('settings.sticky.resetSize')}</span>
            </span>
          </button>
        </div>
      </div>
      {#if ui.stickyFormat}
        <div class="field">
          <span class="field-label">{t('settings.sticky.defaultFont')}</span>
          <select
            class="select"
            value={settingsState.stickyFontFamily}
            onchange={(e) =>
              settingsState.setStickyFontFamily(e.currentTarget.value)}
            {@attach loadStickyFamilies}
          >
            <option value="">{t('sticky.format.systemFont')}</option>
            {#each stickyFonts as family (family)}
              <option value={family}>{family}</option>
            {/each}
          </select>
        </div>
        <div class="field">
          <span class="field-label">
            {t('settings.sticky.defaultFontSize')}
          </span>
          <div class="stepper">
            <button
              class="step"
              title={t('settings.editor.fontSizeDecrease')}
              aria-label={t('settings.editor.fontSizeDecrease')}
              onclick={() => stepStickyFontSize(-1)}
            >
              −
            </button>
            <input
              class="num"
              type="number"
              min="9"
              max="32"
              value={settingsState.stickyFontSize}
              onchange={(e) => commitStickyFontSize(e.currentTarget.value)}
              onpaste={(e) => void fieldPaste(e, e.currentTarget, pasteEnv)}
            />
            <button
              class="step"
              title={t('settings.editor.fontSizeIncrease')}
              aria-label={t('settings.editor.fontSizeIncrease')}
              onclick={() => stepStickyFontSize(1)}
            >
              +
            </button>
          </div>
        </div>
      {/if}
    {:else if section === 'shortcuts'}
      <p class="hint">{t('settings.sticky.recordHint')}</p>
      <div class="shortcut-actions">
        <button
          class="btn"
          onclick={() => changeShortcut('', 'reset_all_shortcuts', {})}
        >
          <span
            class="marquee"
            {@attach marquee(() => t('settings.shortcuts.resetAll'))}
          >
            <span>{t('settings.shortcuts.resetAll')}</span>
          </span>
        </button>
      </div>
      {#if notice !== null && notice.id === ''}
        <span class="error">
          {t(notice.message.key, notice.message.params)}
        </span>
      {/if}
      {#each shortcutGroups.sections as group (group.section)}
        <section class="shortcut-group">
          <h2 class="group-title">{group.section}</h2>
          {#each group.rows as row (row.id)}
            <div class="shortcut-row">
              <span class="shortcut-name">{row.label}</span>
              {#if row.customizable}
                <button
                  class={['recorder', { recording: recordingId === row.id }]}
                  onfocus={() => {
                    recordingId = row.id;
                    notice = null;
                  }}
                  onblur={() => {
                    if (recordingId === row.id) {
                      recordingId = null;
                    }
                  }}
                  onclick={(e) => e.currentTarget.focus()}
                  onkeydown={(e) => onRecorderKeydown(e, row)}
                >
                  <span
                    class="marquee"
                    {@attach marquee(() => recorderText(row))}
                  >
                    <span>{recorderText(row)}</span>
                  </span>
                </button>
                <button
                  class="btn"
                  disabled={row.accelerator === ''}
                  onclick={() =>
                    changeShortcut(row.id, 'set_shortcut', {
                      id: row.id,
                      accel: null,
                    })}
                >
                  <span
                    class="marquee"
                    {@attach marquee(() => t('settings.shortcuts.clear'))}
                  >
                    <span>{t('settings.shortcuts.clear')}</span>
                  </span>
                </button>
                <button
                  class="btn"
                  disabled={row.accelerator === row.default}
                  onclick={() =>
                    changeShortcut(row.id, 'reset_shortcut', { id: row.id })}
                >
                  <span
                    class="marquee"
                    {@attach marquee(() => t('settings.shortcuts.reset'))}
                  >
                    <span>{t('settings.shortcuts.reset')}</span>
                  </span>
                </button>
              {:else}
                <span class="shortcut-keys">{keysText(row)}</span>
                <span class="badge">{t('settings.shortcuts.system')}</span>
              {/if}
            </div>
            {#if notice !== null && notice.id === row.id}
              <span class="error">
                {t(notice.message.key, notice.message.params)}
              </span>
            {:else if recordingId === row.id}
              <span class="hint">{t('settings.sticky.recordCancelHint')}</span>
            {/if}
          {/each}
        </section>
      {/each}
      <section class="shortcut-group">
        <button
          class="group-toggle"
          aria-expanded={otherExpanded}
          onclick={() => (otherExpanded = !otherExpanded)}
        >
          <span class="chevron" aria-hidden="true">
            {otherExpanded ? '▾' : '▸'}
          </span>
          <span
            class="marquee"
            {@attach marquee(() => t('settings.shortcuts.otherGroup'))}
          >
            <span>{t('settings.shortcuts.otherGroup')}</span>
          </span>
        </button>
        {#each shownOtherGroups(shortcutGroups.otherGroups, otherExpanded) as group (group.heading)}
          <h2 class="group-title">{group.section}</h2>
          {#each group.rows as row (row.id)}
            <div class="shortcut-row">
              <span class="shortcut-name">{row.label}</span>
              <span class="shortcut-keys">{keysText(row)}</span>
            </div>
          {/each}
        {/each}
      </section>
    {:else if section === 'editor' && shownTab === 'general'}
      <label class="toggle">
        <input
          type="checkbox"
          checked={settingsState.editorWordWrap}
          onchange={(e) => settingsState.setWordWrap(e.currentTarget.checked)}
        />
        <span>{t('settings.editor.wordWrap')}</span>
      </label>

      <label class="toggle">
        <input
          type="checkbox"
          checked={settingsState.editorLineNumbers}
          onchange={(e) =>
            settingsState.setLineNumbers(e.currentTarget.checked)}
        />
        <span>{t('settings.editor.lineNumbers')}</span>
      </label>

      {#if ui.workerHighlight}
        <div class="field">
          <label class="toggle">
            <input
              type="checkbox"
              checked={settingsState.workerHighlight}
              onchange={(e) =>
                settingsState.setWorkerHighlight(e.currentTarget.checked)}
            />
            <span>{t('settings.editor.workerHighlight')}</span>
          </label>
          <span class="hint">{t('settings.editor.workerHighlightHint')}</span>
        </div>
      {/if}

      <div class="field">
        <span class="field-label">{t('settings.editor.font')}</span>
        <select
          class="select"
          bind:this={mainFontSelect}
          value={fontSelectValue}
          onchange={(e) => onFontSelect(e.currentTarget.value)}
        >
          <option value="">{t('settings.editor.fontDefault')}</option>
          {#each fontFamilies as family (family)}
            <option value={family}>{family}</option>
          {/each}
          <option value={PICK_FONT}>{t('settings.editor.fontCustom')}</option>
        </select>
        {#if pickingFont}
          <select
            class="select"
            bind:this={pickFontSelect}
            value=""
            onchange={(e) => onPickFont(e.currentTarget.value)}
            onkeydown={(e) => {
              if (e.key === 'Escape') {
                pickingFont = false;
              }
            }}
            onblur={(e) => {
              const select = e.currentTarget;
              // Opening the native popup or switching apps also blurs the select
              // while the window itself loses focus, and WebKit may not have
              // updated document.hasFocus() yet. Decide one task later: close
              // only when the window kept focus, the select is no longer the
              // active element and no family was chosen (onchange handles that).
              setTimeout(() => {
                if (
                  document.hasFocus() &&
                  document.activeElement !== select &&
                  select.value === ''
                ) {
                  pickingFont = false;
                }
              }, 0);
            }}
            {@attach autofocus}
          >
            {#if hostFonts !== null && pickableFonts.length === 0}
              <option value="" disabled>
                {t('settings.editor.fontNoneFound')}
              </option>
            {:else}
              <option value="">
                {t('settings.editor.fontPickPlaceholder')}
              </option>
              {#each pickableFonts as family (family)}
                <option value={family}>{family}</option>
              {/each}
            {/if}
          </select>
        {/if}
      </div>

      <div class="field">
        <span class="field-label">{t('settings.editor.fontSize')}</span>
        <div class="stepper">
          <button
            class="step"
            title={t('settings.editor.fontSizeDecrease')}
            aria-label={t('settings.editor.fontSizeDecrease')}
            onclick={() => stepFontSize(-1)}
          >
            −
          </button>
          <input
            class="num"
            type="number"
            min="9"
            max="32"
            value={settingsState.editorFontSize}
            onchange={(e) => commitFontSize(e.currentTarget.value)}
            onpaste={(e) => void fieldPaste(e, e.currentTarget, pasteEnv)}
          />
          <button
            class="step"
            title={t('settings.editor.fontSizeIncrease')}
            aria-label={t('settings.editor.fontSizeIncrease')}
            onclick={() => stepFontSize(1)}
          >
            +
          </button>
        </div>
      </div>
      <div class="field">
        <span class="field-label">
          {t('settings.editor.defaultLineEnding')}
        </span>
        <select
          class="select"
          value={settingsState.defaultLineEnding}
          onchange={(e) =>
            settingsState.setDefaultLineEnding(
              e.currentTarget.value as LineEnding,
            )}
        >
          <option value="LF">LF</option>
          <option value="CRLF">CRLF</option>
        </select>
      </div>

      <div class="field">
        <span class="field-label">{t('settings.editor.defaultEncoding')}</span>
        <select
          class="select"
          value={settingsState.defaultEncoding}
          onchange={(e) =>
            settingsState.setDefaultEncoding(e.currentTarget.value)}
        >
          {#each ENCODINGS as enc (enc)}
            <option value={enc}>{enc}</option>
          {/each}
        </select>
      </div>
    {:else if section === 'general'}
      <!-- Interface (chrome) appearance — independent of the editor theme. -->
      <div class="field">
        <span class="field-label">{t('settings.interface.label')}</span>
        <div class="segmented">
          {#each INTERFACE_MODES as mode (mode.id)}
            <button
              class={[
                'segment',
                { active: settingsState.interfaceMode === mode.id },
              ]}
              onclick={() => void settingsState.setInterfaceMode(mode.id)}
            >
              <span class="marquee" {@attach marquee(() => t(mode.key))}>
                <span>{t(mode.key)}</span>
              </span>
            </button>
          {/each}
        </div>
      </div>

      <label class="toggle">
        <input
          type="checkbox"
          checked={settingsState.showTrayIcon}
          onchange={(e) =>
            settingsState.setShowTrayIcon(e.currentTarget.checked)}
        />
        <span>{t('settings.general.showTrayIcon')}</span>
      </label>

      <div class="field">
        <span class="field-label">
          {t('settings.general.snapshotLocation')}
        </span>
        <span class="hint">{settingsState.resolvedSnapshotDir}</span>
        <div class="snapshot-actions">
          <button class="btn" onclick={() => void chooseSnapshotDir()}>
            <span
              class="marquee"
              {@attach marquee(() => t('settings.general.snapshotChoose'))}
            >
              <span>{t('settings.general.snapshotChoose')}</span>
            </span>
          </button>
          <button
            class="btn"
            disabled={settingsState.snapshotDir === null}
            onclick={() => void resetSnapshotDir()}
          >
            <span
              class="marquee"
              {@attach marquee(() => t('settings.general.snapshotReset'))}
            >
              <span>{t('settings.general.snapshotReset')}</span>
            </span>
          </button>
        </div>
        {#if snapshotDirError !== ''}
          <span class="error">{snapshotDirError}</span>
        {/if}
        {#if settingsState.snapshotDirUnlockable}
          <span class="hint">{t('settings.snapshotDirUnlockable')}</span>
        {/if}
        <span class="hint">{t('settings.general.snapshotCloudHint')}</span>
      </div>

      <div class="field">
        <span class="field-label">{t('settings.general.openTarget')}</span>
        <select
          class="select"
          value={settingsState.openTarget}
          onchange={(e) =>
            settingsState.setOpenTarget(e.currentTarget.value as OpenTarget)}
        >
          <option value="tab">{t('settings.general.openTargetTab')}</option>
          <option value="window">
            {t('settings.general.openTargetWindow')}
          </option>
        </select>
      </div>

      {#if ui.openWorkspaceOnStartup}
        <label class="toggle">
          <input
            type="checkbox"
            checked={settingsState.openWorkspaceOnStartup}
            onchange={(e) =>
              settingsState.setOpenWorkspaceOnStartup(e.currentTarget.checked)}
          />
          <span>{t('settings.general.openWorkspaceOnStartup')}</span>
        </label>
      {/if}

      {#if ui.showHiddenFiles}
        <label class="toggle">
          <input
            type="checkbox"
            checked={settingsState.showHiddenFiles}
            onchange={(e) =>
              settingsState.setShowHiddenFiles(e.currentTarget.checked)}
          />
          <span>{t('settings.general.showHiddenFiles')}</span>
        </label>
      {/if}

      {#if ui.markdownPreview}
        <label class="toggle">
          <input
            type="checkbox"
            checked={settingsState.previewLocalResources}
            onchange={(e) =>
              settingsState.setPreviewLocalResources(e.currentTarget.checked)}
          />
          <span>{t('settings.general.previewLocalResources')}</span>
        </label>
      {/if}

      {#if ui.largeFileSettings}
        <label class="toggle">
          <input
            type="checkbox"
            checked={settingsState.askLongLineOpen}
            onchange={(e) =>
              settingsState.setAskLongLineOpen(e.currentTarget.checked)}
          />
          <span>{t('settings.general.askLongLineOpen')}</span>
        </label>
      {/if}

      {#if defaultAppsSupported}
        <div class="field">
          <span class="field-label">{t('settings.general.defaultApps')}</span>
          <button
            class="btn default-apps-action"
            onclick={() => void invoke('open_default_apps_page')}
          >
            <span
              class="marquee"
              {@attach marquee(() => t('settings.general.defaultAppsOpen'))}
            >
              <span>{t('settings.general.defaultAppsOpen')}</span>
            </span>
          </button>
        </div>
      {/if}

      {#if ui.largeFileSettings}
        <div class="field">
          <span class="field-label">{t('settings.general.largeOpenMode')}</span>
          <select
            class="select"
            value={settingsState.largeOpenMode}
            onchange={(e) =>
              settingsState.setLargeOpenMode(
                e.currentTarget.value as LargeOpenMode,
              )}
          >
            <option value="ask">
              {t('settings.general.largeOpenModeAsk')}
            </option>
            <option value="view">
              {t('settings.general.largeOpenModeView')}
            </option>
            <option value="edit">
              {t('settings.general.largeOpenModeEdit')}
            </option>
          </select>
        </div>

        <div class="field">
          <span class="field-label">
            {t('settings.general.largeSelectAll')}
          </span>
          <select
            class="select"
            value={settingsState.largeSelectAll}
            onchange={(e) =>
              settingsState.setLargeSelectAll(
                e.currentTarget.value as LargeSelectAll,
              )}
          >
            <option value="visible">
              {t('settings.general.largeSelectAllVisible')}
            </option>
            <option value="file">
              {t('settings.general.largeSelectAllFile')}
            </option>
          </select>
        </div>
      {/if}
    {:else if section === 'language'}
      <div class="lang-layout">
        <div class="lang-side">
          <!-- Open listbox, like the theme list: the three compiled locales
             (always available, never deletable) at the top, a divider, then the
             pure-data locales the user can import/export/delete. -->
          <div
            class="theme-listbox"
            role="listbox"
            aria-label={t('settings.section.language')}
          >
            <button
              class={[
                'theme-option',
                { selected: settingsState.language === 'system' },
              ]}
              role="option"
              aria-selected={settingsState.language === 'system'}
              onclick={() => void selectLanguage('system')}
            >
              <span
                class="marquee"
                {@attach marquee(() => t('settings.language.system'))}
              >
                <span>{t('settings.language.system')}</span>
              </span>
            </button>
            {#each BUILTIN_IDS as id (id)}
              <button
                class={[
                  'theme-option',
                  { selected: settingsState.language === id },
                ]}
                role="option"
                aria-selected={settingsState.language === id}
                onclick={() => void selectLanguage(id)}
              >
                <span class="marquee" {@attach marquee(() => localeLabel(id))}>
                  <span>{localeLabel(id)}</span>
                </span>{#if langDirty && editingId === id}<span
                    class="dirty-dot"
                  >
                    •
                  </span>{/if}
              </button>
            {/each}
            {#if dataLocales.length > 0}
              <div class="list-divider"></div>
              {#each dataLocales as loc (loc.id)}
                <button
                  class={[
                    'theme-option',
                    { selected: settingsState.language === loc.id },
                  ]}
                  role="option"
                  aria-selected={settingsState.language === loc.id}
                  onclick={() => void selectLanguage(loc.id)}
                >
                  <span class="marquee" {@attach marquee(() => loc.label)}>
                    <span>{loc.label}</span>
                  </span>{#if langDirty && editingId === loc.id}<span
                      class="dirty-dot"
                    >
                      •
                    </span>{/if}
                </button>
              {/each}
            {/if}
          </div>
          {#if ui.localeImport || ui.localeDelete}
            <div class="theme-actions">
              {#if ui.localeImport}
                <button class="btn" onclick={() => void importLocale()}>
                  <span
                    class="marquee"
                    {@attach marquee(() => t('settings.language.import'))}
                  >
                    <span>{t('settings.language.import')}</span>
                  </span>
                </button>
              {/if}
              {#if ui.localeDelete}
                <button
                  class="btn"
                  disabled={!canDeleteSelected}
                  onclick={() => void deleteLocale()}
                >
                  <span
                    class="marquee"
                    {@attach marquee(() => t('settings.language.delete'))}
                  >
                    <span>{t('settings.language.delete')}</span>
                  </span>
                </button>
              {/if}
            </div>
          {/if}
          {#if importError !== ''}
            <span class="error">{importError}</span>
          {/if}
          <!-- The delete button above only reaches locales that loaded, so a
               file that fails to parse cannot be removed from here without
               this. Its folder is one the user has never had to visit. -->
          <LoadProblems
            items={localeRegistry.skipped}
            kind="locales"
            actions={true}
            deletable={ui.localeDelete}
            onchanged={() => void localeRegistry.load()}
          />
        </div>
        <!-- String editor. Every language is editable, the compiled three
             included: their edits are stored as a data file shadowing the
             compiled dictionary. Edits are buffered until saved, so typing never
             retranslates the running UI mid-keystroke. Keyed on the id so
             switching languages remounts with a fresh draft. -->
        <div class="lang-detail">
          {#if editingId === ''}
            <p class="lang-hint">{t('settings.language.followSystemHint')}</p>
          {:else}
            {#key editingId}
              <LocaleEditor
                id={editingId}
                isBuiltin={(BUILTIN_IDS as readonly string[]).includes(
                  editingId,
                )}
                hasSeed={localeRegistry.get(editingId)?.isDefault === true}
                ondirty={(d) => (langDirty = d)}
              />
            {/key}
          {/if}
        </div>
      </div>
    {/if}
  </div>
</div>

<style>
  .settings {
    display: flex;
    height: 100vh;
    overflow: hidden;
    background: var(--bg);
    color: var(--fg);
    font-family: system-ui, sans-serif;
    font-size: 0.85rem;
  }
  .rail {
    display: flex;
    flex-direction: column;
    flex: 0 0 120px;
    gap: 0.15rem;
    padding: 0.6rem 0.4rem;
    border-right: 1px solid var(--topbar-border);
    overflow-y: auto;
  }
  .rail-item {
    padding: 0.45rem 0.6rem;
    border: none;
    border-radius: 6px;
    background: none;
    color: inherit;
    font: inherit;
    text-align: left;
    cursor: default;
    opacity: 0.7;
    max-width: 100%;
    overflow: hidden;
    flex-shrink: 0;
  }
  .rail-item:hover {
    background: var(--topbar-border);
    opacity: 1;
  }
  .rail-item.active {
    background: color-mix(in srgb, var(--accent) 22%, transparent);
    opacity: 1;
    font-weight: 600;
  }
  .pane {
    display: flex;
    flex-direction: column;
    gap: 1rem;
    flex: 1 1 auto;
    padding: 1rem 1.1rem;
    overflow-y: auto;
  }
  .subtabs {
    display: flex;
    flex-wrap: wrap;
    flex: 0 0 auto;
    gap: 0.3rem;
    padding-bottom: 0.5rem;
    border-bottom: 1px solid var(--topbar-border);
  }
  .subtab {
    padding: 0.3rem 0.7rem;
    border: none;
    border-radius: 6px;
    background: none;
    color: inherit;
    font: inherit;
    cursor: default;
    opacity: 0.6;
    max-width: 100%;
    overflow: hidden;
    flex-shrink: 0;
  }
  .subtab:hover {
    opacity: 1;
  }
  .subtab.active {
    background: color-mix(in srgb, var(--accent) 22%, transparent);
    opacity: 1;
    font-weight: 600;
  }
  .segmented {
    display: inline-flex;
    flex-wrap: wrap;
    align-self: flex-start;
    max-width: 100%;
    border: 1px solid var(--topbar-border);
    border-radius: 7px;
    overflow: hidden;
  }
  .segment {
    padding: 0.35rem 0.8rem;
    border: none;
    border-right: 1px solid var(--topbar-border);
    background: none;
    color: inherit;
    font: inherit;
    cursor: default;
    max-width: 100%;
    overflow: hidden;
    flex-shrink: 0;
  }
  .segment:last-child {
    border-right: none;
  }
  .segment:hover {
    background: var(--topbar-border);
  }
  .segment.active {
    background: color-mix(in srgb, var(--accent) 22%, transparent);
    font-weight: 600;
  }
  /* Breathing room below the last control. A real flex item rather than bottom
     padding: scroll containers drop trailing padding in some engines, so the
     padding-only version still let the last control hug the window edge. */
  .pane::after {
    content: '';
    flex: 0 0 1.2rem;
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 0.4rem;
  }
  .field-label {
    font-size: 0.78rem;
    opacity: 0.6;
  }
  .stepper {
    display: inline-flex;
    align-self: flex-start;
    align-items: center;
    gap: 0.3rem;
  }
  .step {
    width: 26px;
    height: 26px;
    border: 1px solid var(--topbar-border);
    border-radius: 6px;
    background: none;
    color: inherit;
    font-size: 1rem;
    line-height: 1;
    cursor: default;
  }
  .step:hover {
    background: var(--topbar-border);
  }
  .num {
    width: 3.2rem;
    padding: 0.3rem;
    border: 1px solid var(--topbar-border);
    border-radius: 6px;
    background: var(--bg);
    color: inherit;
    font: inherit;
    text-align: center;
    appearance: textfield;
  }
  .num::-webkit-inner-spin-button,
  .num::-webkit-outer-spin-button {
    appearance: none;
    margin: 0;
  }
  .recorder {
    align-self: flex-start;
    min-width: 12rem;
    padding: 0.5rem 0.7rem;
    border: 1px solid var(--topbar-border);
    border-radius: 7px;
    background: var(--bg);
    color: inherit;
    font: inherit;
    text-align: center;
    cursor: default;
    max-width: 100%;
    overflow: hidden;
    flex-shrink: 0;
  }
  .recorder.recording {
    border-color: var(--accent);
    box-shadow: 0 0 0 2px color-mix(in srgb, var(--accent) 35%, transparent);
    opacity: 0.85;
  }
  .hint {
    font-size: 0.75rem;
    opacity: 0.5;
  }
  .error {
    color: var(--danger);
    font-size: 0.78rem;
  }
  .save-failed {
    margin: 0 0 0.75rem;
  }
  .text-input {
    align-self: flex-start;
    min-width: 12rem;
    padding: 0.35rem 0.5rem;
    border: 1px solid var(--topbar-border);
    border-radius: 6px;
    background: var(--bg);
    color: inherit;
    font: inherit;
  }
  .size-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.7rem;
  }
  .size-value {
    font-variant-numeric: tabular-nums;
  }
  .shortcut-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
  }
  .shortcut-group {
    display: flex;
    flex-direction: column;
    gap: 0.35rem;
  }
  .group-title {
    margin: 0.4rem 0 0.1rem;
    font-size: 0.78rem;
    font-weight: 600;
    opacity: 0.6;
  }
  .shortcut-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 0.5rem;
  }
  .shortcut-name {
    flex: 1 1 0;
    min-width: 0;
  }
  .shortcut-row .recorder {
    flex: 0 0 auto;
    min-width: 9rem;
    padding: 0.3rem 0.5rem;
  }
  .shortcut-keys {
    font-family: ui-monospace, monospace;
    opacity: 0.7;
    white-space: nowrap;
  }
  .badge {
    padding: 0.05rem 0.45rem;
    border: 1px solid var(--topbar-border);
    border-radius: 999px;
    font-size: 0.72rem;
    opacity: 0.6;
    white-space: nowrap;
  }
  .group-toggle {
    align-self: flex-start;
    display: inline-flex;
    align-items: center;
    gap: 0.35rem;
    padding: 0.2rem 0;
    border: none;
    background: none;
    color: inherit;
    font: inherit;
    font-weight: 600;
    cursor: default;
    max-width: 100%;
    overflow: hidden;
    flex-shrink: 0;
  }
  .chevron {
    display: inline-block;
    width: 0.8rem;
  }
  .btn {
    padding: 0.35rem 0.8rem;
    border: 1px solid var(--topbar-border);
    border-radius: 6px;
    background: none;
    color: inherit;
    font: inherit;
    cursor: default;
    max-width: 100%;
    overflow: hidden;
    flex-shrink: 0;
  }
  .btn:hover:not(:disabled) {
    background: var(--topbar-border);
  }
  .btn:disabled {
    opacity: 0.4;
    cursor: default;
  }
  .toggle {
    display: flex;
    align-items: center;
    gap: 0.5rem;
  }
  .snapshot-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
  }
  /* A lone button in a column field would otherwise stretch the full width. */
  .default-apps-action {
    align-self: flex-start;
  }
  .select {
    align-self: flex-start;
    min-width: 8rem;
    padding: 0.35rem;
    border: 1px solid var(--topbar-border);
    border-radius: 6px;
    background: var(--bg);
    color: inherit;
    font: inherit;
  }
  /* The appearance pane fills the window height so the preview can stretch and
     the listbox gets a real scroll region instead of growing the pane. The
     language list wants the same self-scrolling listbox. */
  .pane:has(.theme-layout),
  .pane:has(.lang-layout) {
    overflow: hidden;
  }
  /* Language pane: the locale list on the left, the string editor on the right,
     mirroring the theme pane's split. */
  .lang-layout {
    display: flex;
    gap: 1rem;
    align-items: stretch;
    flex: 1 1 auto;
    min-height: 0;
  }
  /* Left column: the listbox plus the import/export/reset/delete actions.
     `min-width: 0` is required, not cosmetic: a flex item's automatic minimum
     size would otherwise let the longest non-wrapping label (e.g. "Português
     (Brasil) (Brazilian Portuguese)") stretch this column past its basis and
     push the editor out of the window. Pinned here, long labels are
     clipped inside the listbox instead. */
  .lang-side {
    display: flex;
    flex-direction: column;
    flex: 0 0 250px;
    min-width: 0;
    gap: 0.5rem;
    min-height: 0;
  }
  /* Plain divider between the compiled locales and the deletable data locales. */
  .list-divider {
    margin: 0.35rem 0.5rem;
    border-top: 1px solid var(--topbar-border);
  }
  /* Right column: hosts the editor, which keeps its toolbar pinned and scrolls
     its own ~170 string rows. */
  .lang-detail {
    display: flex;
    flex: 1 1 auto;
    min-width: 0;
    min-height: 0;
  }
  .lang-hint {
    margin: 0;
    opacity: 0.6;
  }
  /* Marks the row whose editor has unsaved edits, so the state is visible even
     while scrolled away from the toolbar. */
  .dirty-dot {
    margin-left: 0.3rem;
    color: var(--accent);
  }
  .theme-layout {
    display: flex;
    gap: 1rem;
    align-items: stretch;
    flex: 1 1 auto;
    min-height: 0;
  }
  /* Left column: the listbox plus the duplicate/import actions below it. */
  .theme-side {
    display: flex;
    flex-direction: column;
    flex: 0 0 190px;
    min-width: 0;
    gap: 0.5rem;
    min-height: 0;
  }
  /* Open listbox styled like an expanded <select>: fixed width, own scroll. */
  .theme-listbox {
    flex: 1 1 auto;
    display: flex;
    flex-direction: column;
    padding: 0.25rem;
    border: 1px solid var(--topbar-border);
    border-radius: 8px;
    background: var(--bg);
    overflow-y: auto;
    min-height: 0;
  }
  .theme-actions {
    display: flex;
    flex-direction: column;
    gap: 0.35rem;
  }
  .theme-actions .btn {
    width: 100%;
  }
  /* Right column: the read-only preview on top, the editor/actions below,
     scrolling on its own so the 16 color rows never widen or scroll the pane. */
  .theme-detail {
    display: flex;
    flex-direction: column;
    gap: 0.7rem;
    flex: 1 1 auto;
    min-width: 0;
    min-height: 0;
  }
  .theme-editor {
    display: flex;
    flex-direction: column;
    gap: 0.6rem;
    overflow-y: auto;
    min-height: 0;
  }
  .theme-editor-actions {
    display: flex;
    flex-wrap: wrap;
    gap: 0.5rem;
  }
  .modal-overlay {
    position: fixed;
    inset: 0;
    display: flex;
    align-items: center;
    justify-content: center;
    background: color-mix(in srgb, #000 45%, transparent);
    z-index: 10;
  }
  .modal-card {
    display: flex;
    flex-direction: column;
    gap: 0.7rem;
    min-width: 16rem;
    max-width: calc(85% - 2rem - 2px);
    max-height: calc(85% - 2rem - 2px);
    padding: 1rem;
    border: 1px solid var(--topbar-border);
    border-radius: 10px;
    background: var(--bg);
    box-shadow: 0 8px 30px color-mix(in srgb, #000 35%, transparent);
  }
  .modal-scroll {
    display: flex;
    flex-direction: column;
    gap: 0.7rem;
    flex: 1 1 auto;
    min-height: 0;
    overflow-y: auto;
  }
  .modal-title {
    font-size: 0.82rem;
    font-weight: 600;
  }
  .modal-body {
    font-size: 0.8rem;
    opacity: 0.8;
    overflow-wrap: anywhere;
  }
  .modal-card .text-input {
    align-self: stretch;
    min-width: 0;
  }
  .modal-actions {
    flex: 0 0 auto;
    display: flex;
    flex-wrap: wrap;
    justify-content: flex-end;
    gap: 0.5rem;
  }
  .color-group {
    display: flex;
    flex-direction: column;
    gap: 0.15rem;
  }
  .color-row {
    display: flex;
    align-items: center;
    gap: 0.5rem;
    padding: 0.15rem 0.5rem;
  }
  .color-label {
    flex: 1 1 auto;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    font-size: 0.8rem;
  }
  .color-swatch {
    flex: 0 0 auto;
    width: 1.8rem;
    height: 1.5rem;
    padding: 0;
    border: 1px solid var(--topbar-border);
    border-radius: 4px;
    background: none;
    cursor: default;
  }
  .color-hex {
    flex: 0 0 4.6rem;
    font-family: ui-monospace, monospace;
    font-size: 0.75rem;
    opacity: 0.6;
  }
  .theme-optgroup-label {
    padding: 0.35rem 0.5rem 0.2rem;
    font-size: 0.72rem;
    font-weight: 600;
    opacity: 0.5;
  }
  .theme-optgroup-label:not(:first-child) {
    margin-top: 0.35rem;
    border-top: 1px solid var(--topbar-border);
    padding-top: 0.5rem;
  }
  .theme-option {
    /* overflow: hidden drops a flex item's minimum height to 0, so a list
       taller than its box would squash every row instead of scrolling. */
    flex: 0 0 auto;
    padding: 0.32rem 0.6rem;
    border: none;
    border-radius: 5px;
    background: none;
    color: inherit;
    font: inherit;
    text-align: left;
    cursor: default;
    white-space: nowrap;
    overflow: hidden;
    max-width: 100%;
    display: flex;
    align-items: center;
  }
  .theme-option:hover {
    background: var(--topbar-border);
  }
  .theme-option.selected {
    background: var(--accent);
    color: #fff;
  }
</style>
