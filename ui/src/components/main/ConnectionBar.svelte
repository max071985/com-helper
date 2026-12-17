<script lang="ts">
  import { AUTO_BAUD, COMMON_BAUDRATES, LINE_ENDINGS } from "../../lib/api";
  import { help } from "../../lib/help-tooltip.svelte";
  import { app } from "../../lib/state.svelte";
  import BaudSelect from "./BaudSelect.svelte";
  import ModeToggle from "./ModeToggle.svelte";

  const ready = $derived(app.inTauri);
  const busyConnect = $derived(app.detecting || app.connecting);
  const serialLocked = $derived(
    app.connecting
      ? "Connection is in progress"
      : app.detecting
        ? "Baud detection is in progress"
        : app.connected
          ? "Disconnect to change serial settings"
          : !ready
            ? "Launch through Tauri to use serial ports"
            : undefined,
  );

  let serialWrap: HTMLDivElement | undefined = $state();
  let settingsOpen = $state(false);
  let settingsWrap: HTMLDivElement | undefined = $state();

  function toggleSerial() {
    app.advancedOpen = !app.advancedOpen;
    if (app.advancedOpen) settingsOpen = false;
  }

  function toggleSettings() {
    settingsOpen = !settingsOpen;
    if (settingsOpen) app.advancedOpen = false;
  }

  function openVersions() {
    settingsOpen = false;
    app.updatesOpen = true;
  }

  function onWindowPointerDown(e: PointerEvent) {
    const target = e.target as Node | null;
    if (app.advancedOpen && serialWrap && !serialWrap.contains(target)) {
      app.advancedOpen = false;
    }
    if (settingsOpen && settingsWrap && !settingsWrap.contains(target)) {
      settingsOpen = false;
    }
  }

  function onWindowKeyDown(e: KeyboardEvent) {
    if (e.key === "Escape") {
      if (app.advancedOpen) app.advancedOpen = false;
      if (settingsOpen) settingsOpen = false;
    }
  }

  const latestTag = $derived(app.updateResult?.latest_release?.tag_name || (app.updateResult?.latest_release?.version ? `v${app.updateResult.latest_release.version}` : ""));
</script>

<svelte:window onpointerdown={onWindowPointerDown} onkeydown={onWindowKeyDown} />

<header class="bar">
  <ModeToggle />
  <span class="sep" aria-hidden="true"></span>

  <div class="grp">
    <label for="port" class="muted" use:help={"port"}>Port</label>
    <select
      id="port"
      bind:value={app.portSel}
      disabled={app.connected || busyConnect || !ready}
      class="port"
      use:help={{ id: "port", disabledReason: serialLocked }}
    >
      {#if app.ports.length === 0}<option value="">(no ports)</option>{/if}
      {#each app.ports as p (p.device)}<option value={p.device}>{p.label}</option>{/each}
    </select>
    <button
      class="icon"
      aria-label="Refresh ports"
      disabled={app.connected || busyConnect || !ready}
      use:help={{ id: "refreshPorts", disabledReason: serialLocked }}
      onclick={() => app.refreshPorts()}
    >↻</button>
  </div>

  <div class="grp">
    <label for="baud" class="muted" use:help={"baud"}>Baud</label>
    <BaudSelect
      id="baud"
      bind:value={app.baud}
      options={COMMON_BAUDRATES}
      autoValue={AUTO_BAUD}
      disabled={app.connected || busyConnect}
      helpId="baud"
    />
  </div>

  <button
    class="connect"
    class:primary={!busyConnect}
    class:danger={busyConnect}
    disabled={!ready}
    use:help={{ id: "connect", disabledReason: !ready ? "Launch through Tauri to connect to serial ports" : undefined }}
    onclick={() => app.toggleConnection()}
  >
    {busyConnect ? "Cancel" : app.connected ? "Disconnect" : app.isAutoBaud ? "Auto-Connect" : "Connect"}
  </button>

  <div class="pop-wrap" bind:this={serialWrap}>
    <button
      type="button"
      class="serial-btn"
      class:on={app.advancedOpen}
      aria-expanded={app.advancedOpen}
      aria-haspopup="dialog"
      onclick={toggleSerial}
      use:help={"advanced"}
    >
      <svg class="ico" viewBox="0 0 16 16" aria-hidden="true">
        <path d="M2 4h12M2 8h12M2 12h12" stroke="currentColor" stroke-width="1.4" stroke-linecap="round" />
        <circle cx="5" cy="4" r="1.5" fill="var(--surface)" stroke="currentColor" stroke-width="1.4" />
        <circle cx="11" cy="8" r="1.5" fill="var(--surface)" stroke="currentColor" stroke-width="1.4" />
        <circle cx="6.5" cy="12" r="1.5" fill="var(--surface)" stroke="currentColor" stroke-width="1.4" />
      </svg>
      <span>Serial</span>
      {#if app.customSerialCount > 0}
        <span class="cnt">{app.customSerialCount}</span>
      {/if}
      <span class="chev" aria-hidden="true">{app.advancedOpen ? "▴" : "▾"}</span>
    </button>

    {#if app.advancedOpen}
      <div class="popover" role="dialog" aria-label="Serial and terminal settings">
        <div class="sec">
          <div class="sec-ttl">Terminal</div>
          <label class="field" use:help={"lineEnding"}>
            <span class="muted">Line ending</span>
            <select id="eol" bind:value={app.lineEnding} onchange={() => app.pushSession()}>
              {#each LINE_ENDINGS as l (l.value)}<option value={l.value}>{l.label}</option>{/each}
            </select>
          </label>
          <label class="chk" use:help={"localEcho"}>
            <input type="checkbox" bind:checked={app.localEcho} onchange={() => app.pushSession()} />
            <span>Local echo</span>
          </label>
        </div>

        <hr />

        <div class="sec">
          <div class="sec-ttl">Framing &amp; Flow</div>
          <div class="grid2">
            <label class="field" use:help={{ id: "dataBits", disabledReason: serialLocked }}>
              <span class="muted">Data bits</span>
              <select id="db" bind:value={app.bytesize} disabled={app.connected || busyConnect}>
                {#each ["8", "7", "6", "5"] as v (v)}<option>{v}</option>{/each}
              </select>
            </label>
            <label class="field" use:help={{ id: "parity", disabledReason: serialLocked }}>
              <span class="muted">Parity</span>
              <select id="par" bind:value={app.parity} disabled={app.connected || busyConnect}>
                {#each ["None", "Even", "Odd", "Mark", "Space"] as v (v)}<option>{v}</option>{/each}
              </select>
            </label>
            <label class="field" use:help={{ id: "stopBits", disabledReason: serialLocked }}>
              <span class="muted">Stop bits</span>
              <select id="sb" bind:value={app.stopbits} disabled={app.connected || busyConnect}>
                {#each ["1", "1.5", "2"] as v (v)}<option>{v}</option>{/each}
              </select>
            </label>
            <label class="field" use:help={{ id: "flowControl", disabledReason: serialLocked }}>
              <span class="muted">Flow control</span>
              <select id="flow" bind:value={app.flow} disabled={app.connected || busyConnect}>
                {#each ["None", "RTS/CTS", "XON/XOFF"] as v (v)}<option>{v}</option>{/each}
              </select>
            </label>
          </div>
        </div>

        <hr />

        <div class="sec">
          <div class="sec-ttl">Modem Lines (on open)</div>
          <div class="row2">
            <label class="chk" use:help={{ id: "dtr", disabledReason: serialLocked }}>
              <input type="checkbox" bind:checked={app.dtr} disabled={app.connected || busyConnect} />
              <span>DTR</span>
            </label>
            <label class="chk" use:help={{ id: "rts", disabledReason: serialLocked }}>
              <input type="checkbox" bind:checked={app.rts} disabled={app.connected || busyConnect || app.flow === "RTS/CTS"} />
              <span>RTS</span>
            </label>
          </div>
          <p class="hint">Uncheck DTR/RTS if the board resets or stays in bootloader on connect.</p>
        </div>
      </div>
    {/if}
  </div>

  <div class="spacer"></div>

  {#if app.demo}<span class="chip badge-info" use:help={"demoBadge"}>Demo</span>{/if}
  {#if app.editMode}
    <button
      onclick={() => app.openGuide()}
      disabled={!ready}
      use:help={{ id: "scriptingGuide", disabledReason: !ready ? "Available in the desktop app" : undefined }}
    >? Scripting Guide</button>
  {/if}

  {#if app.updateAvailable}
    <button
      type="button"
      class="update-avail"
      onclick={() => (app.updatesOpen = true)}
      disabled={!ready}
      use:help={{ id: "updates", disabledReason: !ready ? "Available in the desktop app" : undefined }}
    >
      <svg class="ico" viewBox="0 0 16 16" aria-hidden="true">
        <path d="M8 2.5v7.25m0 0L5.25 7m2.75 2.75L10.75 7M3 12.5h10" fill="none" stroke="currentColor" stroke-width="1.6" stroke-linecap="round" stroke-linejoin="round" />
      </svg>
      <span>{app.autoUpdating ? "Updating…" : "Update"}</span>
    </button>
  {/if}

  <button onclick={() => (app.helpOpen = true)} use:help={"helpFaq"}>Help</button>

  <div class="pop-wrap" bind:this={settingsWrap}>
    <button
      type="button"
      class="icon gear-btn"
      class:on={settingsOpen}
      aria-label="Settings"
      aria-expanded={settingsOpen}
      aria-haspopup="dialog"
      onclick={toggleSettings}
      use:help={"settings"}
    >
      <svg class="gear-ico" viewBox="0 0 16 16" aria-hidden="true">
        <path
          fill="currentColor"
          fill-rule="evenodd"
          d="M6.8 1.5h2.4l.4 1.5c.35.12.68.28.98.48l1.4-.65 1.7 1.7-.65 1.4c.2.3.36.63.48.98l1.5.4v2.4l-1.5.4c-.12.35-.28.68-.48.98l.65 1.4-1.7 1.7-1.4-.65c-.3.2-.63.36-.98.48l-.4 1.5H6.8l-.4-1.5a4.8 4.8 0 0 1-.98-.48l-1.4.65-1.7-1.7.65-1.4a4.8 4.8 0 0 1-.48-.98L1 9.2V6.8l1.5-.4c.12-.35.28-.68.48-.98l-.65-1.4 1.7-1.7 1.4.65c.3-.2.63-.36.98-.48l.4-1.5ZM8 10.2a2.2 2.2 0 1 0 0-4.4 2.2 2.2 0 0 0 0 4.4Z"
        />
      </svg>
    </button>

    {#if settingsOpen}
      <div class="popover right" role="dialog" aria-label="Settings">
        <div class="sec">
          <div class="sec-ttl">Appearance</div>
          <div class="field" use:help={"theme"}>
            <span class="muted">Theme</span>
            <div class="theme-seg" role="radiogroup" aria-label="Theme">
              {#each [{ v: "light", l: "Light" }, { v: "dark", l: "Dark" }, { v: "system", l: "System" }] as opt (opt.v)}
                <button
                  type="button"
                  role="radio"
                  aria-checked={app.themeSetting === opt.v}
                  class:on={app.themeSetting === opt.v}
                  onclick={() => app.setTheme(opt.v as "light" | "dark" | "system")}
                >{opt.l}</button>
              {/each}
            </div>
          </div>
          <label class="chk">
            <input type="checkbox" bind:checked={app.hoverHelp} />
            <span>Show hover help notes</span>
          </label>
        </div>

        <hr />

        <div class="sec">
          <div class="sec-ttl">Updates &amp; Versions</div>
          <div class="ver-row">
            <span class="muted">Installed {app.version ? `v${app.version}` : "—"}</span>
            {#if app.checkingUpdates}
              <span class="chip">Checking…</span>
            {:else if app.updateAvailable}
              <span class="chip badge-info">{latestTag || "Update"} available</span>
            {:else if app.updateResult}
              <span class="chip badge-pass">Up to date</span>
            {/if}
          </div>
          <label class="chk" use:help={{ id: "autoInstallUpdates", disabledReason: !ready ? "Available in the desktop app" : undefined }}>
            <input
              type="checkbox"
              checked={app.updateSettings?.auto_install ?? false}
              disabled={!ready}
              onchange={(e) => app.setAutoInstall(e.currentTarget.checked)}
            />
            <span>Auto-install updates on startup</span>
          </label>
          <button
            type="button"
            class="full-btn"
            onclick={openVersions}
            disabled={!ready}
            use:help={{ id: "updates", disabledReason: !ready ? "Available in the desktop app" : undefined }}
          >
            Versions &amp; Updates…
          </button>
        </div>
      </div>
    {/if}
  </div>
</header>

<style>
  .bar {
    display: flex;
    align-items: center;
    gap: var(--gap);
    padding: 6px 10px;
    background: var(--surface);
    border: 1px solid var(--border);
    border-radius: var(--radius-lg);
    flex-wrap: wrap;
  }
  .sep {
    width: 1px;
    height: 22px;
    background: var(--border);
    margin: 0 2px;
  }
  .grp {
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .port {
    min-width: 210px;
    max-width: 300px;
  }
  .icon {
    padding: 4px 8px;
  }
  .spacer {
    flex: 1;
  }
  .chk {
    display: inline-flex;
    align-items: center;
    gap: 6px;
  }
  .ico {
    width: 13px;
    height: 13px;
    flex: none;
  }
  .serial-btn {
    display: inline-flex;
    align-items: center;
    gap: 5px;
  }
  .serial-btn.on,
  .gear-btn.on {
    background: var(--accent-soft);
    border-color: var(--accent);
    color: var(--accent);
  }
  .gear-btn {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    padding: 5px 8px;
  }
  .gear-ico {
    width: 15px;
    height: 15px;
    display: block;
  }
  .update-avail {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    color: var(--accent);
    background: var(--accent-soft);
    border-color: color-mix(in srgb, var(--accent) 45%, var(--border));
    font-weight: 600;
  }
  .update-avail:hover:not(:disabled) {
    background: color-mix(in srgb, var(--accent) 18%, var(--surface));
  }
  .cnt {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    min-width: 16px;
    height: 16px;
    padding: 0 4px;
    border-radius: 999px;
    background: var(--accent);
    color: var(--accent-text);
    font-size: var(--fs-xs);
    font-weight: 700;
    line-height: 1;
  }
  .chev {
    color: var(--text-muted);
    font-size: var(--fs-xs);
  }
  .pop-wrap {
    position: relative;
  }
  .popover {
    position: absolute;
    top: calc(100% + 6px);
    left: 0;
    z-index: 45;
    width: 290px;
    padding: 10px 12px;
    background: var(--surface);
    border: 1px solid var(--border-strong);
    border-radius: var(--radius-lg);
    box-shadow: var(--shadow);
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .popover.right {
    left: auto;
    right: 0;
    width: 276px;
  }
  .popover hr {
    border: none;
    border-top: 1px solid var(--border);
    margin: 2px 0;
  }
  .sec {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .sec-ttl {
    font-size: var(--fs-xs);
    font-weight: 700;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--text-muted);
  }
  .field {
    display: flex;
    flex-direction: column;
    gap: 3px;
    font-size: var(--fs-sm);
  }
  .grid2 {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 8px;
  }
  .row2 {
    display: flex;
    gap: 16px;
    align-items: center;
  }
  .hint {
    margin: 0;
    font-size: var(--fs-xs);
    color: var(--text-faint);
    line-height: 1.35;
  }
  .theme-seg {
    display: grid;
    grid-template-columns: repeat(3, 1fr);
    gap: 2px;
    padding: 2px;
    background: var(--surface-2);
    border: 1px solid var(--border);
    border-radius: var(--radius);
  }
  .theme-seg button {
    border: none;
    border-radius: var(--radius-sm);
    background: transparent;
    padding: 3px 6px;
    font-size: var(--fs-xs);
    color: var(--text-muted);
    font-weight: 600;
  }
  .theme-seg button.on {
    background: var(--surface);
    color: var(--accent);
    box-shadow: 0 1px 2px rgba(15, 23, 42, 0.08);
  }
  .ver-row {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    font-size: var(--fs-sm);
  }
  .full-btn {
    width: 100%;
    text-align: center;
  }
</style>
