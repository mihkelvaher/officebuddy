<script lang="ts">
  import { revealInOs } from "$lib/api";
  import { ui } from "$lib/stores/ui.svelte";
  import { workspace, type EditorTab } from "$lib/stores/workspace.svelte";
  import Icon from "$lib/workbench/Icon.svelte";
  import { modLabel, revealLabel } from "$lib/workbench/paths";
  import EditorHost from "./EditorHost.svelte";
  import { proposals } from "$lib/stores/proposals.svelte";
  import { fileIcon, iconColor } from "./kinds";
  // aliased: `t` is used for tabs in this component
  import { t as tr } from "$lib/i18n";

  // Welcome tips only use <b>…</b> markup: render it as text segments instead of {@html}, so the
  // HTML sanitizer (DOMPurify) is not part of the startup bundle.
  function boldParts(s: string): { text: string; bold: boolean }[] {
    return s
      .split(/(<b>.*?<\/b>)/g)
      .filter(Boolean)
      .map((p) => (p.startsWith("<b>") && p.endsWith("</b>") ? { text: p.slice(3, -4), bold: true } : { text: p, bold: false }));
  }

  function tabMenu(e: MouseEvent, t: EditorTab) {
    e.preventDefault();
    ui.openMenu(e, [
      { label: tr("common.close"), shortcut: modLabel("W"), run: () => workspace.closeTab(t.path) },
      { label: tr("editor.tab.closeOthers"), run: () => workspace.closeOthers(t.path) },
      { label: tr("editor.tab.closeAll"), run: () => workspace.closeAll() },
      "separator",
      { label: tr("editor.tab.keepOpen"), disabled: !t.preview, run: () => workspace.pin(t.path) },
      { label: tr("common.save"), icon: "save", shortcut: modLabel("S"), disabled: !t.dirty, run: () => workspace.save(t.path) },
      "separator",
      { label: tr("explorer.menu.history"), icon: "history", run: () => (ui.historyPath = t.path) },
      { label: revealLabel(), icon: "reveal", run: () => revealInOs(t.path).catch((er) => ui.error(tr("explorer.err.reveal"), er)) },
    ]);
  }

  let tabsEl = $state<HTMLDivElement>();
  // keep the active tab visible when many tabs are open
  $effect(() => {
    void workspace.activePath;
    void workspace.tabs.length;
    queueMicrotask(() => tabsEl?.querySelector<HTMLElement>(".tab.active")?.scrollIntoView({ block: "nearest", inline: "nearest" }));
  });

  function onAux(e: MouseEvent, t: EditorTab) {
    if (e.button === 1) {
      e.preventDefault();
      void workspace.closeTab(t.path);
    }
  }

  // the assistant's pending changes in the open file: one floating bar to keep / undo them all
  const reviewCount = $derived(workspace.activePath ? proposals.pendingCount(workspace.activePath) : 0);
  let reviewBusy = $state(false);
  async function reviewAll(keep: boolean) {
    const path = workspace.activePath;
    if (!path) return;
    reviewBusy = true;
    try {
      await (keep ? proposals.acceptAll(path) : proposals.rejectAll(path));
    } finally {
      reviewBusy = false;
    }
  }
</script>

<div class="area">
  {#if workspace.tabs.length}
    <div class="tabs" role="tablist" bind:this={tabsEl}>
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
            title={t.dirty ? tr("editor.tab.closeDirty") : tr("common.close")}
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
      {#if reviewCount > 0}
        <div class="review-bar" role="toolbar" aria-label={tr("review.bar")}>
          <span class="review-n">{tr(reviewCount === 1 ? "review.inFile.one" : "review.inFile.other", { n: reviewCount })}</span>
          <button class="rb keep" disabled={reviewBusy} onclick={() => reviewAll(true)}>
            <Icon name="check" size={14} />{tr("proposals.keepAll")}
          </button>
          <button class="rb" disabled={reviewBusy} onclick={() => reviewAll(false)}>
            <Icon name="undo" size={14} />{tr("proposals.undoAll")}
          </button>
        </div>
      {/if}
    </div>
  {:else}
    <div class="welcome">
      <div class="logo">
        <Icon name="docx" size={44} stroke={1.1} color="var(--accent)" />
      </div>
      <h2>{tr("editor.welcome.title")}</h2>
      <p>{tr("editor.welcome.text")}</p>
      <ul>
        <li>{#each boldParts(tr("editor.welcome.tip1")) as p}{#if p.bold}<b>{p.text}</b>{:else}{p.text}{/if}{/each}</li>
        <li>{tr("editor.welcome.tip2")}</li>
        <li>
          {#each boldParts(tr("editor.welcome.tip3", { action: tr("explorer.menu.index") })) as p}{#if p.bold}<b>{p.text}</b>{:else}{p.text}{/if}{/each}
        </li>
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
    flex: 0 1 auto;
    min-width: 92px;
    display: flex;
    align-items: center;
    gap: 7px;
    max-width: 240px;
    padding: 0 6px 0 12px;
    border-right: 1px solid var(--border);
    color: var(--fg-2);
    position: relative;
  }
  .tab > :global(svg) {
    flex: none;
  }
  .tab:hover {
    background: var(--hover);
  }
  .tab.active {
    flex-shrink: 0;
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
    min-width: 0;
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .close {
    flex: none;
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
  .review-bar {
    position: absolute;
    left: 50%;
    bottom: 18px;
    transform: translateX(-50%);
    z-index: 20;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 8px 6px 14px;
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: 999px;
    box-shadow: 0 6px 24px rgba(0, 0, 0, 0.22);
    font-size: 0.85rem;
    white-space: nowrap;
  }
  .review-n {
    color: var(--fg-2);
    margin-right: 4px;
  }
  .rb {
    display: inline-flex;
    align-items: center;
    gap: 5px;
    padding: 4px 12px;
    border-radius: 999px;
    border: 1px solid var(--border);
    background: var(--bg-2);
    color: var(--fg);
    font: inherit;
    cursor: pointer;
  }
  .rb.keep {
    background: var(--ok);
    border-color: var(--ok);
    color: #fff;
  }
  .rb:disabled {
    opacity: 0.6;
    cursor: default;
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
