<script lang="ts">
  import { revealInOs } from "$lib/api";
  import { ui } from "$lib/stores/ui.svelte";
  import { workspace, type EditorTab } from "$lib/stores/workspace.svelte";
  import Icon from "$lib/workbench/Icon.svelte";
  import { modLabel, revealLabel } from "$lib/workbench/paths";
  import EditorHost from "./EditorHost.svelte";
  import { fileIcon, iconColor } from "./kinds";

  function tabMenu(e: MouseEvent, t: EditorTab) {
    e.preventDefault();
    ui.openMenu(e, [
      { label: "Close", shortcut: modLabel("W"), run: () => workspace.closeTab(t.path) },
      { label: "Close Others", run: () => workspace.closeOthers(t.path) },
      { label: "Close All", run: () => workspace.closeAll() },
      "separator",
      { label: "Keep Open", disabled: !t.preview, run: () => workspace.pin(t.path) },
      { label: "Save", icon: "save", shortcut: modLabel("S"), disabled: !t.dirty, run: () => workspace.save(t.path) },
      "separator",
      { label: "File History…", icon: "history", run: () => (ui.historyPath = t.path) },
      { label: revealLabel(), icon: "reveal", run: () => revealInOs(t.path).catch((er) => ui.error("Could not show", er)) },
    ]);
  }

  function onAux(e: MouseEvent, t: EditorTab) {
    if (e.button === 1) {
      e.preventDefault();
      void workspace.closeTab(t.path);
    }
  }
</script>

<div class="area">
  {#if workspace.tabs.length}
    <div class="tabs" role="tablist">
      {#each workspace.tabs as t (t.id)}
        {@const ic = fileIcon(t.path)}
        <div
          class="tab"
          class:active={t.path === workspace.activePath}
          class:preview={t.preview}
          class:dirty={t.dirty}
          role="tab"
          tabindex="0"
          aria-selected={t.path === workspace.activePath}
          title={t.path}
          onclick={() => workspace.setActive(t.path)}
          onkeydown={(e) => e.key === "Enter" && workspace.setActive(t.path)}
          ondblclick={() => workspace.pin(t.path)}
          onauxclick={(e) => onAux(e, t)}
          onmousedown={(e) => e.button === 1 && e.preventDefault()}
          oncontextmenu={(e) => tabMenu(e, t)}
        >
          <Icon name={ic} size={15} color={iconColor(ic)} />
          <span class="name">{t.name}</span>
          <button
            class="close"
            title={t.dirty ? "Unsaved changes — close" : "Close"}
            onclick={(e) => {
              e.stopPropagation();
              void workspace.closeTab(t.path);
            }}
          >
            <span class="dot"></span>
            <span class="x"><Icon name="close" size={13} stroke={2} /></span>
          </button>
        </div>
      {/each}
    </div>
    <div class="editors">
      {#each workspace.tabs as t (t.id)}
        <div class="editor" class:hidden={t.path !== workspace.activePath}>
          <EditorHost tab={t} active={t.path === workspace.activePath} />
        </div>
      {/each}
    </div>
  {:else}
    <div class="welcome">
      <div class="logo">
        <Icon name="docx" size={44} stroke={1.1} color="var(--accent)" />
      </div>
      <h2>Nothing open yet</h2>
      <p>Pick a document in the file list on the left to view or edit it.</p>
      <ul>
        <li><b>Click</b> a file to preview it, <b>double-click</b> to keep it open.</li>
        <li>Select text in a document and ask the assistant about it on the right.</li>
        <li>Right-click a folder and choose <b>Index this folder for search</b> to search inside documents.</li>
      </ul>
    </div>
  {/if}
</div>

<style>
  .area {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .tabs {
    flex: none;
    display: flex;
    height: 38px;
    overflow-x: auto;
    overflow-y: hidden;
    background: var(--bg-2);
    border-bottom: 1px solid var(--border);
    scrollbar-width: thin;
  }
  .tabs::-webkit-scrollbar {
    height: 3px;
  }
  .tab {
    flex: none;
    display: flex;
    align-items: center;
    gap: 7px;
    max-width: 240px;
    padding: 0 6px 0 12px;
    border-right: 1px solid var(--border);
    color: var(--fg-2);
    position: relative;
  }
  .tab:hover {
    background: var(--hover);
  }
  .tab.active {
    background: var(--bg);
    color: var(--fg);
  }
  .tab.active::after {
    content: "";
    position: absolute;
    left: 0;
    right: 0;
    bottom: -1px;
    height: 1px;
    background: var(--bg);
  }
  .tab.active::before {
    content: "";
    position: absolute;
    left: 0;
    right: 0;
    top: 0;
    height: 2px;
    background: var(--accent);
  }
  .tab.preview .name {
    font-style: italic;
  }
  .name {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .close {
    width: 20px;
    height: 20px;
    display: flex;
    align-items: center;
    justify-content: center;
    border: none;
    border-radius: 4px;
    background: transparent;
    color: var(--fg-2);
    padding: 0;
  }
  .close:hover {
    background: var(--hover);
    color: var(--fg);
  }
  .close .dot {
    display: none;
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: currentColor;
  }
  .close .x {
    display: flex;
    visibility: hidden;
  }
  .tab:hover .close .x,
  .tab.active .close .x {
    visibility: visible;
  }
  .tab.dirty .close .dot {
    display: block;
  }
  .tab.dirty .close .x {
    display: none;
  }
  .tab.dirty:hover .close .dot {
    display: none;
  }
  .tab.dirty:hover .close .x {
    display: flex;
  }
  .editors {
    flex: 1;
    min-height: 0;
    position: relative;
  }
  .editor {
    position: absolute;
    inset: 0;
    display: flex;
    flex-direction: column;
  }
  .hidden {
    display: none;
  }
  .welcome {
    flex: 1;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    padding: 40px;
    color: var(--fg-2);
    text-align: center;
  }
  .welcome h2 {
    margin: 12px 0 4px;
    font-size: 18px;
    font-weight: 600;
    color: var(--fg);
  }
  .welcome ul {
    margin: 18px 0 0;
    padding: 0;
    list-style: none;
    display: flex;
    flex-direction: column;
    gap: 8px;
    max-width: 420px;
    line-height: 1.5;
  }
  .logo {
    width: 76px;
    height: 76px;
    border-radius: 18px;
    background: var(--accent-soft);
    display: flex;
    align-items: center;
    justify-content: center;
  }
</style>
