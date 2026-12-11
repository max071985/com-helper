<!-- Renders diff segments; `hl` ones get the highlight colour for the row kind. -->
<script lang="ts">
  import type { RowKind, Segment } from "../../lib/api";
  let { segs, kind }: { segs: Segment[]; kind: RowKind } = $props();
</script>

{#each segs as s, i (i)}{#if s.hl}<mark class={kind}>{s.text}</mark>{:else}{s.text}{/if}{/each}

<style>
  mark { color: inherit; border-radius: 2px; }
  mark.replace { background: var(--diff-hl-rep); }
  mark.delete { background: var(--diff-hl-del); }
  mark.insert { background: var(--diff-hl-ins); }
  mark.equal, mark.separator { background: var(--diff-hl-rep); }
</style>
