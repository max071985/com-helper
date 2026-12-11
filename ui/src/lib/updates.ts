import type { ReleaseAsset } from "./api";

/** Same rule as updater.rs select_preferred_asset: named .exe, any .exe, named .zip, any .zip. */
export function selectPreferredAsset(assets: ReleaseAsset[]): ReleaseAsset | null {
  const named = (n: string) => {
    const l = n.toLowerCase();
    return l.includes("comboarddiff") || l.includes("com-helper");
  };
  const ext = (n: string, e: string) => n.toLowerCase().endsWith(e);
  return (
    assets.find((a) => ext(a.name, ".exe") && named(a.name)) ??
    assets.find((a) => ext(a.name, ".exe")) ??
    assets.find((a) => ext(a.name, ".zip") && named(a.name)) ??
    assets.find((a) => ext(a.name, ".zip")) ??
    null
  );
}

export interface NoteBlock {
  kind: "h1" | "h2" | "h3" | "li" | "p" | "code" | "gap";
  text: string;
}

/** Markdown release notes -> readable plain-text blocks (rendered as text nodes, never HTML). */
export function markdownBlocks(md: string): NoteBlock[] {
  const out: NoteBlock[] = [];
  let inCode = false;
  const inline = (s: string) =>
    s
      .replace(/!\[([^\]]*)\]\(([^)]*)\)/g, "$1")
      .replace(/\[([^\]]+)\]\(([^)\s]+)[^)]*\)/g, (_m, t, u) => (t === u ? u : `${t} (${u})`))
      .replace(/<\/?[a-zA-Z][^>]*>/g, "")
      .replace(/(\*\*|__)(.+?)\1/g, "$2")
      .replace(/`([^`]+)`/g, "$1");
  for (const raw of md.replace(/\r\n?/g, "\n").split("\n")) {
    if (/^\s*```/.test(raw)) {
      inCode = !inCode;
      continue;
    }
    if (inCode) {
      out.push({ kind: "code", text: raw });
      continue;
    }
    const line = raw.trimEnd();
    if (!line.trim()) {
      if (out.length && out[out.length - 1].kind !== "gap") out.push({ kind: "gap", text: "" });
      continue;
    }
    let m: RegExpExecArray | null;
    if ((m = /^\s{0,3}(#{1,6})\s+(.*?)\s*#*$/.exec(line))) {
      out.push({ kind: m[1].length === 1 ? "h1" : m[1].length === 2 ? "h2" : "h3", text: inline(m[2]) });
    } else if ((m = /^(\s*)[-*+]\s+(.*)$/.exec(line))) {
      const depth = Math.min(3, Math.floor(m[1].replace(/\t/g, "  ").length / 2));
      out.push({ kind: "li", text: "  ".repeat(depth) + "• " + inline(m[2]) });
    } else if ((m = /^(\s*)(\d+)[.)]\s+(.*)$/.exec(line))) {
      out.push({ kind: "li", text: `${m[2]}. ${inline(m[3])}` });
    } else if (/^\s*(-{3,}|\*{3,}|_{3,})\s*$/.test(line)) {
      out.push({ kind: "gap", text: "" });
    } else {
      out.push({ kind: "p", text: inline(line.trim().replace(/^>\s?/, "")) });
    }
  }
  return out;
}
