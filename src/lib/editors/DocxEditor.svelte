<script lang="ts">
  import { onMount } from "svelte";
  import { Editor } from "@tiptap/core";
  import StarterKit from "@tiptap/starter-kit";
  import TextAlign from "@tiptap/extension-text-align";
  import { Table, TableRow, TableCell, TableHeader } from "@tiptap/extension-table";
  import { Fragment, Slice, type Node as PMNode } from "@tiptap/pm/model";
  import { TextSelection } from "@tiptap/pm/state";
  import { duplicatePath, readBinaryFile, writeBinaryFile } from "$lib/api";
  import { workspace, type EditorTab } from "$lib/stores/workspace.svelte";
  import { ui } from "$lib/stores/ui.svelte";
  import Icon from "$lib/workbench/Icon.svelte";
  import { basename } from "$lib/workbench/paths";
  import { buildDocx } from "./docxExport";
  import { docText, findRange } from "./pmText";
  import { t, tn } from "$lib/i18n";

  let { tab, active }: { tab: EditorTab; active: boolean } = $props();

  const NOTICE_KEY = "ob.docxNoticeSeen";
  let host = $state<HTMLDivElement>();
  let editor: Editor | null = null;
  let saved: PMNode | null = null;
  let loading = $state(true);
  let error = $state<string | null>(null);
  let lossy = $state<string[]>([]); // content mammoth/tiptap could not keep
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
  /** "pictures and notes or text boxes", in the current UI language */
  const lossyText = () => lossy.map((k) => t(k === "pictures" ? "editor.docx.lossy.pictures" : "editor.docx.lossy.notes")).join(t("editor.docx.and"));

  async function load() {
    loading = true;
    error = null;
    try {
      const bytes = await readBinaryFile(tab.path);
      const mammoth = (await import("mammoth")).default;
      const arrayBuffer = bytes.buffer.slice(bytes.byteOffset, bytes.byteOffset + bytes.byteLength) as ArrayBuffer;
      const res = await mammoth.convertToHtml({ arrayBuffer });
      const html = res.value;
      const l: string[] = [];
      if (/<img\b/i.test(html)) l.push("pictures");
      if (res.messages.some((m) => /footnote|comment|textbox|text box/i.test(m.message))) l.push("notes");
      lossy = l;
      if (editor) {
        editor.commands.setContent(html, { emitUpdate: false });
      } else {
        createEditor(html);
      }
      saved = editor!.state.doc;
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
      editorProps: { attributes: { class: "doc-page", spellcheck: "true" } },
      onUpdate: ({ editor: ed }) => {
        workspace.setDirty(tab.id, !saved || !ed.state.doc.eq(saved));
      },
      onTransaction: () => {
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

  async function writeTo(path: string): Promise<boolean> {
    if (!editor) return false;
    saving = true;
    try {
      const bytes = await buildDocx(editor.getJSON());
      await writeBinaryFile(path, bytes);
      return true;
    } catch (e) {
      ui.error(t("editor.err.save"), e);
      return false;
    } finally {
      saving = false;
    }
  }

  async function save(): Promise<boolean> {
    if (!editor) return false;
    if (lossy.length) {
      const r = await ui.choose(
        t("editor.docx.lossy.title"),
        t("editor.docx.lossy.text", { what: lossyText() }),
        [
          { id: "cancel", label: t("common.cancel") },
          { id: "copy", label: t("editor.docx.saveCopy") },
          { id: "save", label: t("editor.docx.saveAnyway"), kind: "danger" },
        ],
      );
      if (r === "cancel") return false;
      if (r === "copy") {
        await saveAsCopy();
        return false;
      }
    }
    const doc = editor.state.doc;
    const ok = await writeTo(tab.path);
    if (ok) {
      saved = doc;
      lossy = [];
      workspace.setDirty(tab.id, !editor.state.doc.eq(doc));
      try {
        if (!localStorage.getItem(NOTICE_KEY)) showNotice = true;
      } catch {}
    }
    return ok;
  }

  async function saveAsCopy() {
    try {
      const np = await duplicatePath(tab.path);
      if (await writeTo(np)) {
        ui.toast(t("editor.docx.copySaved", { name: basename(np) }), "ok");
        await workspace.openFile(np, null, false);
      }
    } catch (e) {
      ui.error(t("editor.docx.err.copy"), e);
    }
  }

  function dismissNotice() {
    showNotice = false;
    try {
      localStorage.setItem(NOTICE_KEY, "1");
    } catch {}
  }

  function applyEdit(oldText: string, newText: string): boolean {
    if (!editor) return false;
    const r = findRange(editor.state.doc, oldText);
    if (!r) return false;
    const { state } = editor;
    const schema = state.schema;
    const parts = newText.split("\n\n");
    let tr = state.tr;
    if (parts.length === 1) {
      if (newText) tr = tr.insertText(newText, r.from, r.to);
      else tr = tr.delete(r.from, r.to);
    } else {
      const paras = parts.map((p) => schema.nodes.paragraph.create(null, p ? schema.text(p) : null));
      tr = tr.replace(r.from, r.to, new Slice(Fragment.fromArray(paras), 1, 1));
    }
    editor.view.dispatch(tr.scrollIntoView());
    return true;
  }

  function highlight(text: string) {
    if (!editor) return;
    const r = findRange(editor.state.doc, text);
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
  {:else if lossy.length && !loading}
    <div class="notice warn">
      <Icon name="warning" size={15} />
      <span>{t("editor.docx.lossy.warn", { what: lossyText(), button: t("editor.docx.saveCopy") })}</span>
    </div>
  {/if}
  {#if error}
    <div class="msg">{t("editor.docx.err.open", { error })}</div>
  {/if}
  <div class="scroll">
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
  .notice.warn {
    background: color-mix(in srgb, var(--warn) 14%, var(--bg));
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
