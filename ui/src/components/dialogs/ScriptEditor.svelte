<!-- STUB — owned by the script-tools agent. Props are the contract; do not change them. -->
<script lang="ts">
  import type { Workflow, WorkflowStep } from "../../lib/api";

  interface Props {
    open: boolean;
    /** The workflow being edited (name for the title, line_ending/known-good data for dry runs). */
    workflow: Workflow;
    /** Initial script text (workflow.script_text, or formatted from its steps). */
    script: string;
    /** Default wait in ms for commands without an explicit wait. */
    defaultWait: number;
    /** "Apply Script": parsed steps (Known-Good outputs NOT yet carried over) and the raw text. */
    onApply: (text: string, steps: WorkflowStep[]) => void;
    onClose: () => void;
  }
  let { open, workflow, script, defaultWait, onApply, onClose }: Props = $props();
</script>
