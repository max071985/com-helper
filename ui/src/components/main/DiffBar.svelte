<script lang="ts">
  import { app, sanitizeContextLines } from "../../lib/state.svelte";
  import { help } from "../../lib/help-tooltip.svelte";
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
  <span class="pill chip {tone}" role="status" use:help={"diffVerdict"}>{app.verdict.text}</span>
  <span class="chip" use:help={"diffCounts"}><span class="dot" style:background="var(--diff-hl-rep)"></span>Changed {stats?.changed_lines ?? 0}</span>
  <span class="chip" use:help={"diffCounts"}><span class="dot" style:background="var(--diff-hl-del)"></span>Missing {stats?.missing_lines ?? 0}</span>
  <span class="chip" use:help={"diffCounts"}><span class="dot" style:background="var(--diff-hl-ins)"></span>Extra {stats?.extra_lines ?? 0}</span>
  <span class="chip" use:help={"diffCounts"}><span class="dot" style:background="var(--border-strong)"></span>Equal {stats?.equal_lines ?? 0}</span>

  <div class="nav" use:help={{ id: "hunkNav", disabledReason: !app.showAligned ? "Load or capture both logs to compare" : !app.hunkCount ? "No differences to jump to" : undefined }}>
    <button class="icon" onclick={() => app.jumpHunk(-1)} disabled={!app.hunkCount || !app.showAligned} aria-label="Previous hunk">‹</button>
    <span class="muted hunk">Hunk {app.hunkCount ? app.hunkPos + 1 : 0}/{app.hunkCount}</span>
    <button class="icon" onclick={() => app.jumpHunk(1)} disabled={!app.hunkCount || !app.showAligned} aria-label="Next hunk">›</button>
  </div>

  <div class="opts" class:off={busy}>
    <label use:help={{ id: "ignoreTimestamps", disabledReason: busy ? lockedWhy : undefined }}><input type="checkbox" bind:checked={app.diffOptions.ignore_timestamps} onchange={changed} disabled={busy} /> Ignore timestamps</label>
    <label use:help={{ id: "ignoreWhitespace", disabledReason: busy ? lockedWhy : undefined }}><input type="checkbox" bind:checked={app.diffOptions.ignore_whitespace} onchange={changed} disabled={busy} /> Ignore whitespace</label>
    <label use:help={{ id: "ignoreCase", disabledReason: busy ? lockedWhy : undefined }}><input type="checkbox" bind:checked={app.diffOptions.ignore_case} onchange={changed} disabled={busy} /> Ignore case</label>
    <label use:help={{ id: "ignoreBlankLines", disabledReason: busy ? lockedWhy : undefined }}><input type="checkbox" bind:checked={app.diffOptions.ignore_blank_lines} onchange={changed} disabled={busy} /> Ignore blank lines</label>
    <label use:help={{ id: "stripAnsi", disabledReason: busy ? lockedWhy : undefined }}><input type="checkbox" bind:checked={app.diffOptions.strip_ansi} onchange={changed} disabled={busy} /> Strip ANSI</label>
    <label use:help={{ id: "diffsOnly", disabledReason: busy ? lockedWhy : undefined }}><input type="checkbox" bind:checked={app.diffOptions.diffs_only} onchange={changed} disabled={busy} /> Differences only</label>
    <label class="ctx" class:off={!app.diffOptions.diffs_only} use:help={{ id: "contextLines", disabledReason: busy ? lockedWhy : !app.diffOptions.diffs_only ? "Enable 'Differences only' first" : undefined }}>context
      <input type="number" min="0" max="50" bind:value={app.diffOptions.context_lines} onchange={changed}
        disabled={!app.diffOptions.diffs_only || busy} aria-label="Context lines" /></label>
  </div>
  <button onclick={() => app.exportDiff()} disabled={!app.inTauri || busy}
    use:help={{ id: "exportDiff", disabledReason: busy ? lockedWhy : !app.inTauri ? "Available in the desktop app" : undefined }}>Export Diff…</button>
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
