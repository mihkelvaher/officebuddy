import { test } from "node:test";
import assert from "node:assert/strict";
import { acknowledgeSavedCells, editableCellRef, editValue, parseCsv, serializeCsv } from "./sheet.ts";

test("finishing a save keeps later edits to the same cell and unrelated cells pending", () => {
  const pending = new Map([["A1", { value: "old" }], ["B1", { value: "saved" }]]);
  const saved = new Map(pending);
  pending.set("A1", { value: "new" });
  pending.set("C1", { value: 7 });
  assert.equal(acknowledgeSavedCells(pending, saved), false);
  assert.deepEqual([...pending], [["A1", { value: "new" }], ["C1", { value: 7 }]]);
  assert.equal(acknowledgeSavedCells(pending, new Map(pending)), true);
});

test("CSV saves preserve trailing fields, blank records, and the original EOF convention", () => {
  const rows = parseCsv("Name,First,Last\r\nAlice,,\r\nBob,,\r\n\r\n", ",");
  rows[1][0] = "Ann";
  assert.equal(serializeCsv(rows, ",", "\r\n"), "Name,First,Last\r\nAnn,,\r\nBob,,\r\n\r\n");
  assert.equal(serializeCsv([["a", null]], ";", "\n", {}, false), "a;");
  assert.deepEqual(parseCsv('a\n""', ","), [["a"], [""]]);
  assert.equal(serializeCsv([["a"], [""]], ",", "\n", {}, false), 'a\n""');
});

test("CSV saves use the formula even when its displayed result is numeric or missing", () => {
  const rows = [[5, 10, null]];
  const formulas = { B1: "A1*2", C1: '=CONCAT("x",A1)' };
  assert.deepEqual(parseCsv(serializeCsv(rows, ",", "\n", formulas), ","), [
    ["5", "=A1*2", '=CONCAT("x",A1)'],
  ]);
});

test("typed proposal values survive while keyboard input uses spreadsheet conventions", () => {
  for (const value of ["0012", "TRUE", "123", "=A1", 42, true, null]) {
    assert.deepEqual(editValue(value, null), { value, formula: null });
  }
  assert.deepEqual(editValue("0012"), { value: 12, formula: null });
  assert.deepEqual(editValue("=A1"), { value: null, formula: "A1" });
  assert.deepEqual(editValue(12, "=B1"), { value: 12, formula: "B1" });
});

test("proposal edits must fit the writable grid before expanding rows or columns", () => {
  assert.deepEqual(editableCellRef("GR20000"), { r: 19999, c: 199 });
  for (const address of ["A0", "A20001", "GS1", "A9999999999999999999999"]) {
    assert.equal(editableCellRef(address), null);
  }
});
