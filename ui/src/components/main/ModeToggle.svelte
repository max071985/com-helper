<!-- Compare | Edit segmented toggle (radio group). Compare hides every workflow-editing control. -->
<script lang="ts">
  import { tick } from "svelte";
  import { app } from "../../lib/state.svelte";
  import { help } from "../../lib/help-tooltip.svelte";

  const OPTS = [{ v: "compare", label: "Compare", id: "modeCompare" }, { v: "edit", label: "Edit", id: "modeEdit" }] as const;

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

<div class="seg" role="radiogroup" aria-label="Mode">
  {#each OPTS as o (o.v)}
    <button type="button" role="radio" onkeydown={onKey} aria-checked={app.mode === o.v} tabindex={app.mode === o.v ? 0 : -1}
      class:on={app.mode === o.v} onclick={() => app.setMode(o.v)} use:help={o.id}>{o.label}</button>
  {/each}
</div>

<style>
  .seg { display: inline-flex; border: 1px solid var(--border-strong); border-radius: var(--radius); overflow: hidden; }
  .seg button { border: 0; border-radius: 0; background: var(--surface); padding: 4px 12px; font-weight: 600; }
  .seg button + button { border-left: 1px solid var(--border-strong); }
  .seg button.on { background: var(--accent); color: var(--accent-text); }
  .seg button.on:hover:not(:disabled) { background: var(--accent); }
  .seg button:focus-visible { outline: 2px solid var(--accent); outline-offset: -3px; }
  .seg button.on:focus-visible { outline-color: var(--accent-text); }
</style>
