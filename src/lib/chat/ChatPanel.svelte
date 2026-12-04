<script lang="ts">
  import { onMount, tick } from "svelte";
  import type { ContextItem } from "$lib/api";
  import { chat, isDraftId } from "./chat.svelte";
  import { workspace } from "$lib/stores/workspace.svelte";
  import { t } from "$lib/i18n";
  import { openSettings } from "$lib/settings/ui";
  import { settingsStore } from "$lib/settings/settings.svelte";
  import MessageItem from "./MessageItem.svelte";
  import Composer from "./Composer.svelte";
  import ReviewBar from "./ReviewBar.svelte";
  import HistoryPopover from "./HistoryPopover.svelte";
  import SuggestionCard from "./SuggestionCard.svelte";
  import Toasts from "./Toasts.svelte";
  import Icon from "./Icon.svelte";
  import { models } from "$lib/setup/models.svelte";
  import ModelSetupCard from "$lib/setup/ModelSetupCard.svelte";

  let historyOpen = $state(false);
  /** tab being renamed inline (double-click on its title) */
  let renaming = $state<{ id: string; text: string } | null>(null);
  let scroller: HTMLDivElement | undefined = $state();
  let composer: Composer | undefined = $state();
  let stickToBottom = true;
  let scrollQueued = false;

  onMount(() => {
    chat.init();
    settingsStore.load();
  });

  const session = $derived(chat.active);

  const starters = $derived([
    { label: t("chat.starter.find"), text: t("chat.starter.findText"), send: false },
    { label: t("chat.starter.summarize"), text: t("chat.starter.summarizeText"), send: true, needs: "file" as const },
    { label: t("chat.starter.spelling"), text: t("chat.starter.spellingText"), send: true, needs: "selection" as const },
    { label: t("chat.starter.draft"), text: t("chat.starter.draftText"), send: false },
  ]);

  function onScroll() {
    if (!scroller) return;
    stickToBottom = scroller.scrollHeight - scroller.scrollTop - scroller.clientHeight < 60;
  }

  // Follow streaming output when the user is at the bottom.
  $effect(() => {
    const s = session;
    if (!s) return;
    const last = s.messages[s.messages.length - 1];
    void s.messages.length;
    void last?.content.length;
    void last?.toolCalls?.length;
    void s.suggestions.length;
    void s.error;
    if (!stickToBottom) return;
    // coalesce: streamed tokens arrive many times per frame, and reading scrollHeight forces a layout
    if (scrollQueued) return;
    scrollQueued = true;
    tick().then(() =>
      requestAnimationFrame(() => {
        scrollQueued = false;
        if (scroller && stickToBottom) scroller.scrollTop = scroller.scrollHeight;
      }),
    );
  });

  // Jump to bottom when switching tabs.
  $effect(() => {
    void chat.activeId;
    stickToBottom = true;
  });

  function send(text: string, context: ContextItem[]) {
    stickToBottom = true;
    chat.send(text, context);
  }

  function useStarter(s: { text: string; send: boolean; needs?: "file" | "selection" }) {
    if (!session) return;
    const ok = s.needs === "file" ? !!workspace.activePath : s.needs === "selection" ? !!workspace.selection : true;
    if (s.send && ok) {
      const ctx: ContextItem[] = [];
      if (s.needs === "selection" && workspace.selection) ctx.push($state.snapshot(workspace.selection) as ContextItem);
      if (workspace.activePath) ctx.push({ kind: "file", path: workspace.activePath, label: workspace.activePath.split(/[\\/]/).pop() ?? "", text: null });
      send(s.text, ctx);
    } else {
      session.draftText = s.text;
      composer?.focus();
    }
  }

  function tabTitle(id: string): string {
    const s = chat.sessions[id];
    return s?.title || (isDraftId(id) ? t("chat.newChat") : t("chat.untitled"));
  }

  /** Focus + select on mount (the autofocus attribute is unreliable for elements added later). */
  function focusSelect(el: HTMLInputElement) {
    requestAnimationFrame(() => {
      el.focus();
      el.select();
    });
  }

  function startRename(id: string) {
    renaming = { id, text: tabTitle(id) };
  }

  async function finishRename(save: boolean) {
    const r = renaming;
    renaming = null;
    if (!r || !save) return;
    try {
      await chat.renameTab(r.id, r.text);
    } catch {
      /* keeps the old title */
    }
  }

  function onRenameKey(e: KeyboardEvent) {
    e.stopPropagation();
    if (e.key === "Enter") {
      e.preventDefault();
      finishRename(true);
    } else if (e.key === "Escape") {
      e.preventDefault();
      finishRename(false);
    }
  }

  function onTabKey(e: KeyboardEvent, id: string) {
    if (e.key === "F2") {
      e.preventDefault();
      startRename(id);
      return;
    }
    if (e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      chat.activate(id);
    }
  }
</script>

<section class="chat" aria-label={t("chat.title")}>
  <header class="head">
    <div class="tabs" role="tablist">
      {#each chat.tabs as id (id)}
        <div
          class="tab"
          class:active={chat.activeId === id}
          role="tab"
          tabindex="0"
          aria-selected={chat.activeId === id}
          onclick={() => chat.activate(id)}
          onkeydown={(e) => onTabKey(e, id)}
          onauxclick={(e) => { if (e.button === 1) chat.closeTab(id); }}
          title={`${tabTitle(id)} — ${t("chat.renameTip")}`}
        >
          {#if chat.sessions[id]?.busy}<span class="busy-dot" aria-hidden="true"></span>{/if}
          {#if renaming?.id === id}
            <input
              class="tab-rename"
              bind:value={renaming.text}
              use:focusSelect
              aria-label={t("history.rename")}
              onkeydown={onRenameKey}
              onblur={() => finishRename(true)}
              onclick={(e) => e.stopPropagation()}
            />
          {:else}
            <span class="tab-title" role="presentation" ondblclick={() => startRename(id)}>{tabTitle(id)}</span>
          {/if}
          <button class="tab-close" onclick={(e) => { e.stopPropagation(); chat.closeTab(id); }} aria-label={t("chat.closeTab")} title={t("chat.closeTab")}>
            <Icon name="x" size={11} />
          </button>
        </div>
      {/each}
    </div>
    <button class="hbtn" onclick={() => chat.newChat()} title={t("chat.newChat")} aria-label={t("chat.newChat")}><Icon name="plus" size={15} /></button>
    <button class="hbtn" onclick={() => openSettings("memory")} title={t("chat.memoryButton")} aria-label={t("chat.memoryButton")}><Icon name="brain" size={15} /></button>
    <button class="hbtn" class:on={historyOpen} onclick={() => (historyOpen = !historyOpen)} title={t("history.title")} aria-label={t("history.title")} aria-expanded={historyOpen}>
      <Icon name="history" size={15} />
    </button>
    {#if historyOpen}
      <HistoryPopover onClose={() => (historyOpen = false)} />
    {/if}
  </header>

  {#if models.needsSetup("chat")}
  <!-- no assistant model yet: a download card instead of the conversation -->
  <div class="messages"><ModelSetupCard role="chat" variant="panel" /></div>
  {:else}
  <div class="messages" bind:this={scroller} onscroll={onScroll}>
    {#if session}
      {#if session.loading}
        <div class="center muted">{t("common.loading")}</div>
      {:else if !session.messages.length}
        <div class="empty">
          <div class="hello"><Icon name="spark" size={22} /></div>
          <h3>{t("chat.emptyTitle")}</h3>
          <p class="muted">{t("chat.emptyText")}</p>
          <div class="starters">
            {#each starters as s (s.label)}
              <button class="starter" onclick={() => useStarter(s)}>{s.label}</button>
            {/each}
          </div>
        </div>
      {:else}
        {#each session.messages as m (m.id)}
          <MessageItem message={m} />
        {/each}
      {/if}

      {#each session.suggestions as sg (sg.id)}
        <SuggestionCard suggestion={sg} />
      {/each}

      {#if session.error}
        <div class="error" role="alert">
          <span>{session.error.text}</span>
          {#if session.error.noModel}
            <button class="link" onclick={() => openSettings("models")}><Icon name="settings" size={12} />{t("chat.err.openModels")}</button>
          {/if}
        </div>
      {/if}
    {/if}
  </div>

  <footer class="foot">
    <ReviewBar />
    {#if session}
      <Composer bind:this={composer} bind:text={session.draftText} bind:attached={session.attachments} busy={session.busy} waiting={session.loading} onsend={send} onstop={() => chat.stop()} />
    {/if}
  </footer>
  {/if}
  <Toasts />
</section>

<style>
  .chat {
    position: relative;
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    background: var(--bg);
    color: var(--fg);
    font-family: var(--font);
  }
  .head {
    position: relative;
    display: flex;
    align-items: center;
    gap: 2px;
    border-bottom: 1px solid var(--border);
    background: var(--bg-2);
    padding: 0 4px;
    min-height: 34px;
  }
  .tabs {
    flex: 1;
    min-width: 0;
    display: flex;
    overflow-x: auto;
    scrollbar-width: none;
  }
  .tab {
    display: flex;
    align-items: center;
    gap: 4px;
    max-width: 170px;
    padding: 6px 4px 6px 10px;
    font-size: 0.82em;
    color: var(--fg-2);
    border-bottom: 2px solid transparent;
    cursor: pointer;
    white-space: nowrap;
    user-select: none;
  }
  .tab.active {
    color: var(--fg);
    border-bottom-color: var(--accent);
    background: var(--bg);
  }
  .tab-title {
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .tab-rename {
    width: 120px;
    min-width: 0;
    font: inherit;
    color: var(--fg);
    background: var(--bg);
    border: 1px solid var(--accent);
    border-radius: 3px;
    padding: 0 4px;
  }
  .tab-close {
    visibility: hidden;
    background: none;
    border: none;
    color: var(--fg-2);
    padding: 2px;
    border-radius: 3px;
    display: inline-flex;
    cursor: pointer;
  }
  .tab:hover .tab-close,
  .tab.active .tab-close {
    visibility: visible;
  }
  .tab-close:hover {
    background: var(--bg-3);
    color: var(--fg);
  }
  .busy-dot {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--accent);
    animation: pulse 1s infinite alternate;
  }
  @keyframes pulse {
    to {
      opacity: 0.3;
    }
  }
  .hbtn {
    flex: none;
    background: none;
    border: none;
    color: var(--fg-2);
    padding: 5px;
    border-radius: var(--radius);
    display: inline-flex;
    cursor: pointer;
  }
  .hbtn:hover,
  .hbtn.on {
    color: var(--fg);
    background: var(--bg-3);
  }
  .messages {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: 8px 12px;
  }
  .foot {
    padding: 8px;
    border-top: 1px solid var(--border);
  }
  .muted {
    color: var(--fg-2);
  }
  .center {
    text-align: center;
    padding: 24px;
  }
  .empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    text-align: center;
    padding: 32px 8px 8px;
  }
  .hello {
    color: var(--accent);
  }
  .empty h3 {
    margin: 8px 0 4px;
    font-size: 1.05em;
  }
  .empty p {
    margin: 0 0 16px;
    font-size: 0.88em;
    max-width: 320px;
  }
  .starters {
    display: flex;
    flex-direction: column;
    gap: 6px;
    width: 100%;
    max-width: 320px;
  }
  .starter {
    text-align: left;
    font: inherit;
    font-size: 0.88em;
    padding: 8px 10px;
    border-radius: var(--radius);
    border: 1px solid var(--border);
    background: var(--bg-2);
    color: var(--fg);
    cursor: pointer;
  }
  .starter:hover {
    border-color: var(--accent);
  }
  .error {
    display: flex;
    flex-direction: column;
    gap: 6px;
    align-items: flex-start;
    border: 1px solid var(--danger);
    border-radius: var(--radius);
    background: color-mix(in srgb, var(--danger) 8%, var(--bg));
    padding: 8px 10px;
    margin: 8px 0;
    font-size: 0.88em;
  }
  .link {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    background: none;
    border: none;
    color: var(--accent);
    font: inherit;
    padding: 0;
    cursor: pointer;
    text-decoration: underline;
  }
</style>
