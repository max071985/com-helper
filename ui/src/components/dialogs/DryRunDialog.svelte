<!-- Simulate a script without a board: you type what the board would reply. Port of DryRunDialog. -->
<script lang="ts">
  import { tick } from "svelte";
  import Modal from "../Modal.svelte";
  import { api, type DryRunState, type Workflow, type WorkflowStep } from "../../lib/api";
  import { errText } from "../../lib/format";

  interface Props {
    open: boolean;
    /** Workflow whose id / name / line_ending are used; steps are replaced by `steps`. */
    workflow: Workflow;
    steps: WorkflowStep[];
    name: string;
    onClose: () => void;
  }
  let { open, workflow, steps, name, onClose }: Props = $props();

  let dr = $state<DryRunState | null>(null);
  let reply = $state("");
  let error = $state("");
  let working = $state(false);
  let traceEl: HTMLPreElement | undefined = $state();
  let replyEl: HTMLTextAreaElement | undefined = $state();
  let seq = 0;

  async function run(call: () => Promise<DryRunState>) {
    const my = ++seq;
    working = true;
    error = "";
    try {
      const s = await call();
      if (my !== seq) return;
      dr = s;
      await tick();
      if (traceEl) traceEl.scrollTop = traceEl.scrollHeight;
      if (s.prompt) replyEl?.focus();
    } catch (e) {
      if (my === seq) error = errText(e);
    } finally {
      if (my === seq) working = false;
    }
  }

  function restart() {
    reply = "";
    dr = null;
    void run(() => api.dryRunStart({ ...workflow, name, steps, script_text: undefined }));
  }

  let wasOpen = false;
  $effect(() => {
    if (open && !wasOpen) restart();
    wasOpen = open;
  });

  function send(silent = false) {
    if (!dr?.prompt || working) return;
    let text = silent ? "" : reply;
    if (text && !text.endsWith("\n")) text += "\n";
    reply = "";
    void run(() => api.dryRunReply(text));
  }

  function stop() {
    if (!dr || dr.finished) return;
    void run(() => api.dryRunStop());
  }

  function onKey(e: KeyboardEvent) {
    if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) {
      e.preventDefault();
      send();
    }
  }

  let finished = $derived(!!dr && !dr.prompt);
  let prompt = $derived(dr?.prompt ?? null);
  let verdict = $derived.by((): { text: string; tone: string } | null => {
    if (!dr) return null;
    if (dr.prompt) return { text: "Running…", tone: "info" };
    const res = dr.result;
    if (!res) return { text: "Stopped", tone: "warn" };
    const skipped = res.skipped_steps ? `, ${res.skipped_steps} skipped` : "";
    if (res.passed)
      return {
        text: `✓ Finished — all checks passed (${res.passed_steps}/${res.total_steps} steps${skipped})`,
        tone: "ok",
      };
    const first = res.steps.find((r) => r.counted && !r.passed);
    const why = first && first.error ? ` — step ${first.step_index + 1}: ${first.error}` : "";
    return { text: `✗ Finished with failures (${res.failed_steps} failed${skipped})${why}`, tone: "bad" };
  });
</script>

<Modal {open} title={`Dry Run — ${name}`} width="860px" height="86vh" {onClose}>
  <p class="intro muted">
    Practice your script without a board. Each time the script sends a command, type what the board would print
    and press Send Reply (Ctrl+Enter). The trace shows how the script reacts: which waits finish, which @if
    branches run, and which checks pass.
  </p>

  {#if verdict}<div class="verdict {verdict.tone}" role="status">{verdict.text}</div>{/if}
  {#if error}<div class="verdict bad" role="alert">{error}</div>{/if}

  {#if dr && dr.messages.length}
    <div class="msgs" aria-label="Script messages">
      {#each dr.messages as m, i (i)}<div>{m}</div>{/each}
    </div>
  {/if}

  <div class="tracebox">
    <div class="h">Run trace</div>
    <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
    <pre class="trace mono" bind:this={traceEl} tabindex="0">{(dr?.trace ?? []).join("\n")}</pre>
  </div>

  {#if finished && dr?.result}
    <div class="steps" aria-label="Per-step outcomes">
      {#each dr.result.steps as r (r.step_index)}
        <div class="st" class:ok={r.passed && !r.skipped} class:bad={!r.passed && !r.skipped} class:skip={r.skipped}>
          <span class="mark">{r.skipped ? "–" : r.passed ? "✓" : "✗"}</span>
          <span class="mono cmd">{r.step_index + 1}. {r.command}</span>
          <span class="muted">
            {r.skipped ? "skipped" : r.passed ? "passed" : "failed"}{r.error ? ` — ${r.error}` : ""}
          </span>
        </div>
      {/each}
    </div>
  {/if}

  <div class="prompt">
    {#if prompt}
      <div class="plabel">
        Step {prompt.step_index + 1} sent:  {prompt.command}<br />
        It waits: {prompt.wait_description}.<br />
        Type what the board would print:
      </div>
    {:else if dr}
      <div class="plabel">The script has finished. Click Restart to try other replies.</div>
    {/if}
    <textarea
      bind:this={replyEl}
      bind:value={reply}
      rows="4"
      aria-label="Board reply"
      disabled={!prompt || working}
      onkeydown={onKey}
      spellcheck="false"
    ></textarea>
    <div class="btns">
      <button class="primary" onclick={() => send()} disabled={!prompt || working}>Send Reply ▶</button>
      <button onclick={() => send(true)} disabled={!prompt || working}>Board Says Nothing</button>
      <button class="danger" onclick={stop} disabled={!prompt || working}>Stop</button>
      <span class="muted tip">Tip: a reply that never matches @until simulates a timeout.</span>
    </div>
  </div>

  {#snippet footer()}
    <button onclick={restart} disabled={working}>Restart</button>
    <button onclick={onClose}>Close</button>
  {/snippet}
</Modal>

<style>
  .intro { margin: 0 0 8px; }
  .verdict { padding: 6px 10px; border-radius: var(--radius); font-weight: 600; margin-bottom: 8px; }
  .verdict.info { background: var(--accent-soft); color: var(--accent); }
  .verdict.ok { background: var(--ok-soft); color: var(--ok); }
  .verdict.bad { background: var(--danger-soft); color: var(--danger); }
  .verdict.warn { background: var(--warn-soft); color: var(--warn); }
  .msgs { background: var(--warn-soft); color: var(--warn); border-radius: var(--radius); padding: 4px 10px; margin-bottom: 8px; font-size: var(--fs-sm); }
  .tracebox { flex: 1; min-height: 120px; display: flex; flex-direction: column; }
  .h { font-weight: 600; margin-bottom: 2px; }
  .trace {
    flex: 1; margin: 0; overflow: auto; min-height: 0; padding: 8px 10px;
    background: var(--surface-2); border: 1px solid var(--border); border-radius: var(--radius);
  }
  .steps { max-height: 130px; overflow: auto; margin-top: 8px; border: 1px solid var(--border); border-radius: var(--radius); padding: 4px 8px; }
  .st { display: flex; gap: 8px; font-size: var(--fs-sm); }
  .st.ok .mark { color: var(--ok); }
  .st.bad .mark { color: var(--danger); }
  .cmd { white-space: pre; }
  .prompt { margin-top: 8px; padding: 8px; background: var(--surface-2); border: 1px solid var(--border); border-radius: var(--radius); }
  .plabel { font-weight: 600; margin-bottom: 4px; white-space: pre-wrap; }
  textarea { width: 100%; resize: vertical; }
  .btns { display: flex; gap: 6px; align-items: center; margin-top: 6px; }
  .tip { margin-left: 8px; font-size: var(--fs-sm); }
</style>
