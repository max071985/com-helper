---
name: board-scripting
description: Write, debug or explain COM Board Diff workflow scripts (serial board CLI automation with @until/@idle/@timeout waits, @if/@elif/@else/@repeat control flow, @expect checks), or change the script language, its runner or its docs (crates/comboard-core/src/conditions.rs, crates/comboard-core/src/workflow/, ui/src/lib/script-help.ts, docs/scripting-guide.html).
---

# Board scripting: language spec and maintenance map

The human guide is `docs/scripting-guide.html` (visual, not for agents). This file is the agent reference.

## Model
- Script = lines. A plain line is a board command, sent followed by the workflow EOL. A line starting with `@` is a directive. A line starting with `#` is a comment, attached as `note` to the next step (never inline after a command). Blank lines and leading indentation are ignored.
- Commands run one at a time. A command ends by fixed wait, `@until` match, `@idle` quiet, or timeout. Its collected output is **the output** that later `@if`/`@elif` read, until the next command ends. Before any command the output is `""`.
- Matching runs on output with ANSI stripped and CRLF/CR changed to LF. It includes the board's echo of the command.
- Steps run multiple times (`@repeat`): the last execution counts. Commands not executed are SKIPPED, which counts as neither pass nor fail.

## Modifiers (must directly follow a command; otherwise a parse error)
| directive | meaning |
|---|---|
| `@wait <dur>` | fixed wait (default 500ms). Before the first command it sets the default (legacy) |
| `@until <cond>` | end when cond matches the accumulated output, then +150ms quiet (capped 2s after match). Re-checked on new output while the step is still waiting (incl. the settle) and on the final output, so a match later output undoes before the step ends is dropped; output after the step ends is not seen. Evaluated only once output has arrived; a match is timed by the arrival of the chunk that completed it, not by the poll. A match still holding at the timeout ends the step as matched, not timed out (unless `@idle` is set). cond cannot use `timeout`/`empty` |
| `@idle <dur>` | end after no bytes for dur (measured from last byte, else from send) |
| `@timeout <dur>` | cap for until/idle (default 10s). Error on a fixed-wait command |
| `@on_timeout fail\|continue\|stop` | default fail (step FAIL, run continues). continue = not a failure, `@if timeout` sees it. stop = FAIL and end run. `abort`=stop |
| `@expect <cond>` | repeatable. Step FAILs if cond is false on its output |
| `@nocompare` / `@compare` | skip / force the diff against the Known-Good baseline |

`@wait` together with `@until`/`@idle` is an error. `@until` and `@idle` combine: match, then quiet for the idle time. Each modifier may appear once per command, except `@expect`.

## Control (allowed anywhere)
`@if <cond>` · `@elif <cond>` · `@else` · `@end` (aliases `@endif`, `@endrepeat`) · `@repeat <0..100000>` · `@break` (innermost repeat) · `@sleep <dur>` (output during a sleep belongs to no step) · `@log <text>` · `@fail [text]` (FAIL and stop) · `@stop` (end, not a failure) · `@send <text|"quoted">` (literal; in quotes `\"`/`\'` and `\u{hex}` (1-6 hex digits) are escapes, other backslashes literal, same for quoted `@log`/`@fail`; `@send ""` = only EOL) · `@ctrl <letter>` (chr(letter-64), no EOL) · `@default wait|until|idle|timeout|on_timeout|compare <v>` / `@default nocompare` (applies to later commands; until/idle accept `off`; any explicit wait-mode on a command replaces the whole default wait mode).
- `dur` = int ms or `Nms` / `Ns` / `Nm` / decimals (`1.5s`), at most 24h.
- Blocks must be balanced. `@elif`/`@else` after `@else` is an error. `@break` outside `@repeat` is an error. There are no variables, no goto, and no inline comments.

## Conditions (`conditions.rs`)
`cond := term ((and|or) term)*` (no mixing and/or) · `term := not* atom` · atom: `"txt"` | `'txt'` | `contains X` | `regex "re"` (alias `matches`; re.MULTILINE; `(?i)` for case-insensitive) | `value "re" OP num` (OP `< <= > >= == != =`, may be glued e.g. `>3.3`; uses the last match; group 1 if any, else the whole match; first number inside) | `timeout` | `empty` (whitespace only) | bareword = contains. Contains is case-sensitive. Inside quotes only `\"`/`\'` is an escape; other backslashes are literal.
- Regex errors fail closed: look-around/back-reference patterns run with a backtracking budget of max(1M, 10 × output length rounded up to a power of two) (`pyregex::backtrack_limit_for`, deterministic per text), so linear scans of long logs succeed and only catastrophic backtracking errors. That term is then false even under `not` (`value` never falls back to an earlier match); `Condition::check` returns `Err` unless other terms decide the result. `@expect` FAILs with `regex "…" is too complex for N KB of output`; `@if` logs it in the trace; `@until` counts it as no match and keeps waiting (more output can still make the pattern match; an erroring condition is re-checked at most once a second while output streams, always once it goes quiet or at the deadline, and a match is still timed by its chunk's arrival), so an unresolved error ends the step at its timeout and is a step error even under `@on_timeout continue`.

## Results
Pass = not aborted, no counted step failed, no `@fail` reached. Command step: error (timeout/expect) → FAIL; else if compare and has baseline → diff (diff filters apply); else PASS ("checks only"). `has_baseline` per step: True after Run on Good executed it, False for new/edited/unexecuted-on-Good, None = legacy (inherit workflow). Run on Good keeps the old baseline for steps it skipped.

## Example
```script
@default until "> "
@default timeout 5s
version
@if regex "v2\.[0-9]+"
  run_pipeline
  @until "DONE" or "ERROR"
  @timeout 10m
  @on_timeout stop
  @expect not "ERROR"
@else
  @fail Unknown firmware
@end
@repeat 30
  status
  @nocompare
  @if "READY"
    @break
  @end
  @sleep 1s
@end
@if not "READY"
  @fail Never ready
@end
```

## Common mistakes to catch
- Waiting for text the echo already contains (`status` + `@until "status"`).
- A modifier after `@end`/`@if` (attach it to a command, or use `@default`).
- `@idle` on a board that is silent before it answers (use `@until`).
- Diffing variable output (add `@nocompare` + `@expect`).
- Mixed and/or (nest `@if`).

## Code map
- `crates/comboard-core/src/conditions.rs`: tokenizer, `parse_condition`, `Condition::check/evaluate/explain/describe` (`check` = tri-state), `normalize_output`.
- `crates/comboard-core/src/workflow/`:
  - `model.rs`: `WorkflowStep` (kind, arg, until, idle_ms, timeout_ms, on_timeout, expects, compare, has_baseline; JSON omits defaults), `Workflow`, constants `DEFAULT_*`, `UNTIL_SETTLE_*`, `MAX_*`, schema version 2;
  - `script.rs`: `parse_script_text` (line errors as `ScriptError` with line), `format_script_text` (must round-trip; the one exception is a plain, non-control command pinned to `line_ending` `""`, which has no script form, so `script_matches_steps` is false for it by design), `compile_program` (jump tables; `ScriptError` step index), `carry_over_baselines`;
  - `run.rs`: `WorkflowRunner` (tick-driven, injectable clock; modes baseline/test/check; `RunRecord`; trace; `mark_sent` restarts the step clock when the write returned; `start_aborted` = stopped before step 1), `SessionRecorder` (a recorded step keeps `line_ending: None` when it equals the recording's EOL; `""` only on control characters), `evaluate_run`, `DryRunSession`, `format_test_report`;
  - `store.rs`: workflows.json persistence.
- `ui/src/components/dialogs/ScriptEditor.svelte` (check, Snippets, Pattern Tester, Quick Reference, Dry Run), `DryRunDialog.svelte`, `ui/src/lib/script-help.ts` (`SNIPPETS`, `QUICK_REFERENCE`).
- `crates/comboard-core/src/session.rs`: the runner loop (`Session::poll`, called every 40ms by the `session-poll` thread in `src-tauri/src/main.rs`; `src-tauri/src/state.rs` `poll_and_emit` forwards the events to the UI), board I/O and the Steps/workflow state. `ui/src/lib/state.svelte.ts` holds the UI side (Steps panel, `openScriptEditor`, `openGuide`).

## When changing the language, update together
engine + parser + `format_script_text` round-trip → `QUICK_REFERENCE` and `SNIPPETS` → `docs/scripting-guide.html` (every `.ex .run` needs `data-sent` JSON + `data-verdict`, and `pre.reply[data-cmd][data-n][data-at]`) → this file → tests. `cargo test -p comboard-core --test guide` (`crates/comboard-core/tests/guide.rs`) replays every guide example through the runner and parses the snippets, the quick reference and the blocks here.
