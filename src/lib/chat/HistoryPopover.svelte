<script lang="ts">
  import { searchHistory, type Conversation, type HistoryHit } from "$lib/api";
  import { chat } from "./chat.svelte";
  import { t, dateGroup, formatDate, snippetHtml, type DateGroup } from "$lib/i18n";
  import { askConfirm, friendlyError } from "$lib/settings/ui";
  import { sanitizeHtml } from "$lib/util/sanitize";
  import { toasts } from "./toastStore.svelte";
  import Icon from "./Icon.svelte";

  let { onClose }: { onClose: () => void } = $props();

  let query = $state("");
  let showArchived = $state(false);
  let hits = $state<HistoryHit[]>([]);
  let searching = $state(false);
  let renaming = $state<string | null>(null);
  let renameText = $state("");
  let loadError = $state<string | null>(null);
  let input: HTMLInputElement | undefined = $state();
  let timer: ReturnType<typeof setTimeout> | null = null;
  let searchSeq = 0;

  $effect(() => {
    input?.focus();
  });

  $effect(() => {
    const archived = showArchived;
    chat.refreshConversations(archived).then((ok) => (loadError = ok ? null : t("err.notReady")));
  });

  $effect(() => {
    const q = query.trim();
    if (timer) clearTimeout(timer);
    if (q.length < 2) {
      hits = [];
      searching = false;
      return;
    }
    searching = true;
    const my = ++searchSeq;
    timer = setTimeout(async () => {
      try {
        const res = await searchHistory(q);
        if (my === searchSeq) hits = res;
      } catch {
        if (my === searchSeq) hits = [];
      } finally {
        if (my === searchSeq) searching = false;
      }
    }, 300);
  });

  const filtered = $derived.by(() => {
    const q = query.trim().toLowerCase();
    return chat.conversations.filter(
      (c) => (showArchived || !c.archived) && (!q || c.title.toLowerCase().includes(q) || c.preview.toLowerCase().includes(q)),
    );
  });

  const groupOrder: DateGroup[] = ["pinned", "today", "yesterday", "week", "older"];
  const groups = $derived.by(() => {
    const g: Record<DateGroup, Conversation[]> = { pinned: [], today: [], yesterday: [], week: [], older: [] };
    for (const c of [...filtered].sort((a, b) => b.updatedAt.localeCompare(a.updatedAt))) {
      g[c.pinned ? "pinned" : dateGroup(c.updatedAt)].push(c);
    }
    return groupOrder.filter((k) => g[k].length).map((k) => ({ key: k, items: g[k] }));
  });

  function open(id: string) {
    chat.open(id);
    onClose();
  }

  function startRename(c: Conversation) {
    renaming = c.id;
    renameText = c.title;
  }

  async function commitRename() {
    const id = renaming;
    renaming = null;
    if (!id) return;
    try {
      await chat.rename(id, renameText);
    } catch (e) {
      toasts.show(friendlyError(e), "error");
    }
  }

  async function togglePin(c: Conversation) {
    try {
      await chat.setFlags(c.id, !c.pinned, c.archived);
    } catch (e) {
      toasts.show(friendlyError(e), "error");
    }
  }

  async function toggleArchive(c: Conversation) {
    try {
      await chat.setFlags(c.id, c.pinned, !c.archived);
      if (!showArchived) await chat.refreshConversations(false);
    } catch (e) {
      toasts.show(friendlyError(e), "error");
    }
  }

  async function remove(c: Conversation) {
    if (!(await askConfirm(t("history.deleteConfirm", { title: c.title }), t("common.delete")))) return;
    try {
      await chat.remove(c.id);
    } catch (e) {
      toasts.show(friendlyError(e), "error");
    }
  }

  function onkeydown(e: KeyboardEvent) {
    if (e.key === "Escape") {
      e.stopPropagation();
      if (renaming) renaming = null;
      else onClose();
    }
  }
</script>

<!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
<div class="backdrop" onclick={onClose}></div>
<!-- svelte-ignore a11y_no_noninteractive_element_interactions -->
<div class="pop" role="dialog" aria-label={t("history.title")} tabindex="-1" {onkeydown}>
  <div class="search">
    <Icon name="search" size={14} />
    <input bind:this={input} bind:value={query} placeholder={t("history.search")} aria-label={t("history.search")} />
  </div>
  <label class="archived"><input type="checkbox" bind:checked={showArchived} /> {t("history.showArchived")}</label>

  <div class="list">
    {#if loadError && !chat.conversations.length}
      <div class="empty">{loadError}</div>
    {/if}

    {#if query.trim().length >= 2}
      <div class="group-title">{t("history.inMessages")}{#if searching}…{/if}</div>
      {#each hits as h (h.messageId)}
        <button class="hit" onclick={() => open(h.conversationId)}>
          <span class="title">{h.title}</span>
          <span class="snippet">{@html sanitizeHtml(snippetHtml(h.snippet))}</span>
          <span class="date">{formatDate(h.createdAt)}</span>
        </button>
      {:else}
        {#if !searching}<div class="empty small">{t("history.noHits")}</div>{/if}
      {/each}
    {/if}

    {#each groups as g (g.key)}
      <div class="group-title">{t("history.group." + g.key)}</div>
      {#each g.items as c (c.id)}
        <div class="item" class:active={chat.activeId === c.id} class:archived={c.archived}>
          {#if renaming === c.id}
            <!-- svelte-ignore a11y_autofocus -->
            <input
              class="rename"
              bind:value={renameText}
              autofocus
              onkeydown={(e) => {
                if (e.key === "Enter") commitRename();
                else if (e.key === "Escape") { e.stopPropagation(); renaming = null; }
              }}
              onblur={commitRename}
            />
          {:else}
            <button class="open" onclick={() => open(c.id)} title={c.preview}>
              <span class="title">{#if c.pinned}<Icon name="pin" size={11} />{/if}{c.title || t("chat.untitled")}</span>
              <span class="date">{formatDate(c.updatedAt)}</span>
            </button>
            <span class="acts">
              <button onclick={() => startRename(c)} title={t("history.rename")} aria-label={t("history.rename")}><Icon name="edit" size={12} /></button>
              <button onclick={() => togglePin(c)} title={c.pinned ? t("history.unpin") : t("history.pin")} aria-label={c.pinned ? t("history.unpin") : t("history.pin")}><Icon name="pin" size={12} /></button>
              <button onclick={() => toggleArchive(c)} title={c.archived ? t("history.unarchive") : t("history.archive")} aria-label={c.archived ? t("history.unarchive") : t("history.archive")}><Icon name="archive" size={12} /></button>
              <button onclick={() => remove(c)} title={t("common.delete")} aria-label={t("common.delete")}><Icon name="trash" size={12} /></button>
            </span>
          {/if}
        </div>
      {/each}
    {:else}
      {#if !loadError && query.trim().length < 2}<div class="empty">{t("history.empty")}</div>{/if}
    {/each}
  </div>
</div>

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    z-index: 39;
  }
  .pop {
    position: absolute;
    top: 100%;
    right: 4px;
    left: 4px;
    z-index: 40;
    margin-top: 4px;
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: var(--radius);
    box-shadow: 0 10px 30px rgb(0 0 0 / 0.2);
    display: flex;
    flex-direction: column;
    max-height: min(70vh, 520px);
    outline: none;
  }
  .search {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 8px;
    border-bottom: 1px solid var(--border);
    color: var(--fg-2);
  }
  .search input {
    flex: 1;
    border: none;
    outline: none;
    background: transparent;
    color: var(--fg);
    font: inherit;
  }
  .archived {
    font-size: 0.78em;
    color: var(--fg-2);
    padding: 4px 8px;
    display: flex;
    gap: 4px;
    align-items: center;
  }
  .list {
    overflow: auto;
    padding: 0 4px 6px;
  }
  .group-title {
    font-size: 0.72em;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    color: var(--fg-2);
    padding: 8px 6px 2px;
  }
  .item {
    display: flex;
    align-items: center;
    border-radius: 4px;
  }
  .item:hover,
  .item.active {
    background: var(--bg-2);
  }
  .item.archived {
    opacity: 0.65;
  }
  .open,
  .hit {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 6px;
    background: none;
    border: none;
    color: var(--fg);
    font: inherit;
    font-size: 0.88em;
    padding: 5px 6px;
    cursor: pointer;
    text-align: left;
  }
  .hit {
    flex-direction: column;
    align-items: stretch;
    gap: 2px;
    width: 100%;
    border-radius: 4px;
  }
  .hit:hover {
    background: var(--bg-2);
  }
  .title {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    display: inline-flex;
    align-items: center;
    gap: 4px;
  }
  .snippet {
    font-size: 0.88em;
    color: var(--fg-2);
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
  .snippet :global(mark) {
    background: color-mix(in srgb, var(--warn) 35%, transparent);
    color: inherit;
    border-radius: 2px;
  }
  .date {
    font-size: 0.8em;
    color: var(--fg-2);
    white-space: nowrap;
  }
  .acts {
    display: none;
    gap: 1px;
    padding-right: 4px;
  }
  .item:hover .acts,
  .item:focus-within .acts {
    display: inline-flex;
  }
  .acts button {
    background: none;
    border: none;
    color: var(--fg-2);
    cursor: pointer;
    padding: 3px;
    display: inline-flex;
    border-radius: 3px;
  }
  .acts button:hover {
    color: var(--fg);
    background: var(--bg-3);
  }
  .rename {
    flex: 1;
    margin: 3px;
    font: inherit;
    font-size: 0.88em;
    padding: 3px 6px;
    border: 1px solid var(--accent);
    border-radius: 4px;
    background: var(--bg);
    color: var(--fg);
  }
  .empty {
    color: var(--fg-2);
    font-size: 0.85em;
    padding: 12px 8px;
    text-align: center;
  }
  .empty.small {
    padding: 4px 8px;
    text-align: left;
  }
</style>
