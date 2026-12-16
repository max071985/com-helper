<script lang="ts">
  import { untrack } from "svelte";
  import { ask, message } from "@tauri-apps/plugin-dialog";
  import Modal from "../Modal.svelte";
  import DryRunDialog from "./DryRunDialog.svelte";
  import { api, type StepView, type Workflow, type WorkflowStep } from "../../lib/api";
  import { highlightScript } from "../../lib/highlight";
  import { help } from "../../lib/help-tooltip.svelte";
  import { errText } from "../../lib/format";
  import { SNIPPETS, QUICK_REFERENCE, EDITOR_INTRO } from "../../lib/script-help";

  interface Props {
    open: boolean;
    /** The workflow being edited (name for the title, line_ending/known-good data for dry runs). */
    workflow: Workflow;
    /** Initial script text (workflow.script_text, or formatted from its steps). */
    script: string;
    /** Real board output to seed the Pattern Tester with (empty = the canned sample). */
    sample?: string;
    /** Default wait in ms for commands without an explicit wait. */
    defaultWait: number;
    /** "Apply Script": parsed steps (Known-Good outputs NOT yet carried over) and the raw text. */
    onApply: (text: string, steps: WorkflowStep[]) => Promise<boolean>;
    onClose: () => void;
  }
  let { open, workflow, script, sample: seedSample = "", defaultWait, onApply, onClose }: Props = $props();

  const LH = 20; // editor line height (px), shared by textarea, overlay and gutter

  type Panel = "none" | "snippet" | "tester" | "reference";
  type Tone = "ok" | "bad" | "warn" | "plain";

  let text = $state("");
  let taEl: HTMLTextAreaElement | undefined = $state();
  let scrollTop = $state(0);
  let scrollLeft = $state(0);
  let pos = $state({ line: 1, col: 1 });

  let status = $state<{ tone: Tone; text: string }>({ tone: "plain", text: "" });
  let errorLine = $state<number | null>(null);
  let views = $state<StepView[]>([]);

  let panel = $state<Panel>("reference");
  let menuOpen = $state(false);
  let snippetIdx = $state(0);

  let cond = $state('contains "READY"');
  const DEFAULT_SAMPLE = "FW version v2.1.0\nTemp=41.5C\nstatus: READY\n> ";
  let sample = $state(DEFAULT_SAMPLE);
  let timedOut = $state(false);
  let tester = $state<{ ok: boolean; lines: string[] } | { error: string } | null>(null);

  let dry = $state<{ steps: WorkflowStep[] } | null>(null);
  let closing = false;
  let checkSeq = 0;
  let liveTimer: ReturnType<typeof setTimeout> | undefined;

  const initialScript = $derived(script.replace(/\r\n?/g, "\n"));
  let dirty = $derived(text !== initialScript);
  let lineCount = $derived(text.split("\n").length);
  let html = $derived(highlightScript(text, errorLine));
  let snippet = $derived(SNIPPETS[snippetIdx]);

  // ---------------------------------------------------------------- open / reset
  $effect(() => {
    if (!open) return;
    untrack(() => {
      text = initialScript;
      sample = seedSample || DEFAULT_SAMPLE;
      errorLine = null;
      views = [];
      dry = null;
      menuOpen = false;
      closing = false;
      status = { tone: "plain", text: "" };
      scrollTop = scrollLeft = 0;
      void check(true);
      queueMicrotask(() => taEl?.focus());
    });
    return () => clearTimeout(liveTimer);
  });

  // ---------------------------------------------------------------- editor plumbing
  function updatePos() {
    if (!taEl) return;
    const before = taEl.value.slice(0, taEl.selectionStart);
    const nl = before.lastIndexOf("\n");
    pos = { line: before.split("\n").length, col: before.length - nl };
  }

  function onInput() {
    if (!taEl) return;
    text = taEl.value;
    updatePos();
    clearTimeout(liveTimer);
    liveTimer = setTimeout(() => void check(true), 450);
  }

  function onScroll() {
    if (!taEl) return;
    scrollTop = taEl.scrollTop;
    scrollLeft = taEl.scrollLeft;
  }

  /** Insert at the caret keeping native undo; fall back to setRangeText. */
  function insertAtCaret(s: string) {
    const ta = taEl;
    if (!ta) return;
    ta.focus();
    if (!document.execCommand("insertText", false, s)) {
      const a = ta.selectionStart;
      ta.setRangeText(s, a, ta.selectionEnd, "end");
      onInput();
    }
  }

  function onKeydown(e: KeyboardEvent) {
    if (e.key === "Tab" && !e.shiftKey && !e.ctrlKey && !e.altKey) {
      e.preventDefault();
      insertAtCaret("  ");
    } else if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
      e.preventDefault();
      void check(false);
    }
  }

  /** Python insert_text: on its own line(s). */
  function insertSnippet(body: string) {
    const ta = taEl;
    if (!ta) return;
    const before = ta.value.slice(0, ta.selectionStart);
    const lineStart = before.lastIndexOf("\n") + 1;
    insertAtCaret((before.slice(lineStart).trim() ? "\n" : "") + body);
  }

  function insertCondition(directive: string) {
    const c = cond.trim();
    if (!c) return;
    insertSnippet(directive === "@if" ? `@if ${c}\n  \n@end\n` : `${directive} ${c}\n`);
  }

  function jumpToLine(line: number) {
    const ta = taEl;
    if (!ta) return;
    const lines = ta.value.split("\n");
    let off = 0;
    for (let i = 0; i < Math.min(line - 1, lines.length); i++) off += lines[i].length + 1;
    ta.focus();
    ta.setSelectionRange(off, off);
    ta.scrollTop = Math.max(0, (line - 3) * LH);
    onScroll();
    updatePos();
  }

  // ---------------------------------------------------------------- check / apply
  interface Checked {
    steps: WorkflowStep[];
  }

  /** Parse the editor text. Returns the steps, or null on any error (status + marks updated). */
  async function check(quiet: boolean): Promise<Checked | null> {
    const my = ++checkSeq;
    const src = text;
    let r;
    try {
      r = await api.parseScript(src, defaultWait);
    } catch (e) {
      if (my === checkSeq) status = { tone: "bad", text: `✗ ${errText(e)}` };
      return null;
    }
    if (my !== checkSeq) return null; // superseded by a newer check
    const err = r.ok ? r.compile_error : r.error;
    if (err) {
      status = { tone: "bad", text: `✗ ${err.message}` };
      errorLine = err.line;
      if (r.ok) views = r.views;
      else views = [];
      if (err.line !== null && !quiet) jumpToLine(err.line);
      return null;
    }
    if (!r.ok) return null;
    errorLine = null;
    views = r.views;
    if (r.steps.length === 0) {
      status = { tone: "warn", text: "Script is empty — add at least one command." };
    } else {
      status = { tone: "ok", text: `✓ Script OK — ${r.summary}` };
    }
    return { steps: r.steps };
  }

  async function apply() {
    clearTimeout(liveTimer);
    const r = await check(false);
    if (!r) {
      await message(
        status.text.replace(/^✗\s*/, "") + "\n\nThe line is highlighted in red. Fix it, or open the Guide for examples.",
        { title: "Script Syntax Error", kind: "error" },
      ).catch(() => {});
      return;
    }
    if (await onApply(text, r.steps)) onClose();
  }

  async function startDryRun() {
    clearTimeout(liveTimer);
    const r = await check(false);
    if (!r) return;
    if (r.steps.length === 0) {
      await message("Add at least one command first.", { title: "Nothing to Run", kind: "info" }).catch(() => {});
      return;
    }
    dry = { steps: r.steps };
  }

  async function openGuide() {
    try {
      await api.openGuide();
    } catch (e) {
      status = { tone: "bad", text: `✗ Could not open the guide: ${errText(e)}` };
    }
  }

  async function requestClose() {
    if (dry || closing) return; // a nested dialog handles its own Esc
    if (menuOpen) {
      menuOpen = false;
      return;
    }
    if (dirty) {
      closing = true;
      const ok = await ask("You have unapplied changes. Close the editor and discard them?", {
        title: "Unapplied Changes",
        kind: "warning",
        okLabel: "Discard Changes",
        cancelLabel: "Keep Editing",
      }).catch(() => false);
      closing = false;
      if (!ok) return;
    }
    onClose();
  }

  // ---------------------------------------------------------------- pattern tester
  $effect(() => {
    if (!open || panel !== "tester") return;
    const c = cond, s = sample, t = timedOut;
    let live = true;
    const timer = setTimeout(async () => {
      try {
        const r = await api.explainCondition(c, s, t);
        if (live) tester = r.ok ? { ok: r.result, lines: r.lines } : { error: r.error };
      } catch (e) {
        if (live) tester = { error: errText(e) };
      }
    }, 150);
    return () => {
      live = false;
      clearTimeout(timer);
    };
  });

  function chooseSnippet(i: number) {
    snippetIdx = i;
    panel = "snippet";
    menuOpen = false;
  }

  function togglePanel(p: Panel) {
    panel = panel === p ? "none" : p;
  }

  function onWindowClick(e: MouseEvent) {
    if (menuOpen && !(e.target as HTMLElement).closest(".snip-wrap")) menuOpen = false;
  }
</script>

<svelte:window onclick={onWindowClick} />

<Modal {open} title={`Script Editor — ${workflow.name}`} width="90vw" height="88vh" onClose={requestClose}>
  <p class="intro muted">{EDITOR_INTRO}</p>

  <div class="toolbar" role="toolbar" aria-label="Script tools">
    <button onclick={() => check(false)} use:help={"seCheck"}>✓ Check Script</button>
    <button onclick={startDryRun} use:help={"seDryRun"}>▶ Dry Run…</button>
    <div class="snip-wrap">
      <button aria-haspopup="menu" aria-expanded={menuOpen} onclick={() => (menuOpen = !menuOpen)} use:help={"seSnippets"}>Snippets ▾</button>
      {#if menuOpen}
        <div class="menu" role="menu">
          {#each SNIPPETS as s, i (s.title)}
            <button role="menuitem" class="ghost" onclick={() => chooseSnippet(i)}>{s.title}</button>
          {/each}
        </div>
      {/if}
    </div>
    <button aria-pressed={panel === "tester"} class:on={panel === "tester"} onclick={() => togglePanel("tester")} use:help={"seTester"}>Pattern Tester</button>
    <button onclick={openGuide} use:help={"scriptingGuide"}>? Scripting Guide</button>
    <span class="grow"></span>
    <button aria-pressed={panel === "reference"} class:on={panel === "reference"} onclick={() => togglePanel("reference")} use:help={"seReference"}>
      Quick Reference
    </button>
  </div>

  <div class="work">
    <div class="left">
      <div class="editor">
        <div class="gutter" aria-hidden="true">
          <div class="gin" style:transform="translateY({-scrollTop}px)">
            {#each { length: lineCount }, i (i)}
              <div class="gl" class:err={errorLine === i + 1}>{i + 1}</div>
            {/each}
          </div>
        </div>
        <div class="code">
          <div class="hl" aria-hidden="true">
            <!-- Escaped by highlightScript: every text run is HTML-escaped. -->
            <div class="hin" style:transform="translate({-scrollLeft}px, {-scrollTop}px)">{@html html}</div>
          </div>
          <textarea
            bind:this={taEl}
            value={text}
            wrap="off"
            spellcheck="false"
            autocomplete="off"
            autocapitalize="off"
            aria-label="Script text"
            oninput={onInput}
            onscroll={onScroll}
            onkeydown={onKeydown}
            onkeyup={updatePos}
            onclick={updatePos}
          ></textarea>
        </div>
      </div>

      <div class="statusrow">
        <div class="status {status.tone}" role="status" aria-live="polite">{status.text || " "}</div>
        <span class="muted sm">Ln {pos.line}, Col {pos.col}</span>
      </div>

      {#if views.length}
        <div class="preview" aria-label="Step preview">
          <div class="ph muted">Steps ({views.length})</div>
          {#each views as v, i (i)}
            <div class="ps" style:padding-left="{8 + v.depth * 16}px">
              <span class="pn muted">{i + 1}</span>
              <span class="mono pd">{v.display}</span>
              {#if v.wait}<span class="chip" class:badge-info={v.smart} title={v.wait_long}>{v.wait}</span>{/if}
            </div>
          {/each}
        </div>
      {/if}
    </div>

    {#if panel !== "none"}
      <aside class="side" aria-label="Helper panel">
        <div class="tabs" role="tablist">
          <button role="tab" aria-selected={panel === "snippet"} class="ghost" class:on={panel === "snippet"} onclick={() => (panel = "snippet")}>Snippet</button>
          <button role="tab" aria-selected={panel === "tester"} class="ghost" class:on={panel === "tester"} onclick={() => (panel = "tester")}>Pattern Tester</button>
          <button role="tab" aria-selected={panel === "reference"} class="ghost" class:on={panel === "reference"} onclick={() => (panel = "reference")}>Quick Reference</button>
          <span class="grow"></span>
          <button class="ghost" aria-label="Collapse panel" onclick={() => (panel = "none")}>✕</button>
        </div>

        {#if panel === "snippet"}
          <div class="pbody">
            <label class="field">
              Snippet
              <select bind:value={snippetIdx}>
                {#each SNIPPETS as s, i (s.title)}<option value={i}>{s.title}</option>{/each}
              </select>
            </label>
            <p class="desc">{snippet.description}</p>
            <pre class="code-prev mono">{snippet.body}</pre>
            <div class="right"><button class="primary" onclick={() => insertSnippet(snippet.body)}>Insert at Cursor</button></div>
          </div>
        {:else if panel === "tester"}
          <div class="pbody">
            <p class="muted sm">
              Paste real board output below, type a condition, and see whether @if / @until / @expect would match —
              before running anything.
            </p>
            <label class="field">
              Sample board output
              <textarea class="mono" rows="8" wrap="off" spellcheck="false" bind:value={sample}></textarea>
            </label>
            <label class="field">
              Condition
              <input type="text" class="mono" spellcheck="false" bind:value={cond} />
            </label>
            <label class="inline"><input type="checkbox" bind:checked={timedOut} /> Pretend the command timed out</label>
            {#if tester}
              {#if "error" in tester}
                <div class="status warn" role="status">✗ Not a valid condition: {tester.error}</div>
              {:else}
                <div class="status {tester.ok ? 'ok' : 'bad'}" role="status">
                  {tester.ok ? "✓ TRUE — this condition matches the sample" : "✗ false — no match in the sample"}
                </div>
                <pre class="explain mono">{tester.lines.join("\n")}</pre>
              {/if}
            {/if}
            <div class="inline">
              <span class="muted sm">Insert as:</span>
              {#each ["@if", "@until", "@expect"] as d (d)}
                <button onclick={() => insertCondition(d)} disabled={!cond.trim()}>{d}</button>
              {/each}
            </div>
          </div>
        {:else}
          <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
          <pre class="ref mono" tabindex="0">{QUICK_REFERENCE}</pre>
        {/if}
      </aside>
    {/if}
  </div>

  {#snippet footer()}
    <span class="muted sm hint">Ctrl+Enter = check</span>
    <button onclick={requestClose}>Cancel</button>
    <button class="primary" onclick={apply}>Apply Script</button>
  {/snippet}
</Modal>

<DryRunDialog
  open={dry !== null}
  {workflow}
  steps={dry?.steps ?? []}
  name={workflow.name}
  onClose={() => (dry = null)}
/>

<style>
  .intro { margin: 0 0 8px; }
  .sm { font-size: var(--fs-sm); }
  .grow { flex: 1; }
  .toolbar { display: flex; gap: 6px; align-items: center; margin-bottom: 8px; position: relative; }
  .toolbar button.on, .tabs button.on { background: var(--accent-soft); border-color: var(--accent); color: var(--accent); }
  .snip-wrap { position: relative; }
  .menu {
    position: absolute; top: 100%; left: 0; z-index: 5; margin-top: 2px; min-width: 260px;
    background: var(--surface); border: 1px solid var(--border-strong); border-radius: var(--radius);
    box-shadow: var(--shadow); padding: 4px; display: flex; flex-direction: column; max-height: 60vh; overflow: auto;
  }
  .menu button { text-align: left; }
  .menu button:hover { background: var(--accent-soft); }

  .work { display: flex; gap: 10px; flex: 1; min-height: 0; }
  .left { flex: 1; min-width: 0; display: flex; flex-direction: column; gap: 6px; }

  .editor {
    flex: 1; min-height: 160px; display: flex; overflow: hidden;
    border: 1px solid var(--border-strong); border-radius: var(--radius); background: var(--surface);
    font: var(--fs-md)/20px var(--font-mono);
  }
  .gutter { width: 48px; flex: none; overflow: hidden; background: var(--surface-2); border-right: 1px solid var(--border); }
  .gin { padding: 8px 0; }
  .gl { height: 20px; line-height: 20px; text-align: right; padding-right: 8px; color: var(--gutter); font-size: var(--fs-sm); }
  .gl.err { background: var(--danger); color: #fff; font-weight: 700; }
  .code { position: relative; flex: 1; min-width: 0; }
  .hl { position: absolute; inset: 0; overflow: hidden; pointer-events: none; }
  .hin { padding: 8px 10px; white-space: pre; width: max-content; min-width: 100%; }
  .hin :global(.l) { height: 20px; line-height: 20px; }
  .hin :global(.l.err) { background: var(--danger-soft); }
  .hin :global(.t-dir) { color: var(--accent); font-weight: 700; }
  .hin :global(.t-str) { color: var(--ok); }
  .hin :global(.t-com) { color: var(--text-faint); font-style: italic; }
  .hin :global(.t-num) { color: var(--warn); }
  .hin :global(.t-kw) { color: #9333ea; }
  :global([data-theme="dark"]) .hin :global(.t-kw) { color: #c084fc; }
  .code textarea {
    position: absolute; inset: 0; width: 100%; height: 100%; resize: none; margin: 0;
    padding: 8px 10px; border: 0; border-radius: 0; background: transparent; color: transparent;
    caret-color: var(--text); font: inherit; white-space: pre; overflow: auto; tab-size: 2;
  }
  .code textarea::selection { background: color-mix(in srgb, var(--accent) 35%, transparent); color: transparent; }
  .code textarea:focus { outline: none; }
  .editor:focus-within { border-color: var(--accent); }

  .statusrow { display: flex; align-items: center; gap: 10px; }
  .status { flex: 1; padding: 5px 10px; border-radius: var(--radius); font-weight: 600; background: var(--surface-2); min-height: 28px; word-break: break-word; }
  .status.ok { background: var(--ok-soft); color: var(--ok); }
  .status.bad { background: var(--danger-soft); color: var(--danger); }
  .status.warn { background: var(--warn-soft); color: var(--warn); }

  .preview { max-height: 150px; overflow: auto; border: 1px solid var(--border); border-radius: var(--radius); padding: 2px 0; }
  .ph { font-size: var(--fs-xs); padding: 2px 8px; text-transform: uppercase; letter-spacing: 0.04em; }
  .ps { display: flex; align-items: center; gap: 8px; line-height: 22px; }
  .pn { width: 24px; text-align: right; font-size: var(--fs-xs); flex: none; }
  .pd { white-space: pre; overflow: hidden; text-overflow: ellipsis; }

  .side { width: 400px; flex: none; display: flex; flex-direction: column; border: 1px solid var(--border); border-radius: var(--radius); min-height: 0; }
  .tabs { display: flex; gap: 2px; padding: 4px; border-bottom: 1px solid var(--border); }
  .pbody { padding: 10px; overflow: auto; display: flex; flex-direction: column; gap: 8px; min-height: 0; }
  .field { display: flex; flex-direction: column; gap: 3px; font-weight: 600; font-size: var(--fs-sm); }
  .field :global(textarea), .field :global(input), .field :global(select) { font-weight: 400; width: 100%; }
  .inline { display: flex; align-items: center; gap: 6px; }
  .desc { margin: 0; }
  .code-prev, .explain, .ref { margin: 0; background: var(--surface-2); border-radius: var(--radius); padding: 8px 10px; overflow: auto; white-space: pre; }
  .ref { flex: 1; border-radius: 0 0 var(--radius) var(--radius); font-size: var(--fs-xs); line-height: 1.5; }
  .right { display: flex; justify-content: flex-end; }
  .hint { margin-right: auto; align-self: center; }
</style>
