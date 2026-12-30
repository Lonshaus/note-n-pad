<script lang="ts">
  // Copyright © 2026 Lonshaus
  // SPDX-License-Identifier: GPL-3.0-only

  import { onMount } from 'svelte';
  import { invoke } from '@tauri-apps/api/core';
  import type { TransactionSpec } from '@codemirror/state';
  import type { EditorView } from '@codemirror/view';
  import { isModalOpen, whenNoModal } from '../ConfirmModal.svelte';
  import { t, type I18nKey } from '../i18n';
  import { isLite } from '../state/edition.svelte';
  import { marquee } from '../util/marquee';
  import { pasteLocks } from '../util/pasteLock';
  import { STICKY_KEY } from '../util/pasteFlow';
  import { focusEditorIfIdle } from '../util/editorFocus';
  import { keepingScroll, takeUnheldFocus } from './editorTurn';
  import { handOver } from './clipboardHandlers';
  import {
    fontChoices,
    selectionValues,
    STICKY_SIZES,
    toggledAttr,
    type FormatAttrs,
  } from './format';
  import { formatCommand, formatField } from './formatField';
  import { isListKind, toggleList } from './lists';
  import type { ListKind } from './marker';
  import { placeList, placeToolIn, type CaretRect } from './place';
  import { escapeTool, watchTool } from './toolEvents';
  import {
    afterAction,
    focusAfter,
    holdsFocus,
    holdsPress,
    inSight,
    passesFocusOn,
    returnsFocus,
    toolShows,
    type ToolList,
  } from './toolState';
  import { watchView } from './viewWatch';

  let { view }: { view: EditorView } = $props();
  /** What the toolbar shows of the editor, read after each change. */
  interface Shown {
    caret: CaretRect;
    area: { width: number; height: number };
    /** Where the text scrolls, inside the area; panels take the rest. */
    text: { left: number; top: number; width: number; height: number };
    font: string | null;
    size: number | null;
    bold: boolean | null;
    italic: boolean | null;
    used: string[];
    lists: Record<ListKind, boolean>;
  }
  const LIST_BUTTONS: { kind: ListKind; key: I18nKey }[] = [
    { kind: 'bullet', key: 'sticky.format.bullets' },
    { kind: 'number', key: 'sticky.format.numbers' },
    { kind: 'check', key: 'sticky.format.checkboxes' },
  ];
  // The outer widths of the lists, as the styles below set them.
  const LIST_WIDTH: Record<ToolList, number> = { font: 186, size: 62 };
  let shown = $state.raw<Shown | null>(null);
  let open = $state<ToolList | null>(null);
  // Where the button of the open list is in the row.
  let buttonOffset = $state(0);
  // That button, which gets the focus back after a choice made by keyboard.
  let listButton: HTMLElement | undefined;
  // Every installed family, asked for when the font list first opens.
  let families = $state.raw<string[] | null>(null);
  let width = $state(0);
  let height = $state(0);
  let root = $state<HTMLDivElement>();
  let events: ReturnType<typeof watchTool>;
  let frame = 0;

  const placement = $derived(
    shown === null
      ? null
      : placeToolIn(shown.caret, { width, height }, shown.text),
  );
  const list = $derived(
    open === null || placement === null || shown === null
      ? null
      : placeList(
          { top: placement.top, height },
          placement.left + buttonOffset,
          LIST_WIDTH[open],
          shown.area,
        ),
  );
  const fontName = (name: string): string =>
    name === '' ? t('sticky.format.systemFont') : name;
  // The button is too narrow for the list's name of the system font.
  const fontLabel = $derived(
    shown === null || shown.font === null
      ? '—'
      : shown.font || t('sticky.format.systemFontShort'),
  );
  const sizeLabel = $derived(String(shown?.size ?? '—'));

  function read(): Shown | null {
    const { state } = view;
    const { main, ranges } = state.selection;
    const coords = view.coordsAtPos(
      main.head,
      main.head > main.anchor ? -1 : 1,
    );
    const scroller = view.scrollDOM.getBoundingClientRect();
    const { mouseDown, dismissed } = events.state();
    const shows = toolShows({
      full: !isLite(),
      selected: !main.empty,
      mouseDown,
      composing: view.compositionStarted,
      locked: pasteLocks.has(STICKY_KEY) || state.readOnly,
      dialog: isModalOpen(),
      dismissed,
      inSight: inSight(coords, scroller),
    });
    if (!shows || coords === null) {
      return null;
    }
    const box = view.dom.getBoundingClientRect();
    const format = state.field(formatField);
    const values = selectionValues(format, ranges, state.doc);
    return {
      caret: {
        left: coords.left - box.left,
        top: coords.top - box.top,
        bottom: coords.bottom - box.top,
      },
      area: { width: box.width, height: box.height },
      text: {
        left: scroller.left - box.left,
        top: scroller.top - box.top,
        width: scroller.width,
        height: scroller.height,
      },
      font: values.font,
      size: values.size,
      bold: values.bold,
      italic: values.italic,
      used: [format.font, ...format.runs.map((run) => run.font ?? '')],
      lists: {
        bullet: isListKind(state, 'bullet'),
        number: isListKind(state, 'number'),
        check: isListKind(state, 'check'),
      },
    };
  }

  function refresh(): void {
    frame = 0;
    const next = read();
    // Asked before the elements are removed, which leaves the body the focus.
    if (
      next === null &&
      holdsFocus(document.activeElement, root, document.hasFocus())
    ) {
      giveBackFocus();
    }
    // A dialog that found the focus on the toolbar cannot put it back there.
    if (next === null && shown !== null && isModalOpen()) {
      whenNoModal(() => takeUnheldFocus(view));
    }
    shown = next;
    if (next === null) {
      open = afterAction(open, 'hide').open;
    }
  }
  // Layout is read after the editor has finished its own update.
  function schedule(): void {
    if (frame === 0) {
      frame = requestAnimationFrame(refresh);
    }
  }

  function run(
    spec: TransactionSpec | null,
    action: 'choice' | 'command',
  ): void {
    if (spec !== null) {
      view.dispatch(spec);
    }
    // Asked while a focused entry is still there.
    const next = focusAfter(
      action,
      root?.contains(document.activeElement) === true,
    );
    open = afterAction(open, action).open;
    if (next === 'editor') {
      keepingScroll(view.scrollDOM, () => view.focus());
    } else if (next === 'listButton') {
      listButton?.focus({ preventScroll: true });
    }
    schedule();
  }

  function setAttr(attr: FormatAttrs, action: 'choice' | 'command'): void {
    run(formatCommand(view.state, attr), action);
  }
  // The toolbar, or one of its buttons reached by keyboard, can have the focus.
  function giveBackFocus(): void {
    if (returnsFocus(document.activeElement, root)) {
      keepingScroll(view.scrollDOM, () =>
        focusEditorIfIdle(view, isModalOpen()),
      );
    }
  }

  function loadFamilies(): void {
    if (families === null) {
      void invoke<string[]>('list_font_families')
        .then((found) => {
          families = found;
        })
        .catch((e: unknown) => console.error('list_font_families failed', e));
    }
  }

  function pressList(name: ToolList, button: HTMLElement): void {
    const next = afterAction(open, name).open;
    if (next !== null) {
      buttonOffset = button.offsetLeft;
      listButton = button;
    }
    open = next;
    if (next === 'font') {
      loadFamilies();
    }
  }
  // Scrolls a list that has just opened to its current entry.
  function showCurrent(scroller: HTMLElement): void {
    const current = scroller.querySelector<HTMLElement>('.current');
    if (current !== null) {
      scroller.scrollTop =
        current.offsetTop - (scroller.clientHeight - current.offsetHeight) / 2;
    }
  }
  // Again when the families arrive, which moves the entry.
  function showCurrentFont(scroller: HTMLElement): void {
    void families;
    showCurrent(scroller);
  }

  onMount(() => {
    events = watchTool(
      {
        document,
        window,
        scroller: view.scrollDOM,
        inTool: (target) => root?.contains(target as Node) === true,
        inEditor: (target) => view.dom.contains(target as Node),
        inContent: (target) => view.contentDOM.contains(target as Node),
        focused: () => document.activeElement,
      },
      {
        schedule,
        refresh,
        giveBackFocus,
        clipboard: (event) => handOver(event, view),
        escape: (event) =>
          escapeTool(event, {
            shown: shown !== null,
            dialog: isModalOpen(),
            open,
            setOpen: (next) => (open = next),
            giveBackFocus,
          }),
      },
    );
    const unwatch = watchView(view, (update) => {
      if (!update.startState.selection.eq(update.state.selection)) {
        events.selectionChanged();
      }
      schedule();
    });
    const resized = new ResizeObserver(schedule);
    // A panel that opens or closes changes this one.
    resized.observe(view.scrollDOM);
    resized.observe(view.dom);
    schedule();
    return () => {
      unwatch();
      events.stop();
      resized.disconnect();
      cancelAnimationFrame(frame);
      frame = 0;
    };
  });
</script>

{#if placement !== null && shown !== null}
  <div
    class="format-tool"
    role="toolbar"
    tabindex="-1"
    bind:this={root}
    bind:offsetWidth={width}
    bind:offsetHeight={height}
    style:left="{placement.left}px"
    style:top="{placement.top}px"
    style:visibility={width === 0 ? 'hidden' : null}
    onmousedown={(e) => {
      if (holdsPress(e.target as Element)) {
        e.preventDefault();
        // Held, the press leaves the focus on a button reached by keyboard.
        giveBackFocus();
      }
    }}
    onfocusin={(e) => {
      if (passesFocusOn(e.target as Element)) {
        giveBackFocus();
      }
    }}
  >
    <div class="row">
      <button
        class="tool-btn font"
        title={t('sticky.format.font')}
        aria-haspopup="true"
        aria-expanded={open === 'font'}
        onclick={(e) => pressList('font', e.currentTarget)}
      >
        <span class="marquee" {@attach marquee(() => fontLabel)}>
          <span>{fontLabel}</span>
        </span>
      </button>
      <button
        class="tool-btn size"
        title={t('sticky.format.size')}
        aria-haspopup="true"
        aria-expanded={open === 'size'}
        onclick={(e) => pressList('size', e.currentTarget)}
      >
        <span class="marquee" {@attach marquee(() => sizeLabel)}>
          <span>{sizeLabel}</span>
        </span>
      </button>
      <button
        class={['tool-btn icon', { current: shown.bold === true }]}
        title={t('sticky.format.bold')}
        aria-label={t('sticky.format.bold')}
        aria-pressed={shown.bold === true}
        onclick={() =>
          setAttr(toggledAttr('bold', shown?.bold ?? null), 'command')}
      >
        <svg
          viewBox="0 0 24 24"
          width="15"
          height="15"
          fill="none"
          stroke="currentColor"
          stroke-width="2.6"
          stroke-linecap="round"
          stroke-linejoin="round"
          aria-hidden="true"
        >
          <path d="M7 5h6a3.5 3.5 0 0 1 0 7H7zM7 12h7a3.5 3.5 0 0 1 0 7H7z" />
        </svg>
      </button>
      <button
        class={['tool-btn icon', { current: shown.italic === true }]}
        title={t('sticky.format.italic')}
        aria-label={t('sticky.format.italic')}
        aria-pressed={shown.italic === true}
        onclick={() =>
          setAttr(toggledAttr('italic', shown?.italic ?? null), 'command')}
      >
        <svg
          viewBox="0 0 24 24"
          width="15"
          height="15"
          fill="none"
          stroke="currentColor"
          stroke-width="1.8"
          stroke-linecap="round"
          stroke-linejoin="round"
          aria-hidden="true"
        >
          <path d="M10 5h8M6 19h8M14.5 5l-5 14" />
        </svg>
      </button>
      {#each LIST_BUTTONS as { kind, key } (kind)}
        <button
          class={['tool-btn icon', { current: shown.lists[kind] }]}
          title={t(key)}
          aria-label={t(key)}
          aria-pressed={shown.lists[kind]}
          onclick={() => run(toggleList(view.state, kind), 'command')}
        >
          <svg
            viewBox="0 0 24 24"
            width="15"
            height="15"
            fill="none"
            stroke="currentColor"
            stroke-width="1.8"
            stroke-linecap="round"
            stroke-linejoin="round"
            aria-hidden="true"
          >
            {#if kind === 'bullet'}
              <path d="M9 6h11M9 12h11M9 18h11M4 6h.01M4 12h.01M4 18h.01" />
            {:else if kind === 'number'}
              <path
                d="M10 6h10M10 12h10M10 18h10M4 4l1-1v5M3.5 14.5a1.2 1.2 0 0 1 2.2.7c0 1-2.2 2.3-2.2 3.3H6"
              />
            {:else}
              <path d="M13 6h7M13 12h7M13 18h7M3 7l2 2 4-4M3 15h5v5H3z" />
            {/if}
          </svg>
        </button>
      {/each}
    </div>
    {#if open !== null && list !== null}
      <div
        class={['list-box', open === 'font' ? 'fonts' : 'sizes']}
        style:left="{list.left - placement.left}px"
        style:top={list.side === 'below' ? 'calc(100% + 2px)' : null}
        style:bottom={list.side === 'above' ? 'calc(100% + 2px)' : null}
        style:max-height="{list.maxHeight}px"
      >
        {#if open === 'font'}
          <div class="list" {@attach showCurrentFont}>
            {#each ['', ...fontChoices(families ?? [], shown.used)] as name (name)}
              <button
                class={['item', { current: shown.font === name }]}
                onclick={() => setAttr({ font: name }, 'choice')}
              >
                <span class="marquee" {@attach marquee(() => fontName(name))}>
                  <span>{fontName(name)}</span>
                </span>
              </button>
            {/each}
          </div>
        {:else}
          <div class="list" {@attach showCurrent}>
            {#each STICKY_SIZES as size (size)}
              <button
                class={['item', { current: shown.size === size }]}
                onclick={() => setAttr({ size }, 'choice')}
              >
                <span class="marquee" {@attach marquee(() => String(size))}>
                  <span>{size}</span>
                </span>
              </button>
            {/each}
          </div>
        {/if}
      </div>
    {/if}
  </div>
{/if}

<style>
  .format-tool {
    position: absolute;
    /* An open list lies over CodeMirror's panels, which have z-index 300. */
    z-index: 301;
    box-sizing: border-box;
    /* Its size must not follow where it is put. */
    width: max-content;
    max-width: 100%;
    color: var(--sticky-fg);
    font-size: 12px;
  }
  .format-tool,
  .list-box {
    padding: 3px;
    border-radius: 6px;
    background: linear-gradient(var(--sticky-bg-top), var(--sticky-bg));
    box-shadow: 0 4px 16px rgba(0, 0, 0, 0.28);
  }
  .row {
    display: flex;
    align-items: center;
    gap: 2px;
  }
  .list-box {
    position: absolute;
    display: flex;
    flex-direction: column;
    box-sizing: border-box;
  }
  .list-box.fonts {
    width: 186px;
  }
  .list-box.sizes {
    width: 62px;
  }
  .list {
    position: relative;
    display: flex;
    flex-direction: column;
    min-height: 0;
    overflow-y: auto;
  }
  .tool-btn,
  .item {
    appearance: none;
    -webkit-appearance: none;
    padding: 3px 6px;
    border: none;
    border-radius: 4px;
    background: none;
    color: inherit;
    font: inherit;
    cursor: default;
    max-width: 100%;
    overflow: hidden;
    flex-shrink: 0;
  }
  .item {
    display: block;
    width: 100%;
    text-align: left;
    white-space: nowrap;
  }
  .tool-btn.font {
    width: 96px;
  }
  .tool-btn.size {
    width: 34px;
  }
  .tool-btn.icon {
    display: flex;
    align-items: center;
    justify-content: center;
    width: 26px;
    height: 24px;
    padding: 0;
  }
  .tool-btn:hover,
  .item:hover {
    background: var(--sticky-scrim);
  }
  .tool-btn.current,
  .item.current {
    color: var(--sticky-accent);
    font-weight: 600;
  }
</style>
