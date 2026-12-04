<script lang="ts">
  import { onMount } from "svelte";
  import { analyzeText, dataDir, installLanguageModule, listLanguages, reindexAll, type LanguageInfo } from "$lib/api";
  import { settingsStore } from "../settings.svelte";
  import { t } from "$lib/i18n";
  import { askConfirm, friendlyError, pickFile, pickFolders } from "../ui";

  let langs = $state<LanguageInfo[]>([]);
  let error = $state<string | null>(null);
  let testText = $state("");
  let analysis = $state<{ token: string; terms: string[] }[]>([]);
  let analyzing = $state(false);
  let changed = $state(false);
  let rebuilt = $state(false);
  let modulesDir = $state("");
  let installing = $state(false);
  let installed = $state(false);

  async function installModule(folder: boolean) {
    const path = folder ? (await pickFolders(false))[0] : await pickFile(t("lang.moduleZip"), ["zip"]);
    if (!path) return;
    installing = true;
    try {
      await installLanguageModule(path);
      installed = true;
      error = null;
    } catch (e) {
      error = friendlyError(e);
    } finally {
      installing = false;
    }
  }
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
    dataDir()
      .then((d) => (modulesDir = `${d}${d.includes("\\") ? "\\" : "/"}modules`))
      .catch(() => {});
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
    if (l.code === "et") return l.quality === "full" ? t("lang.etFull") : t("lang.etBasic");
    if (l.code === "en") return t("lang.en");
    return l.description;
  }

  async function rebuild() {
    if (!(await askConfirm(t("folders.rebuildConfirm"), t("folders.rebuild")))) return;
    try {
      await reindexAll();
      rebuilt = true;
      error = null;
    } catch (e) {
      error = friendlyError(e);
    }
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
            <div>
              <strong>{l.code === "et" ? t("lang.name.et") : l.code === "en" ? t("lang.name.en") : l.name}</strong>
              <span class="badge" class:full={l.quality === "full"}>{l.quality === "full" ? t("lang.quality.full") : t("lang.quality.basic")}</span>
            </div>
            <div class="muted small">{description(l)}</div>
            {#if l.code === "et"}
              {#if l.quality === "full"}
                <div class="ok small">{l.enabled ? t("lang.etFullActive") : t("lang.etFullInstalled")}</div>
              {:else}
                <div class="small hint">{t("lang.etGetFull")}</div>
                {#if installed}
                  <div class="ok small">{t("lang.moduleInstalled")}</div>
                {:else}
                  <div class="small install-row">
                    <button class="btn" disabled={installing} onclick={() => installModule(false)}>{installing ? t("common.loading") : t("lang.installZip")}</button>
                    <button class="btn" disabled={installing} onclick={() => installModule(true)}>{t("lang.installFolder")}</button>
                  </div>
                  {#if modulesDir}<div class="muted small">{t("lang.orCopyTo")} <code title={modulesDir}>{modulesDir}</code></div>{/if}
                {/if}
              {/if}
            {/if}
            {#if !l.available}<div class="warn small">{t("lang.unavailable")}</div>{/if}
          </div>
          <input type="checkbox" checked={l.enabled} disabled={!l.available} onchange={(e) => toggle(l, e.currentTarget.checked)} aria-label={l.name} />
        </li>
      {/each}
    </ul>
  {:else if !error}
    <p class="muted">{t("common.loading")}</p>
  {/if}
  {#if changed}<p class="ok small">{t("lang.changedNote")}</p>{/if}
</div>

<div class="group">
  <h3>{t("lang.afterChange")}</h3>
  <div class="field">
    <div class="label"><span>{t("folders.rebuild")}</span><span class="hint">{t("lang.reindexNote")}</span></div>
    <button class="btn" onclick={rebuild}>{t("folders.rebuild")}</button>
  </div>
  {#if rebuilt}<p class="ok small">{t("folders.rebuildStarted")}</p>{/if}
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
  .badge {
    display: inline-block;
    margin-left: 6px;
    padding: 0 6px;
    border-radius: 8px;
    border: 1px solid var(--border);
    color: var(--fg-2);
    font-size: 0.78em;
    vertical-align: 1px;
  }
  .badge.full {
    border-color: var(--ok);
    color: var(--ok);
  }
  .hint {
    color: var(--fg-2);
    margin-top: 2px;
  }
  .muted code {
    font-family: var(--font-mono);
    font-size: 0.92em;
    word-break: break-all;
  }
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
  .install-row { display: flex; gap: 6px; margin-top: 6px; flex-wrap: wrap; }
</style>
