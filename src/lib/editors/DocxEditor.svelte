<script lang="ts">
  // Word editor on @docx-editor.dev/core (Apache-2.0). The engine edits the .docx XML tree
  // directly and saves it back losslessly: headers, pictures, fields, tracked changes and other
  // parts it does not model are carried through untouched.
  import { onMount } from "svelte";
  import {
    acceptedTextRanges,
    createDocxEditor,
    runToolbarCommand,
    textOffsetFromAccepted,
    toolbarCommandState,
    type ChromeSlotId,
    type DocxEditorInstance,
    type EditorCommand,
  } from "@docx-editor.dev/core";
  import "@docx-editor.dev/core/styles/editor.css";
  import { openWithOs, readBinaryFile, writeBinaryFile } from "$lib/api";
  import { workspace, type EditorTab } from "$lib/stores/workspace.svelte";
  import { ui } from "$lib/stores/ui.svelte";
  import Icon from "$lib/workbench/Icon.svelte";
  import { docText, findFirst, planEdit, toParas, wordCount, type AccPoint, type Para } from "./docxText";
  import { readDocxParagraphs } from "./docxInspect";
  import { docxFonts } from "./docxFonts";
  import { attachDocxSpell } from "./docxSpell";
  import { printDocx } from "./docxPrint";
  import { markdownToHtml } from "./markdownHtml";
  import ReviewCards from "./ReviewCards.svelte";
  import { proposals } from "$lib/stores/proposals.svelte";
  import type { EditHunk, EditProposal } from "$lib/api";
  import { fileMtime, isTooLarge, saveChecked } from "./fileSync";
  import TooLarge from "./TooLarge.svelte";
  import { i18n, t, tn } from "$lib/i18n";

  let { tab, active }: { tab: EditorTab; active: boolean } = $props();

  // Fonts with Word's character widths, so line and page breaks match Word (see docxFonts.ts).
  const fonts = docxFonts();

  let host = $state<HTMLDivElement>();
  let rootEl = $state<HTMLDivElement>();
  let surfaceEl = $state<HTMLDivElement>();
  /** bumped whenever the document changes (review cards and marks follow) */
  let layoutN = $state(0);
  let editor = $state.raw<DocxEditorInstance | null>(null);
  let loading = $state(true);
  /** TOO_LARGE or a read error */
  let error = $state<string | null>(null);
  /** the engine could not open the file: its text, read-only (null = text unavailable) */
  let fallback = $state<string[] | null | undefined>(undefined);
  /** disk mtime of the loaded / last saved file (sent as expectedMtime) */
  let mtime: number | null = null;
  let saving = $state(false);
  let tickN = $state(0); // toolbar refresh
  /** bumped on every document edit; a save only marks the tab clean if nothing changed meanwhile */
  let revision = 0;
  let savedRevision = 0;
  let words = 0;
  let wordsAt = -1;
  const unsubs: (() => void)[] = [];

  const STYLES = [
    { id: "Normal", label: () => t("editor.docx.normal") },
    { id: "Heading1", label: () => t("editor.docx.heading", { n: 1 }) },
    { id: "Heading2", label: () => t("editor.docx.heading", { n: 2 }) },
    { id: "Heading3", label: () => t("editor.docx.heading", { n: 3 }) },
  ];

  function slot(id: ChromeSlotId) {
    void tickN;
    return editor ? toolbarCommandState(editor, id) : { enabled: false, active: false, disabledReason: null };
  }
  function run(id: ChromeSlotId) {
    if (!editor) return;
    runToolbarCommand(editor, id);
    tickN++;
  }
  const styleId = $derived.by(() => {
    void tickN;
    return editor?.getSelectionFormatting()?.styleId ?? "Normal";
  });
  const knownStyles = $derived.by(() => {
    void tickN;
    const ids = new Set((editor?.getDocumentStyles() ?? []).map((s) => s.styleId));
    return STYLES.filter((s) => ids.has(s.id) || s.id === "Normal");
  });

  /** Wait for the engine to finish opening; throws when it refused the file. */
  async function opened(ed: DocxEditorInstance) {
    for (let i = 0; i < 600; i++) {
      const s = ed.snapshot();
      if (s.openFailure || s.parseError) throw new Error(s.parseError ?? s.openFailure?.reason ?? "open failed");
      if (!s.isLoading && !s.isOpening) return;
      await new Promise((r) => setTimeout(r, 50));
    }
  }

  function destroyEditor() {
    unsubs.splice(0).forEach((u) => u());
    editor?.destroy();
    editor = null;
  }

  async function load() {
    loading = true;
    error = null;
    fallback = undefined;
    let bytes: Uint8Array;
    try {
      // mtime first: if the file changes while we read it, the next save reports a conflict instead of overwriting
      mtime = await fileMtime(tab.path);
      bytes = await readBinaryFile(tab.path);
    } catch (e) {
      error = String(e);
      loading = false;
      return;
    }
    try {
      destroyEditor();
      const ed = createDocxEditor({
        container: host!,
        document: bytes,
        mode: "edit",
        author: "OfficeBuddy",
        locale: i18n.locale,
        zoomMode: "auto",
        fonts,
        onFontError: (e) => console.warn("docx font", e),
      });
      editor = ed;
      if (import.meta.env.DEV) (window as unknown as { __obDocxEditor?: unknown }).__obDocxEditor = ed;
      unsubs.push(
        ed.on("change", (c) => {
          layoutN++;
          if (c.source) return; // load / refresh / recovery
          revision++;
          workspace.setDirty(tab.id, revision !== savedRevision);
          tickN++;
        }),
        ed.on("selectionChange", () => {
          tickN++;
          reportSel();
        }),
        ed.on("error", (e) => console.warn("docx editor", e)),
      );
      await opened(ed);
      unsubs.push(attachDocxSpell(ed, host!)); // Estonian spell checking (docxSpell.ts)
      revision = savedRevision = 0;
      workspace.setDirty(tab.id, false);
    } catch (e) {
      console.warn("docx open failed", e);
      destroyEditor();
      // A file the engine refuses still shows its text, read-only.
      fallback = await readDocxParagraphs(tab.path).catch(() => null);
      workspace.setDirty(tab.id, false);
      if (active) ui.cursorInfo = "";
    }
    loading = false;
  }

  function paras(): Para[] {
    return editor ? toParas(editor.getParagraphs()) : [];
  }

  function reportSel() {
    if (!editor) return;
    const text = editor.query({ type: "selectedText" }) ?? "";
    if (active) {
      if (wordsAt !== revision) {
        words = wordCount(docText(paras()));
        wordsAt = revision;
      }
      ui.cursorInfo = text ? tn("editor.docx.wordsSelected", words, { sel: wordCount(text) }) : tn("editor.docx.words", words);
    }
    if (!text.trim()) {
      workspace.reportSelection(null);
      return;
    }
    const preview = text.replace(/\s+/g, " ").trim();
    workspace.reportSelection({
      kind: "selection",
      path: tab.path,
      text,
      label: `${tab.name}: “${preview.length > 30 ? preview.slice(0, 30) + "…" : preview}”`,
    });
  }

  async function save(): Promise<boolean> {
    if (!editor || saving || loading) return false;
    const at = revision;
    saving = true;
    try {
      const bytes = new Uint8Array(await editor.save());
      // the backend takes a version snapshot of the file before it overwrites it
      const result = await saveChecked(tab.name, mtime, (exp) => writeBinaryFile(tab.path, bytes, exp));
      if (!result.ok) {
        if (result.reload) await load();
        return false;
      }
      mtime = result.mtime;
      savedRevision = at;
      workspace.setDirty(tab.id, revision !== savedRevision);
      return revision === savedRevision;
    } catch (e) {
      ui.error(t("editor.err.save"), e);
      return false;
    } finally {
      saving = false;
    }
  }

  /** Engine text position (model text, with tracked deletions) for an accepted-text point. */
  function textPos(p: AccPoint) {
    const para = editor!.getParagraphText(p.blockId);
    return para ? { blockId: p.blockId, offset: textOffsetFromAccepted(para, p.offset) } : null;
  }

  /**
   * Apply an AI hunk. Only the part that differs is replaced, so the runs around it keep their
   * formatting. false (the UI says "couldn't apply") when oldText is missing or ambiguous, or the
   * change would delete a picture or other object.
   */
  function applyEdit(oldText: string, newText: string): boolean {
    if (!editor) return false;
    const ps = paras();
    const plan = planEdit(ps, oldText, newText);
    if (!plan) return false;
    if (plan.kind === "noop") return true;
    if (plan.kind === "inline") {
      const acc = ps.find((p) => p.id === plan.blockId)!.acc;
      const r = editor.exec({
        type: "replaceAcceptedText",
        match: { blockId: plan.blockId, start: plan.start, length: plan.length, expectedText: acc.slice(plan.start, plan.start + plan.length) },
        text: plan.text,
      });
      if (!r.ok) console.warn("docx edit refused", r.code, r.reason);
      return r.ok;
    }
    // Across paragraphs or with new paragraphs: select the range and paste the new text as plain
    // text (a paragraph per line), as a user would.
    const anchor = textPos(plan.from);
    const head = textPos(plan.to);
    if (!anchor || !head) return false;
    const sel = editor.exec({ type: "setSelection", range: { anchor, head } });
    if (!sel.ok) return false;
    // deleteText without a target deletes the selection (the engine refuses other targets here)
    const r = plan.text
      ? editor.exec({ type: "pasteWithoutFormatting", text: plan.text })
      : editor.exec({ type: "deleteText" } as unknown as EditorCommand);
    if (!r.ok) console.warn("docx edit refused", r.code, r.reason);
    return r.ok;
  }

  /**
   * Add the assistant's Markdown at the start or end of the document as formatted text
   * (headings, bold, lists, tables), through the engine's rich paste.
   */
  function insertText(markdown: string, at: "start" | "end"): boolean {
    if (!editor) return false;
    const ps = paras();
    if (!ps.length) return false;
    const p = at === "start" ? ps[0] : ps[ps.length - 1];
    const pos = textPos({ blockId: p.id, offset: at === "start" ? 0 : p.accLen });
    if (!pos) return false;
    if (!editor.exec({ type: "setSelection", range: { anchor: pos, head: pos } }).ok) return false;
    let html = markdownToHtml(markdown);
    let text = markdown;
    // The first pasted block joins the paragraph at the caret: start new paragraphs instead of
    // gluing the text onto existing text.
    const emptyDoc = ps.length === 1 && !p.text.trim();
    if (!emptyDoc && at === "end") {
      html = "<p></p>" + html;
      text = "\n" + text;
    } else if (!emptyDoc) {
      html += "<p></p>";
      text += "\n";
    }
    const r = editor.exec({ type: "paste", text, html });
    if (!r.ok) console.warn("docx insert refused", r.code, r.reason);
    return r.ok;
  }

  // ── the assistant's pending changes, shown in the document ──
  const REVIEW_SET = "ob-review";
  const reviewList = $derived(proposals.forPath(tab.path));

  /** Paragraph where a change is (the last one it touches; first / last for added text). */
  function hunkParagraph(h: EditHunk, ps: Para[]): string | null {
    if (!ps.length) return null;
    if (h.insert) return (h.insert === "start" ? ps[0] : ps[ps.length - 1]).id;
    if (!h.oldText) return null;
    const m = findFirst(ps, h.oldText);
    return m ? ps[m.parts[m.parts.length - 1].para].id : null;
  }

  /** Where a change is on screen (client coordinates), or null when its page is not painted. */
  function locateHunk(h: EditHunk): DOMRect | null {
    if (!editor || !host) return null;
    const id = hunkParagraph(h, paras());
    if (!id) return null;
    let r: DOMRect | null = null;
    for (const el of host.querySelectorAll<HTMLElement>(`[data-paragraph-id="${CSS.escape(id)}"]`)) {
      const b = el.getBoundingClientRect();
      if (!b.width && !b.height) continue;
      r = r
        ? new DOMRect(Math.min(r.left, b.left), Math.min(r.top, b.top), Math.max(r.right, b.right) - Math.min(r.left, b.left), Math.max(r.bottom, b.bottom) - Math.min(r.top, b.top))
        : b;
    }
    return r;
  }

  /** Mark the text each pending change would replace. */
  function markReview(list: EditProposal[]) {
    if (!editor) return;
    const raw = editor.getParagraphs();
    const ps = toParas(raw);
    const ranges = [];
    for (const p of list) {
      for (const h of p.hunks) {
        if (h.status !== "pending" || !h.oldText || h.insert) continue;
        const m = findFirst(ps, h.oldText);
        if (!m) continue;
        for (const part of m.parts) {
          const pa = ps[part.para];
          if (!part.text.length) continue;
          const s = pa.map[part.at] ?? pa.accLen;
          const e = (pa.map[part.at + part.text.length - 1] ?? pa.accLen - 1) + 1;
          ranges.push(...acceptedTextRanges(raw[part.para], s, e));
        }
      }
    }
    try {
      if (ranges.length) editor.setHighlights(REVIEW_SET, ranges, { color: "var(--diff-del)", className: "ob-review-old", priority: 5 });
      else editor.clearHighlights(REVIEW_SET);
    } catch (e) {
      console.warn("review marks", e);
    }
  }

  $effect(() => {
    const list = reviewList;
    void layoutN;
    if (editor && !loading) markReview(list);
  });

  function highlight(text: string) {
    if (!editor) return;
    const ps = paras();
    const m = findFirst(ps, text);
    if (!m) return;
    const first = m.parts[0];
    const p = ps[first.para];
    const para = editor.getParagraphText(p.id);
    if (!para) return;
    const from = textOffsetFromAccepted(para, p.map[first.at] ?? p.accLen);
    const endI = first.at + first.text.length;
    const to = textOffsetFromAccepted(para, endI > 0 ? p.map[endI - 1] + 1 : 0);
    editor.selectMatch({ blockId: p.id, start: from, length: Math.max(0, to - from) });
    editor.focus();
  }

  // Print / save as PDF through the system print dialog (see docxPrint.ts).
  let printing = $state(false);
  async function print() {
    if (!editor || !host || printing) return;
    printing = true;
    try {
      await printDocx(editor, host, tab.name);
    } catch (e) {
      ui.error(t("editor.docx.printFailed"), e);
    } finally {
      printing = false;
    }
  }
  function onKey(e: KeyboardEvent) {
    if (!active || !editor) return;
    if ((e.metaKey || e.ctrlKey) && !e.shiftKey && !e.altKey && e.key.toLowerCase() === "p") {
      e.preventDefault();
      print();
    }
  }

  onMount(() => {
    let unregister: (() => void) | null = null;
    load().then(() => {
      unregister = workspace.register(tab.id, {
        getText: () => (editor ? docText(paras()) : (fallback ?? []).join("\n\n")),
        applyEdit,
        insertText,
        highlight,
        save,
        reload: load,
        focus: () => editor?.focus(),
      });
    });
    return () => {
      unregister?.();
      destroyEditor();
    };
  });

  $effect(() => {
    if (active && editor) queueMicrotask(() => reportSel());
  });

</script>


<svelte:window onkeydown={onKey} />

<div class="docx" bind:this={rootEl}>
  <div class="toolbar" class:disabled={loading || !editor}>
    <button class="tb" title={t("editor.undo")} disabled={!slot("history.undo").enabled} onclick={() => run("history.undo")}>
      <Icon name="undo" size={15} />
    </button>
    <button class="tb" title={t("editor.redo")} disabled={!slot("history.redo").enabled} onclick={() => run("history.redo")}>
      <Icon name="redo" size={15} />
    </button>
    <span class="sep"></span>
    <select
      class="style-select"
      title={t("editor.docx.style")}
      value={styleId}
      onchange={(e) => {
        if (!editor) return;
        runToolbarCommand(editor, "styles.style", (e.target as HTMLSelectElement).value);
        tickN++;
      }}
    >
      {#each knownStyles as s (s.id)}
        <option value={s.id}>{s.label()}</option>
      {/each}
      {#if !knownStyles.some((s) => s.id === styleId)}
        <option value={styleId}>{styleId}</option>
      {/if}
    </select>
    <span class="sep"></span>
    <button class="tb" class:on={slot("text.bold").active} title={t("editor.docx.bold")} onclick={() => run("text.bold")}><Icon name="bold" size={15} /></button>
    <button class="tb" class:on={slot("text.italic").active} title={t("editor.docx.italic")} onclick={() => run("text.italic")}>
      <Icon name="italic" size={15} />
    </button>
    <button class="tb" class:on={slot("text.underline").active} title={t("editor.docx.underline")} onclick={() => run("text.underline")}>
      <Icon name="underline" size={15} />
    </button>
    <span class="sep"></span>
    <button class="tb" class:on={slot("list.bullet").active} title={t("editor.docx.bullets")} onclick={() => run("list.bullet")}>
      <Icon name="list-bullet" size={15} />
    </button>
    <button class="tb" class:on={slot("list.numbered").active} title={t("editor.docx.numbers")} onclick={() => run("list.numbered")}>
      <Icon name="list-ordered" size={15} />
    </button>
    <span class="sep"></span>
    <button class="tb" class:on={slot("alignment.left").active} title={t("editor.docx.alignLeft")} onclick={() => run("alignment.left")}>
      <Icon name="align-left" size={15} />
    </button>
    <button class="tb" class:on={slot("alignment.center").active} title={t("editor.docx.center")} onclick={() => run("alignment.center")}>
      <Icon name="align-center" size={15} />
    </button>
    <button class="tb" class:on={slot("alignment.right").active} title={t("editor.docx.alignRight")} onclick={() => run("alignment.right")}>
      <Icon name="align-right" size={15} />
    </button>
    <span class="grow"></span>
    <button class="tb" title={t("editor.docx.print")} disabled={!editor || printing} onclick={print}>
      <Icon name="printer" size={15} />
    </button>
    <button class="btn small" class:primary={tab.dirty} onclick={() => workspace.save(tab.path)} disabled={saving}>
      <Icon name="save" size={14} /> {t("common.save")}
    </button>
  </div>
  {#if error && isTooLarge(error)}
    <TooLarge {tab} />
  {:else if error}
    <div class="msg">{t("editor.docx.err.open", { error })}</div>
  {:else if fallback !== undefined}
    <div class="notice">
      <Icon name="info" size={15} />
      <span>{fallback?.some((p) => p.trim()) ? t("editor.docx.readOnly") : t("editor.docx.cantOpen")}</span>
      <button class="btn ghost small" onclick={() => openWithOs(tab.path).catch((e) => ui.error(t("explorer.err.open"), e))}>
        {t("explorer.menu.openWithOs")}
      </button>
    </div>
    {#if fallback?.some((p) => p.trim())}
      <div class="scroll">
        <div class="plain-page">
          {#each fallback as p, i (i)}
            <p>{p || " "}</p>
          {/each}
        </div>
      </div>
    {/if}
  {/if}
  <!-- class names the engine's stylesheet expects (as its own React/Vue adapters render them) -->
  <div class="surface docx-editor docx-editor__scroll-container" class:hidden={!!error || fallback !== undefined} bind:this={surfaceEl}>
    <div class="docx-content-mount">
      <div class="docx-paginated-surface" bind:this={host}></div>
    </div>
  </div>
  {#if editor && rootEl && surfaceEl && reviewList.length}
    <ReviewCards path={tab.path} container={rootEl} scroller={surfaceEl} locate={locateHunk} pageRight={() => host?.querySelector(".docx-page")?.getBoundingClientRect().right ?? null} tick={layoutN} />
  {/if}
</div>

<style>
  .docx {
    position: relative;
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .toolbar {
    flex: none;
    display: flex;
    align-items: center;
    flex-wrap: wrap;
    gap: 4px 2px;
    min-height: 40px;
    padding: 6px 10px;
    border-bottom: 1px solid var(--border);
  }
  .toolbar.disabled {
    opacity: 0.5;
    pointer-events: none;
  }
  .tb {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 28px;
    height: 28px;
    border: none;
    border-radius: var(--radius);
    background: transparent;
    color: var(--fg-2);
    flex: none;
  }
  .tb:hover:not(:disabled) {
    background: var(--hover);
    color: var(--fg);
  }
  .tb:disabled {
    opacity: 0.4;
  }
  .tb.on {
    background: var(--accent-soft);
    color: var(--accent);
  }
  .sep {
    width: 1px;
    height: 18px;
    background: var(--border);
    margin: 0 6px;
    flex: none;
  }
  .grow {
    flex: 1;
  }
  .style-select {
    height: 26px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg);
    padding: 0 6px;
  }
  .btn.small {
    height: 26px;
    padding: 0 10px;
    margin-left: 4px;
  }
  .notice {
    flex: none;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 10px 6px 14px;
    background: var(--accent-soft);
    border-bottom: 1px solid var(--border);
  }
  .notice span {
    flex: 1;
  }
  .msg {
    padding: 16px;
    color: var(--danger);
  }
  .surface {
    flex: 1;
    min-height: 0;
    position: relative;
    overflow: auto;
    background: var(--bg-2);
  }
  .surface .docx-content-mount {
    margin: 0 auto;
    padding: 24px 16px 60px;
  }
  .hidden {
    display: none;
  }
  .scroll {
    flex: 1;
    min-height: 0;
    overflow: auto;
    background: var(--bg-2);
    padding: 24px 16px 60px;
  }
  .plain-page {
    max-width: 816px;
    margin: 0 auto;
    min-height: 600px;
    padding: 64px 72px;
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: 4px;
    font-family: Calibri, Carlito, "Segoe UI", -apple-system, sans-serif;
    font-size: 15px;
    line-height: 1.55;
    user-select: text;
    -webkit-user-select: text;
  }
  .plain-page p {
    margin: 0 0 0.6em;
    white-space: pre-wrap;
  }
</style>
