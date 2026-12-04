// Plain-text view of a Word document for the assistant, and the mapping back from that text to
// the editor's paragraphs (used to apply AI edit proposals).
//
// The text is every paragraph's accepted text (tracked changes accepted), joined by a blank line.
// Objects (pictures, note references, …) read as U+FFFC in the engine; they are left out here,
// so `map` keeps, for each character we show, its offset in the engine's accepted text.
// Kept free of runtime imports so `node --test` can load it directly.

export const OBJECT_CHAR = "\uFFFC";

export interface ParagraphSource {
  readonly blockId: string;
  readonly acceptedText: string;
}

export interface Para {
  id: string;
  /** text as the assistant sees it */
  text: string;
  /** accepted-text offset of each character of `text` */
  map: number[];
  /** length of the engine's accepted text */
  accLen: number;
  /** the engine's accepted text */
  acc: string;
}

export function toParas(src: readonly ParagraphSource[]): Para[] {
  return src.map((p) => {
    const acc = p.acceptedText;
    let text = "";
    const map: number[] = [];
    for (let i = 0; i < acc.length; i++) {
      if (acc[i] === OBJECT_CHAR) continue;
      text += acc[i];
      map.push(i);
    }
    return { id: p.blockId, text, map, accLen: acc.length, acc };
  });
}

export function docText(paras: readonly Para[]): string {
  return paras.map((p) => p.text).join("\n\n");
}

export function wordCount(text: string): number {
  return text.split(/\s+/).filter(Boolean).length;
}

/** Number of (possibly overlapping) occurrences of `needle` in `hay`. */
export function countOccurrences(hay: string, needle: string): number {
  if (!needle) return 0;
  let n = 0;
  for (let i = hay.indexOf(needle); i >= 0; i = hay.indexOf(needle, i + 1)) n++;
  return n;
}

/** Where a needle matched: one part per "\n\n"-separated piece, with its paragraph and offsets. */
export interface TextMatch {
  parts: { para: number; at: number; text: string; offset: number }[];
}

function findMatches(paras: readonly Para[], needle: string, limit: number): TextMatch[] {
  const out: TextMatch[] = [];
  if (!needle) return out;
  for (let pi = 0; pi < paras.length && out.length < limit; pi++) {
    const text = paras[pi].text;
    for (let i = text.indexOf(needle); i >= 0 && out.length < limit; i = text.indexOf(needle, i + 1))
      out.push({ parts: [{ para: pi, at: i, text: needle, offset: 0 }] });
  }
  const pieces = needle.split("\n\n");
  if (pieces.length < 2) return out;
  for (let k = 0; k + pieces.length <= paras.length && out.length < limit; k++) {
    if (!paras[k].text.endsWith(pieces[0])) continue;
    let ok = true;
    for (let j = 1; j < pieces.length - 1; j++) {
      if (paras[k + j].text !== pieces[j]) {
        ok = false;
        break;
      }
    }
    if (!ok || !paras[k + pieces.length - 1].text.startsWith(pieces[pieces.length - 1])) continue;
    let offset = 0;
    out.push({
      parts: pieces.map((text, j) => {
        const part = { para: k + j, at: j === 0 ? paras[k].text.length - pieces[0].length : 0, text, offset };
        offset += text.length + 2;
        return part;
      }),
    });
  }
  return out;
}

/** The only match of `needle`, or null when it is missing or appears more than once. */
export function findUnique(paras: readonly Para[], needle: string): TextMatch | null {
  const ms = findMatches(paras, needle, 2);
  return ms.length === 1 ? ms[0] : null;
}

/** The first match of `needle`, or null. */
export function findFirst(paras: readonly Para[], needle: string): TextMatch | null {
  return findMatches(paras, needle, 1)[0] ?? null;
}

/** Common prefix/suffix trim on Unicode scalar boundaries: old[start, oldEnd) became next[start, newEnd). */
export function difference(old: string, next: string) {
  let start = 0, oldEnd = old.length, newEnd = next.length;
  while (start < oldEnd && start < newEnd && old.codePointAt(start) === next.codePointAt(start))
    start += old.codePointAt(start)! > 0xffff ? 2 : 1;
  while (oldEnd > start && newEnd > start) {
    const width = old.charCodeAt(oldEnd - 1) >= 0xdc00 && old.charCodeAt(oldEnd - 1) <= 0xdfff ? 2 : 1;
    if (newEnd - width < start || old.slice(oldEnd - width, oldEnd) !== next.slice(newEnd - width, newEnd)) break;
    oldEnd -= width;
    newEnd -= width;
  }
  return { start, oldEnd, newEnd };
}

/** A point in the document: paragraph id + offset in its accepted text. */
export interface AccPoint {
  blockId: string;
  offset: number;
}

/** Accepted-text offset where shown character `i` starts (i may equal the text length). */
function accStart(p: Para, i: number): number {
  return i < p.map.length ? p.map[i] : p.accLen;
}
/** Accepted-text offset right after shown character `i - 1` (0 at the paragraph start). */
function accEnd(p: Para, i: number): number {
  return i > 0 ? p.map[i - 1] + 1 : 0;
}

/**
 * Document points for needle offsets [a, e) of a match. A start offset at the end of a part is
 * the end of that paragraph; an end offset at the start of a part is the start of that paragraph.
 * An empty range (a === e) is an insertion point right after the character before it.
 */
export function matchPoints(paras: readonly Para[], m: TextMatch, a: number, e: number): { from: AccPoint; to: AccPoint } | null {
  const locate = (n: number, end: boolean): AccPoint | null => {
    for (const part of m.parts) {
      const lo = part.offset, hi = part.offset + part.text.length;
      if (n < lo || n > hi) continue;
      const p = paras[part.para];
      const i = part.at + (n - lo);
      return { blockId: p.id, offset: end ? accEnd(p, i) : accStart(p, i) };
    }
    // between the two newlines of a "\n\n": start → start of the next paragraph, end → end of the previous one
    for (let j = 0; j + 1 < m.parts.length; j++) {
      const hi = m.parts[j].offset + m.parts[j].text.length;
      if (n !== hi + 1) continue;
      const part = end ? m.parts[j] : m.parts[j + 1];
      const p = paras[part.para];
      return end ? { blockId: p.id, offset: accEnd(p, part.at + part.text.length) } : { blockId: p.id, offset: accStart(p, part.at) };
    }
    return null;
  };
  const from = locate(a, a === e);
  const to = a === e ? from : locate(e, true);
  return from && to ? { from, to } : null;
}

/** How to apply one oldText → newText hunk to the editor. */
export type EditPlan =
  | { kind: "noop" }
  /** replace accepted text [start, start+length) of one paragraph; formatting of the run is kept */
  | { kind: "inline"; blockId: string; start: number; length: number; text: string }
  /** replace a range that crosses paragraphs, or insert paragraph breaks ("\n" = new paragraph) */
  | { kind: "range"; from: AccPoint; to: AccPoint; text: string };

/**
 * Plan an AI edit: only the part that differs between oldText and newText is replaced, so the
 * surrounding runs keep their formatting. null when oldText is missing or ambiguous, or when the
 * change would remove a picture or other object.
 */
export function planEdit(paras: readonly Para[], oldText: string, newText: string): EditPlan | null {
  if (!oldText) return null;
  const m = findUnique(paras, oldText);
  if (!m) return null;
  const { start, oldEnd, newEnd } = difference(oldText, newText);
  if (start === oldEnd && start === newEnd) return { kind: "noop" };
  const pts = matchPoints(paras, m, start, oldEnd);
  if (!pts) return null;
  const mid = newText.slice(start, newEnd);
  const { from, to } = pts;
  if (from.blockId === to.blockId) {
    const p = paras.find((x) => x.id === from.blockId)!;
    if (p.acc.slice(from.offset, to.offset).includes(OBJECT_CHAR)) return null;
    if (!mid.includes("\n\n")) {
      return { kind: "inline", blockId: from.blockId, start: from.offset, length: to.offset - from.offset, text: mid };
    }
  } else {
    // a range across paragraphs must not swallow an object
    const fi = paras.findIndex((x) => x.id === from.blockId);
    const ti = paras.findIndex((x) => x.id === to.blockId);
    for (let k = fi; k <= ti; k++) {
      const p = paras[k];
      const s = k === fi ? from.offset : 0;
      const e = k === ti ? to.offset : p.accLen;
      if (p.acc.slice(s, e).includes(OBJECT_CHAR)) return null;
    }
  }
  // paragraphs → one line each (a plain-text paste makes a paragraph per line)
  return { kind: "range", from, to, text: mid.replace(/\n\n/g, "\n") };
}
