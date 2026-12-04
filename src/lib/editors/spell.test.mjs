import { test } from "node:test";
import assert from "node:assert/strict";
import { documentLooksEstonian, matchCase, shouldCheck, showMarks, tokenize } from "./spellText.ts";

const words = (text, opts) => tokenize(text, opts).map((t) => t.word);

test("tokenize finds words with offsets and keeps inner hyphens", () => {
  const text = "Tere, e-posti aadress\tja Ülemiste￼keskus.";
  const toks = tokenize(text);
  assert.deepEqual(toks.map((t) => t.word), ["Tere", "e-posti", "aadress", "ja", "Ülemiste", "keskus"]);
  for (const t of toks) assert.equal(text.slice(t.start, t.end), t.word);
});

test("links, e-mail addresses, numbers, abbreviations and names in CamelCase are skipped", () => {
  assert.deepEqual(
    words("Vaata https://www.riigiteataja.ee/akt/123 või kirjuta mari.maasikas@firma.ee, EKI 2024 B12 iPhone @kasutaja #silt riik.ee"),
    ["Vaata", "või", "kirjuta"],
  );
  for (const w of ["OÜ", "a", "3D", "snake_case", "x".repeat(60)]) assert.equal(shouldCheck(w), false, w);
  for (const w of ["maja", "Tallinn", "e-post", "õun"]) assert.equal(shouldCheck(w), true, w);
});

test("markdown code and link targets are not checked", () => {
  const md = "Pealkiri `koodsõna` ja [link](http://naide.ee/lehekylg)\n```\nfunktsioon xyzzy\n```\nlõpp <span>";
  assert.deepEqual(words(md, { markdown: true }), ["Pealkiri", "ja", "link", "lõpp"]);
});

test("paragraphs mostly unknown to the speller are treated as another language", () => {
  // Estonian paragraph with one typo: shown
  assert.equal(showMarks({ checked: 10, wrong: 1, estonianLetters: true }, true), true);
  // English paragraph: most words unknown → nothing marked
  assert.equal(showMarks({ checked: 12, wrong: 9, estonianLetters: false }, true), false);
  // short paragraphs follow the document
  assert.equal(showMarks({ checked: 2, wrong: 1, estonianLetters: false }, true), true);
  assert.equal(showMarks({ checked: 2, wrong: 1, estonianLetters: false }, false), false);
  // Word says it is Estonian: always shown
  assert.equal(showMarks({ checked: 5, wrong: 5, estonianLetters: false, markedEstonian: true }, false), true);
  assert.equal(documentLooksEstonian(100, 10, true), true);
  assert.equal(documentLooksEstonian(100, 70, false), false);
});

test("suggestions keep the capital letter of the replaced word", () => {
  assert.equal(matchCase("Tanan", "tänan"), "Tänan");
  assert.equal(matchCase("tallinn", "Tallinn"), "Tallinn");
  assert.equal(matchCase("tanan", "tänan"), "tänan");
});
