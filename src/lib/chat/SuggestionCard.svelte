<script lang="ts">
  import { addMemory, upsertGlossary } from "$lib/api";
  import type { MemorySuggestion } from "./chat.svelte";
  import { t } from "$lib/i18n";
  import { friendlyError } from "$lib/settings/ui";
  import { toasts } from "./toastStore.svelte";
  import Icon from "./Icon.svelte";

  let { suggestion }: { suggestion: MemorySuggestion } = $props();

  async function save() {
    suggestion.state = "saving";
    try {
      if (suggestion.kind === "glossary") await upsertGlossary(suggestion.term ?? "", suggestion.text, null);
      else await addMemory(suggestion.text);
      suggestion.state = "saved";
    } catch (e) {
      suggestion.state = "open";
      toasts.show(friendlyError(e), "error");
    }
  }
</script>

{#if suggestion.state !== "dismissed"}
  <div class="card">
    <Icon name={suggestion.kind === "glossary" ? "book" : "brain"} size={14} />
    <div class="body">
      <div class="q">{suggestion.kind === "glossary" ? t("memory.suggestGlossary") : t("memory.suggest")}</div>
      <div class="text">
        {#if suggestion.kind === "glossary" && suggestion.term}<strong>{suggestion.term}</strong> — {/if}{suggestion.text}
      </div>
      {#if suggestion.state === "saved"}
        <div class="saved">{t("memory.saved")}</div>
      {:else}
        <div class="acts">
          <button class="btn primary" disabled={suggestion.state === "saving"} onclick={save}>{t("common.save")}</button>
          <button class="btn" disabled={suggestion.state === "saving"} onclick={() => (suggestion.state = "dismissed")}>{t("common.dismiss")}</button>
        </div>
      {/if}
    </div>
  </div>
{/if}

<style>
  .card {
    display: flex;
    gap: 8px;
    border: 1px solid var(--border);
    border-left: 3px solid var(--accent);
    border-radius: var(--radius);
    background: var(--bg-2);
    padding: 8px;
    margin: 8px 0;
    font-size: 0.88em;
    color: var(--fg-2);
  }
  .body {
    flex: 1;
    min-width: 0;
  }
  .q {
    font-weight: 600;
    color: var(--fg);
  }
  .text {
    color: var(--fg);
    margin: 2px 0 6px;
    overflow-wrap: anywhere;
  }
  .acts {
    display: flex;
    gap: 6px;
  }
  .btn {
    font: inherit;
    font-size: 0.92em;
    padding: 2px 10px;
    border-radius: var(--radius);
    border: 1px solid var(--border);
    background: var(--bg);
    color: var(--fg);
    cursor: pointer;
  }
  .btn.primary {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--accent-fg);
  }
  .saved {
    color: var(--ok);
  }
</style>
