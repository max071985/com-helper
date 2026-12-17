<script lang="ts">
  import { app, RECORDED_KEY } from "../../lib/state.svelte";
  import { help } from "../../lib/help-tooltip.svelte";
  import Modal from "../Modal.svelte";
  import ModeToggle from "./ModeToggle.svelte";

  const tone = $derived({ neutral: "", info: "badge-info", ok: "badge-pass", warn: "badge-warn", fail: "badge-fail" }[app.pill.tone]);
  const runReason = $derived(
    !app.connected ? "Connect to a board first"
    : app.run ? "A run is in progress"
    : app.capture !== null ? "Stop capturing first"
    : !app.hasSteps ? "Select or create a workflow with at least one step"
    : "");
  const placeholder = $derived(
    app.isNewDraft ? `${app.wfName.trim() || "New workflow"} (new, unsaved)`
    : app.workflowOptions.length ? "— select —" : "(none yet)");
  const canEdit = $derived(app.selectedKey !== null || app.isNewDraft);
  function toggleEdit() { if (app.panelOpen) void app.closePanel(); else app.panelOpen = true; }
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

<div class="bar">
  <ModeToggle />
  <span class="sep"></span>
  <label for="wf" class="muted" use:help={"workflow"}>Workflow</label>
  <select id="wf" value={selectValue} onchange={onSelect} disabled={app.busy} class="wf"
    use:help={{ id: "workflow", disabledReason: app.busy ? "A workflow run is in progress" : undefined }}>
    {#if app.selectedKey === null}<option value="">{placeholder}</option>{/if}
    {#each app.workflowOptions as o (o.key)}<option value={o.key}>{o.label}</option>{/each}
  </select>

  {#if app.dirty && !(app.editMode && app.panelOpen)}<span class="chip unsaved" title="This workflow has unsaved changes — switch to Edit mode to save (Ctrl+S)">● Unsaved</span>{/if}
  {#if app.editMode}
  <button class:on={app.panelOpen} aria-pressed={app.panelOpen} onclick={toggleEdit} disabled={!canEdit}
    use:help={{ id: "wfEdit", disabledReason: !canEdit ? "Select a workflow or click + New" : undefined }}>✎ Edit</button>
  <button onclick={() => app.newWorkflow()} disabled={app.busy}
    use:help={{ id: "wfNew", disabledReason: app.busy ? "A run is in progress" : undefined }}>+ New</button>
  <button onclick={() => app.importWorkflow()} disabled={!app.inTauri || app.busy}
    use:help={{ id: "wfImport", disabledReason: app.busy ? "A run is in progress" : !app.inTauri ? "Available in the desktop app" : undefined }}>Import…</button>
  {/if}
  <button onclick={openPrompt} disabled={!app.recorded || app.recorded.count === 0 || app.busy}
    use:help={{ id: "wfSaveRecorded", disabledReason: app.busy ? "A run is in progress" : !app.recorded || app.recorded.count === 0 ? "Record a session while sending CLI commands first" : undefined }}>Save Recorded…</button>

  <span class="sep"></span>
  <button onclick={() => app.runSelected("baseline")} disabled={!app.canRun}
    use:help={{ id: "runGood", disabledReason: runReason || undefined }}>▶ Run on Good</button>
  <button class="primary" onclick={() => app.runSelected("test")} disabled={!app.canRun}
    use:help={{ id: "runTest", disabledReason: runReason || undefined }}>▶ Run Test (DUT)</button>
  <button class="rec" onclick={() => app.stopRun()} disabled={app.run === null}
    use:help={{ id: "stopRun", disabledReason: app.run === null ? "No workflow is currently running" : undefined }}>■ Stop</button>

  <span class="sep"></span>
  <button onclick={() => app.showTrace()} disabled={app.lastTrace.length === 0}
    use:help={{ id: "runTrace", disabledReason: app.lastTrace.length === 0 ? "Run a workflow first" : undefined }}>Run Trace…</button>
  <button onclick={() => app.exportReport()} disabled={!app.lastResult}
    use:help={{ id: "exportReport", disabledReason: !app.lastResult ? "Run ▶ Run Test (DUT) first" : undefined }}>Export Report…</button>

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
  button.on { background: var(--accent-soft); border-color: var(--accent); }
  .unsaved { background: var(--warn-soft); color: var(--warn); font-size: var(--fs-sm); font-weight: 600; padding: 2px 8px; border-radius: 999px; white-space: nowrap; }
</style>
