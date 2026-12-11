# COM Board Diff

> [!WARNING]
> **Deprecated:** This branch preserves the legacy Python/Tkinter version of COM Board Diff for historical reference only and is no longer maintained. Active development has moved to the Rust + Tauri 2 + Svelte 5 implementation on [`main`](https://github.com/max071985/com-helper/tree/main).

A simple, minimalistic Windows desktop tool for capturing serial (COM port) output from a **Known-Good** electrical board and comparing it side-by-side against a **Test Board**.

## Standalone Executable (No Python Required)

Double-click **`dist\COMBoardDiff.exe`** on any Windows PC — no Python installation or external dependencies needed.

### Rebuild the Executable

```powershell
python -m pip install -r requirements.txt pyinstaller
.\build.ps1
```

This generates `dist\COMBoardDiff.exe`.

## Run from Source

```powershell
pip install -r requirements.txt
python app.py
```

## How to Use

1. **Connect to COM Port**: Choose your COM port and baud rate (default `115200`) in the top bar. Click **Serial ▾** if you need to adjust data bits, parity, stop bits, flow control, CLI line ending (**EOL**), or **Local echo**.
2. **Per-Board CLI Terminals**: When connected, use the `>` CLI bar at the bottom of either **1. Known-Good Board** or **2. Test Board** to send commands directly to that board (disabled automatically when disconnected). Use `↑` / `↓` for command history.
3. **Record Actions & Replay as Custom Workflow**:
   - Click **● Record** on **1. Known-Good Board**, run your CLI commands in the board's terminal, then click **■ Stop**.
   - Click **Save Recorded…** to name and save the recorded command sequence and expected outputs as a reusable custom workflow.
   - Click **Steps ▾** to view, add, edit, reorder, import/export, or bulk-edit commands in the **Script Editor…**.
4. **Automate with Scripts**: scripts can wait for the board and react to its output:
   - `@until "> "` finishes a command as soon as the text appears. `@idle 500` waits until the board goes quiet. `@timeout 10m` is the limit for long pipelines.
   - `@if` / `@elif` / `@else` / `@end` branch on the last command's output. `@repeat N` / `@break` loop and retry.
   - `@expect`, `@nocompare`, `@fail` and `@stop` decide pass/fail beyond the Known-Good diff.
   - The Script Editor has **Snippets**, a **Pattern Tester**, a **Quick Reference**, **✓ Check Script**, and a **▶ Dry Run** that simulates the board. After a run, **Run Trace…** shows every wait and decision.
   - Illustrated beginner guide with worked examples: [docs/scripting-guide.html](docs/scripting-guide.html). In the app, click **? Scripting Guide** to open it in your browser.
   - For AI agents: the compact language spec is the Claude Code skill [.claude/skills/board-scripting/SKILL.md](.claude/skills/board-scripting/SKILL.md).
5. **Run Scripts & Unit Tests**:
   - Click **▶ Run on Good** to execute a workflow on the Known-Good board and capture/update its baseline outputs.
   - Plug in the device under test and click **▶ Run Test (DUT)** to replay the exact commands and run per-step unit tests against the Known-Good baseline, with PASS/FAIL badges, step diff inspection, and **Export Report…**.
6. **Capture & Compare Logs**: You can also record passive boot logs or **Load**, **Save**, **Paste** (right-click), or **Export Diff…** without a connected board. Differences are highlighted side-by-side with inline character diffs, summary counts, Prev/Next navigation (`▲` / `▼`), and optional **Diffs only** / **Ignore timestamps** / **Ignore whitespace** filters.
7. **Check for Updates**: Click **Updates** in the top-right bar to fetch releases from [max071985/com-helper](https://github.com/max071985/com-helper/releases), view release notes, download new versions, or install & restart when running the packaged `COMBoardDiff.exe`.

## Publishing a Release

1. Bump `APP_VERSION` in `updater.py` (e.g., `"0.2.0"`).
2. Rebuild the Windows bundle:
   ```powershell
   .\build.ps1
   ```
3. Create a GitHub Release on `https://github.com/max071985/com-helper` with tag `v0.2.0` and attach `dist\COMBoardDiff.exe` (and/or `release\COMBoardDiff.zip`).
