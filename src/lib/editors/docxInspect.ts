import { invoke } from "@tauri-apps/api/core";

/**
 * Paragraph texts of the main document body, in order, including empty and table-cell paragraphs.
 * The Word editor shows them read-only when its engine cannot open a file.
 */
export const readDocxParagraphs = (path: string) => invoke<string[]>("read_docx_paragraphs", { path });
