import type { OpenDoc } from "$lib/api";
import { extOf } from "$lib/workbench/paths";

export type DocKind = OpenDoc["kind"];

const TEXT = new Set([
  "txt", "text", "log", "ini", "cfg", "conf", "yml", "yaml", "json", "jsonc", "xml", "html", "htm", "css", "js", "ts",
  "toml", "env", "sql", "sh", "bat", "ps1", "py", "srt", "vtt", "properties",
]);
const MARKDOWN = new Set(["md", "markdown", "mdown"]);
const SHEET = new Set(["csv", "tsv", "xlsx", "xlsm", "xls", "ods"]);
const SLIDES = new Set(["pptx", "odp"]);
const IMAGE = new Set(["png", "jpg", "jpeg", "gif", "webp", "svg", "bmp", "ico", "avif"]);

export function kindOf(path: string): DocKind {
  const ext = extOf(path);
  if (MARKDOWN.has(ext)) return "markdown";
  if (TEXT.has(ext)) return "text";
  if (SHEET.has(ext)) return "spreadsheet";
  if (ext === "docx") return "docx";
  if (ext === "pdf") return "pdf";
  if (SLIDES.has(ext)) return "slides";
  if (IMAGE.has(ext)) return "image";
  return "other";
}

/** Whether the editor for this path can modify and save it. */
export function isEditable(path: string): boolean {
  const k = kindOf(path);
  const ext = extOf(path);
  if (k === "text" || k === "markdown" || k === "docx") return true;
  if (k === "spreadsheet") return ["csv", "tsv", "xlsx", "xlsm"].includes(ext);
  return false;
}

export type IconName =
  | "file" | "folder" | "folder-open" | "folder-indexed" | "docx" | "xlsx" | "pdf" | "pptx" | "image" | "text"
  | "markdown" | "csv";

export function fileIcon(path: string): IconName {
  const ext = extOf(path);
  switch (kindOf(path)) {
    case "docx":
      return "docx";
    case "spreadsheet":
      return ext === "csv" || ext === "tsv" ? "csv" : "xlsx";
    case "pdf":
      return "pdf";
    case "slides":
      return "pptx";
    case "image":
      return "image";
    case "markdown":
      return "markdown";
    case "text":
      return "text";
    default:
      if (ext === "doc" || ext === "odt" || ext === "rtf") return "docx";
      if (ext === "ppt") return "pptx";
      return "file";
  }
}

export function iconColor(icon: IconName): string {
  switch (icon) {
    case "docx":
      return "#2b6cd4";
    case "xlsx":
    case "csv":
      return "#1f8a4c";
    case "pdf":
      return "#d1372e";
    case "pptx":
      return "#d0661f";
    case "image":
      return "#8a5cd6";
    case "markdown":
      return "#4a7aa8";
    default:
      return "var(--fg-2)";
  }
}
