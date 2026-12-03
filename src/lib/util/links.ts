// Link handling for sanitized HTML (chat answers, Markdown preview). The webview itself must never navigate:
//  - file paths / file:// URLs → open in an editor tab
//  - http(s) → open in the system browser, only after the user confirms
//  - anything else (mailto:, javascript:, data:, custom schemes, …) → blocked
import { workspace } from "$lib/stores/workspace.svelte";
import { ui } from "$lib/stores/ui.svelte";
import { t } from "$lib/i18n";

/** Absolute file path (macOS/Linux or Windows) or file:// URL? */
export function looksLikePath(s: string): boolean {
  const v = s.trim();
  if (/^file:\/\//i.test(v)) return true;
  if (/^[A-Za-z]:[\\/]/.test(v)) return true;
  if (/^\\\\[^\\]+\\/.test(v)) return true; // UNC
  if (/^\/(Users|home|Volumes|mnt|tmp|private|var|opt)\//.test(v)) return true;
  return false;
}

export function toPath(href: string): string {
  let p = href.trim();
  if (/^file:\/\//i.test(p)) {
    p = p.replace(/^file:\/\/(localhost)?/i, "");
    if (/^\/[A-Za-z]:\//.test(p)) p = p.slice(1);
  }
  try {
    p = decodeURIComponent(p);
  } catch {
    /* keep raw */
  }
  return p;
}

function hasScheme(href: string): boolean {
  return /^[a-z][a-z0-9+.-]*:/i.test(href) && !/^[A-Za-z]:[\\/]/.test(href);
}

function resolveRelative(baseDir: string, rel: string): string {
  const sep = baseDir.includes("\\") && !baseDir.includes("/") ? "\\" : "/";
  const parts = baseDir.split(/[\\/]/);
  for (const seg of rel.split(/[\\/]/)) {
    if (!seg || seg === ".") continue;
    if (seg === "..") parts.length > 1 && parts.pop();
    else parts.push(seg);
  }
  return parts.join(sep);
}

async function openPath(path: string) {
  try {
    await workspace.openFile(path, null, false);
  } catch {
    ui.toast(t("chat.cantOpenFile", { name: path }), "error");
  }
}

async function openWeb(url: string) {
  const ok = await ui.confirm(t("link.open.title"), t("link.open.text", { url: url.length > 300 ? url.slice(0, 300) + "…" : url }), t("link.open.ok"));
  if (!ok) return;
  try {
    const { openUrl } = await import("@tauri-apps/plugin-opener");
    await openUrl(url);
  } catch (e) {
    ui.error(t("link.open.err"), e);
  }
}

/** Open a link from rendered content. baseDir resolves relative paths (Markdown preview). */
export async function openLink(rawHref: string, baseDir?: string | null): Promise<void> {
  const href = rawHref.trim();
  if (!href || href.startsWith("#")) return;
  if (/^https?:\/\//i.test(href)) return openWeb(href);
  if (looksLikePath(href)) return openPath(toPath(href));
  if (!hasScheme(href) && baseDir) {
    const rel = toPath(href.split(/[?#]/)[0]);
    if (rel) return openPath(rel.startsWith("/") ? rel : resolveRelative(baseDir, rel));
  }
  ui.toast(t("link.blocked"), "error");
}

/** Click handler for containers with sanitized HTML. Returns true if it handled a link. */
export function handleLinkClick(e: MouseEvent, baseDir?: string | null): boolean {
  const a = (e.target as Element | null)?.closest?.("a");
  if (!a) return false;
  e.preventDefault();
  void openLink(a.getAttribute("href") ?? "", baseDir);
  return true;
}

/** Install once: the webview never follows an <a> by itself (clicks, middle-clicks, drops). */
export function installNavigationGuard(): () => void {
  const guard = (e: Event) => {
    const a = (e.target as Element | null)?.closest?.("a[href], area[href]");
    if (a) e.preventDefault();
  };
  const guardForm = (e: Event) => e.preventDefault();
  document.addEventListener("click", guard, true);
  document.addEventListener("auxclick", guard, true);
  document.addEventListener("submit", guardForm, true);
  return () => {
    document.removeEventListener("click", guard, true);
    document.removeEventListener("auxclick", guard, true);
    document.removeEventListener("submit", guardForm, true);
  };
}
