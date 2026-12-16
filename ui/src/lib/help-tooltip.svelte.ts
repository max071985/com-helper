/**
 * Delegated hover / focus controller for contextual help cards.
 *
 * Uses `document.elementFromPoint` on pointermove so disabled controls (buttons,
 * inputs, selects) still show what they do and why they are unavailable.
 */
import { untrack } from "svelte";
import { HELP, type HelpEntry, type HelpId } from "./help";

export type HelpArg =
  | HelpId
  | { id: HelpId; disabledReason?: string; label?: boolean }
  | null
  | undefined;

interface Binding {
  id: HelpId;
  disabledReason: string;
}

export interface ActiveHelp {
  id: HelpId;
  entry: HelpEntry;
  disabledReason: string;
  rect: DOMRect;
  anchor: Element;
}

const OPEN_DELAY_MS = 650;
const WARM_DELAY_MS = 180;
const WARM_WINDOW_MS = 450;
const FOCUS_DELAY_MS = 400;

const bindings = new WeakMap<Element, Binding>();

function normalize(arg: HelpArg): { id: HelpId; disabledReason: string; label?: boolean } | null {
  if (!arg) return null;
  if (typeof arg === "string") return { id: arg, disabledReason: "" };
  return { id: arg.id, disabledReason: arg.disabledReason ?? "", label: arg.label };
}

function shouldShowCue(node: HTMLElement, explicit?: boolean): boolean {
  if (explicit !== undefined) return explicit;
  return node.tagName === "LABEL" && !node.querySelector('input[type="checkbox"]');
}

class HelpTooltipState {
  enabled = $state(true);
  active = $state<ActiveHelp | null>(null);

  private hovered: Element | null = null;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private lastClosedAt = 0;
  private shownBy: "hover" | "focus" | null = null;

  private clearTimer(): void {
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
  }

  onPointerMove(e: PointerEvent): void {
    if (!this.enabled || e.buttons !== 0) {
      this.dismiss();
      return;
    }
    const under = document.elementFromPoint(e.clientX, e.clientY);
    if (under?.closest('[role="listbox"], [role="menu"]')) {
      this.hide(false);
      return;
    }
    const hit = under?.closest("[data-help]") ?? null;
    if (hit === this.hovered) return;

    this.hovered = hit;
    this.clearTimer();

    if (!hit) {
      this.hide(true);
      return;
    }
    if (!bindings.has(hit)) {
      this.hide(true);
      return;
    }

    const warm = this.active !== null || Date.now() - this.lastClosedAt < WARM_WINDOW_MS;
    if (this.active !== null) {
      this.active = null;
      this.lastClosedAt = Date.now();
    }
    this.timer = setTimeout(() => {
      this.timer = null;
      this.show(hit, "hover");
    }, warm ? WARM_DELAY_MS : OPEN_DELAY_MS);
  }

  onFocusIn(e: FocusEvent): void {
    if (!this.enabled) return;
    const target = e.target as Element | null;
    if (!target) return;
    let focusVisible = false;
    try {
      focusVisible = target.matches(":focus-visible");
    } catch {
      focusVisible = false;
    }
    if (!focusVisible) return;
    const hit = target.closest("[data-help]");
    if (!hit || !bindings.has(hit)) return;
    this.clearTimer();
    this.timer = setTimeout(() => {
      this.timer = null;
      this.show(hit, "focus");
    }, FOCUS_DELAY_MS);
  }

  onFocusOut(): void {
    if (this.shownBy === "focus") {
      this.hide(false);
    }
  }

  /** Hide immediately (e.g. on click/scroll/keydown) without forgetting `hovered` so resting cursor doesn't re-open. */
  dismiss(): void {
    this.clearTimer();
    if (this.active !== null) {
      this.active = null;
      this.shownBy = null;
    }
  }

  hide(markWarm: boolean): void {
    this.clearTimer();
    if (this.active !== null) {
      if (markWarm) this.lastClosedAt = Date.now();
      this.active = null;
      this.shownBy = null;
    }
  }

  show(el: Element, by: "hover" | "focus"): void {
    if (!this.enabled || !el.isConnected) return;
    const binding = bindings.get(el);
    if (!binding) return;
    const entry = HELP[binding.id];
    if (!entry) return;
    const rect = el.getBoundingClientRect();
    if (rect.width === 0 && rect.height === 0) return;
    this.shownBy = by;
    this.active = {
      id: binding.id,
      entry,
      disabledReason: binding.disabledReason,
      rect,
      anchor: el,
    };
  }

  refreshActive(): void {
    const cur = this.active;
    if (!cur) return;
    if (!cur.anchor.isConnected) {
      this.hide(false);
      return;
    }
    const binding = bindings.get(cur.anchor);
    if (!binding) {
      this.hide(false);
      return;
    }
    const entry = HELP[binding.id];
    if (!entry) {
      this.hide(false);
      return;
    }
    this.active = {
      id: binding.id,
      entry,
      disabledReason: binding.disabledReason,
      rect: cur.anchor.getBoundingClientRect(),
      anchor: cur.anchor,
    };
  }

  clearIfAnchor(el: Element): void {
    if (this.hovered === el) this.hovered = null;
    if (this.active?.anchor === el) {
      this.hide(false);
    }
  }
}

export const helpTip = new HelpTooltipState();

export function help(node: HTMLElement, arg: HelpArg) {
  // Svelte runs an action's update inside a tracked effect, and call sites pass a fresh object
  // every time: reading or writing `helpTip.active` there would make the effect depend on the
  // card it refreshes and re-run forever. Keep the help state out of that effect.
  function apply(next: HelpArg) {
    untrack(() => applyNow(next));
  }

  function applyNow(next: HelpArg) {
    const norm = normalize(next);
    if (!norm) {
      bindings.delete(node);
      delete node.dataset.help;
      node.classList.remove("has-help-cue");
      helpTip.clearIfAnchor(node);
      return;
    }
    const prev = bindings.get(node);
    const changed = prev?.id !== norm.id || prev?.disabledReason !== norm.disabledReason;
    bindings.set(node, { id: norm.id, disabledReason: norm.disabledReason });
    node.dataset.help = norm.id;
    node.classList.toggle("has-help-cue", shouldShowCue(node, norm.label));
    if (changed && helpTip.active?.anchor === node) {
      helpTip.refreshActive();
    }
  }

  apply(arg);

  return {
    update(next: HelpArg) {
      apply(next);
    },
    destroy() {
      bindings.delete(node);
      delete node.dataset.help;
      node.classList.remove("has-help-cue");
      helpTip.clearIfAnchor(node);
    },
  };
}
