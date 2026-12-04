// Unit tests for the Word text mapping. Run: npm test (node --test, Node 22.6+ strips the TS types).
import { test } from "node:test";
import assert from "node:assert/strict";
import { countOccurrences, difference, docText, findUnique, planEdit, toParas, wordCount } from "./docxText.ts";

const paras = (...texts) => toParas(texts.map((t, i) => ({ blockId: `p${i}`, acceptedText: t })));

test("docText joins paragraphs with a blank line and hides objects", () => {
  const ps = paras("Title", "A \uFFFCpicture", "");
  assert.equal(docText(ps), "Title\n\nA picture\n\n");
  assert.deepEqual(ps[1].map, [0, 1, 3, 4, 5, 6, 7, 8, 9]);
  assert.equal(wordCount(docText(ps)), 3);
});

test("findUnique refuses missing and ambiguous text", () => {
  const ps = paras("one two", "two three");
  assert.equal(findUnique(ps, "four"), null);
  assert.equal(findUnique(ps, "two"), null);
  assert.ok(findUnique(ps, "one two"));
  const m = findUnique(ps, "two\n\ntwo three");
  assert.deepEqual(m?.parts.map((p) => [p.para, p.at]), [[0, 4], [1, 0]]);
});

test("planEdit replaces only the changed part inside one paragraph", () => {
  const ps = paras("The rent is 500 euros.", "Signed.");
  assert.deepEqual(planEdit(ps, "rent is 500 euros", "rent is 650 euros"), {
    kind: "inline", blockId: "p0", start: 12, length: 2, text: "65",
  });
  assert.deepEqual(planEdit(ps, "Signed.", "Signed."), { kind: "noop" });
  assert.equal(planEdit(ps, "missing", "x"), null);
});

test("planEdit maps offsets around objects", () => {
  const ps = paras("\uFFFCLogo and name");
  assert.deepEqual(planEdit(ps, "Logo and name", "Logo and full name"), {
    kind: "inline", blockId: "p0", start: 10, length: 0, text: "full ",
  });
  // deleting across a hidden picture is refused (the picture would be lost)
  const ps2 = paras("before\uFFFCafter");
  assert.equal(planEdit(ps2, "beforeafter", "bothx"), null);
});

test("planEdit handles new and merged paragraphs", () => {
  const ps = paras("First.", "Second.");
  assert.deepEqual(planEdit(ps, "First.", "First.\n\nInserted."), {
    kind: "range", from: { blockId: "p0", offset: 6 }, to: { blockId: "p0", offset: 6 }, text: "\nInserted.",
  });
  assert.deepEqual(planEdit(ps, "First.\n\nSecond.", "First. Second."), {
    kind: "range", from: { blockId: "p0", offset: 6 }, to: { blockId: "p1", offset: 0 }, text: " ",
  });
  assert.deepEqual(planEdit(ps, "First.\n\nSecond.", "Only."), {
    kind: "range", from: { blockId: "p0", offset: 0 }, to: { blockId: "p1", offset: 6 }, text: "Only",
  });
});

test("difference keeps surrogate pairs whole", () => {
  assert.deepEqual(difference("a😀b", "a😁b"), { start: 1, oldEnd: 3, newEnd: 3 });
  assert.equal(countOccurrences("aaa", "aa"), 2);
});
