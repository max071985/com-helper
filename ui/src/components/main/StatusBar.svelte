<script lang="ts">
  import { app } from "../../lib/state.svelte";
  const color = $derived(
    { idle: "var(--text-faint)", ok: "var(--ok)", busy: "var(--accent)", recording: "var(--rec)", warn: "var(--warn)", error: "var(--danger)" }[app.status.tone],
  );
</script>

<footer role="status">
  <span class="dot" style:background={color}></span>
  <span class="txt">{app.status.text}</span>
  {#if app.demo}<span class="chip badge-info">Demo mode</span>{/if}
  {#if app.version}<span class="muted ver">v{app.version}</span>{/if}
</footer>

<style>
  footer { display: flex; align-items: center; gap: var(--gap); padding: 4px 12px; border-top: 1px solid var(--border);
    background: var(--surface); font-size: var(--fs-sm); }
  .dot { width: 8px; height: 8px; border-radius: 50%; flex: none; }
  .txt { flex: 1; min-width: 0; overflow: hidden; text-overflow: ellipsis; white-space: nowrap; }
  .ver { flex: none; }
</style>
