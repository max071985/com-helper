<!-- STUB — owned by the script-tools agent. Props are the contract; do not change them. -->
<script lang="ts">
  import type { UpdateCheckResult } from "../../lib/api";

  interface Props {
    open: boolean;
    /** A result already fetched (e.g. by the startup check); the dialog refreshes when opened without one. */
    initial: UpdateCheckResult | null;
    /** Reports every successful check so the main window can badge its "Updates" button. */
    onChecked: (result: UpdateCheckResult) => void;
    onClose: () => void;
  }
  let { open, initial, onChecked, onClose }: Props = $props();
</script>
