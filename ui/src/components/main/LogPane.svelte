<script lang="ts">
  import { untrack } from "svelte";
  import { api, type Slot } from "../../lib/api";
  import { help } from "../../lib/help-tooltip.svelte";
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

  /** The pane a run writes to (a test run puts the static expected log in Known-Good). */
  const runSlot = $derived(app.run === null ? null : app.run.mode === "baseline" ? "good" : "test");
  let vp: VirtualPane | undefined = $state();
  export function setScrollTop(top: number) { vp?.setScrollTop(top); }

  // New log contents: stay on the end while data is streaming in, otherwise show the top.
  $effect(() => {
    void buf.epoch;
    untrack(() => {
      if (app.capture !== null || runSlot === slot) vp?.scrollToEnd(); else vp?.scrollToTop();
    });
  });
  // A run, or a recording into this pane, starts: follow the end. The log may be replaced before
  // the Run / Capture event arrives (then the effect above scrolled to the top and unpinned).
  const live = $derived(runSlot === slot || app.capture === slot);
  $effect(() => {
    if (live) untrack(() => vp?.scrollToEnd());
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

  /** True while a send is in flight: a repeated Enter must not send the same entry twice. */
  let sending = false;
  async function submit() {
    if (!enabled || sending) return;
    const cmd = entry;
    sending = true;
    try {
      if (await app.send(slot, cmd)) {
        entry = "";
        if (cmd.trim()) histIdx = hist.length;
      }
    } finally {
      sending = false;
    }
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

  // ---- copy / context menu (the pane is virtualized, so selection alone cannot cover a whole log)
  const canEdit = $derived(app.inTauri && !app.busy);
  const canSave = $derived(app.inTauri && buf.count > 0);
  const canClear = $derived(canEdit && buf.count > 0);
  let menu = $state<{ x: number; y: number; sel: string } | null>(null);
  let allSelected = $state(false);

  const fullText = () => (strip ? stripAnsi(buf.raw) : buf.raw);
  async function copy(text: string) {
    try { await api.writeClipboard(text); app.setStatus(`Copied ${text.length} characters`, "ok"); }
    catch (e) { app.fail("Copy", e); }
  }
  function onContext(e: MouseEvent) {
    e.preventDefault();
    allSelected = false;
    menu = { x: Math.min(e.clientX, window.innerWidth - 200), y: Math.min(e.clientY, window.innerHeight - 190), sel: window.getSelection()?.toString() ?? "" };
  }
  function pick(fn: () => void) { menu = null; fn(); }
  function onLogKey(e: KeyboardEvent) {
    if (!e.ctrlKey || e.shiftKey || e.altKey) return;
    const k = e.key.toLowerCase();
    if (k === "a") { e.preventDefault(); allSelected = buf.count > 0; }
    else if (k === "c" && allSelected) { e.preventDefault(); void copy(fullText()); }
  }
  function onWin(e: MouseEvent) {
    if (menu && !(e.target as Element | null)?.closest(".ctxmenu")) menu = null;
  }
</script>

<section class="pane" class:rec={recording}>
  <header>
    <div class="ttl"><strong use:help={{ id: slot === "good" ? "goodPane" : "testPane", label: true }}>{title}</strong><span class="muted sub">{subtitle}</span></div>
    <span class="muted count">{buf.count} line{buf.count === 1 ? "" : "s"}</span>
    {#if recording}<span class="reccnt">● {app.recordingCount} cmd(s)</span>{/if}
    <div class="acts">
      <button class="rec" class:active={recording} disabled={app.busy || app.detecting || app.connecting || !app.inTauri}
        use:help={{ id: "recordBtn", disabledReason: app.busy ? "A workflow is running" : app.connecting ? "Connection is in progress" : app.detecting ? "Baud detection is in progress" : !app.inTauri ? "Available in the desktop app" : undefined }}
        onclick={() => app.toggleCapture(slot)}>{recording ? "■ Stop" : "● Record"}</button>
      <button onclick={() => app.loadLog(slot)} disabled={!canEdit}
        use:help={{ id: "loadLog", disabledReason: !app.inTauri ? "Available in the desktop app" : app.busy ? "A workflow is running" : undefined }}>Load…</button>
      <button onclick={() => app.saveLog(slot)} disabled={!canSave}
        use:help={{ id: "saveLog", disabledReason: !app.inTauri ? "Available in the desktop app" : buf.count === 0 ? "Log is empty" : undefined }}>Save…</button>
      <button onclick={paste} disabled={!canEdit}
        use:help={{ id: "pasteLog", disabledReason: !app.inTauri ? "Available in the desktop app" : app.busy ? "A workflow is running" : undefined }}>Paste</button>
      <button onclick={() => app.setLogText(slot, "")} disabled={!canClear}
        use:help={{ id: "clearLog", disabledReason: !app.inTauri ? "Available in the desktop app" : app.busy ? "A workflow is running" : buf.count === 0 ? "Log is already empty" : undefined }}>Clear</button>
    </div>
  </header>

  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div class="logarea" class:allsel={allSelected} oncontextmenu={onContext} onkeydown={onLogKey} onpointerdown={() => (allSelected = false)}>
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
  </div>

  <footer>
    <span class="prompt mono">&gt;</span>
    <input type="text" class="mono" bind:value={entry} onkeydown={onKey} disabled={!enabled}
      use:help={{ id: "cliInput", disabledReason: !enabled ? (app.connected ? "Disabled while running or recording the other board" : "Connect to a board first") : undefined }}
      placeholder={enabled ? "Type a command, Enter to send (↑/↓ history)" : app.connected ? "Disabled while running or recording the other board" : "Connect to send commands"}
      aria-label="{title} command" spellcheck="false" autocomplete="off" />
    <button onclick={submit} disabled={!enabled}>Send</button>
  </footer>
</section>

<svelte:window onclick={onWin} oncontextmenu={(e) => { if (!(e.target as Element | null)?.closest(".logarea")) menu = null; }}
  onkeydown={(e) => { if (e.key === "Escape") menu = null; }} />

{#if menu}
  <div class="ctxmenu" role="menu" style:left="{menu.x}px" style:top="{menu.y}px">
    <button role="menuitem" disabled={!menu.sel} onclick={() => { const t = menu!.sel; pick(() => void copy(t)); }}>Copy Selection</button>
    <button role="menuitem" disabled={buf.count === 0} onclick={() => pick(() => void copy(fullText()))}>Copy All <span class="hint">Ctrl+A, Ctrl+C</span></button>
    <hr />
    <button role="menuitem" disabled={!canEdit} onclick={() => pick(() => void paste())}>Paste Log</button>
    <button role="menuitem" disabled={!canEdit} onclick={() => pick(() => void app.loadLog(slot))}>Load…</button>
    <button role="menuitem" disabled={!canSave} onclick={() => pick(() => void app.saveLog(slot))}>Save…</button>
    <button role="menuitem" disabled={!canClear} onclick={() => pick(() => void app.setLogText(slot, ""))}>Clear</button>
  </div>
{/if}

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

  .logarea { flex: 1; min-height: 0; display: flex; flex-direction: column; }
  .logarea.allsel { background: var(--accent-soft); }
  .ctxmenu { position: fixed; z-index: 40; min-width: 190px; padding: 4px; display: flex; flex-direction: column;
    background: var(--surface); border: 1px solid var(--border-strong); border-radius: var(--radius); box-shadow: var(--shadow); }
  .ctxmenu button { border: none; background: transparent; text-align: left; padding: 5px 10px; display: flex; justify-content: space-between; gap: 16px; }
  .ctxmenu button:hover:not(:disabled) { background: var(--accent-soft); }
  .ctxmenu hr { border: none; border-top: 1px solid var(--border); margin: 4px 0; }
  .hint { color: var(--text-faint); font-size: var(--fs-xs); }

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
