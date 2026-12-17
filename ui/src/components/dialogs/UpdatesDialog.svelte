<script lang="ts">
  import { untrack } from "svelte";
  import Modal from "../Modal.svelte";
  import {
    api, inTauri, on, EVENTS,
    type UpdateCheckResult, type UpdateSettings, type ReleaseInfo, type ProgressEvent,
  } from "../../lib/api";
  import { formatBytes, errText } from "../../lib/format";
  import {
    selectPreferredAsset, selectInstallAsset, markdownBlocks, APP_EXE_NAME, DEFAULT_REPO_SLUG, isDefaultSlug, isDowngrade,
  } from "../../lib/updates";

  interface Props {
    open: boolean;
    /** A result already fetched (e.g. by the startup check); the dialog refreshes when opened without one. */
    initial: UpdateCheckResult | null;
    /** Reports every successful check so the main window can badge its "Updates" button. */
    onChecked: (result: UpdateCheckResult) => void;
    onSettingsSaved?: (settings: UpdateSettings) => void;
    onClose: () => void;
  }
  let { open, initial, onChecked, onSettingsSaved, onClose }: Props = $props();

  let result = $state<UpdateCheckResult | null>(null);
  let settings = $state<UpdateSettings>({ repo_slug: "", include_prereleases: false, check_on_startup: false, auto_install: false });
  let checking = $state(false);
  let error = $state("");
  let info = $state("");
  let selected = $state(0);
  let busy = $state<"" | "download" | "install">("");
  let progress = $state<ProgressEvent>({ downloaded: 0, total: 0 });
  let progressLabel = $state("");
  /** Shown before (or without) a successful check, e.g. when GitHub is unreachable. */
  let appVersion = $state("");
  /** Install & Restart only works from a packaged release build. */
  let packaged = $state(true);
  if (inTauri) {
    api.getSnapshot().then((snap) => (appVersion = snap.version)).catch(() => {});
    api.isPackaged().then((p) => (packaged = p)).catch(() => {});
  }

  const norm = (v: string) => v.trim().replace(/^[vV]/, "");
  let releases = $derived(result?.available_releases ?? []);
  let release = $derived<ReleaseInfo | null>(releases[selected] ?? null);
  /** What Download… saves (any binary of the release) and what Install & Restart installs (only the app itself). */
  let asset = $derived(release ? selectPreferredAsset(release.assets) : null);
  let installAsset = $derived(release ? selectInstallAsset(release.assets) : null);
  let blocks = $derived(markdownBlocks(release?.body || "(No release notes provided.)"));
  let pct = $derived(progress.total > 0 ? Math.min(100, (progress.downloaded / progress.total) * 100) : 0);
  let tone = $derived(
    error ? "bad" : result?.update_available ? "info" : result?.latest_release ? "ok" : "plain",
  );
  let statusText = $derived(
    checking
      ? `Checking ${settings.repo_slug || result?.repo_slug || "releases"} for releases…`
      : error
        ? `Error: ${error}`
        : (result?.status_message ?? "Click 'Check Now' to check remote versions."),
  );

  /** The repository last loaded from or saved to the settings. */
  let persistedSlug = "";
  /** Settings saves run one after another (a repository change shows a native confirmation). */
  let saving: Promise<unknown> = Promise.resolve();
  function saveSettingsNow(s: UpdateSettings): Promise<void> {
    const p = saving.then(() => api.saveUpdateSettings(s)).then(
      () => {
        persistedSlug = s.repo_slug;
        onSettingsSaved?.(s);
      },
      (e) => {
        // A declined repository change puts the field back before the next queued save (e.g. the
        // Check Now that blurred the field) reads it, so that save does not ask again.
        if (isCancel(e)) settings.repo_slug = persistedSlug;
        throw e;
      },
    );
    saving = p.catch(() => {});
    return p;
  }

  async function check() {
    if (checking || busy) return;
    checking = true;
    error = "";
    info = "";
    try {
      // A save from the Repository field's change event (fired by this very click) goes first.
      await saving;
      const slug = settings.repo_slug.trim();
      if (slug) {
        await saveSettingsNow({ ...settings, repo_slug: slug });
        settings.repo_slug = slug;
      }
      const r = await api.checkUpdates();
      result = r;
      selected = 0;
      onChecked(r);
    } catch (e) {
      error = errText(e);
    } finally {
      checking = false;
    }
  }

  // On open: load settings, adopt `initial` or check automatically.
  $effect(() => {
    if (!open) return;
    untrack(() => {
      error = "";
      info = "";
      progressLabel = "";
      progress = { downloaded: 0, total: 0 };
      api.getUpdateSettings().then((s) => { settings = s; persistedSlug = s.repo_slug; }).catch((e) => (error = errText(e)));
      if (initial) {
        result = initial;
        selected = 0;
      } else {
        void check();
      }
    });
  });

  // Download progress events while open.
  $effect(() => {
    if (!open) return;
    let un: (() => void) | undefined;
    let dead = false;
    on<ProgressEvent>(EVENTS.updateProgress, (p) => {
      progress = p;
      progressLabel =
        p.total > 0
          ? `${pct.toFixed(0)}% — ${formatBytes(p.downloaded)} / ${formatBytes(p.total)}`
          : formatBytes(p.downloaded);
    })
      .then((u) => (dead ? u() : (un = u)))
      .catch((e) => (error = errText(e)));
    return () => {
      dead = true;
      un?.();
    };
  });

  async function saveSettings() {
    try {
      await saveSettingsNow({ ...settings, repo_slug: settings.repo_slug.trim() });
    } catch (e) {
      error = errText(e);
    }
  }

  function isCancel(e: unknown) {
    return /cancel/i.test(errText(e));
  }

  async function download() {
    if (!asset || !release || busy) return;
    try {
      busy = "download";
      error = "";
      info = "";
      progress = { downloaded: 0, total: 0 };
      progressLabel = "Choose a folder…";
      const saved = await api.downloadRelease(release.tag_name, asset.name);
      if (!saved) {
        progressLabel = "";
        return;
      }
      progress = { downloaded: 1, total: 1 };
      progressLabel = "Download complete";
      info = `Downloaded ${release.tag_name} to: ${saved}`;
    } catch (e) {
      progress = { downloaded: 0, total: 0 };
      if (isCancel(e)) progressLabel = "Cancelled";
      else {
        progressLabel = "Download failed";
        error = errText(e);
      }
    } finally {
      busy = "";
    }
  }

  async function install() {
    if (!installAsset || !release || busy) return;
    busy = "install";
    error = "";
    info = "";
    progress = { downloaded: 0, total: 0 };
    // The backend asks for confirmation in a native dialog (repository, release, asset, and any
    // other-repository or downgrade warning), then downloads; progress events replace this label.
    progressLabel = "Waiting for confirmation…";
    try {
      await api.installRelease(release.tag_name, installAsset.name);
      progressLabel = "Restarting…";
    } catch (e) {
      progress = { downloaded: 0, total: 0 };
      if (isCancel(e)) progressLabel = "Cancelled";
      else {
        progressLabel = "Install failed";
        error = `Could not apply update: ${errText(e)}`;
      }
    } finally {
      busy = "";
    }
  }

  async function cancel() {
    try {
      await api.cancelDownload();
    } catch (e) {
      error = errText(e);
    }
  }

  async function openUrl(url: string) {
    try {
      await api.openUrl(url);
    } catch (e) {
      error = errText(e);
    }
  }

  const slug = $derived(settings.repo_slug || result?.repo_slug || "");
  function releasesUrl() {
    return release?.html_url || `https://github.com/${slug}/releases`;
  }

  function close() {
    if (busy) void cancel();
    onClose();
  }

  const dateOf = (r: ReleaseInfo) => (r.published_at ? r.published_at.slice(0, 10) : "");
  /** Older than the running version (rollback stays possible, but is flagged). */
  const downgrade = (r: ReleaseInfo) => {
    const current = result?.current_version || appVersion;
    return !!current && isDowngrade(r.version || r.tag_name, current);
  };
</script>

<Modal {open} title="Updates & Releases" width="860px" height="640px" onClose={close}>
  <div class="head">
    <div class="ver">
      <span class="label">Installed version</span>
      <strong>v{norm(result?.current_version || appVersion)}</strong>
    </div>
    {#if slug}
      <button class="ghost link" onclick={() => openUrl(`https://github.com/${slug}`)}>github.com/{slug}</button>
    {/if}
  </div>

  <div class="status {tone}" role="status" aria-live="polite">{statusText}</div>

  <div class="main">
    <div class="list" role="listbox" aria-label="Releases">
      {#each releases as r, i (r.tag_name + i)}
        <button
          class="rel"
          class:sel={i === selected}
          role="option"
          aria-selected={i === selected}
          onclick={() => (selected = i)}
        >
          <span class="row1">
            <strong>{r.tag_name || r.version}</strong>
            {#if i === 0}<span class="chip badge-info">Latest</span>{/if}
            {#if result && norm(r.version || r.tag_name) === norm(result.current_version)}
              <span class="chip badge-pass">Installed</span>
            {/if}
            {#if r.prerelease}<span class="chip badge-warn">Pre-release</span>{/if}
            {#if downgrade(r)}<span class="chip badge-warn" title="Older than the installed version">Downgrade</span>{/if}
          </span>
          <span class="row2 muted">{r.name}{r.name && dateOf(r) ? " · " : ""}{dateOf(r)}</span>
        </button>
      {:else}
        <div class="muted pad">
          {checking ? "Loading…" : error ? "Releases could not be loaded." : result ? "No releases have been published to this repository yet." : ""}
        </div>
      {/each}
    </div>

    <div class="detail">
      {#if release}
        <div class="dhead">
          <div>
            <div class="title">{release.name || release.tag_name}</div>
            <div class="muted sm">{release.tag_name}{dateOf(release) ? ` — ${dateOf(release)}` : ""}</div>
          </div>
          <div class="muted sm asset">
            {asset ? `Asset: ${asset.name} (${formatBytes(asset.size)})` : "No downloadable binary asset attached"}
          </div>
        </div>
        <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
        <div class="notes" tabindex="0" aria-label="Release notes">
          {#each blocks as b, i (i)}
            {#if b.kind === "gap"}
              <div class="gap"></div>
            {:else if b.kind === "code"}
              <div class="code mono">{b.text || " "}</div>
            {:else}
              <div class={b.kind}>{b.text}</div>
            {/if}
          {/each}
        </div>
      {:else}
        <div class="muted pad">
          No releases available.{slug ? ` Remote: https://github.com/${slug}/releases` : ""}
        </div>
      {/if}
    </div>
  </div>

  <div class="settings">
    <label class="slug">
      Repository
      <input
        type="text"
        bind:value={settings.repo_slug}
        placeholder="owner/repo"
        spellcheck="false"
        onchange={saveSettings}
      />
    </label>
    {#if slug && !isDefaultSlug(slug)}
      <span class="chip badge-warn" title="Updates are installed from this repository. The official one is {DEFAULT_REPO_SLUG}.">
        Not the official repository</span>
    {/if}
    <label><input type="checkbox" bind:checked={settings.include_prereleases} onchange={saveSettings} /> Include pre-releases</label>
    <label><input type="checkbox" bind:checked={settings.auto_install} onchange={saveSettings} /> Auto-install updates on startup</label>
  </div>

  <div class="prog">
    <progress max="100" value={busy || progressLabel ? pct : 0} aria-label="Download progress"></progress>
    <span class="muted sm plabel">{progressLabel}</span>
  </div>
  {#if info}<div class="msg ok" role="status">{info}</div>{/if}

  {#snippet footer()}
    <button class="ghost" onclick={() => openUrl(releasesUrl())} disabled={!slug && !release}>Open Releases Page</button>
    <span class="spacer"></span>
    {#if busy}<button class="danger" onclick={cancel}>Cancel</button>{/if}
    <button onclick={check} disabled={checking || !!busy}>{checking ? "Checking…" : "Check Now"}</button>
    <button onclick={download} disabled={!asset || !!busy || checking}>Download…</button>
    <button class="primary" onclick={install} disabled={!installAsset || !!busy || checking || !packaged}
      title={!packaged ? "Install & Restart only works in the packaged release. Use Download… instead."
        : release && !installAsset ? `This release has no ${APP_EXE_NAME} (or COMBoardDiff.zip) to install. Use Download… instead.`
        : ""}>Install &amp; Restart</button>
    <button onclick={close}>Close</button>
  {/snippet}
</Modal>

<style>
  .head { display: flex; align-items: center; justify-content: space-between; margin-bottom: 8px; }
  .ver { display: flex; align-items: baseline; gap: 8px; font-size: var(--fs-lg); }
  .label { font-size: var(--fs-sm); color: var(--text-muted); }
  .link { color: var(--accent); }
  .status { padding: 6px 10px; border-radius: var(--radius); font-weight: 600; background: var(--surface-2); margin-bottom: 8px; }
  .status.info { background: var(--accent-soft); color: var(--accent); }
  .status.ok { background: var(--ok-soft); color: var(--ok); }
  .status.bad { background: var(--danger-soft); color: var(--danger); }
  .main { display: flex; gap: 10px; flex: 1; min-height: 0; }
  .list { width: 250px; flex: none; overflow: auto; border: 1px solid var(--border); border-radius: var(--radius); }
  .rel {
    display: flex; flex-direction: column; align-items: flex-start; gap: 2px; width: 100%;
    border: 0; border-bottom: 1px solid var(--border); border-radius: 0; background: transparent;
    padding: 7px 10px; text-align: left; white-space: normal;
  }
  .rel.sel { background: var(--accent-soft); }
  .row1 { display: flex; align-items: center; gap: 6px; flex-wrap: wrap; }
  .row2 { font-size: var(--fs-sm); }
  .detail { flex: 1; min-width: 0; display: flex; flex-direction: column; border: 1px solid var(--border); border-radius: var(--radius); }
  .dhead { display: flex; justify-content: space-between; gap: 10px; padding: 8px 12px; border-bottom: 1px solid var(--border); }
  .title { font-weight: 600; font-size: var(--fs-lg); }
  .sm { font-size: var(--fs-sm); }
  .asset { text-align: right; }
  .notes { flex: 1; overflow: auto; padding: 10px 14px; line-height: 1.5; }
  .notes .h1 { font-size: var(--fs-lg); font-weight: 700; margin: 8px 0 2px; }
  .notes .h2 { font-weight: 700; margin: 8px 0 2px; }
  .notes .h3 { font-weight: 600; color: var(--text-muted); margin: 6px 0 2px; }
  .notes .li { white-space: pre-wrap; padding-left: 6px; }
  .notes .p { white-space: pre-wrap; }
  .notes .gap { height: 6px; }
  .notes .code { white-space: pre; background: var(--surface-2); padding: 0 8px; }
  .pad { padding: 12px; }
  .settings { display: flex; align-items: center; gap: 16px; margin-top: 10px; flex-wrap: wrap; }
  .slug { display: flex; align-items: center; gap: 6px; }
  .slug input { width: 200px; }
  .prog { display: flex; align-items: center; gap: 10px; margin-top: 10px; }
  progress { flex: 1; height: 10px; accent-color: var(--accent); }
  .plabel { min-width: 200px; text-align: right; }
  .msg { margin-top: 6px; font-size: var(--fs-sm); word-break: break-all; }
  .msg.ok { color: var(--ok); }
  .spacer { flex: 1; }
</style>
