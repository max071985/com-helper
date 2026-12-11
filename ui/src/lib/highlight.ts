/** Tiny syntax highlighter for the board script language (output is HTML-escaped). */

const esc = (s: string) =>
  s.replace(/&/g, "&amp;").replace(/</g, "&lt;").replace(/>/g, "&gt;").replace(/"/g, "&quot;");

const DIRECTIVE = /^(\s*)(@[A-Za-z_]+)/;
const TOKEN =
  /("(?:\\"|[^"])*"|'(?:\\'|[^'])*')|\b(contains|regex|value|not|and|or|timeout|empty)\b|(\b\d+(?:\.\d+)?(?:ms|s|m)?\b)/g;

/** Highlight one script line to HTML. Only directive lines get strings/keywords/numbers (like Python). */
export function highlightLine(line: string): string {
  if (line.trimStart().startsWith("#")) return `<span class="t-com">${esc(line)}</span>`;
  const m = DIRECTIVE.exec(line);
  if (!m) return esc(line);
  let out = esc(m[1]) + `<span class="t-dir">${esc(m[2])}</span>`;
  const rest = line.slice(m[0].length);
  // @log / @fail carry free text: leave it plain.
  if (/^@(log|fail)$/.test(m[2])) return out + esc(rest);
  let last = 0;
  TOKEN.lastIndex = 0;
  let t: RegExpExecArray | null;
  while ((t = TOKEN.exec(rest))) {
    out += esc(rest.slice(last, t.index));
    const cls = t[1] ? "t-str" : t[2] ? "t-kw" : "t-num";
    out += `<span class="${cls}">${esc(t[0])}</span>`;
    last = t.index + t[0].length;
  }
  return out + esc(rest.slice(last));
}

/** HTML for the whole script: one <div class="l"> per line, the error line gets class "err". */
export function highlightScript(text: string, errorLine: number | null): string {
  return text
    .split("\n")
    .map((l, i) => `<div class="l${errorLine === i + 1 ? " err" : ""}">${highlightLine(l) || " "}</div>`)
    .join("");
}
