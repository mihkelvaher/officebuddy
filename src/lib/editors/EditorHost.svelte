<script lang="ts">
  // Lazy-loads the editor component for a tab's kind (pdf.js / tiptap only load when needed).
  import { untrack, type Component } from "svelte";
  import type { EditorTab } from "$lib/stores/workspace.svelte";

  let { tab, active }: { tab: EditorTab; active: boolean } = $props();

  type Loader = () => Promise<{ default: Component<{ tab: EditorTab; active: boolean }> }>;
  const loaders: Record<EditorTab["kind"], Loader> = {
    text: () => import("./TextEditor.svelte"),
    markdown: () => import("./TextEditor.svelte"),
    spreadsheet: () => import("./GridEditor.svelte"),
    docx: () => import("./DocxEditor.svelte"),
    pdf: () => import("./PdfViewer.svelte"),
    slides: () => import("./SlidesViewer.svelte"),
    image: () => import("./ImageViewer.svelte"),
    other: () => import("./OtherViewer.svelte"),
  };
  // kind is fixed for the life of a tab
  const promise = loaders[untrack(() => tab.kind)]();
</script>

{#await promise}
  <div class="loading">Opening…</div>
{:then m}
  <m.default {tab} {active} />
{:catch e}
  <div class="loading">Could not load the editor: {String(e)}</div>
{/await}

<style>
  .loading {
    padding: 24px;
    color: var(--fg-2);
  }
</style>
