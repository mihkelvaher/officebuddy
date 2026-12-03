<script lang="ts">
  import { onMount } from "svelte";
  import { ui } from "$lib/stores/ui.svelte";
  import { workspace } from "$lib/stores/workspace.svelte";
  import { appSettings } from "$lib/stores/settings.svelte";
  import Icon from "./Icon.svelte";
  import Lazy from "./Lazy.svelte";
  import Splitter from "./Splitter.svelte";
  import StatusBar from "./StatusBar.svelte";
  import Explorer from "$lib/explorer/Explorer.svelte";
  import EditorArea from "$lib/editors/EditorArea.svelte";
  import VersionsView from "$lib/editors/VersionsView.svelte";
  import { modKey } from "./paths";

  const KEY = "ob.layout";
  let leftW = $state(260);
  let rightW = $state(360);
  let mainEl = $state<HTMLDivElement>();

  onMount(() => {
    try {
      const s = JSON.parse(localStorage.getItem(KEY) ?? "{}");
      if (typeof s.leftW === "number") leftW = s.leftW;
      if (typeof s.rightW === "number") rightW = s.rightW;
      if (typeof s.leftCollapsed === "boolean") ui.leftCollapsed = s.leftCollapsed;
      if (typeof s.rightCollapsed === "boolean") ui.rightCollapsed = s.rightCollapsed;
      if (s.leftView === "search" || s.leftView === "explorer") ui.leftView = s.leftView;
    } catch {}
  });

  $effect(() => {
    const data = {
      leftW,
      rightW,
      leftCollapsed: ui.leftCollapsed,
      rightCollapsed: ui.rightCollapsed,
      leftView: ui.leftView,
    };
    try {
      localStorage.setItem(KEY, JSON.stringify(data));
    } catch {}
  });

  const MIN_SIDE = 180;
  const MIN_CENTER = 280;
  function maxSide(other: number) {
    const total = mainEl?.clientWidth ?? window.innerWidth;
    return Math.max(MIN_SIDE, total - other - MIN_CENTER);
  }
  function dragLeft(dx: number) {
    leftW = Math.min(maxSide(ui.rightCollapsed ? 0 : rightW), Math.max(MIN_SIDE, leftW + dx));
  }
  function dragRight(dx: number) {
    rightW = Math.min(maxSide(ui.leftCollapsed ? 0 : leftW), Math.max(260, rightW - dx));
  }

  function showView(v: "explorer" | "search") {
    if (ui.leftView === v && !ui.leftCollapsed) return;
    ui.leftView = v;
    ui.leftCollapsed = false;
  }

  function onKey(e: KeyboardEvent) {
    if (ui.dialog) return;
    if (!modKey(e)) return;
    const code = e.code;
    if (code === "KeyB" && !e.shiftKey) {
      if (e.defaultPrevented) return; // e.g. "bold" inside the document editor
      e.preventDefault();
      if (e.altKey) ui.rightCollapsed = !ui.rightCollapsed;
      else ui.leftCollapsed = !ui.leftCollapsed;
    } else if (code === "KeyS" && !e.altKey) {
      e.preventDefault();
      void workspace.save();
    } else if (code === "KeyW" && !e.altKey && !e.shiftKey) {
      e.preventDefault();
      if (workspace.activePath) void workspace.closeTab(workspace.activePath);
    } else if (code === "KeyF" && e.shiftKey) {
      e.preventDefault();
      showView("search");
    } else if (code === "KeyE" && e.shiftKey) {
      e.preventDefault();
      showView("explorer");
    } else if (code === "Comma") {
      e.preventDefault();
      ui.openSettings();
    }
  }

  function onContextMenu(e: MouseEvent) {
    const t = e.target as HTMLElement | null;
    if (!t) return;
    if (t.closest("input, textarea, [contenteditable='true'], .cm-editor, .allow-native-menu")) return;
    e.preventDefault();
  }

  async function settingsClosed() {
    ui.settingsOpen = false;
    await appSettings.load();
  }
</script>

<svelte:window onkeydown={onKey} oncontextmenu={onContextMenu} />

<div class="wb">
  <div class="main" bind:this={mainEl}>
    <aside class="side left" class:hidden={ui.leftCollapsed} style="width:{leftW}px">
      <div class="side-tabs">
        <button
          class="side-tab"
          class:active={ui.leftView === "explorer"}
          title="Files"
          onclick={() => showView("explorer")}
        >
          <Icon name="folder" size={15} /> Files
        </button>
        <button class="side-tab" class:active={ui.leftView === "search"} title="Search" onclick={() => showView("search")}>
          <Icon name="search" size={15} /> Search
        </button>
        <span class="grow"></span>
        <button class="icon-btn" title="Hide sidebar" onclick={() => (ui.leftCollapsed = true)}>
          <Icon name="sidebar-left" size={15} />
        </button>
      </div>
      <div class="view" class:hidden={ui.leftView !== "explorer"}><Explorer /></div>
      <div class="view" class:hidden={ui.leftView !== "search"}>
        <Lazy name="SearchPanel" />
      </div>
    </aside>
    {#if !ui.leftCollapsed}
      <Splitter onDrag={dragLeft} />
    {/if}
    <section class="center">
      <EditorArea />
    </section>
    {#if !ui.rightCollapsed}
      <Splitter onDrag={dragRight} />
    {/if}
    <aside class="side right" class:hidden={ui.rightCollapsed} style="width:{rightW}px">
      <Lazy name="ChatPanel" />
    </aside>
  </div>
  <StatusBar />
</div>

{#if ui.historyPath}
  <VersionsView path={ui.historyPath} onClose={() => (ui.historyPath = null)} />
{/if}

{#if ui.settingsOpen}
  <Lazy name="SettingsDialog" props={{ open: true, onClose: settingsClosed, section: ui.settingsSection }} />
{/if}

<style>
  .wb {
    position: fixed;
    inset: 0;
    display: flex;
    flex-direction: column;
    background: var(--bg);
  }
  .main {
    flex: 1;
    display: flex;
    min-height: 0;
  }
  .side {
    flex: none;
    display: flex;
    flex-direction: column;
    min-width: 0;
    background: var(--bg-2);
  }
  .side.right {
    background: var(--bg);
  }
  .hidden {
    display: none !important;
  }
  .center {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .side-tabs {
    flex: none;
    display: flex;
    align-items: center;
    gap: 2px;
    height: 38px;
    padding: 0 6px 0 8px;
  }
  .side-tab {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    height: 26px;
    padding: 0 10px;
    border: none;
    border-radius: var(--radius);
    background: transparent;
    color: var(--fg-2);
    font-weight: 500;
  }
  .side-tab:hover {
    color: var(--fg);
    background: var(--hover);
  }
  .side-tab.active {
    color: var(--fg);
    background: var(--bg-3);
  }
  .grow {
    flex: 1;
  }
  .view {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
</style>
