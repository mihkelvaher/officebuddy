<script lang="ts">
  import { onMount } from "svelte";
  import { Editor } from "@tiptap/core";
  import StarterKit from "@tiptap/starter-kit";
  import TextAlign from "@tiptap/extension-text-align";
  import { Table, TableRow, TableCell, TableHeader } from "@tiptap/extension-table";
  import type { Mark, Node as PMNode } from "@tiptap/pm/model";
  import { TextSelection } from "@tiptap/pm/state";
  import { duplicatePath, readBinaryFile, writeBinaryFile, writeDocxText } from "$lib/api";
  import { workspace, type EditorTab } from "$lib/stores/workspace.svelte";
  import { errText, ui } from "$lib/stores/ui.svelte";
  import Icon from "$lib/workbench/Icon.svelte";
  import { basename } from "$lib/workbench/paths";
  import { buildDocx } from "./docxExport";
  import { docText, findRange, findUnique, subRange } from "./pmText";
  import { changedBlocks, difference, docxEdits } from "./docxEdits";
  import { inspectDocx, readDocxParagraphs, type DocxFeature } from "./docxInspect";
  import { fileMtime, isTooLarge, saveChecked } from "./fileSync";
  import TooLarge from "./TooLarge.svelte";
  import { t, tn } from "$lib/i18n";

  let { tab, active }: { tab: EditorTab; active: boolean } = $props();

  const NOTICE_KEY = "ob.docxNoticeSeen";
  let host = $state<HTMLDivElement>();
  let editor: Editor | null = null;
  let saved: PMNode | null = null;
  let original: string[] | null = null;
  let structure = 0;
  let savedStructure = 0;
  let loading = $state(true);
  let error = $state<string | null>(null);
  let lossy = $state<DocxFeature[]>([]); // content of the original file a save from here would drop
  /** disk mtime of the loaded / last saved file (sent as expectedMtime) */
  let mtime: number | null = null;
  let showNotice = $state(false);
  let tickN = $state(0); // toolbar refresh
  let saving = $state(false);

  function is(name: string, attrs?: Record<string, unknown>) {
    void tickN;
    return editor?.isActive(name, attrs) ?? false;
  }
  function isAlign(a: string) {
    void tickN;
    return editor?.isActive({ textAlign: a }) ?? false;
  }
  const chain = () => editor!.chain().focus();
  /** "headers and footers, comments, pictures", in the current UI language */
  const lossyText = () => lossy.map((k) => t("editor.docx.lossy." + k)).join(", ");

  async function load() {
    loading = true;
    error = null;
    try {
      // mtime first: if the file changes while we read it, the next save reports a conflict instead of overwriting
      const mt = await fileMtime(tab.path);
      const bytes = await readBinaryFile(tab.path);
      const paragraphs = await readDocxParagraphs(tab.path).catch(() => null);
      const mammoth = (await import("mammoth")).default;
      const arrayBuffer = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer;
      const res = await mammoth.convertToHtml({ arrayBuffer }, { ignoreEmptyParagraphs: false });
      const html = res.value;
      const l = new Set(await inspectDocx(bytes));
      if (/<img\b/i.test(html)) l.add("images");
      if (res.messages.some((m) => /footnote|endnote/i.test(m.message))) l.add("footnotes");
      if (res.messages.some((m) => /comment/i.test(m.message))) l.add("comments");
      if (res.messages.some((m) => /textbox|text box/i.test(m.message))) l.add("textboxes");
      const order: DocxFeature[] = ["headers", "footnotes", "comments", "textboxes", "images", "fonts", "tracked", "fields"];
      lossy = order.filter((f) => l.has(f));
      mtime = mt;
      if (editor) {
        editor.commands.setContent(html, { emitUpdate: false, parseOptions: { preserveWhitespace: "full" } });
      } else {
        createEditor(html);
      }
      saved = editor!.state.doc;
      original = paragraphs;
      savedStructure = structure;
      showNotice = false;
      workspace.setDirty(tab.id, false);
    } catch (e) {
      error = String(e);
    }
    loading = false;
  }

  function createEditor(html: string) {
    editor = new Editor({
      element: host!,
      extensions: [
        StarterKit.configure({ link: { openOnClick: false } }),
        TextAlign.configure({ types: ["heading", "paragraph"] }),
        Table.configure({ resizable: false }),
        TableRow,
        TableHeader,
        TableCell,
      ],
      content: html,
      parseOptions: { preserveWhitespace: "full" },
      editorProps: { attributes: { class: "doc-page", spellcheck: "true" } },
      onUpdate: ({ editor: ed }) => {
        workspace.setDirty(tab.id, !saved || !ed.state.doc.eq(saved));
      },
      onTransaction: ({ transaction, appendedTransactions, editor: ed }) => {
        if ([transaction, ...appendedTransactions].some(changedBlocks)) structure++;
        if (structure !== savedStructure && saved && ed.state.doc.eq(saved)) savedStructure = structure;
        tickN++;
      },
      onSelectionUpdate: ({ editor: ed }) => reportSel(ed),
      onBlur: () => {},
    });
  }

  function reportSel(ed: Editor) {
    const { from, to } = ed.state.selection;
    const text = ed.state.doc.textBetween(from, to, "\n\n", "\n");
    if (active) {
      const words = ed.state.doc.textContent.split(/\s+/).filter(Boolean).length;
      ui.cursorInfo = text
        ? tn("editor.docx.wordsSelected", words, { sel: text.split(/\s+/).filter(Boolean).length })
        : tn("editor.docx.words", words);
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

  const needsRebuild = (e: unknown) => errText(e).startsWith("DOCX_REBUILD:");
  const editsFor = (doc: PMNode) =>
    saved && original && structure === savedStructure ? docxEdits(saved, doc, original) : null;

  // A second edit can arrive while a snapshot or export is being written.
  function markSaved(doc: PMNode, revision: number) {
    saved = doc;
    savedStructure = revision;
    const clean = editor?.state.doc.eq(doc) ?? false;
    workspace.setDirty(tab.id, !clean);
    return clean;
  }

  function warning() {
    return lossy.length
      ? t("editor.docx.lossy.text", { what: lossyText() })
      : t("editor.docx.rebuild");
  }

  async function save(): Promise<boolean> {
    if (!editor || saving || loading) return false;
    const doc = editor.state.doc;
    const revision = structure;
    const edits = editsFor(doc);
    saving = true;
    try {
      if (edits !== null) {
        try {
          const result = await saveChecked(tab.name, mtime, (exp) => writeDocxText(tab.path, edits, exp), needsRebuild);
          if (!result.ok) {
            if (result.reload) await load();
            return false;
          }
          mtime = result.mtime;
          for (const edit of edits) original![edit.paragraphIndex] = edit.newText;
          showNotice = false;
          ui.toast(t("editor.docx.kept"), "ok");
          return markSaved(doc, revision);
        } catch (e) {
          if (!needsRebuild(e)) throw e;
          if (!lossy.includes("fields") && errText(e).includes("Word field")) lossy = [...lossy, "fields"];
        }
      }
      const choice = await ui.choose(t("editor.docx.lossy.title"), warning(), [
        { id: "cancel", label: t("common.cancel") },
        { id: "save", label: t("editor.docx.saveAnyway") },
        { id: "copy", label: t("editor.docx.saveCopy"), kind: "primary" },
      ]);
      if (choice === "cancel") return false;
      if (choice === "copy") {
        await writeCopy(doc, null, true);
        return false;
      }
      const bytes = await buildDocx(doc.toJSON());
      const result = await saveChecked(tab.name, mtime, (exp) => writeBinaryFile(tab.path, bytes, exp));
      if (!result.ok) {
        if (result.reload) await load();
        return false;
      }
      mtime = result.mtime;
      // The exporter can add empty paragraphs after tables. Verify its actual output on the next save.
      original = await readDocxParagraphs(tab.path).catch(() => null);
      lossy = [];
      try {
        if (!localStorage.getItem(NOTICE_KEY)) showNotice = true;
      } catch {}
      return markSaved(doc, revision);
    } catch (e) {
      ui.error(t("editor.err.save"), e);
      return false;
    } finally {
      saving = false;
    }
  }

  async function writeCopy(doc: PMNode, edits: ReturnType<typeof docxEdits>, confirmed = false) {
    const confirmCopy = () => ui.confirm(t("editor.docx.lossy.title"), warning(), t("editor.docx.saveCopy"));
    // Paragraph edits describe the file as it was loaded. A copy of a file changed since then
    // would mix in those changes (or shift paragraphs), so rebuild from the editor instead.
    if (edits && (mtime === null || (await fileMtime(tab.path)) !== mtime)) edits = null;
    if (!edits && !confirmed && !(await confirmCopy())) return;
    const path = await duplicatePath(tab.path);
    if (edits) {
      try {
        await writeDocxText(path, edits);
      } catch (e) {
        if (!needsRebuild(e)) throw e;
        if (!(await confirmCopy())) {
          ui.toast(t("editor.docx.copyOriginal", { name: basename(path) }));
          return;
        }
        edits = null;
      }
    }
    if (!edits) await writeBinaryFile(path, await buildDocx(doc.toJSON()));
    ui.toast(t("editor.docx.copySaved", { name: basename(path) }), "ok");
    await workspace.openFile(path, null, false);
  }

  async function saveAsCopy() {
    if (!editor || saving || loading) return;
    saving = true;
    try {
      const doc = editor.state.doc;
      await writeCopy(doc, editsFor(doc));
    } catch (e) {
      ui.error(t("editor.docx.err.copy"), e);
    } finally {
      saving = false;
    }
  }

  function dismissNotice() {
    showNotice = false;
    try {
      localStorage.setItem(NOTICE_KEY, "1");
    } catch {}
  }

  /**
   * Apply an AI hunk without losing formatting: only the part that differs between oldText and newText is
   * replaced, and inserted text takes the marks (bold, italic, …) found at that spot. Fails (false → the UI
   * says "couldn't apply") when oldText is missing or ambiguous, or when the change would cross a
   * paragraph / table-cell boundary.
   */
  function applyEdit(oldText: string, newText: string): boolean {
    if (!editor || !oldText) return false;
    const { state } = editor;
    const m = findUnique(state.doc, oldText);
    if (!m) return false;
    const { start, oldEnd, newEnd } = difference(oldText, newText);
    if (start === oldText.length && start === newText.length) return true;
    const r = subRange(m, start, oldEnd);
    if (!r) return false;
    const mid = newText.slice(start, newEnd);
    const schema = state.schema;
    const rFrom = state.doc.resolve(r.from);
    const marks: readonly Mark[] = rFrom.nodeAfter?.marks ?? rFrom.nodeBefore?.marks ?? [];
    const tr = state.tr.setStoredMarks(null);
    if (r.to > r.from) tr.delete(r.from, r.to);
    let pos = r.from;
    mid.split("\n\n").forEach((para, i) => {
      if (i > 0) {
        tr.split(pos); // new paragraph of the same kind, inside the same block container
        pos += 2;
      }
      para.split("\n").forEach((line, j) => {
        if (j > 0) {
          const br = schema.nodes.hardBreak;
          if (br) {
            tr.insert(pos, br.create(null, null, marks));
            pos += 1;
          } else {
            line = " " + line;
          }
        }
        if (line) {
          tr.insert(pos, schema.text(line, marks));
          pos += line.length;
        }
      });
    });
    editor.view.dispatch(tr.scrollIntoView());
    return true;
  }

  function highlight(text: string) {
    if (!editor) return;
    const r = findRange(editor.state.doc, text, false);
    if (!r) return;
    const tr = editor.state.tr.setSelection(TextSelection.create(editor.state.doc, r.from, r.to)).scrollIntoView();
    editor.view.dispatch(tr);
    editor.view.focus();
  }

  onMount(() => {
    let unregister: (() => void) | null = null;
    load().then(() => {
      if (!editor) return;
      unregister = workspace.register(tab.id, {
        getText: () => (editor ? docText(editor.state.doc) : ""),
        applyEdit,
        highlight,
        save,
        reload: load,
        focus: () => editor?.commands.focus(),
      });
    });
    return () => {
      unregister?.();
      editor?.destroy();
      editor = null;
    };
  });

  $effect(() => {
    if (active && editor) queueMicrotask(() => editor && reportSel(editor));
  });

  function heading(level: 1 | 2 | 3) {
    chain().toggleHeading({ level }).run();
  }
</script>

<div class="docx">
  <div class="toolbar" class:disabled={loading || !!error}>
    <button class="tb" title={t("editor.undo")} onclick={() => chain().undo().run()}><Icon name="undo" size={15} /></button>
    <button class="tb" title={t("editor.redo")} onclick={() => chain().redo().run()}><Icon name="redo" size={15} /></button>
    <span class="sep"></span>
    <select
      class="style-select"
      title={t("editor.docx.style")}
      value={is("heading", { level: 1 }) ? "1" : is("heading", { level: 2 }) ? "2" : is("heading", { level: 3 }) ? "3" : "p"}
      onchange={(e) => {
        const v = (e.target as HTMLSelectElement).value;
        if (v === "p") chain().setParagraph().run();
        else heading(Number(v) as 1 | 2 | 3);
      }}
    >
      <option value="p">{t("editor.docx.normal")}</option>
      <option value="1">{t("editor.docx.heading", { n: 1 })}</option>
      <option value="2">{t("editor.docx.heading", { n: 2 })}</option>
      <option value="3">{t("editor.docx.heading", { n: 3 })}</option>
    </select>
    <span class="sep"></span>
    <button class="tb" class:on={is("bold")} title={t("editor.docx.bold")} onclick={() => chain().toggleBold().run()}><Icon name="bold" size={15} /></button>
    <button class="tb" class:on={is("italic")} title={t("editor.docx.italic")} onclick={() => chain().toggleItalic().run()}><Icon name="italic" size={15} /></button>
    <button class="tb" class:on={is("underline")} title={t("editor.docx.underline")} onclick={() => chain().toggleUnderline().run()}>
      <Icon name="underline" size={15} />
    </button>
    <span class="sep"></span>
    <button class="tb" class:on={is("bulletList")} title={t("editor.docx.bullets")} onclick={() => chain().toggleBulletList().run()}>
      <Icon name="list-bullet" size={15} />
    </button>
    <button class="tb" class:on={is("orderedList")} title={t("editor.docx.numbers")} onclick={() => chain().toggleOrderedList().run()}>
      <Icon name="list-ordered" size={15} />
    </button>
    <span class="sep"></span>
    <button class="tb" class:on={isAlign("left")} title={t("editor.docx.alignLeft")} onclick={() => chain().setTextAlign("left").run()}>
      <Icon name="align-left" size={15} />
    </button>
    <button class="tb" class:on={isAlign("center")} title={t("editor.docx.center")} onclick={() => chain().setTextAlign("center").run()}>
      <Icon name="align-center" size={15} />
    </button>
    <button class="tb" class:on={isAlign("right")} title={t("editor.docx.alignRight")} onclick={() => chain().setTextAlign("right").run()}>
      <Icon name="align-right" size={15} />
    </button>
    <span class="grow"></span>
    <button class="btn ghost small" onclick={saveAsCopy} disabled={saving} title={t("editor.docx.saveCopy.title")}>
      {t("editor.docx.saveCopy")}
    </button>
    <button class="btn small" class:primary={tab.dirty} onclick={() => workspace.save(tab.path)} disabled={saving}>
      <Icon name="save" size={14} /> {t("common.save")}
    </button>
  </div>
  {#if showNotice}
    <div class="notice">
      <Icon name="info" size={15} />
      <span>{t("editor.docx.notice")}</span>
      <button class="btn ghost small" onclick={() => (ui.historyPath = tab.path)}>{t("versions.title")}</button>
      <button class="icon-btn" title={t("common.dismiss")} onclick={dismissNotice}><Icon name="close" size={14} /></button>
    </div>
  {/if}
  {#if error && isTooLarge(error)}
    <TooLarge {tab} />
  {:else if error}
    <div class="msg">{t("editor.docx.err.open", { error })}</div>
  {/if}
  <div class="scroll" class:hidden={isTooLarge(error)}>
    <div class="page-host" bind:this={host}></div>
  </div>
</div>

<style>
  .docx {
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
  .tb:hover {
    background: var(--hover);
    color: var(--fg);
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
  .scroll {
    flex: 1;
    min-height: 0;
    overflow: auto;
    background: var(--bg-2);
    padding: 24px 16px 60px;
  }
  .hidden {
    display: none;
  }
  .page-host {
    max-width: 816px;
    margin: 0 auto;
  }
  .page-host :global(.doc-page) {
    min-height: 900px;
    padding: 64px 72px;
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: 4px;
    box-shadow: 0 1px 3px rgba(0, 0, 0, 0.06);
    outline: none;
    font-family: Calibri, Carlito, "Segoe UI", -apple-system, sans-serif;
    font-size: 15px;
    line-height: 1.55;
    user-select: text;
    -webkit-user-select: text;
    cursor: text;
  }
  .page-host :global(.doc-page p) {
    margin: 0 0 0.6em;
  }
  .page-host :global(.doc-page h1) {
    font-size: 1.8em;
    margin: 0.6em 0 0.4em;
  }
  .page-host :global(.doc-page h2) {
    font-size: 1.4em;
    margin: 0.6em 0 0.35em;
  }
  .page-host :global(.doc-page h3) {
    font-size: 1.15em;
    margin: 0.5em 0 0.3em;
  }
  .page-host :global(.doc-page table) {
    border-collapse: collapse;
    width: 100%;
    margin: 0.6em 0;
  }
  .page-host :global(.doc-page td),
  .page-host :global(.doc-page th) {
    border: 1px solid var(--border);
    padding: 4px 8px;
    vertical-align: top;
  }
  .page-host :global(.doc-page td p),
  .page-host :global(.doc-page th p) {
    margin: 0;
  }
  .page-host :global(.doc-page blockquote) {
    border-left: 3px solid var(--border);
    margin-left: 0;
    padding-left: 14px;
    color: var(--fg-2);
  }
  .page-host :global(.doc-page a) {
    color: var(--accent);
  }
</style>
