<script lang="ts" module>
  import { Marked } from "marked";
  import { sanitizeHtml } from "$lib/util/sanitize";
  import { looksLikePath, toPath } from "$lib/util/links";

  const md = new Marked({ gfm: true, breaks: true, async: false });

  export function renderMarkdown(text: string): string {
    return sanitizeHtml(md.parse(text) as string);
  }

  export { looksLikePath, toPath };
</script>

<script lang="ts">
  import { workspace } from "$lib/stores/workspace.svelte";
  import { handleLinkClick } from "$lib/util/links";
  import { toasts } from "./toastStore.svelte";
  import { t } from "$lib/i18n";

  let { text, streaming = false }: { text: string; streaming?: boolean } = $props();
  let el: HTMLDivElement | undefined = $state();

  // While streaming, re-parse at most every STREAM_MS (and only in an animation frame): parsing +
  // sanitizing the whole message on every frame is costly on slow CPUs once answers get long.
  const STREAM_MS = 80;
  let html = $state("");
  let pending = false;
  let lastRender = 0;
  $effect(() => {
    const src = text;
    if (!streaming) {
      html = renderMarkdown(src);
      lastRender = performance.now();
      return;
    }
    if (pending) return;
    pending = true;
    const wait = Math.max(0, lastRender + STREAM_MS - performance.now());
    const flush = () =>
      requestAnimationFrame(() => {
        pending = false;
        lastRender = performance.now();
        html = renderMarkdown(text);
      });
    if (wait > 0) setTimeout(flush, wait);
    else flush();
  });

  // Mark inline code that contains a file path as clickable.
  $effect(() => {
    void html;
    if (!el) return;
    for (const code of el.querySelectorAll("code")) {
      if (code.parentElement?.tagName === "PRE") continue;
      if (looksLikePath(code.textContent ?? "")) code.classList.add("file-link");
    }
  });

  async function openPath(path: string) {
    try {
      await workspace.openFile(path, null, false);
    } catch {
      toasts.show(t("chat.cantOpenFile", { name: path }), "error");
    }
  }

  function onclick(e: MouseEvent) {
    if (handleLinkClick(e)) return;
    const code = (e.target as HTMLElement).closest("code.file-link");
    if (code) openPath(toPath(code.textContent ?? ""));
  }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="md" bind:this={el} {onclick}>{@html html}</div>

<style>
  .md {
    line-height: 1.5;
    overflow-wrap: anywhere;
  }
  .md :global(p) {
    margin: 0 0 0.5em;
  }
  .md :global(p:last-child) {
    margin-bottom: 0;
  }
  .md :global(ul),
  .md :global(ol) {
    margin: 0.25em 0 0.5em;
    padding-left: 1.4em;
  }
  .md :global(h1),
  .md :global(h2),
  .md :global(h3),
  .md :global(h4) {
    font-size: 1em;
    margin: 0.75em 0 0.35em;
  }
  .md :global(code) {
    font-family: var(--font-mono);
    font-size: 0.9em;
    background: var(--bg-3);
    border-radius: 4px;
    padding: 0 0.25em;
  }
  .md :global(pre) {
    background: var(--bg-3);
    border-radius: var(--radius);
    padding: 0.5em 0.75em;
    overflow-x: auto;
  }
  .md :global(pre code) {
    background: none;
    padding: 0;
  }
  .md :global(a),
  .md :global(code.file-link) {
    color: var(--accent);
    cursor: pointer;
    text-decoration: underline;
    text-underline-offset: 2px;
  }
  .md :global(.img-blocked) {
    color: var(--fg-2);
    font-style: italic;
  }
  .md :global(img) {
    max-width: 100%;
  }
  .md :global(table) {
    border-collapse: collapse;
    margin: 0.5em 0;
    font-size: 0.92em;
  }
  .md :global(th),
  .md :global(td) {
    border: 1px solid var(--border);
    padding: 0.2em 0.5em;
    text-align: left;
  }
  .md :global(blockquote) {
    margin: 0.5em 0;
    padding-left: 0.75em;
    border-left: 3px solid var(--border);
    color: var(--fg-2);
  }
</style>
