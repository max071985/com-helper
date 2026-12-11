"""Minimalistic COM port board-output logger and side-by-side diff UI."""

from __future__ import annotations

import ctypes
from pathlib import Path
import queue
import re
import sys
import threading
import tkinter as tk
from tkinter import filedialog, messagebox, simpledialog, ttk
from typing import Callable, Literal
import webbrowser

from diff_engine import (
    DiffOptions,
    DiffResult,
    compute_side_by_side_diff,
    format_unified_diff,
    split_log_lines,
)
from serial_manager import (
    COMMON_BAUDRATES,
    LINE_ENDING_MAP,
    PARITY_MAP,
    STOPBITS_MAP,
    SerialConfig,
    SerialManager,
    list_serial_ports,
)
from script_helper import (
    ScriptEditorDialog,
    open_guide,
    show_text_window,
)
from workflow_engine import (
    DEFAULT_WAIT_MS,
    RecordedSession,
    RunRecord,
    RunnerAction,
    ScriptError,
    SessionRecorder,
    Workflow,
    WorkflowRunner,
    WorkflowStep,
    WorkflowStore,
    WorkflowTestResult,
    carry_over_baselines,
    compile_program,
    describe_wait,
    describe_wait_long,
    evaluate_run,
    format_script_text,
    format_test_report,
    parse_script_text,
    script_matches_steps,
    step_depths,
    step_display_text,
)
from updater import (
    ALLOWED_WEB_HOSTS,
    APP_VERSION,
    RELEASES_PAGE_URL,
    ReleaseAsset,
    ReleaseInfo,
    UpdateCheckResult,
    UpdateError,
    UpdateSettings,
    UpdateSettingsStore,
    can_write_directory,
    check_for_updates,
    download_release_asset,
    extract_exe_from_zip,
    is_frozen_executable,
    launch_windows_self_update,
    safe_staging_subdir,
    validate_https_url,
)


BG_APP = "#F5F7FA"
BG_CARD = "#FFFFFF"
BG_SUBTLE = "#F8FAFC"
BORDER_COLOR = "#E2E8F0"
TEXT_PRIMARY = "#1E293B"
TEXT_MUTED = "#64748B"
ACCENT_BLUE = "#2563EB"
ACCENT_BLUE_HOVER = "#1D4ED8"
STATUS_GREEN = "#16A34A"
STATUS_RED = "#DC2626"
STATUS_AMBER = "#D97706"

DIFF_DELETE_BG = "#FEE2E2"
DIFF_INSERT_BG = "#DBEAFE"
DIFF_REPLACE_BG = "#FEF9C3"
DIFF_INLINE_BG = "#FDE047"
DIFF_PLACEHOLDER_BG = "#F8FAFC"
DIFF_SEPARATOR_BG = "#F1F5F9"
ACTIVE_HUNK_GUTTER_BG = "#DBEAFE"

FONT_UI = ("Segoe UI", 9)
FONT_UI_BOLD = ("Segoe UI", 9, "bold")
FONT_TITLE = ("Segoe UI", 10, "bold")
FONT_MONO = ("Consolas", 10)
FONT_MONO_BOLD = ("Consolas", 10, "bold")


def _resource_path(relative: str) -> Path:
    """Resolve a bundled resource path in both source and frozen PyInstaller runs."""
    base = Path(getattr(sys, "_MEIPASS", Path(__file__).resolve().parent))
    return base / relative


def _safe_filename_stem(name: str, fallback: str = "export") -> str:
    """Sanitize a user-supplied name into a safe filename stem."""
    cleaned = re.sub(r"[^A-Za-z0-9._-]", "_", (name or "").strip().lower())
    cleaned = cleaned.strip("._")
    return cleaned or fallback


def _enable_high_dpi() -> None:
    """Enable crisp DPI scaling and taskbar icon identity on Windows."""
    try:
        ctypes.windll.shcore.SetProcessDpiAwareness(1)
    except Exception:
        pass
    try:
        ctypes.windll.shell32.SetCurrentProcessExplicitAppUserModelID("COMBoardDiff.App.1")
    except Exception:
        pass


class BoardDiffApp:
    """Main Tkinter application for serial log capture and comparison."""

    def __init__(
        self,
        root: tk.Tk,
        serial_manager: SerialManager | None = None,
        workflow_store: WorkflowStore | None = None,
        update_settings_store: UpdateSettingsStore | None = None,
        update_checker: Callable[..., UpdateCheckResult] | None = None,
        asset_downloader: Callable[..., Path] | None = None,
    ) -> None:
        self.root = root
        self.serial = serial_manager or SerialManager()
        self.workflow_store = workflow_store or WorkflowStore()
        self.update_settings_store = update_settings_store or UpdateSettingsStore()
        self.update_settings: UpdateSettings = self._safe_load_update_settings()
        self._update_checker = update_checker or check_for_updates
        self._asset_downloader = asset_downloader or download_release_asset
        self._update_queue: queue.Queue[tuple[str, object]] = queue.Queue()
        self._update_check_in_progress = False
        self._update_download_in_progress = False
        self._update_cancel_event = threading.Event()
        self._last_update_result: UpdateCheckResult | None = None
        self._updates_dialog: tk.Toplevel | None = None
        self._update_silent_check = False

        self.good_log: str = ""
        self.test_log: str = ""
        self.active_slot: Literal["good", "test"] | None = None
        self._terminal_slot: Literal["good", "test"] | None = None

        self._port_map: dict[str, str] = {}
        self._syncing_scroll = False
        self._poll_job: str | None = None
        self._terminal_diff_job: str | None = None
        self._advanced_visible = False
        self._workflow_panel_visible = False

        self._diff_result: DiffResult | None = None
        self._current_hunk_pos: int = -1

        self.workflows: list[Workflow] = self._safe_load_workflows()
        self.selected_workflow_key: str | None = None
        self.recorder = SessionRecorder()
        self.recorded_session: RecordedSession | None = None
        self.runner = WorkflowRunner()
        self.last_test_result: WorkflowTestResult | None = None
        self._last_run_record: RunRecord | None = None
        self._last_tested_workflow: Workflow | None = None
        self._last_run_trace: list[str] = []
        self._script_editor: ScriptEditorDialog | None = None
        self._script_editor_target: str | None = None  # workflow id the open editor belongs to

        self._editing_steps: list[WorkflowStep] = []
        self._editing_script_text: str = ""
        self._editing_workflow_id: str | None = None
        self._workflow_label_map: dict[str, str] = {}
        self._cmd_history: dict[Literal["good", "test"], list[str]] = {"good": [], "test": []}
        self._cmd_history_idx: dict[Literal["good", "test"], int] = {"good": 0, "test": 0}

        self._configure_window()
        self._init_styles()
        self._init_vars()
        self._build_ui()
        self.refresh_ports()
        self._refresh_workflow_dropdown(select_key=self.workflows[0].id if self.workflows else None)
        self.refresh_diff()
        self._update_control_states()

        self.root.protocol("WM_DELETE_WINDOW", self.on_close)
        self._poll_job = self.root.after(40, self._poll_serial_queue)
        if self.update_settings.check_on_startup:
            self.root.after(1500, lambda: self.start_update_check(silent=True))

    def _safe_load_workflows(self) -> list[Workflow]:
        try:
            return self.workflow_store.load_all()
        except Exception:
            return []

    def _safe_load_update_settings(self) -> UpdateSettings:
        try:
            return self.update_settings_store.load()
        except Exception:
            return UpdateSettings()

    def _configure_window(self) -> None:
        self.root.title(f"COM Board Diff v{APP_VERSION}")
        self.root.geometry("1280x820")
        self.root.minsize(960, 620)
        self.root.configure(bg=BG_APP)
        icon_path = _resource_path("assets/app.ico")
        if icon_path.exists():
            try:
                self.root.iconbitmap(str(icon_path))
            except Exception:
                pass

    def _init_styles(self) -> None:
        style = ttk.Style(self.root)
        try:
            style.theme_use("clam")
        except tk.TclError:
            pass

        style.configure(".", font=FONT_UI, background=BG_APP, foreground=TEXT_PRIMARY)
        style.configure("TFrame", background=BG_APP)
        style.configure("Card.TFrame", background=BG_CARD)
        style.configure("TLabel", background=BG_APP, foreground=TEXT_PRIMARY)
        style.configure("Card.TLabel", background=BG_CARD, foreground=TEXT_PRIMARY)
        style.configure("Muted.TLabel", background=BG_APP, foreground=TEXT_MUTED)
        style.configure("CardMuted.TLabel", background=BG_CARD, foreground=TEXT_MUTED)
        style.configure("TCheckbutton", background=BG_APP, foreground=TEXT_PRIMARY)
        style.configure("Card.TCheckbutton", background=BG_CARD, foreground=TEXT_PRIMARY)

        style.configure(
            "TButton",
            font=FONT_UI,
            padding=(10, 4),
            background=BG_CARD,
            foreground=TEXT_PRIMARY,
            bordercolor=BORDER_COLOR,
        )
        style.map(
            "TButton",
            background=[("active", "#EFF6FF"), ("disabled", BG_SUBTLE)],
            foreground=[("disabled", "#94A3B8")],
        )

        style.configure(
            "Primary.TButton",
            font=FONT_UI_BOLD,
            padding=(12, 4),
            background=ACCENT_BLUE,
            foreground="#FFFFFF",
            bordercolor=ACCENT_BLUE,
        )
        style.map(
            "Primary.TButton",
            background=[("active", ACCENT_BLUE_HOVER), ("disabled", "#93C5FD")],
            foreground=[("disabled", "#FFFFFF")],
        )

        style.configure(
            "Record.TButton",
            font=FONT_UI_BOLD,
            padding=(10, 3),
            background="#FEF2F2",
            foreground=STATUS_RED,
            bordercolor="#FECACA",
        )
        style.map(
            "Record.TButton",
            background=[("active", "#FEE2E2")],
        )

        style.configure(
            "Recording.TButton",
            font=FONT_UI_BOLD,
            padding=(10, 3),
            background=STATUS_RED,
            foreground="#FFFFFF",
            bordercolor=STATUS_RED,
        )
        style.map(
            "Recording.TButton",
            background=[("active", "#B91C1C")],
        )

        style.configure(
            "Small.TButton",
            font=FONT_UI,
            padding=(7, 2),
            background=BG_SUBTLE,
            foreground=TEXT_PRIMARY,
            bordercolor=BORDER_COLOR,
        )

    def _init_vars(self) -> None:
        self.port_var = tk.StringVar()
        self.baud_var = tk.StringVar(value="115200")
        self.bytesize_var = tk.StringVar(value="8")
        self.parity_var = tk.StringVar(value="None")
        self.stopbits_var = tk.StringVar(value="1")
        self.flow_var = tk.StringVar(value="None")

        self.strip_ansi_var = tk.BooleanVar(value=True)
        self.diffs_only_var = tk.BooleanVar(value=False)
        self.ignore_ts_var = tk.BooleanVar(value=False)
        self.ignore_ws_var = tk.BooleanVar(value=False)

        self.status_var = tk.StringVar(value="Disconnected")
        self.verdict_var = tk.StringVar(value="Ready — capture or load two logs")
        self.hunk_pos_var = tk.StringVar(value="0/0")
        self.good_count_var = tk.StringVar(value="0 lines")
        self.test_count_var = tk.StringVar(value="0 lines")

        self.eol_var = tk.StringVar(value="CRLF (\\r\\n)")
        self.local_echo_var = tk.BooleanVar(value=False)

        self.workflow_select_var = tk.StringVar(value="")
        self.workflow_status_var = tk.StringVar(value="No workflow selected")
        self.wf_name_var = tk.StringVar(value="")
        self.wf_desc_var = tk.StringVar(value="")
        self.step_cmd_var = tk.StringVar(value="")
        self.step_wait_var = tk.StringVar(value=str(DEFAULT_WAIT_MS))
        self.step_note_var = tk.StringVar(value="")
        self.step_detail_title_var = tk.StringVar(
            value="Select a step to inspect expected vs actual output"
        )
        self.step_detail_badge_var = tk.StringVar(value="")
        self.good_rec_cmds_var = tk.StringVar(value="")
        self.test_rec_cmds_var = tk.StringVar(value="")

    def _build_ui(self) -> None:
        outer = tk.Frame(self.root, bg=BG_APP, padx=12, pady=10)
        outer.pack(fill=tk.BOTH, expand=True)

        self._build_connection_bar(outer)
        self._build_advanced_bar(outer)
        self._build_workflow_bar(outer)
        self._build_workflow_panel(outer)
        self._build_diff_bar(outer)
        self._build_panes(outer)

    def _build_connection_bar(self, parent: tk.Widget) -> None:
        card = tk.Frame(
            parent,
            bg=BG_CARD,
            highlightbackground=BORDER_COLOR,
            highlightthickness=1,
            padx=10,
            pady=8,
        )
        card.pack(fill=tk.X)
        self._conn_card = card

        ttk.Label(card, text="Port", style="Card.TLabel").pack(side=tk.LEFT, padx=(0, 6))
        self.port_combo = ttk.Combobox(
            card,
            textvariable=self.port_var,
            state="readonly",
            width=28,
        )
        self.port_combo.pack(side=tk.LEFT, padx=(0, 4))

        self.refresh_btn = ttk.Button(
            card,
            text="↻",
            width=3,
            style="Small.TButton",
            command=self.refresh_ports,
        )
        self.refresh_btn.pack(side=tk.LEFT, padx=(0, 12))

        ttk.Label(card, text="Baud", style="Card.TLabel").pack(side=tk.LEFT, padx=(0, 6))
        self.baud_combo = ttk.Combobox(
            card,
            textvariable=self.baud_var,
            values=[str(b) for b in COMMON_BAUDRATES],
            width=9,
        )
        self.baud_combo.pack(side=tk.LEFT, padx=(0, 10))

        self.serial_opts_btn = ttk.Button(
            card,
            text="Serial ▾",
            style="Small.TButton",
            command=self.toggle_advanced_serial,
        )
        self.serial_opts_btn.pack(side=tk.LEFT, padx=(0, 10))

        self.connect_btn = ttk.Button(
            card,
            text="Connect",
            style="Primary.TButton",
            command=self.toggle_connection,
        )
        self.connect_btn.pack(side=tk.LEFT)

        self.updates_btn = ttk.Button(
            card,
            text="Updates",
            style="Small.TButton",
            command=self.open_updates_dialog,
        )
        self.updates_btn.pack(side=tk.RIGHT, padx=(8, 0))

        status_wrap = tk.Frame(card, bg=BG_CARD)
        status_wrap.pack(side=tk.RIGHT, padx=(12, 0))
        self.status_dot = tk.Canvas(
            status_wrap, width=10, height=10, bg=BG_CARD, highlightthickness=0
        )
        self.status_dot.pack(side=tk.LEFT, padx=(0, 6))
        self._status_oval = self.status_dot.create_oval(1, 1, 9, 9, fill="#94A3B8", outline="")
        self.status_label = ttk.Label(
            status_wrap, textvariable=self.status_var, style="CardMuted.TLabel"
        )
        self.status_label.pack(side=tk.LEFT)

    def _build_advanced_bar(self, parent: tk.Widget) -> None:
        self.advanced_bar = tk.Frame(
            parent,
            bg=BG_SUBTLE,
            highlightbackground=BORDER_COLOR,
            highlightthickness=1,
            padx=10,
            pady=6,
        )

        ttk.Label(self.advanced_bar, text="Data bits", style="Muted.TLabel").pack(
            side=tk.LEFT, padx=(0, 4)
        )
        ttk.Combobox(
            self.advanced_bar,
            textvariable=self.bytesize_var,
            values=["8", "7", "6", "5"],
            state="readonly",
            width=3,
        ).pack(side=tk.LEFT, padx=(0, 12))

        ttk.Label(self.advanced_bar, text="Parity", style="Muted.TLabel").pack(
            side=tk.LEFT, padx=(0, 4)
        )
        ttk.Combobox(
            self.advanced_bar,
            textvariable=self.parity_var,
            values=list(PARITY_MAP.keys()),
            state="readonly",
            width=7,
        ).pack(side=tk.LEFT, padx=(0, 12))

        ttk.Label(self.advanced_bar, text="Stop bits", style="Muted.TLabel").pack(
            side=tk.LEFT, padx=(0, 4)
        )
        ttk.Combobox(
            self.advanced_bar,
            textvariable=self.stopbits_var,
            values=list(STOPBITS_MAP.keys()),
            state="readonly",
            width=4,
        ).pack(side=tk.LEFT, padx=(0, 12))

        ttk.Label(self.advanced_bar, text="Flow", style="Muted.TLabel").pack(
            side=tk.LEFT, padx=(0, 4)
        )
        ttk.Combobox(
            self.advanced_bar,
            textvariable=self.flow_var,
            values=["None", "RTS/CTS", "XON/XOFF"],
            state="readonly",
            width=9,
        ).pack(side=tk.LEFT, padx=(0, 14))

        ttk.Checkbutton(
            self.advanced_bar,
            text="Strip ANSI colors",
            variable=self.strip_ansi_var,
            command=self.refresh_diff,
        ).pack(side=tk.LEFT, padx=(0, 14))

        ttk.Label(self.advanced_bar, text="EOL", style="Muted.TLabel").pack(
            side=tk.LEFT, padx=(0, 4)
        )
        ttk.Combobox(
            self.advanced_bar,
            textvariable=self.eol_var,
            values=list(LINE_ENDING_MAP.keys()),
            state="readonly",
            width=12,
        ).pack(side=tk.LEFT, padx=(0, 12))

        ttk.Checkbutton(
            self.advanced_bar,
            text="Local echo",
            variable=self.local_echo_var,
        ).pack(side=tk.LEFT)

    def _build_workflow_bar(self, parent: tk.Widget) -> None:
        card = tk.Frame(
            parent,
            bg=BG_CARD,
            highlightbackground=BORDER_COLOR,
            highlightthickness=1,
            padx=10,
            pady=6,
        )
        card.pack(fill=tk.X, pady=(6, 0))
        self._workflow_bar = card

        ttk.Label(card, text="Workflow", style="Card.TLabel").pack(side=tk.LEFT, padx=(0, 6))
        self.workflow_combo = ttk.Combobox(
            card,
            textvariable=self.workflow_select_var,
            state="readonly",
            width=28,
        )
        self.workflow_combo.pack(side=tk.LEFT, padx=(0, 6))
        self.workflow_combo.bind("<<ComboboxSelected>>", lambda _e: self._on_workflow_selected())

        self.workflow_panel_btn = ttk.Button(
            card,
            text="Steps ▾",
            style="Small.TButton",
            command=self.toggle_workflow_panel,
        )
        self.workflow_panel_btn.pack(side=tk.LEFT, padx=(0, 4))

        self.guide_btn = ttk.Button(
            card,
            text="? Scripting Guide",
            style="Small.TButton",
            command=lambda: self.open_scripting_guide(),
        )
        self.guide_btn.pack(side=tk.LEFT, padx=(0, 4))

        self.new_workflow_btn = ttk.Button(
            card,
            text="+ New",
            style="Small.TButton",
            command=self.new_workflow,
        )
        self.new_workflow_btn.pack(side=tk.LEFT, padx=(0, 4))

        self.save_recorded_btn = ttk.Button(
            card,
            text="Save Recorded…",
            style="Small.TButton",
            command=self.save_recorded_as_workflow,
        )
        self.save_recorded_btn.pack(side=tk.LEFT, padx=(0, 10))

        self.run_good_btn = ttk.Button(
            card,
            text="▶ Run on Good",
            style="Small.TButton",
            command=lambda: self.run_selected_workflow("baseline"),
        )
        self.run_good_btn.pack(side=tk.LEFT, padx=(0, 4))

        self.run_test_btn = ttk.Button(
            card,
            text="▶ Run Test (DUT)",
            style="Primary.TButton",
            command=lambda: self.run_selected_workflow("test"),
        )
        self.run_test_btn.pack(side=tk.LEFT, padx=(0, 4))

        self.stop_run_btn = ttk.Button(
            card,
            text="■ Stop",
            style="Recording.TButton",
            command=self.stop_workflow_run,
        )
        self.stop_run_btn.pack(side=tk.LEFT)

        self.workflow_status_lbl = tk.Label(
            card,
            textvariable=self.workflow_status_var,
            font=FONT_UI_BOLD,
            bg="#E2E8F0",
            fg=TEXT_PRIMARY,
            padx=10,
            pady=2,
        )
        self.workflow_status_lbl.pack(side=tk.RIGHT)

    def _build_workflow_panel(self, parent: tk.Widget) -> None:
        panel = tk.Frame(
            parent,
            bg=BG_SUBTLE,
            highlightbackground=BORDER_COLOR,
            highlightthickness=1,
            padx=10,
            pady=8,
        )
        self.workflow_panel = panel

        paned = ttk.PanedWindow(panel, orient=tk.HORIZONTAL)
        paned.pack(fill=tk.BOTH, expand=True)

        left = tk.Frame(paned, bg=BG_SUBTLE, padx=4)
        right = tk.Frame(paned, bg=BG_SUBTLE, padx=4)
        paned.add(left, weight=3)
        paned.add(right, weight=2)

        # Left: Workflow metadata + commands tree + step editor
        meta_row = tk.Frame(left, bg=BG_SUBTLE)
        meta_row.pack(fill=tk.X, pady=(0, 6))
        ttk.Label(meta_row, text="Name", style="Muted.TLabel").pack(side=tk.LEFT, padx=(0, 4))
        self.wf_name_entry = ttk.Entry(meta_row, textvariable=self.wf_name_var, width=24)
        self.wf_name_entry.pack(side=tk.LEFT, padx=(0, 6))

        ttk.Button(
            meta_row, text="Save", style="Small.TButton", command=self.save_current_workflow
        ).pack(side=tk.LEFT, padx=(0, 4))
        ttk.Button(
            meta_row, text="Delete", style="Small.TButton", command=self.delete_current_workflow
        ).pack(side=tk.LEFT, padx=(0, 4))
        ttk.Button(
            meta_row, text="Import…", style="Small.TButton", command=self.import_workflow_file
        ).pack(side=tk.LEFT, padx=(0, 4))
        ttk.Button(
            meta_row, text="Export…", style="Small.TButton", command=self.export_workflow_file
        ).pack(side=tk.LEFT, padx=(0, 4))
        ttk.Button(
            meta_row, text="Script Editor…", style="Small.TButton", command=self.open_script_editor
        ).pack(side=tk.LEFT)

        tree_wrap = tk.Frame(left, bg=BG_CARD)
        tree_wrap.pack(fill=tk.BOTH, expand=True)

        cols = ("num", "command", "wait", "baseline", "status")
        self.steps_tree = ttk.Treeview(
            tree_wrap,
            columns=cols,
            show="headings",
            height=6,
            selectmode="browse",
        )
        self.steps_tree.heading("num", text="#")
        self.steps_tree.heading("command", text="Command")
        self.steps_tree.heading("wait", text="Wait")
        self.steps_tree.heading("baseline", text="Baseline")
        self.steps_tree.heading("status", text="Test")

        self.steps_tree.column("num", width=36, anchor=tk.CENTER, stretch=False)
        self.steps_tree.column("command", width=260, anchor=tk.W, stretch=True)
        self.steps_tree.column("wait", width=120, anchor=tk.CENTER, stretch=False)
        self.steps_tree.column("baseline", width=85, anchor=tk.CENTER, stretch=False)
        self.steps_tree.column("status", width=80, anchor=tk.CENTER, stretch=False)

        self.steps_tree.tag_configure("step_pass", background="#DCFCE7", foreground="#166534")
        self.steps_tree.tag_configure("step_fail", background="#FEE2E2", foreground="#991B1B")
        self.steps_tree.tag_configure("step_run", background="#DBEAFE", foreground="#1D4ED8")
        self.steps_tree.tag_configure("step_skip", background="#F1F5F9", foreground="#94A3B8")
        self.steps_tree.tag_configure("step_control", foreground="#1D4ED8")
        self.steps_tree.bind("<<TreeviewSelect>>", lambda _e: self._on_step_selected())

        tree_scroll = ttk.Scrollbar(tree_wrap, orient=tk.VERTICAL, command=self.steps_tree.yview)
        self.steps_tree.configure(yscrollcommand=tree_scroll.set)
        self.steps_tree.pack(side=tk.LEFT, fill=tk.BOTH, expand=True)
        tree_scroll.pack(side=tk.RIGHT, fill=tk.Y)

        editor_row = tk.Frame(left, bg=BG_SUBTLE, pady=6)
        editor_row.pack(fill=tk.X)
        ttk.Label(editor_row, text="Cmd", style="Muted.TLabel").pack(side=tk.LEFT, padx=(0, 4))
        self.step_cmd_entry = ttk.Entry(
            editor_row, textvariable=self.step_cmd_var, font=FONT_MONO, width=24
        )
        self.step_cmd_entry.pack(side=tk.LEFT, fill=tk.X, expand=True, padx=(0, 6))
        self.step_cmd_entry.bind("<Return>", lambda _e: self.add_step())

        ttk.Label(editor_row, text="Wait(ms)", style="Muted.TLabel").pack(side=tk.LEFT, padx=(0, 4))
        self.step_wait_entry = ttk.Entry(editor_row, textvariable=self.step_wait_var, width=6)
        self.step_wait_entry.pack(side=tk.LEFT, padx=(0, 6))

        ttk.Label(editor_row, text="Note", style="Muted.TLabel").pack(side=tk.LEFT, padx=(0, 4))
        self.step_note_entry = ttk.Entry(editor_row, textvariable=self.step_note_var, width=12)
        self.step_note_entry.pack(side=tk.LEFT, padx=(0, 6))

        ttk.Button(editor_row, text="+ Add", style="Small.TButton", command=self.add_step).pack(
            side=tk.LEFT, padx=(0, 2)
        )
        ttk.Button(
            editor_row, text="Update", style="Small.TButton", command=self.update_selected_step
        ).pack(side=tk.LEFT, padx=(0, 2))
        ttk.Button(
            editor_row, text="Remove", style="Small.TButton", command=self.remove_selected_step
        ).pack(side=tk.LEFT, padx=(0, 2))
        ttk.Button(
            editor_row, text="↑", width=3, style="Small.TButton", command=lambda: self.move_selected_step(-1)
        ).pack(side=tk.LEFT, padx=(0, 2))
        ttk.Button(
            editor_row, text="↓", width=3, style="Small.TButton", command=lambda: self.move_selected_step(1)
        ).pack(side=tk.LEFT)

        # Right: Step Unit Test Inspector
        insp_hdr = tk.Frame(right, bg=BG_SUBTLE)
        insp_hdr.pack(fill=tk.X, pady=(0, 4))
        ttk.Label(
            insp_hdr, textvariable=self.step_detail_title_var, style="Muted.TLabel"
        ).pack(side=tk.LEFT)

        self.export_report_btn = ttk.Button(
            insp_hdr,
            text="Export Report…",
            style="Small.TButton",
            command=self.export_test_report,
        )
        self.export_report_btn.pack(side=tk.RIGHT)

        self.trace_btn = ttk.Button(
            insp_hdr,
            text="Run Trace…",
            style="Small.TButton",
            command=self.show_run_trace,
        )
        self.trace_btn.pack(side=tk.RIGHT, padx=(0, 4))

        self.step_detail_badge_lbl = tk.Label(
            insp_hdr,
            textvariable=self.step_detail_badge_var,
            font=FONT_UI_BOLD,
            bg=BG_SUBTLE,
            fg=TEXT_PRIMARY,
            padx=6,
            pady=1,
        )
        self.step_detail_badge_lbl.pack(side=tk.RIGHT, padx=(0, 6))

        ttk.Label(right, text="Expected (Known-Good)", style="Muted.TLabel").pack(anchor=tk.W)
        self.step_expected_text = tk.Text(
            right,
            height=4,
            font=FONT_MONO,
            bg=BG_CARD,
            fg=TEXT_PRIMARY,
            bd=1,
            relief=tk.SOLID,
            wrap=tk.NONE,
            state=tk.DISABLED,
        )
        self.step_expected_text.pack(fill=tk.BOTH, expand=True, pady=(2, 4))
        self._configure_diff_tags(self.step_expected_text)

        ttk.Label(right, text="Actual (Test Board)", style="Muted.TLabel").pack(anchor=tk.W)
        self.step_actual_text = tk.Text(
            right,
            height=4,
            font=FONT_MONO,
            bg=BG_CARD,
            fg=TEXT_PRIMARY,
            bd=1,
            relief=tk.SOLID,
            wrap=tk.NONE,
            state=tk.DISABLED,
        )
        self.step_actual_text.pack(fill=tk.BOTH, expand=True, pady=(2, 0))
        self._configure_diff_tags(self.step_actual_text)

    def _build_diff_bar(self, parent: tk.Widget) -> None:
        bar = tk.Frame(parent, bg=BG_APP, pady=8)
        bar.pack(fill=tk.X)
        self._diff_bar = bar

        left = tk.Frame(bar, bg=BG_APP)
        left.pack(side=tk.LEFT, fill=tk.X)

        self.verdict_label = tk.Label(
            left,
            textvariable=self.verdict_var,
            font=FONT_UI_BOLD,
            bg="#E2E8F0",
            fg=TEXT_PRIMARY,
            padx=10,
            pady=3,
        )
        self.verdict_label.pack(side=tk.LEFT, padx=(0, 10))

        self.stats_frame = tk.Frame(left, bg=BG_APP)
        self.stats_frame.pack(side=tk.LEFT)
        self.changed_lbl = self._make_stat_chip(self.stats_frame, DIFF_INLINE_BG, "Changed: 0")
        self.missing_lbl = self._make_stat_chip(self.stats_frame, "#FCA5A5", "Missing: 0")
        self.extra_lbl = self._make_stat_chip(self.stats_frame, "#93C5FD", "Extra: 0")

        right = tk.Frame(bar, bg=BG_APP)
        right.pack(side=tk.RIGHT)

        self.prev_diff_btn = ttk.Button(
            right, text="▲", width=3, style="Small.TButton", command=self.prev_hunk
        )
        self.prev_diff_btn.pack(side=tk.LEFT, padx=(0, 2))

        self.next_diff_btn = ttk.Button(
            right, text="▼", width=3, style="Small.TButton", command=self.next_hunk
        )
        self.next_diff_btn.pack(side=tk.LEFT, padx=(0, 6))

        ttk.Label(right, textvariable=self.hunk_pos_var, style="Muted.TLabel", width=5).pack(
            side=tk.LEFT, padx=(0, 10)
        )

        ttk.Checkbutton(
            right,
            text="Diffs only",
            variable=self.diffs_only_var,
            command=self.refresh_diff,
        ).pack(side=tk.LEFT, padx=(0, 10))

        ttk.Checkbutton(
            right,
            text="Ignore timestamps",
            variable=self.ignore_ts_var,
            command=self.refresh_diff,
        ).pack(side=tk.LEFT, padx=(0, 10))

        ttk.Checkbutton(
            right,
            text="Ignore whitespace",
            variable=self.ignore_ws_var,
            command=self.refresh_diff,
        ).pack(side=tk.LEFT, padx=(0, 10))

        self.export_btn = ttk.Button(
            right,
            text="Export Diff…",
            style="Small.TButton",
            command=self.export_diff,
        )
        self.export_btn.pack(side=tk.LEFT)

    def _make_stat_chip(self, parent: tk.Widget, dot_color: str, text: str) -> tk.Label:
        chip = tk.Frame(parent, bg=BG_APP)
        chip.pack(side=tk.LEFT, padx=(0, 10))
        dot = tk.Canvas(chip, width=9, height=9, bg=BG_APP, highlightthickness=0)
        dot.pack(side=tk.LEFT, padx=(0, 4))
        dot.create_oval(1, 1, 8, 8, fill=dot_color, outline="")
        lbl = tk.Label(chip, text=text, font=FONT_UI, bg=BG_APP, fg=TEXT_MUTED)
        lbl.pack(side=tk.LEFT)
        return lbl

    def _build_panes(self, parent: tk.Widget) -> None:
        workspace = tk.Frame(parent, bg=BG_APP)
        workspace.pack(fill=tk.BOTH, expand=True)

        self.shared_vscroll = ttk.Scrollbar(workspace, orient=tk.VERTICAL, command=self._on_vscroll)
        self.shared_vscroll.pack(side=tk.RIGHT, fill=tk.Y, padx=(4, 0))

        paned = ttk.PanedWindow(workspace, orient=tk.HORIZONTAL)
        paned.pack(side=tk.LEFT, fill=tk.BOTH, expand=True)

        good_widgets = self._build_log_card(
            paned,
            slot="good",
            title="1. Known-Good Board",
            subtitle="Reference",
            count_var=self.good_count_var,
        )
        test_widgets = self._build_log_card(
            paned,
            slot="test",
            title="2. Test Board",
            subtitle="Device Under Test",
            count_var=self.test_count_var,
        )

        (
            self.good_card,
            self.good_record_btn,
            self.good_gutter,
            self.good_text,
            self.good_cli_entry,
            self.good_send_btn,
        ) = good_widgets
        (
            self.test_card,
            self.test_record_btn,
            self.test_gutter,
            self.test_text,
            self.test_cli_entry,
            self.test_send_btn,
        ) = test_widgets

        paned.add(self.good_card, weight=1)
        paned.add(self.test_card, weight=1)

    def _build_log_card(
        self,
        parent: tk.Widget,
        slot: Literal["good", "test"],
        title: str,
        subtitle: str,
        count_var: tk.StringVar,
    ) -> tuple[tk.Frame, ttk.Button, tk.Text, tk.Text, ttk.Entry, ttk.Button]:
        card = tk.Frame(
            parent,
            bg=BG_CARD,
            highlightbackground=BORDER_COLOR,
            highlightthickness=1,
        )

        header = tk.Frame(card, bg=BG_CARD, padx=10, pady=8)
        header.pack(fill=tk.X)

        title_wrap = tk.Frame(header, bg=BG_CARD)
        title_wrap.pack(side=tk.LEFT)
        tk.Label(
            title_wrap, text=title, font=FONT_TITLE, bg=BG_CARD, fg=TEXT_PRIMARY
        ).pack(side=tk.LEFT)
        tk.Label(
            title_wrap, text=f"  ·  {subtitle}", font=FONT_UI, bg=BG_CARD, fg=TEXT_MUTED
        ).pack(side=tk.LEFT)

        actions = tk.Frame(header, bg=BG_CARD)
        actions.pack(side=tk.RIGHT)

        ttk.Label(actions, textvariable=count_var, style="CardMuted.TLabel").pack(
            side=tk.LEFT, padx=(0, 10)
        )

        record_btn = ttk.Button(
            actions,
            text="● Record",
            style="Record.TButton",
            command=lambda s=slot: self.toggle_capture(s),
        )
        record_btn.pack(side=tk.LEFT, padx=(0, 6))

        ttk.Button(
            actions,
            text="Load",
            style="Small.TButton",
            command=lambda s=slot: self.load_log(s),
        ).pack(side=tk.LEFT, padx=(0, 4))

        ttk.Button(
            actions,
            text="Save",
            style="Small.TButton",
            command=lambda s=slot: self.save_log(s),
        ).pack(side=tk.LEFT, padx=(0, 4))

        ttk.Button(
            actions,
            text="Clear",
            style="Small.TButton",
            command=lambda s=slot: self.clear_log(s),
        ).pack(side=tk.LEFT)

        tk.Frame(card, bg=BORDER_COLOR, height=1).pack(fill=tk.X)

        body = tk.Frame(card, bg=BG_CARD)
        body.pack(fill=tk.BOTH, expand=True)

        gutter = tk.Text(
            body,
            width=5,
            padx=6,
            pady=4,
            font=FONT_MONO,
            bg=BG_SUBTLE,
            fg="#94A3B8",
            bd=0,
            highlightthickness=0,
            wrap=tk.NONE,
            state=tk.DISABLED,
            takefocus=0,
            cursor="arrow",
        )
        gutter.pack(side=tk.LEFT, fill=tk.Y)
        gutter.tag_configure("gutter_right", justify=tk.RIGHT)
        gutter.tag_configure("active_hunk", background=ACTIVE_HUNK_GUTTER_BG, foreground=ACCENT_BLUE_HOVER)

        tk.Frame(body, bg=BORDER_COLOR, width=1).pack(side=tk.LEFT, fill=tk.Y)

        text_wrap = tk.Frame(body, bg=BG_CARD)
        text_wrap.pack(side=tk.LEFT, fill=tk.BOTH, expand=True)

        text = tk.Text(
            text_wrap,
            padx=8,
            pady=4,
            font=FONT_MONO,
            bg=BG_CARD,
            fg=TEXT_PRIMARY,
            bd=0,
            highlightthickness=0,
            wrap=tk.NONE,
            state=tk.DISABLED,
            selectbackground="#BFDBFE",
            selectforeground=TEXT_PRIMARY,
        )
        hscroll = ttk.Scrollbar(text_wrap, orient=tk.HORIZONTAL, command=text.xview)
        text.configure(
            xscrollcommand=hscroll.set,
            yscrollcommand=self._on_text_yscroll,
        )
        gutter.configure(yscrollcommand=self._on_text_yscroll)

        hscroll.pack(side=tk.BOTTOM, fill=tk.X)
        text.pack(side=tk.TOP, fill=tk.BOTH, expand=True)

        self._configure_diff_tags(text)
        self._bind_scroll_and_menu(gutter, text, slot)

        tk.Frame(card, bg=BORDER_COLOR, height=1).pack(fill=tk.X)
        cli_bar = tk.Frame(card, bg=BG_SUBTLE, padx=8, pady=6)
        cli_bar.pack(fill=tk.X)

        tk.Label(cli_bar, text=">", font=FONT_MONO_BOLD, bg=BG_SUBTLE, fg=TEXT_MUTED).pack(
            side=tk.LEFT, padx=(0, 6)
        )
        cli_entry = ttk.Entry(cli_bar, font=FONT_MONO)
        cli_entry.pack(side=tk.LEFT, fill=tk.X, expand=True, padx=(0, 6))
        cli_entry.bind("<Return>", lambda _e, s=slot: self._on_cli_return(s))
        cli_entry.bind("<Up>", lambda _e, s=slot: self._navigate_history(s, -1))
        cli_entry.bind("<Down>", lambda _e, s=slot: self._navigate_history(s, 1))

        send_btn = ttk.Button(
            cli_bar,
            text="Send",
            style="Small.TButton",
            command=lambda s=slot: self.send_board_command(s),
        )
        send_btn.pack(side=tk.LEFT)

        rec_var = self.good_rec_cmds_var if slot == "good" else self.test_rec_cmds_var
        tk.Label(
            cli_bar,
            textvariable=rec_var,
            font=FONT_UI_BOLD,
            bg=BG_SUBTLE,
            fg=STATUS_RED,
        ).pack(side=tk.LEFT, padx=(6, 0))

        return card, record_btn, gutter, text, cli_entry, send_btn

    def _configure_diff_tags(self, widget: tk.Text) -> None:
        widget.tag_configure("delete_row", background=DIFF_DELETE_BG)
        widget.tag_configure("insert_row", background=DIFF_INSERT_BG)
        widget.tag_configure("replace_row", background=DIFF_REPLACE_BG)
        widget.tag_configure("inline_diff", background=DIFF_INLINE_BG, font=FONT_MONO_BOLD)
        widget.tag_configure("placeholder_row", background=DIFF_PLACEHOLDER_BG, foreground="#CBD5E1")
        widget.tag_configure(
            "separator_row",
            background=DIFF_SEPARATOR_BG,
            foreground="#94A3B8",
            justify=tk.CENTER,
        )

    def _bind_scroll_and_menu(
        self, gutter: tk.Text, text: tk.Text, slot: Literal["good", "test"]
    ) -> None:
        for widget in (gutter, text):
            widget.bind("<MouseWheel>", self._on_mousewheel)

        menu = tk.Menu(text, tearoff=0)
        menu.add_command(label="Copy Selection", command=lambda w=text: self._copy_selection(w))
        menu.add_command(label="Paste Log", command=lambda s=slot: self._paste_into_slot(s))
        menu.add_separator()
        menu.add_command(label="Load from File…", command=lambda s=slot: self.load_log(s))
        menu.add_command(label="Save Log…", command=lambda s=slot: self.save_log(s))
        menu.add_command(label="Clear Log", command=lambda s=slot: self.clear_log(s))

        text.bind("<Button-3>", lambda e, m=menu: m.tk_popup(e.x_root, e.y_root))

    def _all_scroll_widgets(self) -> tuple[tk.Text, tk.Text, tk.Text, tk.Text]:
        return (self.good_gutter, self.good_text, self.test_gutter, self.test_text)

    def _on_vscroll(self, *args: str) -> None:
        if self._syncing_scroll:
            return
        self._syncing_scroll = True
        try:
            for widget in self._all_scroll_widgets():
                widget.yview(*args)
        finally:
            self._syncing_scroll = False

    def _on_text_yscroll(self, first: str, last: str) -> None:
        self.shared_vscroll.set(first, last)
        if self._syncing_scroll:
            return
        self._syncing_scroll = True
        try:
            for widget in self._all_scroll_widgets():
                widget.yview_moveto(first)
        finally:
            self._syncing_scroll = False

    def _on_mousewheel(self, event: tk.Event) -> str:
        delta = -1 * int(event.delta / 120) if event.delta else 0
        if delta:
            self._on_vscroll("scroll", str(delta), "units")
        return "break"

    def _copy_selection(self, widget: tk.Text) -> None:
        try:
            selected = widget.get(tk.SEL_FIRST, tk.SEL_LAST)
        except tk.TclError:
            return
        self.root.clipboard_clear()
        self.root.clipboard_append(selected)

    def _paste_into_slot(self, slot: Literal["good", "test"]) -> None:
        try:
            content = self.root.clipboard_get()
        except tk.TclError:
            return
        if self.active_slot == slot:
            self.stop_capture()
        if slot == "good":
            self.good_log = content
        else:
            self.test_log = content
        self.refresh_diff()

    def toggle_advanced_serial(self) -> None:
        if self._advanced_visible:
            self.advanced_bar.pack_forget()
            self.serial_opts_btn.configure(text="Serial ▾")
            self._advanced_visible = False
        else:
            self.advanced_bar.pack(fill=tk.X, after=self._conn_card, pady=(4, 0))
            self.serial_opts_btn.configure(text="Serial ▴")
            self._advanced_visible = True

    def refresh_ports(self) -> None:
        ports = list_serial_ports()
        self._port_map = {label: device for device, label in ports}
        labels = [label for _, label in ports]
        current = self.port_var.get()
        self.port_combo["values"] = labels
        if current in self._port_map:
            return
        if labels:
            self.port_var.set(labels[0])
        else:
            self.port_var.set("")

    def _build_serial_config(self) -> SerialConfig:
        label = self.port_var.get().strip()
        port = self._port_map.get(label, label)
        if not port:
            raise ValueError("Select a COM port first.")

        try:
            baud = int(self.baud_var.get().strip())
            if baud <= 0:
                raise ValueError
        except ValueError as exc:
            raise ValueError("Baud rate must be a positive integer.") from exc

        flow = self.flow_var.get()
        return SerialConfig(
            port=port,
            baudrate=baud,
            bytesize=int(self.bytesize_var.get()),
            parity=PARITY_MAP.get(self.parity_var.get(), "N"),
            stopbits=STOPBITS_MAP.get(self.stopbits_var.get(), 1.0),
            rtscts=(flow == "RTS/CTS"),
            xonxoff=(flow == "XON/XOFF"),
        )

    def toggle_connection(self) -> None:
        if self.serial.is_connected:
            self.disconnect_serial()
        else:
            self.connect_serial()

    def connect_serial(self) -> bool:
        try:
            config = self._build_serial_config()
            self.serial.connect(config)
        except Exception as exc:
            self._set_status(f"Connection failed: {exc}", STATUS_RED)
            self._update_control_states()
            return False

        self.connect_btn.configure(text="Disconnect")
        self._set_status(f"Connected to {config.port} @ {config.baudrate}", STATUS_GREEN)
        self._update_control_states()
        return True

    def disconnect_serial(self) -> None:
        if self.runner.is_running:
            self._abort_workflow("Disconnected by user")
        if self.active_slot is not None:
            self.stop_capture()
        self.serial.disconnect()
        self.connect_btn.configure(text="Connect")
        self._set_status("Disconnected", "#94A3B8")
        self._update_control_states()

    def _set_status(self, text: str, dot_color: str) -> None:
        self.status_var.set(text)
        self.status_dot.itemconfig(self._status_oval, fill=dot_color)

    def toggle_capture(self, slot: Literal["good", "test"]) -> None:
        if self.active_slot == slot:
            self.stop_capture()
        else:
            self.start_capture(slot)

    def start_capture(self, slot: Literal["good", "test"]) -> None:
        if self.runner.is_running:
            return
        if self.active_slot is not None:
            self.stop_capture()

        if not self.serial.is_connected:
            if not self.port_var.get().strip():
                self.refresh_ports()
            if not self.connect_serial():
                return

        self._terminal_slot = None
        self.recorder.start(line_ending=self._current_eol())
        self.good_rec_cmds_var.set("")
        self.test_rec_cmds_var.set("")

        if slot == "good":
            self.good_log = ""
            self.good_record_btn.configure(text="■ Stop", style="Recording.TButton")
            self._render_raw_pane(self.good_gutter, self.good_text, "", self.good_count_var)
            label = "Known-Good Board"
        else:
            self.test_log = ""
            self.test_record_btn.configure(text="■ Stop", style="Recording.TButton")
            self._render_raw_pane(self.test_gutter, self.test_text, "", self.test_count_var)
            label = "Test Board"

        self.active_slot = slot
        cfg = self.serial.current_config
        port_info = f" on {cfg.port}" if cfg else ""
        self._set_status(f"Recording {label}{port_info}…", STATUS_RED)
        self._update_control_states()

    def stop_capture(self) -> None:
        if self.active_slot is None:
            return
        self.active_slot = None
        self.good_record_btn.configure(text="● Record", style="Record.TButton")
        self.test_record_btn.configure(text="● Record", style="Record.TButton")
        self.good_rec_cmds_var.set("")
        self.test_rec_cmds_var.set("")

        session = self.recorder.stop()
        if session.steps:
            self.recorded_session = session
            self._refresh_workflow_dropdown(select_key="__recorded__")
            self._update_workflow_status(
                f"Recorded {len(session.steps)} cmd(s) — ready to replay or save",
                "#DBEAFE",
                "#1E40AF",
            )

        if self.serial.is_connected and self.serial.current_config:
            cfg = self.serial.current_config
            self._set_status(f"Connected to {cfg.port} @ {cfg.baudrate}", STATUS_GREEN)
        else:
            self._set_status("Disconnected", "#94A3B8")

        self.refresh_diff()
        self._update_control_states()

    def _poll_serial_queue(self) -> None:
        events = self.serial.drain_events()
        for kind, payload in events:
            if kind == "data":
                self._handle_serial_data(payload)
            elif kind == "disconnected":
                self._handle_serial_disconnect(f"Port disconnected ({payload})")
            elif kind == "error":
                self._handle_serial_disconnect(f"Serial error: {payload}")

        if self.runner.is_running:
            action = self.runner.tick()
            self._handle_runner_action(action)

        self._poll_update_queue()
        self._poll_job = self.root.after(40, self._poll_serial_queue)

    def _handle_serial_data(self, chunk: str) -> None:
        if self.runner.is_running:
            self.runner.feed_output(chunk)
            if self.runner.mode == "baseline":
                self.good_log += chunk
                self._render_raw_pane(
                    self.good_gutter,
                    self.good_text,
                    self.good_log,
                    self.good_count_var,
                    scroll_end=True,
                )
            else:
                self.test_log += chunk
                self._render_raw_pane(
                    self.test_gutter,
                    self.test_text,
                    self.test_log,
                    self.test_count_var,
                    scroll_end=True,
                )
            return

        if self.active_slot == "good":
            self.good_log += chunk
            self.recorder.record_output(chunk)
            self._render_raw_pane(
                self.good_gutter,
                self.good_text,
                self.good_log,
                self.good_count_var,
                scroll_end=True,
            )
        elif self.active_slot == "test":
            self.test_log += chunk
            self.recorder.record_output(chunk)
            self._render_raw_pane(
                self.test_gutter,
                self.test_text,
                self.test_log,
                self.test_count_var,
                scroll_end=True,
            )
        elif self._terminal_slot == "good":
            self.good_log += chunk
            self._render_raw_pane(
                self.good_gutter,
                self.good_text,
                self.good_log,
                self.good_count_var,
                scroll_end=True,
            )
            self._schedule_terminal_diff()
        elif self._terminal_slot == "test":
            self.test_log += chunk
            self._render_raw_pane(
                self.test_gutter,
                self.test_text,
                self.test_log,
                self.test_count_var,
                scroll_end=True,
            )
            self._schedule_terminal_diff()

    def _schedule_terminal_diff(self) -> None:
        if not self.good_log or not self.test_log:
            return
        if self._terminal_diff_job is not None:
            try:
                self.root.after_cancel(self._terminal_diff_job)
            except Exception:
                pass
        self._terminal_diff_job = self.root.after(300, self._run_terminal_diff)

    def _run_terminal_diff(self) -> None:
        self._terminal_diff_job = None
        if self.active_slot is None and not self.runner.is_running:
            self.refresh_diff()

    def _handle_serial_disconnect(self, message: str) -> None:
        if self.runner.is_running:
            self._abort_workflow(message)
        if self.active_slot is not None:
            self.stop_capture()
        self.connect_btn.configure(text="Connect")
        self._set_status(message, STATUS_AMBER)
        self._update_control_states()

    def _current_eol(self) -> str:
        return LINE_ENDING_MAP.get(self.eol_var.get(), "\r\n")

    def _update_control_states(self) -> None:
        connected = self.serial.is_connected
        running = self.runner.is_running
        has_steps = len(self._get_active_workflow_steps()) > 0

        good_cli_ok = connected and not running and self.active_slot != "test"
        test_cli_ok = connected and not running and self.active_slot != "good"

        self.good_cli_entry.configure(state=tk.NORMAL if good_cli_ok else tk.DISABLED)
        self.good_send_btn.configure(state=tk.NORMAL if good_cli_ok else tk.DISABLED)
        self.test_cli_entry.configure(state=tk.NORMAL if test_cli_ok else tk.DISABLED)
        self.test_send_btn.configure(state=tk.NORMAL if test_cli_ok else tk.DISABLED)

        can_run = connected and not running and self.active_slot is None and has_steps
        self.run_good_btn.configure(state=tk.NORMAL if can_run else tk.DISABLED)
        self.run_test_btn.configure(state=tk.NORMAL if can_run else tk.DISABLED)
        self.stop_run_btn.configure(state=tk.NORMAL if running else tk.DISABLED)

        has_recorded = self.recorded_session is not None and bool(self.recorded_session.steps)
        self.save_recorded_btn.configure(state=tk.NORMAL if has_recorded else tk.DISABLED)
        self.export_report_btn.configure(
            state=tk.NORMAL if self.last_test_result is not None else tk.DISABLED
        )
        self.trace_btn.configure(state=tk.NORMAL if self._last_run_trace else tk.DISABLED)

    def _on_cli_return(self, slot: Literal["good", "test"]) -> str:
        self.send_board_command(slot)
        return "break"

    def _navigate_history(self, slot: Literal["good", "test"], delta: int) -> str:
        history = self._cmd_history[slot]
        if not history:
            return "break"
        idx = max(0, min(self._cmd_history_idx[slot] + delta, len(history)))
        self._cmd_history_idx[slot] = idx
        entry = self.good_cli_entry if slot == "good" else self.test_cli_entry
        if str(entry.cget("state")) == tk.DISABLED:
            return "break"
        entry.delete(0, tk.END)
        if idx < len(history):
            entry.insert(0, history[idx])
        return "break"

    def send_board_command(self, slot: Literal["good", "test"]) -> bool:
        if not self.serial.is_connected or self.runner.is_running:
            self._update_control_states()
            return False
        if self.active_slot is not None and self.active_slot != slot:
            self._update_control_states()
            return False

        entry = self.good_cli_entry if slot == "good" else self.test_cli_entry
        cmd = entry.get().rstrip("\r\n")
        eol = self._current_eol()

        try:
            self.serial.send_command(cmd, line_ending=eol)
        except Exception as exc:
            self._handle_serial_disconnect(f"Write failed ({exc})")
            return False

        entry.delete(0, tk.END)
        if cmd:
            hist = self._cmd_history[slot]
            if not hist or hist[-1] != cmd:
                hist.append(cmd)
            self._cmd_history_idx[slot] = len(hist)

        if self.local_echo_var.get():
            echo_line = f"> {cmd}\n"
            if slot == "good":
                self.good_log += echo_line
                self._render_raw_pane(
                    self.good_gutter, self.good_text, self.good_log, self.good_count_var, scroll_end=True
                )
            else:
                self.test_log += echo_line
                self._render_raw_pane(
                    self.test_gutter, self.test_text, self.test_log, self.test_count_var, scroll_end=True
                )

        if self.active_slot == slot and self.recorder.is_recording:
            self.recorder.record_command(cmd, line_ending=eol)
            rec_text = f"● {self.recorder.command_count} cmd(s)"
            if slot == "good":
                self.good_rec_cmds_var.set(rec_text)
            else:
                self.test_rec_cmds_var.set(rec_text)
        elif self.active_slot is None:
            self._terminal_slot = slot

        cfg = self.serial.current_config
        port_info = f" to {cfg.port}" if cfg else ""
        preview = cmd if cmd else "<Enter>"
        self._set_status(f"Sent `{preview}`{port_info}", STATUS_GREEN)
        return True

    def _render_raw_pane(
        self,
        gutter: tk.Text,
        text_widget: tk.Text,
        raw_text: str,
        count_var: tk.StringVar,
        scroll_end: bool = False,
    ) -> None:
        lines = split_log_lines(raw_text, strip_ansi_codes=self.strip_ansi_var.get())
        count_var.set(f"{len(lines)} line" + ("" if len(lines) == 1 else "s"))

        gutter.configure(state=tk.NORMAL)
        text_widget.configure(state=tk.NORMAL)
        gutter.delete("1.0", tk.END)
        text_widget.delete("1.0", tk.END)

        if lines:
            gutter.insert("1.0", "\n".join(str(i) for i in range(1, len(lines) + 1)), "gutter_right")
            text_widget.insert("1.0", "\n".join(lines))

        gutter.configure(state=tk.DISABLED)
        text_widget.configure(state=tk.DISABLED)

        if scroll_end:
            gutter.yview_moveto(1.0)
            text_widget.yview_moveto(1.0)

    def _get_diff_options(self) -> DiffOptions:
        return DiffOptions(
            strip_ansi=self.strip_ansi_var.get(),
            ignore_whitespace=self.ignore_ws_var.get(),
            ignore_timestamps=self.ignore_ts_var.get(),
            diffs_only=self.diffs_only_var.get(),
        )

    def refresh_diff(self) -> None:
        opts = self._get_diff_options()
        good_lines_raw = split_log_lines(self.good_log, strip_ansi_codes=opts.strip_ansi)
        test_lines_raw = split_log_lines(self.test_log, strip_ansi_codes=opts.strip_ansi)
        self.good_count_var.set(
            f"{len(good_lines_raw)} line" + ("" if len(good_lines_raw) == 1 else "s")
        )
        self.test_count_var.set(
            f"{len(test_lines_raw)} line" + ("" if len(test_lines_raw) == 1 else "s")
        )

        # If only one side has data, render clean raw logs instead of flagging every line as a diff.
        if not good_lines_raw or not test_lines_raw:
            self._diff_result = None
            self._current_hunk_pos = -1
            self._render_raw_pane(self.good_gutter, self.good_text, self.good_log, self.good_count_var)
            self._render_raw_pane(self.test_gutter, self.test_text, self.test_log, self.test_count_var)

            if not good_lines_raw and not test_lines_raw:
                self._set_verdict("Ready — capture or load two logs", "#E2E8F0", TEXT_PRIMARY)
            elif good_lines_raw:
                self._set_verdict("Waiting for Test Board log", "#FEF3C7", "#92400E")
            else:
                self._set_verdict("Waiting for Known-Good log", "#FEF3C7", "#92400E")

            self.changed_lbl.configure(text="Changed: 0")
            self.missing_lbl.configure(text="Missing: 0")
            self.extra_lbl.configure(text="Extra: 0")
            self._update_hunk_controls()
            return

        result = compute_side_by_side_diff(self.good_log, self.test_log, opts)
        self._diff_result = result
        self._current_hunk_pos = 0 if result.hunk_indices else -1

        self._render_aligned_diff(result)
        self._update_summary(result)
        self._update_hunk_controls()

        if (
            self._last_tested_workflow is not None
            and self._last_run_record is not None
            and not self.runner.is_running
        ):
            # Re-evaluate from the full run record so timeouts / @expect / @fail errors survive.
            self.last_test_result = evaluate_run(
                self._last_tested_workflow,
                self._last_run_record,
                options=opts,
            )
            self._apply_test_result_to_ui(self.last_test_result, auto_select=False)

    def _render_aligned_diff(self, result: DiffResult) -> None:
        for w in self._all_scroll_widgets():
            w.configure(state=tk.NORMAL)
            w.delete("1.0", tk.END)

        for idx, row in enumerate(result.rows):
            if idx > 0:
                for w in self._all_scroll_widgets():
                    w.insert(tk.END, "\n")

            line_no = idx + 1
            if row.is_separator:
                self.good_gutter.insert(tk.END, "·", ("gutter_right",))
                self.test_gutter.insert(tk.END, "·", ("gutter_right",))
                self.good_text.insert(tk.END, row.good_text, ("separator_row",))
                self.test_text.insert(tk.END, row.test_text, ("separator_row",))
                continue

            g_num = str(row.good_lineno) if row.good_lineno is not None else ""
            t_num = str(row.test_lineno) if row.test_lineno is not None else ""
            self.good_gutter.insert(tk.END, g_num, ("gutter_right",))
            self.test_gutter.insert(tk.END, t_num, ("gutter_right",))

            if row.kind == "equal":
                self.good_text.insert(tk.END, row.good_text)
                self.test_text.insert(tk.END, row.test_text)
            elif row.kind == "delete":
                self.good_text.insert(tk.END, row.good_text, ("delete_row",))
                self.test_text.insert(tk.END, " ", ("placeholder_row",))
            elif row.kind == "insert":
                self.good_text.insert(tk.END, " ", ("placeholder_row",))
                self.test_text.insert(tk.END, row.test_text, ("insert_row",))
            elif row.kind == "replace":
                self.good_text.insert(tk.END, row.good_text, ("replace_row",))
                self.test_text.insert(tk.END, row.test_text, ("replace_row",))
                for start, end in row.good_spans:
                    self.good_text.tag_add(
                        "inline_diff", f"{line_no}.{start}", f"{line_no}.{end}"
                    )
                for start, end in row.test_spans:
                    self.test_text.tag_add(
                        "inline_diff", f"{line_no}.{start}", f"{line_no}.{end}"
                    )

        for w in self._all_scroll_widgets():
            w.configure(state=tk.DISABLED)

        self._highlight_active_hunk()

    def _set_verdict(self, text: str, bg: str, fg: str) -> None:
        self.verdict_var.set(text)
        self.verdict_label.configure(bg=bg, fg=fg)

    def _update_summary(self, result: DiffResult) -> None:
        stats = result.stats
        self.changed_lbl.configure(text=f"Changed: {stats.changed_lines}")
        self.missing_lbl.configure(text=f"Missing: {stats.missing_lines}")
        self.extra_lbl.configure(text=f"Extra: {stats.extra_lines}")

        total_diffs = stats.changed_lines + stats.missing_lines + stats.extra_lines
        if stats.is_identical:
            self._set_verdict("✓ Identical", "#DCFCE7", "#166534")
        else:
            noun = "difference" if total_diffs == 1 else "differences"
            self._set_verdict(f"{total_diffs} {noun}", "#FEE2E2", "#991B1B")

    def _update_hunk_controls(self) -> None:
        hunks = self._diff_result.hunk_indices if self._diff_result else []
        if not hunks:
            self.hunk_pos_var.set("0/0")
            self.prev_diff_btn.configure(state=tk.DISABLED)
            self.next_diff_btn.configure(state=tk.DISABLED)
            return

        self.prev_diff_btn.configure(state=tk.NORMAL)
        self.next_diff_btn.configure(state=tk.NORMAL)
        pos = max(0, min(self._current_hunk_pos, len(hunks) - 1))
        self._current_hunk_pos = pos
        self.hunk_pos_var.set(f"{pos + 1}/{len(hunks)}")

    def _highlight_active_hunk(self) -> None:
        for gutter in (self.good_gutter, self.test_gutter):
            gutter.tag_remove("active_hunk", "1.0", tk.END)

        if not self._diff_result or not self._diff_result.hunk_indices:
            return
        if self._current_hunk_pos < 0 or self._current_hunk_pos >= len(self._diff_result.hunk_indices):
            return

        row_idx = self._diff_result.hunk_indices[self._current_hunk_pos]
        line_no = row_idx + 1
        for gutter in (self.good_gutter, self.test_gutter):
            gutter.tag_add("active_hunk", f"{line_no}.0", f"{line_no}.end")

    def _jump_to_hunk(self, pos: int) -> None:
        if not self._diff_result or not self._diff_result.hunk_indices:
            return
        hunks = self._diff_result.hunk_indices
        self._current_hunk_pos = pos % len(hunks)
        row_idx = hunks[self._current_hunk_pos]
        line_no = row_idx + 1

        self._syncing_scroll = True
        try:
            for w in self._all_scroll_widgets():
                w.see(f"{line_no}.0")
            first, last = self.good_text.yview()
            self.shared_vscroll.set(str(first), str(last))
            for w in self._all_scroll_widgets():
                w.yview_moveto(str(first))
        finally:
            self._syncing_scroll = False

        self._highlight_active_hunk()
        self._update_hunk_controls()

    def prev_hunk(self) -> None:
        if self._diff_result and self._diff_result.hunk_indices:
            self._jump_to_hunk(self._current_hunk_pos - 1)

    def next_hunk(self) -> None:
        if self._diff_result and self._diff_result.hunk_indices:
            self._jump_to_hunk(self._current_hunk_pos + 1)

    def load_log(self, slot: Literal["good", "test"]) -> None:
        path = filedialog.askopenfilename(
            title="Load Board Log",
            filetypes=[("Log / Text files", "*.log *.txt"), ("All files", "*.*")],
        )
        if not path:
            return
        try:
            content = Path(path).read_text(encoding="utf-8", errors="replace")
        except OSError as exc:
            messagebox.showerror("Load Failed", f"Could not read file:\n{exc}")
            return

        if self.active_slot == slot:
            self.stop_capture()

        if slot == "good":
            self.good_log = content
        else:
            self.test_log = content
        self.refresh_diff()

    def save_log(self, slot: Literal["good", "test"]) -> None:
        content = self.good_log if slot == "good" else self.test_log
        default_name = "known_good_board.log" if slot == "good" else "test_board.log"
        path = filedialog.asksaveasfilename(
            title="Save Board Log",
            initialfile=default_name,
            defaultextension=".log",
            filetypes=[("Log files", "*.log"), ("Text files", "*.txt"), ("All files", "*.*")],
        )
        if not path:
            return
        try:
            Path(path).write_text(content, encoding="utf-8")
        except OSError as exc:
            messagebox.showerror("Save Failed", f"Could not write file:\n{exc}")

    def clear_log(self, slot: Literal["good", "test"]) -> None:
        if self.active_slot == slot:
            self.stop_capture()
        if slot == "good":
            self.good_log = ""
        else:
            self.test_log = ""
        self.refresh_diff()

    def export_diff(self) -> None:
        if not self.good_log and not self.test_log:
            messagebox.showinfo("Nothing to Export", "Capture or load board logs first.")
            return
        path = filedialog.asksaveasfilename(
            title="Export Diff Report",
            initialfile="board_diff.diff",
            defaultextension=".diff",
            filetypes=[("Diff files", "*.diff *.patch"), ("Text files", "*.txt"), ("All files", "*.*")],
        )
        if not path:
            return
        report = format_unified_diff(
            self.good_log,
            self.test_log,
            options=self._get_diff_options(),
        )
        try:
            Path(path).write_text(report, encoding="utf-8")
        except OSError as exc:
            messagebox.showerror("Export Failed", f"Could not write diff file:\n{exc}")

    # ------------------------------------------------------------------
    # Workflows, Script Builder, Recording/Replay & Unit Tests
    # ------------------------------------------------------------------

    def toggle_workflow_panel(self) -> None:
        if self._workflow_panel_visible:
            self.workflow_panel.pack_forget()
            self.workflow_panel_btn.configure(text="Steps ▾")
            self._workflow_panel_visible = False
        else:
            self.workflow_panel.pack(fill=tk.X, after=self._workflow_bar, pady=(4, 0))
            self.workflow_panel_btn.configure(text="Steps ▴")
            self._workflow_panel_visible = True

    def _find_saved_workflow(self, wf_id: str | None) -> Workflow | None:
        if not wf_id:
            return None
        for wf in self.workflows:
            if wf.id == wf_id:
                return wf
        return None

    def _get_active_workflow_steps(self) -> list[WorkflowStep]:
        return list(self._editing_steps)

    def _refresh_workflow_dropdown(self, select_key: str | None = None) -> None:
        self._workflow_label_map = {}
        labels: list[str] = []

        if self.recorded_session is not None and self.recorded_session.steps:
            rec_label = f"(Recorded Session — {len(self.recorded_session.steps)} cmds)"
            self._workflow_label_map[rec_label] = "__recorded__"
            labels.append(rec_label)

        for wf in self.workflows:
            tag = " [Baseline]" if wf.has_baseline else ""
            lbl = f"{wf.name} ({len(wf.steps)} cmds){tag}"
            # Ensure unique combobox label if duplicate names exist
            if lbl in self._workflow_label_map:
                lbl = f"{lbl} [{wf.id[:4]}]"
            self._workflow_label_map[lbl] = wf.id
            labels.append(lbl)

        self.workflow_combo["values"] = labels

        target_key = select_key if select_key is not None else self.selected_workflow_key
        chosen_label = ""
        if target_key is not None:
            for lbl, key in self._workflow_label_map.items():
                if key == target_key:
                    chosen_label = lbl
                    break
        if not chosen_label and labels:
            chosen_label = labels[0]
            target_key = self._workflow_label_map[chosen_label]

        self.workflow_select_var.set(chosen_label)
        self.selected_workflow_key = target_key if chosen_label else None
        self._load_selected_into_editor()

    def _on_workflow_selected(self) -> None:
        lbl = self.workflow_select_var.get()
        self.selected_workflow_key = self._workflow_label_map.get(lbl)
        self._load_selected_into_editor()
        self._update_control_states()

    def _load_selected_into_editor(self) -> None:
        self.last_test_result = None
        self._last_run_record = None
        self._last_tested_workflow = None

        if self.selected_workflow_key == "__recorded__" and self.recorded_session is not None:
            self._editing_workflow_id = None
            self.wf_name_var.set("Recorded Workflow")
            self.wf_desc_var.set("")
            self._editing_steps = [s.copy() for s in self.recorded_session.steps]
            self._editing_script_text = ""
            self._update_workflow_status(
                f"Recorded ({len(self._editing_steps)} steps)", "#DBEAFE", "#1E40AF"
            )
        else:
            wf = self._find_saved_workflow(self.selected_workflow_key)
            if wf is not None:
                self._editing_workflow_id = wf.id
                self.wf_name_var.set(wf.name)
                self.wf_desc_var.set(wf.description)
                self._editing_steps = [s.copy() for s in wf.steps]
                self._editing_script_text = wf.script_text
                if wf.has_baseline:
                    self._update_workflow_status(
                        f"Baseline ready ({len(wf.steps)} steps)", "#E2E8F0", TEXT_PRIMARY
                    )
                else:
                    self._update_workflow_status(
                        f"No baseline ({len(wf.steps)} steps)", "#FEF3C7", "#92400E"
                    )
            else:
                self._editing_workflow_id = None
                self.wf_name_var.set("")
                self.wf_desc_var.set("")
                self._editing_steps = []
                self._editing_script_text = ""
                self._update_workflow_status("No workflow selected", "#E2E8F0", TEXT_PRIMARY)

        self._refresh_steps_tree()
        self._clear_step_inspector()
        self._update_control_states()

    def _update_workflow_status(self, text: str, bg: str, fg: str) -> None:
        self.workflow_status_var.set(text)
        self.workflow_status_lbl.configure(bg=bg, fg=fg)

    def _refresh_steps_tree(self, active_step_idx: int | None = None) -> None:
        for item in self.steps_tree.get_children():
            self.steps_tree.delete(item)

        step_results = self.last_test_result.step_results if self.last_test_result else None
        depths = step_depths(self._editing_steps)
        for idx, step in enumerate(self._editing_steps):
            if step.is_command:
                has_exp = "Yes" if step.expected_output else "—"
                if not step.compare:
                    has_exp = "not compared"
                status_txt = "—"
                tag: tuple[str, ...] = ()
            else:
                has_exp = ""
                status_txt = ""
                tag = ("step_control",)
            if active_step_idx is not None and idx == active_step_idx:
                status_txt = "RUN"
                tag = ("step_run",)
            elif step_results is not None and idx < len(step_results):
                res = step_results[idx]
                if res.skipped:
                    if step.is_command:
                        status_txt = "SKIP"
                        tag = ("step_skip",)
                elif res.counted:
                    status_txt = "PASS" if res.passed else "FAIL"
                    tag = ("step_pass",) if res.passed else ("step_fail",)

            label = "\u2003" * (2 * depths[idx]) + step_display_text(step)
            self.steps_tree.insert(
                "",
                tk.END,
                iid=str(idx),
                values=(idx + 1, label, describe_wait(step), has_exp, status_txt),
                tags=tag,
            )

    def _get_selected_step_index(self) -> int | None:
        sel = self.steps_tree.selection()
        if not sel:
            return None
        try:
            idx = int(sel[0])
        except ValueError:
            return None
        if 0 <= idx < len(self._editing_steps):
            return idx
        return None

    def _on_step_selected(self) -> None:
        idx = self._get_selected_step_index()
        if idx is None:
            return
        step = self._editing_steps[idx]
        self.step_cmd_var.set(step_display_text(step))
        self.step_wait_var.set(str(step.wait_ms))
        self.step_note_var.set(step.note)

        res = None
        if self.last_test_result is not None and idx < len(self.last_test_result.step_results):
            res = self.last_test_result.step_results[idx]

        if not step.is_command:
            self._render_control_inspector(idx, step, res)
            return
        if res is not None and res.skipped:
            self._render_step_inspector(
                step_display_text(step),
                step.expected_output,
                "",
                None,
                None,
                badge=("SKIPPED — not run (branch not taken)", "#F1F5F9", "#475569"),
                wait_info=describe_wait_long(step),
            )
        elif res is not None:
            self._render_step_inspector(
                res.command,
                res.expected_output,
                res.actual_output,
                res.passed,
                res.error,
                wait_info=describe_wait_long(step),
                compared=res.compared,
            )
        else:
            self._render_step_inspector(
                step_display_text(step),
                step.expected_output,
                "",
                None,
                None,
                wait_info=describe_wait_long(step),
            )

    def _render_control_inspector(self, idx: int, step: WorkflowStep, res) -> None:
        explain = {
            "if": "Runs the lines below it only if the condition is true for the most recent command's output.",
            "elif": "Checked only when every condition above it in the same @if block was false.",
            "else": "Runs when no @if / @elif condition in the block was true.",
            "end": "Closes the nearest open @if or @repeat block.",
            "repeat": "Runs the lines up to its @end the given number of times (leave early with @break).",
            "break": "Leaves the innermost @repeat loop immediately.",
            "sleep": "Pauses (in milliseconds) without sending anything.",
            "log": "Writes this message into the run trace.",
            "fail": "Marks the run as FAILED with this message and stops it.",
            "stop": "Ends the run early. Steps after it are reported as skipped, not failed.",
        }.get(step.kind, "")
        detail = explain
        if step.kind in ("if", "elif"):
            detail += f"\n\nCondition: {step.arg}"
        badge: tuple[str, str, str] = ("Control step", "#E2E8F0", TEXT_PRIMARY)
        if res is not None:
            if res.skipped:
                badge = ("Not reached", "#F1F5F9", "#475569")
            elif step.kind == "fail":
                badge = (f"FAIL ({res.error})", "#FEE2E2", "#991B1B")
            else:
                badge = ("Reached", "#DBEAFE", "#1E40AF")
        self._render_step_inspector(
            f"{idx + 1}: {step_display_text(step)}", detail, "", None, None, badge=badge
        )

    def _clear_step_inspector(self) -> None:
        self.step_detail_title_var.set("Select a step to inspect expected vs actual output")
        self.step_detail_badge_var.set("")
        self.step_detail_badge_lbl.configure(bg=BG_SUBTLE, fg=TEXT_PRIMARY)
        for widget in (self.step_expected_text, self.step_actual_text):
            widget.configure(state=tk.NORMAL)
            widget.delete("1.0", tk.END)
            widget.configure(state=tk.DISABLED)

    def _render_step_inspector(
        self,
        command: str,
        expected: str,
        actual: str,
        passed: bool | None,
        error: str | None,
        badge: tuple[str, str, str] | None = None,
        wait_info: str = "",
        compared: bool = True,
    ) -> None:
        title = f"Step: `{command}`"
        if wait_info:
            title += f"  ·  {wait_info}"
        self.step_detail_title_var.set(title)
        if badge is not None:
            self.step_detail_badge_var.set(badge[0])
            self.step_detail_badge_lbl.configure(bg=badge[1], fg=badge[2])
            passed = None
        elif passed is True:
            self.step_detail_badge_var.set("PASS" if compared else "PASS (checks only)")
            self.step_detail_badge_lbl.configure(bg="#DCFCE7", fg="#166534")
        elif passed is False:
            self.step_detail_badge_var.set("FAIL" if not error else f"FAIL ({error})")
            self.step_detail_badge_lbl.configure(bg="#FEE2E2", fg="#991B1B")
        else:
            self.step_detail_badge_var.set("Baseline" if expected else "No baseline")
            self.step_detail_badge_lbl.configure(bg="#E2E8F0", fg=TEXT_PRIMARY)

        for widget in (self.step_expected_text, self.step_actual_text):
            widget.configure(state=tk.NORMAL)
            widget.delete("1.0", tk.END)

        if passed is not None:
            diff_res = compute_side_by_side_diff(expected, actual, self._get_diff_options())
            for r_idx, row in enumerate(diff_res.rows):
                if r_idx > 0:
                    self.step_expected_text.insert(tk.END, "\n")
                    self.step_actual_text.insert(tk.END, "\n")
                line_no = r_idx + 1
                if row.kind == "equal":
                    self.step_expected_text.insert(tk.END, row.good_text)
                    self.step_actual_text.insert(tk.END, row.test_text)
                elif row.kind == "delete":
                    self.step_expected_text.insert(tk.END, row.good_text, ("delete_row",))
                    self.step_actual_text.insert(tk.END, " ", ("placeholder_row",))
                elif row.kind == "insert":
                    self.step_expected_text.insert(tk.END, " ", ("placeholder_row",))
                    self.step_actual_text.insert(tk.END, row.test_text, ("insert_row",))
                elif row.kind == "replace":
                    self.step_expected_text.insert(tk.END, row.good_text, ("replace_row",))
                    self.step_actual_text.insert(tk.END, row.test_text, ("replace_row",))
                    for start, end in row.good_spans:
                        self.step_expected_text.tag_add(
                            "inline_diff", f"{line_no}.{start}", f"{line_no}.{end}"
                        )
                    for start, end in row.test_spans:
                        self.step_actual_text.tag_add(
                            "inline_diff", f"{line_no}.{start}", f"{line_no}.{end}"
                        )
        else:
            self.step_expected_text.insert("1.0", expected)
            self.step_actual_text.insert("1.0", actual)

        self.step_expected_text.configure(state=tk.DISABLED)
        self.step_actual_text.configure(state=tk.DISABLED)

    def _parse_wait_ms(self) -> int:
        try:
            val = int(self.step_wait_var.get().strip() or str(DEFAULT_WAIT_MS))
            if val < 0:
                raise ValueError
            return val
        except ValueError:
            messagebox.showwarning("Invalid Wait Time", "Wait (ms) must be a non-negative integer.")
            return DEFAULT_WAIT_MS

    def _parse_step_entry(self) -> WorkflowStep | None:
        """Build a step from the Cmd / Wait / Note fields (Cmd may be a single @directive line)."""
        cmd = self.step_cmd_var.get().rstrip("\r\n")
        if not cmd:
            return None
        note = self.step_note_var.get().strip()
        if cmd.lstrip().startswith("@"):
            try:
                parsed = parse_script_text(cmd.strip(), validate_blocks=False)
            except ValueError as exc:
                messagebox.showwarning(
                    "Invalid Step",
                    f"{exc}\n\nOptions such as @until, @timeout or @expect belong under a command: "
                    "use Script Editor… to add them.",
                )
                return None
            if len(parsed) != 1:
                return None
            step = parsed[0]
            if step.is_command:
                step.wait_ms = self._parse_wait_ms()
            step.note = note
            step.has_baseline = False if step.is_command else None
            return step
        return WorkflowStep(command=cmd, wait_ms=self._parse_wait_ms(), note=note, has_baseline=False)

    def add_step(self) -> None:
        step = self._parse_step_entry()
        if step is None:
            return
        self._editing_steps.append(step)
        self.step_cmd_var.set("")
        self.step_note_var.set("")
        self._refresh_steps_tree()
        last_iid = str(len(self._editing_steps) - 1)
        self.steps_tree.selection_set(last_iid)
        self._update_control_states()

    def update_selected_step(self) -> None:
        idx = self._get_selected_step_index()
        if idx is None:
            return
        new = self._parse_step_entry()
        if new is None:
            return
        old = self._editing_steps[idx]
        if new.is_command and old.is_command:
            same_cmd = old.command == new.command
            updated = old.copy(
                command=new.command,
                wait_ms=new.wait_ms,
                note=new.note,
                line_ending=new.line_ending if new.line_ending is not None else old.line_ending,
                expected_output=old.expected_output if same_cmd else "",
                has_baseline=old.has_baseline if same_cmd else False,
            )
        else:
            updated = new
        self._editing_steps[idx] = updated
        self._refresh_steps_tree()
        self.steps_tree.selection_set(str(idx))
        self._update_control_states()

    def remove_selected_step(self) -> None:
        idx = self._get_selected_step_index()
        if idx is None:
            return
        del self._editing_steps[idx]
        self._refresh_steps_tree()
        self._clear_step_inspector()
        self._update_control_states()

    def move_selected_step(self, delta: int) -> None:
        idx = self._get_selected_step_index()
        if idx is None:
            return
        target = idx + delta
        if not (0 <= target < len(self._editing_steps)):
            return
        self._editing_steps[idx], self._editing_steps[target] = (
            self._editing_steps[target],
            self._editing_steps[idx],
        )
        self._refresh_steps_tree()
        self.steps_tree.selection_set(str(target))

    def new_workflow(self) -> None:
        self._editing_workflow_id = None
        self.selected_workflow_key = None
        self.workflow_select_var.set("")
        self.wf_name_var.set("New Custom Workflow")
        self.wf_desc_var.set("")
        self._editing_steps = []
        self._editing_script_text = ""
        self.last_test_result = None
        self._last_run_record = None
        self._last_tested_workflow = None
        self._refresh_steps_tree()
        self._clear_step_inspector()
        self._update_workflow_status("Editing new workflow", "#E2E8F0", TEXT_PRIMARY)
        if not self._workflow_panel_visible:
            self.toggle_workflow_panel()
        self._update_control_states()

    def save_recorded_as_workflow(self, name: str | None = None) -> Workflow | None:
        if self.recorded_session is None or not self.recorded_session.steps:
            messagebox.showinfo(
                "No Recorded Commands",
                "Record a session while sending CLI commands first.",
            )
            return None

        wf_name = name
        if wf_name is None:
            wf_name = simpledialog.askstring(
                "Save Custom Workflow",
                "Enter a name for this workflow:",
                initialvalue="Custom Board Check",
                parent=self.root,
            )
        if not wf_name or not wf_name.strip():
            return None

        wf = self.recorded_session.to_workflow(name=wf_name.strip())
        self.workflows = self.workflow_store.upsert(wf)
        self._refresh_workflow_dropdown(select_key=wf.id)
        if not self._workflow_panel_visible:
            self.toggle_workflow_panel()
        self._set_status(f"Saved workflow '{wf.name}' ({len(wf.steps)} cmds)", STATUS_GREEN)
        return wf

    def _workflow_from_editor(
        self, wf_id: str, name: str, created_at: str | None = None, description: str = ""
    ) -> Workflow:
        steps = [s.copy() for s in self._editing_steps]
        script_text = self._editing_script_text
        if script_text and not script_matches_steps(script_text, steps):
            script_text = ""  # steps were edited in the table since; the text is stale
        wf = Workflow(
            id=wf_id,
            name=name,
            steps=steps,
            description=description,
            line_ending=self._current_eol(),
            known_good_log="".join(s.expected_output for s in steps),
            baseline_captured=any(
                bool(s.expected_output) or (s.is_command and s.has_baseline is True) for s in steps
            ),
            script_text=script_text,
        )
        if created_at is not None:
            wf.created_at = created_at
        return wf

    def save_current_workflow(self) -> Workflow | None:
        name = self.wf_name_var.get().strip()
        if not name:
            messagebox.showwarning("Missing Name", "Please enter a workflow name.")
            return None
        if not self._editing_steps:
            messagebox.showwarning("Empty Workflow", "Add at least one command step before saving.")
            return None
        try:
            compile_program(self._editing_steps)
        except ScriptError as exc:
            if not messagebox.askyesno(
                "Script Has Errors",
                f"{self._describe_script_error(exc)}\n\nThe workflow cannot run until this is fixed. "
                "Save anyway?",
            ):
                return None

        pre_save_id = self._editing_workflow_id
        existing = self._find_saved_workflow(self._editing_workflow_id)
        if existing is not None:
            wf = self._workflow_from_editor(
                existing.id, name, created_at=existing.created_at, description=self.wf_desc_var.get().strip()
            )
        else:
            import uuid

            wf = self._workflow_from_editor(
                uuid.uuid4().hex[:12], name, description=self.wf_desc_var.get().strip()
            )

        self.workflows = self.workflow_store.upsert(wf)
        if self._script_editor_target == pre_save_id:
            # A first save gives a new workflow its id; an open Script Editor still belongs to it.
            self._script_editor_target = wf.id
        self._refresh_workflow_dropdown(select_key=wf.id)
        self._set_status(f"Saved workflow '{wf.name}'", STATUS_GREEN)
        return wf

    def _describe_script_error(self, exc: ScriptError) -> str:
        if exc.step_index is not None and 0 <= exc.step_index < len(self._editing_steps):
            shown = step_display_text(self._editing_steps[exc.step_index])
            return f"Step {exc.step_index + 1} ({shown}): {exc.message}"
        return str(exc)

    def delete_current_workflow(self) -> None:
        if not self._editing_workflow_id:
            return
        wf = self._find_saved_workflow(self._editing_workflow_id)
        if wf is None:
            return
        if not messagebox.askyesno("Delete Workflow", f"Delete workflow '{wf.name}'?"):
            return
        self.workflows = self.workflow_store.delete(wf.id)
        self._refresh_workflow_dropdown(
            select_key=self.workflows[0].id if self.workflows else None
        )

    def import_workflow_file(self) -> None:
        path = filedialog.askopenfilename(
            title="Import Workflow",
            filetypes=[("Workflow JSON", "*.json"), ("All files", "*.*")],
        )
        if not path:
            return
        try:
            wf = self.workflow_store.import_workflow(Path(path))
        except Exception as exc:
            messagebox.showerror("Import Failed", f"Could not import workflow:\n{exc}")
            return
        self.workflows = self.workflow_store.upsert(wf)
        self._refresh_workflow_dropdown(select_key=wf.id)
        if not self._workflow_panel_visible:
            self.toggle_workflow_panel()

    def export_workflow_file(self) -> None:
        wf = self._build_workflow_for_run()
        if wf is None:
            messagebox.showinfo("Nothing to Export", "Create or select a workflow first.")
            return
        path = filedialog.asksaveasfilename(
            title="Export Workflow",
            initialfile=f"{_safe_filename_stem(wf.name, 'workflow')}.json",
            defaultextension=".json",
            filetypes=[("Workflow JSON", "*.json"), ("All files", "*.*")],
        )
        if not path:
            return
        try:
            self.workflow_store.export_workflow(wf, Path(path))
        except OSError as exc:
            messagebox.showerror("Export Failed", f"Could not export workflow:\n{exc}")

    def open_script_editor(self) -> ScriptEditorDialog:
        editor = self._script_editor
        if editor is not None and editor.win.winfo_exists():
            editor.win.lift()
            editor.text.focus_set()
            return editor

        source = self._editing_script_text
        if source and script_matches_steps(source, self._editing_steps):
            initial = source
        else:
            initial = format_script_text(self._editing_steps)

        # Seed the Pattern Tester with real output when we have some.
        sample = ""
        idx = self._get_selected_step_index()
        if self.last_test_result is not None and idx is not None and idx < len(self.last_test_result.step_results):
            sample = self.last_test_result.step_results[idx].actual_output
        if not sample and idx is not None:
            sample = self._editing_steps[idx].expected_output
        if not sample:
            sample = next((s.expected_output for s in self._editing_steps if s.expected_output), "")

        self._script_editor_target = self._editing_workflow_id

        def _apply(steps: list[WorkflowStep], text: str) -> bool:
            parent = self._script_editor.win if self._script_editor is not None else self.root
            if self.runner.is_running:
                messagebox.showwarning(
                    "Run in Progress",
                    "A workflow is running. Stop it or wait for it to finish, then click Apply Script again.",
                    parent=parent,
                )
                return False
            if self._editing_workflow_id != self._script_editor_target:
                current = self.wf_name_var.get().strip() or "the current workflow"
                if not messagebox.askyesno(
                    "Different Workflow Selected",
                    f"Another workflow ('{current}') was selected while the Script Editor was open.\n\n"
                    f"Apply this script to '{current}'?",
                    parent=parent,
                ):
                    return False
                self._script_editor_target = self._editing_workflow_id
            carry_over_baselines(self._editing_steps, steps)
            self._editing_steps = steps
            self._editing_script_text = text
            self.last_test_result = None
            self._last_run_record = None
            self._last_tested_workflow = None
            self._refresh_steps_tree()
            self._clear_step_inspector()
            self._update_control_states()
            self._set_status("Script applied — click Save to keep it", STATUS_GREEN)
            return True

        name = self.wf_name_var.get().strip() or "Untitled Workflow"
        self._script_editor = ScriptEditorDialog(
            self.root,
            initial,
            _apply,
            open_guide=self.open_scripting_guide,
            title=f"Script Editor — {name}",
            last_output=sample,
        )
        return self._script_editor

    def open_scripting_guide(self) -> Path | None:
        """Open the illustrated HTML Scripting Guide in the default web browser."""
        path = open_guide()
        if path is None:
            messagebox.showwarning(
                "Guide Not Found",
                "The Scripting Guide (docs/scripting-guide.html) is missing from this installation.\n"
                "The Quick Reference tab in the Script Editor covers every directive.",
            )
            return None
        self._set_status("Opened the Scripting Guide in your browser", STATUS_GREEN)
        return path

    def show_run_trace(self) -> None:
        if not self._last_run_trace:
            messagebox.showinfo("No Run Yet", "Run a workflow first; its step-by-step trace will appear here.")
            return
        show_text_window(self.root, "Run Trace", "\n".join(self._last_run_trace))

    def _build_workflow_for_run(self) -> Workflow | None:
        if not self._editing_steps:
            return None
        name = self.wf_name_var.get().strip() or "Custom Workflow"
        existing = self._find_saved_workflow(self._editing_workflow_id)
        if existing is not None:
            return self._workflow_from_editor(
                existing.id, name, created_at=existing.created_at, description=self.wf_desc_var.get().strip()
            )
        return self._workflow_from_editor("transient", name)

    def run_selected_workflow(self, mode: Literal["baseline", "test"]) -> bool:
        if not self.serial.is_connected or self.runner.is_running or self.active_slot is not None:
            return False

        wf = self._build_workflow_for_run()
        if wf is None or not wf.steps:
            messagebox.showinfo("No Commands", "Select or build a workflow with at least one command.")
            return False

        try:
            compile_program(wf.steps)
        except ScriptError as exc:
            messagebox.showerror(
                "Script Error",
                f"This workflow's script has a problem:\n\n{self._describe_script_error(exc)}\n\n"
                "Open Steps ▾ → Script Editor… to fix it (✓ Check Script shows the exact line).",
            )
            return False

        if mode == "test" and not wf.has_baseline:
            if not messagebox.askyesno(
                "No Known-Good Baseline",
                "This workflow has no Known-Good baseline output yet, so outputs cannot be compared.\n"
                "Run anyway? Only timeouts and @expect / @fail checks can fail a step.",
            ):
                return False

        self._terminal_slot = None
        self.last_test_result = None
        self._last_run_record = None
        self._last_tested_workflow = None

        if mode == "baseline":
            self.good_log = ""
            self._render_raw_pane(self.good_gutter, self.good_text, "", self.good_count_var)
        else:
            self.test_log = ""
            self._render_raw_pane(self.test_gutter, self.test_text, "", self.test_count_var)
            if wf.has_baseline:
                self.good_log = wf.known_good_log or wf.combined_expected_output()
                self._render_raw_pane(
                    self.good_gutter, self.good_text, self.good_log, self.good_count_var
                )

        self._last_run_trace = []
        try:
            action = self.runner.start(wf, mode=mode, options=self._get_diff_options())
        except ValueError as exc:
            messagebox.showerror("Cannot Run", str(exc))
            return False
        self._update_workflow_status(
            f"Running ({'Good' if mode == 'baseline' else 'Test'})…",
            "#DBEAFE",
            "#1E40AF",
        )
        self._update_control_states()
        self._handle_runner_action(action)
        return True

    def stop_workflow_run(self) -> None:
        if self.runner.is_running:
            self._abort_workflow("Stopped by user")

    def _abort_workflow(self, reason: str) -> None:
        if not self.runner.is_running:
            return
        action = self.runner.abort(reason)
        self._handle_runner_action(action)

    def _handle_runner_action(self, action: RunnerAction) -> None:
        for msg in action.messages:
            mode_txt = "Good" if self.runner.mode == "baseline" else "Test"
            self._update_workflow_status(f"Running ({mode_txt})… · {msg}", "#DBEAFE", "#1E40AF")
        if action.kind == "idle":
            return
        if action.kind == "wait":
            if action.detail and self.runner.is_running:
                self._set_status(f"Step {action.step_index + 1}: {action.detail}", ACCENT_BLUE)
            return

        if action.kind == "send":
            wf = self.runner.workflow
            total = len(wf.steps) if wf else 0
            self._refresh_steps_tree(active_step_idx=action.step_index)
            self._set_status(
                f"Running step {action.step_index + 1}/{total}: `{action.command}`",
                ACCENT_BLUE,
            )
            try:
                self.serial.send_command(action.command, line_ending=action.line_ending)
            except Exception as exc:
                self._abort_workflow(f"Write failed ({exc})")
                self._handle_serial_disconnect(f"Write failed ({exc})")
                return

            if self.local_echo_var.get():
                echo_line = f"> {action.command}\n"
                if self.runner.mode == "baseline":
                    self.good_log += echo_line
                    self._render_raw_pane(
                        self.good_gutter, self.good_text, self.good_log, self.good_count_var, scroll_end=True
                    )
                else:
                    self.test_log += echo_line
                    self._render_raw_pane(
                        self.test_gutter, self.test_text, self.test_log, self.test_count_var, scroll_end=True
                    )
            return

        if action.kind == "complete":
            if action.record is not None:
                self._last_run_trace = list(action.record.trace)
            if self.runner.mode == "baseline":
                if action.captured_steps is not None:
                    self._editing_steps = action.captured_steps
                    self.good_log = action.captured_full_log
                    existing = self._find_saved_workflow(self._editing_workflow_id)
                    if existing is not None:
                        updated = Workflow(
                            id=existing.id,
                            name=self.wf_name_var.get().strip() or existing.name,
                            steps=action.captured_steps,
                            description=self.wf_desc_var.get().strip(),
                            line_ending=self._current_eol(),
                            known_good_log=action.captured_full_log,
                            baseline_captured=True,
                            created_at=existing.created_at,
                            script_text=(
                                self._editing_script_text
                                if script_matches_steps(self._editing_script_text, action.captured_steps)
                                else ""
                            ),
                        )
                        self.workflows = self.workflow_store.upsert(updated)
                        self._refresh_workflow_dropdown(select_key=updated.id)
                    else:
                        self._refresh_steps_tree()
                    ran = (
                        sum(1 for i, s in enumerate(action.captured_steps) if s.is_command and action.record.executed[i])
                        if action.record is not None
                        else len(action.captured_steps)
                    )
                    checks = action.record.check_failures if action.record is not None else 0
                    if checks:
                        self._update_workflow_status(
                            f"Baseline captured ({ran} cmds) — {checks} check(s) failed, see Run Trace",
                            "#FEF3C7",
                            "#92400E",
                        )
                    else:
                        self._update_workflow_status(
                            f"Baseline captured ({ran} cmds)",
                            "#DCFCE7",
                            "#166534",
                        )
                else:
                    self._refresh_steps_tree()
                    self._update_workflow_status("Baseline aborted", "#FEE2E2", "#991B1B")
                self.refresh_diff()
            else:
                if action.result is not None:
                    self.last_test_result = action.result
                    self._last_run_record = action.record
                    self._last_tested_workflow = self.runner.workflow
                    self.test_log = action.result.full_actual_log
                    if self.runner.workflow and self.runner.workflow.has_baseline:
                        self.good_log = action.result.full_expected_log
                    self._apply_test_result_to_ui(action.result, auto_select=True)
                    if not self._workflow_panel_visible:
                        self.toggle_workflow_panel()
                    self.refresh_diff()

            if self.serial.is_connected and self.serial.current_config:
                cfg = self.serial.current_config
                self._set_status(f"Connected to {cfg.port} @ {cfg.baudrate}", STATUS_GREEN)
            else:
                self._set_status("Disconnected", "#94A3B8")
            self._update_control_states()

    def _apply_test_result_to_ui(
        self, result: WorkflowTestResult, auto_select: bool = False
    ) -> None:
        if result.passed:
            self._update_workflow_status(
                f"✓ PASS ({result.passed_steps}/{result.total_steps})",
                "#DCFCE7",
                "#166534",
            )
        elif result.aborted:
            self._update_workflow_status(
                f"✗ ABORTED ({result.passed_steps}/{result.total_steps})",
                "#FEE2E2",
                "#991B1B",
            )
        else:
            self._update_workflow_status(
                f"✗ FAIL ({result.passed_steps}/{result.total_steps})",
                "#FEE2E2",
                "#991B1B",
            )

        self._refresh_steps_tree()
        if auto_select and result.step_results:
            target_idx = 0
            for step_res in result.step_results:
                if not step_res.passed:
                    target_idx = step_res.step_index
                    break
            iid = str(target_idx)
            if self.steps_tree.exists(iid):
                self.steps_tree.selection_set(iid)
                self.steps_tree.see(iid)
                self._on_step_selected()
        else:
            self._on_step_selected()

    def export_test_report(self) -> None:
        if self.last_test_result is None:
            messagebox.showinfo("No Test Result", "Run a workflow test first.")
            return
        path = filedialog.asksaveasfilename(
            title="Export Unit Test Report",
            initialfile=f"{_safe_filename_stem(self.last_test_result.workflow_name, 'test')}_report.txt",
            defaultextension=".txt",
            filetypes=[("Text files", "*.txt"), ("All files", "*.*")],
        )
        if not path:
            return
        try:
            Path(path).write_text(format_test_report(self.last_test_result), encoding="utf-8")
        except OSError as exc:
            messagebox.showerror("Export Failed", f"Could not write report:\n{exc}")

    # ------------------------------------------------------------------
    # Remote release updates
    # ------------------------------------------------------------------

    def _save_update_settings(self) -> None:
        try:
            self.update_settings_store.save(self.update_settings)
        except OSError:
            pass

    def start_update_check(self, silent: bool = False) -> None:
        if self._update_check_in_progress:
            return
        self._update_check_in_progress = True
        self._update_silent_check = silent
        repo_slug = self.update_settings.repo_slug
        include_pre = self.update_settings.include_prereleases

        if self._updates_dialog is not None and self._updates_dialog.winfo_exists():
            self._refresh_updates_dialog(checking=True)

        def _worker() -> None:
            try:
                result = self._update_checker(
                    current_version=APP_VERSION,
                    repo_slug=repo_slug,
                    include_prereleases=include_pre,
                )
                self._update_queue.put(("check_done", result))
            except Exception as exc:
                self._update_queue.put(("check_error", str(exc)))

        threading.Thread(target=_worker, daemon=True, name="UpdateChecker").start()

    def _poll_update_queue(self) -> None:
        while True:
            try:
                kind, payload = self._update_queue.get_nowait()
            except queue.Empty:
                break

            if kind == "check_done" and isinstance(payload, UpdateCheckResult):
                self._update_check_in_progress = False
                self._handle_update_check_done(payload)
            elif kind == "check_error":
                self._update_check_in_progress = False
                self._handle_update_check_error(str(payload))
            elif kind == "download_progress":
                downloaded, total = payload  # type: ignore[misc]
                self._handle_download_progress(int(downloaded), int(total))
            elif kind == "download_done":
                mode, path, rel = payload  # type: ignore[misc]
                self._update_download_in_progress = False
                self._handle_download_done(str(mode), Path(path), rel)
            elif kind == "download_cancelled":
                self._update_download_in_progress = False
                self._handle_download_cancelled()
            elif kind == "download_error":
                self._update_download_in_progress = False
                self._handle_download_error(str(payload))

    def _update_updates_button_badge(self, result: UpdateCheckResult | None) -> None:
        if result is not None and result.update_available and result.latest_release is not None:
            self.updates_btn.configure(
                text=f"Update v{result.latest_release.version}",
                style="Primary.TButton",
            )
        else:
            self.updates_btn.configure(text="Updates", style="Small.TButton")

    def _handle_update_check_done(self, result: UpdateCheckResult) -> None:
        self._last_update_result = result
        self._update_updates_button_badge(result)
        if self._updates_dialog is not None and self._updates_dialog.winfo_exists():
            self._refresh_updates_dialog()

    def _handle_update_check_error(self, message: str) -> None:
        silent = self._update_silent_check
        if self._updates_dialog is not None and self._updates_dialog.winfo_exists():
            self._refresh_updates_dialog(error_message=message)
        elif not silent:
            messagebox.showerror("Update Check Failed", message)

    @staticmethod
    def _format_bytes(num_bytes: int) -> str:
        if num_bytes <= 0:
            return "unknown size"
        if num_bytes < 1024:
            return f"{num_bytes} B"
        if num_bytes < 1024 * 1024:
            return f"{num_bytes / 1024:.1f} KB"
        return f"{num_bytes / (1024 * 1024):.1f} MB"

    def open_updates_dialog(self, auto_fetch: bool = True) -> tk.Toplevel:
        if self._updates_dialog is not None and self._updates_dialog.winfo_exists():
            self._updates_dialog.lift()
            self._updates_dialog.focus_force()
            if auto_fetch and not self._update_check_in_progress:
                self.start_update_check(silent=False)
            return self._updates_dialog

        win = tk.Toplevel(self.root)
        win.title("Updates & Releases")
        win.geometry("640x480")
        win.minsize(540, 400)
        win.configure(bg=BG_APP)
        win.transient(self.root)
        self._updates_dialog = win

        container = tk.Frame(win, bg=BG_APP, padx=14, pady=12)
        container.pack(fill=tk.BOTH, expand=True)

        header = tk.Frame(
            container,
            bg=BG_CARD,
            highlightbackground=BORDER_COLOR,
            highlightthickness=1,
            padx=12,
            pady=10,
        )
        header.pack(fill=tk.X)

        ttk.Label(
            header,
            text=f"Installed version: v{APP_VERSION}",
            font=FONT_TITLE,
            style="Card.TLabel",
        ).pack(side=tk.LEFT)

        repo_link = tk.Label(
            header,
            text=f"github.com/{self.update_settings.repo_slug}",
            font=FONT_UI,
            bg=BG_CARD,
            fg=ACCENT_BLUE,
            cursor="hand2",
        )
        repo_link.pack(side=tk.RIGHT)
        repo_link.bind("<Button-1>", lambda _e: self.open_releases_page(RELEASES_PAGE_URL))

        controls = tk.Frame(container, bg=BG_APP, pady=8)
        controls.pack(fill=tk.X)

        self._upd_fetch_btn = ttk.Button(
            controls,
            text="Fetch Releases",
            style="Primary.TButton",
            command=lambda: self.start_update_check(silent=False),
        )
        self._upd_fetch_btn.pack(side=tk.LEFT)

        self._upd_prerelease_var = tk.BooleanVar(value=self.update_settings.include_prereleases)
        self._upd_startup_var = tk.BooleanVar(value=self.update_settings.check_on_startup)

        def _on_toggle_settings() -> None:
            self.update_settings.include_prereleases = bool(self._upd_prerelease_var.get())
            self.update_settings.check_on_startup = bool(self._upd_startup_var.get())
            self._save_update_settings()

        ttk.Checkbutton(
            controls,
            text="Include pre-releases",
            variable=self._upd_prerelease_var,
            command=_on_toggle_settings,
        ).pack(side=tk.LEFT, padx=(12, 0))

        ttk.Checkbutton(
            controls,
            text="Check on startup",
            variable=self._upd_startup_var,
            command=_on_toggle_settings,
        ).pack(side=tk.LEFT, padx=(12, 0))

        self._upd_status_var = tk.StringVar(value="Click 'Fetch Releases' to check remote versions.")
        self._upd_status_lbl = tk.Label(
            container,
            textvariable=self._upd_status_var,
            font=FONT_UI_BOLD,
            bg=BG_SUBTLE,
            fg=TEXT_PRIMARY,
            anchor=tk.W,
            padx=10,
            pady=6,
            highlightbackground=BORDER_COLOR,
            highlightthickness=1,
        )
        self._upd_status_lbl.pack(fill=tk.X, pady=(0, 8))

        release_row = tk.Frame(container, bg=BG_APP)
        release_row.pack(fill=tk.X, pady=(0, 6))

        ttk.Label(release_row, text="Release", style="TLabel").pack(side=tk.LEFT, padx=(0, 6))
        self._upd_release_var = tk.StringVar(value="")
        self._upd_release_combo = ttk.Combobox(
            release_row,
            textvariable=self._upd_release_var,
            state="readonly",
            width=32,
        )
        self._upd_release_combo.pack(side=tk.LEFT)
        self._upd_release_combo.bind("<<ComboboxSelected>>", lambda _e: self._on_update_release_selected())

        self._upd_asset_var = tk.StringVar(value="No release selected")
        ttk.Label(
            release_row,
            textvariable=self._upd_asset_var,
            style="Muted.TLabel",
        ).pack(side=tk.RIGHT)

        notes_frame = tk.Frame(
            container,
            bg=BG_CARD,
            highlightbackground=BORDER_COLOR,
            highlightthickness=1,
        )
        notes_frame.pack(fill=tk.BOTH, expand=True, pady=(0, 8))

        notes_scroll = ttk.Scrollbar(notes_frame, orient=tk.VERTICAL)
        notes_scroll.pack(side=tk.RIGHT, fill=tk.Y)

        self._upd_notes_text = tk.Text(
            notes_frame,
            font=FONT_UI,
            bg=BG_CARD,
            fg=TEXT_PRIMARY,
            wrap=tk.WORD,
            relief=tk.FLAT,
            padx=10,
            pady=8,
            yscrollcommand=notes_scroll.set,
        )
        self._upd_notes_text.pack(side=tk.LEFT, fill=tk.BOTH, expand=True)
        notes_scroll.configure(command=self._upd_notes_text.yview)
        self._upd_notes_text.configure(state=tk.DISABLED)

        prog_row = tk.Frame(container, bg=BG_APP)
        prog_row.pack(fill=tk.X, pady=(0, 8))
        self._upd_progress_bar = ttk.Progressbar(prog_row, mode="determinate", maximum=100)
        self._upd_progress_bar.pack(side=tk.LEFT, fill=tk.X, expand=True, padx=(0, 8))
        self._upd_progress_var = tk.StringVar(value="")
        ttk.Label(prog_row, textvariable=self._upd_progress_var, style="Muted.TLabel", width=22).pack(
            side=tk.RIGHT
        )

        btn_row = tk.Frame(container, bg=BG_APP)
        btn_row.pack(fill=tk.X)

        ttk.Button(
            btn_row,
            text="Open Releases Page",
            style="Small.TButton",
            command=self.open_releases_page,
        ).pack(side=tk.LEFT)

        def _close_dialog() -> None:
            if self._update_download_in_progress:
                self._cancel_update_download()
            if win.winfo_exists():
                win.destroy()
            self._updates_dialog = None

        win.protocol("WM_DELETE_WINDOW", _close_dialog)

        ttk.Button(btn_row, text="Close", command=_close_dialog).pack(side=tk.RIGHT, padx=(6, 0))
        self._upd_install_btn = ttk.Button(
            btn_row,
            text="Install & Restart",
            style="Primary.TButton",
            command=self.install_selected_release,
        )
        self._upd_install_btn.pack(side=tk.RIGHT, padx=(6, 0))
        self._upd_download_btn = ttk.Button(
            btn_row,
            text="Download…",
            command=self.download_selected_release,
        )
        self._upd_download_btn.pack(side=tk.RIGHT)

        self._upd_release_map: dict[str, ReleaseInfo] = {}
        self._refresh_updates_dialog()

        if auto_fetch and not self._update_check_in_progress:
            self.start_update_check(silent=False)

        return win

    def _get_selected_update_release(self) -> ReleaseInfo | None:
        if not hasattr(self, "_upd_release_map"):
            return None
        return self._upd_release_map.get(self._upd_release_var.get())

    def _refresh_updates_dialog(
        self,
        checking: bool = False,
        error_message: str | None = None,
    ) -> None:
        if self._updates_dialog is None or not self._updates_dialog.winfo_exists():
            return

        if checking or self._update_check_in_progress:
            self._upd_status_var.set(
                f"Checking {self.update_settings.repo_slug} for releases…"
            )
            self._upd_status_lbl.configure(bg=BG_SUBTLE, fg=TEXT_PRIMARY)
            self._upd_fetch_btn.configure(state=tk.DISABLED)
            self._upd_download_btn.configure(state=tk.DISABLED)
            self._upd_install_btn.configure(state=tk.DISABLED)
            return

        self._upd_fetch_btn.configure(
            state=tk.DISABLED if self._update_download_in_progress else tk.NORMAL
        )

        if error_message:
            self._upd_status_var.set(f"Error: {error_message}")
            self._upd_status_lbl.configure(bg="#FEE2E2", fg="#991B1B")
            self._upd_download_btn.configure(state=tk.DISABLED)
            self._upd_install_btn.configure(state=tk.DISABLED)
            return

        res = self._last_update_result
        if res is None:
            self._upd_status_var.set("Click 'Fetch Releases' to check remote versions.")
            self._upd_status_lbl.configure(bg=BG_SUBTLE, fg=TEXT_PRIMARY)
            self._upd_release_combo.configure(values=[])
            self._upd_release_var.set("")
            self._upd_asset_var.set("No release selected")
            self._upd_download_btn.configure(state=tk.DISABLED)
            self._upd_install_btn.configure(state=tk.DISABLED)
            return

        self._upd_status_var.set(res.status_message)
        if res.update_available:
            self._upd_status_lbl.configure(bg="#DBEAFE", fg="#1E40AF")
        elif res.latest_release is not None:
            self._upd_status_lbl.configure(bg="#DCFCE7", fg="#166534")
        else:
            self._upd_status_lbl.configure(bg=BG_SUBTLE, fg=TEXT_MUTED)

        self._upd_release_map = {}
        labels: list[str] = []
        for idx, rel in enumerate(res.available_releases):
            suffix = " (Latest)" if idx == 0 else (" (Pre-release)" if rel.prerelease else "")
            label = f"{rel.tag_name or rel.version}{suffix}"
            if label in self._upd_release_map:
                label = f"{label} #{idx + 1}"
            self._upd_release_map[label] = rel
            labels.append(label)

        self._upd_release_combo.configure(values=labels)
        if labels:
            if self._upd_release_var.get() not in self._upd_release_map:
                self._upd_release_var.set(labels[0])
        else:
            self._upd_release_var.set("")
        self._on_update_release_selected()

    def _on_update_release_selected(self) -> None:
        if self._updates_dialog is None or not self._updates_dialog.winfo_exists():
            return

        rel = self._get_selected_update_release()
        self._upd_notes_text.configure(state=tk.NORMAL)
        self._upd_notes_text.delete("1.0", tk.END)

        if rel is None:
            self._upd_notes_text.insert(
                "1.0",
                "No releases have been published to this repository yet.\n\n"
                f"Remote: https://github.com/{self.update_settings.repo_slug}/releases",
            )
            self._upd_notes_text.configure(state=tk.DISABLED)
            self._upd_asset_var.set("No releases available")
            self._upd_download_btn.configure(state=tk.DISABLED)
            self._upd_install_btn.configure(state=tk.DISABLED)
            return

        notes = rel.body or "(No release notes provided.)"
        header = f"{rel.name} ({rel.tag_name})"
        if rel.published_at:
            header += f" — {rel.published_at[:10]}"
        self._upd_notes_text.insert("1.0", f"{header}\n{'-' * len(header)}\n\n{notes}")
        self._upd_notes_text.configure(state=tk.DISABLED)

        asset = rel.preferred_asset
        if asset is not None:
            self._upd_asset_var.set(f"Asset: {asset.name} ({self._format_bytes(asset.size)})")
            dl_state = tk.DISABLED if self._update_download_in_progress else tk.NORMAL
            self._upd_download_btn.configure(state=dl_state)
            install_ok = (
                is_frozen_executable()
                and not self._update_download_in_progress
                and asset.name.lower().endswith((".exe", ".zip"))
            )
            self._upd_install_btn.configure(state=tk.NORMAL if install_ok else tk.DISABLED)
        else:
            self._upd_asset_var.set("No downloadable binary asset attached")
            self._upd_download_btn.configure(state=tk.DISABLED)
            self._upd_install_btn.configure(state=tk.DISABLED)

    def open_releases_page(self, url: str | None = None) -> None:
        target = url
        if target is None:
            rel = self._get_selected_update_release()
            target = rel.html_url if rel is not None and rel.html_url else RELEASES_PAGE_URL
        try:
            safe_url = validate_https_url(target, ALLOWED_WEB_HOSTS)
        except UpdateError:
            safe_url = RELEASES_PAGE_URL
        webbrowser.open(safe_url)

    def download_selected_release(self) -> None:
        rel = self._get_selected_update_release()
        if rel is None or rel.preferred_asset is None:
            messagebox.showinfo("No Asset", "The selected release has no downloadable binary.")
            return
        dest = filedialog.askdirectory(
            title="Choose Folder to Save Release",
            parent=self._updates_dialog if self._updates_dialog and self._updates_dialog.winfo_exists() else self.root,
        )
        if not dest:
            return
        self._start_asset_download(rel, rel.preferred_asset, Path(dest), mode="download")

    def install_selected_release(self) -> None:
        rel = self._get_selected_update_release()
        if rel is None or rel.preferred_asset is None:
            messagebox.showinfo("No Asset", "The selected release has no downloadable binary.")
            return
        if not is_frozen_executable():
            messagebox.showinfo(
                "Source Run",
                "In-place Install & Restart is available for the packaged COMBoardDiff.exe.\n"
                "Use 'Download…' or 'git pull' when running from source.",
            )
            return

        target_dir = Path(sys.executable).resolve().parent
        if not can_write_directory(target_dir):
            messagebox.showwarning(
                "Folder Not Writable",
                f"Cannot write to '{target_dir}'. Choose a folder with 'Download…' instead.",
            )
            self.download_selected_release()
            return

        staging_dir = safe_staging_subdir(rel.version or rel.tag_name)
        self._start_asset_download(rel, rel.preferred_asset, staging_dir, mode="install")

    def _start_asset_download(
        self,
        release: ReleaseInfo,
        asset: ReleaseAsset,
        dest_dir: Path,
        mode: Literal["download", "install"],
    ) -> None:
        if self._update_download_in_progress:
            return
        self._update_download_in_progress = True
        self._update_cancel_event.clear()

        if self._updates_dialog is not None and self._updates_dialog.winfo_exists():
            self._upd_progress_bar.configure(value=0)
            self._upd_progress_var.set(f"Downloading {asset.name}…")
            self._upd_fetch_btn.configure(state=tk.DISABLED)
            self._upd_download_btn.configure(state=tk.DISABLED)
            self._upd_install_btn.configure(state=tk.DISABLED)

        def _progress(downloaded: int, total: int) -> None:
            self._update_queue.put(("download_progress", (downloaded, total)))

        def _worker() -> None:
            try:
                saved_path = self._asset_downloader(
                    asset,
                    dest_dir,
                    progress_cb=_progress,
                    cancel_event=self._update_cancel_event,
                )
                self._update_queue.put(("download_done", (mode, str(saved_path), release)))
            except UpdateError as exc:
                if self._update_cancel_event.is_set() or "cancelled" in str(exc).lower():
                    self._update_queue.put(("download_cancelled", None))
                else:
                    self._update_queue.put(("download_error", str(exc)))
            except Exception as exc:
                self._update_queue.put(("download_error", str(exc)))

        threading.Thread(target=_worker, daemon=True, name="UpdateDownloader").start()

    def _cancel_update_download(self) -> None:
        self._update_cancel_event.set()

    def _handle_download_progress(self, downloaded: int, total: int) -> None:
        if self._updates_dialog is None or not self._updates_dialog.winfo_exists():
            return
        if total > 0:
            pct = min(100.0, (downloaded / total) * 100.0)
            self._upd_progress_bar.configure(value=pct)
            self._upd_progress_var.set(
                f"{pct:.0f}% ({self._format_bytes(downloaded)})"
            )
        else:
            self._upd_progress_var.set(self._format_bytes(downloaded))

    def _handle_download_done(self, mode: str, saved_path: Path, release: ReleaseInfo) -> None:
        if self._updates_dialog is not None and self._updates_dialog.winfo_exists():
            self._upd_progress_bar.configure(value=100)
            self._upd_progress_var.set(f"Saved: {saved_path.name}")
            self._refresh_updates_dialog()

        if mode == "download":
            messagebox.showinfo(
                "Download Complete",
                f"Downloaded {release.tag_name} to:\n{saved_path}",
                parent=self._updates_dialog
                if self._updates_dialog and self._updates_dialog.winfo_exists()
                else self.root,
            )
            return

        try:
            exe_path = (
                extract_exe_from_zip(saved_path, saved_path.parent)
                if saved_path.suffix.lower() == ".zip"
                else saved_path
            )
            launch_windows_self_update(
                source_exe=exe_path,
                target_exe=Path(sys.executable),
                cleanup_dir=saved_path.parent,
            )
            self.on_close()
        except Exception as exc:
            messagebox.showerror("Install Failed", f"Could not apply update:\n{exc}")

    def _handle_download_cancelled(self) -> None:
        if self._updates_dialog is not None and self._updates_dialog.winfo_exists():
            self._upd_progress_bar.configure(value=0)
            self._upd_progress_var.set("Cancelled")
            self._refresh_updates_dialog()

    def _handle_download_error(self, message: str) -> None:
        if self._updates_dialog is not None and self._updates_dialog.winfo_exists():
            self._upd_progress_bar.configure(value=0)
            self._upd_progress_var.set("Download failed")
            self._refresh_updates_dialog(error_message=message)
        else:
            messagebox.showerror("Download Failed", message)

    def on_close(self) -> None:
        self._update_cancel_event.set()
        if self._updates_dialog is not None:
            try:
                if self._updates_dialog.winfo_exists():
                    self._updates_dialog.destroy()
            except Exception:
                pass
            self._updates_dialog = None
        if self._terminal_diff_job is not None:
            try:
                self.root.after_cancel(self._terminal_diff_job)
            except Exception:
                pass
            self._terminal_diff_job = None
        if self.runner.is_running:
            self.runner.abort("Application closing")
        if self._poll_job is not None:
            try:
                self.root.after_cancel(self._poll_job)
            except Exception:
                pass
            self._poll_job = None
        self.serial.disconnect()
        self.root.destroy()


def main() -> None:
    """Application entry point."""
    _enable_high_dpi()
    root = tk.Tk()
    if "--smoke-test" in sys.argv[1:]:
        root.withdraw()
        app = BoardDiffApp(root)
        try:
            app.refresh_ports()
            assert str(app.good_cli_entry.cget("state")) == tk.DISABLED
            assert str(app.test_cli_entry.cget("state")) == tk.DISABLED
            app.good_log = "[0.100] Boot OK\nVoltage=3.3V\n"
            app.test_log = "[0.200] Boot OK\nVoltage=1.8V\n"
            app.refresh_diff()
            assert app._diff_result is not None
            assert app.hunk_pos_var.get() == "1/1"
        finally:
            app.on_close()
        sys.exit(0)

    BoardDiffApp(root)
    root.mainloop()


if __name__ == "__main__":
    main()
