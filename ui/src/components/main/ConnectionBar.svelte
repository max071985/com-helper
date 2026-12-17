<script lang="ts">
  import { AUTO_BAUD, COMMON_BAUDRATES, LINE_ENDINGS } from "../../lib/api";
  import { help } from "../../lib/help-tooltip.svelte";
  import { app } from "../../lib/state.svelte";
  import BaudSelect from "./BaudSelect.svelte";

  const ready = $derived(app.inTauri);
  const serialLocked = $derived(app.detecting ? "Baud detection is in progress" : app.connected ? "Disconnect to change serial settings" : !ready ? "Launch through Tauri to use serial ports" : undefined);
</script>

<div class="bar">
  <div class="grp">
    <label for="port" class="muted" use:help={"port"}>Port</label>
    <select id="port" bind:value={app.portSel} disabled={app.connected || app.detecting || !ready} class="port"
      use:help={{ id: "port", disabledReason: serialLocked }}>
      {#if app.ports.length === 0}<option value="">(no ports)</option>{/if}
      {#each app.ports as p (p.device)}<option value={p.device}>{p.label}</option>{/each}
    </select>
    <button class="icon" aria-label="Refresh ports" disabled={app.connected || app.detecting || !ready}
      use:help={{ id: "refreshPorts", disabledReason: serialLocked }}
      onclick={() => app.refreshPorts()}>↻</button>
  </div>

  <div class="grp">
    <label for="baud" class="muted" use:help={"baud"}>Baud</label>
    <BaudSelect id="baud" bind:value={app.baud} options={COMMON_BAUDRATES} autoValue={AUTO_BAUD} disabled={app.connected || app.detecting} helpId="baud" />
  </div>

  <button
    class="connect"
    class:primary={!app.detecting}
    class:danger={app.detecting}
    disabled={!ready}
    use:help={{ id: "connect", disabledReason: !ready ? "Launch through Tauri to connect to serial ports" : undefined }}
    onclick={() => app.toggleConnection()}
  >
    {app.detecting ? "Cancel" : app.connected ? "Disconnect" : app.isAutoBaud ? "Auto-Connect" : "Connect"}
  </button>

  <div class="grp">
    <label for="eol" class="muted" use:help={"lineEnding"}>Line ending</label>
    <select id="eol" bind:value={app.lineEnding} onchange={() => app.pushSession()} use:help={"lineEnding"}>
      {#each LINE_ENDINGS as l (l.value)}<option value={l.value}>{l.label}</option>{/each}
    </select>
  </div>
  <label class="chk" use:help={"localEcho"}><input type="checkbox" bind:checked={app.localEcho} onchange={() => app.pushSession()} /> Local echo</label>
  <button class:on={app.advancedOpen} aria-expanded={app.advancedOpen} onclick={() => (app.advancedOpen = !app.advancedOpen)} use:help={"advanced"}>
    Advanced {app.advancedOpen ? "▴" : "▾"}
  </button>

  <div class="spacer"></div>

  {#if app.demo}<span class="chip badge-info" use:help={"demoBadge"}>Demo</span>{/if}
  <button onclick={() => app.openGuide()} disabled={!ready}
    use:help={{ id: "scriptingGuide", disabledReason: !ready ? "Available in the desktop app" : undefined }}>? Scripting Guide</button>
  <button onclick={() => (app.helpOpen = true)} use:help={"helpFaq"}>Help &amp; FAQ</button>
  <button class="upd" onclick={() => (app.updatesOpen = true)} disabled={!ready}
    use:help={{ id: "updates", disabledReason: !ready ? "Available in the desktop app" : undefined }}>
    Updates{#if app.updateAvailable}<span class="dot" title="An update is available"></span>{/if}
  </button>
  <button class="icon" onclick={() => app.toggleTheme()} aria-label="Toggle theme" use:help={"theme"}>
    {app.theme === "dark" ? "☀" : "☾"}
  </button>
</div>

{#if app.advancedOpen}
  <div class="bar adv">
    <div class="grp"><label for="db" class="muted" use:help={"dataBits"}>Data bits</label>
      <select id="db" bind:value={app.bytesize} disabled={app.connected || app.detecting} use:help={{ id: "dataBits", disabledReason: serialLocked }}>{#each ["8", "7", "6", "5"] as v (v)}<option>{v}</option>{/each}</select></div>
    <div class="grp"><label for="par" class="muted" use:help={"parity"}>Parity</label>
      <select id="par" bind:value={app.parity} disabled={app.connected || app.detecting} use:help={{ id: "parity", disabledReason: serialLocked }}>{#each ["None", "Even", "Odd", "Mark", "Space"] as v (v)}<option>{v}</option>{/each}</select></div>
    <div class="grp"><label for="sb" class="muted" use:help={"stopBits"}>Stop bits</label>
      <select id="sb" bind:value={app.stopbits} disabled={app.connected || app.detecting} use:help={{ id: "stopBits", disabledReason: serialLocked }}>{#each ["1", "1.5", "2"] as v (v)}<option>{v}</option>{/each}</select></div>
    <div class="grp"><label for="flow" class="muted" use:help={"flowControl"}>Flow control</label>
      <select id="flow" bind:value={app.flow} disabled={app.connected || app.detecting} use:help={{ id: "flowControl", disabledReason: serialLocked }}>{#each ["None", "RTS/CTS", "XON/XOFF"] as v (v)}<option>{v}</option>{/each}</select></div>
    <label class="chk" use:help={{ id: "dtr", disabledReason: serialLocked }}><input type="checkbox" bind:checked={app.dtr} disabled={app.connected || app.detecting} /> DTR</label>
    <label class="chk" use:help={{ id: "rts", disabledReason: serialLocked }}><input type="checkbox" bind:checked={app.rts} disabled={app.connected || app.detecting || app.flow === "RTS/CTS"} /> RTS</label>
  </div>
{/if}

<style>
  .bar { display: flex; align-items: center; gap: var(--gap); padding: 8px 12px; background: var(--surface);
    border: 1px solid var(--border); border-radius: var(--radius-lg); flex-wrap: wrap; }
  .adv { margin-top: 4px; background: var(--surface-2); padding: 6px 12px; }
  .grp { display: flex; align-items: center; gap: 6px; }
  .port { min-width: 220px; max-width: 320px; }
  .icon { padding: 4px 8px; }
  .spacer { flex: 1; }
  .chk { display: inline-flex; align-items: center; gap: 4px; }
  button.on { background: var(--accent-soft); border-color: var(--accent); }
  .upd { position: relative; }
  .dot { display: inline-block; width: 8px; height: 8px; border-radius: 50%; background: var(--danger); margin-left: 6px; }
</style>
