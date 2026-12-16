import type { ReleaseAsset } from "./api";

/** Same as updater.rs DEFAULT_REPO_SLUG: the official release repository. */
export const DEFAULT_REPO_SLUG = "max071985/com-helper";

/** GitHub slugs are case-insensitive. */
export function isDefaultSlug(slug: string): boolean {
  return slug.trim().toLowerCase() === DEFAULT_REPO_SLUG.toLowerCase();
}

type PreToken = number | string;
const VERSION_RE = /^(?:[a-zA-Z_-]*?)(\d+(?:\.\d+)*)(?:-([0-9A-Za-z.-]+))?(?:\+[0-9A-Za-z.-]+)?$/;

function parseVersion(raw: string): { core: number[]; pre: PreToken[] } | null {
  const m = VERSION_RE.exec(raw.trim());
  if (!m) return null;
  const core = m[1].split(".").map(Number);
  const pre: PreToken[] = [];
  for (const t of m[2] ? m[2].split(".") : []) {
    if (!t) return null;
    pre.push(/^\d+$/.test(t) ? Number(t) : t.toLowerCase());
  }
  return { core, pre };
}

/** Same rule as updater.rs compare_versions: -1 / 0 / 1, null when either is unparseable. */
export function compareVersions(a: string, b: string): number | null {
  const p = parseVersion(a), q = parseVersion(b);
  if (!p || !q) return null;
  const n = Math.max(p.core.length, q.core.length);
  for (let i = 0; i < n; i++) {
    const x = p.core[i] ?? 0, y = q.core[i] ?? 0;
    if (x !== y) return x < y ? -1 : 1;
  }
  if (!p.pre.length || !q.pre.length) return p.pre.length === q.pre.length ? 0 : p.pre.length ? -1 : 1;
  for (let i = 0; i < Math.min(p.pre.length, q.pre.length); i++) {
    const x = p.pre[i], y = q.pre[i];
    if (x === y) continue;
    // Numeric tokens sort before text tokens (PreToken::Num < PreToken::Text).
    if (typeof x !== typeof y) return typeof x === "number" ? -1 : 1;
    return x < y ? -1 : 1;
  }
  return p.pre.length === q.pre.length ? 0 : p.pre.length < q.pre.length ? -1 : 1;
}

/** True when installing `release` would replace `current` with an older version. */
export function isDowngrade(release: string, current: string): boolean {
  return (compareVersions(release, current) ?? 0) < 0;
}

/** The app's own binary: the only .exe Install & Restart accepts (install_release checks the exact name too). */
export const APP_EXE_NAME = "COMBoardDiff.exe";
const exactName = (a: ReleaseAsset, name: string) => a.name.toLowerCase() === name.toLowerCase();

/**
 * The asset Install & Restart uses: exactly COMBoardDiff.exe, else COMBoardDiff.zip (the backend installs
 * only the COMBoardDiff.exe inside it). Never another .exe; null when the release has neither.
 */
export function selectInstallAsset(assets: ReleaseAsset[]): ReleaseAsset | null {
  return assets.find((a) => exactName(a, APP_EXE_NAME)) ?? assets.find((a) => exactName(a, "COMBoardDiff.zip")) ?? null;
}

/** The asset Download… saves: the install asset first, else the best other binary (named .exe, any .exe, named .zip, any .zip). */
export function selectPreferredAsset(assets: ReleaseAsset[]): ReleaseAsset | null {
  const named = (n: string) => {
    const l = n.toLowerCase();
    return l.includes("comboarddiff") || l.includes("com-helper");
  };
  const ext = (n: string, e: string) => n.toLowerCase().endsWith(e);
  return (
    selectInstallAsset(assets) ??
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
