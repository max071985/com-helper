/**
 * Single source of truth for contextual hover/focus help cards and the Help & FAQ dialog.
 */

export type HelpCategory =
  | "Connection"
  | "Workflows"
  | "Comparison & Diff"
  | "Terminals & Logs"
  | "Script Editor";

export interface HelpEntry {
  title: string;
  category: HelpCategory;
  summary: string;
  tip?: string;
  shortcut?: string;
}

export interface FaqItem {
  id: string;
  question: string;
  answer: string;
  tags: string[];
}

export interface ShortcutItem {
  keys: string;
  action: string;
}

export const HELP_CATEGORIES: readonly HelpCategory[] = [
  "Connection",
  "Workflows",
  "Comparison & Diff",
  "Terminals & Logs",
  "Script Editor",
];

export const HELP = {
  // ---------------------------------------------------------------- Connection
  port: {
    title: "COM Port",
    category: "Connection",
    summary: "Select the serial (COM) port that your target board is connected to.",
    tip: "If you plugged in a USB-UART adapter after opening the app, click ↻ to refresh the list.",
  },
  refreshPorts: {
    title: "Refresh Ports",
    category: "Connection",
    summary: "Re-scan the system for newly connected or disconnected serial ports.",
  },
  baud: {
    title: "Baud Rate",
    category: "Connection",
    summary:
      "Serial communication speed in bits per second. Pick a standard rate, type a custom number, or choose Auto to detect the board's speed automatically.",
    tip: "Click the box or ▾ at any time to see every option, even when a rate is already filled in.",
  },
  connect: {
    title: "Connect / Auto-Connect",
    category: "Connection",
    summary:
      "Open the selected COM port at the chosen baud rate. When Baud is set to Auto, clicking Auto-Connect probes standard speeds and connects if a readable rate is found.",
    tip: "While connecting or probing, click Cancel to abort even if a serial driver is slow to respond.",
  },
  lineEnding: {
    title: "Line Ending",
    category: "Connection",
    summary:
      "Characters appended automatically when you press Enter in a board terminal or record commands.",
    tip: "Most embedded CLIs expect CRLF (\\r\\n) or LF (\\n). New workflows inherit this setting.",
  },
  localEcho: {
    title: "Local Echo",
    category: "Connection",
    summary:
      "Show every command you send as a `> command` line in the log pane. Useful when the board itself does not echo typed characters back.",
    tip: "Turn this off if you see every command printed twice.",
  },
  advanced: {
    title: "Serial & Terminal Settings",
    category: "Connection",
    summary: "Open the Serial popover for Line ending, Local echo, framing (Data bits, Parity, Stop bits), Flow control, and DTR/RTS modem lines.",
    tip: "Most boards use 8N1, None flow control, and CRLF. A badge shows how many non-default settings are active.",
  },
  dataBits: {
    title: "Data Bits",
    category: "Connection",
    summary: "Number of data bits per serial frame (almost always 8).",
  },
  parity: {
    title: "Parity",
    category: "Connection",
    summary: "Optional error-checking bit per frame. Standard UART consoles use None.",
  },
  stopBits: {
    title: "Stop Bits",
    category: "Connection",
    summary: "Idle bits at the end of each serial frame (almost always 1).",
  },
  flowControl: {
    title: "Flow Control",
    category: "Connection",
    summary: "Handshake method (None, hardware RTS/CTS, or software XON/XOFF) to pause transmission when buffers fill.",
  },
  dtr: {
    title: "DTR",
    category: "Connection",
    summary: "Level of the DTR (Data Terminal Ready) line when the port is opened. On by default, like a terminal program.",
    tip: "If a board restarts or sits in its bootloader every time you connect, try turning DTR and RTS off: many ESP32 / Arduino-style boards wire these lines to their reset and boot pins.",
  },
  rts: {
    title: "RTS",
    category: "Connection",
    summary: "Level of the RTS (Request To Send) line when the port is opened. On by default. Not used with RTS/CTS flow control, where the driver controls the line.",
    tip: "See DTR: boards with auto-reset wiring can be held in reset by these lines.",
  },
  demoBadge: {
    title: "Demo Mode",
    category: "Connection",
    summary:
      "A simulated board is available on port DEMO (started with COMBOARD_DEMO=1) so you can test recording, workflows, and diffs without hardware.",
  },
  scriptingGuide: {
    title: "Scripting Guide",
    category: "Connection",
    summary: "Open the illustrated Scripting Guide in your default web browser with worked examples for every @directive.",
  },
  helpFaq: {
    title: "Help & FAQ",
    category: "Connection",
    summary: "Open the searchable Help & FAQ window with feature explanations, troubleshooting tips, and keyboard shortcuts.",
    shortcut: "F1",
  },
  updates: {
    title: "Updates & Previous Versions",
    category: "Connection",
    summary: "Check GitHub Releases for newer or previous versions, read release notes, download, or install & restart. When an update is detected on startup, a blue Update button appears next to Help.",
  },
  settings: {
    title: "Settings",
    category: "Connection",
    summary: "Configure appearance (Light / Dark / System theme, hover help notes), auto-install updates on startup, and open Versions & Updates….",
  },
  autoInstallUpdates: {
    title: "Auto-Install Updates on Startup",
    category: "Connection",
    summary: "When enabled, any verified newer release found on startup is downloaded and installed automatically, then the app restarts.",
    tip: "Requires a packaged release build and a release with a SHA-256 checksum.",
  },
  theme: {
    title: "Theme",
    category: "Connection",
    summary: "Switch between Light, Dark, and System appearance inside Settings.",
  },

  // ---------------------------------------------------------------- Workflows
  workflow: {
    title: "Workflow",
    category: "Workflows",
    summary:
      "A workflow is a reusable sequence of commands, waits, and automated checks. Record or build it once on a Known-Good board, then replay it on test boards to spot regressions automatically.",
    tip: "Click ✎ Edit to inspect or modify steps, or + New to create one from scratch.",
  },
  modeCompare: {
    title: "Compare Mode",
    category: "Workflows",
    summary: "Clean two-board comparison workspace: serial connection, diff bar, and side-by-side board panes without workflow authoring controls.",
    shortcut: "Ctrl+E",
  },
  modeEdit: {
    title: "Edit Mode",
    category: "Workflows",
    summary: "Full workflow studio: create, import, edit, and run automated workflows with step inspection and the Scripting Guide.",
    shortcut: "Ctrl+E",
  },
  wfEdit: {
    title: "Edit Workflow",
    category: "Workflows",
    summary: "Show or hide the workflow editor and step inspector for the selected workflow.",
  },
  wfNew: {
    title: "New Workflow",
    category: "Workflows",
    summary: "Start a blank custom workflow so you can add commands, waits, or @directives.",
  },
  wfImport: {
    title: "Import Workflow",
    category: "Workflows",
    summary: "Load a workflow and its Known-Good baseline from a shared .json file.",
  },
  wfSaveRecorded: {
    title: "Save Recorded Workflow",
    category: "Workflows",
    summary: "Name and save the commands you just recorded with ● Record into a reusable workflow with its baseline outputs.",
  },
  runGood: {
    title: "Run on Good",
    category: "Workflows",
    summary:
      "Execute the selected workflow on the currently connected Known-Good board to capture or refresh its reference baseline output.",
  },
  runTest: {
    title: "Run Test (DUT)",
    category: "Workflows",
    summary:
      "Replay the workflow on the connected Device Under Test, compare each step against the Known-Good baseline, and grade PASS/FAIL.",
  },
  stopRun: {
    title: "Stop Run",
    category: "Workflows",
    summary: "Abort the currently running workflow immediately.",
  },
  runTrace: {
    title: "Run Trace",
    category: "Workflows",
    summary: "View the step-by-step execution log: exact wait timings, smart-wait matches, @if branches, and @log messages.",
  },
  exportReport: {
    title: "Export Report",
    category: "Workflows",
    summary: "Save a plain-text unit test summary report of the last Test (DUT) run.",
  },
  wfName: {
    title: "Workflow Name",
    category: "Workflows",
    summary: "Display name for this workflow in the selector and test reports.",
  },
  wfDesc: {
    title: "Description",
    category: "Workflows",
    summary: "Optional notes about what this workflow tests or which board/firmware it targets.",
  },
  wfLineEnding: {
    title: "Workflow Line Ending",
    category: "Workflows",
    summary: "Line ending sent after each command when this workflow runs (independent of the top-bar terminal setting).",
  },
  wfSave: {
    title: "Save Workflow",
    category: "Workflows",
    summary: "Persist edits to the workflow's name, description, steps, and baseline.",
    shortcut: "Ctrl+S",
  },
  wfScriptEditor: {
    title: "Script Editor",
    category: "Workflows",
    summary:
      "Open the full text script editor with syntax highlighting, snippets, a live Pattern Tester, and a board-less Dry Run simulator.",
  },
  wfExport: {
    title: "Export Workflow",
    category: "Workflows",
    summary: "Save this workflow (including its steps and Known-Good baseline) as a portable .json file.",
  },
  wfDelete: {
    title: "Delete Workflow",
    category: "Workflows",
    summary: "Permanently remove the selected workflow and its stored baseline.",
  },
  wfStepCmd: {
    title: "Step Command / Directive",
    category: "Workflows",
    summary: "Enter a board CLI command or a single @directive line (such as @sleep 500, @log, or @if).",
    tip: "Press Enter to add or update the step. Use Script Editor… for multi-line options like @until or @expect.",
  },
  wfStepWait: {
    title: "Wait (ms)",
    category: "Workflows",
    summary: "Fixed time in milliseconds to wait for the board's reply after sending this command.",
  },
  wfStepNote: {
    title: "Step Note",
    category: "Workflows",
    summary: "Optional human-readable comment describing what this step checks.",
  },
  stepInspector: {
    title: "Step Inspector",
    category: "Workflows",
    summary: "Shows the selected step's Expected (Known-Good) vs Actual (Test Board) output side by side, or explains a control @directive.",
  },

  // ---------------------------------------------------------------- Comparison & Diff
  diffVerdict: {
    title: "Comparison Verdict",
    category: "Comparison & Diff",
    summary: "Overall comparison status between the Known-Good and Test Board logs under the active diff filters.",
  },
  diffCounts: {
    title: "Difference Counts",
    category: "Comparison & Diff",
    summary: "Number of changed, missing, extra, and equal lines between the two logs.",
  },
  hunkNav: {
    title: "Jump Between Differences",
    category: "Comparison & Diff",
    summary: "Scroll both panes directly to the previous or next differing block (hunk).",
    shortcut: "Alt+↑ / Alt+↓",
  },
  ignoreTimestamps: {
    title: "Ignore Timestamps",
    category: "Comparison & Diff",
    summary: "Normalize common boot/log timestamps (e.g. [12.345678], HH:MM:SS, ISO dates) before comparing.",
    tip: "Useful when boards print uptime or clock timestamps that naturally differ on every boot.",
  },
  ignoreWhitespace: {
    title: "Ignore Whitespace",
    category: "Comparison & Diff",
    summary: "Collapse runs of spaces/tabs and ignore leading/trailing whitespace differences.",
  },
  ignoreCase: {
    title: "Ignore Case",
    category: "Comparison & Diff",
    summary: "Compare letters case-insensitively (e.g. OK matches ok).",
  },
  ignoreBlankLines: {
    title: "Ignore Blank Lines",
    category: "Comparison & Diff",
    summary: "Ignore extra or missing empty lines when aligning the two logs.",
  },
  stripAnsi: {
    title: "Strip ANSI",
    category: "Comparison & Diff",
    summary: "Remove terminal color/cursor escape sequences (such as \\x1b[32m) from the display and diff.",
  },
  diffsOnly: {
    title: "Differences Only",
    category: "Comparison & Diff",
    summary: "Hide long stretches of identical lines and show only differences plus surrounding context lines.",
  },
  contextLines: {
    title: "Context Lines",
    category: "Comparison & Diff",
    summary: "Number of unchanged lines (0–50) to keep visible above and below each difference when Differences Only is enabled.",
  },
  diffFilters: {
    title: "Diff Filters",
    category: "Comparison & Diff",
    summary: "Open extra comparison normalization options (Ignore whitespace, Ignore case, Ignore blank lines, Strip ANSI, and Context lines).",
  },
  exportDiff: {
    title: "Export Diff",
    category: "Comparison & Diff",
    summary: "Save a unified .diff / .patch report comparing the Known-Good and Test Board logs.",
  },

  // ---------------------------------------------------------------- Terminals & Logs
  goodPane: {
    title: "Known-Good Board Log",
    category: "Terminals & Logs",
    summary: "Reference output from a working board. Filled by recording, running ▶ Run on Good, or loading/pasting a saved log.",
    tip: "Right-click anywhere in the log area for Copy Selection, Copy All, Load, Save, or Clear.",
  },
  testPane: {
    title: "Test Board Log",
    category: "Terminals & Logs",
    summary: "Output from the Device Under Test (DUT). Compared live and side-by-side against the Known-Good log.",
    tip: "Right-click anywhere in the log area for Copy Selection, Copy All, Load, Save, or Clear.",
  },
  recordBtn: {
    title: "Record Session",
    category: "Terminals & Logs",
    summary:
      "Clear this pane and record every command you type along with the board's reply and timing. Click ■ Stop when done, then Save Recorded… to turn it into a workflow.",
  },
  loadLog: {
    title: "Load Log File",
    category: "Terminals & Logs",
    summary: "Load an existing .log or .txt file from disk into this pane for offline comparison.",
  },
  saveLog: {
    title: "Save Log File",
    category: "Terminals & Logs",
    summary: "Save the contents of this pane to a .log or .txt file.",
  },
  pasteLog: {
    title: "Paste Log",
    category: "Terminals & Logs",
    summary: "Replace this pane's contents with text from your clipboard.",
  },
  clearLog: {
    title: "Clear Log",
    category: "Terminals & Logs",
    summary: "Empty this log pane.",
  },
  cliInput: {
    title: "Board CLI Terminal",
    category: "Terminals & Logs",
    summary: "Send a command directly to the connected board on this pane.",
    tip: "Press Enter to send (even an empty line), or ↑ / ↓ to cycle through previous commands.",
    shortcut: "↑ / ↓",
  },

  // ---------------------------------------------------------------- Script Editor
  seCheck: {
    title: "Check Script",
    category: "Script Editor",
    summary: "Validate script syntax, @if/@repeat block nesting, and condition expressions, jumping to any error line.",
    shortcut: "Ctrl+Enter",
  },
  seDryRun: {
    title: "Dry Run",
    category: "Script Editor",
    summary: "Simulate your script without hardware by typing sample board replies interactively.",
  },
  seSnippets: {
    title: "Snippets",
    category: "Script Editor",
    summary: "Browse ready-to-insert script patterns (smart waits, retries, branching, regex checks).",
  },
  seTester: {
    title: "Pattern Tester",
    category: "Script Editor",
    summary: "Test an @if / @until / @expect condition against sample board output before running on real hardware.",
  },
  seReference: {
    title: "Quick Reference",
    category: "Script Editor",
    summary: "Toggle the compact @directive and condition syntax cheat sheet.",
  },
} as const satisfies Record<string, HelpEntry>;

export type HelpId = keyof typeof HELP;

export const FAQ_ITEMS: readonly FaqItem[] = [
  {
    id: "start",
    question: "How do I compare two boards from scratch?",
    answer:
      "1. Plug in your Known-Good board, pick its Port and Baud (or choose Auto), and click Connect.\n" +
      "2. Click ● Record on Known-Good Board, send your CLI commands in the > bar at the bottom, and click ■ Stop.\n" +
      "3. Click Save Recorded… to name the workflow.\n" +
      "4. Plug in your Test Board (DUT), connect, and click ▶ Run Test (DUT). Differences are highlighted side-by-side.",
    tags: ["getting started", "workflow", "record", "compare", "dut"],
  },
  {
    id: "modes",
    question: "Where did the workflow editor go? (Compare vs Edit mode)",
    answer:
      "The app starts in Compare mode, a streamlined workspace with only what you need to connect two boards, capture/load logs, and inspect differences side-by-side.\n\n" +
      "Switch to Edit with the Compare | Edit toggle in the top bar (or press Ctrl+E) to open the workflow bar, step editor, and Scripting Guide. Going back to Compare asks before discarding unsaved edits. Your choice is remembered.",
    tags: ["edit", "compare", "mode", "toggle", "workflow editor", "ctrl+e", "save"],
  },
  {
    id: "slow-connect",
    question: "Why does Connect take a long time or stall on some USB-serial adapters?",
    answer:
      "Some Windows USB-UART drivers (or Bluetooth/virtual COM ports) block inside the OS port-open call for up to 30 seconds while waking from USB Selective Suspend or handshaking. You can click Cancel at any time while connecting.\n\n" +
      "If opening takes 1 second or longer, the status bar notes which phase was slow and appends timing details to %APPDATA%\\COMBoardDiff\\serial.log. Also try unchecking DTR/RTS in Serial ⚙ if your board resets or enters bootloader mode on connect.",
    tags: ["30s", "slow", "delay", "connect", "cancel", "dtr", "rts", "serial.log", "115200"],
  },
  {
    id: "autobaud",
    question: "How does Auto baud detection work, and what if no fit baud rate is found?",
    answer:
      "When Baud is set to Auto and you click Auto-Connect, the app probes standard speeds (115200, 9600, 57600, 38400, 19200, 230400, 460800, 921600) by listening for readable output and sending Enter to elicit a prompt.\n\n" +
      "If no speed produces clean text, it stops without connecting and shows a 'No Fit Baud Rate Found' warning listing all tried speeds. Make sure the board is powered on, check Advanced framing settings (8N1), or type a non-standard rate (e.g. 74880) directly in the Baud box.",
    tags: ["auto", "baud", "detect", "not found", "connect"],
  },
  {
    id: "garbled",
    question: "Why do I see garbled characters or missing output after connecting?",
    answer:
      "Garbled symbols () almost always mean a baud rate or serial framing mismatch. Disconnect, switch Baud to Auto (or pick the board's exact speed), and verify Data bits / Parity / Stop bits under Advanced ▾.",
    tags: ["garbled", "baud", "framing", "advanced", "utf8"],
  },
  {
    id: "echo",
    question: "Why are my typed commands appearing twice (or not at all)?",
    answer:
      "If commands appear twice, both the board and Local echo are printing them—uncheck Local echo in the top bar. If commands don't appear at all, check Local echo on.",
    tags: ["local echo", "duplicate", "twice", "terminal"],
  },
  {
    id: "workflow-vs-record",
    question: "What is a Workflow, and what is the difference between ● Record and ▶ Run on Good?",
    answer:
      "A Workflow is a saved test script (commands, wait/smart-wait rules, @if/@repeat logic, and Known-Good baseline outputs).\n\n" +
      "• ● Record captures commands interactively while you type them.\n" +
      "• ▶ Run on Good replays an existing workflow on a Known-Good board to capture or refresh its baseline without retyping anything.",
    tags: ["workflow", "record", "baseline", "run on good"],
  },
  {
    id: "timestamps",
    question: "My boards pass functionally, but the diff flags timestamps or changing numbers. How do I handle that?",
    answer:
      "Enable Ignore timestamps (or Ignore whitespace / Ignore case / Ignore blank lines) in the diff bar for instant filtering.\n\n" +
      "For values that always vary (uptime, temperature, MAC address), open Script Editor… and add @nocompare on that step—optionally paired with @expect \"Temp=\" or @expect value \"T=([0-9.]+)\" < 70 to still validate the range.",
    tags: ["timestamps", "diff", "nocompare", "expect", "ignore"],
  },
  {
    id: "disabled",
    question: "Why are some buttons or serial dropdowns disabled?",
    answer:
      "Serial settings (Port, Baud, Advanced) lock while connected or while Auto-Connect is probing. Run buttons require an active connection, at least one workflow step, and no active recording. Hover over any disabled control to see the exact reason why it is unavailable.",
    tags: ["disabled", "locked", "hover", "unavailable"],
  },
  {
    id: "share",
    question: "How can I share workflows or compare logs offline without a board?",
    answer:
      "Click ✎ Edit → Export… to save a workflow (including its Known-Good baseline) as a .json file, and Import… on another PC to load it. You can also Load… or Paste any two .log/.txt files directly into the Known-Good and Test Board panes without connecting hardware.",
    tags: ["export", "import", "offline", "log", "share"],
  },
  {
    id: "dryrun-demo",
    question: "Can I test a script without plugging in a physical board?",
    answer:
      "Yes! Open ✎ Edit → Script Editor… → ▶ Dry Run… to simulate board replies interactively. You can also launch the app with COMBOARD_DEMO=1 to connect to a simulated board on port DEMO.",
    tags: ["dry run", "demo", "simulate", "script"],
  },
  {
    id: "storage",
    question: "Where are my workflows and settings stored?",
    answer:
      "Workflows (workflows.json) and UI/update settings (settings.json) are stored in %APPDATA%\\COMBoardDiff on Windows, so they persist across app updates.",
    tags: ["appdata", "workflows.json", "settings.json", "storage"],
  },
];

export const SHORTCUTS: readonly ShortcutItem[] = [
  { keys: "F1", action: "Open or close Help & FAQ" },
  { keys: "Ctrl + E", action: "Switch between Compare and Edit modes" },
  { keys: "Ctrl + S", action: "Save the current workflow" },
  { keys: "Alt + ↑ / Alt + ↓", action: "Jump to the previous / next diff hunk" },
  { keys: "↑ / ↓", action: "Cycle command history in a board CLI input (or navigate steps in the workflow table)" },
  { keys: "Ctrl + A, Ctrl + C", action: "Select all and copy the full log of the focused pane" },
  { keys: "Ctrl + Enter", action: "Check script syntax (Script Editor) or send reply (Dry Run)" },
  { keys: "Esc", action: "Close open dialogs, dropdowns, step edit mode, or the workflow editor" },
];
