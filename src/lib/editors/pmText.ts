// Text mapping for ProseMirror docs: each textblock becomes a paragraph; paragraphs joined by a blank line.
import type { Node as PMNode } from "@tiptap/pm/model";

export interface TextBlock {
  text: string;
  /** doc position of each character in `text` */
  pos: number[];
  /** position right after the last inline content */
  end: number;
  start: number;
}

export function textBlocks(doc: PMNode): TextBlock[] {
  const out: TextBlock[] = [];
  doc.descendants((node, pos) => {
    if (!node.isTextblock) return true;
    let text = "";
    const map: number[] = [];
    const start = pos + 1;
    node.forEach((child, offset) => {
      const p = start + offset;
      if (child.isText) {
        const t = child.text ?? "";
        for (let i = 0; i < t.length; i++) map.push(p + i);
        text += t;
      } else if (child.type.name === "hardBreak") {
        map.push(p);
        text += "\n";
      }
    });
    out.push({ text, pos: map, start, end: start + node.content.size });
    return false;
  });
  return out;
}

export function docText(doc: PMNode): string {
  return textBlocks(doc)
    .map((b) => b.text)
    .join("\n\n");
}

/** Locate `needle` (which may span paragraphs separated by "\n\n") → doc range. */
export function findRange(doc: PMNode, needle: string): { from: number; to: number } | null {
  if (!needle) return null;
  const blocks = textBlocks(doc);
  const posAt = (b: TextBlock, i: number) => (i < b.pos.length ? b.pos[i] : b.end);
  const endAt = (b: TextBlock, i: number) => (i > 0 ? b.pos[i - 1] + 1 : b.start); // position after char i-1
  // single block
  for (const b of blocks) {
    const i = b.text.indexOf(needle);
    if (i >= 0) return { from: posAt(b, i), to: endAt(b, i + needle.length) };
  }
  const parts = needle.split("\n\n");
  if (parts.length < 2) return null;
  for (let k = 0; k + parts.length <= blocks.length; k++) {
    const first = blocks[k];
    if (!first.text.endsWith(parts[0])) continue;
    let ok = true;
    for (let j = 1; j < parts.length - 1; j++) {
      if (blocks[k + j].text !== parts[j]) {
        ok = false;
        break;
      }
    }
    if (!ok) continue;
    const last = blocks[k + parts.length - 1];
    const lp = parts[parts.length - 1];
    if (!last.text.startsWith(lp)) continue;
    const si = first.text.length - parts[0].length;
    return { from: posAt(first, si), to: endAt(last, lp.length) };
  }
  return null;
}
