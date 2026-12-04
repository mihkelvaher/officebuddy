<script lang="ts">
  import { isTooLarge } from "./fileSync";
  import TooLarge from "./TooLarge.svelte";
  import { onMount, tick } from "svelte";
  import { readBinaryFile } from "$lib/api";
  import { workspace, type EditorTab, type Locator } from "$lib/stores/workspace.svelte";
  import { ui } from "$lib/stores/ui.svelte";
  import { t } from "$lib/i18n";
  import Icon from "$lib/workbench/Icon.svelte";
  import type { PDFDocumentProxy, PDFPageProxy } from "pdfjs-dist";

  let { tab, active }: { tab: EditorTab; active: boolean } = $props();

  let scroller = $state<HTMLDivElement>();
  let doc: PDFDocumentProxy | null = null;
  let loadingTask: { destroy(): Promise<void> } | null = null;
  let pdfjs: typeof import("pdfjs-dist") | null = null;
  let numPages = $state(0);
  let sizes = $state<{ w: number; h: number }[]>([]); // at scale 1
  let zoom = $state(1);
  let fitWidth = $state(true);
  let currentPage = $state(1);
  let loading = $state(true);
  let error = $state<string | null>(null);
  const rendered = new Map<number, { scale: number; cleanup: () => void }>();
  let observer: IntersectionObserver | null = null;
  const pageEls: HTMLDivElement[] = [];
  let textCache: string | null = null;

  const scale = $derived(zoom);

  async function load() {
    loading = true;
    error = null;
    try {
      pdfjs = await import("pdfjs-dist");
      const worker = (await import("pdfjs-dist/build/pdf.worker.min.mjs?url")).default;
      pdfjs.GlobalWorkerOptions.workerSrc = worker;
      const data = await readBinaryFile(tab.path);
      const task = pdfjs.getDocument({ data });
      loadingTask = task;
      doc = await task.promise;
      numPages = doc.numPages;
      // page sizes: read the first page, assume others similar until rendered (keeps open fast)
      const p1 = await doc.getPage(1);
      const v = p1.getViewport({ scale: 1 });
      sizes = Array.from({ length: numPages }, () => ({ w: v.width, h: v.height }));
      loading = false;
      await tick();
      applyFit();
      setupObserver();
    } catch (e) {
      error = String(e);
      loading = false;
    }
  }

  function applyFit() {
    if (!fitWidth || !scroller || !sizes.length) return;
    const avail = scroller.clientWidth - 48;
    zoom = Math.max(0.25, Math.min(3, avail / sizes[0].w));
  }

  function setupObserver() {
    observer?.disconnect();
    observer = new IntersectionObserver(
      (entries) => {
        for (const en of entries) {
          const i = Number((en.target as HTMLElement).dataset.page);
          if (en.isIntersecting) void renderPage(i);
          else unrenderFar(i);
        }
      },
      { root: scroller, rootMargin: "600px 0px" },
    );
    pageEls.forEach((el) => el && observer!.observe(el));
  }

  function unrenderFar(i: number) {
    // free canvases of pages far away to keep memory low
    if (Math.abs(i - currentPage) < 4) return;
    const r = rendered.get(i);
    if (r) {
      r.cleanup();
      rendered.delete(i);
    }
  }

  async function renderPage(i: number) {
    if (!doc || !pdfjs) return;
    const s = scale;
    const prev = rendered.get(i);
    if (prev && prev.scale === s) return;
    prev?.cleanup();
    const el = pageEls[i - 1];
    if (!el) return;
    let page: PDFPageProxy;
    try {
      page = await doc.getPage(i);
    } catch {
      return;
    }
    const base = page.getViewport({ scale: 1 });
    if (base.width !== sizes[i - 1]?.w || base.height !== sizes[i - 1]?.h) {
      sizes[i - 1] = { w: base.width, h: base.height };
    }
    const viewport = page.getViewport({ scale: s });
    const dpr = window.devicePixelRatio || 1;
    const canvas = document.createElement("canvas");
    canvas.width = Math.floor(viewport.width * dpr);
    canvas.height = Math.floor(viewport.height * dpr);
    canvas.style.width = `${viewport.width}px`;
    canvas.style.height = `${viewport.height}px`;
    const textDiv = document.createElement("div");
    textDiv.className = "textLayer";
    el.replaceChildren(canvas, textDiv);
    const task = page.render({
      canvas,
      viewport,
      transform: dpr !== 1 ? [dpr, 0, 0, dpr, 0, 0] : undefined,
    });
    let textLayer: { cancel(): void } | null = null;
    rendered.set(i, {
      scale: s,
      cleanup: () => {
        task.cancel();
        textLayer?.cancel();
        el.replaceChildren();
        canvas.width = canvas.height = 0;
      },
    });
    try {
      await task.promise;
      const tl = new pdfjs.TextLayer({ textContentSource: page.streamTextContent(), container: textDiv, viewport });
      textLayer = tl;
      await tl.render();
    } catch {
      /* cancelled */
    }
  }

  // re-render visible pages when zoom changes
  $effect(() => {
    const s = scale;
    if (!doc) return;
    for (const [i, r] of rendered) if (r.scale !== s) void renderPage(i);
  });

  // Hidden tab: free the page canvases (each is several MB at HiDPI) and pdf.js page caches.
  // When the tab is shown again the IntersectionObserver re-renders the visible pages.
  $effect(() => {
    if (active || !doc) return;
    for (const r of rendered.values()) r.cleanup();
    rendered.clear();
    void doc.cleanup().catch(() => {});
  });

  let scrollQueued = false;
  function onScroll() {
    // at most once per frame (scroll events can fire faster than frames on some WebViews)
    if (scrollQueued) return;
    scrollQueued = true;
    requestAnimationFrame(() => {
      scrollQueued = false;
      updateCurrentPage();
    });
  }
  function updateCurrentPage() {
    if (!scroller || !sizes.length) return;
    const mid = scroller.scrollTop + scroller.clientHeight / 3;
    let y = 16;
    for (let i = 0; i < sizes.length; i++) {
      y += sizes[i].h * scale + 16;
      if (y > mid) {
        currentPage = i + 1;
        break;
      }
    }
    if (active) ui.cursorInfo = t("editor.pdf.cursor", { page: currentPage, total: numPages });
  }

  function goTo(p: number) {
    p = Math.max(1, Math.min(numPages, Math.floor(p)));
    const el = pageEls[p - 1];
    if (el && scroller) scroller.scrollTop = el.offsetTop - 12;
    currentPage = p;
  }

  function setZoom(z: number) {
    fitWidth = false;
    zoom = Math.max(0.25, Math.min(4, Math.round(z * 100) / 100));
  }

  async function getText(): Promise<string> {
    if (textCache !== null) return textCache;
    if (!doc) return "";
    const parts: string[] = [];
    const n = Math.min(doc.numPages, 300);
    for (let i = 1; i <= n; i++) {
      const page = await doc.getPage(i);
      const tc = await page.getTextContent();
      parts.push(`## Page ${i}\n` + tc.items.map((it) => ("str" in it ? it.str + (it.hasEOL ? "\n" : "") : "")).join(""));
    }
    textCache = parts.join("\n\n");
    return textCache;
  }

  function onSelectionChange() {
    if (!active || !scroller) return;
    const s = document.getSelection();
    if (!s || s.isCollapsed || !scroller.contains(s.anchorNode)) {
      if (s && scroller.contains(s.anchorNode)) workspace.reportSelection(null);
      return;
    }
    const text = s.toString();
    if (!text.trim()) return;
    const pageEl = (s.anchorNode instanceof Element ? s.anchorNode : s.anchorNode?.parentElement)?.closest<HTMLElement>("[data-page]");
    const page = pageEl?.dataset.page ?? String(currentPage);
    workspace.reportSelection({ kind: "selection", path: tab.path, text, label: `${tab.name}: ${t("loc.page", { n: page })}` });
  }

  onMount(() => {
    let unregister: (() => void) | null = null;
    const ro = new ResizeObserver(() => fitWidth && applyFit());
    load().then(() => {
      if (error) return;
      if (scroller) ro.observe(scroller);
      unregister = workspace.register(tab.id, {
        getText,
        reveal: (loc: Locator) => {
          const p = Number(loc.page);
          if (Number.isFinite(p)) tick().then(() => goTo(p));
        },
        highlight: () => {},
        reload: async () => {
          for (const r of rendered.values()) r.cleanup();
          rendered.clear();
          textCache = null;
          await loadingTask?.destroy();
          doc = null;
          await load();
        },
      });
    });
    document.addEventListener("selectionchange", onSelectionChange);
    return () => {
      unregister?.();
      ro.disconnect();
      observer?.disconnect();
      document.removeEventListener("selectionchange", onSelectionChange);
      for (const r of rendered.values()) r.cleanup();
      rendered.clear();
      void loadingTask?.destroy();
      doc = null;
    };
  });

  $effect(() => {
    if (active && numPages) ui.cursorInfo = t("editor.pdf.cursor", { page: currentPage, total: numPages });
  });
</script>

<div class="pdf">
  <div class="toolbar">
    <span class="pages">
      {t("editor.pdf.page")}
      <input
        class="input page-input"
        value={currentPage}
        onchange={(e) => goTo(Number((e.target as HTMLInputElement).value))}
        onkeydown={(e) => e.key === "Enter" && goTo(Number((e.target as HTMLInputElement).value))}
      />
      {t("editor.pdf.of", { n: numPages })}
    </span>
    <span class="grow"></span>
    <button class="icon-btn" title={t("editor.zoomOut")} onclick={() => setZoom(zoom / 1.15)}><Icon name="zoom-out" size={16} /></button>
    <span class="zoom">{Math.round(zoom * 100)}%</span>
    <button class="icon-btn" title={t("editor.zoomIn")} onclick={() => setZoom(zoom * 1.15)}><Icon name="zoom-in" size={16} /></button>
    <button
      class="icon-btn"
      class:active={fitWidth}
      title={t("editor.fitWidth")}
      onclick={() => {
        fitWidth = true;
        applyFit();
      }}><Icon name="fit" size={16} /></button
    >
  </div>
  {#if error && isTooLarge(error)}
    <TooLarge {tab} />
  {:else if error}
    <div class="msg">{t("editor.pdf.err", { error })}</div>
  {:else if loading}
    <div class="msg muted">{t("editor.opening")}</div>
  {/if}
  <div class="scroll" bind:this={scroller} onscroll={onScroll}>
    {#each sizes as s, i}
      <div
        class="page"
        data-page={i + 1}
        bind:this={pageEls[i]}
        style="width:{s.w * scale}px;height:{s.h * scale}px;--scale-factor:{scale};--total-scale-factor:{scale}"
      ></div>
    {/each}
  </div>
</div>

<style>
  .pdf {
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
    height: 36px;
    padding: 0 10px 0 14px;
    border-bottom: 1px solid var(--border);
  }
  .pages {
    display: flex;
    align-items: center;
    gap: 6px;
    color: var(--fg-2);
  }
  .page-input {
    width: 48px;
    height: 24px;
    text-align: center;
  }
  .zoom {
    width: 44px;
    text-align: center;
    color: var(--fg-2);
    font-size: 12px;
  }
  .grow {
    flex: 1;
  }
  .msg {
    padding: 16px;
  }
  .scroll {
    flex: 1;
    min-height: 0;
    overflow: auto;
    background: var(--bg-3);
    padding: 16px 24px;
  }
  .page {
    position: relative;
    margin: 0 auto 16px;
    background: #fff;
    box-shadow: 0 1px 4px rgba(0, 0, 0, 0.18);
  }
  .page :global(canvas) {
    display: block;
  }
  /* pdf.js text layer (selectable transparent text over the canvas), from pdf_viewer.css */
  .page :global(.textLayer) {
    position: absolute;
    text-align: initial;
    inset: 0;
    overflow: clip;
    opacity: 1;
    line-height: 1;
    letter-spacing: normal;
    word-spacing: normal;
    text-size-adjust: none;
    forced-color-adjust: none;
    transform-origin: 0 0;
    caret-color: CanvasText;
    z-index: 0;
    --min-font-size: 1;
    --text-scale-factor: calc(var(--total-scale-factor) * var(--min-font-size));
    --min-font-size-inv: calc(1 / var(--min-font-size));
  }
  .page :global(.textLayer span),
  .page :global(.textLayer br) {
    color: transparent;
    position: absolute;
    white-space: pre;
    cursor: text;
    transform-origin: 0% 0%;
    user-select: text;
    -webkit-user-select: text;
  }
  .page :global(.textLayer > :not(.markedContent)),
  .page :global(.textLayer .markedContent span:not(.markedContent)) {
    z-index: 1;
    --font-height: 0;
    font-size: calc(var(--text-scale-factor) * var(--font-height));
    --scale-x: 1;
    --rotate: 0deg;
    transform: rotate(var(--rotate)) scaleX(var(--scale-x)) scale(var(--min-font-size-inv));
  }
  .page :global(.textLayer .markedContent) {
    display: contents;
  }
  .page :global(.textLayer ::selection) {
    background: rgba(47, 111, 222, 0.3);
    color: transparent;
  }
  .page :global(.textLayer br::selection) {
    background: transparent;
  }
  .page :global(.textLayer .endOfContent) {
    display: block;
    position: absolute;
    inset: 100% 0 0;
    z-index: 0;
    cursor: default;
    user-select: none;
  }
</style>
