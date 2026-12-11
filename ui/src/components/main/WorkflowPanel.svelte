<script lang="ts">
  import { untrack } from "svelte";
  import { app, isCommand } from "../../lib/state.svelte";
  import StepInspector from "./StepInspector.svelte";

  let cmd = $state("");
  let wait = $state("500");
  let note = $state("");
  let rowEls: Record<number, HTMLElement | undefined> = {};

  // Selecting a step loads it into the entry row.
  /** Set once the user types in the entry row; a late describeSteps then leaves the row alone. */
  let typed = false;
  function refill(i: number) {
    const s = app.editSteps[i];
    if (!s) return;
    cmd = app.stepsInfo?.views[i]?.display ?? s.command;
    wait = String(s.wait_ms);
    note = s.note;
  }
  // A new selection always refills the row.
  $effect(() => {
    const i = app.selectedStep;
    if (i === null) return;
    typed = false;
    untrack(() => refill(i));
  });
  // Display texts arrive asynchronously (describeSteps): refill until the user starts typing,
  // so the row never keeps the bare command of a step that has options.
  $effect(() => {
    void app.stepsInfo;
    untrack(() => {
      const i = app.selectedStep;
      if (i !== null && !typed) refill(i);
    });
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
    queueMicrotask(() => rowEls[app.selectedStep!]?.scrollIntoView({ block: "nearest" }));
  }

  async function add() {
    if (await app.addStep(cmd, wait, note)) { cmd = ""; note = ""; }
  }
  const disabledEdit = $derived(app.busy);
</script>

<div class="panel">
  <div class="left">
    <div class="meta">
      <label for="wfn" class="muted">Name</label>
      <input id="wfn" type="text" bind:value={app.wfName} oninput={() => (app.dirty = true)} class="name" />
      <input type="text" bind:value={app.wfDesc} oninput={() => (app.dirty = true)} class="desc" placeholder="Description" aria-label="Description" />
      <button onclick={() => app.saveCurrent()} disabled={!app.inTauri}>Save</button>
      <button onclick={() => app.deleteCurrent()} disabled={!app.editingId}>Delete</button>
      <button onclick={() => app.importWorkflow()} disabled={!app.inTauri}>Import…</button>
      <button onclick={() => app.exportWorkflow()} disabled={!app.hasSteps}>Export…</button>
      <button onclick={() => app.openScriptEditor()} disabled={!app.inTauri}>Script Editor…</button>
    </div>

    <div class="tbl" role="listbox" tabindex="0" aria-label="Workflow steps" onkeydown={onTableKey}>
      <div class="tr th"><span class="c-n">#</span><span class="c-s">Step</span><span class="c-w">Wait</span><span class="c-b">Baseline</span><span class="c-t">Status</span></div>
      {#each app.editSteps as s, i (i)}
        {@const st = status(i)}
        {@const v = app.stepsInfo?.views[i]}
        <div class="tr row {st.cls}" class:ctl={!isCommand(s)} class:sel={app.selectedStep === i} role="option" aria-selected={app.selectedStep === i}
          tabindex="-1" bind:this={rowEls[i]} onclick={() => (app.selectedStep = i)} onkeydown={() => {}}>
          <span class="c-n">{i + 1}</span>
          <span class="c-s mono" style:padding-left="{(v?.depth ?? 0) * 16 + 8}px" title={v?.display ?? s.command}>{v?.display ?? s.command}</span>
          <span class="c-w" title={v?.wait_long}>{v?.wait ?? s.wait_ms}</span>
          <span class="c-b">{baseline(i)}</span>
          <span class="c-t"><b>{st.text}</b></span>
        </div>
      {:else}
        <p class="muted empty">No steps yet. Add a command below, or open Script Editor….</p>
      {/each}
    </div>

    <div class="edit">
      <input type="text" class="mono grow" bind:value={cmd} oninput={() => (typed = true)} placeholder="Command or single @directive line"
        aria-label="Step" onkeydown={(e) => e.key === "Enter" && add()} disabled={disabledEdit} />
      <label class="muted" for="stw">Wait (ms)</label>
      <input id="stw" type="text" class="w" bind:value={wait} oninput={() => (typed = true)} inputmode="numeric" disabled={disabledEdit} />
      <input type="text" class="note" bind:value={note} oninput={() => (typed = true)} placeholder="Note" aria-label="Note" disabled={disabledEdit} />
      <button onclick={add} disabled={disabledEdit}>+ Add</button>
      <button onclick={() => app.updateStep(cmd, wait, note)} disabled={disabledEdit || app.selectedStep === null}>Update</button>
      <button onclick={() => app.removeStep()} disabled={disabledEdit || app.selectedStep === null}>Remove</button>
      <button onclick={() => app.moveStep(-1)} disabled={disabledEdit || app.selectedStep === null} aria-label="Move step up">Move ↑</button>
      <button onclick={() => app.moveStep(1)} disabled={disabledEdit || app.selectedStep === null} aria-label="Move step down">Move ↓</button>
    </div>
    {#if app.stepsInfo}<div class="muted sum">{app.stepsInfo.summary}</div>{/if}
  </div>

  <div class="right">
    <div class="rh">
      <strong>Step inspector</strong>
      <button onclick={() => app.exportReport()} disabled={!app.lastResult}>Export Report…</button>
    </div>
    <StepInspector />
  </div>
</div>

<style>
  .panel { display: grid; grid-template-columns: minmax(0, 3fr) minmax(0, 2fr); gap: 12px; padding: 8px 12px; height: 290px;
    min-height: 160px; max-height: 70vh; resize: vertical; overflow: auto; background: var(--surface-2);
    border: 1px solid var(--border); border-radius: var(--radius-lg); }
  .left, .right { display: flex; flex-direction: column; min-width: 0; min-height: 0; gap: 6px; }
  .meta, .edit { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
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
