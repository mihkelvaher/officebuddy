<script lang="ts">
  import { onMount } from "svelte";
  import { analyzeText, listLanguages, type LanguageInfo } from "$lib/api";
  import { settingsStore } from "../settings.svelte";
  import { t } from "$lib/i18n";
  import { friendlyError } from "../ui";

  let langs = $state<LanguageInfo[]>([]);
  let error = $state<string | null>(null);
  let testText = $state("");
  let analysis = $state<{ token: string; terms: string[] }[]>([]);
  let analyzing = $state(false);
  let changed = $state(false);
  let timer: ReturnType<typeof setTimeout> | null = null;

  async function load() {
    try {
      langs = await listLanguages();
      error = null;
    } catch (e) {
      error = friendlyError(e);
    }
  }

  onMount(() => {
    load();
    return () => {
      if (timer) clearTimeout(timer);
    };
  });

  async function toggle(l: LanguageInfo, on: boolean) {
    const set = new Set(settingsStore.value.languages);
    if (on) set.add(l.code);
    else set.delete(l.code);
    l.enabled = on;
    changed = true;
    await settingsStore.update({ languages: [...set] });
    load();
  }

  function description(l: LanguageInfo): string {
    if (l.code === "et" && l.quality === "basic") return t("lang.etBasic");
    if (l.code === "en") return t("lang.en");
    return l.description;
  }

  function onTestInput() {
    if (timer) clearTimeout(timer);
    const text = testText.trim();
    if (!text) {
      analysis = [];
      return;
    }
    timer = setTimeout(async () => {
      analyzing = true;
      try {
        analysis = await analyzeText(text);
        error = null;
      } catch (e) {
        error = friendlyError(e);
      } finally {
        analyzing = false;
      }
    }, 250);
  }
</script>

<p class="intro">{t("lang.intro")}</p>
{#if error}<p class="err">{error}</p>{/if}

<div class="group">
  {#if langs.length}
    <ul class="list">
      {#each langs as l (l.code)}
        <li>
          <div class="grow">
            <div><strong>{l.name}</strong> <span class="muted small">· {l.quality === "full" ? t("lang.quality.full") : t("lang.quality.basic")}</span></div>
            <div class="muted small">{description(l)}</div>
            {#if !l.available}<div class="warn small">{t("lang.unavailable")}</div>{/if}
          </div>
          <input type="checkbox" checked={l.enabled} disabled={!l.available} onchange={(e) => toggle(l, e.currentTarget.checked)} aria-label={l.name} />
        </li>
      {/each}
    </ul>
  {:else if !error}
    <p class="muted">{t("common.loading")}</p>
  {/if}
  {#if changed}<p class="muted small">{t("lang.reindexNote")}</p>{/if}
</div>

<div class="group">
  <h3>{t("lang.test")}</h3>
  <p class="intro">{t("lang.testHint")}</p>
  <input type="text" bind:value={testText} oninput={onTestInput} placeholder={t("lang.testPlaceholder")} style="width: 100%" />
  {#if analysis.length}
    <table class="analysis">
      <thead><tr><th>{t("lang.word")}</th><th>{t("lang.searchedAs")}</th></tr></thead>
      <tbody>
        {#each analysis as a, i (i)}
          <tr>
            <td>{a.token}</td>
            <td>{#if a.terms.length}{a.terms.join(", ")}{:else}<span class="muted">{t("lang.ignored")}</span>{/if}</td>
          </tr>
        {/each}
      </tbody>
    </table>
  {:else if analyzing}
    <p class="muted small">{t("common.loading")}</p>
  {/if}
</div>

<style>
  .analysis {
    width: 100%;
    border-collapse: collapse;
    margin-top: 10px;
    font-size: 0.9em;
  }
  .analysis th,
  .analysis td {
    text-align: left;
    padding: 5px 8px;
    border-bottom: 1px solid var(--border);
  }
  .analysis th {
    color: var(--fg-2);
    font-weight: 600;
  }
  .analysis td:last-child {
    font-family: var(--font-mono);
    font-size: 0.92em;
  }
</style>
