<script lang="ts">
  import { onMount } from "svelte";
  import { getCurrentWindow } from "@tauri-apps/api/window";
  import { ask } from "@tauri-apps/plugin-dialog";
  import { app } from "./lib/state.svelte";
  import ConnectionBar from "./components/main/ConnectionBar.svelte";
  import DiffBar from "./components/main/DiffBar.svelte";
  import LogPane from "./components/main/LogPane.svelte";
  import StatusBar from "./components/main/StatusBar.svelte";
  import WorkflowBar from "./components/main/WorkflowBar.svelte";
  import WorkflowPanel from "./components/main/WorkflowPanel.svelte";
  import ScriptEditor from "./components/dialogs/ScriptEditor.svelte";
  import TraceDialog from "./components/dialogs/TraceDialog.svelte";
  import UpdatesDialog from "./components/dialogs/UpdatesDialog.svelte";
  import HelpDialog from "./components/dialogs/HelpDialog.svelte";
  import HelpOverlay from "./components/HelpOverlay.svelte";
  import { helpTip } from "./lib/help-tooltip.svelte";

  let good: LogPane | undefined = $state();
  let test: LogPane | undefined = $state();

  onMount(() => {
    void app.init();
    // Guard against silently losing unsaved workflow edits when the window closes.
    let unlisten: (() => void) | undefined;
    let disposed = false;
    if (app.inTauri) {
      getCurrentWindow().onCloseRequested(async (e) => {
        try {
          if (app.dirty) {
            const name = app.wfName.trim() || "workflow";
            const ok = await ask(`Discard unsaved changes to '${name}' and quit?`, {
              title: "Unsaved Changes", kind: "warning", okLabel: "Discard and Quit", cancelLabel: "Keep Editing",
            });
            if (!ok) { e.preventDefault(); return; }
          }
          await app.flushSave();
        } catch { /* never block closing on a guard failure */ }
      }).then((u) => { if (disposed) u(); else unlisten = u; }).catch(() => {});
    }
    return () => { disposed = true; unlisten?.(); };
  });

  // Persist UI preferences (debounced inside scheduleSave).
  $effect(() => { app.scheduleSave(app.uiSettings()); });
  $effect(() => {
    helpTip.enabled = app.hoverHelp;
    document.documentElement.dataset.hoverHelp = app.hoverHelp ? "on" : "off";
  });

  // In aligned diff mode both panes scroll together.
  function sync(from: "good" | "test", top: number) {
    if (!app.showAligned) return;
    (from === "good" ? test : good)?.setScrollTop(top);
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === "F1") {
      e.preventDefault();
      app.helpOpen = !app.helpOpen;
      return;
    }
    if (e.ctrlKey && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "e") {
      e.preventDefault();
      if (!document.querySelector('[role="dialog"][aria-modal="true"]')) void app.setMode(app.editMode ? "compare" : "edit");
    } else if (e.ctrlKey && !e.shiftKey && e.key.toLowerCase() === "s") {
      e.preventDefault();
      if (!app.editMode) return;
      // Same as the disabled Save button: a baseline run would overwrite a save made meanwhile.
      if (app.busy) return;
      if (!document.querySelector('[role="dialog"][aria-modal="true"]')) void app.saveCurrent();
    } else if (e.altKey && (e.key === "ArrowDown" || e.key === "ArrowUp")) {
      e.preventDefault();
      app.jumpHunk(e.key === "ArrowDown" ? 1 : -1);
    }
  }
</script>

<svelte:window onkeydown={onKey} onbeforeunload={() => { void app.flushSave(); }} onpagehide={() => { void app.flushSave(); }} />

<div class="app" class:edit-mode={app.editMode}>
  {#if !app.inTauri}
    <div class="banner" role="alert">Running in a plain browser: no backend is attached, so the UI is shown with empty data. Launch it through Tauri for the real app.</div>
  {/if}
  <div class="top">
    <ConnectionBar />
    {#if app.editMode}
      <WorkflowBar />
      {#if app.panelOpen}<WorkflowPanel />{/if}
    {:else if app.run}
      <div class="run-banner" role="status">
        <span class="chip badge-info">{app.pill.text}</span>
        <span class="muted">A workflow run is active.</span>
        <div class="run-acts">
          <button class="rec" onclick={() => app.stopRun()}>■ Stop</button>
          <button onclick={() => void app.setMode("edit")}>Open Edit</button>
        </div>
      </div>
    {/if}
    <DiffBar />
  </div>
  <div class="panes">
    <LogPane bind:this={good} slot="good" title="Known-Good Board" subtitle="Reference" onscrolltop={(t) => sync("good", t)} />
    <LogPane bind:this={test} slot="test" title="Test Board" subtitle="Device under test" onscrolltop={(t) => sync("test", t)} />
  </div>
  <StatusBar />
</div>

<UpdatesDialog open={app.updatesOpen} initial={app.updateResult}
  onChecked={(r) => (app.updateResult = r)} onSettingsSaved={(s) => (app.updateSettings = s)} onClose={() => (app.updatesOpen = false)} />
<TraceDialog open={app.traceOpen} title={`Run Trace — ${app.lastTraceName || "workflow"}`}
  lines={app.lastTrace} onClose={() => (app.traceOpen = false)} />
{#if app.editorWorkflow}
  <ScriptEditor open={app.editorOpen} workflow={app.editorWorkflow} script={app.editorScript} sample={app.editorSample} defaultWait={500}
    onApply={(text, steps) => app.applyScript(text, steps)} onClose={() => (app.editorOpen = false)} />
{/if}
<HelpDialog open={app.helpOpen} onClose={() => (app.helpOpen = false)} />
<HelpOverlay />

<style>
  .app { height: 100%; display: flex; flex-direction: column; border-top: 2px solid transparent; }
  .app.edit-mode { border-top-color: var(--accent); }
  .top { display: flex; flex-direction: column; gap: 8px; padding: 8px 8px 0; flex: none; }
  .panes { flex: 1; min-height: 0; display: grid; grid-template-columns: 1fr 1fr; gap: 8px; padding: 8px; }
  .banner { padding: 6px 12px; background: var(--warn-soft); color: var(--warn); font-size: var(--fs-sm); border-bottom: 1px solid var(--border); }
  .run-banner { display: flex; align-items: center; gap: var(--gap); padding: 6px 10px; background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius-lg); font-size: var(--fs-sm); }
  .run-acts { margin-left: auto; display: flex; gap: 6px; }
</style>
