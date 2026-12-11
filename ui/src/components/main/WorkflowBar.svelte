<script lang="ts">
  import { app, RECORDED_KEY } from "../../lib/state.svelte";
  import Modal from "../Modal.svelte";

  let menuOpen = $state(false);
  let menuEl: HTMLDivElement | undefined = $state();

  function onWin(e: MouseEvent) {
    if (menuOpen && menuEl && !menuEl.contains(e.target as Node)) menuOpen = false;
  }
  function onKey(e: KeyboardEvent) { if (e.key === "Escape") menuOpen = false; }
  function pick(fn: () => void) { menuOpen = false; fn(); }

  const tone = $derived({ neutral: "", info: "badge-info", ok: "badge-pass", warn: "badge-warn", fail: "badge-fail" }[app.pill.tone]);
  const hasSel = $derived(app.selectedStep !== null);
  const selectValue = $derived(app.selectedKey ?? "");

  async function onSelect(e: Event) {
    const el = e.currentTarget as HTMLSelectElement;
    const v = el.value;
    if (!(await app.switchKey(v === "" ? null : v))) el.value = selectValue;
  }

  // ---- name prompt for "Save Recorded…"
  let promptOpen = $state(false);
  let promptName = $state("Custom Board Check");
  function openPrompt() {
    if (!app.recorded || app.recorded.count === 0) {
      void app.alert("Record a session while sending CLI commands first.", "No Recorded Commands", "info");
      return;
    }
    promptName = "Custom Board Check";
    promptOpen = true;
  }
  async function confirmPrompt() {
    const n = promptName.trim();
    if (!n) return;
    promptOpen = false;
    await app.saveRecorded(n);
  }
</script>

<svelte:window onclick={onWin} onkeydown={onKey} />

<div class="bar">
  <label for="wf" class="muted">Workflow</label>
  <select id="wf" value={selectValue} onchange={onSelect} disabled={app.busy} class="wf">
    {#if app.selectedKey === null}<option value="">{app.workflowOptions.length ? "— select —" : "(none yet)"}</option>{/if}
    {#each app.workflowOptions as o (o.key)}<option value={o.key}>{o.label}</option>{/each}
  </select>

  <div class="menuwrap" bind:this={menuEl}>
    <button aria-haspopup="menu" aria-expanded={menuOpen} onclick={() => (menuOpen = !menuOpen)}>
      Steps {app.panelOpen ? "▴" : "▾"}
    </button>
    {#if menuOpen}
      <div class="menu" role="menu">
        <button role="menuitem" onclick={() => pick(() => (app.panelOpen = !app.panelOpen))}>{app.panelOpen ? "Hide steps panel" : "Show steps panel"}</button>
        <button role="menuitem" onclick={() => pick(() => app.openScriptEditor())}>Script Editor…</button>
        <hr />
        <button role="menuitem" disabled={!hasSel} onclick={() => pick(() => app.moveStep(-1))}>Move step up</button>
        <button role="menuitem" disabled={!hasSel} onclick={() => pick(() => app.moveStep(1))}>Move step down</button>
        <button role="menuitem" disabled={!hasSel} onclick={() => pick(() => app.removeStep())}>Remove step</button>
        <hr />
        <button role="menuitem" disabled={!app.lastResult} onclick={() => pick(() => app.exportReport())}>Export Report…</button>
        <button role="menuitem" disabled={app.lastTrace.length === 0} onclick={() => pick(() => app.showTrace())}>Run Trace…</button>
      </div>
    {/if}
  </div>
  <button onclick={() => app.openScriptEditor()} disabled={!app.inTauri}>Script Editor…</button>
  <button onclick={() => app.newWorkflow()}>+ New</button>
  <button onclick={openPrompt} disabled={!app.recorded || app.recorded.count === 0 || app.busy}>Save Recorded…</button>

  <span class="sep"></span>
  <button onclick={() => app.runSelected("baseline")} disabled={!app.canRun}>▶ Run on Good</button>
  <button class="primary" onclick={() => app.runSelected("test")} disabled={!app.canRun}>▶ Run Test (DUT)</button>
  <button class="rec" onclick={() => app.stopRun()} disabled={!app.busy}>■ Stop</button>
  <button onclick={() => app.showTrace()} disabled={app.lastTrace.length === 0}>Run Trace…</button>

  <span class="pill chip {tone}" role="status" title={app.pill.text}>{app.pill.text}</span>
</div>

<Modal open={promptOpen} title="Save Custom Workflow" width="420px" onClose={() => (promptOpen = false)}>
  <label for="rn" class="muted" style="margin-bottom:4px">Enter a name for this workflow:</label>
  <!-- svelte-ignore a11y_autofocus -->
  <input id="rn" type="text" bind:value={promptName} autofocus onkeydown={(e) => e.key === "Enter" && confirmPrompt()} />
  {#snippet footer()}
    <button onclick={() => (promptOpen = false)}>Cancel</button>
    <button class="primary" onclick={confirmPrompt} disabled={!promptName.trim()}>Save</button>
  {/snippet}
</Modal>

<style>
  .bar { display: flex; align-items: center; gap: var(--gap); padding: 8px 12px; background: var(--surface);
    border: 1px solid var(--border); border-radius: var(--radius-lg); flex-wrap: wrap; }
  .wf { min-width: 240px; max-width: 360px; }
  .sep { width: 1px; align-self: stretch; background: var(--border); margin: 0 4px; }
  .pill { margin-left: auto; font-weight: 600; font-size: var(--fs-md); padding: 3px 12px; max-width: 46ch;
    overflow: hidden; text-overflow: ellipsis; white-space: nowrap; display: inline-block; }
  .pill.badge-pass { background: var(--ok-soft); color: var(--ok); }
  .pill.badge-fail { background: var(--danger-soft); color: var(--danger); }
  .pill.badge-warn { background: var(--warn-soft); color: var(--warn); }
  .pill.badge-info { background: var(--accent-soft); color: var(--accent); }
  .menuwrap { position: relative; }
  .menu { position: absolute; top: calc(100% + 4px); left: 0; z-index: 20; min-width: 190px; padding: 4px; display: flex;
    flex-direction: column; background: var(--surface); border: 1px solid var(--border-strong); border-radius: var(--radius); box-shadow: var(--shadow); }
  .menu button { border: none; background: transparent; text-align: left; padding: 5px 10px; }
  .menu button:hover:not(:disabled) { background: var(--accent-soft); }
  .menu hr { border: none; border-top: 1px solid var(--border); margin: 4px 0; }
</style>
