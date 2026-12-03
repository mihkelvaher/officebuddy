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

/** Number of (possibly overlapping) occurrences of `needle` in `hay`. */
export function countOccurrences(hay: string, needle: string): number {
  if (!needle) return 0;
  let n = 0;
  for (let i = hay.indexOf(needle); i >= 0; i = hay.indexOf(needle, i + 1)) n++;
  return n;
}

/** Where `needle` matched: block index + char index for the start of every "\n\n"-separated part. */
export interface TextMatch {
  blocks: TextBlock[];
  /** parts of the needle (split on "\n\n"), each with its block and char offset in that block */
  parts: { block: number; at: number; text: string; offset: number }[];
}

function findMatches(doc: PMNode, needle: string, limit: number): TextMatch[] {
  const out: TextMatch[] = [];
  if (!needle) return out;
  const blocks = textBlocks(doc);
  // within one block
  for (let bi = 0; bi < blocks.length && out.length < limit; bi++) {
    const text = blocks[bi].text;
    for (let i = text.indexOf(needle); i >= 0 && out.length < limit; i = text.indexOf(needle, i + 1))
      out.push({ blocks, parts: [{ block: bi, at: i, text: needle, offset: 0 }] });
  }
  const parts = needle.split("\n\n");
  if (parts.length < 2) return out;
  for (let k = 0; k + parts.length <= blocks.length && out.length < limit; k++) {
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
    const lp = parts[parts.length - 1];
    if (!blocks[k + parts.length - 1].text.startsWith(lp)) continue;
    let offset = 0;
    out.push({
      blocks,
      parts: parts.map((text, j) => {
        const r = { block: k + j, at: j === 0 ? first.text.length - parts[0].length : 0, text, offset };
        offset += text.length + 2;
        return r;
      }),
    });
  }
  return out;
}

const posAt = (b: TextBlock, i: number) => (i < b.pos.length ? b.pos[i] : b.end);
const endAt = (b: TextBlock, i: number) => (i > 0 ? b.pos[i - 1] + 1 : b.start); // position after char i-1

function matchRange(m: TextMatch): { from: number; to: number } {
  const f = m.parts[0];
  const l = m.parts[m.parts.length - 1];
  return { from: posAt(m.blocks[f.block], f.at), to: endAt(m.blocks[l.block], l.at + l.text.length) };
}

/**
 * Locate `needle` (which may span paragraphs separated by "\n\n") → doc range.
 * unique (default): null unless there is exactly one match, so an edit never lands on the wrong copy.
 */
export function findRange(doc: PMNode, needle: string, unique = true): { from: number; to: number } | null {
  const ms = findMatches(doc, needle, unique ? 2 : 1);
  if (unique ? ms.length !== 1 : !ms.length) return null;
  return matchRange(ms[0]);
}

/** The unique match of `needle`, or null (none or ambiguous). */
export function findUnique(doc: PMNode, needle: string): TextMatch | null {
  const ms = findMatches(doc, needle, 2);
  return ms.length === 1 ? ms[0] : null;
}

/**
 * Doc range for needle offsets [a, e) of a match — only when it lies inside one textblock
 * (null when it crosses a paragraph / table-cell boundary).
 */
export function subRange(m: TextMatch, a: number, e: number): { from: number; to: number } | null {
  for (const p of m.parts) {
    if (a < p.offset || e > p.offset + p.text.length) continue;
    const b = m.blocks[p.block];
    const s = p.at + (a - p.offset);
    const en = p.at + (e - p.offset);
    if (s === en) {
      const pos = s > 0 ? endAt(b, s) : b.start;
      return { from: pos, to: pos };
    }
    return { from: posAt(b, s), to: endAt(b, en) };
  }
  return null;
}
