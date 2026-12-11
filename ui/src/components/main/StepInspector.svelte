<!-- Expected vs actual output of the selected step (or the explanation of a control step). -->
<script lang="ts">
  import { api, type DiffOptions, type DiffView } from "../../lib/api";
  import { app, isCommand } from "../../lib/state.svelte";
  import Segments from "./Segments.svelte";

  const EXPLAIN: Record<string, string> = {
    if: "Runs the lines below it only if the condition is true for the most recent command's output.",
    elif: "Checked only when every condition above it in the same @if block was false.",
    else: "Runs when no @if / @elif condition in the block was true.",
    end: "Closes the nearest open @if or @repeat block.",
    repeat: "Runs the lines up to its @end the given number of times (leave early with @break).",
    break: "Leaves the innermost @repeat loop immediately.",
    sleep: "Pauses (in milliseconds) without sending anything.",
    log: "Writes this message into the run trace.",
    fail: "Marks the run as FAILED with this message and stops it.",
    stop: "Ends the run early. Steps after it are reported as skipped, not failed.",
  };

  const idx = $derived(app.selectedStep);
  const step = $derived(idx !== null ? app.editSteps[idx] : undefined);
  const view = $derived(idx !== null ? app.stepsInfo?.views[idx] : undefined);
  const res = $derived(idx !== null && app.lastResult ? app.lastResult.steps.find((s) => s.step_index === idx) : undefined);
  const display = $derived(view?.display ?? step?.command ?? "");

  let sd = $state.raw<DiffView | null>(null);
  let seq = 0;
  $effect(() => {
    const i = idx, r = res, s = step;
    const opts = $state.snapshot(app.diffOptions) as DiffOptions;
    sd = null;
    if (i === null || !r || r.skipped || !s || !isCommand(s)) return;
    const n = ++seq;
    api.stepDiff(i, opts).then((d) => { if (n === seq) sd = d; }).catch(() => {});
  });

  interface Badge { text: string; tone: string }
  const info = $derived.by(() => {
    if (idx === null || !step) return null;
    if (!isCommand(step)) {
      let badge: Badge = { text: "Control step", tone: "" };
      if (res) {
        if (res.skipped) badge = { text: "Not reached", tone: "muted" };
        else if (step.kind === "fail") badge = { text: `FAIL (${res.error ?? ""})`, tone: "fail" };
        else badge = { text: "Reached", tone: "info" };
      }
      let detail = EXPLAIN[step.kind ?? ""] ?? "";
      if (step.kind === "if" || step.kind === "elif") detail += `\n\nCondition: ${step.arg ?? ""}`;
      return { title: `${idx + 1}: ${display}`, badge, control: true, detail, expected: "", actual: "" };
    }
    const wait = view?.wait_long ? `  ·  ${view.wait_long}` : "";
    if (res?.skipped) {
      return { title: `Step: ${display}${wait}`, badge: { text: "SKIPPED — not run (branch not taken)", tone: "muted" }, control: false, detail: "", expected: step.expected_output, actual: "" };
    }
    if (res) {
      const b: Badge = res.passed
        ? { text: res.compared ? "PASS" : "PASS (checks only)", tone: "pass" }
        : { text: res.error ? `FAIL (${res.error})` : "FAIL", tone: "fail" };
      return { title: `Step: ${res.command}${wait}`, badge: b, control: false, detail: "", expected: res.expected_output, actual: res.actual_output };
    }
    return {
      title: `Step: ${display}${wait}`,
      badge: { text: step.expected_output ? "Baseline" : "No baseline", tone: "" },
      control: false, detail: "", expected: step.expected_output, actual: "",
    };
  });
</script>

<div class="insp">
  {#if !info}
    <p class="muted empty">Select a step to inspect expected vs actual output.</p>
  {:else}
    <div class="hd">
      <span class="title mono" title={info.title}>{info.title}</span>
      {#if info.badge.text}<span class="chip b-{info.badge.tone || 'none'}" title={info.badge.text}>{info.badge.text}</span>{/if}
    </div>
    {#if info.control}
      <pre class="plain">{info.detail}</pre>
    {:else}
      <div class="cmp mono">
        <div class="ch">Expected (Known-Good)</div>
        <div class="ch">Actual (Test Board)</div>
        {#if sd}
          {#each sd.rows as r, i (i)}
            <div class="cell {r.kind}" class:ph={r.kind === "insert"}><Segments segs={r.good} kind={r.kind} />&#8203;</div>
            <div class="cell {r.kind}" class:ph={r.kind === "delete"}><Segments segs={r.test} kind={r.kind} />&#8203;</div>
          {/each}
        {:else}
          <pre class="cell plain">{info.expected}</pre>
          <pre class="cell plain">{info.actual}</pre>
        {/if}
      </div>
    {/if}
  {/if}
</div>

<style>
  .insp { display: flex; flex-direction: column; min-height: 0; height: 100%; }
  .empty { margin: 8px; }
  .hd { display: flex; align-items: center; gap: var(--gap); padding-bottom: 4px; min-width: 0; }
  .title { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; color: var(--text-muted); }
  .chip { flex: none; max-width: 55%; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; font-weight: 600; }
  .b-pass { background: var(--ok-soft); color: var(--ok); }
  .b-fail { background: var(--danger-soft); color: var(--danger); }
  .b-info { background: var(--accent-soft); color: var(--accent); }
  .cmp { flex: 1; min-height: 0; overflow: auto; display: grid; grid-template-columns: minmax(max-content, 1fr) minmax(max-content, 1fr);
    align-content: start; border: 1px solid var(--border); border-radius: var(--radius); background: var(--surface); }
  .ch { position: sticky; top: 0; z-index: 1; padding: 2px 8px; font-family: var(--font-ui); font-size: var(--fs-xs); color: var(--text-muted);
    background: var(--surface-2); border-bottom: 1px solid var(--border); }
  .cell { padding: 0 8px; white-space: pre; min-height: 18px; line-height: 18px; margin: 0; }
  .cell.plain { font: inherit; line-height: 18px; }
  .cell.replace { background: var(--diff-replace); }
  .cell.delete { background: var(--diff-delete); }
  .cell.insert { background: var(--diff-insert); }
  .cell.separator { background: var(--surface-2); color: var(--text-faint); }
  .cell.ph { background: var(--surface-2); }
  .plain { margin: 0; padding: 6px 8px; white-space: pre-wrap; font-family: var(--font-mono); font-size: var(--fs-sm); overflow: auto; }
  pre.plain { flex: 1; min-height: 0; border: 1px solid var(--border); border-radius: var(--radius); background: var(--surface); }
</style>
