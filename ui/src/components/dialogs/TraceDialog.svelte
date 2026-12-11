<!-- STUB — owned by the script-tools agent. Props are the contract; do not change them. -->
<script lang="ts">
  interface Props {
    open: boolean;
    title: string; // "Run Trace — <workflow name>"
    lines: string[];
    onClose: () => void;
  }
  let { open, title, lines, onClose }: Props = $props();
</script>
