<script lang="ts">
  import { tick } from "svelte";
  import Modal from "../Modal.svelte";
  import { app } from "../../lib/state.svelte";
  import { FAQ_ITEMS, HELP, HELP_CATEGORIES, SHORTCUTS, type HelpEntry } from "../../lib/help";

  interface Props {
    open: boolean;
    onClose: () => void;
  }

  let { open, onClose }: Props = $props();

  type Tab = "faq" | "features" | "shortcuts";

  let tab = $state<Tab>("faq");
  let query = $state("");
  let openFaq = $state<Record<string, boolean>>({ start: true, autobaud: true });
  let searchEl: HTMLInputElement | undefined = $state();

  $effect(() => {
    if (open) {
      query = "";
      void tick().then(() => searchEl?.focus());
    }
  });

  const q = $derived(query.trim().toLowerCase());

  const filteredFaq = $derived.by(() => {
    if (!q) return FAQ_ITEMS;
    return FAQ_ITEMS.filter(
      (f) =>
        f.question.toLowerCase().includes(q) ||
        f.answer.toLowerCase().includes(q) ||
        f.tags.some((t) => t.toLowerCase().includes(q)),
    );
  });

  const allFeatures = Object.values(HELP) as HelpEntry[];

  const filteredFeaturesByCategory = $derived.by(() => {
    const out: { category: string; items: HelpEntry[] }[] = [];
    for (const cat of HELP_CATEGORIES) {
      const items = allFeatures.filter((entry) => {
        if (entry.category !== cat) return false;
        if (!q) return true;
        return (
          entry.title.toLowerCase().includes(q) ||
          entry.summary.toLowerCase().includes(q) ||
          (entry.tip?.toLowerCase().includes(q) ?? false) ||
          entry.category.toLowerCase().includes(q) ||
          (entry.shortcut?.toLowerCase().includes(q) ?? false)
        );
      });
      if (items.length > 0) out.push({ category: cat, items });
    }
    return out;
  });

  const featureCount = $derived(
    filteredFeaturesByCategory.reduce((acc, g) => acc + g.items.length, 0),
  );

  const filteredShortcuts = $derived.by(() => {
    if (!q) return SHORTCUTS;
    return SHORTCUTS.filter(
      (s) => s.keys.toLowerCase().includes(q) || s.action.toLowerCase().includes(q),
    );
  });

  // When searching and the active tab has 0 hits, jump to a tab that has matches.
  $effect(() => {
    if (!q) return;
    if (tab === "faq" && filteredFaq.length === 0) {
      if (featureCount > 0) tab = "features";
      else if (filteredShortcuts.length > 0) tab = "shortcuts";
    } else if (tab === "features" && featureCount === 0) {
      if (filteredFaq.length > 0) tab = "faq";
      else if (filteredShortcuts.length > 0) tab = "shortcuts";
    } else if (tab === "shortcuts" && filteredShortcuts.length === 0) {
      if (filteredFaq.length > 0) tab = "faq";
      else if (featureCount > 0) tab = "features";
    }
  });

  function toggleFaq(id: string) {
    openFaq = { ...openFaq, [id]: !openFaq[id] };
  }
</script>

<Modal {open} title="Help & FAQ" width="840px" height="80vh" {onClose}>
  <div class="top">
    <div class="tabs" role="tablist" aria-label="Help sections">
      <button
        type="button"
        role="tab"
        aria-selected={tab === "faq"}
        class:on={tab === "faq"}
        onclick={() => (tab = "faq")}
      >
        FAQ{#if q} <span class="cnt">({filteredFaq.length})</span>{/if}
      </button>
      <button
        type="button"
        role="tab"
        aria-selected={tab === "features"}
        class:on={tab === "features"}
        onclick={() => (tab = "features")}
      >
        All Features{#if q} <span class="cnt">({featureCount})</span>{/if}
      </button>
      <button
        type="button"
        role="tab"
        aria-selected={tab === "shortcuts"}
        class:on={tab === "shortcuts"}
        onclick={() => (tab = "shortcuts")}
      >
        Shortcuts{#if q} <span class="cnt">({filteredShortcuts.length})</span>{/if}
      </button>
    </div>

    <input
      bind:this={searchEl}
      type="search"
      class="search"
      placeholder="Search help, settings, or troubleshooting…"
      aria-label="Search Help and FAQ"
      bind:value={query}
    />
  </div>

  <div class="content">
    {#if tab === "faq"}
      {#if filteredFaq.length === 0}
        <p class="muted empty">No FAQ entries match "{query}".</p>
      {:else}
        <div class="faq-list">
          {#each filteredFaq as item (item.id)}
            {@const expanded = !!q || !!openFaq[item.id]}
            <div class="faq-card" class:expanded>
              <button
                type="button"
                class="faq-q"
                aria-expanded={expanded}
                onclick={() => toggleFaq(item.id)}
              >
                <span class="chev" aria-hidden="true">{expanded ? "▾" : "▸"}</span>
                <span>{item.question}</span>
              </button>
              {#if expanded}
                <div class="faq-a">{item.answer}</div>
              {/if}
            </div>
          {/each}
        </div>
      {/if}
    {:else if tab === "features"}
      {#if filteredFeaturesByCategory.length === 0}
        <p class="muted empty">No features match "{query}".</p>
      {:else}
        <div class="feat-groups">
          {#each filteredFeaturesByCategory as group (group.category)}
            <section class="cat-sec">
              <h3>{group.category}</h3>
              <div class="feat-grid">
                {#each group.items as item (item.title)}
                  <div class="feat-card">
                    <div class="feat-head">
                      <strong>{item.title}</strong>
                      {#if item.shortcut}<kbd>{item.shortcut}</kbd>{/if}
                    </div>
                    <p class="feat-sum">{item.summary}</p>
                    {#if item.tip}
                      <div class="feat-tip">{item.tip}</div>
                    {/if}
                  </div>
                {/each}
              </div>
            </section>
          {/each}
        </div>
      {/if}
    {:else}
      {#if filteredShortcuts.length === 0}
        <p class="muted empty">No shortcuts match "{query}".</p>
      {:else}
        <table class="sc-tbl">
          <thead>
            <tr>
              <th>Shortcut</th>
              <th>Action</th>
            </tr>
          </thead>
          <tbody>
            {#each filteredShortcuts as sc (sc.keys)}
              <tr>
                <td><kbd>{sc.keys}</kbd></td>
                <td>{sc.action}</td>
              </tr>
            {/each}
          </tbody>
        </table>
      {/if}
    {/if}
  </div>

  {#snippet footer()}
    <label class="chk">
      <input type="checkbox" bind:checked={app.hoverHelp} />
      Show hover help notes
    </label>
    <span class="spacer"></span>
    <button onclick={() => app.openGuide()} disabled={!app.inTauri}>? Scripting Guide</button>
    <button class="primary" onclick={onClose}>Close</button>
  {/snippet}
</Modal>

<style>
  .top {
    display: flex;
    align-items: center;
    gap: 10px;
    margin-bottom: 10px;
    flex-wrap: wrap;
  }
  .tabs {
    display: flex;
    gap: 4px;
  }
  .tabs button.on {
    background: var(--accent-soft);
    border-color: var(--accent);
    color: var(--accent);
    font-weight: 600;
  }
  .cnt {
    font-size: var(--fs-xs);
    opacity: 0.85;
  }
  .search {
    flex: 1;
    min-width: 220px;
  }
  .content {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding-right: 2px;
  }
  .empty {
    margin: 16px 4px;
  }

  .faq-list {
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .faq-card {
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--surface-2);
    overflow: hidden;
  }
  .faq-card.expanded {
    background: var(--surface);
    border-color: var(--border-strong);
  }
  .faq-q {
    width: 100%;
    border: none;
    border-radius: 0;
    background: transparent;
    padding: 9px 12px;
    text-align: left;
    font-weight: 600;
    display: flex;
    align-items: baseline;
    gap: 8px;
    white-space: normal;
  }
  .faq-q:hover:not(:disabled) {
    background: var(--surface-2);
  }
  .chev {
    color: var(--text-muted);
    flex: none;
  }
  .faq-a {
    padding: 0 12px 11px 28px;
    color: var(--text-muted);
    white-space: pre-line;
    line-height: 1.5;
  }

  .feat-groups {
    display: flex;
    flex-direction: column;
    gap: 16px;
  }
  .cat-sec h3 {
    margin: 0 0 8px;
    font-size: var(--fs-sm);
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--text-muted);
  }
  .feat-grid {
    display: grid;
    grid-template-columns: repeat(auto-fill, minmax(260px, 1fr));
    gap: 8px;
  }
  .feat-card {
    padding: 9px 11px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--surface-2);
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .feat-head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 6px;
  }
  .feat-sum {
    margin: 0;
    font-size: var(--fs-sm);
    color: var(--text-muted);
  }
  .feat-tip {
    margin-top: 2px;
    padding: 3px 6px;
    border-radius: var(--radius-sm);
    background: var(--accent-soft);
    font-size: var(--fs-xs);
  }

  .sc-tbl {
    width: 100%;
    border-collapse: collapse;
  }
  .sc-tbl th,
  .sc-tbl td {
    padding: 8px 10px;
    border-bottom: 1px solid var(--border);
    text-align: left;
  }
  .sc-tbl th {
    font-size: var(--fs-xs);
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--text-muted);
  }

  .chk {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font-size: var(--fs-sm);
  }
  .spacer {
    flex: 1;
  }
</style>
