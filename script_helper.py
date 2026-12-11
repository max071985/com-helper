"""Interactive scripting helpers: Script Editor, Pattern Tester, Dry Run, and the Scripting Guide viewer."""

from __future__ import annotations

import os
from pathlib import Path
import re
import sys
import tkinter as tk
from tkinter import messagebox, ttk
from typing import Callable
import webbrowser

from script_conditions import ConditionError, explain_condition
from workflow_engine import (
    DryRunPrompt,
    DryRunSession,
    ScriptError,
    Workflow,
    WorkflowStep,
    parse_script_text,
    summarize_steps,
)


BG_CARD = "#FFFFFF"
BG_SUBTLE = "#F8FAFC"
BG_CODE = "#F1F5F9"
BORDER_COLOR = "#E2E8F0"
TEXT_PRIMARY = "#1E293B"
TEXT_MUTED = "#64748B"
ACCENT_BLUE = "#2563EB"
GREEN_BG, GREEN_FG = "#DCFCE7", "#166534"
RED_BG, RED_FG = "#FEE2E2", "#991B1B"
AMBER_BG, AMBER_FG = "#FEF3C7", "#92400E"

FONT_UI = ("Segoe UI", 9)
FONT_UI_BOLD = ("Segoe UI", 9, "bold")
FONT_MONO = ("Consolas", 10)

GUIDE_RELATIVE_PATH = "docs/scripting-guide.html"


def _resource_path(relative: str) -> Path:
    base = Path(getattr(sys, "_MEIPASS", Path(__file__).resolve().parent))
    return base / relative


def guide_path() -> Path:
    """Path of the HTML Scripting Guide to open in a browser.

    In the packaged exe the bundled copy lives in a temporary folder that is deleted on
    exit, so it is copied to a stable per-user location first.
    """
    src = _resource_path(GUIDE_RELATIVE_PATH)
    if not getattr(sys, "frozen", False):
        return src
    appdata = os.environ.get("APPDATA")
    dest_dir = (Path(appdata) / "COMBoardDiff" if appdata else Path.home() / ".comboarddiff") / "docs"
    dest = dest_dir / "scripting-guide.html"
    try:
        data = src.read_bytes()
        if not dest.exists() or dest.read_bytes() != data:
            dest_dir.mkdir(parents=True, exist_ok=True)
            dest.write_bytes(data)
        return dest
    except OSError:
        return src


def open_guide(opener: Callable[[str], object] | None = None) -> Path | None:
    """Open the Scripting Guide in the default browser. Returns the path, or None if missing."""
    path = guide_path()
    if not path.is_file():
        return None
    (opener or webbrowser.open)(path.resolve().as_uri())
    return path


# ----------------------------------------------------------------------
# Snippets & quick reference
# ----------------------------------------------------------------------

SNIPPETS: list[tuple[str, str, str]] = [
    (
        "Wait for the prompt",
        "Finish the command as soon as the board prints its prompt, instead of guessing a wait time. "
        "Change \"> \" to your board's prompt.",
        'version\n@until "> "\n',
    ),
    (
        "Same wait for every command",
        "Set the wait rule once at the top; every command below uses it unless it says otherwise.",
        '@default until "> "\n@default timeout 5000\n\nversion\nstatus\n',
    ),
    (
        "Long-running command",
        "A heavy pipeline that may take minutes. Waits for DONE (or ERROR), gives up after 10 min, "
        "and stops the run if it never finishes.",
        'run_pipeline\n@until "DONE" or "ERROR"\n@timeout 10m\n@on_timeout stop\n@expect not "ERROR"\n',
    ),
    (
        "Wait until output stops",
        "For commands that print an unknown amount of text with no clear end marker: finish once the "
        "board has been quiet for 500 ms.",
        "dump_registers\n@idle 500\n@timeout 60000\n",
    ),
    (
        "If / else on output",
        "Run different commands depending on what the previous command printed.",
        'status\n@until "> "\n@if contains "ERROR"\n  @log Board reported an error, resetting\n  reset\n  @until "> "\n'
        "@else\n  @log Board OK\n@end\n",
    ),
    (
        "If / elif / else (versions)",
        "Pick a branch by firmware version. The first matching branch runs; the others are skipped.",
        'version\n@until "> "\n@if contains "v2."\n  selftest --full\n  @until "> "\n'
        '@elif contains "v1."\n  selftest\n  @until "> "\n@else\n  @fail Unknown firmware version\n@end\n',
    ),
    (
        "Retry a flaky command",
        "Try up to 3 times; leave the loop as soon as it says OK, and fail if it never does.",
        '@repeat 3\n  link_check\n  @until "> "\n  @nocompare\n  @if contains "OK"\n    @break\n  @end\n'
        '  @sleep 1000\n@end\n@if not contains "OK"\n  @fail Link never came up\n@end\n',
    ),
    (
        "Poll until ready",
        "Ask for status every second (up to 30 times) until the board says READY.",
        '@repeat 30\n  status\n  @until "> "\n  @nocompare\n  @if contains "READY"\n    @break\n  @end\n'
        '  @sleep 1000\n@end\n@if not contains "READY"\n  @fail Board never became ready\n@end\n',
    ),
    (
        "Reboot and wait for boot",
        "Reboot, then wait (up to 60 s) for the login prompt before continuing.",
        'reboot\n@until "login:"\n@timeout 60s\n@on_timeout stop\n@nocompare\n',
    ),
    (
        "Check a number range",
        "Read a value and check it is within limits, instead of requiring an exact text match.",
        'read_voltage\n@until "> "\n@nocompare\n@expect value "V=([0-9.]+)" >= 3.2\n'
        '@expect value "V=([0-9.]+)" <= 3.4\n',
    ),
    (
        "Handle a timeout yourself",
        "Don't fail on timeout; instead react to it (here: interrupt with Ctrl+C and log it).",
        'long_task\n@until "finished"\n@timeout 30000\n@on_timeout continue\n@if timeout\n'
        "  @ctrl c\n  @log long_task hung, interrupted it\n@end\n",
    ),
    (
        "Interrupt with Ctrl+C",
        "Send Ctrl+C (no Enter) to stop a running process, then wait for the prompt to come back.",
        '@ctrl c\n@until "> "\n@timeout 3000\n',
    ),
    (
        "Output that changes every run",
        "Uptime, timestamps, serial numbers... don't diff against Known-Good; just check what matters.",
        'uptime\n@until "> "\n@nocompare\n@expect regex "up [0-9]+"\n',
    ),
]

QUICK_REFERENCE = """\
QUICK REFERENCE  (full illustrated guide: click "? Guide")

A LINE IS...
  some command          sent to the board, followed by Enter
  # text                comment (shown as the next step's note)
  @directive ...        an instruction for the script runner

HOW LONG TO WAIT  (write right below the command)
  @wait 1000            fixed wait: 1000 ms (default 500)
  @until "> "           wait until the output contains "> "
  @until "OK" or "ERR"  wait until either text appears
  @idle 500             wait until the board is quiet for 500 ms
  @timeout 60000        give up on @until/@idle after 60 s
                        (default 10 s; also 30s, 2m)
  @on_timeout fail      timed out = step fails (default)
  @on_timeout continue  not a failure; check it with @if timeout
  @on_timeout stop      fail and stop the whole run

CHECKS  (write right below the command)
  @expect "OK"          step fails unless the output has "OK"
  @expect not "ERROR"   step fails if the output has "ERROR"
  @nocompare            don't diff this output against Known-Good

DECISIONS  (look at the most recent command's output)
  @if <condition>
  @elif <condition>     (optional, any number)
  @else                 (optional)
  @end

LOOPS
  @repeat 10 ... @end   run the lines in between up to 10 times
  @break                leave the loop now

OTHER
  @sleep 2000           pause, send nothing
  @log text             note in the run trace (and the Workflow bar)
  @fail text            mark the run FAILED and stop
  @stop                 end the run early (not a failure)
  @send "text"          send text literally (e.g. starting with @ or #)
  @ctrl c               send Ctrl+C (no Enter)
  @default until "> "   default for all following commands
                        (wait, until, idle, timeout, on_timeout, compare)

CONDITIONS
  "text"                output contains text (case-sensitive)
  contains "text"       same thing, spelled out
  regex "v[0-9]+\\.[0-9]+"   regular expression ((?i) = ignore case)
  value "T=([0-9.]+)" > 50   number captured by the pattern vs a number
                        (operators: < <= > >= == !=)
  timeout               the last command timed out
  empty                 the last command printed nothing
  not <condition>       negate
  A and B / A or B      combine (don't mix and/or in one line)
"""


# ----------------------------------------------------------------------
# Small helpers
# ----------------------------------------------------------------------


def _readonly_text(parent: tk.Widget, height: int = 10, wrap: str = tk.WORD) -> tk.Text:
    txt = tk.Text(
        parent,
        height=height,
        font=FONT_MONO,
        bg=BG_CARD,
        fg=TEXT_PRIMARY,
        bd=1,
        relief=tk.SOLID,
        wrap=wrap,
        padx=6,
        pady=4,
    )
    txt.configure(state=tk.DISABLED)
    return txt


def _set_text(widget: tk.Text, content: str) -> None:
    widget.configure(state=tk.NORMAL)
    widget.delete("1.0", tk.END)
    widget.insert("1.0", content)
    widget.configure(state=tk.DISABLED)


def show_text_window(parent: tk.Misc, title: str, content: str, geometry: str = "760x480") -> tk.Toplevel:
    """Simple read-only text viewer (used for run traces)."""
    win = tk.Toplevel(parent)
    win.title(title)
    win.geometry(geometry)
    frame = tk.Frame(win, padx=8, pady=8)
    frame.pack(fill=tk.BOTH, expand=True)
    txt = _readonly_text(frame, wrap=tk.NONE)
    ys = ttk.Scrollbar(frame, orient=tk.VERTICAL, command=txt.yview)
    xs = ttk.Scrollbar(frame, orient=tk.HORIZONTAL, command=txt.xview)
    txt.configure(yscrollcommand=ys.set, xscrollcommand=xs.set)
    txt.grid(row=0, column=0, sticky="nsew")
    ys.grid(row=0, column=1, sticky="ns")
    xs.grid(row=1, column=0, sticky="ew")
    frame.rowconfigure(0, weight=1)
    frame.columnconfigure(0, weight=1)
    _set_text(txt, content)
    btns = tk.Frame(win, padx=8, pady=6)
    btns.pack(fill=tk.X)

    def _copy() -> None:
        win.clipboard_clear()
        win.clipboard_append(content)

    ttk.Button(btns, text="Close", command=win.destroy).pack(side=tk.RIGHT)
    ttk.Button(btns, text="Copy All", command=_copy).pack(side=tk.RIGHT, padx=(0, 6))
    win.text_widget = txt  # type: ignore[attr-defined]
    return win


# ----------------------------------------------------------------------
# Dry run dialog
# ----------------------------------------------------------------------


class DryRunDialog:
    """Simulate a script without a board: you type what the board would reply."""

    def __init__(self, parent: tk.Misc, steps: list[WorkflowStep], name: str = "Script") -> None:
        self.steps = steps
        self.name = name
        self.win = tk.Toplevel(parent)
        self.win.title(f"Dry Run — {name}")
        self.win.geometry("860x640")
        self.win.transient(parent)

        intro = (
            "Practice your script without a board. Each time the script sends a command, type what the "
            "board would print and press Send Reply (Ctrl+Enter). The trace shows how the script reacts: "
            "which waits finish, which @if branches run, and which checks pass."
        )
        tk.Label(self.win, text=intro, wraplength=820, justify=tk.LEFT, fg=TEXT_MUTED, font=FONT_UI).pack(
            anchor=tk.W, padx=10, pady=(10, 4)
        )

        self.verdict = tk.Label(self.win, text="", font=FONT_UI_BOLD, anchor=tk.W, padx=8, pady=4)
        self.verdict.pack(fill=tk.X, padx=10)

        trace_frame = tk.Frame(self.win)
        trace_frame.pack(fill=tk.BOTH, expand=True, padx=10, pady=4)
        tk.Label(trace_frame, text="Run trace", font=FONT_UI_BOLD).pack(anchor=tk.W)
        self.trace_text = _readonly_text(trace_frame, height=14, wrap=tk.NONE)
        ys = ttk.Scrollbar(trace_frame, orient=tk.VERTICAL, command=self.trace_text.yview)
        self.trace_text.configure(yscrollcommand=ys.set)
        self.trace_text.pack(side=tk.LEFT, fill=tk.BOTH, expand=True)
        ys.pack(side=tk.RIGHT, fill=tk.Y)

        self.prompt_frame = tk.Frame(self.win, bg=BG_SUBTLE, padx=8, pady=8, highlightbackground=BORDER_COLOR,
                                     highlightthickness=1)
        self.prompt_frame.pack(fill=tk.X, padx=10, pady=(4, 4))
        self.prompt_lbl = tk.Label(
            self.prompt_frame, text="", bg=BG_SUBTLE, font=FONT_UI_BOLD, justify=tk.LEFT, anchor=tk.W, wraplength=800
        )
        self.prompt_lbl.pack(fill=tk.X)
        self.reply_text = tk.Text(self.prompt_frame, height=5, font=FONT_MONO, bd=1, relief=tk.SOLID)
        self.reply_text.pack(fill=tk.X, pady=(4, 4))
        self.reply_text.bind("<Control-Return>", lambda _e: (self.send_reply(), "break")[1])

        btns = tk.Frame(self.prompt_frame, bg=BG_SUBTLE)
        btns.pack(fill=tk.X)
        self.send_btn = ttk.Button(btns, text="Send Reply ▶", command=self.send_reply)
        self.send_btn.pack(side=tk.LEFT)
        self.silence_btn = ttk.Button(btns, text="Board Says Nothing", command=lambda: self.send_reply(silent=True))
        self.silence_btn.pack(side=tk.LEFT, padx=(6, 0))
        tk.Label(
            btns,
            text="Tip: a reply that never matches @until simulates a timeout.",
            bg=BG_SUBTLE,
            fg=TEXT_MUTED,
            font=FONT_UI,
        ).pack(side=tk.LEFT, padx=10)

        bottom = tk.Frame(self.win, padx=10, pady=6)
        bottom.pack(fill=tk.X)
        ttk.Button(bottom, text="Close", command=self.win.destroy).pack(side=tk.RIGHT)
        ttk.Button(bottom, text="Restart", command=self.restart).pack(side=tk.RIGHT, padx=(0, 6))

        self.session: DryRunSession | None = None
        self.restart()

    def restart(self) -> None:
        wf = Workflow(id="dryrun", name=self.name, steps=[s.copy() for s in self.steps])
        self.session = DryRunSession(wf)
        self.reply_text.delete("1.0", tk.END)
        self._show(self.session.start())

    def send_reply(self, silent: bool = False) -> None:
        if self.session is None or self.session.finished:
            return
        text = "" if silent else self.reply_text.get("1.0", "end-1c")
        if text and not text.endswith("\n"):
            text += "\n"
        self.reply_text.delete("1.0", tk.END)
        self._show(self.session.reply(text))

    def _show(self, prompt: DryRunPrompt | None) -> None:
        assert self.session is not None
        _set_text(self.trace_text, "\n".join(self.session.trace))
        self.trace_text.see(tk.END)
        if prompt is not None:
            self.prompt_lbl.configure(
                text=(
                    f"Step {prompt.step_index + 1} sent:  {prompt.command}\n"
                    f"It waits: {prompt.wait_description}.\nType what the board would print:"
                )
            )
            self.send_btn.configure(state=tk.NORMAL)
            self.silence_btn.configure(state=tk.NORMAL)
            self.verdict.configure(text="Running…", bg="#DBEAFE", fg="#1E40AF")
            self.reply_text.focus_set()
            return
        self.prompt_lbl.configure(text="The script has finished. Click Restart to try other replies.")
        self.send_btn.configure(state=tk.DISABLED)
        self.silence_btn.configure(state=tk.DISABLED)
        res = self.session.result
        if res is None:
            self.verdict.configure(text="Stopped", bg=AMBER_BG, fg=AMBER_FG)
            return
        skipped = f", {res.skipped_steps} skipped" if res.skipped_steps else ""
        if res.passed:
            self.verdict.configure(
                text=f"✓ Finished — all checks passed ({res.passed_steps}/{res.total_steps} steps{skipped})",
                bg=GREEN_BG,
                fg=GREEN_FG,
            )
        else:
            first = next((r for r in res.step_results if r.counted and not r.passed), None)
            why = f" — step {first.step_index + 1}: {first.error}" if first and first.error else ""
            self.verdict.configure(
                text=f"✗ Finished with failures ({res.failed_steps} failed{skipped}){why}",
                bg=RED_BG,
                fg=RED_FG,
            )


# ----------------------------------------------------------------------
# Script editor
# ----------------------------------------------------------------------

_HL_DIRECTIVE = re.compile(r"^\s*@[A-Za-z_]+")
_HL_STRING = re.compile(r"\"(?:\\\"|[^\"])*\"|'(?:\\'|[^'])*'")


class ScriptEditorDialog:
    """Script editor with syntax check, snippets, pattern tester, quick reference, dry run, and guide."""

    def __init__(
        self,
        parent: tk.Misc,
        initial_text: str,
        on_apply: Callable[[list[WorkflowStep], str], bool | None],
        open_guide: Callable[[], object] | None = None,
        title: str = "Script Editor",
        last_output: str = "",
    ) -> None:
        self.on_apply = on_apply
        self.open_guide = open_guide
        self.win = tk.Toplevel(parent)
        self.win.title(title)
        self.win.geometry("1180x700")
        self.win.transient(parent)
        self.title = title

        header = tk.Frame(self.win, padx=10, pady=8)
        header.pack(fill=tk.X)
        tk.Label(
            header,
            text=(
                "One board command per line. Lines starting with @ tell the runner how long to wait, what to "
                "check, and what to do next. Indentation is optional. New here? Click a snippet on the right, "
                "or open the Guide."
            ),
            font=FONT_UI,
            fg=TEXT_MUTED,
            wraplength=1100,
            justify=tk.LEFT,
        ).pack(anchor=tk.W)

        paned = ttk.PanedWindow(self.win, orient=tk.HORIZONTAL)
        paned.pack(fill=tk.BOTH, expand=True, padx=10)

        # Left: editor
        left = tk.Frame(paned)
        paned.add(left, weight=3)
        edit_wrap = tk.Frame(left, bd=1, relief=tk.SOLID)
        edit_wrap.pack(fill=tk.BOTH, expand=True)
        self.gutter = tk.Text(
            edit_wrap,
            width=4,
            font=FONT_MONO,
            bg=BG_SUBTLE,
            fg=TEXT_MUTED,
            bd=0,
            padx=4,
            takefocus=0,
            state=tk.DISABLED,
            cursor="arrow",
        )
        self.gutter.pack(side=tk.LEFT, fill=tk.Y)
        self.text = tk.Text(
            edit_wrap,
            font=FONT_MONO,
            bg=BG_CARD,
            fg=TEXT_PRIMARY,
            wrap=tk.NONE,
            undo=True,
            bd=0,
            padx=6,
            insertbackground=TEXT_PRIMARY,
        )
        ys = ttk.Scrollbar(edit_wrap, orient=tk.VERTICAL, command=self._yview)
        self.text.configure(yscrollcommand=lambda a, b: (ys.set(a, b), self.gutter.yview_moveto(a)))
        self.text.pack(side=tk.LEFT, fill=tk.BOTH, expand=True)
        ys.pack(side=tk.RIGHT, fill=tk.Y)
        self.text.tag_configure("hl_directive", foreground="#1D4ED8", font=("Consolas", 10, "bold"))
        self.text.tag_configure("hl_comment", foreground="#94A3B8")
        self.text.tag_configure("hl_string", foreground="#15803D")
        self.text.tag_configure("error_line", background=RED_BG)
        self.text.insert("1.0", initial_text)
        self.text.edit_reset()
        self.text.bind("<<Modified>>", self._on_modified)
        self.text.bind("<KeyRelease>", lambda _e: self._update_cursor_pos())
        self.text.bind("<ButtonRelease-1>", lambda _e: self._update_cursor_pos())
        self.text.bind("<Control-Return>", lambda _e: (self.check(), "break")[1])
        self.text.bind("<Tab>", self._on_tab)

        status_row = tk.Frame(left, pady=4)
        status_row.pack(fill=tk.X)
        self.status_lbl = tk.Label(status_row, text="", font=FONT_UI_BOLD, anchor=tk.W, padx=6, pady=2)
        self.status_lbl.pack(side=tk.LEFT, fill=tk.X, expand=True)
        self.pos_lbl = tk.Label(status_row, text="Ln 1, Col 1", font=FONT_UI, fg=TEXT_MUTED)
        self.pos_lbl.pack(side=tk.RIGHT)

        # Right: helper notebook
        right = tk.Frame(paned)
        paned.add(right, weight=2)
        self.notebook = ttk.Notebook(right)
        self.notebook.pack(fill=tk.BOTH, expand=True)
        self._build_snippets_tab()
        self._build_tester_tab(last_output)
        self._build_reference_tab()

        # Bottom buttons
        btn_row = tk.Frame(self.win, padx=10, pady=8)
        btn_row.pack(fill=tk.X)
        ttk.Button(btn_row, text="✓ Check Script", command=self.check).pack(side=tk.LEFT)
        ttk.Button(btn_row, text="▶ Dry Run…", command=self.dry_run).pack(side=tk.LEFT, padx=(6, 0))
        if open_guide is not None:
            ttk.Button(btn_row, text="? Guide", command=lambda: open_guide()).pack(
                side=tk.LEFT, padx=(6, 0)
            )
        tk.Label(btn_row, text="Ctrl+Enter = check", font=FONT_UI, fg=TEXT_MUTED).pack(side=tk.LEFT, padx=10)
        ttk.Button(btn_row, text="Apply Script", style="Primary.TButton", command=self.apply).pack(
            side=tk.RIGHT, padx=(6, 0)
        )
        ttk.Button(btn_row, text="Cancel", command=self.win.destroy).pack(side=tk.RIGHT)

        self._hl_job: str | None = None
        self._refresh_decorations()
        self.check(quiet=True)
        self.text.focus_set()

    # -- editor plumbing ------------------------------------------------

    def _yview(self, *args: str) -> None:
        self.text.yview(*args)
        self.gutter.yview(*args)

    def _on_tab(self, _event: tk.Event) -> str:
        self.text.insert(tk.INSERT, "  ")
        return "break"

    def _on_modified(self, _event: tk.Event) -> None:
        if not self.text.edit_modified():
            return
        self.text.edit_modified(False)
        if self._hl_job is not None:
            try:
                self.win.after_cancel(self._hl_job)
            except Exception:
                pass
        self._hl_job = self.win.after(150, self._refresh_decorations)

    def _refresh_decorations(self) -> None:
        self._hl_job = None
        content = self.text.get("1.0", "end-1c")
        lines = content.split("\n")
        self.gutter.configure(state=tk.NORMAL)
        self.gutter.delete("1.0", tk.END)
        self.gutter.insert("1.0", "\n".join(str(i) for i in range(1, len(lines) + 1)))
        self.gutter.configure(state=tk.DISABLED)
        self.gutter.yview_moveto(self.text.yview()[0])

        for tag in ("hl_directive", "hl_comment", "hl_string", "error_line"):
            self.text.tag_remove(tag, "1.0", tk.END)
        for ln, line in enumerate(lines, start=1):
            stripped = line.lstrip()
            if stripped.startswith("#"):
                self.text.tag_add("hl_comment", f"{ln}.0", f"{ln}.end")
                continue
            m = _HL_DIRECTIVE.match(line)
            if m:
                self.text.tag_add("hl_directive", f"{ln}.{m.start()}", f"{ln}.{m.end()}")
                for sm in _HL_STRING.finditer(line):
                    self.text.tag_add("hl_string", f"{ln}.{sm.start()}", f"{ln}.{sm.end()}")
        self._update_cursor_pos()

    def _update_cursor_pos(self) -> None:
        line, col = self.text.index(tk.INSERT).split(".")
        self.pos_lbl.configure(text=f"Ln {line}, Col {int(col) + 1}")

    def insert_text(self, snippet: str) -> None:
        """Insert text at the cursor, on its own line(s)."""
        idx = self.text.index(tk.INSERT)
        if self.text.get(f"{idx} linestart", idx).strip():
            snippet = "\n" + snippet
        self.text.insert(tk.INSERT, snippet)
        self.text.see(tk.INSERT)
        self.text.focus_set()
        self._refresh_decorations()
        self.win.lift()

    def get_text(self) -> str:
        return self.text.get("1.0", "end-1c")

    # -- check / apply / dry run -----------------------------------------

    def _set_status(self, text: str, bg: str, fg: str) -> None:
        self.status_lbl.configure(text=text, bg=bg, fg=fg)

    def check(self, quiet: bool = False) -> list[WorkflowStep] | None:
        self._refresh_decorations()
        raw = self.get_text()
        try:
            steps = parse_script_text(raw)
        except ScriptError as exc:
            self._set_status(f"✗ {exc}", RED_BG, RED_FG)
            if exc.line is not None:
                self.text.tag_add("error_line", f"{exc.line}.0", f"{exc.line}.end+1c")
                if not quiet:
                    self.text.mark_set(tk.INSERT, f"{exc.line}.0")
                    self.text.see(f"{exc.line}.0")
            return None
        except ValueError as exc:
            self._set_status(f"✗ {exc}", RED_BG, RED_FG)
            return None
        if not steps:
            self._set_status("Script is empty — add at least one command.", AMBER_BG, AMBER_FG)
            return steps
        self._set_status(f"✓ Script OK — {summarize_steps(steps)}", GREEN_BG, GREEN_FG)
        return steps

    def apply(self) -> None:
        steps = self.check()
        if steps is None:
            messagebox.showerror(
                "Script Syntax Error",
                self.status_lbl.cget("text").lstrip("✗ ")
                + "\n\nThe line is highlighted in red. Fix it, or open the Guide for examples.",
                parent=self.win,
            )
            return
        if self.on_apply(steps, self.get_text()) is False:
            return  # refused by the app: keep the editor (and the user's text) open
        self.win.destroy()

    def dry_run(self) -> DryRunDialog | None:
        steps = self.check()
        if not steps:
            if steps is not None:
                messagebox.showinfo("Nothing to Run", "Add at least one command first.", parent=self.win)
            return None
        return DryRunDialog(self.win, steps, name=self.title)

    # -- helper tabs ----------------------------------------------------

    def _build_snippets_tab(self) -> None:
        tab = tk.Frame(self.notebook, padx=6, pady=6)
        self.notebook.add(tab, text="Snippets")
        tk.Label(
            tab,
            text="Pick a common task, read what it does, then Insert it at the cursor and adapt the commands.",
            font=FONT_UI,
            fg=TEXT_MUTED,
            wraplength=420,
            justify=tk.LEFT,
        ).pack(anchor=tk.W)
        self.snippet_list = tk.Listbox(tab, height=9, font=FONT_UI, activestyle="none", exportselection=False)
        for title, _desc, _body in SNIPPETS:
            self.snippet_list.insert(tk.END, title)
        self.snippet_list.pack(fill=tk.X, pady=(4, 4))
        self.snippet_list.bind("<<ListboxSelect>>", lambda _e: self._on_snippet())
        self.snippet_list.bind("<Double-Button-1>", lambda _e: self._insert_snippet())
        self.snippet_desc = tk.Label(tab, text="", font=FONT_UI, wraplength=420, justify=tk.LEFT, anchor=tk.W)
        self.snippet_desc.pack(fill=tk.X)
        self.snippet_preview = _readonly_text(tab, height=10, wrap=tk.NONE)
        self.snippet_preview.configure(bg=BG_CODE)
        self.snippet_preview.pack(fill=tk.BOTH, expand=True, pady=(4, 4))
        ttk.Button(tab, text="Insert at Cursor", command=self._insert_snippet).pack(anchor=tk.E)
        self.snippet_list.selection_set(0)
        self._on_snippet()

    def _on_snippet(self) -> None:
        sel = self.snippet_list.curselection()
        if not sel:
            return
        _title, desc, body = SNIPPETS[sel[0]]
        self.snippet_desc.configure(text=desc)
        _set_text(self.snippet_preview, body)

    def _insert_snippet(self) -> None:
        sel = self.snippet_list.curselection()
        if sel:
            self.insert_text(SNIPPETS[sel[0]][2])

    def _build_tester_tab(self, last_output: str) -> None:
        tab = tk.Frame(self.notebook, padx=6, pady=6)
        self.notebook.add(tab, text="Pattern Tester")
        tk.Label(
            tab,
            text=(
                "Paste real board output below (or use the last captured output), type a condition, and see "
                "whether @if / @until / @expect would match — before running anything."
            ),
            font=FONT_UI,
            fg=TEXT_MUTED,
            wraplength=420,
            justify=tk.LEFT,
        ).pack(anchor=tk.W)
        tk.Label(tab, text="Sample board output", font=FONT_UI_BOLD).pack(anchor=tk.W, pady=(4, 0))
        self.sample_text = tk.Text(tab, height=8, font=FONT_MONO, bd=1, relief=tk.SOLID, wrap=tk.NONE)
        self.sample_text.pack(fill=tk.BOTH, expand=True)
        self.sample_text.insert("1.0", last_output or "FW version v2.1.0\nTemp=41.5C\nstatus: READY\n> ")
        self.sample_text.bind("<KeyRelease>", lambda _e: self.test_pattern())

        row = tk.Frame(tab)
        row.pack(fill=tk.X, pady=(6, 0))
        tk.Label(row, text="Condition", font=FONT_UI_BOLD).pack(side=tk.LEFT)
        self.cond_var = tk.StringVar(value='contains "READY"')
        cond_entry = ttk.Entry(row, textvariable=self.cond_var, font=FONT_MONO)
        cond_entry.pack(side=tk.LEFT, fill=tk.X, expand=True, padx=(6, 0))
        cond_entry.bind("<KeyRelease>", lambda _e: self.test_pattern())
        self.timed_out_var = tk.BooleanVar(value=False)
        ttk.Checkbutton(
            tab, text="Pretend the command timed out", variable=self.timed_out_var, command=self.test_pattern
        ).pack(anchor=tk.W, pady=(4, 0))

        self.tester_result = tk.Label(tab, text="", font=FONT_UI_BOLD, anchor=tk.W, padx=6, pady=3)
        self.tester_result.pack(fill=tk.X, pady=(6, 2))
        self.tester_explain = _readonly_text(tab, height=4)
        self.tester_explain.pack(fill=tk.X)

        ins = tk.Frame(tab)
        ins.pack(fill=tk.X, pady=(6, 0))
        tk.Label(ins, text="Insert as:", font=FONT_UI).pack(side=tk.LEFT)
        for word in ("@if", "@until", "@expect"):
            ttk.Button(ins, text=word, width=8, command=lambda w=word: self._insert_condition(w)).pack(
                side=tk.LEFT, padx=(4, 0)
            )
        self.test_pattern()

    def test_pattern(self) -> bool | None:
        sample = self.sample_text.get("1.0", "end-1c")
        try:
            ok, lines = explain_condition(self.cond_var.get(), sample, self.timed_out_var.get())
        except ConditionError as exc:
            self.tester_result.configure(text=f"✗ Not a valid condition: {exc}", bg=AMBER_BG, fg=AMBER_FG)
            _set_text(self.tester_explain, "")
            return None
        if ok:
            self.tester_result.configure(text="✓ TRUE — this condition matches the sample", bg=GREEN_BG, fg=GREEN_FG)
        else:
            self.tester_result.configure(text="✗ false — no match in the sample", bg=RED_BG, fg=RED_FG)
        _set_text(self.tester_explain, "\n".join(lines))
        return ok

    def _insert_condition(self, directive: str) -> None:
        cond = self.cond_var.get().strip()
        if not cond:
            return
        if directive == "@if":
            self.insert_text(f"@if {cond}\n  \n@end\n")
        else:
            self.insert_text(f"{directive} {cond}\n")

    def _build_reference_tab(self) -> None:
        tab = tk.Frame(self.notebook, padx=6, pady=6)
        self.notebook.add(tab, text="Quick Reference")
        txt = _readonly_text(tab, wrap=tk.NONE)
        ys = ttk.Scrollbar(tab, orient=tk.VERTICAL, command=txt.yview)
        txt.configure(yscrollcommand=ys.set, bg=BG_SUBTLE)
        txt.pack(side=tk.LEFT, fill=tk.BOTH, expand=True)
        ys.pack(side=tk.RIGHT, fill=tk.Y)
        _set_text(txt, QUICK_REFERENCE)
