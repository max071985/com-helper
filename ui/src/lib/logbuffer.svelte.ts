/**
 * Incremental line buffer for one board log. Appending is O(chunk), so 100k+ line logs
 * stay cheap. Lines are stored with line endings normalised (CRLF / lone CR -> LF) but
 * ANSI escapes intact; they are stripped lazily for display.
 */
const ANSI_RE = /\x1b\[[0-?]*[ -/]*[@-~]|\x1b\][^\x07\x1b]*(?:\x07|\x1b\\)/g;

export function stripAnsi(s: string): string {
  return s.includes("\x1b") ? s.replace(ANSI_RE, "") : s;
}

export class LogBuffer {
  /** Complete lines. Not reactive on purpose; depend on `version`. */
  private lines: string[] = [];
  /** Text after the last line terminator (may end with a pending "\r"). */
  private tail = "";
  raw = "";
  version = $state(0);
  /** Bumped only when the whole log is replaced (load / clear / run start). */
  epoch = $state(0);
  count = $state(0);

  line(i: number): string {
    void this.version;
    if (i < this.lines.length) return this.lines[i];
    return this.tail.endsWith("\r") ? this.tail.slice(0, -1) : this.tail;
  }

  reset(text: string): void {
    this.lines = [];
    this.tail = "";
    this.raw = "";
    this.push(text);
    this.epoch++;
  }

  append(chunk: string): void {
    if (chunk) this.push(chunk);
  }

  private push(chunk: string): void {
    this.raw += chunk;
    let t = (this.tail + chunk).replace(/\r\n/g, "\n");
    const pendingCR = t.endsWith("\r");
    if (pendingCR) t = t.slice(0, -1);
    t = t.replace(/\r/g, "\n");
    if (pendingCR) t += "\r";
    const parts = t.split("\n");
    this.tail = parts.pop() ?? "";
    for (const p of parts) this.lines.push(p);
    this.count = this.lines.length + (this.tail ? 1 : 0);
    this.version++;
  }
}
