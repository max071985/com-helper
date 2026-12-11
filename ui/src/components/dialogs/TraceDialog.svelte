<script lang="ts">
  import Modal from "../Modal.svelte";
  import { api } from "../../lib/api";
  import { errText } from "../../lib/format";
  import { save } from "@tauri-apps/plugin-dialog";

  interface Props {
    open: boolean;
    title: string; // "Run Trace — <workflow name>"
    lines: string[];
    onClose: () => void;
  }
  let { open, title, lines, onClose }: Props = $props();

  const ROW = 18;
  let query = $state("");
  let scrollTop = $state(0);
  let viewH = $state(400);
  let note = $state("");
  let noteErr = $state(false);
  let viewport: HTMLDivElement | undefined = $state();

  // Indices of lines matching the filter (all when empty).
  let shown = $derived.by(() => {
    const q = query.trim().toLowerCase();
    if (!q) return null;
    const out: number[] = [];
    for (let i = 0; i < lines.length; i++) if (lines[i].toLowerCase().includes(q)) out.push(i);
    return out;
  });
  let count = $derived(shown ? shown.length : lines.length);
  let first = $derived(Math.max(0, Math.floor(scrollTop / ROW) - 10));
  let last = $derived(Math.min(count, Math.ceil((scrollTop + viewH) / ROW) + 10));
  let rows = $derived.by(() => {
    const out: { n: number; text: string }[] = [];
    for (let i = first; i < last; i++) {
      const n = shown ? shown[i] : i;
      out.push({ n, text: lines[n] });
    }
    return out;
  });
  let maxLen = $derived(lines.reduce((m, l) => Math.max(m, l.length), 0));

  function tone(line: string): string {
    const body = line.replace(/^\s*\[[^\]]*\]\s*/, "").trimStart();
    const c = body.charAt(0);
    if (c === "✓") return "ok";
    if (c === "✗") return "bad";
    if (c === "⏱") return "warn";
    if (c === "■") return "stop";
    if (c === "▶") return "run";
    if (body.includes("✗")) return "bad";
    return "";
  }

  // Reset scroll when the filter changes or the dialog (re)opens.
  $effect(() => {
    query;
    open;
    scrollTop = 0;
    if (viewport) viewport.scrollTop = 0;
  });

  function flash(msg: string, err = false) {
    note = msg;
    noteErr = err;
  }

  async function copyAll() {
    const text = (shown ? shown.map((i) => lines[i]) : lines).join("\n");
    try {
      await navigator.clipboard.writeText(text);
      flash(`Copied ${count.toLocaleString()} lines`);
    } catch (e) {
      flash(`Copy failed: ${errText(e)}`, true);
    }
  }

  async function saveFile() {
    try {
      const path = await save({
        title: "Save Run Trace",
        defaultPath: "run-trace.txt",
        filters: [{ name: "Text", extensions: ["txt"] }, { name: "All files", extensions: ["*"] }],
      });
      if (!path) return;
      await api.writeTextFile(path, (shown ? shown.map((i) => lines[i]) : lines).join("\n") + "\n");
      flash(`Saved to ${path}`);
    } catch (e) {
      flash(`Save failed: ${errText(e)}`, true);
    }
  }
</script>

<Modal {open} {title} width="920px" height="78vh" {onClose}>
  <div class="bar">
    <input
      type="search"
      class="q"
      placeholder="Filter lines…"
      aria-label="Filter trace lines"
      bind:value={query}
    />
    <span class="muted count" aria-live="polite">
      {shown ? `${count.toLocaleString()} of ${lines.length.toLocaleString()} lines` : `${lines.length.toLocaleString()} lines`}
    </span>
    {#if note}<span class="note" class:err={noteErr} role="status">{note}</span>{/if}
  </div>
  <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
  <div
    class="viewport mono"
    tabindex="0"
    role="log"
    aria-label="Run trace"
    bind:this={viewport}
    bind:clientHeight={viewH}
    onscroll={(e) => (scrollTop = e.currentTarget.scrollTop)}
  >
    {#if count === 0}
      <div class="empty muted">{lines.length === 0 ? "No trace yet." : "No lines match the filter."}</div>
    {:else}
      <div class="canvas" style:height="{count * ROW}px" style:min-width="{Math.min(maxLen, 2000) + 10}ch">
        <div class="win" style:transform="translateY({first * ROW}px)">
          {#each rows as r (r.n)}
            <div class="row {tone(r.text)}" style:height="{ROW}px">{r.text}</div>
          {/each}
        </div>
      </div>
    {/if}
  </div>
  {#snippet footer()}
    <button onclick={copyAll} disabled={count === 0}>Copy All</button>
    <button onclick={saveFile} disabled={count === 0}>Save…</button>
    <button class="primary" onclick={onClose}>Close</button>
  {/snippet}
</Modal>

<style>
  .bar { display: flex; align-items: center; gap: var(--gap); margin-bottom: 8px; }
  .q { flex: 0 1 320px; }
  .count { font-size: var(--fs-sm); }
  .note { font-size: var(--fs-sm); color: var(--ok); margin-left: auto; }
  .note.err { color: var(--danger); }
  .viewport {
    flex: 1; min-height: 0; overflow: auto; position: relative;
    background: var(--surface-2); border: 1px solid var(--border); border-radius: var(--radius);
  }
  .canvas { position: relative; }
  .win { position: absolute; left: 0; right: 0; top: 0; }
  .row { line-height: 18px; white-space: pre; padding: 0 10px; }
  .row.ok { color: var(--ok); }
  .row.bad { color: var(--danger); background: var(--danger-soft); }
  .row.warn { color: var(--warn); }
  .row.stop { color: var(--text-muted); font-weight: 600; }
  .row.run { color: var(--accent); }
  .empty { padding: 16px; }
</style>
