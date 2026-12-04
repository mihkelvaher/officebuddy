<script lang="ts">
  // "Search images too": optional image projector of the search model. Used by the setup wizard
  // (inside the search model card) and by Settings › Models (advanced: choose from disk, remove).
  import { models, mmprojKey } from "./models.svelte";
  import { t, formatBytes } from "$lib/i18n";
  import { askConfirm, friendlyError, pickFile } from "$lib/settings/ui";
  import DownloadBar from "./DownloadBar.svelte";

  let {
    advanced = false,
    downloadOnEnable = true,
    pendingWithModel = false,
  }: {
    /** Settings page: show "Choose from disk…" and remove. */
    advanced?: boolean;
    /** Turning the toggle on starts the projector download right away (when it is missing). */
    downloadOnEnable?: boolean;
    /** Setup wizard before the search model is downloaded: the projector comes along with it. */
    pendingWithModel?: boolean;
  } = $props();

  let error = $state<string | null>(null);
  let busy = $state(false);
  let copy = $state(true);

  const m = $derived(models.mmprojModel);
  const proj = $derived(m?.mmproj ?? null);
  const on = $derived(models.imageSearchOn);
  const installed = $derived(models.mmprojInstalled);
  const dl = $derived(m ? models.download(mmprojKey(m.id)) : null);
  const downloading = $derived(!!m && models.isDownloading(mmprojKey(m.id)));
  const ramGb = $derived(models.hardware ? Math.round(models.hardware.ramGb) : null);
  const imageError = $derived(models.runtime?.imageError ?? null);
  const sizeText = $derived(formatBytes(proj?.sizeBytes ?? 554_821_056));

  async function run(fn: () => Promise<unknown>) {
    error = null;
    busy = true;
    try {
      await fn();
    } catch (e) {
      error = friendlyError(e);
    } finally {
      busy = false;
    }
  }

  function toggle(e: Event) {
    const value = (e.currentTarget as HTMLInputElement).checked;
    void run(() => models.setImageSearch(value, downloadOnEnable));
  }

  function download() {
    if (m) void run(() => models.startMmprojDownload(m));
  }

  async function fromDisk() {
    const path = await pickFile(t("imgsearch.fileFilter"), ["gguf"]);
    if (path) await run(() => models.addMmprojFromDisk(path, copy));
  }

  async function remove() {
    const size = formatBytes(models.mmprojLocal?.sizeBytes ?? proj?.sizeBytes ?? null);
    if (!(await askConfirm(t("imgsearch.removeConfirm", { size }), t("common.remove")))) return;
    await run(() => models.removeMmproj());
  }
</script>

{#if proj || advanced || installed}
  <div class="img">
    <label class="toggle">
      <input type="checkbox" checked={on} onchange={toggle} disabled={busy} />
      <span class="label">{t("imgsearch.toggle")}</span>
    </label>
    <div class="note">
      {t("imgsearch.why")}
      {t("imgsearch.cost", { size: sizeText })}
      {#if ramGb !== null}{t("imgsearch.thisComputer", { gb: ramGb })}{/if}
    </div>

    {#if dl && dl.state !== "done" && (downloading || on)}
      <DownloadBar entry={dl} oncancel={() => m && models.cancel(mmprojKey(m.id))} />
    {/if}

    {#if on}
      {#if installed}
        {#if imageError}
          <div class="line warn" title={imageError}>{t("imgsearch.error")}</div>
        {:else}
          <div class="line ok">{t("imgsearch.ready")}</div>
        {/if}
      {:else if pendingWithModel}
        <div class="line">{t("imgsearch.withModel")}</div>
      {:else if !downloading}
        <div class="line">{t("imgsearch.notInstalled")}</div>
      {/if}
    {/if}

    {#if (on && !installed && !downloading && !pendingWithModel && proj) || (advanced && !downloading)}
      <div class="actions">
        {#if on && !installed && proj}
          <button class="btn primary" onclick={download} disabled={busy}>{t("imgsearch.download", { size: sizeText })}</button>
        {/if}
        {#if advanced}
          <button class="btn" onclick={fromDisk} disabled={busy}>{busy ? t("models.copying") : t("imgsearch.fromDisk")}</button>
          {#if installed || models.mmprojLocal}
            <button class="btn danger" onclick={remove} disabled={busy}>{t("common.remove")}</button>
          {/if}
        {/if}
      </div>
      {#if advanced}
        <label class="copy"><input type="checkbox" bind:checked={copy} /> {t("models.copyInto")}</label>
      {/if}
    {/if}
    {#if error}<div class="line err">{error}</div>{/if}
  </div>
{/if}

<style>
  .img {
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .toggle {
    display: flex;
    gap: 8px;
    align-items: center;
    cursor: pointer;
  }
  .label {
    font-weight: 600;
    font-size: 0.92em;
  }
  .note {
    font-size: 0.8em;
    color: var(--fg-2);
    padding-left: 24px;
  }
  .line {
    font-size: 0.82em;
    color: var(--fg-2);
    padding-left: 24px;
  }
  .line.ok {
    color: var(--ok);
  }
  .line.warn {
    color: var(--warn);
  }
  .line.err {
    color: var(--danger);
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
  }
  .btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font: inherit;
    font-size: 0.88em;
    padding: 6px 12px;
    border-radius: var(--radius);
    border: 1px solid var(--border);
    background: var(--bg-2);
    color: var(--fg);
    cursor: pointer;
  }
  .btn.primary {
    background: var(--accent);
    color: var(--accent-fg);
    border-color: var(--accent);
  }
  .btn.danger {
    color: var(--danger);
  }
  .btn:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .copy {
    display: flex;
    gap: 6px;
    align-items: center;
    font-size: 0.82em;
    color: var(--fg-2);
  }
</style>
