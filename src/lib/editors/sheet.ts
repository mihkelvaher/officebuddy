// Spreadsheet helpers: A1 refs, CSV parse/serialize, value parsing.
import type { CellValue } from "$lib/api";

export function colName(c: number): string {
  let s = "";
  c += 1;
  while (c > 0) {
    const m = (c - 1) % 26;
    s = String.fromCharCode(65 + m) + s;
    c = Math.floor((c - 1) / 26);
  }
  return s;
}

export function ref(r: number, c: number): string {
  return colName(c) + (r + 1);
}

export function parseRef(a1: string): { r: number; c: number } | null {
  const m = /^\$?([A-Za-z]{1,3})\$?(\d+)$/.exec(a1.trim());
  if (!m) return null;
  let c = 0;
  for (const ch of m[1].toUpperCase()) c = c * 26 + (ch.charCodeAt(0) - 64);
  return { r: parseInt(m[2], 10) - 1, c: c - 1 };
}

export function display(v: CellValue | undefined): string {
  if (v === null || v === undefined) return "";
  if (typeof v === "boolean") return v ? "TRUE" : "FALSE";
  if (typeof v === "number") {
    if (Number.isInteger(v)) return String(v);
    return String(Math.round(v * 1e10) / 1e10);
  }
  return v;
}

/** Interpret typed text: numbers, TRUE/FALSE, empty → null. */
export function parseInput(s: string): CellValue {
  if (s === "") return null;
  const t = s.trim();
  if (/^[-+]?(\d+\.?\d*|\.\d+)([eE][-+]?\d+)?$/.test(t)) return Number(t);
  if (/^true$/i.test(t)) return true;
  if (/^false$/i.test(t)) return false;
  return s;
}

export function detectDelimiter(text: string, ext: string): string {
  if (ext === "tsv") return "\t";
  const first = text.slice(0, 4000).split(/\r?\n/, 1)[0] ?? "";
  let best = ",";
  let bestN = -1;
  for (const d of [",", ";", "\t", "|"]) {
    let n = 0;
    let q = false;
    for (const ch of first) {
      if (ch === '"') q = !q;
      else if (!q && ch === d) n++;
    }
    if (n > bestN) {
      bestN = n;
      best = d;
    }
  }
  return best;
}

export function parseCsv(text: string, delim: string): string[][] {
  const rows: string[][] = [];
  let row: string[] = [];
  let field = "";
  let q = false;
  let i = 0;
  if (text.charCodeAt(0) === 0xfeff) i = 1;
  for (; i < text.length; i++) {
    const ch = text[i];
    if (q) {
      if (ch === '"') {
        if (text[i + 1] === '"') {
          field += '"';
          i++;
        } else q = false;
      } else field += ch;
    } else if (ch === '"' && field === "") q = true;
    else if (ch === delim) {
      row.push(field);
      field = "";
    } else if (ch === "\n" || ch === "\r") {
      if (ch === "\r" && text[i + 1] === "\n") i++;
      row.push(field);
      rows.push(row);
      row = [];
      field = "";
    } else field += ch;
  }
  if (field !== "" || row.length) {
    row.push(field);
    rows.push(row);
  }
  return rows;
}

export function serializeCsv(rows: CellValue[][], delim: string, eol = "\n"): string {
  // trim trailing empty rows/cols
  let last = rows.length - 1;
  while (last >= 0 && rows[last].every((v) => v === null || v === "")) last--;
  const out: string[] = [];
  for (let r = 0; r <= last; r++) {
    const row = rows[r];
    let end = row.length - 1;
    while (end >= 0 && (row[end] === null || row[end] === "")) end--;
    const cells: string[] = [];
    for (let c = 0; c <= end; c++) {
      const s = display(row[c]);
      cells.push(/["\r\n]/.test(s) || s.includes(delim) ? `"${s.replace(/"/g, '""')}"` : s);
    }
    out.push(cells.join(delim));
  }
  return out.join(eol) + (out.length ? eol : "");
}

export function toTsv(rows: CellValue[][], r0: number, c0: number, r1: number, c1: number): string {
  const lines: string[] = [];
  for (let r = r0; r <= r1; r++) {
    const cells: string[] = [];
    for (let c = c0; c <= c1; c++) cells.push(display(rows[r]?.[c]).replace(/[\t\n]/g, " "));
    lines.push(cells.join("\t"));
  }
  return lines.join("\n");
}

// ── tiny formula evaluator (display only) ──
// Recomputes simple formulas after an edit so totals don't look stale. Supports + - * / ^, unary minus,
// parentheses, numbers, "strings", A1 refs and ranges, and SUM/AVERAGE/MIN/MAX/COUNT/ROUND/ABS/IF.
// Anything else (other sheets, unknown functions) returns undefined and the stored value is kept.
type Val = number | string | boolean | null | Val[];

export function evalFormula(formula: string, get: (r: number, c: number) => CellValue): CellValue | undefined {
  const src = formula.replace(/^=/, "");
  const toks = src.match(/\s*("[^"]*"|\$?[A-Za-z]{1,3}\$?\d+(?::\$?[A-Za-z]{1,3}\$?\d+)?|[A-Za-z_][A-Za-z0-9_.]*(?=\()|\d+\.?\d*(?:[eE][-+]?\d+)?|\.\d+|<=|>=|<>|[-+*/^(),;<>=&])/gy);
  if (!toks || toks.join("").replace(/\s/g, "") !== src.replace(/\s/g, "")) return undefined;
  const ts = toks.map((t) => t.trim());
  let i = 0;
  const fail = (): never => {
    throw new Error("unsupported");
  };
  const num = (v: Val): number => {
    if (Array.isArray(v)) return fail();
    if (v === null || v === "") return 0;
    if (typeof v === "boolean") return v ? 1 : 0;
    if (typeof v === "number") return v;
    const n = Number(v);
    return isNaN(n) ? fail() : n;
  };
  const flat = (args: Val[]): Val[] => args.flatMap((a) => (Array.isArray(a) ? a : [a]));
  const nums = (args: Val[]) => flat(args).filter((v): v is number => typeof v === "number");
  const fns: Record<string, (a: Val[]) => Val> = {
    SUM: (a) => nums(a).reduce((s, n) => s + n, 0),
    AVERAGE: (a) => {
      const n = nums(a);
      return n.length ? n.reduce((s, x) => s + x, 0) / n.length : fail();
    },
    MIN: (a) => (nums(a).length ? Math.min(...nums(a)) : 0),
    MAX: (a) => (nums(a).length ? Math.max(...nums(a)) : 0),
    COUNT: (a) => nums(a).length,
    ABS: (a) => Math.abs(num(a[0])),
    ROUND: (a) => {
      const p = 10 ** num(a[1] ?? 0);
      return Math.round(num(a[0]) * p) / p;
    },
    IF: (a) => (num(a[0]) ? (a[1] ?? true) : (a[2] ?? false)),
  };
  const primary = (): Val => {
    const t = ts[i++];
    if (t === undefined) return fail();
    if (t === "(") {
      const v = compare();
      if (ts[i++] !== ")") fail();
      return v;
    }
    if (t === "-") return -num(power());
    if (t === "+") return num(power());
    if (t.startsWith('"')) return t.slice(1, -1);
    if (/^[\d.]/.test(t)) return Number(t);
    if (ts[i] === "(" && /^[A-Za-z_]/.test(t)) {
      const fn = fns[t.toUpperCase()];
      if (!fn) return fail();
      i++;
      const args: Val[] = [];
      if (ts[i] !== ")") {
        for (;;) {
          args.push(compare());
          if (ts[i] === "," || ts[i] === ";") i++;
          else break;
        }
      }
      if (ts[i++] !== ")") fail();
      return fn(args);
    }
    if (t.includes(":")) {
      const [a, b] = t.split(":").map(parseRef);
      if (!a || !b) return fail();
      const out: Val[] = [];
      for (let r = Math.min(a.r, b.r); r <= Math.max(a.r, b.r); r++)
        for (let c = Math.min(a.c, b.c); c <= Math.max(a.c, b.c); c++) out.push(get(r, c));
      return out;
    }
    const p = parseRef(t);
    if (p) return get(p.r, p.c);
    return fail();
  };
  const power = (): Val => {
    let v = primary();
    while (ts[i] === "^") {
      i++;
      v = num(v) ** num(primary());
    }
    return v;
  };
  const term = (): Val => {
    let v = power();
    while (ts[i] === "*" || ts[i] === "/") {
      const op = ts[i++];
      const r = num(power());
      v = op === "*" ? num(v) * r : r === 0 ? fail() : num(v) / r;
    }
    return v;
  };
  const sum = (): Val => {
    let v = term();
    while (ts[i] === "+" || ts[i] === "-" || ts[i] === "&") {
      const op = ts[i++];
      const r = term();
      v = op === "&" ? `${v ?? ""}${r ?? ""}` : op === "+" ? num(v) + num(r) : num(v) - num(r);
    }
    return v;
  };
  const compare = (): Val => {
    let v = sum();
    while (["<", ">", "=", "<=", ">=", "<>"].includes(ts[i])) {
      const op = ts[i++];
      const a = num(v);
      const b = num(sum());
      v = op === "<" ? a < b : op === ">" ? a > b : op === "=" ? a === b : op === "<=" ? a <= b : op === ">=" ? a >= b : a !== b;
    }
    return v;
  };
  try {
    const v = compare();
    if (i !== ts.length || Array.isArray(v)) return undefined;
    if (typeof v === "number" && !isFinite(v)) return undefined;
    return v;
  } catch {
    return undefined;
  }
}

/** Recompute every formula cell of a sheet in place (a few passes for chains). Display only. */
export function recalcSheet(sheet: { rows: CellValue[][]; formulas?: Record<string, string> }): void {
  const fs = Object.entries(sheet.formulas ?? {});
  if (!fs.length) return;
  const get = (r: number, c: number) => sheet.rows[r]?.[c] ?? null;
  for (let pass = 0; pass < 8; pass++) {
    let changed = false;
    for (const [a1, f] of fs) {
      const p = parseRef(a1);
      if (!p) continue;
      const v = evalFormula(f, get);
      if (v === undefined) continue;
      while (sheet.rows.length <= p.r) sheet.rows.push([]);
      const row = sheet.rows[p.r];
      while (row.length <= p.c) row.push(null);
      if (row[p.c] !== v) {
        row[p.c] = v;
        changed = true;
      }
    }
    if (!changed) break;
  }
}
