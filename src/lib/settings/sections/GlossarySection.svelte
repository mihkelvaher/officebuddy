<script lang="ts">
  import { onMount } from "svelte";
  import { deleteGlossary, listGlossary, upsertGlossary, type GlossaryEntry } from "$lib/api";
  import { t } from "$lib/i18n";
  import { askConfirm, friendlyError } from "../ui";
  import Icon from "$lib/chat/Icon.svelte";

  let items = $state<GlossaryEntry[]>([]);
  let loaded = $state(false);
  let error = $state<string | null>(null);
  let filter = $state("");
  let editingId = $state<number | null>(null);
  let form = $state({ term: "", definition: "", aliases: "" });
  let newForm = $state({ term: "", definition: "", aliases: "" });

  async function load() {
    try {
      items = await listGlossary();
      error = null;
    } catch (e) {
      error = friendlyError(e);
    } finally {
      loaded = true;
    }
  }

  onMount(load);

  const shown = $derived.by(() => {
    const q = filter.trim().toLowerCase();
    const list = [...items].sort((a, b) => a.term.localeCompare(b.term));
    if (!q) return list;
    return list.filter((g) => g.term.toLowerCase().includes(q) || g.definition.toLowerCase().includes(q) || (g.aliases ?? "").toLowerCase().includes(q));
  });

  async function upsert(f: { term: string; definition: string; aliases: string }, replaceId?: number) {
    const term = f.term.trim();
    const definition = f.definition.trim();
    if (!term || !definition) return false;
    try {
      const old = replaceId !== undefined ? items.find((x) => x.id === replaceId) : undefined;
      // renaming a term: remove the old entry after saving the new one
      const saved = await upsertGlossary(term, definition, f.aliases.trim() || null);
      if (old && old.term !== term && old.id !== saved.id) await deleteGlossary(old.id);
      await load();
      return true;
    } catch (e) {
      error = friendlyError(e);
      return false;
    }
  }

  async function add() {
    if (await upsert(newForm)) newForm = { term: "", definition: "", aliases: "" };
  }

  function edit(g: GlossaryEntry) {
    editingId = g.id;
    form = { term: g.term, definition: g.definition, aliases: g.aliases ?? "" };
  }

  async function saveEdit() {
    const id = editingId;
    if (id === null) return;
    if (await upsert(form, id)) editingId = null;
  }

  async function remove(g: GlossaryEntry) {
    if (!(await askConfirm(t("glossary.deleteConfirm", { term: g.term }), t("common.delete")))) return;
    try {
      await deleteGlossary(g.id);
      items = items.filter((x) => x.id !== g.id);
    } catch (e) {
      error = friendlyError(e);
    }
  }
</script>

<p class="intro">{t("glossary.intro")}</p>
{#if error}<p class="err">{error}</p>{/if}

<div class="group addform">
  <input type="text" bind:value={newForm.term} placeholder={t("glossary.term")} aria-label={t("glossary.term")} />
  <input type="text" bind:value={newForm.definition} placeholder={t("glossary.definition")} aria-label={t("glossary.definition")} class="def" />
  <input type="text" bind:value={newForm.aliases} placeholder={t("glossary.aliases")} aria-label={t("glossary.aliases")} />
  <button class="btn primary" onclick={add} disabled={!newForm.term.trim() || !newForm.definition.trim()}><Icon name="plus" size={14} />{t("common.add")}</button>
</div>

<div class="group">
  <input type="search" bind:value={filter} placeholder={t("glossary.search")} aria-label={t("glossary.search")} style="width: 100%; margin-bottom: 8px" />
  {#if shown.length}
    <table class="gl">
      <thead>
        <tr><th>{t("glossary.term")}</th><th>{t("glossary.definition")}</th><th>{t("glossary.aliases")}</th><th></th></tr>
      </thead>
      <tbody>
        {#each shown as g (g.id)}
          {#if editingId === g.id}
            <tr>
              <td><input type="text" bind:value={form.term} aria-label={t("glossary.term")} /></td>
              <td><input type="text" bind:value={form.definition} aria-label={t("glossary.definition")} /></td>
              <td><input type="text" bind:value={form.aliases} aria-label={t("glossary.aliases")} /></td>
              <td class="acts">
                <button class="btn primary" onclick={saveEdit}>{t("common.save")}</button>
                <button class="btn" onclick={() => (editingId = null)}>{t("common.cancel")}</button>
              </td>
            </tr>
          {:else}
            <tr>
              <td><strong>{g.term}</strong></td>
              <td>{g.definition}</td>
              <td class="muted">{g.aliases ?? ""}</td>
              <td class="acts">
                <button class="icon-btn" onclick={() => edit(g)} title={t("common.edit")} aria-label={t("common.edit")}><Icon name="edit" size={14} /></button>
                <button class="icon-btn" onclick={() => remove(g)} title={t("common.delete")} aria-label={t("common.delete")}><Icon name="trash" size={14} /></button>
              </td>
            </tr>
          {/if}
        {/each}
      </tbody>
    </table>
  {:else if loaded && !error}
    <p class="muted">{filter ? t("glossary.noMatch") : t("glossary.empty")}</p>
  {/if}
</div>

<style>
  .addform {
    display: flex;
    gap: 6px;
    flex-wrap: wrap;
  }
  .addform input {
    flex: 1 1 120px;
    min-width: 0;
  }
  .addform .def {
    flex: 2 1 200px;
  }
  .gl {
    width: 100%;
    border-collapse: collapse;
    font-size: 0.9em;
  }
  .gl th,
  .gl td {
    text-align: left;
    padding: 6px 8px;
    border-bottom: 1px solid var(--border);
    vertical-align: top;
  }
  .gl th {
    color: var(--fg-2);
    font-weight: 600;
  }
  .gl td input {
    width: 100%;
  }
  .acts {
    white-space: nowrap;
    text-align: right;
  }
</style>
