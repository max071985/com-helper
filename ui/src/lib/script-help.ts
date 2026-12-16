// Ported verbatim from script_helper.py (SNIPPETS, QUICK_REFERENCE).
export interface Snippet { title: string; description: string; body: string }

export const SNIPPETS: Snippet[] = [
  {
    title: "Wait for the prompt",
    description: "Finish the command as soon as the board prints its prompt, instead of guessing a wait time. Change \"> \" to your board's prompt.",
    body: "version\n@until \"> \"\n",
  },
  {
    title: "Same wait for every command",
    description: "Set the wait rule once at the top; every command below uses it unless it says otherwise.",
    body: "@default until \"> \"\n@default timeout 5000\n\nversion\nstatus\n",
  },
  {
    title: "Long-running command",
    description: "A heavy pipeline that may take minutes. Waits for DONE (or ERROR), gives up after 10 min, and stops the run if it never finishes.",
    body: "run_pipeline\n@until \"DONE\" or \"ERROR\"\n@timeout 10m\n@on_timeout stop\n@expect not \"ERROR\"\n",
  },
  {
    title: "Wait until output stops",
    description: "For commands that print an unknown amount of text with no clear end marker: finish once the board has been quiet for 500 ms.",
    body: "dump_registers\n@idle 500\n@timeout 60000\n",
  },
  {
    title: "If / else on output",
    description: "Run different commands depending on what the previous command printed.",
    body: "status\n@until \"> \"\n@if contains \"ERROR\"\n  @log Board reported an error, resetting\n  reset\n  @until \"> \"\n@else\n  @log Board OK\n@end\n",
  },
  {
    title: "If / elif / else (versions)",
    description: "Pick a branch by firmware version. The first matching branch runs; the others are skipped.",
    body: "version\n@until \"> \"\n@if contains \"v2.\"\n  selftest --full\n  @until \"> \"\n@elif contains \"v1.\"\n  selftest\n  @until \"> \"\n@else\n  @fail Unknown firmware version\n@end\n",
  },
  {
    title: "Retry a flaky command",
    description: "Try up to 3 times; leave the loop as soon as it says OK, and fail if it never does.",
    body: "@repeat 3\n  link_check\n  @until \"> \"\n  @nocompare\n  @if contains \"OK\"\n    @break\n  @end\n  @sleep 1000\n@end\n@if not contains \"OK\"\n  @fail Link never came up\n@end\n",
  },
  {
    title: "Poll until ready",
    description: "Ask for status every second (up to 30 times) until the board says READY.",
    body: "@repeat 30\n  status\n  @until \"> \"\n  @nocompare\n  @if contains \"READY\"\n    @break\n  @end\n  @sleep 1000\n@end\n@if not contains \"READY\"\n  @fail Board never became ready\n@end\n",
  },
  {
    title: "Reboot and wait for boot",
    description: "Reboot, then wait (up to 60 s) for the login prompt before continuing.",
    body: "reboot\n@until \"login:\"\n@timeout 60s\n@on_timeout stop\n@nocompare\n",
  },
  {
    title: "Check a number range",
    description: "Read a value and check it is within limits, instead of requiring an exact text match.",
    body: "read_voltage\n@until \"> \"\n@nocompare\n@expect value \"V=([0-9.]+)\" >= 3.2\n@expect value \"V=([0-9.]+)\" <= 3.4\n",
  },
  {
    title: "Handle a timeout yourself",
    description: "Don't fail on timeout; instead react to it (here: interrupt with Ctrl+C and log it).",
    body: "long_task\n@until \"finished\"\n@timeout 30000\n@on_timeout continue\n@if timeout\n  @ctrl c\n  @log long_task hung, interrupted it\n@end\n",
  },
  {
    title: "Interrupt with Ctrl+C",
    description: "Send Ctrl+C (no Enter) to stop a running process, then wait for the prompt to come back.",
    body: "@ctrl c\n@until \"> \"\n@timeout 3000\n",
  },
  {
    title: "Output that changes every run",
    description: "Uptime, timestamps, serial numbers... don't diff against Known-Good; just check what matters.",
    body: "uptime\n@until \"> \"\n@nocompare\n@expect regex \"up [0-9]+\"\n",
  },
];

export const QUICK_REFERENCE = "QUICK REFERENCE  (full illustrated guide: click \"? Scripting Guide\")\n\nA LINE IS...\n  some command          sent to the board, followed by Enter\n  # text                comment (shown as the next step's note)\n  @directive ...        an instruction for the script runner\n\nHOW LONG TO WAIT  (write right below the command)\n  @wait 1000            fixed wait: 1000 ms (default 500)\n  @until \"> \"           wait until the output contains \"> \"\n  @until \"OK\" or \"ERR\"  wait until either text appears\n  @idle 500             wait until the board is quiet for 500 ms\n  @timeout 60000        give up on @until/@idle after 60 s\n                        (default 10 s; also 30s, 2m)\n  @on_timeout fail      timed out = step fails (default)\n  @on_timeout continue  not a failure; check it with @if timeout\n  @on_timeout stop      fail and stop the whole run\n\nCHECKS  (write right below the command)\n  @expect \"OK\"          step fails unless the output has \"OK\"\n  @expect not \"ERROR\"   step fails if the output has \"ERROR\"\n  @nocompare            don't diff this output against Known-Good\n\nDECISIONS  (look at the most recent command's output)\n  @if <condition>\n  @elif <condition>     (optional, any number)\n  @else                 (optional)\n  @end\n\nLOOPS\n  @repeat 10 ... @end   run the lines in between up to 10 times\n  @break                leave the loop now\n\nOTHER\n  @sleep 2000           pause, send nothing\n  @log text             note in the run trace (and the Workflow bar)\n  @fail text            mark the run FAILED and stop\n  @stop                 end the run early (not a failure)\n  @send \"text\"          send text literally (e.g. starting with @ or #)\n                        (escapes: \\\" \\' \\u{1b} for a character by hex code)\n  @ctrl c               send Ctrl+C (no Enter)\n  @default until \"> \"   default for all following commands\n                        (wait, until, idle, timeout, on_timeout, compare)\n\nCONDITIONS\n  \"text\"                output contains text (case-sensitive)\n  contains \"text\"       same thing, spelled out\n  regex \"v[0-9]+\\.[0-9]+\"   regular expression ((?i) = ignore case)\n  value \"T=([0-9.]+)\" > 50   number captured by the pattern vs a number\n                        (operators: < <= > >= == !=)\n  timeout               the last command timed out\n  empty                 the last command printed nothing\n  not <condition>       negate\n  A and B / A or B      combine (don't mix and/or in one line)\n";

export const EDITOR_INTRO =
  "One board command per line. Lines starting with @ tell the runner how long to wait, what to " +
  "check, and what to do next. Indentation is optional. New here? Open Snippets, or the Scripting Guide.";
