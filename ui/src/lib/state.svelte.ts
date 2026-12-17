/**
 * Application state for the main window. One singleton (`app`) holds everything the
 * components render; backend events are applied here and commands are wrapped with
 * error handling so a failed call never crashes the UI.
 */
import { ask, message } from "@tauri-apps/plugin-dialog";
import {
  api, AUTO_BAUD, on, EVENTS, inTauri, DEFAULT_DIFF_OPTIONS, LINE_ENDINGS,
  type CaptureEvent, type ConnectionEvent, type DiffOptions, type DiffView, type LogEvent,
  type PortInfo, type RecordedInfo, type RunComplete, type RunEvent, type RunMode, type RunState,
  type SerialConfig, type SessionSnapshot, type Slot, type StatusInfo, type StatusTone,
  type StepsDescription, type TestResultView, type UiSettings, type UpdateCheckResult,
  type UpdateSettings, type Workflow, type WorkflowStep,
} from "./api";
import { LogBuffer } from "./logbuffer.svelte";

export const RECORDED_KEY = "__recorded__";
export const DEFAULT_WAIT_MS = 500;
export type PillTone = "neutral" | "info" | "ok" | "warn" | "fail";
export type Flow = "None" | "RTS/CTS" | "XON/XOFF";

export interface Pill { text: string; tone: PillTone }

export const isCommand = (s: WorkflowStep): boolean => (s.kind ?? "command") === "command";

/** An `@ctrl x` step: one control character sent with no line ending (script.rs step_display_text). */
export const isCtrlStep = (s: WorkflowStep): boolean =>
  isCommand(s) && s.line_ending === "" && s.command.length === 1 && s.command.charCodeAt(0) < 32;

export function hasBaseline(wf: Workflow): boolean {
  return wf.baseline_captured || wf.known_good_log !== "" || wf.steps.some((s) => s.expected_output !== "");
}

const STEP_FIELDS: (keyof WorkflowStep)[] = [
  "command", "wait_ms", "expected_output", "line_ending", "note", "kind", "arg", "until", "idle_ms",
  "timeout_ms", "on_timeout", "compare", "has_baseline",
];

/** Field-by-field step equality (key order differs between stored and edited steps). */
export function sameSteps(a: WorkflowStep[], b: WorkflowStep[]): boolean {
  return a.length === b.length && a.every((x, i) => {
    const y = b[i];
    return STEP_FIELDS.every((k) => x[k] === y[k]) &&
      (x.expects ?? []).length === (y.expects ?? []).length && (x.expects ?? []).every((e, j) => e === y.expects![j]);
  });
}

function errText(e: unknown): string {
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message;
  try { return JSON.stringify(e); } catch { return String(e); }
}

function nowIso(): string {
  return new Date().toISOString().slice(0, 19) + "+00:00";
}

export function sanitizeContextLines(v: unknown): number {
  const n = typeof v === "number" ? v : Number(v);
  if (!Number.isFinite(n)) return DEFAULT_DIFF_OPTIONS.context_lines;
  return Math.max(0, Math.min(50, Math.trunc(n)));
}

class AppState {
  // ---- environment / boot
  inTauri = inTauri;
  loaded = $state(false);
  version = $state("");
  demo = $state(false);

  // ---- appearance
  theme = $state<"light" | "dark">("light");
  themeSetting = $state<"light" | "dark" | "system">("system");

  // ---- connection
  connected = $state(false);
  connecting = $state(false);
  detecting = $state(false);
  ports = $state.raw<PortInfo[]>([]);
  portSel = $state("");
  baud = $state("115200");
  private lastNumericBaud = 115200;
  bytesize = $state("8");
  parity = $state<SerialConfig["parity"]>("None");
  stopbits = $state<SerialConfig["stopbits"]>("1");
  flow = $state<Flow>("None");
  /** DTR / RTS level after opening (asserted by default; release for boards that reset on them). */
  dtr = $state(true);
  rts = $state(true);
  advancedOpen = $state(false);
  lineEnding = $state("\r\n");
  localEcho = $state(false);
  status = $state<StatusInfo>({ text: "Ready", tone: "idle" });

  // ---- logs & recording
  logs: Record<Slot, LogBuffer> = { good: new LogBuffer(), test: new LogBuffer() };
  history = $state<Record<Slot, string[]>>({ good: [], test: [] });
  capture = $state<Slot | null>(null);
  recordingCount = $state(0);
  recorded = $state.raw<RecordedInfo | null>(null);
  run = $state.raw<RunState | null>(null);
  runMessage = $state("");

  // ---- diff
  diffOptions = $state<DiffOptions>({ ...DEFAULT_DIFF_OPTIONS });
  diff = $state.raw<DiffView | null>(null);
  diffFresh = $state(false);
  diffEpoch = $state(0);
  diffReason: "terminal" | "other" = "other";
  hunkPos = $state(-1);
  scrollReq = $state({ row: 0, nonce: 0 });
  private diffSeq = 0;
  private termTimer: ReturnType<typeof setTimeout> | null = null;

  // ---- workflows
  workflows = $state.raw<Workflow[]>([]);
  selectedKey = $state<string | null>(null);
  editingId = $state<string | null>(null);
  wfName = $state("");
  wfDesc = $state("");
  editSteps = $state.raw<WorkflowStep[]>([]);
  scriptText = $state("");
  stepsInfo = $state.raw<StepsDescription | null>(null);
  selectedStep = $state<number | null>(null);
  panelOpen = $state(false);
  /** "compare" = read/run only (editing controls hidden); "edit" = full workflow editor. Persisted. */
  mode = $state<"compare" | "edit">("compare");
  /** True while editing a brand-new, never-saved workflow started by "+ New". */
  draft = $state(false);
  /** Bumped by newWorkflow(); the panel focuses + selects the Name input. */
  nameFocusReq = $state(0);
  private prevKey: string | null = null;
  private closing = false;
  wfStatus = $state<Pill>({ text: "No workflow selected", tone: "neutral" });
  lastResult = $state.raw<TestResultView | null>(null);
  lastTrace = $state.raw<string[]>([]);
  /** Name of the workflow `lastTrace` belongs to (the editor may show another one by now). */
  lastTraceName = $state("");
  /** The workflow's own line ending (the ConnectionBar one only seeds new and recorded workflows). */
  wfLineEnding = $state("\r\n");
  /** True from a Run click until the backend reports the run (blocks a second start). */
  starting = $state(false);
  /** The editor state a run was started from; its completion is only applied to that. */
  private runOwner: { key: string | null; editingId: string | null; draft: boolean; name: string; eol: string } | null = null;
  /** Set by RunComplete until the next run is launched: a Run event arriving in between is stale and ignored. */
  private runClosed = false;
  /** Full log of a baseline run of an unsaved workflow (draft or recorded session) and the steps it was captured with. */
  private transientBaseline: { steps: WorkflowStep[]; log: string; eol: string } | null = null;
  /** Bumped whenever a capture finishes with a new recording. */
  private recordingSeq = 0;
  /** The recordingSeq of the recording last loaded into the editor (RECORDED_KEY). */
  private editorRecordingSeq = -1;
  private stepsSeq = 0;
  private lastWorkflowId: string | undefined;

  // ---- updates & dialogs
  updateSettings = $state.raw<UpdateSettings | null>(null);
  updateResult = $state.raw<UpdateCheckResult | null>(null);
  checkingUpdates = $state(false);
  autoUpdating = $state(false);
  packaged = $state(true);
  updatesOpen = $state(false);
  helpOpen = $state(false);
  hoverHelp = $state(true);
  traceOpen = $state(false);
  editorOpen = $state(false);
  editorScript = $state("");
  /** Seed for the Pattern Tester: real output of the selected step, else the first recorded output. */
  editorSample = $state("");
  editorWorkflow = $state.raw<Workflow | null>(null);
  namePromptOpen = $state(false);

  private saveTimer: ReturnType<typeof setTimeout> | null = null;
  private pendingUi: UiSettings | null = null;
  /** Unsaved edits to the steps, name or description of the workflow being edited. */
  dirty = $state(false);

  // ================================================================ derived
  get isAutoBaud(): boolean { return this.baud.trim().toLowerCase() === AUTO_BAUD.toLowerCase(); }
  get bothLogs(): boolean { return this.logs.good.count > 0 && this.logs.test.count > 0; }
  get busy(): boolean { return this.run !== null || this.starting; }
  get showAligned(): boolean {
    return this.diff !== null && this.diffFresh && this.capture === null && this.run === null && this.bothLogs;
  }
  get updateAvailable(): boolean { return this.updateResult?.update_available ?? false; }
  get isNewDraft(): boolean { return this.draft; }
  get hasSteps(): boolean { return this.editSteps.length > 0; }
  get canRun(): boolean { return this.connected && !this.run && !this.starting && this.capture === null && this.hasSteps; }
  get customSerialCount(): number {
    return (this.bytesize !== "8" ? 1 : 0)
      + (this.parity !== "None" ? 1 : 0)
      + (this.stopbits !== "1" ? 1 : 0)
      + (this.flow !== "None" ? 1 : 0)
      + (!this.dtr ? 1 : 0)
      + (!this.rts ? 1 : 0)
      + (this.lineEnding !== "\r\n" ? 1 : 0)
      + (this.localEcho ? 1 : 0);
  }
  get extraDiffFilterCount(): number {
    return (this.diffOptions.ignore_whitespace ? 1 : 0)
      + (this.diffOptions.ignore_case ? 1 : 0)
      + (this.diffOptions.ignore_blank_lines ? 1 : 0)
      + (!this.diffOptions.strip_ansi ? 1 : 0)
      + (this.diffOptions.diffs_only && sanitizeContextLines(this.diffOptions.context_lines) !== DEFAULT_DIFF_OPTIONS.context_lines ? 1 : 0);
  }
  get hasNonDefaultDiffFilters(): boolean {
    return this.diffOptions.ignore_timestamps !== DEFAULT_DIFF_OPTIONS.ignore_timestamps
      || this.diffOptions.ignore_whitespace !== DEFAULT_DIFF_OPTIONS.ignore_whitespace
      || this.diffOptions.ignore_case !== DEFAULT_DIFF_OPTIONS.ignore_case
      || this.diffOptions.ignore_blank_lines !== DEFAULT_DIFF_OPTIONS.ignore_blank_lines
      || this.diffOptions.strip_ansi !== DEFAULT_DIFF_OPTIONS.strip_ansi
      || this.diffOptions.diffs_only !== DEFAULT_DIFF_OPTIONS.diffs_only
      || sanitizeContextLines(this.diffOptions.context_lines) !== DEFAULT_DIFF_OPTIONS.context_lines;
  }
  cliEnabled(slot: Slot): boolean {
    const other: Slot = slot === "good" ? "test" : "good";
    return this.connected && !this.run && this.capture !== other;
  }
  get pill(): Pill {
    if (this.run) {
      const m = this.run.mode === "baseline" ? "Good" : "Test";
      return { text: `Running (${m})…${this.runMessage ? " · " + this.runMessage : ""}`, tone: "info" };
    }
    return this.wfStatus;
  }
  get verdict(): Pill {
    const g = this.logs.good.count > 0, t = this.logs.test.count > 0;
    if (!g && !t) return { text: "Ready — capture or load two logs", tone: "neutral" };
    if (!g) return { text: "Waiting for Known-Good log", tone: "warn" };
    if (!t) return { text: "Waiting for Test Board log", tone: "warn" };
    const s = this.diff?.stats;
    if (!s) return { text: "Comparing…", tone: "neutral" };
    if (s.is_identical) return { text: "✓ Identical", tone: "ok" };
    const n = s.changed_lines + s.missing_lines + s.extra_lines;
    return { text: `${n} ${n === 1 ? "difference" : "differences"}`, tone: "fail" };
  }
  get hunkCount(): number { return this.diff?.hunk_indices.length ?? 0; }
  get hasBothForStats(): boolean { return this.bothLogs && this.diff !== null; }
  get currentHunkRow(): number { return this.diff && this.hunkPos >= 0 ? (this.diff.hunk_indices[this.hunkPos] ?? -1) : -1; }
  get workflowOptions(): { key: string; label: string }[] {
    const out: { key: string; label: string }[] = [];
    if (this.recorded && this.recorded.count > 0) {
      out.push({ key: RECORDED_KEY, label: `Recorded session (${this.recorded.count} cmds)` });
    }
    for (const wf of this.workflows) {
      out.push({ key: wf.id, label: `${wf.name} (${wf.steps.length} cmds)${hasBaseline(wf) ? " [Baseline]" : ""}` });
    }
    return out;
  }
  get currentEol(): string { return this.lineEnding; }

  setStatus(text: string, tone: StatusTone): void { this.status = { text, tone }; }

  /** Report a failed backend call in the status bar (never throws). */
  fail(context: string, e: unknown): void {
    this.setStatus(`${context}: ${errText(e)}`, "error");
  }

  async alert(text: string, title: string, kind: "info" | "warning" | "error" = "warning"): Promise<void> {
    try { await message(text, { title, kind }); } catch { this.setStatus(text, "warn"); }
  }

  async confirm(text: string, title: string): Promise<boolean> {
    try { return await ask(text, { title, kind: "warning" }); } catch { return false; }
  }

  // ================================================================ boot
  async init(): Promise<void> {
    this.applyTheme();
    if (!inTauri) { this.loaded = true; return; }
    await Promise.all([
      this.guard("Settings", async () => {
        const ui = await api.getUiSettings();
        this.applyUiSettings(ui);
      }),
      this.guard("Updates", async () => { this.updateSettings = await api.getUpdateSettings(); }),
      this.guard("Workflows", () => this.reloadWorkflows()),
    ]);
    await this.subscribe();
    await this.guard("Snapshot", async () => this.applySnapshot(await api.getSnapshot()));
    await this.refreshPorts();
    await this.pushSession();
    this.initialSelection();
    this.loaded = true;
    await this.refreshDiff();
    api.isPackaged().then((p) => (this.packaged = p)).catch(() => {});
    void this.checkUpdatesOnStartup();
  }

  async checkUpdatesOnStartup(): Promise<void> {
    if (!inTauri || this.checkingUpdates) return;
    this.checkingUpdates = true;
    let r: UpdateCheckResult | null = null;
    try {
      r = await api.checkUpdates();
      this.updateResult = r;
    } catch {
      return;
    } finally {
      this.checkingUpdates = false;
    }
    if (r?.update_available && this.updateSettings?.auto_install) {
      this.autoUpdating = true;
      try {
        await api.autoInstallLatest();
      } catch (e) {
        this.setStatus(`Auto-update skipped: ${errText(e)}`, "warn");
      } finally {
        this.autoUpdating = false;
      }
    }
  }

  async setAutoInstall(enabled: boolean): Promise<void> {
    const base: UpdateSettings = this.updateSettings ?? {
      repo_slug: "max071985/com-helper",
      include_prereleases: false,
      check_on_startup: false,
      auto_install: false,
    };
    const next: UpdateSettings = { ...base, auto_install: enabled };
    try {
      await api.saveUpdateSettings(next);
      this.updateSettings = next;
    } catch (e) {
      this.fail("Saving update settings", e);
    }
  }

  private async guard(ctx: string, fn: () => Promise<void>): Promise<void> {
    try { await fn(); } catch (e) { this.fail(ctx, e); }
  }

  private async subscribe(): Promise<void> {
    const subs = [
      on<StatusInfo>(EVENTS.status, (s) => (this.status = s)),
      on<ConnectionEvent>(EVENTS.connection, (e) => this.onConnection(e)),
      on<LogEvent>(EVENTS.log, (e) => this.onLog(e)),
      on<CaptureEvent>(EVENTS.capture, (e) => this.onCapture(e)),
      on<RunEvent>(EVENTS.run, (e) => this.onRun(e)),
      on<RunComplete>(EVENTS.runComplete, (e) => void this.onRunComplete(e)),
      on<{ slot: Slot; history: string[] }>(EVENTS.history, (e) => (this.history[e.slot] = e.history)),
    ];
    for (const p of subs) { try { await p; } catch (e) { this.fail("Events", e); } }
  }

  private applySnapshot(s: SessionSnapshot): void {
    this.version = s.version;
    this.demo = s.demo;
    this.connected = s.connected;
    if (s.config) this.applyConfig(s.config);
    this.status = s.status;
    this.logs.good.reset(s.logs.good);
    this.logs.test.reset(s.logs.test);
    this.capture = s.capture;
    this.recordingCount = s.recording_count;
    this.recorded = s.recorded;
    this.run = s.run;
    this.lastResult = s.last_result;
    this.lastTrace = s.last_trace;
    this.lastTraceName = s.last_result?.workflow_name ?? "";
    this.history = { good: [...s.history.good], test: [...s.history.test] };
  }

  private applyConfig(c: SerialConfig): void {
    this.portSel = c.port;
    this.baud = String(c.baudrate);
    this.lastNumericBaud = c.baudrate;
    this.bytesize = String(c.bytesize);
    this.parity = c.parity;
    this.stopbits = c.stopbits;
    this.flow = c.rtscts ? "RTS/CTS" : c.xonxoff ? "XON/XOFF" : "None";
    this.dtr = c.dtr !== false;
    this.rts = c.rts !== false;
  }

  private applyUiSettings(ui: UiSettings): void {
    this.themeSetting = ui.theme ?? "system";
    this.applyTheme();
    if (ui.serial) {
      const s = ui.serial;
      if (s.port) this.portSel = s.port;
      if (s.baudrate) {
        this.baud = String(s.baudrate);
        this.lastNumericBaud = s.baudrate;
      }
      if (s.bytesize) this.bytesize = String(s.bytesize);
      if (s.parity) this.parity = s.parity;
      if (s.stopbits) this.stopbits = s.stopbits;
      this.flow = s.rtscts ? "RTS/CTS" : s.xonxoff ? "XON/XOFF" : "None";
      this.dtr = s.dtr !== false;
      this.rts = s.rts !== false;
    }
    if (ui.auto_baud === true) this.baud = AUTO_BAUD;
    if (typeof ui.line_ending === "string" && LINE_ENDINGS.some((l) => l.value === ui.line_ending)) {
      this.lineEnding = ui.line_ending;
    }
    if (typeof ui.local_echo === "boolean") this.localEcho = ui.local_echo;
    if (ui.diff_options) {
      this.diffOptions = {
        ...DEFAULT_DIFF_OPTIONS,
        ...ui.diff_options,
        context_lines: sanitizeContextLines(ui.diff_options.context_lines ?? DEFAULT_DIFF_OPTIONS.context_lines),
      };
    }
    if (typeof ui.workflow_panel_open === "boolean") this.panelOpen = ui.workflow_panel_open;
    if (ui.ui_mode === "edit" || ui.ui_mode === "compare") this.mode = ui.ui_mode;
    if (typeof ui.hover_help === "boolean") this.hoverHelp = ui.hover_help;
    this.lastWorkflowId = ui.last_workflow_id;
  }

  private initialSelection(): void {
    if (this.recorded && this.recorded.count > 0) { this.loadKey(RECORDED_KEY); return; }
    const want = this.lastWorkflowId;
    const wf = this.workflows.find((w) => w.id === want) ?? this.workflows[0];
    this.loadKey(wf ? wf.id : null);
  }

  // ================================================================ settings
  uiSettings(): UiSettings {
    const parsed = Number(this.baud.trim());
    const baudrate = Number.isInteger(parsed) && parsed > 0 ? parsed : this.lastNumericBaud;
    return {
      theme: this.themeSetting,
      serial: {
        port: this.portSel, baudrate, bytesize: Number(this.bytesize) || 8,
        parity: this.parity, stopbits: this.stopbits,
        rtscts: this.flow === "RTS/CTS", xonxoff: this.flow === "XON/XOFF",
        dtr: this.dtr, rts: this.rts,
      },
      auto_baud: this.isAutoBaud,
      line_ending: this.lineEnding,
      local_echo: this.localEcho,
      diff_options: { ...this.diffOptions, context_lines: sanitizeContextLines(this.diffOptions.context_lines) },
      workflow_panel_open: this.panelOpen,
      ui_mode: this.mode,
      last_workflow_id: this.selectedKey && this.selectedKey !== RECORDED_KEY ? this.selectedKey : undefined,
      hover_help: this.hoverHelp,
    };
  }

  /** Debounced persist; called from an effect in App.svelte that tracks `uiSettings()`. */
  scheduleSave(ui: UiSettings): void {
    if (!inTauri || !this.loaded) return;
    if (this.saveTimer) clearTimeout(this.saveTimer);
    this.pendingUi = ui;
    this.saveTimer = setTimeout(() => this.flushSave(), 600);
  }

  /** Write any pending settings now (also called when the window is closing). */
  flushSave(): Promise<void> {
    if (this.saveTimer) clearTimeout(this.saveTimer);
    this.saveTimer = null;
    const ui = this.pendingUi;
    this.pendingUi = null;
    if (!ui) return Promise.resolve();
    return api.saveUiSettings(ui).then(() => {}, (e) => this.fail("Saving settings", e));
  }

  applyTheme(): void {
    const t = this.themeSetting === "system"
      ? (window.matchMedia?.("(prefers-color-scheme: dark)").matches ? "dark" : "light")
      : this.themeSetting;
    this.theme = t;
    document.documentElement.dataset.theme = t;
  }

  setTheme(t: "light" | "dark" | "system"): void {
    this.themeSetting = t;
    this.applyTheme();
  }

  toggleTheme(): void {
    this.themeSetting = this.theme === "dark" ? "light" : "dark";
    this.applyTheme();
  }

  async pushSession(): Promise<void> {
    if (!inTauri) return;
    try { await api.configureSession(this.lineEnding, this.localEcho); } catch (e) { this.fail("Session", e); }
  }

  // ================================================================ connection
  async refreshPorts(): Promise<void> {
    if (!inTauri) return;
    try {
      const list = await api.listPorts();
      this.ports = list;
      if (!list.some((p) => p.device === this.portSel)) this.portSel = list[0]?.device ?? "";
    } catch (e) { this.fail("Listing ports", e); }
  }

  buildPortBaseConfig(): SerialConfig | string {
    const port = this.portSel.trim();
    if (!port) return "Select a COM port first.";
    return {
      port, baudrate: this.lastNumericBaud || 115200, bytesize: Number(this.bytesize), parity: this.parity, stopbits: this.stopbits,
      rtscts: this.flow === "RTS/CTS", xonxoff: this.flow === "XON/XOFF",
      dtr: this.dtr, rts: this.rts,
    };
  }

  buildConfig(): SerialConfig | string {
    const base = this.buildPortBaseConfig();
    if (typeof base === "string") return base;
    const baud = Number(this.baud.trim());
    if (!Number.isInteger(baud) || baud <= 0) return "Baud rate must be a positive integer.";
    return { ...base, baudrate: baud };
  }

  async connect(): Promise<boolean> {
    if (this.detecting || this.connecting) return false;
    if (this.isAutoBaud) return this.autoDetectAndConnect();
    const cfg = this.buildConfig();
    if (typeof cfg === "string") { this.setStatus(`Connection failed: ${cfg}`, "error"); return false; }
    this.connecting = true;
    try {
      await api.connect(cfg);
      this.lastNumericBaud = cfg.baudrate;
      this.connected = true;
      return true;
    } catch (e) {
      const msg = errText(e);
      if (!msg.toLowerCase().includes("cancelled")) {
        this.setStatus(`Connection failed: ${msg}`, "error");
      }
      return false;
    } finally {
      this.connecting = false;
    }
  }

  async cancelConnect(): Promise<void> {
    if (!this.connecting) return;
    try { await api.cancelConnect(); } catch (e) { this.fail("Cancelling connection", e); }
  }

  async autoDetectAndConnect(): Promise<boolean> {
    if (this.detecting || this.connected) return false;
    const cfg = this.buildPortBaseConfig();
    if (typeof cfg === "string") { this.setStatus(`Connection failed: ${cfg}`, "error"); return false; }
    this.detecting = true;
    try {
      const outcome = await api.autoDetectBaud(cfg);
      if (outcome.status === "found") {
        this.baud = String(outcome.baudrate);
        this.lastNumericBaud = outcome.baudrate;
        this.connected = true;
        return true;
      }
      if (outcome.status === "not_found") {
        const tried = outcome.tried.length ? outcome.tried.join(", ") : "none";
        await this.alert(
          `Could not find a fitting baud rate on ${cfg.port}.\n\n` +
            `Tried: ${tried}\n\n` +
            "Make sure the board is powered on and either printing output or responding to Enter, " +
            "check Advanced serial settings (data bits, parity, stop bits, flow control), or select a baud rate manually.",
          "No Fit Baud Rate Found",
          "warning",
        );
      }
      return false;
    } catch (e) {
      this.setStatus(`Connection failed: ${errText(e)}`, "error");
      return false;
    } finally {
      this.detecting = false;
    }
  }

  async cancelAutoBaud(): Promise<void> {
    if (!this.detecting) return;
    try { await api.cancelAutoBaud(); } catch (e) { this.fail("Cancelling auto-baud", e); }
  }

  async toggleConnection(): Promise<void> {
    if (this.connecting) {
      await this.cancelConnect();
      return;
    }
    if (this.detecting) {
      await this.cancelAutoBaud();
      return;
    }
    if (this.connected) {
      try {
        if (this.run) await api.stopRun();
        if (this.capture) await api.toggleCapture(this.capture);
        await api.disconnect();
        this.connected = false;
      } catch (e) { this.fail("Disconnect", e); }
    } else {
      await this.connect();
    }
  }

  private onConnection(e: ConnectionEvent): void {
    this.connected = e.connected;
    if (e.config) this.applyConfig(e.config);
  }

  // ================================================================ capture / terminal
  async toggleCapture(slot: Slot): Promise<void> {
    if (this.run || this.detecting || this.connecting) return;
    try {
      if (this.capture === slot) { await api.toggleCapture(slot); return; }
      if (this.capture !== null) await api.toggleCapture(this.capture);
      if (!this.connected) {
        if (!this.portSel.trim()) await this.refreshPorts();
        if (!(await this.connect())) return;
      }
      await api.toggleCapture(slot);
    } catch (e) { this.fail("Recording", e); }
  }

  private onCapture(e: CaptureEvent): void {
    const was = this.capture;
    this.capture = e.capture;
    this.recordingCount = e.recording_count;
    this.recorded = e.recorded;
    if (was !== null && e.capture === null) {
      if (e.recorded && e.recorded.count > 0) {
        this.recordingSeq++;
        if (!this.dirty) this.loadKey(RECORDED_KEY);
        this.setPill(`Recorded ${e.recorded.count} cmd(s) — ready to replay or save`, "info");
      }
      void this.refreshDiff();
    }
  }

  async send(slot: Slot, command: string): Promise<boolean> {
    if (!this.cliEnabled(slot)) return false;
    try { await api.sendCommand(slot, command.replace(/[\r\n]+$/, "")); return true; }
    catch (e) {
      // A write failure is already reported in the status bar by the backend.
      const m = errText(e);
      if (!m.startsWith("Write failed (") && !m.startsWith("Write timed out")) this.fail("Send failed", e);
      return false;
    }
  }

  private onLog(e: LogEvent): void {
    const buf = this.logs[e.slot];
    if (e.replace !== undefined) {
      buf.reset(e.replace);
      this.diffFresh = false;
    }
    if (e.append) {
      buf.append(e.append);
      if (this.capture === null && this.run === null) {
        this.diffFresh = false;
        this.scheduleTerminalDiff();
      }
    }
  }

  private scheduleTerminalDiff(): void {
    if (!this.bothLogs) return;
    if (this.termTimer) clearTimeout(this.termTimer);
    this.termTimer = setTimeout(() => {
      this.termTimer = null;
      if (this.capture === null && this.run === null) void this.refreshDiff("terminal");
    }, 300);
  }

  async loadLog(slot: Slot): Promise<void> {
    try {
      const file = await api.openTextFile("Load Board Log", [
        { name: "Log / Text files", extensions: ["log", "txt"] }, { name: "All files", extensions: ["*"] },
      ]);
      if (!file) return;
      await this.setLogText(slot, file.text);
    } catch (e) { await this.alert(`Could not read file:\n${errText(e)}`, "Load Failed", "error"); }
  }

  async setLogText(slot: Slot, text: string): Promise<void> {
    try {
      if (this.capture === slot) await api.toggleCapture(slot);
      await api.setLog(slot, text);
      await this.refreshDiff();
    } catch (e) { this.fail("Updating log", e); }
  }

  async saveLog(slot: Slot): Promise<void> {
    try {
      await api.saveTextFile(
        "Save Board Log", slot === "good" ? "known_good_board.log" : "test_board.log",
        [{ name: "Log files", extensions: ["log"] }, { name: "Text files", extensions: ["txt"] }, { name: "All files", extensions: ["*"] }],
        this.logs[slot].raw,
      );
    } catch (e) { await this.alert(`Could not write file:\n${errText(e)}`, "Save Failed", "error"); }
  }

  async pasteLog(slot: Slot): Promise<string | null> {
    try {
      const text = await api.readClipboard();
      if (!text) return null;
      await this.setLogText(slot, text);
      return null;
    } catch { return "denied"; }
  }

  // ================================================================ diff
  async refreshDiff(reason: "terminal" | "other" = "other"): Promise<void> {
    if (!inTauri) return;
    const seq = ++this.diffSeq;
    // A run refreshes the diff when it completes; diffing now would only stall the serial polling.
    if (this.run) return;
    if (!this.bothLogs) {
      this.diff = null;
      this.diffFresh = false;
      this.hunkPos = -1;
      return;
    }
    try {
      const opts = {
        ...($state.snapshot(this.diffOptions) as DiffOptions),
        context_lines: sanitizeContextLines(this.diffOptions.context_lines),
      };
      const d = await api.diff(opts);
      if (seq !== this.diffSeq) return;
      this.diff = d;
      this.hunkPos = d.hunk_indices.length ? 0 : -1;
      this.diffReason = reason;
      this.diffFresh = true;
      this.diffEpoch++;
      if (this.lastResult && !this.run) {
        // The result may be cleared or replaced (step edit, workflow switch) while this is in flight.
        const target = this.lastResult;
        const r = await api.reevaluate(opts);
        if (seq === this.diffSeq && r && !this.run && this.lastResult === target) {
          this.lastResult = r;
          this.applyResult(r, false);
        }
      }
    } catch (e) { this.fail("Diff", e); }
  }

  resetDiffFilters(): void {
    this.diffOptions = { ...DEFAULT_DIFF_OPTIONS };
    void this.refreshDiff();
  }

  jumpHunk(delta: number): void {
    const n = this.hunkCount;
    if (!n || !this.diff) return;
    this.hunkPos = (((this.hunkPos < 0 ? 0 : this.hunkPos) + delta) % n + n) % n;
    this.scrollReq = { row: this.diff.hunk_indices[this.hunkPos], nonce: this.scrollReq.nonce + 1 };
  }

  async exportDiff(): Promise<void> {
    // Like the diff, the export waits for the run to finish (DiffBar disables it while busy).
    if (this.busy) return;
    if (this.logs.good.count === 0 && this.logs.test.count === 0) {
      await this.alert("Capture or load board logs first.", "Nothing to Export", "info");
      return;
    }
    try {
      const opts = {
        ...($state.snapshot(this.diffOptions) as DiffOptions),
        context_lines: sanitizeContextLines(this.diffOptions.context_lines),
      };
      const text = await api.diffReport(opts);
      const path = await api.saveTextFile(
        "Export Diff Report", "board_diff.diff",
        [{ name: "Diff files", extensions: ["diff", "patch"] }, { name: "Text files", extensions: ["txt"] }, { name: "All files", extensions: ["*"] }],
        text,
      );
      if (path) this.setStatus(`Exported diff to ${path}`, "ok");
    } catch (e) { await this.alert(`Could not write diff file:\n${errText(e)}`, "Export Failed", "error"); }
  }

  // ================================================================ workflow editing
  setPill(text: string, tone: PillTone): void { this.wfStatus = { text, tone }; }

  /** Single entry point for changing the editing steps (keeps the display info in sync). */
  setSteps(steps: WorkflowStep[]): void {
    this.editSteps = steps;
    const seq = ++this.stepsSeq;
    if (!inTauri) return;
    if (steps.length === 0) { this.stepsInfo = null; return; }
    api.describeSteps(steps).then((d) => { if (seq === this.stepsSeq) this.stepsInfo = d; })
      .catch((e) => this.fail("Describing steps", e));
  }

  private clearResult(): void {
    this.lastResult = null;
    this.selectedStep = null;
  }

  /** Ask before discarding unsaved edits; true when it is fine to replace them. */
  private async discardOk(): Promise<boolean> {
    if (!this.dirty) return true;
    const name = this.wfName.trim() || "this workflow";
    try {
      return await ask(`Discard unsaved changes to '${name}'?`, {
        title: "Unsaved Changes", kind: "warning", okLabel: "Discard", cancelLabel: "Keep Editing",
      });
    } catch { return false; }
  }

  /** True when workflow-editing controls are available (Edit mode). */
  get editMode(): boolean { return this.mode === "edit"; }

  /**
   * Switch between Compare and Edit. Leaving Edit with unsaved changes asks first (Discard / Keep Editing);
   * a never-saved draft goes through closePanel's guard. While a run is active the switch is allowed
   * (UI only) but pending edits are kept rather than reloaded under the run. False when the user stayed.
   */
  async setMode(m: "compare" | "edit"): Promise<boolean> {
    if (m === this.mode) return true;
    if (m === "edit") {
      this.mode = "edit";
      if (this.selectedKey !== null || this.draft) this.panelOpen = true;
      return true;
    }
    if (!this.busy) {
      if (this.draft) {
        if (!(await this.closePanel())) return false;
      } else if (this.dirty) {
        if (!(await this.discardOk())) return false;
        this.loadKey(this.selectedKey);
      }
    }
    this.mode = "compare";
    return true;
  }

  /** User-initiated switch of the selected workflow; false when the user kept their edits. */
  async switchKey(key: string | null): Promise<boolean> {
    if (!(await this.discardOk())) return false;
    this.loadKey(key);
    return true;
  }

  loadKey(key: string | null): void {
    this.dirty = false;
    this.draft = false;
    this.transientBaseline = null;
    this.selectedKey = key;
    this.clearResult();
    if (key === RECORDED_KEY && this.recorded) {
      this.editorRecordingSeq = this.recordingSeq;
      this.editingId = null;
      this.wfName = "Recorded Workflow";
      this.wfDesc = "";
      this.wfLineEnding = this.recorded.line_ending;
      this.setSteps(this.recorded.steps.map((st) => ({ ...st })));
      this.scriptText = "";
      this.setPill(`Recorded (${this.recorded.count} steps)`, "info");
      return;
    }
    const wf = key ? this.workflows.find((w) => w.id === key) : undefined;
    if (wf) {
      this.editingId = wf.id;
      this.wfName = wf.name;
      this.wfDesc = wf.description;
      this.wfLineEnding = wf.line_ending;
      this.setSteps(wf.steps.map((s) => ({ ...s })));
      this.scriptText = wf.script_text ?? "";
      this.setPill(
        hasBaseline(wf) ? `Baseline ready (${wf.steps.length} steps)` : `No baseline (${wf.steps.length} steps)`,
        hasBaseline(wf) ? "neutral" : "warn",
      );
    } else {
      this.selectedKey = null;
      this.editingId = null;
      this.wfName = "";
      this.wfDesc = "";
      this.wfLineEnding = this.lineEnding;
      this.setSteps([]);
      this.scriptText = "";
      this.setPill("No workflow selected", "neutral");
    }
  }

  async newWorkflow(): Promise<void> {
    if (this.run || this.starting) return;
    if (!(await this.discardOk())) return;
    if (!this.draft) this.prevKey = this.selectedKey;
    this.draft = true;
    this.dirty = false;
    this.transientBaseline = null;
    this.editingId = null;
    this.selectedKey = null;
    this.wfName = "New Custom Workflow";
    this.wfDesc = "";
    this.wfLineEnding = this.lineEnding;
    this.setSteps([]);
    this.scriptText = "";
    this.clearResult();
    this.setPill("Editing new workflow", "neutral");
    this.panelOpen = true;
    this.nameFocusReq++;
  }

  /** Close the editor panel; a never-saved draft is discarded (after confirming) and the previous selection restored. */
  async closePanel(): Promise<boolean> {
    // While a run starts or runs the editor keeps its workflow (the run's result belongs to it).
    if (this.busy) { this.panelOpen = false; return true; }
    if (this.closing) return false;
    this.closing = true;
    try {
      if (this.draft) {
        if (!(await this.discardOk())) return false;
        const k = this.prevKey;
        const ok = (k === RECORDED_KEY && (this.recorded?.count ?? 0) > 0) ||
          (k !== null && k !== RECORDED_KEY && this.workflows.some((w) => w.id === k));
        this.loadKey(ok ? k : null);
        this.prevKey = null;
      }
      this.panelOpen = false;
      return true;
    } finally { this.closing = false; }
  }

  private async workflowFromEditor(id: string, name: string, createdAt: string, description: string): Promise<Workflow> {
    const steps = this.editSteps.map((s) => ({ ...s }));
    let script = this.scriptText;
    if (script && !(await api.scriptMatches(script, steps))) script = "";
    // The stored full log of a baseline run also holds output between steps (@sleep, every
    // @repeat pass), so keep it while the steps are unchanged; after edits only the join fits.
    // An unsaved workflow keeps the full log of its last baseline run in the editor.
    const ex = this.existing();
    const base = ex ? { steps: ex.steps, log: ex.known_good_log, eol: ex.line_ending } : this.transientBaseline;
    const keptLog = base && base.log !== "" && base.eol === this.wfLineEnding &&
      sameSteps(base.steps, steps) ? base.log : null;
    return {
      id, name, description,
      line_ending: this.wfLineEnding,
      known_good_log: keptLog ?? steps.map((s) => s.expected_output).join(""),
      baseline_captured: steps.some((s) => s.expected_output !== "" || (isCommand(s) && s.has_baseline === true)),
      created_at: createdAt,
      updated_at: createdAt,
      steps,
      script_text: script,
    };
  }

  private existing(): Workflow | undefined {
    return this.editingId ? this.workflows.find((w) => w.id === this.editingId) : undefined;
  }

  /** The workflow as currently edited (saved id when it has one, else "transient"). */
  async buildForRun(): Promise<Workflow | null> {
    if (this.editSteps.length === 0) return null;
    const name = this.wfName.trim() || "Custom Workflow";
    const ex = this.existing();
    if (ex) return this.workflowFromEditor(ex.id, name, ex.created_at, this.wfDesc.trim());
    return this.workflowFromEditor("transient", name, nowIso(), this.wfDesc.trim());
  }

  async saveCurrent(): Promise<Workflow | null> {
    // The baseline run of a saved workflow stores its run-start copy when it completes.
    if (this.run || this.starting) return null;
    const name = this.wfName.trim();
    if (!name) { await this.alert("Please enter a workflow name.", "Missing Name"); return null; }
    if (this.editSteps.length === 0) {
      await this.alert("Add at least one command step before saving.", "Empty Workflow");
      return null;
    }
    try {
      const d = await api.describeSteps(this.editSteps);
      if (d.compile_error) {
        const ok = await this.confirm(
          `${d.compile_error.message}\n\nThe workflow cannot run until this is fixed. Save anyway?`,
          "Script Has Errors",
        );
        if (!ok) return null;
      }
      const ex = this.existing();
      let id: string, created: string;
      if (ex) { id = ex.id; created = ex.created_at; } else { id = await api.newWorkflowId(); created = nowIso(); }
      const wf = await this.workflowFromEditor(id, name, created, this.wfDesc.trim());
      this.workflows = await api.saveWorkflow(wf);
      const stored = this.workflows.find((w) => w.id === wf.id) ?? wf;
      this.loadKey(stored.id);
      this.setStatus(`Saved workflow '${wf.name}'`, "ok");
      return stored;
    } catch (e) { this.fail("Saving workflow", e); return null; }
  }

  async deleteCurrent(): Promise<void> {
    const ex = this.existing();
    if (!ex) return;
    if (!(await this.confirm(`Delete workflow '${ex.name}'?`, "Delete Workflow"))) return;
    try {
      this.workflows = await api.deleteWorkflow(ex.id);
      this.loadKey(null);
      this.panelOpen = false;
      this.setStatus(`Deleted workflow '${ex.name}'`, "ok");
    } catch (e) { this.fail("Deleting workflow", e); }
  }

  /** Refresh the list; a corrupt workflows.json (backed up by the core) is reported once. */
  async reloadWorkflows(): Promise<void> {
    const { workflows, warning } = await api.listWorkflows();
    this.workflows = workflows;
    if (warning) void this.alert(warning, "Workflows Reset", "warning");
  }

  async importWorkflow(): Promise<void> {
    if (this.run || this.starting) return;
    if (!(await this.discardOk())) return;
    try {
      const wf = await api.importWorkflow();
      if (!wf) return;
      // An export of an unsaved workflow (older versions wrote "transient"): a baseline run of any
      // draft would otherwise overwrite the imported workflow.
      if (!wf.id || wf.id === "transient") {
        wf.id = await api.newWorkflowId();
        wf.created_at = nowIso();
      }
      // Exports keep their id: saving would silently replace that workflow and its baseline.
      const clash = this.workflows.find((w) => w.id === wf.id);
      if (clash) {
        const stamp = (t: string) => t ? t.slice(0, 19).replace("T", " ") : "unknown";
        // Replace is the OK button, so closing the dialog (or a dialog failure) imports a copy.
        const replace = await ask(
          `'${clash.name}' (last saved ${stamp(clash.updated_at)}) has the same id as the imported ` +
            `'${wf.name}' (saved ${stamp(wf.updated_at)}).\n\n` +
            `Replace '${clash.name}', including its steps and Known-Good baseline, or import the file as a copy?`,
          { title: "Workflow Already Exists", kind: "warning", okLabel: `Replace '${clash.name}'`, cancelLabel: "Import as a copy" },
        ).catch(() => false);
        if (!replace) {
          wf.id = await api.newWorkflowId();
          wf.created_at = nowIso();
          if (this.workflows.some((w) => w.name === wf.name)) wf.name = `${wf.name} (imported)`;
        }
      }
      this.workflows = await api.saveWorkflow(wf);
      this.loadKey(wf.id);
      this.panelOpen = true;
    } catch (e) { await this.alert(`Could not import workflow:\n${errText(e)}`, "Import Failed", "error"); }
  }

  async exportWorkflow(): Promise<void> {
    const wf = await this.buildForRun().catch(() => null);
    if (!wf) { await this.alert("Create or select a workflow first.", "Nothing to Export", "info"); return; }
    try {
      // "transient" must not leave the app (see importWorkflow); the stamp tells copies apart on import.
      const ex = this.existing();
      if (!ex) wf.id = await api.newWorkflowId();
      wf.updated_at = ex && !this.dirty ? ex.updated_at : nowIso();
      const stem = wf.name.replace(/[^\w.\- ]+/g, "_").trim().replace(/\s+/g, "_") || "workflow";
      await api.exportWorkflow(wf, `${stem}.json`);
    } catch (e) { await this.alert(`Could not export workflow:\n${errText(e)}`, "Export Failed", "error"); }
  }

  async saveRecorded(name: string): Promise<void> {
    if (!this.recorded || this.recorded.count === 0) {
      await this.alert("Record a session while sending CLI commands first.", "No Recorded Commands", "info");
      return;
    }
    if (!name.trim()) return;
    if (this.selectedKey === RECORDED_KEY && this.transientBaseline && this.editorRecordingSeq === this.recordingSeq) {
      // The editor holds a baseline captured by "Run on Good" on the current recorded session: save
      // that (steps and full log), not the backend's recording, which has the recording's outputs.
      // After a newer recording the editor shows an older one, so that falls through to saving the new one.
      const prevName = this.wfName;
      this.wfName = name.trim();
      const wf = await this.saveCurrent();
      if (!wf) { this.wfName = prevName; return; }
      this.panelOpen = true;
      this.setStatus(`Saved workflow '${wf.name}' (${wf.steps.length} cmds)`, "ok");
      return;
    }
    if (!(await this.discardOk())) return;
    try {
      const wf = await api.saveRecorded(name.trim());
      await this.reloadWorkflows();
      this.loadKey(wf.id);
      this.panelOpen = true;
      this.setStatus(`Saved workflow '${wf.name}' (${wf.steps.length} cmds)`, "ok");
    } catch (e) { this.fail("Saving recorded workflow", e); }
  }

  // ---- step editing
  async parseEntry(line: string, waitText: string, note: string): Promise<WorkflowStep | null> {
    const cmd = line.replace(/[\r\n]+$/, "");
    if (!cmd) return null;
    let wait = DEFAULT_WAIT_MS;
    const w = waitText.trim();
    if (w !== "") {
      const n = Number(w);
      if (Number.isInteger(n) && n >= 0) wait = n;
      else { await this.alert("Wait (ms) must be a non-negative integer.", "Invalid Wait Time"); return null; }
    }
    try {
      const step = { ...(await api.parseStepLine(cmd, wait)) };
      if (isCommand(step)) step.wait_ms = wait;
      step.note = note.trim();
      if (isCommand(step)) step.has_baseline = false; else delete step.has_baseline;
      return step;
    } catch (e) {
      await this.alert(errText(e), "Invalid Step");
      return null;
    }
  }

  async addStep(line: string, wait: string, note: string): Promise<boolean> {
    const step = await this.parseEntry(line, wait, note);
    if (!step) return false;
    this.setSteps([...this.editSteps, step]);
    this.dirty = true;
    this.lastResult = null;
    this.selectedStep = this.editSteps.length - 1;
    return true;
  }

  async updateStep(line: string, wait: string, note: string): Promise<boolean> {
    const idx = this.selectedStep;
    if (idx === null || idx >= this.editSteps.length) return false;
    const nw = await this.parseEntry(line, wait, note);
    if (!nw) return false;
    const old = this.editSteps[idx];
    let updated: WorkflowStep;
    if (isCommand(nw) && isCommand(old)) {
      const same = old.command === nw.command;
      updated = {
        ...old, command: nw.command, wait_ms: nw.wait_ms, note: nw.note,
        // A changed command drops the old step's own line ending (an @ctrl key has "").
        line_ending: nw.line_ending != null ? nw.line_ending : same ? old.line_ending : null,
        expected_output: same ? old.expected_output : "",
        has_baseline: same ? old.has_baseline : false,
      };
    } else updated = nw;
    const next = [...this.editSteps];
    next[idx] = updated;
    this.setSteps(next);
    this.dirty = true;
    this.lastResult = null;
    return true;
  }

  removeStep(): void {
    const idx = this.selectedStep;
    if (idx === null || idx >= this.editSteps.length) return;
    this.setSteps(this.editSteps.filter((_, i) => i !== idx));
    this.dirty = true;
    this.lastResult = null;
    this.selectedStep = null;
  }

  moveStep(delta: number): void {
    const idx = this.selectedStep;
    if (idx === null) return;
    const t = idx + delta;
    if (t < 0 || t >= this.editSteps.length) return;
    const next = [...this.editSteps];
    [next[idx], next[t]] = [next[t], next[idx]];
    this.setSteps(next);
    this.dirty = true;
    this.lastResult = null;
    this.selectedStep = t;
  }

  /**
   * Change the workflow's line ending. Command steps that pinned the old one (recorded steps), or that
   * carry "" without being an @ctrl key, drop their own value (null) so the new one really applies.
   * @ctrl keys keep their "" (sent with no line ending); other pinned values stay.
   */
  setWorkflowLineEnding(eol: string): void {
    const prev = this.wfLineEnding;
    if (eol === prev) return;
    this.wfLineEnding = eol;
    const follows = (s: WorkflowStep) =>
      isCommand(s) && !isCtrlStep(s) && (s.line_ending === prev || s.line_ending === "");
    if (this.editSteps.some(follows)) {
      this.setSteps(this.editSteps.map((s) => (follows(s) ? { ...s, line_ending: null } : s)));
    }
    this.dirty = true;
    this.lastResult = null;
  }

  // ---- script editor
  async openScriptEditor(): Promise<void> {
    try {
      let script = "";
      if (this.scriptText && (await api.scriptMatches(this.scriptText, this.editSteps))) script = this.scriptText;
      else script = await api.formatScript(this.editSteps, DEFAULT_WAIT_MS);
      this.editorScript = script;
      const idx = this.selectedStep;
      const actual = idx !== null ? this.lastResult?.steps.find((r) => r.step_index === idx)?.actual_output : "";
      this.editorSample =
        actual || (idx !== null ? this.editSteps[idx]?.expected_output : "") ||
        this.editSteps.find((x) => x.expected_output)?.expected_output || "";
      const ex = this.existing();
      this.editorWorkflow = await this.workflowFromEditor(
        ex?.id ?? this.editingId ?? "transient",
        this.wfName.trim() || "Untitled Workflow",
        ex?.created_at ?? nowIso(),
        this.wfDesc.trim(),
      );
      this.editorOpen = true;
    } catch (e) { this.fail("Script Editor", e); }
  }

  /** Resolves true when the script was applied (the editor may close), false when refused or failed. */
  async applyScript(text: string, steps: WorkflowStep[]): Promise<boolean> {
    if (this.run) {
      await this.alert("A workflow is running. Stop it or wait for it to finish, then click Apply Script again.", "Run in Progress");
      return false;
    }
    try {
      const carried = await api.carryOver(this.editSteps, steps);
      this.setSteps(carried);
      this.dirty = true;
      this.scriptText = text;
      this.clearResult();
      this.setStatus("Script applied — click Save to keep it", "ok");
      return true;
    } catch (e) { this.fail("Applying script", e); return false; }
  }

  // ================================================================ running
  async runSelected(mode: RunMode): Promise<void> {
    if (!this.connected || this.run || this.starting || this.capture !== null) return;
    this.starting = true;
    let launched = false;
    try {
      const owner = { key: this.selectedKey, editingId: this.editingId, draft: this.draft, name: "", eol: "" };
      const wf = await this.buildForRun();
      if (!wf || wf.steps.length === 0) {
        await this.alert("Select or build a workflow with at least one command.", "No Commands", "info");
        return;
      }
      const d = await api.describeSteps(wf.steps);
      if (d.compile_error) {
        await this.alert(
          `This workflow's script has a problem:\n\n${d.compile_error.message}\n\n` +
            "Click ✎ Edit → Script Editor… to fix it (✓ Check Script shows the exact line).",
          "Script Error", "error",
        );
        return;
      }
      if (mode === "test" && !hasBaseline(wf)) {
        const ok = await this.confirm(
          "This workflow has no Known-Good baseline output yet, so outputs cannot be compared.\n" +
            "Run anyway? Only timeouts and @expect / @fail checks can fail a step.",
          "No Known-Good Baseline",
        );
        if (!ok) return;
      }
      this.clearResult();
      this.runMessage = "";
      this.lastTrace = [];
      this.setPill(`Running (${mode === "baseline" ? "Good" : "Test"})…`, "info");
      this.runOwner = { ...owner, name: wf.name, eol: wf.line_ending };
      this.runClosed = false;
      await api.runWorkflow(wf, mode, $state.snapshot(this.diffOptions) as DiffOptions);
      launched = true;
    } catch (e) {
      this.runOwner = null;
      await this.alert(errText(e), "Cannot Run", "error");
    } finally {
      // Once launched, the Run / RunComplete events clear it (they may arrive after this resolves).
      if (!launched || this.run) this.starting = false;
    }
  }

  async stopRun(): Promise<void> {
    try { await api.stopRun(); } catch (e) { this.fail("Stop", e); }
  }

  private onRun(e: RunEvent): void {
    // A "running" state that arrives after the run's completion is stale: applying it would leave
    // the UI stuck in Running with Stop doing nothing.
    if (e.run && this.runClosed) return;
    this.run = e.run;
    this.starting = false;
    if (e.messages.length) this.runMessage = e.messages[e.messages.length - 1];
    if (!e.run) this.runMessage = "";
  }

  private async onRunComplete(r: RunComplete): Promise<void> {
    this.runClosed = true;
    this.run = null;
    this.starting = false;
    this.runMessage = "";
    const owner = this.runOwner;
    this.runOwner = null;
    // Unknown owner (the page was reloaded mid-run): apply to the editor as before.
    const mine = owner === null ||
      (owner.key === this.selectedKey && owner.editingId === this.editingId && owner.draft === this.draft);
    this.lastTrace = r.trace;
    this.lastTraceName = r.result?.workflow_name ?? owner?.name ?? this.wfName;
    // The backend already stored the new baseline: keep the list in step even if it is not shown.
    const sw = r.saved_workflow;
    if (sw) {
      this.workflows = this.workflows.some((w) => w.id === sw.id)
        ? this.workflows.map((w) => (w.id === sw.id ? sw : w))
        : [...this.workflows, sw];
    }
    if (!mine) {
      const what = r.mode === "baseline" ? (r.aborted ? "Baseline aborted" : "Baseline captured") : "Test run finished";
      // The pill, not the status bar: the backend's idle status follows this event and would replace it.
      this.setPill(`${what} for '${owner?.name}' (not shown: the editor has another workflow open)`, "warn");
      await this.refreshDiff();
      return;
    }
    if (r.mode === "baseline") {
      if (!r.aborted && r.captured_steps) {
        this.logs.good.reset(r.captured_full_log);
        if (sw) {
          this.loadKey(sw.id);
        } else {
          // A transient workflow (draft or recorded session): the baseline exists only in the editor.
          this.setSteps(r.captured_steps);
          this.dirty = true;
          this.transientBaseline = {
            steps: r.captured_steps.map((s) => ({ ...s })),
            log: r.captured_full_log,
            eol: owner?.eol ?? this.wfLineEnding,
          };
        }
        this.setPill(
          r.check_failures
            ? `Baseline captured (${r.ran_commands} cmds) — ${r.check_failures} check(s) failed, see Run Trace`
            : `Baseline captured (${r.ran_commands} cmds)`,
          r.check_failures ? "warn" : "ok",
        );
      } else {
        this.setPill("Baseline aborted", "fail");
      }
    } else if (r.result) {
      this.lastResult = r.result;
      this.applyResult(r.result, true);
      this.panelOpen = true;
    }
    // Diffs are skipped while a run is active; refresh once now that it is over.
    await this.refreshDiff();
  }

  applyResult(res: TestResultView, autoSelect: boolean): void {
    const p = `(${res.passed_steps}/${res.total_steps})`;
    if (res.passed) this.setPill(`✓ PASS ${p}`, "ok");
    else if (res.aborted) this.setPill(`✗ ABORTED ${p}`, "fail");
    else this.setPill(`✗ FAIL ${p}`, "fail");
    if (autoSelect && res.steps.length) {
      const bad = res.steps.find((s) => !s.passed);
      this.selectedStep = bad ? bad.step_index : 0;
    }
  }

  async exportReport(): Promise<void> {
    if (!this.lastResult) { await this.alert("Run a workflow test first.", "No Test Result", "info"); return; }
    try {
      const stem = this.lastResult.workflow_name.replace(/[^\w.\- ]+/g, "_").trim().replace(/\s+/g, "_") || "test";
      const text = await api.reportText();
      if (text === null) { await this.alert("Run a workflow test first.", "No Test Result", "info"); return; }
      await api.saveTextFile(
        "Export Unit Test Report", `${stem}_report.txt`,
        [{ name: "Text files", extensions: ["txt"] }, { name: "All files", extensions: ["*"] }],
        text,
      );
    } catch (e) { await this.alert(`Could not write report:\n${errText(e)}`, "Export Failed", "error"); }
  }

  async showTrace(): Promise<void> {
    if (!this.lastTrace.length) {
      await this.alert("Run a workflow first; its step-by-step trace will appear here.", "No Run Yet", "info");
      return;
    }
    this.traceOpen = true;
  }

  async openGuide(): Promise<void> {
    try { await api.openGuide(); this.setStatus("Opened the Scripting Guide in your browser", "ok"); }
    catch (e) {
      await this.alert(
        `${errText(e)}\n\nThe Scripting Guide (docs/scripting-guide.html) may be missing from this installation. ` +
          "The Quick Reference tab in the Script Editor covers every directive.",
        "Guide Not Found",
      );
    }
  }
}

export const app = new AppState();
