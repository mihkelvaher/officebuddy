<script lang="ts">
  import { onMount } from "svelte";
  import { EditorState, Prec, Compartment, StateField, StateEffect, RangeSetBuilder, type Text, type Extension } from "@codemirror/state";
  import {
    EditorView,
    keymap,
    lineNumbers,
    highlightActiveLine,
    highlightActiveLineGutter,
    drawSelection,
    Decoration,
    WidgetType,
    type DecorationSet,
  } from "@codemirror/view";
  import { defaultKeymap, history, historyKeymap, indentWithTab } from "@codemirror/commands";
  import { search, searchKeymap, highlightSelectionMatches, openSearchPanel } from "@codemirror/search";
  import { syntaxHighlighting, defaultHighlightStyle, bracketMatching } from "@codemirror/language";
  import { markdown } from "@codemirror/lang-markdown";
  import { json } from "@codemirror/lang-json";
  import { html } from "@codemirror/lang-html";
  import { xml } from "@codemirror/lang-xml";
  import { readTextFile, writeTextFile, type EditProposal } from "$lib/api";
  import { workspace, type EditorTab, type Locator } from "$lib/stores/workspace.svelte";
  import { proposals } from "$lib/stores/proposals.svelte";
  import { ui } from "$lib/stores/ui.svelte";
  import { t, tn } from "$lib/i18n";
  import Icon from "$lib/workbench/Icon.svelte";
  import { dirname, extOf, modLabel } from "$lib/workbench/paths";
  import { sanitizeHtml } from "$lib/util/sanitize";
  import { handleLinkClick } from "$lib/util/links";
  import { isTooLarge, saveChecked } from "./fileSync";
  import { countOccurrences } from "./pmText";
  import TooLarge from "./TooLarge.svelte";
  import { textSpell } from "./textSpell";

  let { tab, active }: { tab: EditorTab; active: boolean } = $props();

  let host = $state<HTMLDivElement>();
  let view: EditorView | null = null;
  let saved: Text | null = null;
  /** disk mtime of the content we loaded / last saved (sent as expectedMtime) */
  let mtime: number | null = null;
  let loading = $state(true);
  let error = $state<string | null>(null);
  let encoding = $state("utf-8");
  let wrap = $state(true);
  let preview = $state(false);
  let previewHtml = $state("");
  const isMd = $derived(tab.kind === "markdown");
  /** Plain documents (notes, markdown) read better in a normal font without line numbers. */
  const isProse = $derived(["md", "markdown", "mdown", "txt", "text"].includes(extOf(tab.path)));
  const wrapComp = new Compartment();

  function langFor(path: string): Extension {
    const ext = extOf(path);
    if (ext === "md" || ext === "markdown" || ext === "mdown") return markdown();
    if (ext === "json" || ext === "jsonc") return json();
    if (ext === "html" || ext === "htm") return html();
    if (ext === "xml" || ext === "svg") return xml();
    return [];
  }

  // ── AI proposal decorations (pending hunks with inline Keep / Undo) ──
  const setProposals = StateEffect.define<DecorationSet>();
  const proposalField = StateField.define<DecorationSet>({
    create: () => Decoration.none,
    update(deco, tr) {
      for (const e of tr.effects) if (e.is(setProposals)) return e.value;
      return deco.map(tr.changes);
    },
    provide: (f) => EditorView.decorations.from(f),
  });

  class HunkWidget extends WidgetType {
    proposalId: string;
    hunkId: string;
    newText: string;
    constructor(proposalId: string, hunkId: string, newText: string) {
      super();
      this.proposalId = proposalId;
      this.hunkId = hunkId;
      this.newText = newText;
    }
    eq(o: HunkWidget) {
      return o.hunkId === this.hunkId && o.newText === this.newText;
    }
    toDOM() {
      const w = document.createElement("span");
      w.className = "cm-hunk";
      const ins = document.createElement("span");
      ins.className = "cm-hunk-new";
      ins.textContent = this.newText;
      w.appendChild(ins);
      const mk = (label: string, cls: string, decision: "accepted" | "rejected") => {
        const b = document.createElement("button");
        b.className = "cm-hunk-btn " + cls;
        b.textContent = label;
        b.onmousedown = (e) => e.preventDefault();
        b.onclick = (e) => {
          e.preventDefault();
          void proposals.decide(this.proposalId, { [this.hunkId]: decision });
        };
        return b;
      };
      w.appendChild(mk(t("editor.hunk.keep"), "keep", "accepted"));
      w.appendChild(mk(t("editor.hunk.undo"), "undo", "rejected"));
      return w;
    }
    ignoreEvent() {
      return true;
    }
  }

  function buildProposalDecos(doc: Text, list: EditProposal[]): DecorationSet {
    const text = doc.toString();
    const ranges: { from: number; to: number; p: string; h: string; nt: string }[] = [];
    for (const p of list) {
      for (const h of p.hunks) {
        // added text: a widget at the start / end of the file
        if (h.status === "pending" && h.insert && h.newText != null) {
          const at = h.insert === "start" ? 0 : text.length;
          ranges.push({ from: at, to: at, p: p.id, h: h.id, nt: h.newText });
          continue;
        }
        if (h.status !== "pending" || h.oldText == null || h.newText == null || !h.oldText) continue;
        // only where the change can actually apply: exactly one match
        if (countOccurrences(text, h.oldText) !== 1) continue;
        const i = text.indexOf(h.oldText);
        ranges.push({ from: i, to: i + h.oldText.length, p: p.id, h: h.id, nt: h.newText });
      }
    }
    ranges.sort((a, b) => a.from - b.from);
    const b = new RangeSetBuilder<Decoration>();
    let last = -1;
    for (const r of ranges) {
      if (r.from < last) continue;
      if (r.from !== r.to) b.add(r.from, r.to, Decoration.mark({ class: "cm-hunk-old" }));
      // added text shows as its own block above / below the text
      const added = r.from === r.to;
      b.add(r.to, r.to, Decoration.widget({ widget: new HunkWidget(r.p, r.h, r.nt), side: r.from === 0 && added ? -1 : 1, block: added }));
      last = r.to;
    }
    return b.finish();
  }

  const pending = $derived(proposals.forPath(tab.path));
  $effect(() => {
    const list = pending;
    if (!view || loading) return;
    view.dispatch({ effects: setProposals.of(buildProposalDecos(view.state.doc, list)) });
  });

  // ── selection / cursor reporting ──
  function report(state: EditorState) {
    const sel = state.selection.main;
    const line = state.doc.lineAt(sel.head);
    const n = Math.abs(sel.to - sel.from);
    if (active) ui.cursorInfo =
        t("editor.cursor", { line: line.number, col: sel.head - line.from + 1 }) + (n ? " " + tn("editor.selectedChars", n) : "");
    if (!n) {
      workspace.reportSelection(null);
      return;
    }
    const a = state.doc.lineAt(sel.from).number;
    const b = state.doc.lineAt(sel.to).number;
    workspace.reportSelection({
      kind: "selection",
      path: tab.path,
      text: state.sliceDoc(sel.from, sel.to),
      label: a === b ? `${tab.name}: ${t("loc.line", { n: a })}` : `${tab.name}: ${t("editor.lines", { a, b })}`,
    });
  }

  function createView(text: string) {
    const state = EditorState.create({
      doc: text,
      extensions: [
        isProse ? [] : [lineNumbers(), highlightActiveLineGutter()],
        highlightActiveLine(),
        drawSelection(),
        history(),
        bracketMatching(),
        highlightSelectionMatches(),
        search({ top: true }),
        syntaxHighlighting(defaultHighlightStyle, { fallback: true }),
        keymap.of([...searchKeymap, ...historyKeymap, ...defaultKeymap, indentWithTab]),
        wrapComp.of(wrap ? EditorView.lineWrapping : []),
        langFor(tab.path),
        proposalField,
        flashField,
        EditorView.updateListener.of((u) => {
          if (u.docChanged) {
            workspace.setDirty(tab.id, !saved || !u.state.doc.eq(saved));
            if (preview) renderPreview();
          }
          if (u.selectionSet || u.docChanged || u.focusChanged) report(u.state);
        }),
        theme,
        isProse ? Prec.highest(proseTheme) : [],
        // Estonian spell checking in notes and Markdown (not in code / data files)
        isProse ? textSpell({ markdown: isMd }) : [],
      ],
    });
    view = new EditorView({ state, parent: host! });
    saved = state.doc;
  }

  const proseTheme = EditorView.theme({
    "&": { fontSize: "14.5px" },
    ".cm-scroller": { fontFamily: "var(--font)", lineHeight: "1.65" },
    ".cm-content": { padding: "20px 0", maxWidth: "860px" },
    ".cm-line": { padding: "0 28px" },
  });

  const theme = EditorView.theme({
    "&": { height: "100%", fontSize: "13.5px", backgroundColor: "var(--bg)", color: "var(--fg)" },
    ".cm-scroller": { fontFamily: "var(--font-mono)", lineHeight: "1.6" },
    ".cm-content": { padding: "12px 0", caretColor: "var(--fg)" },
    ".cm-line": { padding: "0 16px 0 8px" },
    ".cm-gutters": { backgroundColor: "var(--bg)", color: "var(--fg-2)", border: "none", opacity: "0.7" },
    ".cm-activeLine": { backgroundColor: "var(--hover)" },
    ".cm-activeLineGutter": { backgroundColor: "transparent", color: "var(--fg)" },
    "&.cm-focused": { outline: "none" },
    ".cm-selectionBackground, &.cm-focused .cm-selectionBackground": { backgroundColor: "var(--selected) !important" },
    ".cm-cursor": { borderLeftColor: "var(--fg)" },
    ".cm-panels": { backgroundColor: "var(--bg-2)", color: "var(--fg)", borderColor: "var(--border)" },
    ".cm-panels input, .cm-panels button": { fontFamily: "var(--font)", fontSize: "12px" },
    ".cm-textfield": { border: "1px solid var(--border)", borderRadius: "4px", background: "var(--bg)", padding: "3px 6px" },
    ".cm-button": { backgroundImage: "none", background: "var(--bg)", border: "1px solid var(--border)", borderRadius: "4px" },
    ".cm-searchMatch": { backgroundColor: "color-mix(in srgb, var(--warn) 30%, transparent)" },
    ".cm-searchMatch-selected": { backgroundColor: "color-mix(in srgb, var(--warn) 55%, transparent)" },
    ".cm-hunk-old": { backgroundColor: "var(--diff-del)", textDecoration: "line-through", textDecorationColor: "var(--danger)" },
    ".cm-hunk": { fontFamily: "inherit" },
    ".cm-hunk-new": { backgroundColor: "var(--diff-add)", fontFamily: "inherit", whiteSpace: "pre-wrap" },
    ".cm-hunk-btn": {
      marginLeft: "4px",
      fontFamily: "var(--font)",
      fontSize: "11px",
      padding: "0 6px",
      borderRadius: "4px",
      border: "1px solid var(--border)",
      background: "var(--bg)",
      color: "var(--fg)",
      cursor: "pointer",
    },
    ".cm-hunk-btn.keep": { background: "var(--ok)", color: "#fff", borderColor: "var(--ok)" },
    ".cm-flash": { backgroundColor: "color-mix(in srgb, var(--accent) 30%, transparent)", transition: "background 1s" },
  });

  // brief highlight of a range
  const flashEffect = StateEffect.define<{ from: number; to: number } | null>();
  const flashField = StateField.define<DecorationSet>({
    create: () => Decoration.none,
    update(deco, tr) {
      for (const e of tr.effects)
        if (e.is(flashEffect)) return e.value ? Decoration.set([Decoration.mark({ class: "cm-flash" }).range(e.value.from, e.value.to)]) : Decoration.none;
      return deco.map(tr.changes);
    },
    provide: (f) => EditorView.decorations.from(f),
  });

  function flash(from: number, to: number) {
    if (!view) return;
    view.dispatch({ effects: flashEffect.of({ from, to }), selection: { anchor: from, head: to }, scrollIntoView: true });
    view.dispatch({ effects: EditorView.scrollIntoView(from, { y: "center" }) });
    setTimeout(() => view?.dispatch({ effects: flashEffect.of(null) }), 1600);
  }

  async function load() {
    loading = true;
    error = null;
    try {
      const f = await readTextFile(tab.path);
      encoding = f.encoding;
      mtime = f.mtime;
      if (view) {
        view.dispatch({ changes: { from: 0, to: view.state.doc.length, insert: f.text } });
        saved = view.state.doc;
        workspace.setDirty(tab.id, false);
      } else {
        createView(f.text);
      }
      loading = false;
      if (preview) renderPreview();
    } catch (e) {
      error = String(e);
      loading = false;
    }
  }

  async function save(): Promise<boolean> {
    if (!view) return false;
    const doc = view.state.doc;
    const text = doc.toString();
    const r = await saveChecked(tab.name, mtime, (exp) => writeTextFile(tab.path, text, exp));
    if (!r.ok) {
      if (r.reload) await load();
      return false;
    }
    mtime = r.mtime;
    saved = doc;
    if (view) workspace.setDirty(tab.id, !view.state.doc.eq(doc));
    return true;
  }

  function reveal(loc: Locator) {
    if (!view) return;
    const line = Number(loc.line);
    if (Number.isFinite(line) && line > 0) {
      const l = view.state.doc.line(Math.min(view.state.doc.lines, Math.floor(line)));
      flash(l.from, l.to);
    }
  }

  async function renderPreview() {
    if (!view) return;
    const { marked } = await import("marked");
    const raw = await marked.parse(view.state.doc.toString(), { gfm: true, breaks: true });
    previewHtml = sanitizeHtml(raw);
  }

  function togglePreview() {
    preview = !preview;
    if (preview) void renderPreview();
    else queueMicrotask(() => view?.focus());
  }

  function toggleWrap() {
    wrap = !wrap;
    view?.dispatch({ effects: wrapComp.reconfigure(wrap ? EditorView.lineWrapping : []) });
  }

  onMount(() => {
    let unregister: (() => void) | null = null;
    let disposed = false;
    load().then(() => {
      if (disposed) {
        // tab closed while the file was loading: the view was created after the cleanup below ran
        view?.destroy();
        view = null;
        return;
      }
      if (!view) return;
      unregister = workspace.register(tab.id, {
        getText: () => view?.state.doc.toString() ?? "",
        applyEdit(oldText, newText) {
          if (!view) return false;
          if (!oldText) return false;
          const text = view.state.doc.toString();
          // apply only when the text to replace is unambiguous (exactly one occurrence)
          if (countOccurrences(text, oldText) !== 1) return false;
          const i = text.indexOf(oldText);
          view.dispatch({ changes: { from: i, to: i + oldText.length, insert: newText } });
          return true;
        },
        insertText(text, at) {
          if (!view) return false;
          const doc = view.state.doc.toString();
          if (!doc.trim()) {
            view.dispatch({ changes: { from: 0, to: doc.length, insert: text.trim() + "\n" } });
          } else if (at === "start") {
            view.dispatch({ changes: { from: 0, insert: text.trim() + "\n\n" } });
          } else {
            const end = doc.replace(/\s+$/, "").length;
            view.dispatch({ changes: { from: end, to: doc.length, insert: "\n\n" + text.trim() + "\n" } });
          }
          return true;
        },
        highlight(text) {
          if (!view) return;
          const i = view.state.doc.toString().indexOf(text);
          if (i >= 0) flash(i, i + text.length);
        },
        reveal,
        save,
        reload: load,
        focus: () => view?.focus(),
      });
      if (pending.length) view.dispatch({ effects: setProposals.of(buildProposalDecos(view.state.doc, pending)) });
    });
    return () => {
      disposed = true;
      unregister?.();
      view?.destroy();
      view = null;
    };
  });

  $effect(() => {
    if (active && view && !preview) {
      queueMicrotask(() => {
        view?.requestMeasure();
        report(view!.state);
      });
    }
  });
</script>

<div class="text-editor">
  <div class="toolbar">
    {#if encoding && encoding.toLowerCase() !== "utf-8"}
      <span class="muted small" title={t("editor.encoding")}>{encoding}</span>
    {/if}
    <span class="grow"></span>
    {#if !preview}
      <button class="icon-btn" title={t("editor.find", { key: modLabel("F") })} onclick={() => view && openSearchPanel(view)}>
        <Icon name="search" size={15} />
      </button>
      <button class="tb-btn" class:on={wrap} onclick={toggleWrap} title={t("editor.wrap.title")}>{t("editor.wrap")}</button>
    {/if}
    {#if isMd}
      <button class="tb-btn" class:on={preview} onclick={togglePreview} title={t("editor.preview.title")}>
        <Icon name={preview ? "edit" : "eye"} size={14} />
        {preview ? t("common.edit") : t("editor.preview")}
      </button>
    {/if}
  </div>
  {#if error && isTooLarge(error)}
    <TooLarge {tab} />
  {:else if error}
    <div class="msg">{t("editor.err.open", { error })}</div>
  {/if}
  <div class="cm-host" class:hidden={preview || isTooLarge(error)} bind:this={host}></div>
  {#if preview}
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
    <div class="md-preview selectable" onclick={(e) => handleLinkClick(e, dirname(tab.path))}>{@html previewHtml}</div>
  {/if}
</div>

<style>
  .text-editor {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .toolbar {
    flex: none;
    display: flex;
    align-items: center;
    gap: 4px;
    height: 32px;
    padding: 0 8px 0 14px;
    border-bottom: 1px solid var(--border);
  }
  .grow {
    flex: 1;
  }
  .small {
    font-size: 11px;
  }
  .tb-btn {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    height: 24px;
    padding: 0 9px;
    border: 1px solid transparent;
    border-radius: var(--radius);
    background: transparent;
    color: var(--fg-2);
    font-size: 12px;
  }
  .tb-btn:hover {
    background: var(--hover);
    color: var(--fg);
  }
  .tb-btn.on {
    color: var(--fg);
    border-color: var(--border);
    background: var(--bg-2);
  }
  .cm-host {
    flex: 1;
    min-height: 0;
    overflow: hidden;
  }
  .cm-host :global(.cm-editor) {
    height: 100%;
  }
  .hidden {
    display: none;
  }
  .msg {
    padding: 16px;
    color: var(--danger);
  }
  .md-preview {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding: 28px 40px 60px;
    max-width: 860px;
    width: 100%;
    margin: 0 auto;
    font-size: 14.5px;
    line-height: 1.65;
  }
  .md-preview :global(pre),
  .md-preview :global(code) {
    font-family: var(--font-mono);
    background: var(--bg-2);
    border-radius: 4px;
  }
  .md-preview :global(pre) {
    padding: 10px 12px;
    overflow: auto;
  }
  .md-preview :global(table) {
    border-collapse: collapse;
  }
  .md-preview :global(td),
  .md-preview :global(th) {
    border: 1px solid var(--border);
    padding: 4px 8px;
  }
  .md-preview :global(blockquote) {
    margin-left: 0;
    padding-left: 14px;
    border-left: 3px solid var(--border);
    color: var(--fg-2);
  }
  .md-preview :global(a) {
    color: var(--accent);
    cursor: pointer;
  }
  .md-preview :global(img) {
    max-width: 100%;
  }
  .md-preview :global(.img-blocked) {
    color: var(--fg-2);
    font-style: italic;
  }
</style>
