"""Condition mini-language used by workflow scripts (@if, @elif, @until, @expect).

Grammar (keywords are case-insensitive)::

    condition := term (("and" | "or") term)*        # mixing and/or is rejected
    term      := "not"* atom
    atom      := "text"                             # output contains the text
               | contains "text"
               | regex "pattern"                    # Python regex, multiline mode
               | value "pattern" OP number          # number captured by pattern vs number
               | timeout                            # last command hit its timeout
               | empty                              # last command printed nothing
               | bareword                           # same as contains "bareword"
    OP        := < | <= | > | >= | == | !=

Strings may use "double" or 'single' quotes. Inside quotes, only the quote
character itself can be escaped (\\" or \\'), every other backslash is kept as
typed, so regular expressions like "\\d+" work without double escaping.

All matching is done on the command's output with ANSI colour codes removed and
line endings normalized to ``\\n``.
"""

from __future__ import annotations

from dataclasses import dataclass
import operator
import re
from typing import Callable

from diff_engine import normalize_line_endings, strip_ansi


class ConditionError(ValueError):
    """Raised when a condition cannot be parsed."""


_KEYWORDS = {"and", "or", "not", "contains", "regex", "matches", "value", "number", "timeout", "empty"}

_OPS: dict[str, Callable[[float, float], bool]] = {
    "<": operator.lt,
    "<=": operator.le,
    ">": operator.gt,
    ">=": operator.ge,
    "==": operator.eq,
    "=": operator.eq,
    "!=": operator.ne,
}

_NUMBER_RE = re.compile(r"[-+]?(?:\d+\.?\d*|\.\d+)(?:[eE][-+]?\d+)?")


def normalize_output(text: str) -> str:
    """Normalize board output for matching: strip ANSI codes and unify line endings."""
    if not text:
        return ""
    return normalize_line_endings(strip_ansi(text))


@dataclass(frozen=True)
class _Token:
    text: str
    quoted: bool
    pos: int


def _tokenize(source: str) -> list[_Token]:
    tokens: list[_Token] = []
    i = 0
    n = len(source)
    while i < n:
        ch = source[i]
        if ch.isspace():
            i += 1
            continue
        if ch in ("'", '"'):
            quote = ch
            start = i
            i += 1
            buf: list[str] = []
            closed = False
            while i < n:
                c = source[i]
                if c == "\\" and i + 1 < n and source[i + 1] == quote:
                    buf.append(quote)
                    i += 2
                    continue
                if c == quote:
                    closed = True
                    i += 1
                    break
                buf.append(c)
                i += 1
            if not closed:
                raise ConditionError(f"Missing closing {quote} quote.")
            tokens.append(_Token("".join(buf), True, start))
            continue
        start = i
        while i < n and not source[i].isspace() and source[i] not in ("'", '"'):
            i += 1
        tokens.append(_Token(source[start:i], False, start))
    return tokens


def _quote(text: str) -> str:
    return '"' + text.replace('"', '\\"') + '"'


@dataclass(frozen=True)
class ConditionTerm:
    """One atom of a condition, optionally negated."""

    kind: str  # contains | regex | value | timeout | empty
    text: str = ""
    op: str = ""
    number: float = 0.0
    negate: bool = False
    pattern: re.Pattern[str] | None = None

    def describe(self) -> str:
        if self.kind == "contains":
            body = _quote(self.text)
        elif self.kind == "regex":
            body = f"regex {_quote(self.text)}"
        elif self.kind == "value":
            num = f"{self.number:g}"
            body = f"value {_quote(self.text)} {self.op} {num}"
        else:
            body = self.kind
        return f"not {body}" if self.negate else body

    def _raw_eval(self, output: str, timed_out: bool) -> tuple[bool, str]:
        if self.kind == "contains":
            found = self.text in output
            return found, "found" if found else "not found"
        if self.kind == "regex":
            assert self.pattern is not None
            m = self.pattern.search(output)
            if m is None:
                return False, "no match"
            snippet = m.group(0)
            if len(snippet) > 40:
                snippet = snippet[:37] + "..."
            return True, f"matched {_quote(snippet)}"
        if self.kind == "value":
            assert self.pattern is not None
            last: re.Match[str] | None = None
            for m in self.pattern.finditer(output):
                last = m
            if last is None:
                return False, "pattern not found"
            captured = last.group(1) if last.re.groups >= 1 and last.group(1) is not None else last.group(0)
            num_match = _NUMBER_RE.search(captured)
            if num_match is None:
                return False, f"no number in {_quote(captured)}"
            value = float(num_match.group(0))
            ok = _OPS[self.op](value, self.number)
            return ok, f"value is {value:g}"
        if self.kind == "timeout":
            return timed_out, "timed out" if timed_out else "did not time out"
        if self.kind == "empty":
            is_empty = output.strip() == ""
            return is_empty, "no output" if is_empty else "has output"
        return False, "unknown"

    def evaluate(self, output: str, timed_out: bool = False) -> bool:
        ok, _ = self._raw_eval(output, timed_out)
        return (not ok) if self.negate else ok

    def explain(self, output: str, timed_out: bool = False) -> str:
        ok, why = self._raw_eval(output, timed_out)
        final = (not ok) if self.negate else ok
        return f"{self.describe()} → {'TRUE' if final else 'false'} ({why})"


@dataclass(frozen=True)
class Condition:
    """A parsed condition that can be evaluated against command output."""

    source: str
    terms: tuple[ConditionTerm, ...]
    joiner: str = "and"

    @property
    def uses_status_terms(self) -> bool:
        """True if the condition refers to timeout/empty (not meaningful in @until)."""
        return any(t.kind in ("timeout", "empty") for t in self.terms)

    def describe(self) -> str:
        return f" {self.joiner} ".join(t.describe() for t in self.terms)

    def evaluate(self, output: str, timed_out: bool = False, normalized: bool = False) -> bool:
        text = output if normalized else normalize_output(output)
        if self.joiner == "or":
            return any(t.evaluate(text, timed_out) for t in self.terms)
        return all(t.evaluate(text, timed_out) for t in self.terms)

    def explain(self, output: str, timed_out: bool = False) -> list[str]:
        """Return one human-readable line per term showing how it evaluated."""
        text = normalize_output(output)
        return [t.explain(text, timed_out) for t in self.terms]


def _parse_number(tok: _Token) -> float:
    try:
        return float(tok.text)
    except ValueError as exc:
        raise ConditionError(f"Expected a number but got '{tok.text}'.") from exc


def _compile_regex(text: str) -> re.Pattern[str]:
    try:
        return re.compile(text, re.MULTILINE)
    except re.error as exc:
        raise ConditionError(f"Invalid regex {_quote(text)}: {exc}.") from exc


def parse_condition(source: str) -> Condition:
    """Parse a condition string into a Condition, raising ConditionError on mistakes."""
    src = (source or "").strip()
    if not src:
        raise ConditionError('Missing condition. Example: "OK"  or  contains "ERROR"  or  timeout')
    tokens = _tokenize(src)
    pos = 0

    def peek() -> _Token | None:
        return tokens[pos] if pos < len(tokens) else None

    def take(what: str) -> _Token:
        nonlocal pos
        if pos >= len(tokens):
            raise ConditionError(f"Expected {what} at the end of the condition.")
        tok = tokens[pos]
        pos += 1
        return tok

    def is_kw(tok: _Token | None, *words: str) -> bool:
        return tok is not None and not tok.quoted and tok.text.lower() in words

    def parse_term() -> ConditionTerm:
        negate = False
        while is_kw(peek(), "not"):
            take("not")
            negate = not negate
        tok = take("a condition")
        if tok.quoted:
            return ConditionTerm(kind="contains", text=tok.text, negate=negate)
        word = tok.text.lower()
        if word == "contains":
            arg = take('the text to look for, e.g. contains "OK"')
            return ConditionTerm(kind="contains", text=arg.text, negate=negate)
        if word in ("regex", "matches"):
            arg = take('a regex pattern, e.g. regex "v\\d+\\.\\d+"')
            return ConditionTerm(kind="regex", text=arg.text, negate=negate, pattern=_compile_regex(arg.text))
        if word in ("value", "number"):
            arg = take('a regex pattern, e.g. value "V=([0-9.]+)" > 3.2')
            pattern = _compile_regex(arg.text)
            op_tok = take("a comparison (<, <=, >, >=, ==, !=)")
            op_text = op_tok.text
            num_text = ""
            if op_tok.quoted:
                raise ConditionError(f"Expected a comparison (<, <=, >, >=, ==, !=) but got {_quote(op_text)}.")
            m = re.fullmatch(r"(<=|>=|==|!=|<|>|=)(.*)", op_text)
            if m is None:
                raise ConditionError(f"Expected a comparison (<, <=, >, >=, ==, !=) but got '{op_text}'.")
            op_text, num_text = m.group(1), m.group(2)
            number = _parse_number(_Token(num_text, False, op_tok.pos)) if num_text else _parse_number(take("a number"))
            return ConditionTerm(kind="value", text=arg.text, op=op_text, number=number, negate=negate, pattern=pattern)
        if word in ("timeout", "timedout", "timed_out"):
            return ConditionTerm(kind="timeout", negate=negate)
        if word == "empty":
            return ConditionTerm(kind="empty", negate=negate)
        if word in ("and", "or", "not"):
            raise ConditionError(f"'{tok.text}' needs something to check on both sides.")
        # Friendly fallback: an unquoted word means "output contains this word".
        return ConditionTerm(kind="contains", text=tok.text, negate=negate)

    terms = [parse_term()]
    joiner: str | None = None
    while pos < len(tokens):
        tok = take("and/or")
        if not is_kw(tok, "and", "or"):
            raise ConditionError(
                f"Unexpected '{tok.text}'. Put text in quotes, e.g. \"{tok.text}\", "
                "or join checks with 'and' / 'or'."
            )
        word = tok.text.lower()
        if joiner is not None and joiner != word:
            raise ConditionError(
                "Mixing 'and' with 'or' in one condition is not supported. "
                "Use a nested @if block instead."
            )
        joiner = word
        terms.append(parse_term())

    return Condition(source=src, terms=tuple(terms), joiner=joiner or "and")


def explain_condition(source: str, output: str, timed_out: bool = False) -> tuple[bool, list[str]]:
    """Parse and evaluate a condition, returning (result, explanation lines). Raises ConditionError."""
    cond = parse_condition(source)
    result = cond.evaluate(output, timed_out)
    lines = cond.explain(output, timed_out)
    if len(cond.terms) > 1:
        lines.append(f"Combined with '{cond.joiner}' → {'TRUE' if result else 'false'}")
    return result, lines
