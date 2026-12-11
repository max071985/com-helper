<!-- Shared modal shell. Esc / backdrop click call onClose. -->
<script lang="ts">
  import type { Snippet } from "svelte";

  interface Props {
    open: boolean;
    title: string;
    width?: string; // CSS width, e.g. "720px" or "90vw"
    height?: string; // CSS height; default fits content
    onClose: () => void;
    children: Snippet;
    footer?: Snippet;
  }
  let { open, title, width = "560px", height, onClose, children, footer }: Props = $props();

  function onKey(e: KeyboardEvent) {
    if (open && e.key === "Escape") {
      e.stopPropagation();
      onClose();
    }
  }
</script>

<svelte:window onkeydown={onKey} />

{#if open}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="backdrop" onclick={(e) => e.target === e.currentTarget && onClose()}>
    <div class="modal" role="dialog" aria-modal="true" aria-label={title} style:width style:height>
      <header>
        <h2>{title}</h2>
        <button class="ghost close" aria-label="Close" onclick={onClose}>✕</button>
      </header>
      <div class="body">{@render children()}</div>
      {#if footer}<footer>{@render footer()}</footer>{/if}
    </div>
  </div>
{/if}

<style>
  .backdrop {
    position: fixed; inset: 0; z-index: 50;
    background: rgba(10, 14, 20, 0.45);
    display: grid; place-items: center;
  }
  .modal {
    max-width: 96vw; max-height: 94vh;
    display: flex; flex-direction: column;
    background: var(--surface); border: 1px solid var(--border);
    border-radius: var(--radius-lg); box-shadow: var(--shadow);
  }
  header { display: flex; align-items: center; padding: 10px 14px; border-bottom: 1px solid var(--border); }
  h2 { margin: 0; font-size: var(--fs-lg); font-weight: 600; flex: 1; }
  .body { padding: 14px; overflow: auto; flex: 1; min-height: 0; display: flex; flex-direction: column; }
  footer {
    display: flex; gap: var(--gap); justify-content: flex-end;
    padding: 10px 14px; border-top: 1px solid var(--border);
  }
</style>
