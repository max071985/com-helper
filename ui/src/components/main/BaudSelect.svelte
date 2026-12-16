<script lang="ts">
  import type { HelpId } from "../../lib/help";
  import { help, helpTip } from "../../lib/help-tooltip.svelte";

  interface Props {
    id?: string;
    value: string;
    options: readonly number[];
    autoValue?: string;
    disabled?: boolean;
    helpId?: HelpId;
  }

  interface Item {
    value: string;
    label: string;
    hint?: string;
    isAuto?: boolean;
  }

  let { id = "baud", value = $bindable(), options, autoValue = "Auto", disabled = false, helpId }: Props = $props();

  let rootEl: HTMLDivElement | undefined = $state();
  let inputEl: HTMLInputElement | undefined = $state();
  let open = $state(false);
  let activeIndex = $state(-1);

  const items = $derived<Item[]>([
    { value: autoValue, label: autoValue, hint: "find", isAuto: true },
    ...options.map((b) => ({ value: String(b), label: String(b) })),
  ]);

  const isAuto = $derived(value.trim().toLowerCase() === autoValue.toLowerCase());

  $effect(() => {
    if (disabled) {
      open = false;
      activeIndex = -1;
    }
  });

  function openMenu() {
    if (disabled) return;
    helpTip.dismiss();
    open = true;
    const idx = items.findIndex((it) => it.value.toLowerCase() === value.trim().toLowerCase());
    activeIndex = idx;
  }

  function closeMenu() {
    open = false;
    activeIndex = -1;
  }

  function choose(item: Item) {
    value = item.value;
    closeMenu();
    inputEl?.focus();
  }

  function onInputClick() {
    if (disabled) return;
    openMenu();
    if (isAuto) {
      inputEl?.select();
    }
  }

  function onInput() {
    if (!open) open = true;
    activeIndex = -1;
  }

  function onToggleMouseDown(e: MouseEvent) {
    if (e.button !== 0 || disabled) return;
    e.preventDefault();
    inputEl?.focus();
    if (open) closeMenu();
    else openMenu();
  }

  function onKeyDown(e: KeyboardEvent) {
    if (disabled) return;
    if (e.key === "ArrowDown") {
      e.preventDefault();
      if (!open) {
        openMenu();
        if (activeIndex < 0) activeIndex = 0;
      } else {
        activeIndex = (activeIndex + 1) % items.length;
      }
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      if (!open) {
        openMenu();
        if (activeIndex < 0) activeIndex = items.length - 1;
      } else {
        activeIndex = (activeIndex - 1 + items.length) % items.length;
      }
    } else if (e.key === "Enter") {
      if (open && activeIndex >= 0 && activeIndex < items.length) {
        e.preventDefault();
        choose(items[activeIndex]);
      } else {
        closeMenu();
      }
    } else if (e.key === "Escape") {
      if (open) {
        e.preventDefault();
        e.stopPropagation();
        closeMenu();
      }
    } else if (e.key === "Tab") {
      closeMenu();
    }
  }

  function onWindowPointerDown(e: PointerEvent) {
    if (open && rootEl && !rootEl.contains(e.target as Node | null)) {
      closeMenu();
    }
  }
</script>

<svelte:window onpointerdown={onWindowPointerDown} />

<div class="baud-wrap" bind:this={rootEl}>
  <div class="combo" class:disabled class:auto={isAuto} use:help={helpId}>
    <input
      {id}
      bind:this={inputEl}
      type="text"
      bind:value
      {disabled}
      role="combobox"
      aria-autocomplete="list"
      aria-expanded={open}
      aria-controls="{id}-listbox"
      aria-activedescendant={open && activeIndex >= 0 ? `${id}-opt-${activeIndex}` : undefined}
      inputmode="numeric"
      spellcheck="false"
      autocomplete="off"
      onclick={onInputClick}
      oninput={onInput}
      onkeydown={onKeyDown}
    />
    <button
      type="button"
      class="drop"
      tabindex="-1"
      aria-label="Show baud rate options"
      aria-expanded={open}
      {disabled}
      onmousedown={onToggleMouseDown}
    >▾</button>
  </div>

  {#if open}
    <div id="{id}-listbox" class="menu" role="listbox" aria-label="Baud rate options">
      {#each items as item, idx (item.value)}
        {@const selected = item.value.toLowerCase() === value.trim().toLowerCase()}
        <button
          id="{id}-opt-{idx}"
          type="button"
          class="opt"
          class:active={idx === activeIndex}
          class:selected
          class:is-auto={item.isAuto}
          role="option"
          aria-selected={selected}
          onmousedown={(e) => {
            if (e.button === 0) {
              e.preventDefault();
              choose(item);
            }
          }}
        >
          <span class="lbl">{item.label}</span>
          {#if item.hint}
            <span class="hint">{item.hint}</span>
          {:else if selected}
            <span class="check" aria-hidden="true">✓</span>
          {/if}
        </button>
        {#if item.isAuto}
          <hr class="sep" />
        {/if}
      {/each}
    </div>
  {/if}
</div>

<style>
  .baud-wrap { position: relative; width: 108px; }
  .combo {
    display: flex; align-items: stretch;
    background: var(--surface); border: 1px solid var(--border-strong); border-radius: var(--radius);
    overflow: hidden;
  }
  .combo:focus-within { outline: 2px solid var(--accent); outline-offset: -1px; }
  .combo.disabled { opacity: 0.5; }
  .combo input[type="text"] {
    flex: 1; min-width: 0; width: 0;
    border: none; border-radius: 0; background: transparent;
    padding: 4px 2px 4px 8px; outline: none;
  }
  .combo.auto input[type="text"] { color: var(--accent); font-weight: 600; }
  .combo button.drop {
    flex: none; border: none; border-radius: 0; background: transparent;
    padding: 0 6px; color: var(--text-muted); font-size: var(--fs-xs); line-height: 1;
  }
  .combo button.drop:hover:not(:disabled) { background: var(--surface-2); color: var(--text); }
  .menu {
    position: absolute; top: calc(100% + 4px); left: 0; min-width: 100%; z-index: 40;
    padding: 4px; display: flex; flex-direction: column;
    background: var(--surface); border: 1px solid var(--border-strong); border-radius: var(--radius);
    box-shadow: var(--shadow);
  }
  .menu button.opt {
    border: none; background: transparent; border-radius: var(--radius-sm);
    padding: 4px 8px; text-align: left;
    display: flex; align-items: center; justify-content: space-between; gap: 10px;
    font-variant-numeric: tabular-nums;
  }
  .menu button.opt.is-auto { color: var(--accent); font-weight: 600; }
  .menu button.opt:hover:not(:disabled),
  .menu button.opt.active { background: var(--accent-soft); }
  .menu button.opt.selected:not(:hover):not(.active) { background: var(--surface-2); }
  .hint { color: var(--text-faint); font-size: var(--fs-xs); font-weight: 400; }
  .check { color: var(--accent); font-size: var(--fs-xs); font-weight: 700; }
  .sep { border: none; border-top: 1px solid var(--border); margin: 4px 2px; }
</style>
