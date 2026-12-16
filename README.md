# COM Board Diff

A simple, minimalistic Windows desktop tool for capturing serial (COM port) output from a **Known-Good** electrical board and comparing it side-by-side against a **Test Board**.

## Download

Grab **`COMBoardDiff.exe`** (or `COMBoardDiff.zip`, which also contains the scripting guide and a quick-start text) from the [releases page](https://github.com/max071985/com-helper/releases) and double-click it. No installer. It needs the Microsoft Edge WebView2 runtime, which is preinstalled on Windows 10/11.

Built with Rust + [Tauri 2](https://tauri.app) and a Svelte 5 UI. Workflows and settings live in `%APPDATA%\COMBoardDiff` (`workflows.json`, `settings.json`), so they carry over from v0.1.0.

## Develop

Prerequisites: Rust stable toolchain, Node.js LTS, and the WebView2 runtime. Run everything from the repo root.

```powershell
npm --prefix ui ci                       # once per fresh clone
./ui/node_modules/.bin/tauri dev         # run with hot reload
$env:COMBOARD_DEMO = "1"                 # optional: adds a simulated board on port "DEMO"
```

The Tauri CLI must be run from the repo root (not via `npm --prefix ui run tauri`).

Layout: `crates/comboard-core` (diff, script language, runner, updater, serial, session, demo board), `src-tauri` (Tauri shell), `ui` (Svelte frontend; `ui/src/lib/api.ts` is the backend contract).

### Tests

```powershell
cargo test -p comboard-core              # golden parity + scripting-guide replay
npm --prefix ui run check                # svelte-check / TypeScript
```

The golden specs in `crates/comboard-core/tests/golden` were generated from the original Python app by `tools/gen_golden.py` (see its docstring; it needs a checkout of commit `03dddcc`).

### Release build

```powershell
.\build.ps1
```

This runs `npm ci` if needed, builds `target\release\COMBoardDiff.exe`, and assembles `release\COMBoardDiff\` (exe, `Scripting Guide.html`, `HOW_TO_USE.txt`) plus `release\COMBoardDiff.zip`.

## How to Use

1. **Connect to COM Port**: Choose your COM port and baud rate (default `115200`) in the top bar. Click **Advanced ▾** to adjust data bits, parity, stop bits or flow control; **Line ending** and **Local echo** sit next to it.
2. **Per-Board CLI Terminals**: When connected, use the `>` CLI bar at the bottom of either **Known-Good Board** or **Test Board** to send commands directly to that board (disabled automatically when disconnected). Use `↑` / `↓` for command history.
3. **Record Actions & Replay as Custom Workflow**:
   - Click **● Record** on **Known-Good Board**, run your CLI commands in the board's terminal, then click **■ Stop**.
   - Click **Save Recorded…** to name and save the recorded command sequence and expected outputs as a reusable custom workflow.
   - Click **+ New** to start a workflow, or **✎ Edit** to open the selected one. The editor lets you add, edit, reorder and export steps, or bulk-edit them in the **Script Editor…**. Close it with the red **✕** or Esc. Use **Import…** to load a workflow file.
4. **Automate with Scripts**: scripts can wait for the board and react to its output:
   - `@until "> "` finishes a command as soon as the text appears. `@idle 500` waits until the board goes quiet. `@timeout 10m` is the limit for long pipelines.
   - `@if` / `@elif` / `@else` / `@end` branch on the last command's output. `@repeat N` / `@break` loop and retry.
   - `@expect`, `@nocompare`, `@fail` and `@stop` decide pass/fail beyond the Known-Good diff.
   - The Script Editor has **Snippets**, a **Pattern Tester**, a **Quick Reference**, **✓ Check Script**, and a **▶ Dry Run…** that simulates the board. After a run, **Run Trace…** shows every wait and decision.
   - Illustrated beginner guide with worked examples: [docs/scripting-guide.html](docs/scripting-guide.html). In the app, click **? Scripting Guide** to open it in your browser (the guide is embedded in the exe).
   - For AI agents: the compact language spec is the Claude Code skill [.claude/skills/board-scripting/SKILL.md](.claude/skills/board-scripting/SKILL.md).
5. **Run Scripts & Unit Tests**:
   - Click **▶ Run on Good** to execute a workflow on the Known-Good board and capture/update its baseline outputs.
   - Plug in the device under test and click **▶ Run Test (DUT)** to replay the exact commands and run per-step unit tests against the Known-Good baseline, with PASS/FAIL badges, step diff inspection, and **Export Report…**.
6. **Capture & Compare Logs**: You can also record passive boot logs or **Load**, **Save**, **Paste**, or **Export Diff…** without a connected board. Right-clicking a log pane opens a menu (Copy Selection, Copy All, Paste Log, Load…, Save…, Clear); Ctrl+A then Ctrl+C copies a whole log. Differences are highlighted side-by-side with inline character diffs, summary counts, Prev/Next navigation (`‹` / `›`), and optional **Differences only** / **Ignore timestamps** / **Ignore whitespace** filters.
7. **Check for Updates**: Click **Updates** in the top-right bar to fetch releases from [max071985/com-helper](https://github.com/max071985/com-helper/releases), view release notes, download new versions, or **Install & Restart**.

## Publishing a Release

1. Bump the version to the new `X.Y.Z` in all three places (keep them identical):
   - `Cargo.toml`: `[workspace.package] version` (inherited by `crates/comboard-core` and `src-tauri`, and reported by the in-app updater);
   - `src-tauri/tauri.conf.json`: `"version"`;
   - `ui/package.json`: `"version"` (also update the root entry in `ui/package-lock.json`, e.g. via `npm --prefix ui version X.Y.Z --no-git-tag-version`).
   Then run `cargo build` once so `Cargo.lock` picks up the new workspace version.
2. Run the tests, then `.\build.ps1`.
3. Tag `vX.Y.Z` and create a GitHub Release on `https://github.com/max071985/com-helper`, attaching `release\COMBoardDiff\COMBoardDiff.exe` (keep the asset name `COMBoardDiff.exe`, which the in-app updater prefers) and `release\COMBoardDiff.zip`.
