<script lang="ts">
  import { onMount } from "svelte";
  import { helpTip } from "../lib/help-tooltip.svelte";

  let tipW = $state(280);
  let tipH = $state(80);
  let winW = $state(typeof window !== "undefined" ? window.innerWidth : 1200);
  let winH = $state(typeof window !== "undefined" ? window.innerHeight : 800);

  onMount(() => {
    const onFocusIn = (e: FocusEvent) => helpTip.onFocusIn(e);
    const onFocusOut = () => helpTip.onFocusOut();
    const onScroll = () => helpTip.dismiss();
    const onResize = () => {
      winW = window.innerWidth;
      winH = window.innerHeight;
    };
    document.addEventListener("focusin", onFocusIn);
    document.addEventListener("focusout", onFocusOut);
    document.addEventListener("scroll", onScroll, true);
    window.addEventListener("resize", onResize);
    return () => {
      document.removeEventListener("focusin", onFocusIn);
      document.removeEventListener("focusout", onFocusOut);
      document.removeEventListener("scroll", onScroll, true);
      window.removeEventListener("resize", onResize);
    };
  });

  const pos = $derived.by(() => {
    const active = helpTip.active;
    if (!active) return null;
    const r = active.rect;
    const margin = 8;
    const gap = 8;
    const w = tipW || 280;
    const h = tipH || 80;

    const spaceBelow = winH - r.bottom - margin;
    const spaceAbove = r.top - margin;
    const placement: "below" | "above" =
      spaceBelow >= h + gap || spaceBelow >= spaceAbove ? "below" : "above";

    const top =
      placement === "below"
        ? Math.min(r.bottom + gap, winH - h - margin)
        : Math.max(margin, r.top - h - gap);

    const anchorCx = r.left + r.width / 2;
    const left = Math.max(margin, Math.min(anchorCx - w / 2, winW - w - margin));
    const arrowLeft = Math.max(14, Math.min(anchorCx - left, w - 14));

    return { left, top, placement, arrowLeft };
  });
</script>

<svelte:window
  onpointermove={(e) => helpTip.onPointerMove(e)}
  onpointerdown={() => helpTip.dismiss()}
  onkeydown={() => helpTip.dismiss()}
  onblur={() => helpTip.hide(false)}
  onwheel={() => helpTip.dismiss()}
/>

{#if helpTip.active && pos}
  {@const active = helpTip.active}
  <div
    class="help-card {pos.placement}"
    role="tooltip"
    style:left="{pos.left}px"
    style:top="{pos.top}px"
    bind:clientWidth={tipW}
    bind:clientHeight={tipH}
  >
    <span class="caret" style:left="{pos.arrowLeft}px" aria-hidden="true"></span>
    <div class="head">
      <strong>{active.entry.title}</strong>
      {#if active.entry.shortcut}<kbd>{active.entry.shortcut}</kbd>{/if}
      <span class="cat">{active.entry.category}</span>
    </div>
    <p class="desc">{active.entry.summary}</p>
    {#if active.entry.tip}
      <div class="tip">{active.entry.tip}</div>
    {/if}
    {#if active.disabledReason}
      <div class="why">Unavailable: {active.disabledReason}</div>
    {/if}
  </div>
{/if}

<style>
  .help-card {
    position: fixed;
    z-index: 80;
    pointer-events: none;
    max-width: 340px;
    min-width: 210px;
    padding: 9px 11px;
    background: var(--surface);
    border: 1px solid var(--border-strong);
    border-radius: var(--radius);
    box-shadow: var(--shadow);
    color: var(--text);
    font-size: var(--fs-sm);
    line-height: 1.45;
    animation: tipIn 120ms ease-out;
  }
  @keyframes tipIn {
    from {
      opacity: 0;
      transform: translateY(2px);
    }
    to {
      opacity: 1;
      transform: translateY(0);
    }
  }
  .caret {
    position: absolute;
    width: 8px;
    height: 8px;
    background: var(--surface);
    border-left: 1px solid var(--border-strong);
    border-top: 1px solid var(--border-strong);
    transform: translateX(-50%) rotate(45deg);
  }
  .help-card.below .caret {
    top: -5px;
  }
  .help-card.above .caret {
    bottom: -5px;
    transform: translateX(-50%) rotate(225deg);
  }
  .head {
    display: flex;
    align-items: center;
    gap: 6px;
    margin-bottom: 4px;
  }
  .head strong {
    font-size: var(--fs-md);
    font-weight: 600;
  }
  .cat {
    margin-left: auto;
    font-size: var(--fs-xs);
    color: var(--text-faint);
    white-space: nowrap;
  }
  .desc {
    margin: 0;
    color: var(--text-muted);
  }
  .tip {
    margin-top: 6px;
    padding: 4px 7px;
    border-radius: var(--radius-sm);
    background: var(--accent-soft);
    color: var(--text);
    font-size: var(--fs-xs);
  }
  .why {
    margin-top: 6px;
    padding: 4px 7px;
    border-radius: var(--radius-sm);
    background: var(--warn-soft);
    color: var(--warn);
    font-size: var(--fs-xs);
    font-weight: 600;
  }
</style>
