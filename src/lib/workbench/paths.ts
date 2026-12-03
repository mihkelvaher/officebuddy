// Small cross-platform path helpers (paths come from the backend as absolute OS paths).
import { t } from "$lib/i18n";

export function sepOf(p: string): string {
  return p.includes("\\") && !p.includes("/") ? "\\" : "/";
}

export function basename(p: string): string {
  const t = p.replace(/[\\/]+$/, "");
  const i = Math.max(t.lastIndexOf("/"), t.lastIndexOf("\\"));
  return i >= 0 ? t.slice(i + 1) || t : t;
}

export function dirname(p: string): string {
  const t = p.replace(/[\\/]+$/, "");
  const i = Math.max(t.lastIndexOf("/"), t.lastIndexOf("\\"));
  if (i < 0) return "";
  if (i === 0) return t[0];
  // "C:\" style roots
  if (i === 2 && t[1] === ":") return t.slice(0, 3);
  return t.slice(0, i);
}

export function join(dir: string, name: string): string {
  const s = sepOf(dir);
  return dir.endsWith("/") || dir.endsWith("\\") ? dir + name : dir + s + name;
}

export function extOf(p: string): string {
  const b = basename(p);
  const i = b.lastIndexOf(".");
  return i > 0 ? b.slice(i + 1).toLowerCase() : "";
}

/** name without extension (for rename preselection) */
export function stemLength(name: string): number {
  const i = name.lastIndexOf(".");
  return i > 0 ? i : name.length;
}

function norm(p: string): string {
  return p.replace(/\\/g, "/").replace(/\/+$/, "");
}

/** true if `child` equals `parent` or is inside it */
export function isWithin(child: string, parent: string): boolean {
  const c = norm(child);
  const p = norm(parent);
  if (c === p) return true;
  const ci = isWindows() ? c.toLowerCase() : c;
  const pi = isWindows() ? p.toLowerCase() : p;
  return ci.startsWith(pi + "/") || ci === pi;
}

export function relativeTo(child: string, parent: string): string {
  const c = norm(child);
  const p = norm(parent);
  if (c.length <= p.length) return "";
  const rel = c.slice(p.length + 1);
  return sepOf(child) === "\\" ? rel.replace(/\//g, "\\") : rel;
}

/** Replace prefix `from` with `to` in `p` (used when a folder is renamed/moved). */
export function rebase(p: string, from: string, to: string): string {
  if (!isWithin(p, from)) return p;
  return to + p.slice(from.replace(/[\\/]+$/, "").length);
}

export function isMac(): boolean {
  return typeof navigator !== "undefined" && /Mac|iPhone|iPad/.test(navigator.platform || navigator.userAgent);
}
export function isWindows(): boolean {
  return typeof navigator !== "undefined" && /Win/.test(navigator.platform || navigator.userAgent);
}
/** Cmd on macOS, Ctrl elsewhere */
export function modKey(e: KeyboardEvent | MouseEvent): boolean {
  return isMac() ? e.metaKey : e.ctrlKey;
}
export const revealLabel = () => (isMac() ? t("wb.reveal.mac") : isWindows() ? t("wb.reveal.win") : t("wb.reveal.other"));
export const trashLabel = () => (isWindows() ? t("wb.trash.win") : t("wb.trash.mac"));
export const modLabel = (key: string) => (isMac() ? "⌘" + key : "Ctrl+" + key);

const collator = new Intl.Collator(undefined, { numeric: true, sensitivity: "base" });
export const naturalCompare = (a: string, b: string) => collator.compare(a, b);

export function formatBytes(n: number): string {
  if (n < 1024) return `${n} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(0)} KB`;
  if (n < 1024 ** 3) return `${(n / 1024 / 1024).toFixed(1)} MB`;
  return `${(n / 1024 ** 3).toFixed(1)} GB`;
}
