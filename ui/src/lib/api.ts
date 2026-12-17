/**
 * THE CONTRACT between the Svelte UI and the Rust backend (src-tauri).
 *
 * Every backend command and event is declared here, with its exact payload.
 * Rust command names are snake_case; Tauri 2 maps the camelCase argument keys used
 * below to snake_case Rust parameters (e.g. `defaultWait` -> `default_wait`).
 * Commands reject with a plain string message on failure.
 *
 * Ownership:
 *  - Backend (Rust `Session`, crates/comboard-core/src/session.rs) owns the serial port,
 *    both logs, capture/recording, the terminal slot, the runner, the last run's
 *    record/result, the recorded session, workflow storage and the updater.
 *  - Frontend owns workflow *editing* (selected workflow, its steps/script/name/
 *    description), diff options, line ending / local echo choice, and all layout.
 *
 * Data shapes mirror comboard-core's serde output:
 *  - WorkflowStep / Workflow use the exact on-disk JSON of workflows.json
 *    (optional step keys are omitted when they hold their default).
 */
import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

// ---------------------------------------------------------------- shared types

export type Slot = "good" | "test";
export type RunMode = "baseline" | "test";

export interface SerialConfig {
  port: string;
  baudrate: number; // default 115200
  bytesize: number; // 5 | 6 | 7 | 8
  parity: "None" | "Even" | "Odd" | "Mark" | "Space";
  stopbits: "1" | "1.5" | "2";
  rtscts: boolean;
  xonxoff: boolean;
  /** DTR / RTS level after opening; asserted (true) when absent. */
  dtr?: boolean;
  rts?: boolean;
}

export interface PortInfo {
  device: string; // "COM3"
  label: string; // "COM3 — Silicon Labs CP210x"
}

export const AUTO_BAUD = "Auto";
export const COMMON_BAUDRATES = [9600, 19200, 38400, 57600, 115200, 230400, 460800, 921600];

export type AutoBaudOutcome =
  | { status: "found"; baudrate: number; tried: number[] }
  | { status: "not_found"; tried: number[] }
  | { status: "cancelled"; tried: number[] };
export const LINE_ENDINGS: { label: string; value: string }[] = [
  { label: "CRLF (\\r\\n)", value: "\r\n" },
  { label: "LF (\\n)", value: "\n" },
  { label: "CR (\\r)", value: "\r" },
  { label: "None", value: "" },
];

export interface DiffOptions {
  strip_ansi: boolean; // default true
  ignore_whitespace: boolean;
  ignore_timestamps: boolean;
  ignore_blank_lines: boolean;
  ignore_case: boolean;
  diffs_only: boolean;
  context_lines: number; // default 2
}

export const DEFAULT_DIFF_OPTIONS: DiffOptions = {
  strip_ansi: true,
  ignore_whitespace: false,
  ignore_timestamps: false,
  ignore_blank_lines: false,
  ignore_case: false,
  diffs_only: false,
  context_lines: 2,
};

export type StepKind =
  | "command" | "if" | "elif" | "else" | "end" | "repeat" | "break" | "sleep" | "log" | "fail" | "stop";

/** One script step, exactly as stored in workflows.json. */
export interface WorkflowStep {
  command: string;
  wait_ms: number;
  expected_output: string;
  line_ending: string | null; // null = use the workflow's line ending
  note: string;
  kind?: StepKind; // omitted = "command"
  arg?: string; // control steps: condition / count / ms / message
  until?: string; // condition source
  idle_ms?: number;
  timeout_ms?: number; // 0/omitted = 10000 default (only with until/idle)
  on_timeout?: "fail" | "continue" | "stop";
  expects?: string[];
  compare?: boolean; // omitted = true
  has_baseline?: boolean; // omitted = unknown (inferred from the workflow)
}

export interface Workflow {
  id: string;
  name: string;
  description: string;
  line_ending: string;
  known_good_log: string;
  baseline_captured: boolean;
  created_at: string;
  updated_at: string;
  steps: WorkflowStep[];
  script_text?: string;
}

export interface Segment {
  text: string;
  hl: boolean; // changed characters
}

export type RowKind = "equal" | "replace" | "delete" | "insert" | "separator";

export interface DiffRowView {
  kind: RowKind;
  good_lineno: number | null;
  test_lineno: number | null;
  good: Segment[]; // separator rows carry "···"
  test: Segment[];
}

export interface DiffStats {
  equal_lines: number;
  changed_lines: number;
  missing_lines: number;
  extra_lines: number;
  hunk_count: number;
  is_identical: boolean;
  has_both: boolean;
}

export interface DiffView {
  rows: DiffRowView[];
  hunk_indices: number[]; // row index where each hunk starts
  stats: DiffStats;
}

/** How a step is shown in tables (from step_display_text / describe_wait / step_depths). */
export interface StepView {
  display: string; // "version", "@if contains \"v2\"", "@send \"@x\""
  wait: string; // short: "500", "until ≤5s", "sleep 1s", ""
  wait_long: string; // "fixed wait 500 ms", "until \"> \", timeout 5000 ms"
  smart: boolean;
  depth: number; // block indentation level
}

export interface ScriptErrorInfo {
  message: string; // already prefixed "Line N: " when the line is known
  line: number | null; // 1-based script line
  step_index: number | null;
}

export interface StepsDescription {
  views: StepView[];
  summary: string; // "3 commands, 1 smart wait, 1 @if block"
  compile_error: ScriptErrorInfo | null; // block structure / condition problems
}

export type ParseResult =
  | ({ ok: true; steps: WorkflowStep[] } & StepsDescription)
  | { ok: false; error: ScriptErrorInfo };

export type ConditionCheck =
  | { ok: true; result: boolean; lines: string[] } // one explanation line per term (+ combined line)
  | { ok: false; error: string };

export interface StepResultView {
  step_index: number;
  command: string; // command text, or the @directive for control steps
  expected_output: string;
  actual_output: string;
  passed: boolean;
  duration_ms: number;
  error: string | null;
  skipped: boolean;
  kind: StepKind;
  compared: boolean;
  counted: boolean;
  stats: DiffStats;
}

export interface TestResultView {
  workflow_name: string;
  passed: boolean;
  aborted: boolean;
  abort_reason: string;
  passed_steps: number;
  failed_steps: number;
  total_steps: number;
  skipped_steps: number;
  steps: StepResultView[];
  trace: string[];
}

export type StatusTone = "idle" | "ok" | "busy" | "recording" | "warn" | "error";

export interface StatusInfo {
  text: string; // e.g. "Connected to COM3 @ 115200", "Recording Known-Good Board on COM3…"
  tone: StatusTone;
}

export interface RunState {
  mode: RunMode;
  workflow_id: string;
  step_index: number; // current step (-1 before the first)
  total: number; // number of steps
  detail: string; // e.g. 'waiting for "DONE" · 3s / 60s'
}

export interface RecordedInfo {
  count: number;
  commands: string[];
  /** The recorded steps (real waits, expected outputs, has_baseline true) — replayable as-is. */
  steps: WorkflowStep[];
  /** RecordedSession.line_ending (the line ending active when recording started). */
  line_ending: string;
}

/** A native file-dialog type entry. */
export interface FileFilter {
  name: string;
  extensions: string[];
}

export interface OpenedFile {
  path: string;
  name: string;
  text: string;
}

export interface SessionSnapshot {
  version: string; // "0.2.1"
  demo: boolean; // COMBOARD_DEMO=1: a simulated board is offered as port "DEMO"
  connected: boolean;
  config: SerialConfig | null;
  status: StatusInfo;
  logs: { good: string; test: string };
  capture: Slot | null; // which pane is recording ("● Record" active)
  recording_count: number; // commands recorded so far in the active capture
  recorded: RecordedInfo | null; // last finished recording, ready to save
  run: RunState | null;
  last_result: TestResultView | null;
  last_trace: string[];
  history: { good: string[]; test: string[] }; // sent-command history per pane
}

export interface RunComplete {
  mode: RunMode;
  aborted: boolean;
  /** Test runs: the evaluated result. */
  result: TestResultView | null;
  /** Baseline runs (not aborted): steps with captured expected outputs. */
  captured_steps: WorkflowStep[] | null;
  captured_full_log: string;
  /** Baseline of a *saved* workflow: the updated workflow the backend already stored. */
  saved_workflow: Workflow | null;
  /** Commands actually executed in a baseline run. */
  ran_commands: number;
  check_failures: number;
  trace: string[];
}

export interface DryRunPrompt {
  step_index: number;
  command: string; // display text of the step being "sent"
  wait_description: string; // "until \"> \", timeout 5000 ms"
}

export interface DryRunState {
  prompt: DryRunPrompt | null; // null = finished (or nothing to do)
  finished: boolean;
  messages: string[]; // @log / FAIL messages so far
  trace: string[];
  result: TestResultView | null;
}

export interface ReleaseAsset {
  name: string;
  download_url: string;
  size: number;
  content_type: string;
  digest: string;
}

export interface ReleaseInfo {
  tag_name: string;
  version: string;
  name: string;
  body: string; // markdown release notes
  html_url: string;
  published_at: string;
  prerelease: boolean;
  draft: boolean;
  assets: ReleaseAsset[];
}

export interface UpdateCheckResult {
  current_version: string;
  latest_release: ReleaseInfo | null;
  available_releases: ReleaseInfo[]; // newest first
  update_available: boolean;
  repo_slug: string;
  status_message: string;
}

export interface UpdateSettings {
  repo_slug: string;
  include_prereleases: boolean;
  check_on_startup: boolean;
  auto_install: boolean;
}

/** Free-form UI preferences persisted in settings.json ("ui" section). */
export interface UiSettings {
  theme?: "light" | "dark" | "system";
  serial?: Partial<SerialConfig>;
  auto_baud?: boolean;
  line_ending?: string;
  local_echo?: boolean;
  diff_options?: Partial<DiffOptions>;
  workflow_panel_open?: boolean;
  ui_mode?: "compare" | "edit";
  last_workflow_id?: string;
  hover_help?: boolean;
}

// ---------------------------------------------------------------- session commands

let sessionQueue: Promise<unknown> = Promise.resolve();

/**
 * Invoke a session-changing command after every earlier one has finished. The backend runs commands
 * concurrently, so two calls in flight (a line-ending change and a send, a stop and a run) could reach
 * the session in either order; this keeps the order they were made in. A failed call does not block
 * the ones after it. Only raw invokes go through here, never code that itself awaits a queued call.
 */
function sessionInvoke<T>(cmd: string, args?: Record<string, unknown>): Promise<T> {
  const p = sessionQueue.then(() => invoke<T>(cmd, args));
  sessionQueue = p.then(() => {}, () => {});
  return p;
}

export const api = {
  /** Full state, for startup and resync. */
  getSnapshot: () => invoke<SessionSnapshot>("get_snapshot"),
  listPorts: () => invoke<PortInfo[]>("list_ports"),
  // Not queued: connect and auto-detect run off the session lock so a slow driver never
  // stalls cancel or other commands; backend BusyGuard prevents concurrent runs.
  connect: (config: SerialConfig) => invoke<void>("connect", { config }),
  cancelConnect: () => invoke<void>("cancel_connect"),
  autoDetectBaud: (config: SerialConfig) => invoke<AutoBaudOutcome>("auto_detect_baud", { config }),
  cancelAutoBaud: () => invoke<void>("cancel_auto_baud"),
  disconnect: () => sessionInvoke<void>("disconnect"),
  /** Line ending for typed commands and recordings; local echo of "> cmd" lines into the log. */
  configureSession: (lineEnding: string, localEcho: boolean) =>
    sessionInvoke<void>("configure_session", { lineEnding, localEcho }),
  /** Start recording into `slot` (clears that log) or stop if it is already recording. Needs a connection. */
  toggleCapture: (slot: Slot) => sessionInvoke<void>("toggle_capture", { slot }),
  /** Send a typed command from a pane (adds history, local echo, records if capturing). */
  sendCommand: (slot: Slot, command: string) => sessionInvoke<void>("send_command", { slot, command }),
  /** Replace a pane's log (load file / paste / clear). */
  setLog: (slot: Slot, text: string) => sessionInvoke<void>("set_log", { slot, text }),
  /** Side-by-side diff of the two current logs. */
  diff: (options: DiffOptions) => invoke<DiffView>("diff", { options }),
  /** Unified-diff export text ("# Comparison: Known-Good Board vs Test Board ..."). */
  diffReport: (options: DiffOptions) => invoke<string>("diff_report", { options }),

  /**
   * Start a run. The frontend has already confirmed "No Known-Good Baseline" for
   * test runs without one. Rejects with the script error text if it does not compile.
   * mode "baseline" clears the Good log; "test" clears the Test log and, when the
   * workflow has a baseline, sets the Good log to the workflow's known-good output.
   */
  runWorkflow: (workflow: Workflow, mode: RunMode, options: DiffOptions) =>
    sessionInvoke<void>("run_workflow", { workflow, mode, options }),
  stopRun: () => sessionInvoke<void>("stop_run"),
  /** Re-evaluate the last test run with new diff options (null if there is none). */
  reevaluate: (options: DiffOptions) => invoke<TestResultView | null>("reevaluate", { options }),
  /** Expected-vs-actual diff of one step of the last test result. */
  stepDiff: (stepIndex: number, options: DiffOptions) => invoke<DiffView | null>("step_diff", { stepIndex, options }),
  /** Plain-text unit test report of the last test result (null if none). */
  reportText: () => invoke<string | null>("report_text"),
  /** Save the last recording as a new workflow (store upsert); returns it. */
  saveRecorded: (name: string) => invoke<Workflow>("save_recorded", { name }),

  // ------------------------------------------------------------ script helpers (pure)
  parseScript: (text: string, defaultWait: number) => invoke<ParseResult>("parse_script", { text, defaultWait }),
  formatScript: (steps: WorkflowStep[], defaultWait: number) => invoke<string>("format_script", { steps, defaultWait }),
  describeSteps: (steps: WorkflowStep[]) => invoke<StepsDescription>("describe_steps", { steps }),
  scriptMatches: (text: string, steps: WorkflowStep[]) => invoke<boolean>("script_matches", { text, steps }),
  /** Carry Known-Good outputs from old steps onto edited steps with unchanged commands. */
  carryOver: (oldSteps: WorkflowStep[], newSteps: WorkflowStep[]) =>
    invoke<WorkflowStep[]>("carry_over", { oldSteps, newSteps }),
  /** One line from the "add step" entry: a command or a single @directive line. */
  parseStepLine: (line: string, defaultWait: number) => invoke<WorkflowStep>("parse_step_line", { line, defaultWait }),
  explainCondition: (condition: string, sample: string, timedOut: boolean) =>
    invoke<ConditionCheck>("explain_condition", { condition, sample, timedOut }),
  dryRunStart: (workflow: Workflow) => invoke<DryRunState>("dry_run_start", { workflow }),
  dryRunReply: (text: string) => invoke<DryRunState>("dry_run_reply", { text }),
  dryRunStop: () => invoke<DryRunState>("dry_run_stop"),

  // ------------------------------------------------------------ workflows & files
  /** `warning` is set once when a corrupt workflows.json was backed up and the list reset. */
  listWorkflows: () => invoke<{ workflows: Workflow[]; warning: string | null }>("list_workflows"),
  /** Insert or replace by id (stamps updated_at); returns the full list. */
  saveWorkflow: (workflow: Workflow) => invoke<Workflow[]>("save_workflow", { workflow }),
  deleteWorkflow: (id: string) => invoke<Workflow[]>("delete_workflow", { id }),
  /** Shows the native "Import Workflow" dialog; null when cancelled. */
  importWorkflow: () => invoke<Workflow | null>("import_workflow"),
  /** Shows the native "Export Workflow" dialog; returns the saved path, null when cancelled. */
  exportWorkflow: (workflow: Workflow, defaultName: string) =>
    invoke<string | null>("export_workflow", { workflow, defaultName }),
  newWorkflowId: () => invoke<string>("new_workflow_id"),
  /** Native open dialog + read (max 64 MiB); null when cancelled. */
  openTextFile: (title: string, filters: FileFilter[]) => invoke<OpenedFile | null>("open_text_file", { title, filters }),
  readClipboard: () => invoke<string>("read_clipboard"),
  writeClipboard: (text: string) => invoke<void>("write_clipboard", { text }),
  /** Native save dialog + write; returns the saved path, null when cancelled. */
  saveTextFile: (title: string, defaultName: string, filters: FileFilter[], text: string) =>
    invoke<string | null>("save_text_file", { title, defaultName, filters, text }),
  /** Opens the bundled scripting guide in the default browser. */
  openGuide: () => invoke<void>("open_guide"),
  getUiSettings: () => invoke<UiSettings>("get_ui_settings"),
  saveUiSettings: (ui: UiSettings) => invoke<void>("save_ui_settings", { ui }),

  // ------------------------------------------------------------ updates
  getUpdateSettings: () => invoke<UpdateSettings>("get_update_settings"),
  saveUpdateSettings: (settings: UpdateSettings) => invoke<void>("save_update_settings", { settings }),
  checkUpdates: () => invoke<UpdateCheckResult>("check_updates"),
  /** Asks for a folder, then downloads an asset of the last check (progress via "update://progress"); null when cancelled. */
  downloadRelease: (tagName: string, assetName: string) => invoke<string | null>("download_release", { tagName, assetName }),
  /** Download, verify, extract if zipped, start the self-replace script and exit the app. */
  installRelease: (tagName: string, assetName: string) => invoke<void>("install_release", { tagName, assetName }),
  /** Auto-install the latest verified release when `auto_install` is enabled. */
  autoInstallLatest: () => invoke<boolean>("auto_install_latest"),
  /** True in a packaged release build (the only one that can replace itself). */
  isPackaged: () => invoke<boolean>("is_packaged"),
  cancelDownload: () => invoke<void>("cancel_download"),
  openUrl: (url: string) => invoke<void>("open_url", { url }), // only https://github.com URLs
};

// ---------------------------------------------------------------- events

export interface LogEvent {
  slot: Slot;
  /** Text to append (serial data, local echo) ... */
  append?: string;
  /** ... or the whole new log (cleared / loaded / run start / run end). */
  replace?: string;
}

export interface ConnectionEvent {
  connected: boolean;
  config: SerialConfig | null;
}

export interface CaptureEvent {
  capture: Slot | null;
  recording_count: number;
  recorded: RecordedInfo | null;
}

export interface RunEvent {
  run: RunState | null; // null once the run finished
  messages: string[]; // @log messages emitted since the last event
}

export interface ProgressEvent {
  downloaded: number;
  total: number; // 0 = unknown
}

export const EVENTS = {
  status: "session://status", // StatusInfo
  connection: "session://connection", // ConnectionEvent (also sent when the port drops)
  log: "session://log", // LogEvent
  capture: "session://capture", // CaptureEvent
  run: "session://run", // RunEvent (step changes, wait detail, @log messages)
  runComplete: "session://run-complete", // RunComplete
  history: "session://history", // { slot: Slot; history: string[] }
  updateProgress: "update://progress", // ProgressEvent
} as const;

export function on<T>(event: string, handler: (payload: T) => void): Promise<UnlistenFn> {
  return listen<T>(event, (e) => handler(e.payload));
}

/** True when running inside the Tauri webview (false in a plain browser tab). */
export const inTauri = typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
