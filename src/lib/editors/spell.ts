// Spell-check client shared by the Word and text editors.
//
// - batches: words asked for within a few milliseconds go to the backend in one call
//   (at most 2000 distinct words per call), already known words never leave the frontend;
// - caches verdicts and suggestions for the session;
// - "Ignore" is remembered for this session only, "Add to dictionary" is saved by the backend;
// - `subscribe` tells editors to repaint when a word was ignored / added or the setting changed.
import { spellAddWord, spellCheck, spellStatus, type SpellStatus } from "$lib/api";
import { SETTINGS_CHANGED_EVENT } from "$lib/settings/ui";
import { ui, type MenuEntry } from "$lib/stores/ui.svelte";
import { t } from "$lib/i18n";
import { matchCase } from "./spellText";

export * from "./spellText";

export const SPELL_LANG = "et";
const MAX_PER_CALL = 2000;
const BATCH_DELAY_MS = 15;
const MAX_CACHE = 50_000;

const verdicts = new Map<string, boolean>();
const suggestions = new Map<string, Promise<string[]>>();
const ignored = new Set<string>();
const listeners = new Set<() => void>();

let pending = new Map<string, ((ok: boolean) => void)[]>();
let timer: ReturnType<typeof setTimeout> | null = null;

let statusPromise: Promise<SpellStatus | null> | null = null;
let lastStatus: SpellStatus | null = null;

/** Backend status (cached; refreshed when settings change). null = backend unavailable. */
export function getSpellStatus(force = false): Promise<SpellStatus | null> {
  if (!statusPromise || force) {
    statusPromise = spellStatus()
      .then((s) => (lastStatus = s))
      .catch(() => (lastStatus = null));
  }
  return statusPromise;
}

/** Spell checking should run: module available and the setting on. */
export async function spellActive(): Promise<boolean> {
  const s = await getSpellStatus();
  return !!s && s.available && s.enabled && s.languages.includes(SPELL_LANG);
}

if (typeof window !== "undefined") {
  window.addEventListener(SETTINGS_CHANGED_EVENT, () => {
    // languages or the on/off switch may have changed
    void getSpellStatus(true).then(() => notify());
  });
}

export function subscribe(fn: () => void): () => void {
  listeners.add(fn);
  return () => listeners.delete(fn);
}

function notify() {
  for (const fn of [...listeners]) {
    try {
      fn();
    } catch (e) {
      console.warn("spell listener", e);
    }
  }
}

/** Known verdict without asking the backend: true/false, or undefined when not checked yet. */
export function cachedOk(word: string): boolean | undefined {
  if (ignored.has(word)) return true;
  return verdicts.get(word);
}

function remember(word: string, ok: boolean) {
  if (verdicts.size >= MAX_CACHE) verdicts.clear();
  verdicts.set(word, ok);
}

async function flush() {
  timer = null;
  const batch = pending;
  pending = new Map();
  const words = [...batch.keys()];
  for (let i = 0; i < words.length; i += MAX_PER_CALL) {
    const chunk = words.slice(i, i + MAX_PER_CALL);
    let results: Map<string, boolean>;
    try {
      const r = await spellCheck(SPELL_LANG, chunk);
      results = new Map(r.map((x) => [x.word, x.ok]));
    } catch (e) {
      // never paint red because of an error; try again next time
      console.warn("spell check failed", e);
      for (const w of chunk) for (const cb of batch.get(w) ?? []) cb(true);
      continue;
    }
    for (const w of chunk) {
      const ok = results.get(w) ?? true;
      remember(w, ok);
      for (const cb of batch.get(w) ?? []) cb(ok);
    }
  }
}

/** Verdicts for `words` (true = correct or not checked). Cached words resolve immediately. */
export async function checkWords(words: Iterable<string>): Promise<Map<string, boolean>> {
  const out = new Map<string, boolean>();
  const waits: Promise<void>[] = [];
  for (const w of words) {
    if (out.has(w)) continue;
    const known = cachedOk(w);
    if (known !== undefined) {
      out.set(w, known);
      continue;
    }
    out.set(w, true);
    waits.push(
      new Promise<void>((resolve) => {
        const list = pending.get(w) ?? [];
        list.push((ok) => {
          out.set(w, ok || ignored.has(w));
          resolve();
        });
        pending.set(w, list);
      }),
    );
  }
  if (waits.length) {
    if (timer === null) timer = setTimeout(() => void flush(), BATCH_DELAY_MS);
    await Promise.all(waits);
  }
  return out;
}

/** Corrections for one misspelled word, best first (cached). */
export function suggest(word: string): Promise<string[]> {
  let p = suggestions.get(word);
  if (!p) {
    p = spellCheck(SPELL_LANG, [word], true)
      .then((r) => r[0]?.suggestions ?? [])
      .catch(() => []);
    suggestions.set(word, p);
  }
  return p;
}

/** "Ignore": accept this word everywhere until OfficeBuddy is closed. */
export function ignoreWord(word: string) {
  ignored.add(word);
  notify();
}

/** "Add to dictionary": saved in the data folder. Throws when saving failed. */
export async function addToDictionary(word: string) {
  await spellAddWord(word);
  remember(word, true);
  // a lowercase word added also covers its capitalized form (sentence start)
  const cap = word[0].toUpperCase() + word.slice(1);
  if (cap !== word) remember(cap, true);
  notify();
}

/** After removing words from the dictionary: forget verdicts so they are checked again. */
export function forgetVerdicts() {
  verdicts.clear();
  notify();
}

/** The last status read (for synchronous checks in UI code). */
export function currentSpellStatus(): SpellStatus | null {
  return lastStatus;
}

/** Runs `fn` at most once per `ms` after the last call. */
export function debounce(fn: () => void, ms: number): { (): void; cancel(): void } {
  let t: ReturnType<typeof setTimeout> | null = null;
  const d = () => {
    if (t) clearTimeout(t);
    t = setTimeout(() => {
      t = null;
      fn();
    }, ms);
  };
  d.cancel = () => {
    if (t) clearTimeout(t);
    t = null;
  };
  return d;
}

/**
 * The menu for a marked word: up to 5 corrections, "Add to dictionary", "Ignore".
 * `replace` puts a correction into the document.
 */
export async function openSpellMenu(at: { x: number; y: number }, word: string, replace: (text: string) => void) {
  const list = await suggest(word);
  const items: MenuEntry[] = list.length
    ? list.slice(0, 5).map((s) => {
        const text = matchCase(word, s);
        return { label: text, run: () => replace(text) };
      })
    : [{ label: t("spell.noSuggestions"), disabled: true }];
  items.push(
    "separator",
    {
      label: t("spell.addToDictionary"),
      icon: "plus",
      run: () => addToDictionary(word).catch((e) => ui.error(t("spell.err.add"), e)),
    },
    { label: t("spell.ignore"), icon: "eye", run: () => ignoreWord(word) },
  );
  ui.openMenu(at, items);
}
