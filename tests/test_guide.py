"""Keep the scripting docs truthful.

Every worked example in docs/scripting-guide.html is replayed through the real
runner with the board replies printed on the page, and must send exactly the
commands and reach exactly the verdict the page claims. Condition-table rows are
evaluated, every script on the page and in the agent skill must parse.
"""

from __future__ import annotations

from dataclasses import dataclass, field
from html.parser import HTMLParser
import json
import re
import sys
from pathlib import Path

import pytest

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT))

from script_conditions import parse_condition
from test_scripting import _Sim
from workflow_engine import Workflow, parse_script_text

GUIDE = ROOT / "docs" / "scripting-guide.html"
SKILL = ROOT / ".claude" / "skills" / "board-scripting" / "SKILL.md"
VOID = {"area", "base", "br", "col", "embed", "hr", "img", "input", "link", "meta", "source", "track", "wbr"}


@dataclass
class Node:
    tag: str
    attrs: dict[str, str]
    parent: "Node | None" = None
    children: list["Node | str"] = field(default_factory=list)

    @property
    def classes(self) -> set[str]:
        return set(self.attrs.get("class", "").split())

    def text(self) -> str:
        return "".join(c if isinstance(c, str) else c.text() for c in self.children)

    def find_all(self, tag: str, cls: str | None = None) -> list["Node"]:
        out: list[Node] = []
        for c in self.children:
            if isinstance(c, Node):
                if c.tag == tag and (cls is None or cls in c.classes):
                    out.append(c)
                out.extend(c.find_all(tag, cls))
        return out


class _Tree(HTMLParser):
    def __init__(self) -> None:
        super().__init__(convert_charrefs=True)
        self.root = Node("root", {})
        self.cur = self.root

    def handle_starttag(self, tag: str, attrs: list[tuple[str, str | None]]) -> None:
        node = Node(tag, {k: v or "" for k, v in attrs}, parent=self.cur)
        self.cur.children.append(node)
        if tag not in VOID:
            self.cur = node

    def handle_endtag(self, tag: str) -> None:
        n = self.cur
        while n is not None and n.tag != tag:
            n = n.parent
        if n is not None and n.parent is not None:
            self.cur = n.parent

    def handle_data(self, data: str) -> None:
        self.cur.children.append(data)


def _guide() -> Node:
    tree = _Tree()
    tree.feed(GUIDE.read_text(encoding="utf-8"))
    return tree.root


def _pre_text(pre: Node) -> str:
    text = pre.text()
    return text[1:] if text.startswith("\n") else text  # browsers drop a newline right after <pre>


def _examples() -> list[tuple[str, Node]]:
    root = _guide()
    out = []
    for i, ex in enumerate(root.find_all("div", "ex")):
        for j, run in enumerate(ex.find_all("div", "run")):
            out.append((f"example{i + 1}-run{j + 1}", run))
    return out


def _replies_for(run: Node):
    pres = run.find_all("pre", "reply")

    def replies(cmd: str, n: int) -> list[tuple[float, str]]:
        chunks: list[tuple[float, str]] = []
        for pre in pres:
            if pre.attrs.get("data-cmd") != cmd:
                continue
            if "data-n" in pre.attrs and int(pre.attrs["data-n"]) != n:
                continue
            text = _pre_text(pre)
            ats = [int(a) for a in pre.attrs.get("data-at", "50").split(",")]
            if len(ats) == 1:
                chunks.append((ats[0] / 1000.0, text))
            else:
                lines = text.splitlines(keepends=True)
                assert len(lines) == len(ats), f"data-at needs one time per line for {cmd!r}"
                chunks.extend((a / 1000.0, line) for a, line in zip(ats, lines))
        return chunks

    return replies


EXAMPLES = _examples()


def test_guide_has_examples_for_every_feature() -> None:
    assert len(EXAMPLES) >= 20
    html = GUIDE.read_text(encoding="utf-8")
    for directive in (
        "@wait", "@until", "@idle", "@timeout", "@on_timeout", "@default", "@expect", "@nocompare",
        "@if", "@elif", "@else", "@end", "@repeat", "@break", "@sleep", "@log", "@fail", "@stop",
        "@send", "@ctrl",
    ):
        assert re.search(rf'<pre class="script">[^<]*{re.escape(directive)}\b', html), directive


@pytest.mark.parametrize("name, run", EXAMPLES, ids=[n for n, _ in EXAMPLES])
def test_guide_example_behaves_as_described(name: str, run: Node) -> None:
    ex = run.parent
    while ex is not None and "ex" not in ex.classes:
        ex = ex.parent
    assert ex is not None
    [script_pre] = ex.find_all("pre", "script")
    wf = Workflow(id="g", name=name, steps=parse_script_text(_pre_text(script_pre)))
    sim = _Sim(_replies_for(run))
    done = sim.run(wf, mode="check")
    assert done.result is not None
    expected_sent = json.loads(run.attrs["data-sent"])
    assert sim.sent == expected_sent, "\n".join(done.result.trace)
    want_pass = run.attrs["data-verdict"] == "pass"
    assert done.result.passed is want_pass, "\n".join(done.result.trace)


def test_guide_condition_table_is_correct() -> None:
    rows = [tr for tr in _guide().find_all("tr") if "data-cond" in tr.attrs]
    assert len(rows) >= 8
    for tr in rows:
        cond = parse_condition(tr.attrs["data-cond"])
        got = cond.evaluate(tr.attrs.get("data-out", ""))
        assert got is (tr.attrs["data-want"] == "true"), tr.attrs["data-cond"]


def test_every_guide_script_parses() -> None:
    scripts = _guide().find_all("pre", "script")
    assert len(scripts) >= 25
    for pre in scripts:
        parse_script_text(_pre_text(pre))


def test_guide_section_links_resolve() -> None:
    html = GUIDE.read_text(encoding="utf-8")
    ids = set(re.findall(r'\bid="([^"]+)"', html))
    for target in re.findall(r'href="#([^"]+)"', html):
        assert target in ids, target


def test_agent_skill_is_valid_and_its_examples_parse() -> None:
    text = SKILL.read_text(encoding="utf-8")
    m = re.match(r"---\n(.*?)\n---\n", text, re.S)
    assert m, "SKILL.md needs YAML frontmatter"
    front = dict(line.split(":", 1) for line in m.group(1).splitlines() if ":" in line)
    assert front["name"].strip() == "board-scripting"
    assert 50 < len(front["description"].strip()) <= 1024
    blocks = re.findall(r"```script\n(.*?)```", text, re.S)
    assert blocks
    for block in blocks:
        parse_script_text(block)
    assert len(text) < 12000, "keep the agent reference compact"


# Exact app messages the guide quotes; users search their screen for these.
QUOTED_MESSAGES = [
    "must come right after a command",
    "@wait cannot be combined with @until/@idle",
    "Mixing 'and' with 'or' in one condition is not supported",
    "is never closed — add an @end line after its block.",
    "✓ Script OK — ",
    "✓ TRUE — this condition matches the sample",
    "Board Says Nothing",
    "It waits: ",
    "Type what the board would print:",
    "finished: {how}",
    "matched {step.until} after",
    "→ {'TRUE, running this branch'",
    "Timed out after {step.effective_timeout_ms} ms",
]


@pytest.mark.parametrize("fragment", QUOTED_MESSAGES)
def test_guide_quotes_real_app_messages(fragment: str) -> None:
    source = "".join((ROOT / f).read_text(encoding="utf-8") for f in ("workflow_engine.py", "script_conditions.py", "script_helper.py"))
    assert fragment in source


# Language claims made in SKILL.md and the guide's reference: (script, parses?).
SEMANTICS = [
    ("cmd\n@on_timeout abort\n@until \"x\"", True),
    ("cmd\n@until value \"V=([0-9.]+)\" >3.3", True),
    ("cmd\n@until value \"V=([0-9.]+)\" = 3.3", True),
    ("cmd\n@compare", True),
    ("cmd\n@nocompare", True),
    ("cmd\n@until \"> \"\n@idle 300", True),
    ("cmd\n@until \"a\"\n@until \"b\"", False),
    ("cmd\n@expect \"a\"\n@expect \"b\"", True),
    ("cmd\n@wait 100\n@timeout 5s", False),
    ("cmd\n@wait 100\n@until \"x\"", False),
    ("@if \"a\"\n@else\n@else\n@end", False),
    ("@if \"a\"\n@else\n@elif \"b\"\n@end", False),
    ("@break", False),
    ("cmd\n@until timeout", False),
    ("cmd\n@until empty", False),
    ("@if timeout\n@end\n@if empty\n@end", True),
    ("@repeat 2\n  cmd\n@endrepeat\n@if \"x\"\n@endif", True),
    ("@repeat 100001\n@end", False),
    ("@default until off\n@default idle off\n@default nocompare\ncmd", True),
    ("@end", False),
    ("@if \"a\" and \"b\" or \"c\"\n@end", False),
    ("cmd\n@timeout 25h\n@until \"x\"", False),
    ("cmd\n@timeout 1.5s\n@until \"x\"", True),
    ("@until \"x\"", False),
    ("@ctrl c\n@send \"\"\n@sleep 1s\n@log hi\n@stop\n@fail bye", True),
]


@pytest.mark.parametrize("script, ok", SEMANTICS)
def test_documented_language_rules(script: str, ok: bool) -> None:
    from workflow_engine import ScriptError

    if ok:
        parse_script_text(script)
    else:
        with pytest.raises((ScriptError, ValueError)):
            parse_script_text(script)


def test_wait_before_first_command_sets_default() -> None:
    steps = parse_script_text("@wait 900\na\nb")
    assert [s.wait_ms for s in steps if s.is_command] == [900, 900]


def test_value_uses_last_match_and_group() -> None:
    cond = parse_condition('value "T=([0-9.]+)" > 50')
    assert cond.evaluate("T=60\nT=40") is False
    assert cond.evaluate("T=40\nT=60") is True
    assert cond.evaluate("no temp") is False
