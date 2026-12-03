import { invoke } from "@tauri-apps/api/core";

// Finds what a .docx contains that the simple editor can't keep when it re-writes the file.
// Reads the zip central directory (entry names are plain text) and, when the browser can inflate
// ("deflate-raw" DecompressionStream), also looks inside word/document.xml.

export type DocxFeature = "headers" | "footnotes" | "comments" | "textboxes" | "images" | "fonts" | "tracked" | "fields";

interface ZipEntry {
  name: string;
  method: number;
  compSize: number;
  localOffset: number;
}

function readEntries(b: Uint8Array): ZipEntry[] {
  const dv = new DataView(b.buffer, b.byteOffset, b.byteLength);
  // End of central directory: scan back over a possible comment (≤ 64 KiB)
  let eocd = -1;
  for (let i = b.length - 22; i >= Math.max(0, b.length - 22 - 0xffff); i--) {
    if (dv.getUint32(i, true) === 0x06054b50) {
      eocd = i;
      break;
    }
  }
  if (eocd < 0) return [];
  const count = dv.getUint16(eocd + 10, true);
  let p = dv.getUint32(eocd + 16, true);
  const out: ZipEntry[] = [];
  const dec = new TextDecoder();
  for (let n = 0; n < count && p + 46 <= b.length; n++) {
    if (dv.getUint32(p, true) !== 0x02014b50) break;
    const method = dv.getUint16(p + 10, true);
    const compSize = dv.getUint32(p + 20, true);
    const nameLen = dv.getUint16(p + 28, true);
    const extraLen = dv.getUint16(p + 30, true);
    const commentLen = dv.getUint16(p + 32, true);
    const localOffset = dv.getUint32(p + 42, true);
    const name = dec.decode(b.subarray(p + 46, p + 46 + nameLen));
    out.push({ name, method, compSize, localOffset });
    p += 46 + nameLen + extraLen + commentLen;
  }
  return out;
}

async function readEntry(b: Uint8Array, e: ZipEntry): Promise<string | null> {
  const dv = new DataView(b.buffer, b.byteOffset, b.byteLength);
  const lo = e.localOffset;
  if (lo + 30 > b.length || dv.getUint32(lo, true) !== 0x04034b50) return null;
  const start = lo + 30 + dv.getUint16(lo + 26, true) + dv.getUint16(lo + 28, true);
  const data = b.slice(start, start + e.compSize);
  if (e.method === 0) return new TextDecoder().decode(data);
  if (e.method !== 8 || typeof DecompressionStream === "undefined") return null;
  try {
    const stream = new Blob([data]).stream().pipeThrough(new DecompressionStream("deflate-raw"));
    return await new Response(stream).text();
  } catch {
    return null;
  }
}

/** Features of the original file that saving from the editor would drop. */
export async function inspectDocx(bytes: Uint8Array): Promise<DocxFeature[]> {
  const found = new Set<DocxFeature>();
  let entries: ZipEntry[] = [];
  try {
    entries = readEntries(bytes);
  } catch {
    return [];
  }
  const names = entries.map((e) => e.name.toLowerCase());
  const has = (re: RegExp) => names.some((n) => re.test(n));
  if (has(/^word\/(header|footer)\d*\.xml$/)) found.add("headers");
  if (has(/^word\/comments[a-z]*\.xml$/)) found.add("comments");
  if (has(/^word\/media\//) || has(/^word\/embeddings\//)) found.add("images");
  if (has(/^word\/fonts\//)) found.add("fonts");
  const docEntry = entries.find((e) => e.name.toLowerCase() === "word/document.xml");
  const xml = docEntry ? await readEntry(bytes, docEntry) : null;
  // Word often ships an empty footnotes.xml (separators only): trust the part name only when document.xml can't be read
  if (!xml && has(/^word\/(footnotes|endnotes)\.xml$/)) found.add("footnotes");
  if (xml) {
    if (/<w:(headerReference|footerReference)\b/.test(xml)) found.add("headers");
    if (/<w:(footnoteReference|endnoteReference)\b/.test(xml)) found.add("footnotes");
    if (/<w:commentReference\b/.test(xml)) found.add("comments");
    if (/<w:txbxContent\b|<v:textbox\b|<wps:txbx\b/.test(xml)) found.add("textboxes");
    if (/<w:drawing\b|<w:pict\b|<w:object\b/.test(xml)) found.add("images");
    if (/<w:(rFonts|color|highlight|shd|sz)\b/.test(xml)) found.add("fonts");
    if (/<w:(ins|del|moveFrom|moveTo)\b/.test(xml)) found.add("tracked");
    if (/<w:(fldSimple|fldChar|sdt)\b/.test(xml)) found.add("fields");
  }
  const order: DocxFeature[] = ["headers", "footnotes", "comments", "textboxes", "images", "fonts", "tracked", "fields"];
  return order.filter((f) => found.has(f));
}

/** Opening paragraph order in the main document body, including empty and table-cell paragraphs. */
export const readDocxParagraphs = (path: string) => invoke<string[]>("read_docx_paragraphs", { path });
