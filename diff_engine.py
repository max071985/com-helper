"""Pure-Python log normalization and side-by-side diff engine."""

from __future__ import annotations

from dataclasses import dataclass
import difflib
import re


ANSI_ESCAPE_RE = re.compile(
    r"\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)"
)

TIMESTAMP_RE = re.compile(
    r"(?:"
    r"\[\s*\d+(?:\.\d+)?\s*\]"
    r"|\(\s*\d+(?:\.\d+)?\s*\)"
    r"|\b\d{4}-\d{2}-\d{2}[T\s]\d{2}:\d{2}:\d{2}(?:[.,]\d+)?Z?"
    r"|\b\d{2}:\d{2}:\d{2}(?:[.,]\d+)?"
    r")"
)


@dataclass(frozen=True)
class DiffOptions:
    """Options controlling log normalization and diff presentation."""

    strip_ansi: bool = True
    ignore_whitespace: bool = False
    ignore_timestamps: bool = False
    ignore_blank_lines: bool = False
    ignore_case: bool = False
    diffs_only: bool = False
    context_lines: int = 2


@dataclass(frozen=True)
class DiffRow:
    """A single aligned row in a side-by-side diff."""

    kind: str  # 'equal' | 'replace' | 'delete' | 'insert' | 'separator'
    good_lineno: int | None
    good_text: str
    test_lineno: int | None
    test_text: str
    good_spans: list[tuple[int, int]]
    test_spans: list[tuple[int, int]]
    is_separator: bool = False


@dataclass(frozen=True)
class DiffStats:
    """Summary counts for the full diff."""

    equal_lines: int
    changed_lines: int
    missing_lines: int
    extra_lines: int
    hunk_count: int
    is_identical: bool
    has_both: bool


@dataclass(frozen=True)
class DiffResult:
    """Aligned diff rows, hunk navigation indices, and summary statistics."""

    rows: list[DiffRow]
    hunk_indices: list[int]
    stats: DiffStats


def normalize_line_endings(text: str) -> str:
    """Convert CRLF and standalone CR line endings to LF."""
    return text.replace("\r\n", "\n").replace("\r", "\n")


def strip_ansi(text: str) -> str:
    """Remove ANSI CSI and OSC escape sequences."""
    return ANSI_ESCAPE_RE.sub("", text)


def split_log_lines(text: str, strip_ansi_codes: bool = True) -> list[str]:
    """Normalize line endings, optionally strip ANSI codes, and split into lines."""
    if not text:
        return []
    cleaned = normalize_line_endings(text)
    if strip_ansi_codes:
        cleaned = strip_ansi(cleaned)
    return cleaned.splitlines()


def normalize_for_compare(line: str, options: DiffOptions) -> str:
    """Return a normalized comparison key without mutating display text."""
    key = line
    if options.ignore_timestamps:
        key = TIMESTAMP_RE.sub("<TS>", key)
    if options.ignore_whitespace:
        key = " ".join(key.split())
    if options.ignore_case:
        key = key.lower()
    return key


def _compute_inline_spans(
    a: str, b: str
) -> tuple[list[tuple[int, int]], list[tuple[int, int]]]:
    """Compute character-level diff highlight spans (start, end) for two lines."""
    matcher = difflib.SequenceMatcher(None, a, b, autojunk=False)
    a_spans: list[tuple[int, int]] = []
    b_spans: list[tuple[int, int]] = []
    for tag, i1, i2, j1, j2 in matcher.get_opcodes():
        if tag == "equal":
            continue
        if i2 > i1:
            a_spans.append((i1, i2))
        if j2 > j1:
            b_spans.append((j1, j2))
    return a_spans, b_spans


def _prepare_lines(
    text: str, options: DiffOptions
) -> list[tuple[int, str, str]]:
    """Return (1-based line number, display text, compare key) tuples."""
    raw_lines = split_log_lines(text, strip_ansi_codes=options.strip_ansi)
    prepared: list[tuple[int, str, str]] = []
    for idx, raw_line in enumerate(raw_lines, start=1):
        if options.ignore_blank_lines and not raw_line.strip():
            continue
        prepared.append((idx, raw_line, normalize_for_compare(raw_line, options)))
    return prepared


def _count_hunks(rows: list[DiffRow]) -> int:
    """Count contiguous non-equal, non-separator diff hunks."""
    hunks = 0
    in_hunk = False
    for row in rows:
        is_diff = row.kind not in ("equal", "separator")
        if is_diff and not in_hunk:
            hunks += 1
            in_hunk = True
        elif not is_diff:
            in_hunk = False
    return hunks


def _filter_diffs_only(rows: list[DiffRow], context_lines: int) -> list[DiffRow]:
    """Keep only diff rows and surrounding context, inserting separator rows."""
    if not rows:
        return []
    keep = [False] * len(rows)
    ctx = max(0, context_lines)
    for idx, row in enumerate(rows):
        if row.kind != "equal":
            start = max(0, idx - ctx)
            end = min(len(rows), idx + ctx + 1)
            for k in range(start, end):
                keep[k] = True

    filtered: list[DiffRow] = []
    in_gap = False
    for idx, row in enumerate(rows):
        if keep[idx]:
            if in_gap and filtered:
                filtered.append(
                    DiffRow(
                        kind="separator",
                        good_lineno=None,
                        good_text="···",
                        test_lineno=None,
                        test_text="···",
                        good_spans=[],
                        test_spans=[],
                        is_separator=True,
                    )
                )
            filtered.append(row)
            in_gap = False
        else:
            in_gap = True
    return filtered


def _find_hunk_indices(rows: list[DiffRow]) -> list[int]:
    """Return the row index of the start of each contiguous diff hunk."""
    indices: list[int] = []
    in_hunk = False
    for idx, row in enumerate(rows):
        is_diff = row.kind not in ("equal", "separator")
        if is_diff and not in_hunk:
            indices.append(idx)
            in_hunk = True
        elif not is_diff:
            in_hunk = False
    return indices


def compute_side_by_side_diff(
    good_text: str,
    test_text: str,
    options: DiffOptions | None = None,
) -> DiffResult:
    """Compute an aligned side-by-side diff between Known-Good and Test logs."""
    opts = options or DiffOptions()
    good_items = _prepare_lines(good_text, opts)
    test_items = _prepare_lines(test_text, opts)

    has_both = bool(good_items) and bool(test_items)
    good_keys = [item[2] for item in good_items]
    test_keys = [item[2] for item in test_items]

    matcher = difflib.SequenceMatcher(None, good_keys, test_keys, autojunk=False)
    rows: list[DiffRow] = []
    equal_count = 0
    changed_count = 0
    missing_count = 0
    extra_count = 0

    for tag, i1, i2, j1, j2 in matcher.get_opcodes():
        if tag == "equal":
            for g_idx, t_idx in zip(range(i1, i2), range(j1, j2)):
                g_no, g_txt, _ = good_items[g_idx]
                t_no, t_txt, _ = test_items[t_idx]
                rows.append(
                    DiffRow(
                        kind="equal",
                        good_lineno=g_no,
                        good_text=g_txt,
                        test_lineno=t_no,
                        test_text=t_txt,
                        good_spans=[],
                        test_spans=[],
                    )
                )
                equal_count += 1
        elif tag == "delete":
            for g_idx in range(i1, i2):
                g_no, g_txt, _ = good_items[g_idx]
                rows.append(
                    DiffRow(
                        kind="delete",
                        good_lineno=g_no,
                        good_text=g_txt,
                        test_lineno=None,
                        test_text="",
                        good_spans=[],
                        test_spans=[],
                    )
                )
                missing_count += 1
        elif tag == "insert":
            for t_idx in range(j1, j2):
                t_no, t_txt, _ = test_items[t_idx]
                rows.append(
                    DiffRow(
                        kind="insert",
                        good_lineno=None,
                        good_text="",
                        test_lineno=t_no,
                        test_text=t_txt,
                        good_spans=[],
                        test_spans=[],
                    )
                )
                extra_count += 1
        elif tag == "replace":
            len_g = i2 - i1
            len_t = j2 - j1
            paired = min(len_g, len_t)
            for offset in range(paired):
                g_no, g_txt, _ = good_items[i1 + offset]
                t_no, t_txt, _ = test_items[j1 + offset]
                g_spans, t_spans = _compute_inline_spans(g_txt, t_txt)
                rows.append(
                    DiffRow(
                        kind="replace",
                        good_lineno=g_no,
                        good_text=g_txt,
                        test_lineno=t_no,
                        test_text=t_txt,
                        good_spans=g_spans,
                        test_spans=t_spans,
                    )
                )
                changed_count += 1
            for offset in range(paired, len_g):
                g_no, g_txt, _ = good_items[i1 + offset]
                rows.append(
                    DiffRow(
                        kind="delete",
                        good_lineno=g_no,
                        good_text=g_txt,
                        test_lineno=None,
                        test_text="",
                        good_spans=[],
                        test_spans=[],
                    )
                )
                missing_count += 1
            for offset in range(paired, len_t):
                t_no, t_txt, _ = test_items[j1 + offset]
                rows.append(
                    DiffRow(
                        kind="insert",
                        good_lineno=None,
                        good_text="",
                        test_lineno=t_no,
                        test_text=t_txt,
                        good_spans=[],
                        test_spans=[],
                    )
                )
                extra_count += 1

    hunk_count = _count_hunks(rows)
    is_identical = has_both and changed_count == 0 and missing_count == 0 and extra_count == 0
    stats = DiffStats(
        equal_lines=equal_count,
        changed_lines=changed_count,
        missing_lines=missing_count,
        extra_lines=extra_count,
        hunk_count=hunk_count,
        is_identical=is_identical,
        has_both=has_both,
    )

    visible_rows = (
        _filter_diffs_only(rows, opts.context_lines)
        if opts.diffs_only and not is_identical and has_both
        else rows
    )
    hunk_indices = _find_hunk_indices(visible_rows)
    return DiffResult(rows=visible_rows, hunk_indices=hunk_indices, stats=stats)


def format_unified_diff(
    good_text: str,
    test_text: str,
    options: DiffOptions | None = None,
    good_label: str = "Known-Good Board",
    test_label: str = "Test Board",
) -> str:
    """Format a human-readable unified diff report with summary statistics."""
    opts = options or DiffOptions()
    result = compute_side_by_side_diff(good_text, test_text, opts)
    good_items = _prepare_lines(good_text, opts)
    test_items = _prepare_lines(test_text, opts)

    good_lines = [item[1] for item in good_items]
    test_lines = [item[1] for item in test_items]
    diff_lines = list(
        difflib.unified_diff(
            good_lines,
            test_lines,
            fromfile=good_label,
            tofile=test_label,
            lineterm="",
        )
    )

    header = [
        f"# Comparison: {good_label} vs {test_label}",
        (
            f"# Summary: equal={result.stats.equal_lines}, "
            f"changed={result.stats.changed_lines}, "
            f"missing={result.stats.missing_lines}, "
            f"extra={result.stats.extra_lines}, "
            f"hunks={result.stats.hunk_count}"
        ),
        "",
    ]
    if not diff_lines:
        header.append("No differences found.")
        return "\n".join(header) + "\n"
    return "\n".join(header + diff_lines) + "\n"
