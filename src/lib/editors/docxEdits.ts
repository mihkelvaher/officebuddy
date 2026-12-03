// Verify the Mammoth import against Word's paragraph list and the current TipTap document
// against the import. List items and cells are containers; only their paragraphs count.
import { Mark, type Node as PMNode } from "@tiptap/pm/model";
import type { Transaction } from "@tiptap/pm/state";
import type { writeDocxText } from "$lib/api";

type Edits = Parameters<typeof writeDocxText>[1];

export function changedBlocks(tr: Transaction): boolean {
  // A split followed by a join elsewhere can leave the same number and kinds of blocks.
  // Remember replacements that consumed or created a block boundary, even in this case.
  return tr.mapping.maps.some((map, i) => {
    const before = tr.docs[i], after = tr.docs[i + 1] ?? tr.doc;
    let structural = false;
    map.forEach((a, b, c, d) => {
      const left = before.resolve(a), right = after.resolve(c);
      if (!left.parent.isTextblock || !left.sameParent(before.resolve(b)) ||
          !right.parent.isTextblock || !right.sameParent(after.resolve(d))) structural = true;
    });
    return structural;
  });
}

// Use Unicode scalar boundaries and the same right-biased run choice as the Word writer.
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

function blockText(node: PMNode): string | null {
  let text = "";
  for (let i = 0; i < node.childCount; i++) {
    const child = node.child(i);
    if (child.isText) text += child.text;
    else if (child.type.name === "hardBreak") text += "\n";
    else return null;
  }
  return text;
}

function keepsMarks(before: PMNode, after: PMNode, old: string, next: string): boolean {
  const { start, oldEnd, newEnd } = difference(old, next);
  // Compare exact marks (including link destinations) on retained text, so a mark
  // boundary moving by one character is detected even if the sequence of marks is equal.
  if (!before.content.cut(0, start).eq(after.content.cut(0, start)) ||
      !before.content.cut(oldEnd).eq(after.content.cut(newEnd))) return false;
  const anchor = before.childAfter(start).node ?? before.lastChild;
  const middle = after.content.cut(start, newEnd);
  for (let i = 0; i < middle.childCount; i++) {
    if (!Mark.sameSet(middle.child(i).marks, anchor?.marks ?? [])) return false;
  }
  return true;
}

export function docxEdits(before: PMNode, after: PMNode, original: readonly string[]): Edits | null {
  let index = 0;
  const edits: Edits = [];
  function visit(a: PMNode, b: PMNode): boolean {
    if (!a.sameMarkup(b)) return false;
    if (a.isTextblock) {
      if (a.type.name !== "paragraph" && a.type.name !== "heading") return false;
      const paragraphIndex = index++;
      const oldText = blockText(a);
      if (oldText === null || oldText !== original[paragraphIndex]) return false;
      if (a.eq(b)) return true;
      const newText = blockText(b);
      if (newText === null || !keepsMarks(a, b, oldText, newText)) return false;
      if (oldText !== newText) edits.push({ paragraphIndex, oldText, newText });
      return true;
    }
    if (a.childCount !== b.childCount) return false;
    for (let i = 0; i < a.childCount; i++) if (!visit(a.child(i), b.child(i))) return false;
    return true;
  }
  return visit(before, after) && index === original.length ? edits : null;
}
