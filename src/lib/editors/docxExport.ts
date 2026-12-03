// TipTap JSON → .docx bytes using the `docx` package (text + basic formatting only).
import {
  AlignmentType,
  Document,
  HeadingLevel,
  LevelFormat,
  Packer,
  Paragraph,
  Table,
  TableCell,
  TableRow,
  TextRun,
  WidthType,
  type IParagraphOptions,
} from "docx";
import type { JSONContent } from "@tiptap/core";

type Block = Paragraph | Table;

const HEADINGS = [
  HeadingLevel.HEADING_1,
  HeadingLevel.HEADING_2,
  HeadingLevel.HEADING_3,
  HeadingLevel.HEADING_4,
  HeadingLevel.HEADING_5,
  HeadingLevel.HEADING_6,
];

function align(a: unknown) {
  switch (a) {
    case "center":
      return AlignmentType.CENTER;
    case "right":
      return AlignmentType.RIGHT;
    case "justify":
      return AlignmentType.JUSTIFIED;
    default:
      return undefined;
  }
}

function runs(content: JSONContent[] | undefined, extra: { font?: string } = {}): TextRun[] {
  const out: TextRun[] = [];
  for (const n of content ?? []) {
    if (n.type === "hardBreak") {
      out.push(new TextRun({ text: "", break: 1 }));
      continue;
    }
    if (n.type !== "text" || !n.text) continue;
    const marks = new Set((n.marks ?? []).map((m) => m.type));
    out.push(
      new TextRun({
        text: n.text,
        bold: marks.has("bold") || undefined,
        italics: marks.has("italic") || undefined,
        underline: marks.has("underline") || marks.has("link") ? {} : undefined,
        strike: marks.has("strike") || undefined,
        font: marks.has("code") ? "Consolas" : extra.font,
      }),
    );
  }
  return out;
}

interface Ctx {
  numberedInstance: number;
}

function blocks(nodes: JSONContent[] | undefined, ctx: Ctx, list?: { kind: "bullet" | "number"; level: number; instance: number }, indent = 0): Block[] {
  const out: Block[] = [];
  for (const n of nodes ?? []) {
    switch (n.type) {
      case "paragraph":
      case "heading": {
        const opts: IParagraphOptions = {
          children: runs(n.content),
          alignment: align(n.attrs?.textAlign),
          heading: n.type === "heading" ? HEADINGS[Math.min(5, Math.max(0, (n.attrs?.level ?? 1) - 1))] : undefined,
          indent: indent ? { left: indent } : undefined,
        };
        if (list?.kind === "bullet") (opts as { bullet?: { level: number } }).bullet = { level: list.level };
        if (list?.kind === "number")
          (opts as { numbering?: { reference: string; level: number; instance: number } }).numbering = {
            reference: "ob-numbered",
            level: list.level,
            instance: list.instance,
          };
        out.push(new Paragraph(opts));
        // continuation paragraphs inside the same list item are not numbered again
        if (list) list = undefined;
        break;
      }
      case "bulletList":
      case "orderedList": {
        const level = list ? list.level + 1 : 0;
        const instance = n.type === "orderedList" ? ++ctx.numberedInstance : 0;
        for (const item of n.content ?? []) {
          out.push(
            ...blocks(item.content, ctx, { kind: n.type === "bulletList" ? "bullet" : "number", level: Math.min(level, 8), instance }, indent),
          );
        }
        break;
      }
      case "listItem":
        out.push(...blocks(n.content, ctx, list, indent));
        break;
      case "blockquote":
        out.push(...blocks(n.content, ctx, undefined, indent + 720));
        break;
      case "codeBlock": {
        const text = (n.content ?? []).map((c) => c.text ?? "").join("");
        for (const line of text.split("\n"))
          out.push(new Paragraph({ children: [new TextRun({ text: line, font: "Consolas" })], indent: indent ? { left: indent } : undefined }));
        break;
      }
      case "horizontalRule":
        out.push(new Paragraph({ children: [], border: { bottom: { style: "single", size: 6, color: "999999", space: 1 } } }));
        break;
      case "table": {
        const rows = (n.content ?? []).map(
          (row) =>
            new TableRow({
              children: (row.content ?? []).map((cell) => {
                const kids = blocks(cell.content, ctx).filter((b): b is Paragraph => b instanceof Paragraph);
                return new TableCell({
                  children: kids.length ? kids : [new Paragraph({})],
                  columnSpan: cell.attrs?.colspan > 1 ? cell.attrs?.colspan : undefined,
                  rowSpan: cell.attrs?.rowspan > 1 ? cell.attrs?.rowspan : undefined,
                });
              }),
            }),
        );
        if (rows.length) out.push(new Table({ rows, width: { size: 100, type: WidthType.PERCENTAGE } }));
        out.push(new Paragraph({}));
        break;
      }
      default:
        if (n.content) out.push(...blocks(n.content, ctx, list, indent));
    }
  }
  return out;
}

export async function buildDocx(json: JSONContent): Promise<Uint8Array> {
  const ctx: Ctx = { numberedInstance: 0 };
  const children = blocks(json.content, ctx);
  const doc = new Document({
    numbering: {
      config: [
        {
          reference: "ob-numbered",
          levels: Array.from({ length: 9 }, (_, level) => ({
            level,
            format: [LevelFormat.DECIMAL, LevelFormat.LOWER_LETTER, LevelFormat.LOWER_ROMAN][level % 3],
            text: `%${level + 1}.`,
            alignment: AlignmentType.START,
            style: { paragraph: { indent: { left: 720 * (level + 1), hanging: 360 } } },
          })),
        },
      ],
    },
    sections: [{ children: children.length ? children : [new Paragraph({})] }],
  });
  const buf = await Packer.toArrayBuffer(doc);
  return new Uint8Array(buf);
}
