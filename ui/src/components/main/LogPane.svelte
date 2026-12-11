<script lang="ts">
  import { untrack } from "svelte";
  import type { Slot } from "../../lib/api";
  import { stripAnsi } from "../../lib/logbuffer.svelte";
  import { app } from "../../lib/state.svelte";
  import Modal from "../Modal.svelte";
  import Segments from "./Segments.svelte";
  import VirtualPane from "./VirtualPane.svelte";

  interface Props {
    slot: Slot;
    title: string;
    subtitle: string;
    /** Called when this pane scrolls (aligned diff mode keeps the two panes in step). */
    onscrolltop?: (top: number) => void;
  }
  let { slot, title, subtitle, onscrolltop }: Props = $props();

  const buf = $derived(app.logs[slot]);
  const recording = $derived(app.capture === slot);
  const aligned = $derived(app.showAligned);
  const count = $derived(aligned ? app.diff!.rows.length : buf.count);
  const strip = $derived(app.diffOptions.strip_ansi);
  const enabled = $derived(app.cliEnabled(slot));

  let vp: VirtualPane | undefined = $state();
  export function setScrollTop(top: number) { vp?.setScrollTop(top); }

  // New log contents: stay on the end while data is streaming in, otherwise show the top.
  $effect(() => {
    void buf.epoch;
    untrack(() => {
      if (app.capture !== null || app.run !== null) vp?.scrollToEnd(); else vp?.scrollToTop();
    });
  });
  // A fresh diff: terminal sessions keep following the end; everything else starts at the top.
  $effect(() => {
    void app.diffEpoch;
    untrack(() => {
      if (!app.showAligned) return;
      if (app.diffReason === "terminal" && vp?.isPinned()) vp.scrollToEnd(); else vp?.scrollToTop();
    });
  });
  // Raw -> aligned transitions restart from a known position.
  let wasAligned = false;
  $effect(() => {
    const a = aligned;
    untrack(() => {
      if (a !== wasAligned) {
        wasAligned = a;
        if (!a) vp?.scrollToEnd();
      }
    });
  });
  // Hunk navigation.
  $effect(() => {
    const r = app.scrollReq;
    untrack(() => { if (r.nonce > 0 && app.showAligned) vp?.scrollToRow(r.row); });
  });

  // ---- command entry
  let entry = $state("");
  let histIdx = $state(0);
  const hist = $derived(app.history[slot]);
  $effect(() => { histIdx = hist.length; });

  async function submit() {
    if (!enabled) return;
    if (await app.send(slot, entry)) entry = "";
  }
  function onKey(e: KeyboardEvent) {
    if (e.key === "Enter") { e.preventDefault(); void submit(); }
    else if (e.key === "ArrowUp" || e.key === "ArrowDown") {
      e.preventDefault();
      if (!hist.length || !enabled) return;
      histIdx = Math.max(0, Math.min(histIdx + (e.key === "ArrowUp" ? -1 : 1), hist.length));
      entry = histIdx < hist.length ? hist[histIdx] : "";
    }
  }

  // ---- paste fallback (clipboard read can be refused by the webview)
  let pasteOpen = $state(false);
  let pasteText = $state("");
  async function paste() {
    if ((await app.pasteLog(slot)) === "denied") { pasteText = ""; pasteOpen = true; }
  }
  async function applyPaste() {
    pasteOpen = false;
    await app.setLogText(slot, pasteText);
  }
</script>

<section class="pane" class:rec={recording}>
  <header>
    <div class="ttl"><strong>{title}</strong><span class="muted sub">{subtitle}</span></div>
    <span class="muted count">{buf.count} line{buf.count === 1 ? "" : "s"}</span>
    {#if recording}<span class="reccnt">● {app.recordingCount} cmd(s)</span>{/if}
    <div class="acts">
      <button class="rec" class:active={recording} disabled={app.busy || !app.inTauri}
        onclick={() => app.toggleCapture(slot)}>{recording ? "■ Stop" : "● Record"}</button>
      <button onclick={() => app.loadLog(slot)} disabled={!app.inTauri}>Load…</button>
      <button onclick={() => app.saveLog(slot)} disabled={!app.inTauri || buf.count === 0}>Save…</button>
      <button onclick={paste} disabled={!app.inTauri}>Paste</button>
      <button onclick={() => app.setLogText(slot, "")} disabled={!app.inTauri || buf.count === 0}>Clear</button>
    </div>
  </header>

  <VirtualPane bind:this={vp} {count} {onscrolltop} label={title}>
    {#snippet row(i)}
      {#if aligned}
        {@const r = app.diff!.rows[i]}
        {@const segs = slot === "good" ? r.good : r.test}
        {@const no = slot === "good" ? r.good_lineno : r.test_lineno}
        {@const ph = (r.kind === "delete" && slot === "test") || (r.kind === "insert" && slot === "good")}
        <div class="row {r.kind}" class:ph class:active={i === app.currentHunkRow}>
          <span class="ln">{r.kind === "separator" ? "·" : (no ?? "")}</span>
          <span class="tx">{#if !ph}<Segments {segs} kind={r.kind} />{/if}</span>
        </div>
      {:else}
        {@const t = buf.line(i)}
        <div class="row equal">
          <span class="ln">{i + 1}</span>
          <span class="tx">{strip ? stripAnsi(t) : t}</span>
        </div>
      {/if}
    {/snippet}
  </VirtualPane>

  <footer>
    <span class="prompt mono">&gt;</span>
    <input type="text" class="mono" bind:value={entry} onkeydown={onKey} disabled={!enabled}
      placeholder={enabled ? "Type a command, Enter to send (↑/↓ history)" : app.connected ? "Disabled while running or recording the other board" : "Connect to send commands"}
      aria-label="{title} command" spellcheck="false" autocomplete="off" />
    <button onclick={submit} disabled={!enabled}>Send</button>
  </footer>
</section>

<Modal open={pasteOpen} title="Paste log text" width="640px" height="420px" onClose={() => (pasteOpen = false)}>
  <p class="muted" style="margin-top:0">The clipboard could not be read directly. Paste the text here (Ctrl+V).</p>
  <textarea bind:value={pasteText} style="flex:1;min-height:0" spellcheck="false"></textarea>
  {#snippet footer()}
    <button onclick={() => (pasteOpen = false)}>Cancel</button>
    <button class="primary" onclick={applyPaste}>Use text</button>
  {/snippet}
</Modal>

<style>
  .pane { display: flex; flex-direction: column; min-width: 0; min-height: 0; background: var(--surface);
    border: 1px solid var(--border); border-radius: var(--radius-lg); overflow: hidden; }
  .pane.rec { border-color: var(--rec); }
  header { display: flex; align-items: center; gap: var(--gap); padding: 6px 10px; border-bottom: 1px solid var(--border); flex-wrap: wrap; }
  .ttl { display: flex; align-items: baseline; gap: 6px; margin-right: auto; }
  .sub { font-size: var(--fs-sm); }
  .count { font-size: var(--fs-sm); }
  .reccnt { color: var(--rec); font-weight: 600; font-size: var(--fs-sm); }
  .acts { display: flex; gap: 4px; }
  .acts button { padding: 2px 8px; }
  footer { display: flex; align-items: center; gap: 6px; padding: 6px 8px; border-top: 1px solid var(--border); background: var(--surface-2); }
  footer input { flex: 1; min-width: 0; }
  .prompt { color: var(--text-muted); font-weight: 600; }

  .row { display: flex; height: 18px; line-height: 18px; white-space: pre; min-width: 100%; width: max-content; }
  .ln { position: sticky; left: 0; flex: none; width: 52px; padding-right: 8px; text-align: right;
    color: var(--gutter); background: var(--surface-2); border-right: 1px solid var(--border); user-select: none; z-index: 1; }
  .tx { padding: 0 8px; flex: 1; }
  .row.replace { background: var(--diff-replace); }
  .row.delete { background: var(--diff-delete); }
  .row.insert { background: var(--diff-insert); }
  .row.separator { color: var(--text-faint); background: var(--surface-2); }
  .row.ph { background: var(--surface-2); }
  .row.active .ln { background: var(--accent-soft); color: var(--accent); font-weight: 600; box-shadow: inset 3px 0 0 var(--accent); }
</style>
