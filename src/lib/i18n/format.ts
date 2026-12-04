// Formatting helpers in plain language (sizes, durations, dates). OWNER: workstream E2.
import { i18n, t, tn, formatNumber } from "./index.svelte";

export function formatBytes(bytes: number | null | undefined): string {
  if (bytes === null || bytes === undefined || !isFinite(bytes) || bytes < 0) return "—";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let v = bytes;
  let i = 0;
  while (v >= 1000 && i < units.length - 1) {
    v /= 1000;
    i++;
  }
  const digits = i >= 3 ? 1 : 0;
  return `${formatNumber(v, digits)} ${units[i]}`;
}

/** "about 10 minutes", "less than a minute", "about 2 hours" */
export function formatDuration(seconds: number | null | undefined): string {
  if (seconds === null || seconds === undefined || !isFinite(seconds) || seconds < 0) return "";
  if (seconds < 60) return t("time.lessThanMinute");
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return tn("time.minutes", minutes);
  const hours = Math.round((seconds / 3600) * 10) / 10;
  return tn("time.hours", hours);
}

/** Speed in MB/s */
export function formatSpeed(bytesPerSec: number): string {
  return `${formatNumber(bytesPerSec / 1_000_000, 1)} MB/s`;
}

// one Intl.DateTimeFormat per locale + variant (formatDate runs for every row of history lists)
const dateFormats = new Map<string, Intl.DateTimeFormat>();
export function formatDate(iso: string): string {
  const d = new Date(iso);
  if (isNaN(d.getTime())) return "";
  const now = new Date();
  const sameDay = d.toDateString() === now.toDateString();
  try {
    const variant = sameDay ? "time" : d.getFullYear() === now.getFullYear() ? "day" : "year";
    const key = `${i18n.locale}|${variant}`;
    let f = dateFormats.get(key);
    if (!f) {
      f = new Intl.DateTimeFormat(
        i18n.locale,
        variant === "time" ? { hour: "2-digit", minute: "2-digit" } : { day: "numeric", month: "short", year: variant === "year" ? "numeric" : undefined },
      );
      dateFormats.set(key, f);
    }
    return f.format(d);
  } catch {
    return d.toLocaleString();
  }
}

export type DateGroup = "pinned" | "today" | "yesterday" | "week" | "older";

export function dateGroup(iso: string): DateGroup {
  const d = new Date(iso);
  if (isNaN(d.getTime())) return "older";
  const start = new Date();
  start.setHours(0, 0, 0, 0);
  const dayMs = 86_400_000;
  if (d.getTime() >= start.getTime()) return "today";
  if (d.getTime() >= start.getTime() - dayMs) return "yesterday";
  if (d.getTime() >= start.getTime() - 7 * dayMs) return "week";
  return "older";
}

export function basename(path: string): string {
  const parts = path.split(/[\\/]/).filter(Boolean);
  return parts[parts.length - 1] ?? path;
}

export function dirname(path: string): string {
  const idx = Math.max(path.lastIndexOf("/"), path.lastIndexOf("\\"));
  return idx > 0 ? path.slice(0, idx) : "";
}

/** Shorten a folder path to its last segments: "…/Work/Reports/2024". */
export function shortenPath(path: string, keep = 3): string {
  const sep = path.includes("\\") && !path.includes("/") ? "\\" : "/";
  const parts = path.split(/[\\/]/).filter(Boolean);
  if (parts.length <= keep) return path;
  return "…" + sep + parts.slice(-keep).join(sep);
}

/** Escape text for safe insertion as HTML. */
export function escapeHtml(s: string): string {
  return s.replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]!);
}

/** Snippet with matches wrapped in «» → safe HTML with <mark>. */
export function snippetHtml(snippet: string): string {
  // drop Markdown markup (**bold**, # headings, `code`, table pipes) so snippets read like plain text
  const plain = snippet
    .replace(/\*\*|__|`/g, "")
    .replace(/(^|\s)#{1,6}\s/g, "$1")
    .replace(/\s*\|\s*(-{3,}\s*\|\s*)*/g, " · ")
    .replace(/\s+/g, " ");
  return escapeHtml(plain).replace(/«/g, "<mark>").replace(/»/g, "</mark>");
}

/** Folder of a file shown relative to the workspace folder it lives in: "Documents › Work › Reports". */
export function friendlyFolder(dir: string, roots: string[]): string {
  const norm = (p: string) => p.replace(/\\/g, "/").replace(/\/+$/, "");
  const d = norm(dir);
  const root = roots
    .map(norm)
    .filter((r) => d === r || d.startsWith(r + "/"))
    .sort((a, b) => b.length - a.length)[0];
  if (!root) return shortenPath(dir);
  const name = root.split("/").filter(Boolean).pop() ?? root;
  const rest = d.slice(root.length).split("/").filter(Boolean);
  return [name, ...rest].join(" › ");
}

/** Human label for a search/chat locator: "page 3", "sheet Q1", "slide 2". */
export function locatorLabel(loc: Record<string, unknown> | null | undefined): string {
  if (!loc) return "";
  if (loc.page !== undefined) return t("loc.page", { n: String(loc.page) });
  if (loc.sheet !== undefined) return t("loc.sheet", { name: String(loc.sheet) });
  if (loc.slide !== undefined) return t("loc.slide", { n: String(loc.slide) });
  if (loc.line !== undefined) return t("loc.line", { n: String(loc.line) });
  // {"image": "word/media/image1.png"} = a picture inside the document; {"image": true} = the image file itself
  if (typeof loc.image === "string") return t("loc.picture");
  return "";
}

/** Two-to-four letter badge for a file extension. */
export function extBadge(ext: string): { label: string; tone: string } {
  const e = ext.toLowerCase();
  if (["doc", "docx", "odt", "rtf"].includes(e)) return { label: "DOC", tone: "doc" };
  if (["xls", "xlsx", "xlsm", "ods", "csv", "tsv"].includes(e)) return { label: e === "csv" || e === "tsv" ? "CSV" : "XLS", tone: "sheet" };
  if (e === "pdf") return { label: "PDF", tone: "pdf" };
  if (["ppt", "pptx", "odp"].includes(e)) return { label: "PPT", tone: "slides" };
  if (["png", "jpg", "jpeg", "gif", "webp", "bmp", "svg"].includes(e)) return { label: "IMG", tone: "img" };
  if (e === "md") return { label: "MD", tone: "text" };
  return { label: (e || "txt").slice(0, 4).toUpperCase(), tone: "text" };
}
