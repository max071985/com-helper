<!-- Compare | Edit segmented pill toggle (radio group). Compare hides workflow authoring/execution chrome. -->
<script lang="ts">
  import { tick } from "svelte";
  import { app } from "../../lib/state.svelte";
  import { help } from "../../lib/help-tooltip.svelte";

  const OPTS = [
    { v: "compare", label: "Compare", id: "modeCompare" },
    { v: "edit", label: "Edit", id: "modeEdit" },
  ] as const;

  function onKey(e: KeyboardEvent) {
    if (e.key === "ArrowLeft" || e.key === "ArrowRight" || e.key === "ArrowUp" || e.key === "ArrowDown") {
      e.preventDefault();
      const group = (e.currentTarget as HTMLElement).parentElement;
      void app.setMode(app.mode === "compare" ? "edit" : "compare").then(async () => {
        await tick();
        group?.querySelector<HTMLButtonElement>('[aria-checked="true"]')?.focus();
      });
    }
  }
</script>

<div class="seg" role="radiogroup" aria-label="Workspace mode">
  {#each OPTS as o (o.v)}
    <button
      type="button"
      role="radio"
      onkeydown={onKey}
      aria-checked={app.mode === o.v}
      tabindex={app.mode === o.v ? 0 : -1}
      class:on={app.mode === o.v}
      onclick={() => app.setMode(o.v)}
      use:help={o.id}
    >
      {#if o.v === "compare"}
        <svg class="ico" viewBox="0 0 16 16" aria-hidden="true">
          <rect x="1.5" y="2.5" width="5" height="11" rx="1" fill="none" stroke="currentColor" stroke-width="1.4" />
          <rect x="9.5" y="2.5" width="5" height="11" rx="1" fill="none" stroke="currentColor" stroke-width="1.4" />
        </svg>
      {:else}
        <svg class="ico" viewBox="0 0 16 16" aria-hidden="true">
          <path d="M11.6 2.4a1.4 1.4 0 0 1 2 2L6 12l-3 .7.7-3 7.9-7.3z" fill="none" stroke="currentColor" stroke-width="1.4" stroke-linejoin="round" />
        </svg>
      {/if}
      <span>{o.label}</span>
      {#if o.v === "edit" && app.dirty && !app.editMode}
        <span class="dirty-dot" title="Unsaved workflow edits"></span>
      {/if}
    </button>
  {/each}
</div>

<style>
  .seg {
    display: inline-flex;
    align-items: center;
    gap: 2px;
    padding: 2px;
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: 8px;
  }
  .seg button {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    border: 1px solid transparent;
    border-radius: 6px;
    background: transparent;
    color: var(--text-muted);
    padding: 3px 10px;
    font-weight: 600;
    font-size: var(--fs-sm);
    line-height: 1.3;
    transition: background-color 120ms ease, color 120ms ease, border-color 120ms ease;
  }
  .seg button:hover:not(:disabled):not(.on) {
    color: var(--text);
    background: color-mix(in srgb, var(--surface) 55%, transparent);
  }
  .seg button.on {
    background: var(--surface);
    color: var(--accent);
    border-color: var(--border);
    box-shadow: 0 1px 2px rgba(15, 23, 42, 0.08);
  }
  .seg button.on:hover:not(:disabled) {
    background: var(--surface);
  }
  .seg button:focus-visible {
    outline: 2px solid var(--accent);
    outline-offset: -1px;
  }
  .ico {
    width: 13px;
    height: 13px;
    flex: none;
  }
  .dirty-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--warn);
    flex: none;
  }
</style>
