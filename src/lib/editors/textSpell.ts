// Estonian spell checking for the plain text / Markdown editor (CodeMirror): misspelled words
// get a red wavy underline, right-click on one opens the suggestions menu. Checks run 500 ms
// after the last edit; only words not seen before go to the backend, visible ones first.
import { StateEffect, StateField, type Extension } from "@codemirror/state";
import { Decoration, EditorView, ViewPlugin, type DecorationSet, type ViewUpdate } from "@codemirror/view";
import {
  cachedOk,
  checkWords,
  debounce,
  documentLooksEstonian,
  hasEstonianLetters,
  openSpellMenu,
  showMarks,
  spellActive,
  subscribe,
  tokenize,
  type WordToken,
} from "./spell";

const DEBOUNCE_MS = 500;
/** Characters around the visible part that are checked in the first round. */
const NEAR = 4000;

const setMarks = StateEffect.define<DecorationSet>();

const marksField = StateField.define<DecorationSet>({
  create: () => Decoration.none,
  update(deco, tr) {
    for (const e of tr.effects) if (e.is(setMarks)) return e.value;
    if (!tr.docChanged) return deco;
    deco = deco.map(tr.changes);
    // a word being edited loses its mark until the next check
    const touched: [number, number][] = [];
    tr.changes.iterChangedRanges((_fa, _ta, fromB, toB) => touched.push([fromB, toB]));
    return deco.update({ filter: (from, to) => !touched.some(([a, b]) => from <= b && to >= a) });
  },
  provide: (f) => EditorView.decorations.from(f),
});

function markFor(word: string) {
  return Decoration.mark({ class: "cm-spell", attributes: { "data-word": word } });
}

/** Paragraph index of each token: paragraphs are separated by blank lines. */
function paragraphsOf(text: string, tokens: WordToken[]): WordToken[][] {
  const breaks = [...text.matchAll(/\n[ \t]*\n/g)].map((m) => m.index!);
  const out: WordToken[][] = [[]];
  let b = 0;
  for (const tk of tokens) {
    while (b < breaks.length && breaks[b] < tk.start) {
      b++;
      out.push([]);
    }
    out[out.length - 1].push(tk);
  }
  return out;
}

function build(text: string, tokens: WordToken[]): DecorationSet {
  const paras = paragraphsOf(text, tokens);
  let checked = 0;
  let wrong = 0;
  for (const p of paras) {
    checked += p.length;
    wrong += p.filter((tk) => cachedOk(tk.word) === false).length;
  }
  const letters = hasEstonianLetters(text);
  const docEt = documentLooksEstonian(checked, wrong, letters);
  const ranges = [];
  for (const p of paras) {
    const bad = p.filter((tk) => cachedOk(tk.word) === false);
    if (!bad.length) continue;
    const ptext = text.slice(p[0].start, p[p.length - 1].end);
    if (!showMarks({ checked: p.length, wrong: bad.length, estonianLetters: hasEstonianLetters(ptext) }, docEt)) continue;
    for (const tk of bad) ranges.push(markFor(tk.word).range(tk.start, tk.end));
  }
  return Decoration.set(ranges, true);
}

/** CodeMirror extension; `markdown` skips code and link targets. */
export function textSpell(opts: { markdown?: boolean } = {}): Extension {
  const plugin = ViewPlugin.fromClass(
    class {
      stopped = false;
      seq = 0;
      schedule = debounce(() => void this.run(), DEBOUNCE_MS);
      unsub: () => void;
      constructor(readonly view: EditorView) {
        this.unsub = subscribe(() => void this.run());
        void this.run();
      }
      update(u: ViewUpdate) {
        if (u.docChanged) this.schedule();
      }
      async run() {
        const view = this.view;
        const my = ++this.seq;
        if (!(await spellActive())) {
          if (!this.stopped && my === this.seq) view.dispatch({ effects: setMarks.of(Decoration.none) });
          return;
        }
        const doc = view.state.doc;
        const text = doc.toString();
        const tokens = tokenize(text, { markdown: opts.markdown });
        const near = (tk: WordToken) => view.visibleRanges.some((r) => tk.end >= r.from - NEAR && tk.start <= r.to + NEAR);
        const rounds = [tokens.filter(near), tokens];
        for (const round of rounds) {
          const unknown = round.filter((tk) => cachedOk(tk.word) === undefined).map((tk) => tk.word);
          if (unknown.length) await checkWords(unknown);
          // stale: the document changed or another run started meanwhile
          if (this.stopped || my !== this.seq || view.state.doc !== doc) return;
          view.dispatch({ effects: setMarks.of(build(text, tokens)) });
        }
      }
      destroy() {
        this.stopped = true;
        this.schedule.cancel();
        this.unsub();
      }
    },
  );

  const menu = EditorView.domEventHandlers({
    contextmenu(e, view) {
      const pos = view.posAtCoords({ x: e.clientX, y: e.clientY });
      if (pos == null) return false;
      let found: { from: number; to: number; word: string } | null = null;
      view.state.field(marksField).between(pos, pos, (from, to, d) => {
        if (pos >= from && pos <= to) found = { from, to, word: String(d.spec.attributes?.["data-word"] ?? "") };
      });
      if (!found) return false;
      const { from, to, word } = found as { from: number; to: number; word: string };
      e.preventDefault();
      void openSpellMenu({ x: e.clientX, y: e.clientY }, word, (text) => {
        if (view.state.sliceDoc(from, to) !== word) return; // edited meanwhile
        view.dispatch({ changes: { from, to, insert: text }, selection: { anchor: from + text.length } });
        view.focus();
      });
      return true;
    },
  });

  const theme = EditorView.baseTheme({
    ".cm-spell": {
      textDecoration: "underline wavy #e53935",
      textDecorationSkipInk: "none",
      textUnderlineOffset: "2px",
    },
  });

  return [marksField, plugin, menu, theme];
}
