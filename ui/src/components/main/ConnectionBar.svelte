<script lang="ts">
  import { COMMON_BAUDRATES, LINE_ENDINGS } from "../../lib/api";
  import { app } from "../../lib/state.svelte";

  const ready = $derived(app.inTauri);
</script>

<div class="bar">
  <div class="grp">
    <label for="port" class="muted">Port</label>
    <select id="port" bind:value={app.portSel} disabled={app.connected || !ready} class="port">
      {#if app.ports.length === 0}<option value="">(no ports)</option>{/if}
      {#each app.ports as p (p.device)}<option value={p.device}>{p.label}</option>{/each}
    </select>
    <button class="icon" title="Refresh ports" aria-label="Refresh ports" disabled={app.connected || !ready}
      onclick={() => app.refreshPorts()}>↻</button>
  </div>

  <div class="grp">
    <label for="baud" class="muted">Baud</label>
    <input id="baud" type="text" list="bauds" bind:value={app.baud} disabled={app.connected} class="baud" inputmode="numeric" />
    <datalist id="bauds">{#each COMMON_BAUDRATES as b (b)}<option value={String(b)}></option>{/each}</datalist>
  </div>

  <button class="primary connect" disabled={!ready} onclick={() => app.toggleConnection()}>
    {app.connected ? "Disconnect" : "Connect"}
  </button>

  <div class="grp">
    <label for="eol" class="muted">Line ending</label>
    <select id="eol" bind:value={app.lineEnding} onchange={() => app.pushSession()}>
      {#each LINE_ENDINGS as l (l.value)}<option value={l.value}>{l.label}</option>{/each}
    </select>
  </div>
  <label class="chk"><input type="checkbox" bind:checked={app.localEcho} onchange={() => app.pushSession()} /> Local echo</label>
  <button class:on={app.advancedOpen} aria-expanded={app.advancedOpen} onclick={() => (app.advancedOpen = !app.advancedOpen)}>
    Advanced {app.advancedOpen ? "▴" : "▾"}
  </button>

  <div class="spacer"></div>

  {#if app.demo}<span class="chip badge-info" title="Simulated board: port DEMO">Demo</span>{/if}
  <button onclick={() => app.openGuide()} disabled={!ready}>? Scripting Guide</button>
  <button class="upd" onclick={() => (app.updatesOpen = true)} disabled={!ready}>
    Updates{#if app.updateAvailable}<span class="dot" title="An update is available"></span>{/if}
  </button>
  <button class="icon" onclick={() => app.toggleTheme()} title="Toggle light / dark theme" aria-label="Toggle theme">
    {app.theme === "dark" ? "☀" : "☾"}
  </button>
</div>

{#if app.advancedOpen}
  <div class="bar adv">
    <div class="grp"><label for="db" class="muted">Data bits</label>
      <select id="db" bind:value={app.bytesize} disabled={app.connected}>{#each ["8", "7", "6", "5"] as v (v)}<option>{v}</option>{/each}</select></div>
    <div class="grp"><label for="par" class="muted">Parity</label>
      <select id="par" bind:value={app.parity} disabled={app.connected}>{#each ["None", "Even", "Odd", "Mark", "Space"] as v (v)}<option>{v}</option>{/each}</select></div>
    <div class="grp"><label for="sb" class="muted">Stop bits</label>
      <select id="sb" bind:value={app.stopbits} disabled={app.connected}>{#each ["1", "1.5", "2"] as v (v)}<option>{v}</option>{/each}</select></div>
    <div class="grp"><label for="flow" class="muted">Flow control</label>
      <select id="flow" bind:value={app.flow} disabled={app.connected}>{#each ["None", "RTS/CTS", "XON/XOFF"] as v (v)}<option>{v}</option>{/each}</select></div>
  </div>
{/if}

<style>
  .bar { display: flex; align-items: center; gap: var(--gap); padding: 8px 12px; background: var(--surface);
    border: 1px solid var(--border); border-radius: var(--radius-lg); flex-wrap: wrap; }
  .adv { margin-top: 4px; background: var(--surface-2); padding: 6px 12px; }
  .grp { display: flex; align-items: center; gap: 6px; }
  .port { min-width: 220px; max-width: 320px; }
  .baud { width: 90px; }
  .icon { padding: 4px 8px; }
  .spacer { flex: 1; }
  .chk { display: inline-flex; align-items: center; gap: 4px; }
  button.on { background: var(--accent-soft); border-color: var(--accent); }
  .upd { position: relative; }
  .dot { display: inline-block; width: 8px; height: 8px; border-radius: 50%; background: var(--danger); margin-left: 6px; }
</style>
