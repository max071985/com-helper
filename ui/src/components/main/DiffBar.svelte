<script lang="ts">
  import { app, sanitizeContextLines } from "../../lib/state.svelte";
  const stats = $derived(app.hasBothForStats ? app.diff!.stats : null);
  const tone = $derived({ neutral: "", warn: "badge-warn", fail: "badge-fail", ok: "badge-pass", info: "badge-info" }[app.verdict.tone]);
  // Diffing holds the session while the run is timing board output; the run refreshes it at the end.
  const busy = $derived(app.busy);
  const lockedWhy = "Diff options and export are locked while a workflow runs; the diff refreshes when it finishes";
  const changed = () => {
    app.diffOptions.context_lines = sanitizeContextLines(app.diffOptions.context_lines);
    void app.refreshDiff();
  };
</script>

<div class="bar">
  <span class="pill chip {tone}" role="status">{app.verdict.text}</span>
  <span class="chip"><span class="dot" style:background="var(--diff-hl-rep)"></span>Changed {stats?.changed_lines ?? 0}</span>
  <span class="chip"><span class="dot" style:background="var(--diff-hl-del)"></span>Missing {stats?.missing_lines ?? 0}</span>
  <span class="chip"><span class="dot" style:background="var(--diff-hl-ins)"></span>Extra {stats?.extra_lines ?? 0}</span>
  <span class="chip"><span class="dot" style:background="var(--border-strong)"></span>Equal {stats?.equal_lines ?? 0}</span>

  <div class="nav">
    <button class="icon" onclick={() => app.jumpHunk(-1)} disabled={!app.hunkCount || !app.showAligned} title="Previous difference" aria-label="Previous hunk">‹</button>
    <span class="muted hunk">Hunk {app.hunkCount ? app.hunkPos + 1 : 0}/{app.hunkCount}</span>
    <button class="icon" onclick={() => app.jumpHunk(1)} disabled={!app.hunkCount || !app.showAligned} title="Next difference" aria-label="Next hunk">›</button>
  </div>

  <div class="opts" class:off={busy} title={busy ? lockedWhy : undefined}>
    <label><input type="checkbox" bind:checked={app.diffOptions.ignore_timestamps} onchange={changed} disabled={busy} /> Ignore timestamps</label>
    <label><input type="checkbox" bind:checked={app.diffOptions.ignore_whitespace} onchange={changed} disabled={busy} /> Ignore whitespace</label>
    <label><input type="checkbox" bind:checked={app.diffOptions.ignore_case} onchange={changed} disabled={busy} /> Ignore case</label>
    <label><input type="checkbox" bind:checked={app.diffOptions.ignore_blank_lines} onchange={changed} disabled={busy} /> Ignore blank lines</label>
    <label><input type="checkbox" bind:checked={app.diffOptions.strip_ansi} onchange={changed} disabled={busy} /> Strip ANSI</label>
    <label><input type="checkbox" bind:checked={app.diffOptions.diffs_only} onchange={changed} disabled={busy} /> Differences only</label>
    <label class="ctx" class:off={!app.diffOptions.diffs_only}>context
      <input type="number" min="0" max="50" bind:value={app.diffOptions.context_lines} onchange={changed}
        disabled={!app.diffOptions.diffs_only || busy} aria-label="Context lines" /></label>
  </div>
  <span title={busy ? lockedWhy : undefined}>
    <button onclick={() => app.exportDiff()} disabled={!app.inTauri || busy}>Export Diff…</button></span>
</div>

<style>
  .bar { display: flex; align-items: center; gap: var(--gap); flex-wrap: wrap; padding: 2px 2px; }
  .pill { font-size: var(--fs-md); font-weight: 600; padding: 3px 12px; background: var(--surface-2); color: var(--text); }
  .pill.badge-pass { background: var(--ok-soft); color: var(--ok); }
  .pill.badge-fail { background: var(--danger-soft); color: var(--danger); }
  .pill.badge-warn { background: var(--warn-soft); color: var(--warn); }
  .chip { background: var(--surface); border: 1px solid var(--border); }
  .pill { border: none; }
  .nav { display: flex; align-items: center; gap: 4px; margin-left: 8px; }
  .icon { padding: 2px 9px; font-size: var(--fs-lg); line-height: 1.1; }
  .hunk { min-width: 76px; text-align: center; font-size: var(--fs-sm); }
  .opts { display: flex; gap: 12px; flex-wrap: wrap; margin-left: auto; align-items: center; }
  .opts label { display: inline-flex; align-items: center; gap: 4px; }
  .ctx.off, .opts.off { opacity: 0.5; }
  .ctx input { width: 52px; padding: 1px 4px; }
</style>
