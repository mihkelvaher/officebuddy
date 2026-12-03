<script lang="ts">
  import { onMount } from "svelte";
  import { dataDir, revealInOs, type Settings } from "$lib/api";
  import { revealLabel } from "$lib/workbench/paths";
  import { settingsStore } from "../settings.svelte";
  import { models } from "$lib/setup/models.svelte";
  import { t } from "$lib/i18n";
  import { OPEN_ONBOARDING_EVENT } from "../ui";

  const s = $derived(settingsStore.value);
  const cores = $derived(models.hardware?.cores ?? 8);

  let dataPath = $state("");

  onMount(() => {
    models.loadHardware();
    dataDir()
      .then((d) => (dataPath = d))
      .catch(() => {});
  });

  function set<K extends keyof Settings>(key: K, value: Settings[K]) {
    settingsStore.update({ [key]: value } as Partial<Settings>);
  }

  function threadsLabel(n: number): string {
    if (!n) return t("general.cpu.auto");
    return t("general.cpu.cores", { n, total: cores });
  }

  function idleLabel(secs: number): string {
    if (!secs) return t("general.idle.never");
    return t("general.idle.minutes", { n: Math.round(secs / 60) });
  }

  function rerunWizard() {
    window.dispatchEvent(new CustomEvent(OPEN_ONBOARDING_EVENT));
  }
</script>

<div class="group">
  <h3>{t("general.appearance")}</h3>
  <div class="field">
    <div class="label"><span>{t("general.language")}</span><span class="hint">{t("general.languageHint")}</span></div>
    <select value={s.uiLanguage} onchange={(e) => set("uiLanguage", e.currentTarget.value)}>
      <option value="et">Eesti</option>
      <option value="en">English</option>
    </select>
  </div>
  <div class="field">
    <div class="label"><span>{t("general.theme")}</span></div>
    <select value={s.theme} onchange={(e) => set("theme", e.currentTarget.value as Settings["theme"])}>
      <option value="system">{t("general.theme.system")}</option>
      <option value="light">{t("general.theme.light")}</option>
      <option value="dark">{t("general.theme.dark")}</option>
    </select>
  </div>
</div>

<div class="group">
  <h3>{t("general.safety")}</h3>
  <div class="field">
    <div class="label"><span>{t("general.versioning")}</span><span class="hint">{t("general.versioningHint")}</span></div>
    <input type="checkbox" checked={s.versioning} onchange={(e) => set("versioning", e.currentTarget.checked)} />
  </div>
  {#if s.versioning}
    <div class="field">
      <div class="label"><span>{t("general.maxVersions")}</span><span class="hint">{t("general.maxVersionsHint")}</span></div>
      <input
        type="number"
        min="1"
        max="500"
        value={s.maxVersionsPerFile}
        onchange={(e) => set("maxVersionsPerFile", Math.max(1, Math.min(500, Number(e.currentTarget.value) || 20)))}
        style="width: 80px"
      />
    </div>
  {/if}
</div>

<div class="group">
  <h3>{t("general.performance")}</h3>
  <div class="field">
    <div class="label"><span>{t("general.battery")}</span><span class="hint">{t("general.batteryHint")}</span></div>
    <input type="checkbox" checked={s.pauseOnBattery} onchange={(e) => set("pauseOnBattery", e.currentTarget.checked)} />
  </div>
  <div class="field">
    <div class="label"><span>{t("general.cpu")}</span><span class="hint">{threadsLabel(s.maxThreads)}</span></div>
    <input type="range" min="0" max={cores} step="1" value={s.maxThreads} onchange={(e) => set("maxThreads", Number(e.currentTarget.value))} aria-label={t("general.cpu")} />
  </div>
  <div class="field">
    <div class="label"><span>{t("general.idle")}</span><span class="hint">{t("general.idleHint")}</span></div>
    <select value={String(s.modelIdleUnloadSecs)} onchange={(e) => set("modelIdleUnloadSecs", Number(e.currentTarget.value))}>
      {#each [120, 300, 600, 1800, 0] as v (v)}
        <option value={String(v)}>{idleLabel(v)}</option>
      {/each}
    </select>
  </div>
</div>

<div class="group">
  <h3>{t("general.data")}</h3>
  <div class="field">
    <div class="label">
      <span>{t("general.dataFolder")}</span>
      <span class="hint">{t("general.dataHint")}</span>
      {#if dataPath}<code class="path" title={dataPath}>{dataPath}</code>{/if}
    </div>
    <button class="btn" disabled={!dataPath} onclick={() => revealInOs(dataPath).catch(() => {})}>{revealLabel()}</button>
  </div>
</div>

<div class="group">
  <h3>{t("general.help")}</h3>
  <div class="field">
    <div class="label"><span>{t("general.wizard")}</span><span class="hint">{t("general.wizardHint")}</span></div>
    <button class="btn" onclick={rerunWizard}>{t("general.wizardButton")}</button>
  </div>
</div>

<style>
  .path {
    display: block;
    margin-top: 4px;
    font-family: var(--font-mono);
    font-size: 0.82em;
    color: var(--fg-2);
    word-break: break-all;
  }
</style>
