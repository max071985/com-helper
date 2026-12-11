<!-- Fixed-row-height virtual scroller: renders only the rows in (or near) the viewport. -->
<script lang="ts">
  import { tick, type Snippet } from "svelte";

  interface Props {
    count: number;
    rowHeight?: number;
    row: Snippet<[number]>;
    /** Called with the new scrollTop whenever the user (or a jump) scrolls. */
    onscrolltop?: (top: number) => void;
    label?: string;
  }
  let { count, rowHeight = 18, row, onscrolltop, label = "Log" }: Props = $props();

  let el: HTMLDivElement | undefined = $state();
  let scrollTop = $state(0);
  let height = $state(400);
  let pinned = true;
  const OVERSCAN = 12;

  const start = $derived(Math.max(0, Math.floor(scrollTop / rowHeight) - OVERSCAN));
  const end = $derived(Math.min(count, Math.ceil((scrollTop + height) / rowHeight) + OVERSCAN));

  function onScroll() {
    if (!el) return;
    scrollTop = el.scrollTop;
    pinned = el.scrollTop + el.clientHeight >= el.scrollHeight - 3;
    onscrolltop?.(el.scrollTop);
  }

  // Follow the end while pinned and the log grows.
  $effect(() => {
    void count;
    if (pinned && el) {
      const e = el;
      tick().then(() => { e.scrollTop = e.scrollHeight; });
    }
  });

  export function setScrollTop(top: number) {
    if (el && Math.abs(el.scrollTop - top) >= 1) el.scrollTop = top;
  }
  export function scrollToEnd() {
    pinned = true;
    if (el) tick().then(() => el && (el.scrollTop = el.scrollHeight));
  }
  export function scrollToTop() {
    pinned = false;
    if (el) el.scrollTop = 0;
  }
  export function isPinned() { return pinned; }
  export function scrollToRow(i: number) {
    if (!el) return;
    pinned = false;
    el.scrollTop = Math.max(0, i * rowHeight - el.clientHeight / 3);
  }
</script>

<!-- svelte-ignore a11y_no_noninteractive_tabindex -->
<div class="vp mono" bind:this={el} bind:clientHeight={height} onscroll={onScroll} role="log" aria-label={label} tabindex="0">
  <div class="spacer" style:height="{count * rowHeight}px">
    <div class="win" style:transform="translateY({start * rowHeight}px)">
      {#each { length: Math.max(0, end - start) } as _, k (start + k)}
        {@render row(start + k)}
      {/each}
    </div>
  </div>
</div>

<style>
  .vp { overflow: auto; flex: 1; min-height: 0; position: relative; background: var(--surface); }
  .spacer { position: relative; min-width: 100%; width: max-content; }
  .win { width: max-content; min-width: 100%; will-change: transform; }
</style>
