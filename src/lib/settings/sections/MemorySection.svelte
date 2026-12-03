<script lang="ts">
  import { onMount } from "svelte";
  import { addMemory, deleteMemory, listMemories, updateMemory, type Memory } from "$lib/api";
  import { t, formatDate } from "$lib/i18n";
  import { askConfirm, friendlyError } from "../ui";
  import Icon from "$lib/chat/Icon.svelte";

  let items = $state<Memory[]>([]);
  let loaded = $state(false);
  let error = $state<string | null>(null);
  let newText = $state("");
  let editing = $state<number | null>(null);
  let editText = $state("");

  async function load() {
    try {
      items = await listMemories();
      error = null;
    } catch (e) {
      error = friendlyError(e);
    } finally {
      loaded = true;
    }
  }

  onMount(load);

  async function add() {
    const text = newText.trim();
    if (!text) return;
    try {
      const m = await addMemory(text);
      items = [m, ...items];
      newText = "";
    } catch (e) {
      error = friendlyError(e);
    }
  }

  async function save(m: Memory) {
    const text = editText.trim();
    editing = null;
    if (!text || text === m.text) return;
    try {
      await updateMemory(m.id, text);
      m.text = text;
    } catch (e) {
      error = friendlyError(e);
    }
  }

  async function remove(m: Memory) {
    if (!(await askConfirm(t("memory.deleteConfirm"), t("common.delete")))) return;
    try {
      await deleteMemory(m.id);
      items = items.filter((x) => x.id !== m.id);
    } catch (e) {
      error = friendlyError(e);
    }
  }
</script>

<p class="intro">{t("memory.intro")}</p>
{#if error}<p class="err">{error}</p>{/if}

<div class="group">
  <div class="actions">
    <input type="text" class="grow" bind:value={newText} placeholder={t("memory.addPlaceholder")} onkeydown={(e) => e.key === "Enter" && add()} />
    <button class="btn primary" onclick={add} disabled={!newText.trim()}><Icon name="plus" size={14} />{t("common.add")}</button>
  </div>
</div>

<div class="group">
  {#if items.length}
    <ul class="list">
      {#each items as m (m.id)}
        <li>
          {#if editing === m.id}
            <!-- svelte-ignore a11y_autofocus -->
            <textarea class="grow" rows="2" bind:value={editText} autofocus
              onkeydown={(e) => { if (e.key === "Enter" && !e.shiftKey) { e.preventDefault(); save(m); } else if (e.key === "Escape") { e.stopPropagation(); editing = null; } }}
            ></textarea>
            <button class="btn primary" onclick={() => save(m)}>{t("common.save")}</button>
          {:else}
            <div class="grow">
              <div>{m.text}</div>
              <div class="muted small">{formatDate(m.createdAt)} · {m.source === "assistant" ? t("memory.fromAssistant") : t("memory.fromYou")}</div>
            </div>
            <button class="icon-btn" onclick={() => { editing = m.id; editText = m.text; }} title={t("common.edit")} aria-label={t("common.edit")}><Icon name="edit" size={14} /></button>
            <button class="icon-btn" onclick={() => remove(m)} title={t("common.delete")} aria-label={t("common.delete")}><Icon name="trash" size={14} /></button>
          {/if}
        </li>
      {/each}
    </ul>
  {:else if loaded && !error}
    <p class="muted">{t("memory.empty")}</p>
  {/if}
</div>
