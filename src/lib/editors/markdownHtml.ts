// Markdown the assistant writes → HTML for the Word engine's rich paste (headings, bold,
// italics, lists, tables, links). The engine reads the HTML in an inert document and keeps only
// what maps to Word formatting, so nothing here runs as a page.
import { marked } from "marked";

export function markdownToHtml(markdown: string): string {
  // Small models often wrap the whole text in a code fence; take it out.
  const md = markdown.trim().replace(/^```(?:markdown|md)?\s*\n([\s\S]*?)\n```$/i, "$1");
  const html = marked.parse(md, { async: false, gfm: true, breaks: false }) as string;
  // Tables get Word's plain grid (HTML tables have no borders by default).
  const cell = 'style="border:1px solid #000;padding:2px 6px;vertical-align:top"';
  return html
    .replace(/<table>/g, '<table style="border-collapse:collapse;border:1px solid #000">')
    .replace(/<(td|th)(\s[^>]*)?>/g, (_m, tag: string, attrs = "") => `<${tag}${attrs} ${cell}>`);
}
