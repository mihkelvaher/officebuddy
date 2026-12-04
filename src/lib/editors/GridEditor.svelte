<script lang="ts">
  import { onMount, tick, untrack } from "svelte";
  import { SvelteMap } from "svelte/reactivity";
  import { readTextFile, readWorkbook, writeCells, writeTextFile, type CellChange, type CellValue, type Sheet } from "$lib/api";
  import { workspace, type EditorTab, type Locator } from "$lib/stores/workspace.svelte";
  import { ui } from "$lib/stores/ui.svelte";
  import { isEditable } from "./kinds";
  import { acknowledgeSavedCells, colName, detectDelimiter, display, editableCellRef, editValue, parseCsv, parseRef, recalcSheet, ref, serializeCsv, toTsv } from "./sheet";
  import { extOf, modKey } from "$lib/workbench/paths";
  import { fileMtime, isTooLarge, saveChecked } from "./fileSync";
  import TooLarge from "./TooLarge.svelte";
  import { countOccurrences } from "./pmText";
  import { t, tn } from "$lib/i18n";

  let { tab, active }: { tab: EditorTab; active: boolean } = $props();

  const ROW_H = 24;
  const COL_W = 112;
  const HDR_W = 52;
  const MAX_TEXT_ROWS = 2000;

  const ext = extOf(untrack(() => tab.path));
  const isCsv = ext === "csv" || ext === "tsv";
  const editable = isEditable(untrack(() => tab.path));

  let sheets = $state.raw<Sheet[]>([]);
  let version = $state(0); // bump after mutating sheets in place
  let si = $state(0);
  let loading = $state(true);
  let error = $state<string | null>(null);
  let delim = ",";
  let eol = "\n";
  let trailingNewline = true;
  const changes = new SvelteMap<string, CellChange>();
  let saving = false;
  /** disk mtime of the loaded / last saved file (sent as expectedMtime) */
  let mtime: number | null = null;

  let anchor = $state({ r: 0, c: 0 });
  let focus = $state({ r: 0, c: 0 });
  let editing = $state<{ r: number; c: number; value: string } | null>(null);
  let formulaDraft = $state<string | null>(null);

  let scroller = $state<HTMLDivElement>();
  let scrollTop = $state(0);
  let scrollLeft = $state(0);
  let viewW = $state(800);
  let viewH = $state(500);

  const sheet = $derived.by(() => {
    void version;
    return sheets[si];
  });
  const dataRows = $derived(sheet?.rows.length ?? 0);
  const dataCols = $derived.by(() => {
    void version;
    let m = 0;
    for (const r of sheet?.rows ?? []) if (r.length > m) m = r.length;
    return m;
  });
  const nRows = $derived(Math.max(dataRows + 50, 100));
  const nCols = $derived(Math.max(dataCols + 5, 26));
  const r0 = $derived(Math.max(0, Math.floor(scrollTop / ROW_H) - 2));
  const r1 = $derived(Math.min(nRows - 1, Math.ceil((scrollTop + viewH) / ROW_H) + 2));
  const c0 = $derived(Math.max(0, Math.floor(scrollLeft / COL_W) - 1));
  const c1 = $derived(Math.min(nCols - 1, Math.ceil((scrollLeft + viewW) / COL_W) + 1));
  const rowIdx = $derived(Array.from({ length: Math.max(0, r1 - r0 + 1) }, (_, i) => r0 + i));
  const colIdx = $derived(Array.from({ length: Math.max(0, c1 - c0 + 1) }, (_, i) => c0 + i));
  const sel = $derived({
    r0: Math.min(anchor.r, focus.r),
    r1: Math.max(anchor.r, focus.r),
    c0: Math.min(anchor.c, focus.c),
    c1: Math.max(anchor.c, focus.c),
  });

  function cellValue(r: number, c: number): CellValue {
    return sheet?.rows[r]?.[c] ?? null;
  }
  function formulaOf(r: number, c: number): string | undefined {
    return sheet?.formulas?.[ref(r, c)];
  }
  function shown(r: number, c: number): string {
    void version;
    const v = cellValue(r, c);
    if (v === null) {
      const f = formulaOf(r, c);
      if (f) return f.startsWith("=") ? f : "=" + f;
    }
    return display(v);
  }
  function rawInput(r: number, c: number): string {
    const f = formulaOf(r, c);
    if (f) return f.startsWith("=") ? f : "=" + f;
    return display(cellValue(r, c));
  }
  const focusInput = $derived.by(() => {
    void version;
    return sheet ? rawInput(focus.r, focus.c) : "";
  });

  // ── load / save ──
  async function load() {
    loading = true;
    error = null;
    try {
      if (isCsv) {
        const f = await readTextFile(tab.path);
        mtime = f.mtime;
        delim = detectDelimiter(f.text, ext);
        eol = f.text.match(/\r\n|\r|\n/)?.[0] ?? "\n";
        trailingNewline = !f.text || /[\r\n]$/.test(f.text);
        const rows = parseCsv(f.text, delim).map((r) => r.map((v) => (v === "" ? null : (v as CellValue))));
        sheets = [{ name: tab.name.replace(/\.[^.]+$/, ""), rows, formulas: {} }];
      } else {
        const mt = await fileMtime(tab.path);
        const wb = await readWorkbook(tab.path);
        mtime = mt;
        sheets = wb.sheets.length ? wb.sheets : [{ name: "Sheet1", rows: [], formulas: {} }];
        // Saved workbooks may carry stale cached results (we set fullCalcOnLoad instead of
        // recomputing); refresh the formulas we can evaluate, keep cached values for the rest.
        for (const sh of sheets) recalcSheet(sh);
      }
      changes.clear();
      editing = null;
      formulaDraft = null;
      si = Math.min(si, sheets.length - 1);
      version++;
    } catch (e) {
      error = String(e);
    }
    loading = false;
  }

  function hasDraft() {
    return (editing !== null && editing.value !== rawInput(editing.r, editing.c)) ||
      (formulaDraft !== null && formulaDraft !== focusInput);
  }

  $effect(() => {
    const dirty = changes.size > 0 || hasDraft();
    untrack(() => workspace.setDirty(tab.id, dirty));
  });

  async function save(): Promise<boolean> {
    if (saving || loading) return false;
    if (!editable) {
      ui.toast(t("editor.grid.viewOnlyKind"));
      return false;
    }
    if (editing) commitEdit(0, 0);
    // a value typed in the formula bar that was not confirmed yet (Ctrl+S straight from the bar)
    if (formulaDraft !== null && formulaDraft !== focusInput) setCell(si, focus.r, focus.c, formulaDraft);
    formulaDraft = null;
    if (!changes.size) return true;
    const batch = new Map(changes);
    const path = tab.path;
    saving = true;
    try {
      let write: (exp: number | null) => Promise<number>;
      if (isCsv) {
        const { rows, formulas } = sheets[0];
        const text = serializeCsv(rows, delim, eol, formulas, trailingNewline);
        write = (exp) => writeTextFile(path, text, exp);
      } else {
        const list = [...batch.values()];
        write = (exp) => writeCells(path, list, exp);
      }
      const result = await saveChecked(tab.name, mtime, write);
      if (!result.ok) {
        if (result.reload) await load();
        return false;
      }
      mtime = result.mtime;
      const clean = acknowledgeSavedCells(changes, batch) && !hasDraft();
      workspace.setDirty(tab.id, !clean);
      return clean;
    } finally {
      saving = false;
    }
  }

  // ── mutation ──
  function setCell(sheetIdx: number, r: number, c: number, input: string | CellValue, formula?: string | null): void {
    const sh = sheets[sheetIdx];
    while (sh.rows.length <= r) sh.rows.push([]);
    const row = sh.rows[r];
    while (row.length <= c) row.push(null);
    const a1 = ref(r, c);
    const { value, formula: f } = editValue(input, formula);
    row[c] = value;
    if (!sh.formulas) sh.formulas = {};
    if (f) sh.formulas[a1] = f;
    else delete sh.formulas[a1];
    changes.set(`${sh.name}!${a1}`, { sheet: sh.name, cell: a1, value, formula: f });
    recalcSheet(sh);
    version++;
    workspace.setDirty(tab.id, true);
  }

  function startEdit(initial?: string) {
    if (!editable) {
      ui.toast(t("editor.grid.viewOnly"));
      return;
    }
    editing = { r: focus.r, c: focus.c, value: initial ?? rawInput(focus.r, focus.c) };
  }
  function commitEdit(dr: number, dc: number) {
    const ed = editing;
    if (!ed) return;
    editing = null;
    if (ed.value !== rawInput(ed.r, ed.c)) setCell(si, ed.r, ed.c, ed.value);
    moveTo(ed.r + dr, ed.c + dc, false);
    scroller?.focus();
  }
  function cancelEdit() {
    editing = null;
    scroller?.focus();
  }

  function moveTo(r: number, c: number, extend: boolean) {
    r = Math.max(0, Math.min(nRows - 1, r));
    c = Math.max(0, Math.min(nCols - 1, c));
    focus = { r, c };
    if (!extend) anchor = { r, c };
    formulaDraft = null;
    ensureVisible(r, c);
    reportSel();
  }
  function ensureVisible(r: number, c: number) {
    if (!scroller) return;
    const top = r * ROW_H;
    const left = c * COL_W;
    if (top < scroller.scrollTop) scroller.scrollTop = top;
    else if (top + ROW_H > scroller.scrollTop + scroller.clientHeight) scroller.scrollTop = top + ROW_H - scroller.clientHeight;
    if (left < scroller.scrollLeft) scroller.scrollLeft = left;
    else if (left + COL_W > scroller.scrollLeft + scroller.clientWidth) scroller.scrollLeft = left + COL_W - scroller.clientWidth;
  }

  function rangeLabel() {
    const a = ref(sel.r0, sel.c0);
    const b = ref(sel.r1, sel.c1);
    const rng = a === b ? a : `${a}:${b}`;
    return isCsv ? rng : `${sheet?.name}!${rng}`;
  }
  function reportSel() {
    if (!sheet) return;
    const cells = (sel.r1 - sel.r0 + 1) * (sel.c1 - sel.c0 + 1);
    if (active) ui.cursorInfo = `${rangeLabel()}${cells > 1 ? " " + tn("editor.grid.cells", cells) : ""}`;
    const text = toTsv(sheet.rows, sel.r0, sel.c0, Math.min(sel.r1, dataRows - 1), Math.min(sel.c1, Math.max(0, dataCols - 1)));
    // a single cell is just the cursor position; only a real range becomes chat context
    if (cells < 2 || !text.trim()) {
      workspace.reportSelection(null);
      return;
    }
    workspace.reportSelection({ kind: "selection", path: tab.path, text, label: `${tab.name}: ${rangeLabel()}` });
  }

  // ── events ──
  function cellDown(e: MouseEvent, r: number, c: number) {
    if (e.button !== 0) return;
    if (editing) commitEdit(0, 0);
    moveTo(r, c, e.shiftKey);
    scroller?.focus();
    const move = (ev: MouseEvent) => {
      const el = (document.elementFromPoint(ev.clientX, ev.clientY) as HTMLElement | null)?.closest<HTMLElement>("[data-rc]");
      if (!el) return;
      const [rr, cc] = el.dataset.rc!.split(",").map(Number);
      if (rr !== focus.r || cc !== focus.c) {
        focus = { r: rr, c: cc };
        reportSel();
      }
    };
    const up = () => {
      window.removeEventListener("mousemove", move);
      window.removeEventListener("mouseup", up);
    };
    window.addEventListener("mousemove", move);
    window.addEventListener("mouseup", up);
  }

  function selectCol(e: MouseEvent, c: number) {
    if (e.shiftKey) anchor = { r: 0, c: anchor.c };
    else anchor = { r: 0, c };
    focus = { r: Math.max(dataRows - 1, 0), c };
    reportSel();
  }
  function selectRow(e: MouseEvent, r: number) {
    if (e.shiftKey) anchor = { r: anchor.r, c: 0 };
    else anchor = { r, c: 0 };
    focus = { r, c: Math.max(dataCols - 1, 0) };
    reportSel();
  }

  function onKey(e: KeyboardEvent) {
    if (editing) return;
    const mod = modKey(e);
    const { r, c } = focus;
    switch (e.key) {
      case "ArrowDown":
        e.preventDefault();
        return moveTo(mod ? dataRows - 1 : r + 1, c, e.shiftKey);
      case "ArrowUp":
        e.preventDefault();
        return moveTo(mod ? 0 : r - 1, c, e.shiftKey);
      case "ArrowRight":
        e.preventDefault();
        return moveTo(r, mod ? dataCols - 1 : c + 1, e.shiftKey);
      case "ArrowLeft":
        e.preventDefault();
        return moveTo(r, mod ? 0 : c - 1, e.shiftKey);
      case "Tab":
        e.preventDefault();
        return moveTo(r, c + (e.shiftKey ? -1 : 1), false);
      case "PageDown":
        e.preventDefault();
        return moveTo(r + Math.floor(viewH / ROW_H), c, e.shiftKey);
      case "PageUp":
        e.preventDefault();
        return moveTo(r - Math.floor(viewH / ROW_H), c, e.shiftKey);
      case "Home":
        e.preventDefault();
        return moveTo(mod ? 0 : r, 0, e.shiftKey);
      case "Enter":
      case "F2":
        e.preventDefault();
        return startEdit();
      case "Delete":
      case "Backspace":
        e.preventDefault();
        if (!editable) return;
        for (let rr = sel.r0; rr <= Math.min(sel.r1, dataRows - 1); rr++)
          for (let cc = sel.c0; cc <= sel.c1; cc++) if (cellValue(rr, cc) !== null || formulaOf(rr, cc)) setCell(si, rr, cc, null, null);
        reportSel();
        return;
    }
    if (mod && e.key.toLowerCase() === "c") {
      e.preventDefault();
      void navigator.clipboard?.writeText(toTsv(sheet?.rows ?? [], sel.r0, sel.c0, sel.r1, sel.c1));
      return;
    }
    if (mod && e.key.toLowerCase() === "v") {
      e.preventDefault();
      if (!editable) return;
      navigator.clipboard?.readText().then((t) => {
        const lines = t.replace(/\r?\n$/, "").split(/\r?\n/);
        lines.forEach((ln, i) => ln.split("\t").forEach((v, j) => setCell(si, focus.r + i, focus.c + j, v)));
        reportSel();
      });
      return;
    }
    if (mod && e.key.toLowerCase() === "a") {
      e.preventDefault();
      anchor = { r: 0, c: 0 };
      focus = { r: Math.max(0, dataRows - 1), c: Math.max(0, dataCols - 1) };
      reportSel();
      return;
    }
    if (e.key.length === 1 && !mod && !e.altKey) {
      e.preventDefault();
      startEdit(e.key);
    }
  }

  function editAction(node: HTMLInputElement) {
    node.focus();
    const n = node.value.length;
    node.setSelectionRange(n, n);
  }
  function editKey(e: KeyboardEvent) {
    // app shortcuts (Ctrl+S save, Ctrl+W close, …) take the typed value first instead of being swallowed
    if (modKey(e) && e.key.length === 1 && !["a", "c", "v", "x", "y", "z"].includes(e.key.toLowerCase())) {
      commitEdit(0, 0);
      return;
    }
    e.stopPropagation();
    if (e.key === "Enter") {
      e.preventDefault();
      commitEdit(e.shiftKey ? -1 : 1, 0);
    } else if (e.key === "Tab") {
      e.preventDefault();
      commitEdit(0, e.shiftKey ? -1 : 1);
    } else if (e.key === "Escape") {
      e.preventDefault();
      cancelEdit();
    }
  }

  function formulaKey(e: KeyboardEvent) {
    if (e.key === "Enter") {
      e.preventDefault();
      if (formulaDraft !== null && formulaDraft !== focusInput) setCell(si, focus.r, focus.c, formulaDraft);
      formulaDraft = null;
      moveTo(focus.r + 1, focus.c, false);
      scroller?.focus();
    } else if (e.key === "Escape") {
      formulaDraft = null;
      scroller?.focus();
    }
  }

  function switchSheet(i: number) {
    if (editing) commitEdit(0, 0);
    si = i;
    anchor = { r: 0, c: 0 };
    focus = { r: 0, c: 0 };
    if (scroller) {
      scroller.scrollTop = 0;
      scroller.scrollLeft = 0;
    }
    reportSel();
  }

  // ── text for the assistant ──
  function getText(): string {
    const parts: string[] = [];
    for (const sh of sheets) {
      let cols = 0;
      for (const r of sh.rows) cols = Math.max(cols, r.length);
      const lines = [`## Sheet: ${sh.name}`, ["", ...Array.from({ length: cols }, (_, i) => colName(i))].join("\t")];
      const n = Math.min(sh.rows.length, MAX_TEXT_ROWS);
      for (let r = 0; r < n; r++) {
        const row = sh.rows[r];
        if (!row.length || row.every((v) => v === null)) continue;
        lines.push([String(r + 1), ...Array.from({ length: cols }, (_, c) => display(row[c]).replace(/[\t\n]/g, " "))].join("\t"));
      }
      if (sh.rows.length > n) lines.push(`… (${sh.rows.length - n} more rows not shown)`);
      parts.push(lines.join("\n"));
    }
    return parts.join("\n\n");
  }

  function reveal(loc: Locator) {
    const name = typeof loc.sheet === "string" ? loc.sheet : null;
    if (name) {
      const i = sheets.findIndex((s) => s.name === name);
      if (i >= 0 && i !== si) switchSheet(i);
    }
    const cell = typeof loc.cell === "string" ? parseRef(loc.cell) : null;
    if (cell) tick().then(() => moveTo(cell.r, cell.c, false));
    else if (typeof loc.row === "number") tick().then(() => moveTo(Number(loc.row) - 1, 0, false));
  }

  onMount(() => {
    let unregister: (() => void) | null = null;
    const ro = new ResizeObserver(() => {
      if (scroller) {
        viewW = scroller.clientWidth;
        viewH = scroller.clientHeight;
      }
    });
    let disposed = false;
    load().then(() => {
      if (error || disposed) return; // tab closed while loading
      unregister = workspace.register(tab.id, {
        getText,
        applyCell(ch) {
          let i = sheets.findIndex((s) => s.name === ch.sheet);
          if (i < 0 && isCsv) i = 0;
          const p = editableCellRef(ch.cell);
          if (!editable || i < 0 || !p) return false;
          setCell(i, p.r, p.c, ch.value, ch.formula ?? null);
          return true;
        },
        applyEdit(oldText, newText) {
          // plain text edit: only when exactly one cell contains the text, exactly once
          if (!oldText) return false;
          let hit: { i: number; r: number; c: number; s: string } | null = null;
          let n = 0;
          for (let i = 0; i < sheets.length; i++) {
            const rows = sheets[i].rows;
            for (let r = 0; r < rows.length; r++)
              for (let c = 0; c < rows[r].length; c++) {
                const s = display(rows[r][c]);
                const k = countOccurrences(s, oldText);
                if (!k) continue;
                n += k;
                if (n > 1) return false;
                hit = { i, r, c, s };
              }
          }
          if (!hit) return false;
          setCell(hit.i, hit.r, hit.c, hit.s.replace(oldText, () => newText), null);
          return true;
        },
        reveal,
        save,
        reload: load,
        focus: () => scroller?.focus(),
      });
      tick().then(() => scroller && ro.observe(scroller));
    });
    return () => {
      disposed = true;
      unregister?.();
      ro.disconnect();
    };
  });

  $effect(() => {
    if (active && sheet) queueMicrotask(reportSel);
  });
</script>

<div class="grid-editor">
  {#if error && isTooLarge(error)}
    <TooLarge {tab} />
  {:else if error}
    <div class="msg">{t("editor.grid.err.open", { error })}</div>
  {:else if loading}
    <div class="msg muted">{t("editor.opening")}</div>
  {:else}
    <div class="fbar">
      <span class="ref">{ref(focus.r, focus.c)}</span>
      <span class="fx">fx</span>
      <input
        class="finput"
        value={formulaDraft ?? focusInput}
        readonly={!editable}
        oninput={(e) => (formulaDraft = (e.target as HTMLInputElement).value)}
        onkeydown={formulaKey}
        onblur={() => {
          if (formulaDraft !== null && formulaDraft !== focusInput) setCell(si, focus.r, focus.c, formulaDraft);
          formulaDraft = null;
        }}
        spellcheck="false"
      />
      {#if !editable}<span class="ro">{t("editor.viewOnly")}</span>{/if}
    </div>
    <div class="grid" style="--hw:{HDR_W}px;--rh:{ROW_H}px;--cw:{COL_W}px">
      <div class="corner"></div>
      <div class="colhdr">
        <div class="inner" style="transform:translateX({-scrollLeft}px)">
          {#each colIdx as c (c)}
            <!-- svelte-ignore a11y_click_events_have_key_events -->
            <!-- svelte-ignore a11y_no_static_element_interactions -->
            <div class="ch" class:hl={c >= sel.c0 && c <= sel.c1} style="left:{c * COL_W}px" onclick={(e) => selectCol(e, c)}>
              {colName(c)}
            </div>
          {/each}
        </div>
      </div>
      <div class="rowhdr">
        <div class="inner" style="transform:translateY({-scrollTop}px)">
          {#each rowIdx as r (r)}
            <!-- svelte-ignore a11y_click_events_have_key_events -->
            <!-- svelte-ignore a11y_no_static_element_interactions -->
            <div class="rh" class:hl={r >= sel.r0 && r <= sel.r1} style="top:{r * ROW_H}px" onclick={(e) => selectRow(e, r)}>
              {r + 1}
            </div>
          {/each}
        </div>
      </div>
      <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
      <div
        class="cells"
        tabindex="0"
        role="grid"
        bind:this={scroller}
        onscroll={() => {
          scrollTop = scroller!.scrollTop;
          scrollLeft = scroller!.scrollLeft;
        }}
        onkeydown={onKey}
      >
        <div class="spacer" style="width:{nCols * COL_W}px;height:{nRows * ROW_H}px">
          {#each rowIdx as r (r)}
            {#each colIdx as c (c)}
              {@const txt = shown(r, c)}
              <!-- svelte-ignore a11y_no_static_element_interactions -->
              <div
                class="cell"
                class:num={typeof cellValue(r, c) === "number"}
                class:insel={r >= sel.r0 && r <= sel.r1 && c >= sel.c0 && c <= sel.c1}
                class:focus={r === focus.r && c === focus.c}
                data-rc="{r},{c}"
                style="top:{r * ROW_H}px;left:{c * COL_W}px"
                title={txt.length > 14 ? txt : undefined}
                onmousedown={(e) => cellDown(e, r, c)}
                ondblclick={() => startEdit()}
              >
                {txt}
              </div>
            {/each}
          {/each}
          {#if editing}
            <input
              class="cell-edit"
              style="top:{editing.r * ROW_H}px;left:{editing.c * COL_W}px"
              bind:value={editing.value}
              onkeydown={editKey}
              onblur={() => commitEdit(0, 0)}
              use:editAction
              spellcheck="false"
            />
          {/if}
        </div>
      </div>
    </div>
    {#if sheets.length > 1 || !isCsv}
      <div class="sheets">
        {#each sheets as s, i}
          <button class="sheet-tab" class:active={i === si} onclick={() => switchSheet(i)}>{s.name}</button>
        {/each}
      </div>
    {/if}
  {/if}
</div>

<style>
  .grid-editor {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .msg {
    padding: 20px;
  }
  .fbar {
    flex: none;
    display: flex;
    align-items: center;
    gap: 8px;
    height: 32px;
    padding: 0 10px;
    border-bottom: 1px solid var(--border);
  }
  .ref {
    width: 70px;
    font-family: var(--font-mono);
    font-size: 12px;
    color: var(--fg-2);
  }
  .fx {
    font-style: italic;
    color: var(--fg-2);
    font-family: Georgia, serif;
  }
  .finput {
    flex: 1;
    height: 24px;
    border: 1px solid transparent;
    border-radius: 4px;
    background: transparent;
    padding: 0 6px;
    outline: none;
    font-family: var(--font-mono);
    font-size: 12.5px;
  }
  .finput:focus {
    border-color: var(--accent);
    background: var(--bg);
  }
  .ro {
    font-size: 11px;
    color: var(--fg-2);
    border: 1px solid var(--border);
    border-radius: 10px;
    padding: 1px 8px;
  }
  .grid {
    flex: 1;
    min-height: 0;
    display: grid;
    grid-template-columns: var(--hw) 1fr;
    grid-template-rows: var(--rh) 1fr;
    font-size: 12.5px;
  }
  .corner {
    background: var(--bg-2);
    border-right: 1px solid var(--border);
    border-bottom: 1px solid var(--border);
  }
  .colhdr,
  .rowhdr {
    overflow: hidden;
    position: relative;
    background: var(--bg-2);
    color: var(--fg-2);
  }
  .colhdr {
    border-bottom: 1px solid var(--border);
  }
  .rowhdr {
    border-right: 1px solid var(--border);
  }
  .inner {
    position: absolute;
    left: 0;
    top: 0;
  }
  .ch,
  .rh {
    position: absolute;
    display: flex;
    align-items: center;
    justify-content: center;
    font-size: 11.5px;
  }
  .ch {
    top: 0;
    width: var(--cw);
    height: var(--rh);
    border-right: 1px solid var(--border);
  }
  .rh {
    left: 0;
    width: var(--hw);
    height: var(--rh);
    border-bottom: 1px solid var(--border);
  }
  .ch.hl,
  .rh.hl {
    background: var(--accent-soft);
    color: var(--fg);
  }
  .cells {
    overflow: auto;
    position: relative;
    outline: none;
  }
  .spacer {
    position: relative;
  }
  .cell {
    position: absolute;
    width: var(--cw);
    height: var(--rh);
    line-height: calc(var(--rh) - 1px);
    padding: 0 6px;
    border-right: 1px solid color-mix(in srgb, var(--border) 70%, transparent);
    border-bottom: 1px solid color-mix(in srgb, var(--border) 70%, transparent);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .cell.num {
    text-align: right;
    font-variant-numeric: tabular-nums;
  }
  .cell.insel {
    background: var(--accent-soft);
  }
  .cell.focus {
    box-shadow: inset 0 0 0 2px var(--accent);
    background: var(--bg);
  }
  .cell-edit {
    position: absolute;
    z-index: 2;
    width: calc(var(--cw) * 2);
    height: var(--rh);
    padding: 0 5px;
    border: 2px solid var(--accent);
    outline: none;
    background: var(--bg);
    box-shadow: var(--shadow);
  }
  .sheets {
    flex: none;
    display: flex;
    gap: 2px;
    height: 30px;
    padding: 0 8px;
    border-top: 1px solid var(--border);
    background: var(--bg-2);
    overflow-x: auto;
  }
  .sheet-tab {
    border: none;
    background: transparent;
    padding: 0 14px;
    color: var(--fg-2);
    border-bottom: 2px solid transparent;
  }
  .sheet-tab:hover {
    color: var(--fg);
  }
  .sheet-tab.active {
    color: var(--fg);
    background: var(--bg);
    border-bottom-color: var(--accent);
    font-weight: 500;
  }
</style>
