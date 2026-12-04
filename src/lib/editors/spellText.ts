// Pure helpers for spell checking (no Svelte / Tauri imports, so node --test can load them):
// splitting text into checkable words, skipping things that are not words (links, e-mail
// addresses, numbers, abbreviations, code in Markdown) and guessing whether a paragraph is
// Estonian, so English or Russian text is not painted red.

export interface WordToken {
  word: string;
  /** UTF-16 offsets in the text that was tokenized */
  start: number;
  end: number;
}

/** Letters, marks and digits joined by inner hyphens / apostrophes ("e-post", "Ann'i"). */
const WORD_RE = /[\p{L}\p{M}\p{N}_]+(?:['’\-‑][\p{L}\p{M}\p{N}_]+)*/gu;
const URL_RE = /\b(?:https?:\/\/|ftp:\/\/|www\.)[^\s<>"')\]]+|\b[\w.+-]+@[\w-]+(?:\.[\w-]+)+\b|\b(?:[\w-]+\.)+(?:ee|com|org|net|eu|io|gov|edu|fi|lv|lt|ru|de|uk)\b(?:\/[^\s]*)?/giu;
/** Markdown code (fenced and inline), link targets, HTML tags and autolinks. */
const MD_SKIP_RE = /```[\s\S]*?(?:```|(?![\s\S]))|~~~[\s\S]*?(?:~~~|(?![\s\S]))|`[^`\n]*`|\]\([^)\n]*\)|<[^>\n]*>|^\s*\[[^\]\n]+\]:.*$/gmu;

export const MAX_WORD_CHARS = 50;

/** Same rules as the backend's `should_check` (src-tauri/src/lang/spell.rs). */
export function shouldCheck(word: string): boolean {
  const chars = [...word];
  if (chars.length < 2 || chars.length > MAX_WORD_CHARS) return false;
  if (/[\p{N}@/\\_.:#&=]/u.test(word)) return false;
  if (!/^[\p{L}\p{M}'’\-‑]+$/u.test(word)) return false;
  const letters = chars.filter((c) => /\p{L}/u.test(c));
  if (letters.length < 2) return false;
  const upper = (c: string) => c !== c.toLowerCase() && c === c.toUpperCase();
  if (letters.every(upper)) return false; // EKI, OÜ, ALL CAPS HEADINGS
  if (letters.slice(1).some(upper)) return false; // iPhone, McDonald, CamelCase
  return true;
}

function blank(text: string, re: RegExp): string {
  return text.replace(re, (m) => " ".repeat(m.length));
}

/**
 * The words of `text` worth checking, with their offsets. U+FFFC (pictures, fields) and
 * tabs / line breaks are word boundaries. `markdown` also skips code and link targets.
 */
export function tokenize(text: string, opts: { markdown?: boolean } = {}): WordToken[] {
  let masked = blank(text, URL_RE);
  if (opts.markdown) masked = blank(masked, MD_SKIP_RE);
  const out: WordToken[] = [];
  for (const m of masked.matchAll(WORD_RE)) {
    const start = m.index!;
    const word = m[0];
    const before = start > 0 ? masked[start - 1] : "";
    // @mentions, #tags, and words glued to other symbols (file.txt is masked above)
    if (before === "@" || before === "#" || before === "\\" || before === "/") continue;
    if (!shouldCheck(word)) continue;
    out.push({ word, start, end: start + word.length });
  }
  return out;
}

/** Letters that occur in Estonian but not in English. */
export function hasEstonianLetters(text: string): boolean {
  return /[õäöüšžÕÄÖÜŠŽ]/u.test(text);
}

export interface ParagraphVerdict {
  /** words checked */
  checked: number;
  /** of those, unknown to the speller (after dictionary and "Ignore") */
  wrong: number;
  /** the text has õ, ä, ö, ü, š or ž */
  estonianLetters: boolean;
  /** the document says this text is Estonian (Word's language setting) */
  markedEstonian?: boolean;
}

/** Below this many words a paragraph follows the document's verdict. */
export const MIN_WORDS_TO_JUDGE = 4;

/**
 * Should the misspellings of this paragraph be shown? A paragraph where most words are
 * unknown is probably in another language (English, Russian…), so it is left alone; short
 * paragraphs follow the whole document (`documentEstonian`).
 */
export function showMarks(p: ParagraphVerdict, documentEstonian: boolean): boolean {
  if (p.wrong === 0) return true;
  if (p.markedEstonian) return true;
  if (p.checked < MIN_WORDS_TO_JUDGE) return documentEstonian;
  const ratio = p.wrong / p.checked;
  return ratio <= (p.estonianLetters ? 0.5 : 0.3);
}

/** Whole-document verdict from the sums over all checked paragraphs. */
export function documentLooksEstonian(checked: number, wrong: number, estonianLetters: boolean): boolean {
  if (checked === 0) return true;
  return wrong / checked <= (estonianLetters ? 0.5 : 0.3);
}

/** Keep the capitalization of the word being replaced ("Tanan" → "Tänan"). */
export function matchCase(original: string, suggestion: string): string {
  const first = original[0];
  if (first && first === first.toUpperCase() && first !== first.toLowerCase()) {
    return suggestion[0].toUpperCase() + suggestion.slice(1);
  }
  return suggestion;
}
