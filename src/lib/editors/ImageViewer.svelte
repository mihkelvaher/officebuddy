<script lang="ts">
  import { isTooLarge } from "./fileSync";
  import TooLarge from "./TooLarge.svelte";
  import { onMount } from "svelte";
  import { readBinaryFile } from "$lib/api";
  import { workspace, type EditorTab } from "$lib/stores/workspace.svelte";
  import { ui } from "$lib/stores/ui.svelte";
  import Icon from "$lib/workbench/Icon.svelte";
  import { extOf, formatBytes } from "$lib/workbench/paths";
  import { t } from "$lib/i18n";

  let { tab, active }: { tab: EditorTab; active: boolean } = $props();
  let url = $state<string | null>(null);
  let error = $state<string | null>(null);
  let fit = $state(true);
  let zoom = $state(1);
  let natural = $state({ w: 0, h: 0 });
  let size = $state(0);

  const MIME: Record<string, string> = {
    png: "image/png",
    jpg: "image/jpeg",
    jpeg: "image/jpeg",
    gif: "image/gif",
    webp: "image/webp",
    svg: "image/svg+xml",
    bmp: "image/bmp",
    ico: "image/x-icon",
    avif: "image/avif",
  };

  async function load() {
    error = null;
    try {
      const bytes = await readBinaryFile(tab.path);
      size = bytes.byteLength;
      if (url) URL.revokeObjectURL(url);
      url = URL.createObjectURL(new Blob([bytes as BlobPart], { type: MIME[extOf(tab.path)] ?? "application/octet-stream" }));
    } catch (e) {
      error = String(e);
    }
  }

  onMount(() => {
    let unregister: (() => void) | null = null;
    load().then(() => {
      unregister = workspace.register(tab.id, { getText: () => "", reload: load });
    });
    return () => {
      unregister?.();
      if (url) URL.revokeObjectURL(url);
    };
  });

  $effect(() => {
    if (active && natural.w) ui.cursorInfo = `${natural.w} × ${natural.h} px · ${formatBytes(size)}`;
  });
</script>

<div class="img-view">
  <div class="toolbar">
    <span class="grow"></span>
    <button
      class="icon-btn"
      title={t("editor.zoomOut")}
      onclick={() => {
        fit = false;
        zoom = Math.max(0.05, zoom / 1.25);
      }}><Icon name="zoom-out" size={16} /></button
    >
    <span class="zoom">{fit ? t("editor.fit") : Math.round(zoom * 100) + "%"}</span>
    <button
      class="icon-btn"
      title={t("editor.zoomIn")}
      onclick={() => {
        fit = false;
        zoom = Math.min(16, zoom * 1.25);
      }}><Icon name="zoom-in" size={16} /></button
    >
    <button class="icon-btn" class:active={fit} title={t("editor.fitWindow")} onclick={() => (fit = true)}><Icon name="fit" size={16} /></button>
    <button
      class="tb"
      onclick={() => {
        fit = false;
        zoom = 1;
      }}>100%</button
    >
  </div>
  <div class="stage" class:fit>
    {#if error && isTooLarge(error)}
      <TooLarge {tab} />
    {:else if error}
      <div class="msg">{t("editor.err.image", { error })}</div>
    {:else if url}
      <img
        src={url}
        alt={tab.name}
        style={fit ? "" : `width:${natural.w * zoom}px;height:${natural.h * zoom}px`}
        onload={(e) => {
          const im = e.currentTarget as HTMLImageElement;
          natural = { w: im.naturalWidth, h: im.naturalHeight };
        }}
      />
    {/if}
  </div>
</div>

<style>
  .img-view {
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
    padding: 0 10px;
    border-bottom: 1px solid var(--border);
  }
  .grow {
    flex: 1;
  }
  .zoom {
    width: 44px;
    text-align: center;
    color: var(--fg-2);
    font-size: 12px;
  }
  .tb {
    border: none;
    background: transparent;
    color: var(--fg-2);
    font-size: 12px;
    padding: 0 6px;
  }
  .stage {
    flex: 1;
    min-height: 0;
    overflow: auto;
    display: flex;
    align-items: safe center;
    justify-content: safe center;
    padding: 20px;
    background-color: var(--bg-2);
    background-image: linear-gradient(45deg, var(--bg-3) 25%, transparent 25%), linear-gradient(-45deg, var(--bg-3) 25%, transparent 25%),
      linear-gradient(45deg, transparent 75%, var(--bg-3) 75%), linear-gradient(-45deg, transparent 75%, var(--bg-3) 75%);
    background-size: 20px 20px;
    background-position: 0 0, 0 10px, 10px -10px, -10px 0;
  }
  .stage.fit img {
    max-width: 100%;
    max-height: 100%;
    object-fit: contain;
  }
  img {
    flex: none;
    image-rendering: auto;
    box-shadow: 0 1px 4px rgba(0, 0, 0, 0.15);
  }
  .msg {
    color: var(--danger);
  }
</style>
