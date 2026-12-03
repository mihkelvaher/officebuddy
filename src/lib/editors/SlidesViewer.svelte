<script lang="ts">
  import { fileMtime, isTooLarge, saveChecked } from "./fileSync";
  import TooLarge from "./TooLarge.svelte";
  import { onMount, tick } from "svelte";
  import { SvelteMap } from "svelte/reactivity";
  import { openWithOs, readSlides, writeSlideText, type Slide } from "$lib/api";
  import { extOf } from "$lib/workbench/paths";
  import { workspace, type EditorTab, type Locator } from "$lib/stores/workspace.svelte";
  import { ui } from "$lib/stores/ui.svelte";
  import { t, tn } from "$lib/i18n";
  import Icon from "$lib/workbench/Icon.svelte";

  let { tab, active }: { tab: EditorTab; active: boolean } = $props();
  type Paragraph = { slide: number; original: string; title: boolean };
  type SlideView = Slide & { paragraphs: Paragraph[] };
  let slides = $state.raw<SlideView[]>([]);
  const drafts = new SvelteMap<Paragraph, string>();
  const canEdit = $derived(extOf(tab.path) === "pptx" && slides.some(s => s.paragraphs.length));
  let editing = $state(false);
  let saving = $state(false);
  let mtime: number | null = null;
  let error = $state<string | null>(null);
  let loading = $state(true);
  let scroller = $state<HTMLDivElement>();
  let flashIdx = $state<number | null>(null);

  function slideView(s: Slide): SlideView {
    const lines = s.text ? s.text.split("\n") : [];
    const title = s.title ? s.title.split("\n") : [];
    let start = -1;
    if (title.length) {
      start = lines.findIndex((_, i) => title.every((line, j) => line === lines[i + j]));
      // The desktop reader includes the title in text. Some providers send it separately.
      if (start < 0) {
        lines.unshift(...title);
        start = 0;
      }
    }
    return {
      ...s,
      paragraphs: lines.map((original, i) => ({ slide: s.index, original, title: i >= start && i < start + title.length })),
    };
  }

  async function load() {
    loading = true;
    error = null;
    try {
      const path = tab.path;
      const observed = await fileMtime(path);
      const loaded = await readSlides(path);
      slides = loaded.map(slideView);
      mtime = observed;
      cancelEdit();
    } catch (e) {
      error = String(e);
    }
    loading = false;
  }

  function change(p: Paragraph, text: string) {
    // Each box is one line of the slide. A typed or pasted line break would not become a
    // PowerPoint line break, so the writer refuses it.
    text = text.replace(/\r\n|[\r\n\u0085\u2028]/g, " ");
    if (text === p.original) drafts.delete(p);
    else drafts.set(p, text);
    workspace.setDirty(tab.id, drafts.size > 0);
  }

  function cancelEdit() {
    drafts.clear();
    workspace.setDirty(tab.id, false);
    editing = false;
  }

  async function save(): Promise<boolean> {
    if (saving || loading) return false;
    if (!drafts.size) return true;
    const edits = Array.from(drafts, ([p, newText]) => ({ slide: p.slide, oldText: p.original, newText }));
    const path = tab.path;
    saving = true;
    try {
      const result = await saveChecked(tab.name, mtime, expected => writeSlideText(path, edits, expected));
      if (result.ok) {
        mtime = result.mtime;
        cancelEdit();
        await load();
      } else if (result.reload) {
        await load();
      }
      return result.ok;
    } finally {
      saving = false;
    }
  }

  function getText() {
    return slides
      .map(s => [
        `## ${t("loc.slide", { n: s.index })}`,
        ...s.paragraphs.map(p => drafts.get(p) ?? p.original),
        ...(s.notes ? [`\n${t("editor.slides.notes")}\n${s.notes}`] : []),
      ].join("\n"))
      .join("\n\n");
  }

  function goTo(n: number) {
    const el = scroller?.querySelector<HTMLElement>(`[data-slide="${n}"]`);
    if (el) {
      el.scrollIntoView({ block: "start", behavior: "smooth" });
      flashIdx = n;
      setTimeout(() => (flashIdx = null), 1500);
    }
  }

  function onSelectionChange() {
    if (!active || !scroller) return;
    const s = document.getSelection();
    if (!s || !scroller.contains(s.anchorNode)) return;
    const text = s.toString();
    if (!text.trim()) {
      workspace.reportSelection(null);
      return;
    }
    const el = (s.anchorNode instanceof Element ? s.anchorNode : s.anchorNode?.parentElement)?.closest<HTMLElement>("[data-slide]");
    workspace.reportSelection({ kind: "selection", path: tab.path, text, label: `${tab.name}: ${t("loc.slide", { n: el?.dataset.slide ?? "?" })}` });
  }

  onMount(() => {
    let mounted = true;
    let unregister: (() => void) | null = null;
    load().then(() => {
      if (!mounted || error) return;
      unregister = workspace.register(tab.id, {
        getText,
        save,
        reveal: (loc: Locator) => {
          const n = Number(loc.slide ?? loc.page);
          if (Number.isFinite(n)) tick().then(() => goTo(n));
        },
        highlight: (text) => {
          const s = slides.find(x => x.paragraphs.some(p => (drafts.get(p) ?? p.original).includes(text)) || x.notes.includes(text));
          if (s) goTo(s.index);
        },
        reload: load,
      });
    });
    document.addEventListener("selectionchange", onSelectionChange);
    return () => {
      mounted = false;
      unregister?.();
      document.removeEventListener("selectionchange", onSelectionChange);
    };
  });

  $effect(() => {
    if (active) ui.cursorInfo = slides.length ? tn("editor.slides.count", slides.length) : "";
  });
</script>

<div class="slides">
  <div class="toolbar">
    {#if editing}
      <button class="btn small" disabled={saving || loading || !drafts.size} onclick={save}>{t("common.save")}</button>
      <button class="btn small" disabled={saving || loading} onclick={cancelEdit}>{t("common.cancel")}</button>
    {:else if canEdit}
      <button class="btn small" disabled={loading || saving || !!error} onclick={() => editing = true}>{t("editor.slides.edit")}</button>
    {:else}
      <span class="muted">{t("editor.slides.readOnly")}</span>
    {/if}
    <span class="grow"></span>
    <button class="btn small" onclick={() => openWithOs(tab.path).catch((e) => ui.error(t("explorer.err.open"), e))}>
      <Icon name="open" size={14} /> {t("editor.slides.openOs")}
    </button>
  </div>
  <div class="scroll selectable" bind:this={scroller}>
    {#if error && isTooLarge(error)}
      <TooLarge {tab} />
    {:else if error}
      <div class="msg">{t("editor.slides.err", { error })}</div>
    {:else if loading}
      <div class="msg muted">{t("editor.opening")}</div>
    {:else if !slides.length}
      <div class="msg muted">{t("editor.slides.empty")}</div>
    {/if}
    {#each slides as s (s.index)}
      <div class="card" class:flash={flashIdx === s.index} data-slide={s.index}>
        <div class="num">{s.index}</div>
        <div class="body">
          {#each s.paragraphs as p, i (p)}
            {#if editing}
              <textarea rows="1" class:title={p.title} disabled={saving || loading || !p.original} value={drafts.get(p) ?? p.original}
                aria-label={t("editor.slides.paragraph", { slide: s.index, n: i + 1 })}
                onkeydown={(e) => { if (e.key === "Enter") e.preventDefault(); }}
                oninput={(e) => change(p, e.currentTarget.value)}></textarea>
            {:else if p.title}
              <h3>{p.original}</h3>
            {:else}
              <div class="text">{p.original}</div>
            {/if}
          {/each}
          {#if s.notes}
            <div class="notes"><span class="label">{t("editor.slides.notes")}</span>{s.notes}</div>
          {/if}
        </div>
      </div>
    {/each}
  </div>
</div>

<style>
  .slides {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .toolbar {
    flex: none;
    display: flex;
    gap: 6px;
    align-items: center;
    height: 36px;
    padding: 0 10px 0 14px;
    border-bottom: 1px solid var(--border);
  }
  .grow {
    flex: 1;
  }
  textarea.title { font-weight: 600; }
  textarea {
    display: block;
    width: 100%;
    box-sizing: border-box;
    margin: 4px 0;
    padding: 5px 8px;
    font: inherit;
    line-height: 1.5;
    color: var(--fg);
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: var(--radius);
    field-sizing: content;
    resize: vertical;
  }
  .btn.small {
    height: 26px;
  }
  .scroll {
    flex: 1;
    min-height: 0;
    overflow: auto;
    background: var(--bg-2);
    padding: 20px;
  }
  .msg {
    padding: 12px;
  }
  .card {
    display: flex;
    gap: 14px;
    max-width: 820px;
    margin: 0 auto 14px;
    padding: 18px 22px;
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: 8px;
    transition: box-shadow 0.3s;
  }
  .card.flash {
    box-shadow: 0 0 0 3px var(--accent-soft), 0 0 0 1px var(--accent);
  }
  .num {
    flex: none;
    width: 28px;
    height: 28px;
    border-radius: 50%;
    background: var(--bg-3);
    color: var(--fg-2);
    display: flex;
    align-items: center;
    justify-content: center;
    font-size: 12px;
    font-weight: 600;
  }
  .body {
    flex: 1;
    min-width: 0;
  }
  h3 {
    margin: 2px 0 8px;
    font-size: 16px;
  }
  .text {
    white-space: pre-wrap;
    line-height: 1.55;
    min-height: 1.55em;
  }
  .notes {
    margin-top: 12px;
    padding: 8px 12px;
    background: var(--bg-2);
    border-radius: 6px;
    color: var(--fg-2);
    white-space: pre-wrap;
  }
  .label {
    display: block;
    font-size: 11px;
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    margin-bottom: 4px;
  }
</style>
