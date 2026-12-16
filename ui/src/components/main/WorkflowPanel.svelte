<script lang="ts">
  import { untrack, tick } from "svelte";
  import { LINE_ENDINGS } from "../../lib/api";
  import { help } from "../../lib/help-tooltip.svelte";
  import { app, isCommand, RECORDED_KEY } from "../../lib/state.svelte";
  import StepInspector from "./StepInspector.svelte";

  let cmd = $state("");
  let wait = $state("500");
  let note = $state("");
  let rowEls: Record<number, HTMLElement | undefined> = {};

  /** Index of the step loaded in the entry row (edit mode), or null in add mode. */
  let editIdx = $state<number | null>(null);
  /** A programmatic selection change (after Add / Move) that must not reload the entry row. */
  let suppressSel: number | null = null;
  /** Set once the user types in the entry row; a late describeSteps then leaves the row alone. */
  let typed = false;
  let nameEl: HTMLInputElement | undefined;

  function refill(i: number) {
    const s = app.editSteps[i];
    if (!s) return;
    cmd = app.stepsInfo?.views[i]?.display ?? s.command;
    wait = String(s.wait_ms);
    note = s.note;
  }
  function clearEntry() {
    cmd = ""; note = ""; typed = false;
  }
  function enterEdit(i: number) {
    suppressSel = null;
    typed = false;
    editIdx = i;
    refill(i);
  }
  function exitEdit() {
    editIdx = null;
    clearEntry();
  }
  // A user-driven selection loads the step into the entry row (edit mode); none leaves edit mode.
  $effect(() => {
    const i = app.selectedStep;
    untrack(() => {
      if (i === null) { exitEdit(); return; }
      if (suppressSel === i) { suppressSel = null; return; }
      enterEdit(i);
    });
  });
  // Display texts arrive asynchronously (describeSteps): refill until the user starts typing,
  // so the row never keeps the bare command of a step that has options.
  $effect(() => {
    void app.stepsInfo;
    untrack(() => {
      if (editIdx !== null && !typed) refill(editIdx);
    });
  });

  // Focus + select the Name input for a new workflow. The panel mounts after the request is
  // bumped, so the first run only acts for a pristine draft.
  let firstRun = true;
  $effect(() => {
    const req = app.nameFocusReq;
    const first = firstRun;
    firstRun = false;
    if (req === 0) return;
    if (first && !untrack(() => app.isNewDraft && app.editSteps.length === 0 && !app.dirty)) return;
    void tick().then(() => { nameEl?.focus(); nameEl?.select(); });
  });

  // Keep the running step in view.
  $effect(() => {
    const i = app.run?.step_index;
    if (i !== undefined && i >= 0) rowEls[i]?.scrollIntoView({ block: "nearest" });
  });

  function status(i: number): { text: string; cls: string } {
    const s = app.editSteps[i];
    const cmdStep = isCommand(s);
    if (app.run && app.run.step_index === i) return { text: "RUN", cls: "run" };
    const r = app.lastResult?.steps.find((x) => x.step_index === i);
    if (r) {
      if (r.skipped) return cmdStep ? { text: "SKIP", cls: "skip" } : { text: "", cls: "" };
      if (r.counted) return r.passed ? { text: "PASS", cls: "pass" } : { text: "FAIL", cls: "fail" };
    }
    return { text: cmdStep ? "—" : "", cls: "" };
  }
  function baseline(i: number): string {
    const s = app.editSteps[i];
    if (!isCommand(s)) return "";
    if (s.compare === false) return "not compared";
    return s.expected_output ? "Yes" : "—";
  }

  function onTableKey(e: KeyboardEvent) {
    if (e.key !== "ArrowDown" && e.key !== "ArrowUp") return;
    e.preventDefault();
    const n = app.editSteps.length;
    if (!n) return;
    const cur = app.selectedStep ?? (e.key === "ArrowDown" ? -1 : n);
    app.selectedStep = Math.max(0, Math.min(n - 1, cur + (e.key === "ArrowDown" ? 1 : -1)));
    enterEdit(app.selectedStep);
    queueMicrotask(() => rowEls[app.selectedStep!]?.scrollIntoView({ block: "nearest" }));
  }

  async function add() {
    // addStep selects the new last step; that selection must not load it into the entry row.
    suppressSel = app.editSteps.length;
    if (await app.addStep(cmd, wait, note)) {
      editIdx = null;
      clearEntry();
    } else suppressSel = null;
  }
  async function update() {
    if (editIdx === null) return;
    if (await app.updateStep(cmd, wait, note)) exitEdit();
  }
  function onEntryEnter(e: KeyboardEvent) {
    if (e.key !== "Enter") return;
    void (editIdx !== null ? update() : add());
  }
  /** Move the selected step; edit mode (and any typed text) follows it without a reload. */
  function move(delta: number) {
    const i = app.selectedStep;
    if (i === null) return;
    const t = i + delta;
    if (t < 0 || t >= app.editSteps.length) return;
    suppressSel = t;
    if (editIdx !== null) editIdx = t;
    app.moveStep(delta);
  }
  function onPanelKey(e: KeyboardEvent) {
    if (e.key !== "Escape") return;
    if (document.querySelector('[role="dialog"][aria-modal="true"]')) return;
    e.preventDefault();
    if (editIdx !== null) exitEdit();
    else void app.closePanel();
  }
  const disabledEdit = $derived(app.busy);
  const title = $derived(
    app.isNewDraft ? "New workflow" : app.selectedKey === RECORDED_KEY ? "Recorded session (not saved yet)" : "Edit workflow",
  );
</script>

<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<div class="panel" role="group" aria-label="Workflow editor" onkeydown={onPanelKey}>
  <div class="left">
    <div class="hdr">
      <strong>{title}</strong>
      {#if app.dirty}<span class="unsaved">● Unsaved changes</span>{/if}
    </div>
    <div class="meta">
      <label for="wfn" class="muted" use:help={"wfName"}>Name</label>
      <input id="wfn" type="text" bind:value={app.wfName} bind:this={nameEl} oninput={() => (app.dirty = true)} class="name"
        disabled={disabledEdit} use:help={"wfName"} />
      <input type="text" bind:value={app.wfDesc} oninput={() => (app.dirty = true)} class="desc" placeholder="Description" aria-label="Description"
        disabled={disabledEdit} use:help={"wfDesc"} />
      <select value={app.wfLineEnding} onchange={(e) => app.setWorkflowLineEnding(e.currentTarget.value)} disabled={disabledEdit}
        aria-label="Line ending" use:help={"wfLineEnding"}>
        {#each LINE_ENDINGS as l (l.value)}<option value={l.value}>{l.label}</option>{/each}
      </select>
      <button class:primary={app.dirty} onclick={() => app.saveCurrent()} disabled={!app.inTauri || app.busy}
        use:help={{ id: "wfSave", disabledReason: app.busy ? "A run is in progress" : !app.inTauri ? "Available in the desktop app" : undefined }}>Save</button>
      <button onclick={() => app.openScriptEditor()} disabled={!app.inTauri}
        use:help={{ id: "wfScriptEditor", disabledReason: !app.inTauri ? "Available in the desktop app" : undefined }}>Script Editor…</button>
      <button onclick={() => app.exportWorkflow()} disabled={!app.hasSteps}
        use:help={{ id: "wfExport", disabledReason: !app.hasSteps ? "Add at least one step first" : undefined }}>Export…</button>
      {#if app.isNewDraft}
        <button class="far" onclick={() => app.closePanel()}>Cancel</button>
      {:else}
        <button class="far danger" onclick={() => app.deleteCurrent()} disabled={!app.editingId || app.busy}
          use:help={{ id: "wfDelete", disabledReason: app.busy ? "A run is in progress" : !app.editingId ? "Save the workflow first before deleting" : undefined }}>Delete…</button>
      {/if}
    </div>

    <div class="tbl" role="listbox" tabindex="0" aria-label="Workflow steps" onkeydown={onTableKey}>
      <div class="tr th"><span class="c-n">#</span><span class="c-s">Step</span><span class="c-w">Wait</span><span class="c-b">Baseline</span><span class="c-t">Status</span></div>
      {#each app.editSteps as s, i (i)}
        {@const st = status(i)}
        {@const v = app.stepsInfo?.views[i]}
        <div class="tr row {st.cls}" class:ctl={!isCommand(s)} class:sel={app.selectedStep === i} role="option" aria-selected={app.selectedStep === i}
          tabindex="-1" bind:this={rowEls[i]} onclick={() => { app.selectedStep = i; enterEdit(i); }} onkeydown={() => {}}>
          <span class="c-n">{i + 1}</span>
          <span class="c-s mono" style:padding-left="{(v?.depth ?? 0) * 16 + 8}px" title={v?.display ?? s.command}>{v?.display ?? s.command}</span>
          <span class="c-w" title={v?.wait_long}>{v?.wait ?? s.wait_ms}</span>
          <span class="c-b">{baseline(i)}</span>
          <span class="c-t"><b>{st.text}</b></span>
        </div>
      {:else}
        <p class="muted empty">No steps yet — type a command below and press Enter, or open Script Editor… to write a script.</p>
      {/each}
    </div>

    <div class="edit">
      {#if editIdx !== null}
        <span class="editing">Editing step {editIdx + 1}
          <button class="ghost tiny" aria-label="Stop editing step" title="Stop editing" onclick={exitEdit}>✕</button></span>
      {/if}
      <input type="text" class="mono grow" bind:value={cmd} oninput={() => (typed = true)} placeholder="Command or single @directive line"
        aria-label="Step" onkeydown={onEntryEnter} disabled={disabledEdit} use:help={"wfStepCmd"} />
      <label class="muted" for="stw" use:help={"wfStepWait"}>Wait (ms)</label>
      <input id="stw" type="text" class="w" bind:value={wait} oninput={() => (typed = true)} inputmode="numeric" disabled={disabledEdit} use:help={"wfStepWait"} />
      <input type="text" class="note" bind:value={note} oninput={() => (typed = true)} placeholder="Note" aria-label="Note" disabled={disabledEdit} use:help={"wfStepNote"} />
      <button class:primary={editIdx === null} onclick={add} disabled={disabledEdit}>{editIdx !== null ? "+ Add as new" : "+ Add"}</button>
      <button class:primary={editIdx !== null} onclick={update} disabled={disabledEdit || editIdx === null}>Update</button>
      <button onclick={() => app.removeStep()} disabled={disabledEdit || app.selectedStep === null}>Remove</button>
      <button onclick={() => move(-1)} disabled={disabledEdit || app.selectedStep === null} aria-label="Move step up">Move ↑</button>
      <button onclick={() => move(1)} disabled={disabledEdit || app.selectedStep === null} aria-label="Move step down">Move ↓</button>
    </div>
    {#if app.stepsInfo}<div class="muted sum">{app.stepsInfo.summary}</div>{/if}
  </div>

  <div class="right">
    <div class="rh">
      <strong use:help={{ id: "stepInspector", label: true }}>Step inspector</strong>
      <button class="rec close" aria-label="Close workflow editor"
        title={app.isNewDraft ? "Discard this new workflow (Esc)" : "Close the workflow editor (Esc)"} onclick={() => app.closePanel()}>✕</button>
    </div>
    <StepInspector />
  </div>
</div>

<style>
  .panel { display: grid; grid-template-columns: minmax(0, 3fr) minmax(0, 2fr); gap: 12px; padding: 8px 12px; height: 330px;
    min-height: 160px; max-height: 70vh; resize: vertical; overflow: auto; background: var(--surface-2);
    border: 1px solid var(--border); border-radius: var(--radius-lg); }
  .left, .right { display: flex; flex-direction: column; min-width: 0; min-height: 0; gap: 6px; }
  .meta, .edit { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
  .hdr { display: flex; align-items: center; gap: 8px; }
  .close { margin-left: auto; padding: 2px 10px; font-size: var(--fs-md); line-height: 1.2; }
  .close:hover:not(:disabled) { background: var(--rec); border-color: var(--rec); color: #fff; }
  .unsaved { font-size: var(--fs-xs); background: var(--warn-soft); color: var(--warn); padding: 1px 8px; border-radius: 999px; }
  .far { margin-left: auto; }
  .meta button.danger { border-color: var(--danger); color: var(--danger); }
  .meta button.danger:disabled { border-color: var(--border); color: inherit; }
  .editing { display: inline-flex; align-items: center; gap: 2px; font-size: var(--fs-xs); color: var(--accent); white-space: nowrap; }
  .tiny { padding: 0 4px; line-height: 1.2; font-size: var(--fs-xs); }
  .name { width: 180px; }
  .desc { flex: 1; min-width: 100px; }
  .grow { flex: 1; min-width: 160px; }
  .w { width: 64px; }
  .note { width: 110px; }
  .rh { display: flex; align-items: center; justify-content: space-between; gap: 6px; }
  .sum { font-size: var(--fs-xs); }

  .tbl { flex: 1; min-height: 60px; overflow: auto; background: var(--surface); border: 1px solid var(--border); border-radius: var(--radius); outline-offset: -2px; }
  .tr { display: grid; grid-template-columns: 36px minmax(120px, 1fr) 100px 92px 62px; align-items: center; min-height: 24px; font-size: var(--fs-sm); }
  .th { position: sticky; top: 0; z-index: 1; background: var(--surface-2); color: var(--text-muted); font-size: var(--fs-xs); border-bottom: 1px solid var(--border); }
  .tr > span { padding: 2px 6px; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .c-n, .c-w, .c-b, .c-t { text-align: center; }
  .row { cursor: default; border-bottom: 1px solid var(--border); }
  .row:hover { background: var(--surface-2); }
  .row.ctl .c-s { color: var(--accent); }
  .row.pass { background: var(--ok-soft); }
  .row.pass .c-t { color: var(--ok); }
  .row.fail { background: var(--danger-soft); }
  .row.fail .c-t { color: var(--danger); }
  .row.run { background: var(--accent-soft); }
  .row.run .c-t { color: var(--accent); }
  .row.skip { color: var(--text-faint); }
  .row.sel { outline: 2px solid var(--accent); outline-offset: -2px; }
  .empty { margin: 10px; }
</style>
