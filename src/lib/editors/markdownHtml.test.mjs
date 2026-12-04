import { test } from "node:test";
import assert from "node:assert/strict";
import { markdownToHtml } from "./markdownHtml.ts";

test("markdown becomes Word-friendly HTML", () => {
  const html = markdownToHtml("# Pealkiri\n\nTekst **paks** ja *kald*.\n\n- üks\n- kaks");
  assert.match(html, /<h1>Pealkiri<\/h1>/);
  assert.match(html, /<strong>paks<\/strong>/);
  assert.match(html, /<em>kald<\/em>/);
  assert.match(html, /<ul>\s*<li>üks<\/li>/);
});

test("tables get borders and a code fence around everything is removed", () => {
  const html = markdownToHtml("```markdown\n| A | B |\n|---|---|\n| 1 | 2 |\n```");
  assert.match(html, /<table style="border-collapse:collapse/);
  assert.match(html, /<th[^>]*border:1px solid #000/);
  assert.match(html, /<td[^>]*border:1px solid #000[^>]*>1<\/td>/);
  assert.doesNotMatch(html, /<pre>|```/);
});
