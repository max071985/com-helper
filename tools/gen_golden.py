"""Freeze the behaviour of the original Python implementation as JSON golden files.

The Rust port (crates/comboard-core) must reproduce every value recorded here.
This script needs the Python sources (diff_engine.py, script_conditions.py,
workflow_engine.py, updater.py), which were removed after commit 03dddcc; it is kept
for reference. The JSON files in crates/comboard-core/tests/golden are the spec.

To regenerate the goldens, run it from a checkout of commit 03dddcc, e.g.
`git worktree add ../py 03dddcc`, then copy this script into ../py/tools/.

Run from the repository root of that checkout:  python tools/gen_golden.py
"""

from __future__ import annotations

import json
import re
import sys
import textwrap
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))
sys.path.insert(0, str(ROOT / "tests"))

import diff_engine as de  # noqa: E402
import script_conditions as sc  # noqa: E402
import updater as up  # noqa: E402
import workflow_engine as we  # noqa: E402
from script_helper import QUICK_REFERENCE, SNIPPETS  # noqa: E402

OUT = ROOT / "crates" / "comboard-core" / "tests" / "golden"


def dump(name: str, data: object) -> None:
    OUT.mkdir(parents=True, exist_ok=True)
    path = OUT / f"{name}.json"
    path.write_text(json.dumps(data, ensure_ascii=False, indent=1) + "\n", encoding="utf-8")
    print(f"wrote {path.relative_to(ROOT)} ({path.stat().st_size // 1024} KB)")


# ----------------------------------------------------------------------
# Python text helpers
# ----------------------------------------------------------------------

def py_text_cases() -> dict:
    samples = [
        "", "a", "a\nb", "a\r\nb\rc", "a\x0bb\x0cc\x1cd\x1de\x1ef\x85g\u2028h\u2029i", "trailing\n", "\n\n",
        "  x  ", "\x1c\x1f x \x1f", "\u3000wide\u3000", "tab\tsep", "a\x1fb",
    ]
    floats = [0.0, -0.0, 41.5, 3.3, 3.31, 1e6, 1234567.0, 0.0001, 0.00001234, 1e-10, 123456.0, 100000.0,
              2.5, 0.5, 1.5, 3.14159265, 1e22, 5.0, float("inf"), float("-inf"), float("nan"), 999999.5, 1e16]
    rounds = [0.5, 1.5, 2.5, -0.5, -1.5, 350.00000000000006, 349.99999999999994, 1149.9999999999998, 0.4999999]
    reprs = ["", "abc", "it's", 'say "hi"', 'both \' and "', "tab\there", "ctl\x01\x7f", "back\\slash",
             "uni ⏎ ok", "\u00a0nbsp", "zero\u200bwidth", "emoji 😀", "\u2028sep"]
    pyfloats = ["1", "1.5", " 2 ", "+3", "-4.5", "1e3", "1_000", "1__0", "_1", "1_", ".5", "5.", "inf", "-Infinity",
                "nan", "abc", "", "1.2.3", "0x10", "١"]
    pyints = ["10", " 10 ", "+5", "-3", "1_000", "1__0", "abc", "", "1.0", "007", "0"]
    return {
        "splitlines": [[s, s.splitlines()] for s in samples],
        "strip": [[s, s.strip()] for s in samples],
        "split_ws": [[s, s.split()] for s in samples],
        "format_g": [[f if f == f and abs(f) != float("inf") else repr(f), f"{f:g}"] for f in floats],
        "round": [[f, round(f)] for f in rounds],
        "repr": [[s, repr(s)] for s in reprs],
        "float": [[s, _try(lambda s=s: float(s))] for s in pyfloats],
        "int": [[s, _try(lambda s=s: int(s))] for s in pyints],
        "fixed": [[f, f"{f:8.3f}", f"{f:.0f}", f"{f:.1f}"] for f in [0.0, 0.0005, 1.2345, 12.0005, 2.5, 3.5, 1234.5678, 59.99]],
    }


def _try(fn):
    try:
        v = fn()
        if isinstance(v, float) and (v != v or v in (float("inf"), float("-inf"))):
            return {"special": repr(v)}
        return {"ok": v}
    except Exception as exc:  # noqa: BLE001
        return {"error": type(exc).__name__}


# ----------------------------------------------------------------------
# Conditions
# ----------------------------------------------------------------------

COND_OUTPUT = "ver\r\n\x1b[32mFW v2.1.0\x1b[0m\r\nTemp=41.5C\r\nV=3.30V\r\nV=3.31V\r\n> "


def condition_cases() -> list:
    conds = [
        '"FW v2"', 'contains "Temp="', "Temp=41.5C", '"fw v2"', 'regex "(?i)fw v2"', r'regex "^FW v\d+\.\d+\.\d+$"',
        r'matches "v2\.[0-9]+"', r'value "Temp=([0-9.]+)" > 40', r'value "Temp=([0-9.]+)" >= 50',
        r'value "V=([0-9.]+)V" == 3.31', r'value "V=([0-9.]+)V" >3.3', r'value "Missing=([0-9]+)" > 0',
        'not "ERROR"', '"FW" and "Temp" and not "ERROR"', '"NOPE" or "Temp"', '"NOPE" or "NADA"', "timeout",
        "empty", "not empty", "not not \"FW\"", "NOT \"FW\"", "Contains Temp", "number \"V=([0-9.]+)\" < 4",
        r'value "V=[0-9.]+" < 4', r'value "(V)=" > 1', r'value "T=([0-9.]+)" = 41.5', r'value "V=([0-9.]+)" != 3.31',
        r'value "V=([0-9.]+)" <= 3.31', r'value "V=([0-9.]+)" < 3.31', "timedout", "timed_out", "> ",
        '">"', "'single quoted'", r'"say \"hi\""', '"C:\\dir"', r"regex '\d+'", r'regex "(?<=Temp=)\d+"',
        r'regex "\d+(?=C)"', r'regex "x{,2}y"', r'regex "a{"', r'regex "[[]"', r'regex "(?P<n>V)=(?P=n)"',
        r'regex "C\Z"', r'regex "> \Z"', r'regex "^> $"', r'regex "^$"', r'regex "v[0-9]+\.[0-9]+"',
        r'regex "up [0-9]+ (min|days)"', r'regex "(?i)error"', r'value "T=([0-9.]+)" > 50',
        '"PASS" and not "WARN"', '"ERROR" or "FAULT"', '"OK"', 'contains "OK"', '"PASS" or "FAIL"',
        r'value "Temp: *([0-9.]+)" < 85', r'value "x=(-?[0-9.e]+)" > 0', 'regex "[0-9]{2,}"',
    ]
    outputs = [
        COND_OUTPUT, "", " \r\n ", "link OK", "link ok", "ERROR: fan", "FW v2.14", "Error 42", "T=41.5",
        "PASS (WARN: slow)", "FAULT 3", "V=3.05\n> ", "x=1e3 x=-2.5e-1", "Temp:   88.2\n", "up 12 min\n> ",
        "a single quoted text", 'he said: say "hi"', "path C:\\dir ok", "VV=V", "x{,2}y xxy", "a{ b", "[x]",
        "V=V", "> ", "line\n\nend", "\x1b]0;title\x07Temp=90\x1b[0m", "ver\rcarriage> ", "abc 123 ms", "y",
    ]
    cases = []
    for cond in conds:
        for i, output in enumerate(outputs):
            for timed_out in (False, True) if i < 3 else (False,):
                cases.append(_cond_case(cond, output, timed_out))
    bad = [
        "", "   ", '"unterminated', '"a" and "b" or "c"', 'regex "([unclosed"', 'value "x=([0-9]+)" ~ 3',
        'value "x=([0-9]+)" > abc', '"a" "b"', "and", "contains", "regex", "value \"x\"", "value \"x\" >",
        "not", "\"a\" and", "or \"b\"", "'open", r'regex "(?i"', r'regex "a)"', 'value "x" "<" 3',
        r'regex "x{2,1}"', 'value "(" > 1', "a b",
    ]
    for cond in bad:
        cases.append(_cond_case(cond, "x", False))
    return cases


def _cond_case(cond: str, output: str, timed_out: bool) -> dict:
    case: dict = {"cond": cond, "output": output, "timed_out": timed_out}
    try:
        parsed = sc.parse_condition(cond)
    except sc.ConditionError as exc:
        case["error"] = str(exc)
        return case
    ok, lines = sc.explain_condition(cond, output, timed_out)
    case.update(
        {
            "result": ok,
            "lines": lines,
            "describe": parsed.describe(),
            "source": parsed.source,
            "uses_status_terms": parsed.uses_status_terms,
            "joiner": parsed.joiner,
        }
    )
    return case


# ----------------------------------------------------------------------
# Scripts: parse / format / compile
# ----------------------------------------------------------------------

def guide_runs() -> list:
    import test_guide as tg

    runs = []
    for name, run in tg.EXAMPLES:
        ex = run.parent
        while ex is not None and "ex" not in ex.classes:
            ex = ex.parent
        [script_pre] = ex.find_all("pre", "script")
        entries = []
        for pre in run.find_all("pre", "reply"):
            text = tg._pre_text(pre)
            ats = [int(a) for a in pre.attrs.get("data-at", "50").split(",")]
            if len(ats) == 1:
                chunks = [[ats[0] / 1000.0, text]]
            else:
                lines = text.splitlines(keepends=True)
                chunks = [[a / 1000.0, line] for a, line in zip(ats, lines)]
            n = int(pre.attrs["data-n"]) if "data-n" in pre.attrs else None
            entries.append({"cmd": pre.attrs["data-cmd"], "n": n, "chunks": chunks})
        runs.append(
            {
                "name": f"guide-{name}",
                "script": tg._pre_text(script_pre),
                "replies": entries,
                "mode": "check",
                "expect_sent": json.loads(run.attrs["data-sent"]),
                "expect_pass": run.attrs["data-verdict"] == "pass",
            }
        )
    return runs


def guide_scripts() -> list[str]:
    import test_guide as tg

    return [tg._pre_text(p) for p in tg._guide().find_all("pre", "script")]


def skill_scripts() -> list[str]:
    text = (ROOT / ".claude" / "skills" / "board-scripting" / "SKILL.md").read_text(encoding="utf-8")
    return re.findall(r"```script\n(.*?)```", text, re.S)


def quick_reference_scripts() -> list[str]:
    out = []
    for line in QUICK_REFERENCE.splitlines():
        code = line[:24].strip() if line.startswith("  @") else ""
        if not code or "<" in code or "..." in code:
            continue
        if code.startswith(("@timeout", "@on_timeout")):
            out.append(f'cmd\n@until "x"\n{code}\n')
        elif code.startswith(("@wait", "@until", "@idle", "@expect", "@nocompare")):
            out.append(f"cmd\n{code}\n")
        elif code.startswith(("@if", "@elif", "@else", "@end", "@repeat", "@break")):
            continue
        else:
            out.append(code + "\n")
    return out


ALL_DIRECTIVES_SCRIPT = textwrap.dedent(
    r"""
    @default timeout 5s
    # version check
    ver
    @until "> "
    @expect regex "v[0-9]+"
    @if contains "v2."
      @log new firmware
      selftest --full
      @until "DONE" or "ERROR"
      @timeout 2m
      @on_timeout stop
      @expect not "ERROR"
    @elif regex "v1\.[0-9]+"
      selftest
      @idle 300
    @else
      @fail "Unknown firmware"
    @end
    @repeat 5
      status
      @until regex "state=\w+"
      @on_timeout continue
      @nocompare
      @if "READY"
        @break
      @end
      @sleep 1s
    @end
    @if not "READY" and not timeout
      @stop
    @end
    @ctrl c
    @send "@raw text"
    @send "#hash"
    @send ""
    reset
    @wait 1500
    @log "quoted" and "more"
    @fail  spaced message
    """
)

EXTRA_SCRIPTS = [
    ALL_DIRECTIVES_SCRIPT,
    "@wait 250\nver\nstatus\n@wait 900\n",
    "\nfirst\n@default until \"> \"\n@default timeout 3000\nsecond\nthird\n@wait 100\nfourth\n@idle 200\n"
    "@default wait 700\nfifth\n@default nocompare\nsixth\n",
    "a\n@wait 2s\nb\n@until \"x\"\n@timeout 1.5m\n@sleep 250ms\n",
    "ver\r\nstatus\r\n",
    "  indented\n\tTabbed\n# one\n# two\n## three\ncmd\n",
    "cmd # not a comment\n",
    "@SEND \"Up\"\n@Until \"x\"\n",
    "x\n@until \"> \"\n@idle 300\n@timeout 2000\n@on_timeout abort\n@expect \"a\"\n@expect 'b'\n@compare\n",
    "@default until off\n@default idle 250\n@default timeout off\n@default on_timeout continue\n@default compare off\na\n"
    "@default compare yes\n@default idle none\n@default wait 1m\nb\n",
    "@default on_timeout abort\n@default until \"$ \"\nc\n@until \"done\"\n",
    "@send   spaced text   \n@send 'single \\' quote'\n@send \"a\\\"b\"\n@send \"unclosed\n@send \"two\" \"parts\"\n",
    "@ctrl C\n@ctrl [\n@ctrl @\n@ctrl _\n",
    "@log\n@log   \"  padded  \"\n@echo hi\n@fail\n@fail 'x'\n@log \"a\" b\n@log 'it''s'\n",
    "@repeat 0\nx\n@end\n@repeat 100000\n@break\n@endrepeat\n",
    "@if \"a\"\n@elif \"b\"\n@elif \"c\"\n@else\n@endif\n",
    "@sleep 1.5s\n@sleep 0\n@sleep 1500\n@sleep 2m\n",
    "cmd\n@wait 1.2345s\n",
    "cmd\n@wait 0\n",
    "@if timeout\n@end\n@if empty\n@end\n",
    "a\x0bb\x0cc\n",
    "unicode ✓ — ünïcödé\n@until \"✓\"\n",
    "@send \"\\x\"\n",
    "x\n@nocompare\n@nocompare\n",
    "@if \"x\"\n  @log inside\n@end\n@send \"   lead\"\n@send \"tail   \"\n",
    "x\n@until value \"V=([0-9.]+)\" >3.3\n",
    "x\n@expect value \"V=([0-9.]+)\" = 3.3\n",
]

BAD_SCRIPTS = [
    "ver\n@if \"x\"\nreset\n", "ver\n@else\n", "@if \"a\"\n@else\n@elif \"b\"\n@end\n", "@end\n", "@break\n",
    "@repeat 2\n@if \"a\"\n@end\n", "ver\n@if \"a\"\n@until \"x\"\n@end\n", "@sleep 10\n@wait 5\n",
    "ver\n@until \"x\"\n@wait 100\n", "ver\n@timeout 100\n", "ver\n@on_timeout explode\n", "ver\n@until timeout\n",
    "ver\n@until \"a\" or \"b\" and \"c\"\n", "ver\n@frobnicate\n", "@repeat lots\n@end\n", "ver\n@wait abc\n",
    "ver\n@idle 0\n", "@ctrl cc\n", "@\n", "ver\n@until \"x\"\n@until \"y\"\n", "@default banana 3\n",
    "@wait\n", "x\n@wait\n", "x\n@until\n", "x\n@idle\n", "x\n@timeout\n", "x\n@on_timeout\n", "@default\n",
    "@default wait\n", "@default compare maybe\n", "@default on_timeout boom\n", "@default until timeout\n",
    "x\n@nocompare now\n", "@else x\n", "@repeat\n", "@repeat -1\n", "@repeat 100001\n", "@sleep\n",
    "@sleep -5\n", "x\n@wait 25h\n", "x\n@timeout 0\n@until \"a\"\n", "@ctrl\n", "@ctrl 1\n", "@if\n@end\n",
    "@if \"a\" \"b\"\n@end\n", "x\n@expect\n", "x\n@expect regex \"(\"\n", "@elif \"x\"\n",
    "@repeat 2\n@else\n@end\n", "@if \"a\"\n@else\n@else\n@end\n", "x\n@wait 1e3\n", "x\n@until empty\n",
    "@123\n", "@if \"a\"\n@repeat 2\n@end\n", "x\n@wait 1.5.5s\n", "x\n@wait nan\n", "x\n@wait -1\n",
    "x\n@wait 1h\n", "x\n@until \"a\"\n@timeout 1.5x\n",
]


def step_view(step: we.WorkflowStep) -> dict:
    return {
        "display": we.step_display_text(step),
        "wait": we.describe_wait(step),
        "wait_long": we.describe_wait_long(step),
        "smart": step.uses_smart_wait,
        "effective_timeout_ms": step.effective_timeout_ms,
    }


def script_cases() -> list:
    scripts = []
    scripts += guide_scripts()
    scripts += skill_scripts()
    scripts += [body for _t, _d, body in SNIPPETS]
    scripts += quick_reference_scripts()
    import test_guide as tg

    scripts += [s for s, _ok in tg.SEMANTICS]
    scripts += EXTRA_SCRIPTS
    scripts += BAD_SCRIPTS
    cases = []
    seen = set()
    for text in scripts:
        if text in seen:
            continue
        seen.add(text)
        cases.append(_script_case(text))
    return cases


def _script_case(text: str) -> dict:
    case: dict = {"script": text}
    try:
        steps = we.parse_script_text(text)
    except we.ScriptError as exc:
        case["error"] = {"message": str(exc), "line": exc.line, "step_index": exc.step_index}
        try:
            loose = we.parse_script_text(text, validate_blocks=False)
            case["loose_steps"] = [s.to_dict() for s in loose]
        except we.ScriptError as exc2:
            case["loose_error"] = {"message": str(exc2), "line": exc2.line}
        return case
    formatted = we.format_script_text(steps)
    case.update(
        {
            "steps": [s.to_dict() for s in steps],
            "formatted": formatted,
            "formatted_wait_250": we.format_script_text(steps, default_wait_ms=250),
            "summary": we.summarize_steps(steps),
            "views": [step_view(s) for s in steps],
            "depths": we.step_depths(steps),
            "matches_self": we.script_matches_steps(text, steps),
            "matches_formatted": we.script_matches_steps(formatted, steps),
            "default_wait_250": [s.to_dict() for s in we.parse_script_text(text, default_wait_ms=250)],
        }
    )
    return case


def compile_cases() -> list:
    """compile_program on hand-built step lists (bypassing the parser)."""
    S = we.WorkflowStep
    lists = [
        [S(command="ver"), S(command="", kind="else")],
        [S(command="", kind="if", arg='"x"'), S(command="a")],
        [S(command="", kind="repeat", arg="abc"), S(command="", kind="end")],
        [S(command="", kind="repeat", arg="-2"), S(command="", kind="end")],
        [S(command="", kind="sleep", arg="9999999999")],
        [S(command="x", until="timeout")],
        [S(command="x", expects=['regex "("'])],
        [S(command="x", on_timeout="bogus")],
        [S(command="", kind="if", arg="")],
        [S(command="", kind="repeat", arg=" 3 "), S(command="", kind="break"), S(command="", kind="end")],
        [S(command="", kind="break")],
        [S(command="", kind="end")],
        [S(command="", kind="if", arg='"a"'), S(command="", kind="repeat", arg="1"), S(command="", kind="elif", arg='"b"')],
        [S(command="", kind="if", arg='"a"'), S(command="", kind="else"), S(command="", kind="elif", arg='"b"')],
    ]
    out = []
    for steps in lists:
        case: dict = {"steps": [s.to_dict() for s in steps]}
        try:
            prog = we.compile_program(steps)
            case["ok"] = {
                "next_branch": prog.next_branch,
                "chain_end": prog.chain_end,
                "loop_end": prog.loop_end,
                "loop_start": prog.loop_start,
                "break_target": prog.break_target,
                "numbers": prog.numbers,
            }
        except we.ScriptError as exc:
            case["error"] = {"message": exc.message, "step_index": exc.step_index}
        out.append(case)
    return out


# ----------------------------------------------------------------------
# Runner simulations
# ----------------------------------------------------------------------

class Sim:
    """Same algorithm as tests/test_scripting.py::_Sim, with a JSON reply spec and optional abort."""

    def __init__(self, entries: list[dict]):
        self.now = 0.0
        self.runner = we.WorkflowRunner(clock=lambda: self.now)
        self.entries = entries
        self.sent: list[list[str]] = []
        self.pending: list[tuple[float, str]] = []
        self.counts: dict[str, int] = {}
        self.messages: list[str] = []
        self.details: list[str] = []
        self.wakes: list[float | None] = []

    def _on_send(self, action: we.RunnerAction) -> None:
        cmd = action.command
        self.sent.append([cmd, action.line_ending])
        n = self.counts.get(cmd, 0)
        self.counts[cmd] = n + 1
        for e in self.entries:
            if e["cmd"] == cmd and (e.get("n") is None or e["n"] == n):
                for delay, text in e["chunks"]:
                    self.pending.append((self.now + delay, text))
        self.pending.sort(key=lambda x: x[0])

    def run(self, wf, mode="check", step=0.01, limit=3600.0, abort_at=None, options=None):
        action = self.runner.start(wf, mode=mode, options=options, now=self.now)
        while True:
            self.messages.extend(action.messages)
            if action.detail and (not self.details or self.details[-1] != action.detail):
                self.details.append(action.detail)
            if action.kind == "send":
                self._on_send(action)
                self.wakes.append(self.runner.next_wake_time())
            if action.kind == "complete":
                return action
            assert self.now < limit, "simulation did not finish"
            self.now += step
            while self.pending and self.pending[0][0] <= self.now:
                _, text = self.pending.pop(0)
                self.runner.feed_output(text, now=self.now)
            if abort_at is not None and self.now >= abort_at:
                action = self.runner.abort("Stopped by user", now=self.now)
                continue
            action = self.runner.tick(self.now)


def opts_to_dict(o: de.DiffOptions) -> dict:
    return {
        "strip_ansi": o.strip_ansi, "ignore_whitespace": o.ignore_whitespace, "ignore_timestamps": o.ignore_timestamps,
        "ignore_blank_lines": o.ignore_blank_lines, "ignore_case": o.ignore_case, "diffs_only": o.diffs_only,
        "context_lines": o.context_lines,
    }


def stats_dict(s: de.DiffStats) -> dict:
    return {
        "equal_lines": s.equal_lines, "changed_lines": s.changed_lines, "missing_lines": s.missing_lines,
        "extra_lines": s.extra_lines, "hunk_count": s.hunk_count, "is_identical": s.is_identical, "has_both": s.has_both,
    }


def result_dict(r: we.WorkflowTestResult) -> dict:
    return {
        "workflow_name": r.workflow_name,
        "passed": r.passed, "aborted": r.aborted, "abort_reason": r.abort_reason,
        "passed_steps": r.passed_steps, "failed_steps": r.failed_steps, "total_steps": r.total_steps,
        "skipped_steps": r.skipped_steps,
        "full_expected_log": r.full_expected_log, "full_actual_log": r.full_actual_log,
        "full_diff_stats": stats_dict(r.full_diff.stats),
        "steps": [
            {
                "step_index": s.step_index, "command": s.command, "expected_output": s.expected_output,
                "actual_output": s.actual_output, "passed": s.passed, "duration_ms": s.duration_ms, "error": s.error,
                "skipped": s.skipped, "kind": s.kind, "compared": s.compared, "counted": s.counted,
                "diff_stats": stats_dict(s.diff_result.stats),
            }
            for s in r.step_results
        ],
        "report": we.format_test_report(r) if len(r.trace) <= 400 else {"sha256": __import__("hashlib").sha256(we.format_test_report(r).encode("utf-8")).hexdigest()},
    }


def squash(items: list) -> object:
    """Long lists (runaway-loop traces) are stored as head, tail, length and SHA-256 of the JSON lines."""
    if len(items) <= 400:
        return list(items)
    import hashlib

    h = hashlib.sha256()
    for it in items:
        h.update(json.dumps(it, ensure_ascii=False).encode("utf-8"))
        h.update(b"\n")
    return {"len": len(items), "head": list(items[:50]), "tail": list(items[-50:]), "sha256": h.hexdigest()}


def record_dict(rec: we.RunRecord) -> dict:
    return {
        "outputs": list(rec.outputs), "errors": list(rec.errors), "durations": list(rec.durations),
        "executed": list(rec.executed), "full_log": rec.full_log, "aborted": rec.aborted,
        "abort_reason": rec.abort_reason, "check_failures": rec.check_failures, "trace": squash(list(rec.trace)),
    }


def action_dict(sim: Sim, action: we.RunnerAction) -> dict:
    out: dict = {
        "sent": sim.sent, "messages": squash(sim.messages), "details": squash(sim.details), "wakes": sim.wakes, "end_time": sim.now,
        "record": record_dict(action.record) if action.record is not None else None,
        "result": result_dict(action.result) if action.result is not None else None,
        "captured_steps": [s.to_dict() for s in action.captured_steps] if action.captured_steps is not None else None,
        "captured_full_log": action.captured_full_log,
    }
    return out


def R(cmd, *chunks, n=None):
    return {"cmd": cmd, "n": n, "chunks": [[d, t] for d, t in chunks]}


RUN_SCENARIOS = [
    {
        "name": "until-split-chunks",
        "script": 'build\n@until "DONE"\n@timeout 5000\nnext\n',
        "replies": [R("build", (0.10, "building...\r\nDO"), (0.50, "NE\r\n"), (0.55, "> ")), R("next", (0.05, "n\r\n"))],
    },
    {
        "name": "until-streaming-settle-cap",
        "script": 'stream\n@until "GO"\n@timeout 30s\n',
        "replies": [R("stream", *[(0.1 * i, f"tick {i}\n" + ("GO\n" if i == 3 else "")) for i in range(1, 60)])],
    },
    {
        "name": "idle-long-command",
        "script": "dump\n@idle 500\n@timeout 60s\nafter\n",
        "replies": [R("dump", *[(0.3 * i, f"line {i}\n") for i in range(1, 30)]), R("after", (0.01, "ok\n"))],
    },
    {
        "name": "idle-silent",
        "script": "quiet\n@idle 200\n",
        "replies": [],
    },
    {
        "name": "timeout-fail",
        "script": 'a\n@until "never"\n@timeout 1s\nb\n',
        "replies": [R("a", (0.1, "nope\n")), R("b", (0.05, "b\n"))],
    },
    {
        "name": "timeout-continue",
        "script": 'a\n@until "never"\n@timeout 1s\n@on_timeout continue\n@if timeout\n  @ctrl c\n  @log hung\n@end\nb\n',
        "replies": [R("a", (0.1, "nope\n")), R("b", (0.05, "b\n"))],
    },
    {
        "name": "timeout-stop",
        "script": 'a\n@until "never"\n@timeout 1s\n@on_timeout stop\nb\n',
        "replies": [R("a", (0.1, "nope\n"))],
    },
    {
        "name": "idle-timeout",
        "script": "a\n@idle 300\n@timeout 1s\n",
        "replies": [R("a", *[(0.1 * i, ".") for i in range(1, 30)])],
    },
    {
        "name": "until-and-idle",
        "script": 'a\n@until "X"\n@idle 300\n@timeout 5s\n',
        "replies": [R("a", (0.2, "X"), (0.4, "Y"), (0.6, "Z"))],
    },
    {
        "name": "default-timeout",
        "script": '@default until "> "\n@default timeout 2s\na\nb\n@timeout 4s\n',
        "replies": [R("a", (0.1, "x\n")), R("b", (3.0, "> "))],
    },
    {
        "name": "fixed-waits",
        "script": "a\n@wait 0\nb\n@wait 1234\nc\n",
        "replies": [R("a", (0.0, "A\n")), R("b", (0.5, "B\n")), R("c", (0.2, "C\n"))],
    },
    {
        "name": "nested-if-chain",
        "script": 'ver\n@until "> "\n@if "v2"\n  @if "beta"\n    @log beta\n  @elif "rc"\n    @log rc\n  @else\n    @log final\n  @end\n  x\n@elif "v1"\n  y\n@else\n  z\n@end\ndone\n',
        "replies": [R("ver", (0.1, "v2 rc\n> ")), R("x", (0.1, "x\n")), R("done", (0.1, "d\n"))],
    },
    {
        "name": "repeat-poll-ready",
        "script": '@repeat 5\n  status\n  @until "> "\n  @nocompare\n  @if contains "READY"\n    @break\n  @end\n  @sleep 1s\n@end\n@if not contains "READY"\n  @fail never\n@end\nstart\n',
        "replies": [R("status", (0.1, "BUSY\n> "), n=0), R("status", (0.1, "BUSY\n> "), n=1),
                    R("status", (0.1, "READY\n> "), n=2), R("start", (0.1, "go\n"))],
    },
    {
        "name": "repeat-exhausted-and-zero",
        "script": '@repeat 0\n  never\n@end\n@repeat 3\n  poll\n  @wait 100\n@end\n@if not "OK"\n  @fail no ok\n@end\n',
        "replies": [R("poll", (0.01, "BUSY\n"))],
    },
    {
        "name": "nested-loops-break-inner",
        "script": '@repeat 2\n  outer\n  @repeat 3\n    inner\n    @wait 50\n    @if "stop"\n      @break\n    @end\n  @end\n@end\n',
        "replies": [R("outer", (0.01, "o\n")), R("inner", (0.01, "go\n"), n=0), R("inner", (0.01, "stop\n"), n=1),
                    R("inner", (0.01, "stop\n"), n=2)],
    },
    {
        "name": "expect-checks",
        "script": 'a\n@until "> "\n@expect "OK"\n@expect not "ERR"\n@expect value "T=([0-9.]+)" < 50\nb\n@expect empty\n@log done\n',
        "replies": [R("a", (0.1, "OK ERR T=60\n> ")), R("b", (0.1, ""))],
    },
    {
        "name": "stop-early",
        "script": 'a\n@stop\nb\n',
        "replies": [R("a", (0.1, "x"))],
    },
    {
        "name": "runaway-loop",
        "script": '@repeat 100000\n  @log spin\n@end\n',
        "replies": [],
    },
    {
        "name": "ctrl-and-send",
        "script": '@ctrl c\n@send ""\n@send "@raw"\n@sleep 100\nlast\n',
        "replies": [],
        "workflow": {"line_ending": "\n"},
    },
    {
        "name": "abort-midway",
        "script": 'a\n@until "never"\n@timeout 10s\nb\n',
        "replies": [R("a", (0.2, "partial"))],
        "abort_at": 1.0,
    },
    {
        "name": "abort-during-sleep",
        "script": "a\n@sleep 5s\nb\n",
        "replies": [R("a", (0.1, "x"))],
        "abort_at": 2.0,
    },
    {
        "name": "unicode-and-ansi",
        "script": 'u\n@until "✓"\n@expect regex "(?i)ÜBER"\n',
        "replies": [R("u", (0.1, "\x1b[32müber ✓\x1b[0m\r\n"))],
    },
    {
        "name": "log-fail-messages",
        "script": "@log hello\n@log \"  spaced  \"\na\n@fail Bad thing\nb\n",
        "replies": [R("a", (0.1, "a\n"))],
    },
    {
        "name": "elif-else-skip-reporting",
        "script": 'v\n@until "> "\n@if "v1"\n  one\n@elif "v2"\n  two\n@else\n  three\n@end\n',
        "replies": [R("v", (0.1, "v2\n> ")), R("two", (0.1, "2\n"))],
    },
    {
        "name": "streaming-after-match-no-idle",
        "script": 's\n@until "MATCH"\n@timeout 20s\n',
        "replies": [R("s", (0.1, "MATCH\n"), *[(0.1 + 0.05 * i, "x") for i in range(1, 80)])],
    },
]

TEST_FLOWS = [
    {
        "name": "baseline-then-test-branches",
        "script": 'ver\n@until "> "\n@if "v2"\n  selftest\n  @until "> "\n@else\n  oldtest\n  @until "> "\n@end\nuptime\n@until "> "\n@nocompare\n',
        "baseline_replies": [R("ver", (0.1, "v2\n> ")), R("selftest", (0.2, "PASS\n> ")), R("uptime", (0.1, "up 3 days\n> "))],
        "test_replies": [R("ver", (0.1, "v2\n> ")), R("selftest", (0.2, "FAIL\n> ")), R("uptime", (0.1, "up 1 min\n> "))],
        "reeval_options": {"ignore_whitespace": True, "ignore_timestamps": True},
    },
    {
        "name": "baseline-skipped-branch-then-other",
        "script": 'ver\n@until "> "\n@if "v2"\n  a\n  @until "> "\n@else\n  b\n  @until "> "\n@end\n',
        "baseline_replies": [R("ver", (0.1, "v2\n> ")), R("a", (0.1, "A\n> "))],
        "test_replies": [R("ver", (0.1, "v1\n> ")), R("b", (0.1, "B\n> "))],
        "second_baseline_replies": [R("ver", (0.1, "v1\n> ")), R("b", (0.1, "B\n> "))],
    },
    {
        "name": "test-timestamps-filter",
        "script": "boot\n@wait 300\n",
        "baseline_replies": [R("boot", (0.1, "[0.100] Boot OK\nVoltage=3.3V\n"))],
        "test_replies": [R("boot", (0.1, "[0.200] Boot OK\nVoltage=1.8V\n"))],
        "reeval_options": {"ignore_timestamps": True, "diffs_only": True},
    },
    {
        "name": "aborted-baseline",
        "script": 'a\n@until "x"\n@timeout 5s\n',
        "baseline_replies": [R("a", (0.1, "partial"))],
        "baseline_abort_at": 0.5,
        "test_replies": [R("a", (0.1, "x"))],
    },
]


def run_cases() -> list:
    out = []
    for sc_ in guide_runs() + RUN_SCENARIOS:
        wf = we.Workflow(id="g", name=sc_["name"], steps=we.parse_script_text(sc_["script"]), **sc_.get("workflow", {}))
        sim = Sim(sc_["replies"])
        action = sim.run(wf, mode=sc_.get("mode", "check"), abort_at=sc_.get("abort_at"))
        case = dict(sc_)
        case["outcome"] = action_dict(sim, action)
        out.append(case)
    for flow in TEST_FLOWS:
        case = dict(flow)
        steps = we.parse_script_text(flow["script"])
        wf = we.Workflow(id="f", name=flow["name"], steps=steps)
        sim = Sim(flow["baseline_replies"])
        base = sim.run(wf, mode="baseline", abort_at=flow.get("baseline_abort_at"))
        case["baseline"] = action_dict(sim, base)
        captured = base.captured_steps if base.captured_steps is not None else steps
        wf2 = we.Workflow(id="f", name=flow["name"], steps=[s.copy() for s in captured],
                          known_good_log=base.captured_full_log if base.captured_steps is not None else "",
                          baseline_captured=base.captured_steps is not None)
        if "second_baseline_replies" in flow:
            sim = Sim(flow["second_baseline_replies"])
            base2 = sim.run(wf2, mode="baseline")
            case["baseline2"] = action_dict(sim, base2)
            wf2 = we.Workflow(id="f", name=flow["name"], steps=[s.copy() for s in base2.captured_steps],
                              known_good_log=base2.captured_full_log, baseline_captured=True)
        sim = Sim(flow["test_replies"])
        test = sim.run(wf2, mode="test")
        case["test"] = action_dict(sim, test)
        if "reeval_options" in flow:
            opts = de.DiffOptions(**flow["reeval_options"])
            case["reeval"] = result_dict(we.evaluate_run(wf2, test.record, opts))
        case["test_workflow"] = wf2.to_dict()
        out.append(case)
    return out


def dry_run_cases() -> list:
    scenarios = [
        {"script": 'ver\n@until "> "\n@if "v2"\n  run\n  @until "DONE"\n  @timeout 10m\n@else\n  @fail bad\n@end\n',
         "replies": ["v2.1\n> ", "DONE\n"]},
        {"script": 'ver\n@until "> "\n@if "v2"\n  run\n@else\n  @fail bad\n@end\n', "replies": ["v1\n> "]},
        {"script": 'a\n@until "x"\n@timeout 3s\n@on_timeout continue\n@if timeout\n  @log t/o\n@end\nb\n', "replies": ["", "b"]},
        {"script": "a\n@idle 200\nb\n@wait 50\n", "replies": ["lots\nof\ntext", "y"]},
        {"script": '@repeat 3\n  s\n  @if "R"\n    @break\n  @end\n  @sleep 1s\n@end\n', "replies": ["no", "no", "R"]},
        {"script": "a\nb\n", "replies": ["x"], "stop_after": 1},
    ]
    out = []
    for sc_ in scenarios:
        wf = we.Workflow(id="d", name="dry", steps=we.parse_script_text(sc_["script"]))
        ds = we.DryRunSession(wf)
        prompts = []
        p = ds.start()
        prompts.append(_prompt(p))
        for i, reply in enumerate(sc_["replies"]):
            if p is None:
                break
            if sc_.get("stop_after") == i:
                ds.stop()
                p = None
                break
            p = ds.reply(reply)
            prompts.append(_prompt(p))
        if sc_.get("stop_after") is not None and p is not None:
            ds.stop()
        case = dict(sc_)
        case["prompts"] = prompts
        case["messages"] = ds.messages
        case["finished"] = ds.finished
        case["trace"] = ds.trace
        case["result"] = result_dict(ds.result) if ds.result is not None else None
        out.append(case)
    return out


def _prompt(p):
    if p is None:
        return None
    return {"step_index": p.step_index, "command": p.command, "wait_description": p.wait_description}


# ----------------------------------------------------------------------
# Diff engine
# ----------------------------------------------------------------------

def diff_cases() -> list:
    big_good = "\n".join(f"[{i}.000] line {i % 7} value={i}" for i in range(260))
    big_test_lines = [f"[{i}.500] line {i % 7} value={i}" for i in range(260)]
    big_test_lines[40] = "[40.500] CHANGED"
    del big_test_lines[100:103]
    big_test_lines.insert(200, "inserted line")
    big_test = "\n".join(big_test_lines)
    popular_good = "\n".join(["same"] * 150 + ["x"] + ["same"] * 60)
    popular_test = "\n".join(["same"] * 149 + ["y"] + ["same"] * 61)
    pairs = [
        ("", ""), ("a\n", ""), ("", "b\n"), ("same\n", "same\n"),
        ("[0.100] Boot OK\nVoltage=3.3V\n", "[0.200] Boot OK\nVoltage=1.8V\n"),
        ("a\nb\nc\nd\ne\nf\ng\nh\ni\nj\n", "a\nb\nX\nd\ne\nf\ng\nh\nY\nj\nk\n"),
        ("\x1b[31mred\x1b[0m\r\nline two\r\n\r\n", "red\nline  two\n\n\n"),
        ("Hello World\n12:00:01 tick\n2024-01-02T03:04:05Z start\n(12.5) x\n", "hello   world\n13:01:02 tick\n2025-11-12 23:04:05.123 start\n( 9 ) x\n"),
        ("1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n14\n15\n", "1\n2\n3\nfour\n5\n6\n7\n8\n9\n10\n11\n12\nthirteen\n14\n15\n"),
        ("abc\nxyz\n", "abd\nxyz\nnew\n"), ("only good\n", "totally\ndifferent\nlines\n"),
        ("ünïcödé ✓ ok\n", "unicode ✓ ok\n"), ("a\x0bb\x0cc\x1cd\n", "a\nb\nc\nd\n"),
        ("dup\ndup\ndup\nx\n", "dup\nx\ndup\ndup\n"), (big_good, big_test), (popular_good, popular_test),
        ("The quick brown fox\n", "The quack brown box!\n"), ("  lead\ntrail  \n", "lead\ntrail\n"),
    ]
    option_sets = [
        {}, {"diffs_only": True}, {"diffs_only": True, "context_lines": 0}, {"ignore_timestamps": True},
        {"ignore_whitespace": True, "ignore_case": True}, {"ignore_blank_lines": True}, {"strip_ansi": False},
        {"diffs_only": True, "context_lines": 5, "ignore_timestamps": True, "ignore_whitespace": True},
    ]
    out = []
    for good, test in pairs:
        for o in option_sets:
            opts = de.DiffOptions(**o)
            res = de.compute_side_by_side_diff(good, test, opts)
            out.append(
                {
                    "good": good, "test": test, "options": o,
                    "rows": [
                        [r.kind, r.good_lineno, r.good_text, r.test_lineno, r.test_text,
                         [list(s) for s in r.good_spans], [list(s) for s in r.test_spans], r.is_separator]
                        for r in res.rows
                    ],
                    "hunks": res.hunk_indices,
                    "stats": stats_dict(res.stats),
                    "unified": de.format_unified_diff(good, test, opts),
                    "unified_labels": de.format_unified_diff(good, test, opts, good_label="A", test_label="B"),
                }
            )
    norm = []
    for line in ["[ 1.5 ] x", "(3) y", "2024-01-02 03:04:05,9Z z", "10:11:12.13 w", "  A  b\tC  ", "x2024-01-02T03:04:05"]:
        for o in option_sets:
            norm.append([line, o, de.normalize_for_compare(line, de.DiffOptions(**o))])
    ansi = [[s, de.strip_ansi(s)] for s in ["\x1b[1;31mX\x1b[0m", "\x1b]0;t\x07Y", "\x1b]8;;u\x1b\\Z", "\x1b[?25l", "plain", "\x1b(B"]]
    inline = []
    for a, b in [("abc", "abd"), ("", "x"), ("hello world", "jello world!"), ("✓ok", "✗ok"), ("aaaa", "aa"), ("kitten", "sitting")]:
        sa, sb = de._compute_inline_spans(a, b)
        inline.append([a, b, [list(s) for s in sa], [list(s) for s in sb]])
    return [{"pairs": out, "normalize": norm, "ansi": ansi, "inline": inline}]


# ----------------------------------------------------------------------
# Persistence, baselines, recorder
# ----------------------------------------------------------------------

def json_cases() -> dict:
    step_inputs = [
        {"command": "ver"},
        {"command": "x", "wait_ms": "750", "expected_output": "out", "line_ending": "\n", "note": "n"},
        {"command": 5, "wait_ms": 12.9, "line_ending": None},
        {"command": "x", "wait_ms": -5, "idle_ms": "abc", "timeout_ms": True},
        {"command": "x", "kind": "teleport", "arg": "9"},
        {"command": "", "kind": "if", "arg": '"a"'},
        {"command": "", "kind": None},
        {"command": "x", "on_timeout": "explode", "expects": "notalist", "compare": "false", "has_baseline": 0},
        {"command": "x", "on_timeout": "continue", "expects": ["a", 3], "compare": 0, "has_baseline": "yes"},
        {"command": "x", "until": '"> "', "idle_ms": 300, "timeout_ms": 5000},
        {"command": None, "note": None, "expected_output": None},
        {"command": "x", "wait_ms": None},
        {"command": "x", "wait_ms": " 42 "},
        {"command": "x", "wait_ms": "1e3"},
        {"command": "x", "wait_ms": 3.7},
        {"command": "x", "line_ending": 0},
        {"command": "x", "compare": None, "has_baseline": None},
        {"command": "x", "expects": [], "compare": [], "has_baseline": False},
        {"command": 1.5}, {"command": True}, {"command": [1, 2]}, {"command": {"a": 1}},
    ]
    steps = [{"in": d, "out": we.WorkflowStep.from_dict(d).to_dict()} for d in step_inputs]
    wf_inputs = [
        {"id": "abc", "name": "N", "steps": [{"command": "a"}, "junk", {"command": "", "kind": "end"}],
         "created_at": "2024-01-01T00:00:00+00:00", "updated_at": "2024-01-02T00:00:00+00:00"},
        {"id": "x1", "name": "", "description": None, "line_ending": "\n", "known_good_log": "log",
         "baseline_captured": 1, "created_at": "c", "updated_at": "u", "script_text": "a\n", "steps": []},
        {"id": "x2", "name": "Ünïcode ✓", "created_at": "c", "updated_at": "u", "steps": [{"command": "é"}],
         "known_good_log": "tab\tquote\" back\\ ctl\x01 emoji 😀"},
    ]
    workflows = [{"in": d, "out": we.Workflow.from_dict(d).to_dict()} for d in wf_inputs]
    # Exact bytes of the files Python writes (json.dump indent=2, ensure_ascii=True).
    wfs = [we.Workflow.from_dict(d) for d in wf_inputs]
    store_text = json.dumps({"schema_version": we.WORKFLOW_SCHEMA_VERSION, "workflows": [w.to_dict() for w in wfs]}, indent=2)
    export_text = json.dumps({"schema_version": we.WORKFLOW_SCHEMA_VERSION, "workflow": wfs[2].to_dict()}, indent=2)
    has_baseline = []
    for d in [{}, {"known_good_log": "x"}, {"baseline_captured": True}, {"steps": [{"command": "a", "expected_output": "o"}]}]:
        wf = we.Workflow.from_dict({"id": "i", "name": "n", "created_at": "c", "updated_at": "u", **d})
        has_baseline.append([wf.to_dict(), wf.has_baseline,
                             [we.step_has_baseline(s, wf) for s in [we.WorkflowStep(command="a"), we.WorkflowStep(command="a", has_baseline=False)]]])
    return {"steps": steps, "workflows": workflows, "store_text": store_text, "export_text": export_text,
            "store_input": wf_inputs, "has_baseline": has_baseline}


def carry_over_cases() -> list:
    def mk(script, expected):
        steps = we.parse_script_text(script)
        cmd_i = 0
        for s in steps:
            if s.is_command:
                if cmd_i < len(expected) and expected[cmd_i] is not None:
                    s.expected_output = expected[cmd_i]
                    s.has_baseline = True
                    s.line_ending = "\n"
                cmd_i += 1
        return steps

    pairs = [
        ("a\nb\nc\n", ["A", "B", "C"], "a\n@if \"x\"\n  new\n@end\nb\nc\n"),
        ("a\nb\nc\n", ["A", "B", "C"], "c\nb\na\n"),
        ("a\nb\n", ["A", None], "a\nb\nb\n"),
        ("a\n@ctrl c\nb\n", ["A", "C", "B"], "a\nb\n@ctrl c\n"),
        ("x\n", ["X"], "@log hi\n"),
    ]
    out = []
    for old_s, exp, new_s in pairs:
        old = mk(old_s, exp)
        new = we.parse_script_text(new_s)
        we.carry_over_baselines(old, new)
        out.append({"old": [s.to_dict() for s in old], "new_script": new_s, "result": [s.to_dict() for s in new]})
    return out


def recorder_cases() -> list:
    seqs = [
        [("cmd", 0.0, "ver", None), ("out", 0.1, "v1\n"), ("out", 0.4, "> "), ("cmd", 1.0, "status", "\n"),
         ("cmd", 2.0, "silent", None), ("cmd", 3.0, "slow", "\r"), ("out", 15.0, "late")],
        [("out", 0.0, "preamble"), ("cmd", 0.5, "a", None), ("out", 0.5, ""), ("out", 0.6, "A")],
        [],
    ]
    out = []
    for seq in seqs:
        now = [0.0]
        rec = we.SessionRecorder(line_ending="\n", clock=lambda: now[0])
        rec.record_command("ignored")  # not recording yet
        rec.start(line_ending="\r\n")
        for item in seq:
            now[0] = item[1]
            if item[0] == "cmd":
                rec.record_command(item[2], line_ending=item[3])
            else:
                rec.record_output(item[2])
        session = rec.stop()
        wf = session.to_workflow("  Rec  ")
        out.append({
            "seq": seq, "steps": [s.to_dict() for s in session.steps], "preamble": session.preamble_output,
            "full": session.full_output, "line_ending": session.line_ending,
            "workflow": {k: v for k, v in wf.to_dict().items() if k not in ("id", "created_at", "updated_at")},
        })
    return out


def legacy_eval_cases() -> list:
    wf = we.Workflow(id="l", name="legacy", steps=[
        we.WorkflowStep(command="a", expected_output="A\n"), we.WorkflowStep(command="b", expected_output="B\n"),
        we.WorkflowStep(command="c", expected_output="C\n")], known_good_log="A\nB\nC\n")
    out = []
    for outs, errs, aborted in [(["A\n", "B\n", "C\n"], None, False), (["A\n", "X\n"], None, True),
                                (["A\n", None, "C\n"], [None, None, "boom"], False)]:
        r = we.evaluate_workflow_results(wf, outs, step_durations=[1, 2, 3], step_errors=errs, aborted=aborted,
                                         abort_reason="Stopped" if aborted else "")
        out.append({"outputs": outs, "errors": errs, "aborted": aborted, "result": result_dict(r)})
    return out


# ----------------------------------------------------------------------
# Updater
# ----------------------------------------------------------------------

def updater_cases() -> dict:
    versions = ["1.2.3", "v1.2.3", "V2", "release-1.0", "1.0.0-rc.1", "1.0.0-rc.1+build.5", "1.0.0+meta", "1.0.0-",
                "1.0.0-a..b", "", "abc", "1..2", "v1.2.3-beta.2", "1.2.3.4", "01.2", "1.0.0-alpha", "1.0.0-alpha.1",
                "1.0.0-alpha.beta", "1.0.0-beta.11", "1.0.0-beta.2", "0.1.0", "0.2.0", "v0.10.0", "x_1.0"]
    parse = []
    for v in versions:
        p = up.parse_version(v)
        parse.append([v, None if p is None else [list(p[0]), [list(t) for t in p[1]]]])
    compare = []
    for a in versions:
        for b in versions:
            try:
                compare.append([a, b, up.compare_versions(a, b)])
            except ValueError:
                compare.append([a, b, None])
    newer = [[a, b, up.is_newer_version(a, b)] for a in versions for b in ["0.1.0", "1.0.0", "garbage"]]
    slugs = []
    for s in ["max071985/com-helper", " /owner/repo/ ", "a/b", "-bad/repo", "owner/..", "owner/repo/extra", "",
              "o" * 40 + "/r", "o" * 39 + "/r", "own_er/repo", "owner/re.po_x-1", "owner/" + "r" * 101, "owner"]:
        try:
            slugs.append([s, up.validate_repo_slug(s)])
        except up.UpdateError as exc:
            slugs.append([s, {"error": str(exc)}])
    urls = []
    url_inputs = ["https://github.com/o/r/releases", "http://github.com/x", "https://user:pw@github.com/x",
                  "https://evil.com/x", "https://objects.githubusercontent.com/a", "https://x.githubusercontent.com/a",
                  "https://.githubusercontent.com/a", "https://githubusercontent.com/a", "HTTPS://GitHub.com./x",
                  " https://api.github.com/repos ", "https://github.com.evil.com/", "ftp://github.com/", "",
                  "https://codeload.github.com/z", "https://release-assets.githubusercontent.com/q?x=1",
                  "https://github.com:443/p", "https://user@github.com/x"]
    for u in url_inputs:
        for name, hosts in (("web", up.ALLOWED_WEB_HOSTS), ("download", up.ALLOWED_DOWNLOAD_HOSTS)):
            try:
                urls.append([u, name, up.validate_https_url(u, hosts)])
            except up.UpdateError as exc:
                urls.append([u, name, {"error": str(exc)}])
    base = Path("C:/stage/base")
    staging = []
    for label in ["1.2.3", "v1.2.3", "../../evil", "..", "", "a b/c\\d", "._hidden", "rel/../x"]:
        try:
            staging.append([label, str(up.safe_staging_subdir(label, base_dir=base))])
        except up.UpdateError as exc:
            staging.append([label, {"error": str(exc)}])
    scripts = []
    for pid, src, dst, cleanup in [(1234, "C:/u/new.exe", "C:/app/COMBoardDiff.exe", "C:/u/rel_1"),
                                   (99, "C:/u/new.exe", "C:/app/COMBoardDiff.exe", None),
                                   (0, "C:/u/a.exe", "C:/b.exe", None),
                                   (5, "C:/u/a&b.exe", "C:/b.exe", None),
                                   (5, "C:/u/a.exe", "C:/b.exe", "C:/")]:
        try:
            scripts.append([pid, src, dst, cleanup, up.build_windows_update_script(
                pid, Path(src), Path(dst), Path(cleanup) if cleanup else None)])
        except up.UpdateError as exc:
            scripts.append([pid, src, dst, cleanup, {"error": str(exc)}])
    assets_sets = [
        [["notes.txt", 1], ["COMBoardDiff.zip", 2], ["other.exe", 3]],
        [["thing.zip", 1], ["COMBoardDiff-setup.EXE", 2]],
        [["thing.zip", 1], ["src.tar.gz", 2]],
        [["com-helper-1.0.zip", 1], ["x.zip", 2]],
        [],
    ]
    preferred = []
    for aset in assets_sets:
        assets = [up.ReleaseAsset(name=n, download_url=f"https://github.com/{n}", size=s) for n, s in aset]
        p = up.select_preferred_asset(assets)
        preferred.append([aset, p.name if p else None])
    items = [
        {"tag_name": "v1.2.0", "name": "", "body": "  notes  ", "html_url": "https://github.com/o/r/releases/tag/v1.2.0",
         "published_at": "2026-01-01T00:00:00Z", "prerelease": False, "draft": False,
         "assets": [{"name": "COMBoardDiff.exe", "browser_download_url": "https://github.com/o/r/a.exe", "size": "12",
                     "content_type": "application/x", "digest": "sha256:" + "a" * 64},
                    {"name": "", "browser_download_url": "https://x"}, "junk",
                    {"name": "n.zip", "browser_download_url": "https://github.com/n.zip", "size": "abc"}]},
        {"tag_name": "1.3.0-rc.1", "prerelease": True, "html_url": "https://evil.com/phish"},
        {"tag_name": "draft-x", "draft": True},
        {"tag_name": None, "name": None, "assets": None},
        {"tag_name": "Va", "html_url": None},
        {"tag_name": "v0.9", "assets": "nope"},
        {"tag_name": "nightly"},
        {"tag_name": "v1.10.0"},
    ]
    parsed = []
    for it in items:
        r = up._parse_release_item(it)
        parsed.append([it, _release_dict(r)])
    releases = [up._parse_release_item(it) for it in items if not it.get("draft")]
    order = [r.tag_name for r in up._sort_releases_newest_first(releases)]

    class _Resp:
        def __init__(self, body: bytes):
            self.body = body
            self.headers = {}

        def read(self, n=-1):
            return self.body if n < 0 else self.body[:n]

        def __enter__(self):
            return self

        def __exit__(self, *a):
            return False

    checks = []
    for current, include_pre in [("0.1.0", False), ("0.1.0", True), ("9.9.9", False), ("1.10.0", True)]:
        payload = json.dumps(items).encode()
        res = up.check_for_updates(current_version=current, repo_slug="o/r", include_prereleases=include_pre,
                                   opener=lambda req, timeout: _Resp(payload))
        checks.append({"current": current, "include_pre": include_pre, "status": res.status_message,
                       "update_available": res.update_available,
                       "latest": res.latest_release.tag_name if res.latest_release else None,
                       "releases": [r.tag_name for r in res.available_releases]})
    empty = up.check_for_updates(current_version="0.1.0", repo_slug="o/r", opener=lambda req, timeout: _Resp(b"[]"))
    checks.append({"current": "0.1.0", "include_pre": False, "status": empty.status_message,
                   "update_available": False, "latest": None, "releases": []})
    settings = []
    for d in [{}, {"repo_slug": "bad slug"}, {"repo_slug": "a/b", "include_prereleases": 1, "check_on_startup": "x"}]:
        settings.append([d, up.UpdateSettings.from_dict(d).to_dict()])
    return {
        "parse": parse, "compare": compare, "newer": newer, "slugs": slugs, "urls": urls, "staging": staging,
        "scripts": scripts, "preferred": preferred, "parsed_items": parsed, "sort_order": order, "checks": checks,
        "settings": settings, "constants": {"default_slug": up.DEFAULT_REPO_SLUG, "releases_page": up.RELEASES_PAGE_URL},
    }


def _release_dict(r: up.ReleaseInfo) -> dict:
    return {"tag_name": r.tag_name, "version": r.version, "name": r.name, "body": r.body, "html_url": r.html_url,
            "published_at": r.published_at, "prerelease": r.prerelease, "draft": r.draft,
            "assets": [[a.name, a.download_url, a.size, a.content_type, a.digest] for a in r.assets]}


def main() -> None:
    dump("pytext", py_text_cases())
    dump("conditions", condition_cases())
    dump("scripts", script_cases())
    dump("compile", compile_cases())
    dump("runs", run_cases())
    dump("dryrun", dry_run_cases())
    dump("diff", diff_cases()[0])
    dump("json", json_cases())
    dump("carry_over", carry_over_cases())
    dump("recorder", recorder_cases())
    dump("legacy_eval", legacy_eval_cases())
    dump("updater", updater_cases())


if __name__ == "__main__":
    main()
