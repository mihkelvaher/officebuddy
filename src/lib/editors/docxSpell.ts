// Estonian spell checking for the Word editor (@docx-editor.dev/core): misspelled words get
// the engine's "spelling" highlight (a red wavy underline), right-click on one opens the
// suggestions menu. Paragraphs are re-checked only when they change (the engine returns the
// same ParagraphText object for an unchanged paragraph), paragraphs around the caret first.
import { acceptedOffsetFromText, acceptedTextRanges, type DocxEditorInstance } from "@docx-editor.dev/core";
import {
  checkWords,
  debounce,
  documentLooksEstonian,
  hasEstonianLetters,
  openSpellMenu,
  showMarks,
  spellActive,
  subscribe,
  tokenize,
  cachedOk,
  type WordToken,
} from "./spell";
import { t } from "$lib/i18n";

type Paragraph = ReturnType<DocxEditorInstance["getParagraphs"]>[number];
type Range = ReturnType<typeof acceptedTextRanges>[number] & { word: string };

interface Checked {
  /** words of the paragraph (accepted-text offsets), proofing-enabled stretches only */
  tokens: WordToken[];
  estonianLetters: boolean;
  markedEstonian: boolean;
}

const SET = "spelling";
/** Words sent per round; the rest follows after the marks of this round are painted. */
const ROUND_WORDS = 1500;
const DEBOUNCE_MS = 500;

/** Tokens of a paragraph, leaving out stretches Word marks "do not check spelling". */
function paragraphTokens(p: Paragraph): Checked {
  const text = p.acceptedText;
  let tokens = tokenize(text);
  const noProof = p.proofing.filter((s) => s.noProof);
  if (noProof.length) {
    tokens = tokens.filter((tk) => !noProof.some((s) => tk.start < s.acceptedStart + s.length && tk.end > s.acceptedStart));
  }
  const langs = p.proofing.filter((s) => s.length > 0 && !s.noProof).map((s) => (s.lang ?? "").toLowerCase());
  return {
    tokens,
    estonianLetters: hasEstonianLetters(text),
    // Word documents written in Estonian Word carry et-EE; other tags are not trusted
    // (Word's default en-US is common on Estonian text).
    markedEstonian: langs.length > 0 && langs.every((l) => l.startsWith("et")),
  };
}

/** Start spell checking `editor`; `host` receives the right-clicks. Returns a stop function. */
export function attachDocxSpell(editor: DocxEditorInstance, host: HTMLElement): () => void {
  let stopped = false;
  let running = false;
  let again = false;
  /** paragraph objects already tokenized (unchanged paragraphs keep their object) */
  let checked = new WeakMap<Paragraph, Checked>();
  const fallbackClass = typeof CSS !== "undefined" && "highlights" in CSS ? "" : "ob-spell-fallback";

  async function run() {
    if (stopped) return;
    if (running) {
      again = true;
      return;
    }
    running = true;
    try {
      if (!(await spellActive())) {
        editor.clearHighlights(SET);
        return;
      }
      const paras = editor.getParagraphs();
      // caret paragraph and its neighbours first, then the rest in document order
      const caret = editor.getSelectionRange()?.head.blockId;
      const at = Math.max(0, paras.findIndex((p) => p.blockId === caret));
      const order = paras.map((_, i) => i).sort((a, b) => Math.abs(a - at) - Math.abs(b - at));
      for (const p of paras) if (!checked.has(p)) checked.set(p, paragraphTokens(p));

      // ask the backend for unknown words, a round at a time, repainting after each round
      let round = new Set<string>();
      for (const i of order) {
        for (const tk of checked.get(paras[i])!.tokens) if (cachedOk(tk.word) === undefined) round.add(tk.word);
        if (round.size >= ROUND_WORDS) {
          await checkWords(round);
          if (stopped) return;
          paint(paras);
          round = new Set();
        }
      }
      if (round.size) await checkWords(round);
      if (!stopped) paint(paras);
    } catch (e) {
      console.warn("docx spell check", e);
    } finally {
      running = false;
      if (again && !stopped) {
        again = false;
        schedule();
      }
    }
  }

  /** Marks from cached verdicts (words not checked yet are not marked). */
  function paint(paras: readonly Paragraph[]) {
    let docChecked = 0;
    let docWrong = 0;
    let docLetters = false;
    const per: { p: Paragraph; c: Checked; wrong: WordToken[] }[] = [];
    for (const p of paras) {
      const c = checked.get(p);
      if (!c) continue;
      const wrong = c.tokens.filter((tk) => cachedOk(tk.word) === false);
      docChecked += c.tokens.length;
      docWrong += wrong.length;
      docLetters ||= c.estonianLetters;
      per.push({ p, c, wrong });
    }
    const docEt = documentLooksEstonian(docChecked, docWrong, docLetters);
    const ranges: Range[] = [];
    for (const { p, c, wrong } of per) {
      if (!wrong.length) continue;
      const verdict = { checked: c.tokens.length, wrong: wrong.length, estonianLetters: c.estonianLetters, markedEstonian: c.markedEstonian };
      if (!showMarks(verdict, docEt)) continue;
      for (const tk of wrong) {
        for (const r of acceptedTextRanges(p, tk.start, tk.end)) {
          ranges.push({ ...r, word: tk.word, description: t("spell.misspelled") });
        }
      }
    }
    try {
      editor.setHighlights(SET, ranges, { kind: "spelling", color: "transparent", className: fallbackClass || undefined, priority: -10 });
    } catch (e) {
      console.warn("spelling highlights", e);
    }
  }

  const schedule = debounce(() => void run(), DEBOUNCE_MS);

  function onContextMenu(e: MouseEvent) {
    const hit = editor.getHighlightsAt<Range>(e.clientX, e.clientY).find((h) => h.name === SET);
    if (!hit) return; // the engine / browser handle other right-clicks
    e.preventDefault();
    e.stopPropagation();
    const blockId = hit.range.blockId;
    const word = hit.range.word;
    void openSpellMenu({ x: e.clientX, y: e.clientY }, word, (text) => {
      const para = editor.getParagraphText(blockId);
      if (!para) return;
      // the mark's current place (it moves with edits before it), in accepted-text offsets
      const start = acceptedOffsetFromText(para, hit.start);
      const end = acceptedOffsetFromText(para, hit.start + hit.length);
      if (para.acceptedText.slice(start, end) !== word) return;
      const r = editor.exec({
        type: "replaceAcceptedText",
        match: { blockId, start, length: end - start, expectedText: word },
        text,
      });
      if (!r.ok) console.warn("spelling fix refused", r.code, r.reason);
      editor.focus();
    });
  }

  host.addEventListener("contextmenu", onContextMenu, true);
  const offChange = editor.on("paragraphsChange", () => schedule());
  const offLoad = editor.on("change", (c) => {
    // load / refresh / recovery remove every highlight: check everything again
    if (c.source) {
      checked = new WeakMap();
      schedule();
    }
  });
  const offSpell = subscribe(() => {
    // a word was ignored / added, or the setting changed: repaint (and check when turned on)
    void run();
  });
  void run();

  return () => {
    stopped = true;
    schedule.cancel();
    host.removeEventListener("contextmenu", onContextMenu, true);
    offChange();
    offLoad();
    offSpell();
    try {
      editor.clearHighlights(SET);
    } catch {
      /* editor already destroyed */
    }
  };
}

if (typeof document !== "undefined" && !document.getElementById("ob-spell-style")) {
  // Browsers without the CSS Custom Highlight API: draw the wavy line on the engine's mark.
  const style = document.createElement("style");
  style.id = "ob-spell-style";
  style.textContent = `.docx-text-highlight.ob-spell-fallback{background:none!important;border-bottom:2px dotted var(--doc-proofing-spelling-color,#e53935);border-radius:0}`;
  document.head.appendChild(style);
}
