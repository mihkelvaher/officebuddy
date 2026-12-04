<script lang="ts">
  // One "role" (chat assistant / search by meaning) with a recommended model and three ways to get it.
  import { addModelFromDisk, type CatalogModel, type ModelRole } from "$lib/api";
  import { models } from "./models.svelte";
  import { t, formatBytes, modelName, modelDescription } from "$lib/i18n";
  import { fitText, friendlyError, pickFile } from "$lib/settings/ui";
  import DownloadBar from "./DownloadBar.svelte";
  import ImageSearchToggle from "./ImageSearchToggle.svelte";
  import Icon from "$lib/chat/Icon.svelte";

  let { role, onSkip, skipped = false }: { role: ModelRole; onSkip?: () => void; skipped?: boolean } = $props();

  let chosenId = $state<string | null>(null);
  let copy = $state(true);
  let busy = $state(false);
  let error = $state<string | null>(null);
  let showOthers = $state(false);

  const options = $derived(models.catalog.filter((m) => m.role === role));
  const chosen = $derived<CatalogModel | null>(options.find((m) => m.id === chosenId) ?? models.recommended(role));
  const dl = $derived(chosen ? models.download(chosen.id) : null);
  const downloading = $derived(!!chosen && models.isDownloading(chosen.id));
  const ready = $derived(models.roleReady(role) || (!!chosen && chosen.installed && !!models.localFor(chosen.id)));
  const activeName = $derived.by(() => {
    const p = models.activePath(role);
    if (!p) return chosen?.installed ? chosen.name : null;
    const cat = models.catalog.find((c) => models.localFor(c.id)?.path === p || p.endsWith(c.file));
    return cat?.name ?? p.split(/[\\/]/).pop() ?? p;
  });

  async function download() {
    if (!chosen) return;
    error = null;
    try {
      await models.startDownload(chosen);
      // "Search images too": save the choice and fetch the image projector together with the search model
      if (role === "embed") await models.setImageSearch(models.imageSearchOn, true);
    } catch (e) {
      error = friendlyError(e);
    }
  }

  async function fromDisk() {
    error = null;
    const path = await pickFile(t("models.ggufFilter"), ["gguf"]);
    if (!path) return;
    busy = true;
    try {
      const m = await addModelFromDisk(path, role, copy);
      await models.activate(role, m.path);
      if (role === "embed") await models.setImageSearch(models.imageSearchOn, false);
    } catch (e) {
      error = friendlyError(e);
    } finally {
      busy = false;
    }
  }

  async function useInstalled() {
    if (!chosen) return;
    const lm = models.localFor(chosen.id);
    if (!lm) return;
    try {
      await models.activate(role, lm.path);
      if (role === "embed") await models.setImageSearch(models.imageSearchOn, true);
    } catch (e) {
      error = friendlyError(e);
    }
  }

  function fitTone(m: CatalogModel) {
    return m.fit === "great" || m.fit === "ok" ? "ok" : m.fit === "slow" ? "warn" : "bad";
  }
</script>

<div class="card" class:ready class:skipped>
  <div class="top">
    <div class="icon"><Icon name={role === "chat" ? "spark" : "search"} size={18} /></div>
    <div class="titles">
      <div class="title">{role === "chat" ? t("models.role.chat") : t("models.role.embed")}</div>
      <div class="why">{role === "chat" ? t("models.role.chatWhy") : t("models.role.embedWhy")}</div>
    </div>
    {#if ready}
      <span class="state ok"><Icon name="check" size={14} />{t("models.ready")}</span>
    {:else if skipped}
      <span class="state">{t("models.skipped")}</span>
    {/if}
  </div>

  {#if ready}
    {#if activeName}<div class="muted small">{t("models.using", { name: activeName })}</div>{/if}
    {#if role === "embed"}<ImageSearchToggle downloadOnEnable />{/if}
  {:else if chosen}
    <div class="pick">
      <div class="pick-main">
        <div class="name">{chosen.name}{#if chosen.recommended}<span class="rec">{t("models.recommended")}</span>{/if}</div>
        <div class="desc">{modelDescription(chosen)}</div>
        <div class="meta">
          <span>{t("models.downloadSize", { size: formatBytes(chosen.sizeBytes) })}</span>
          <span class="fit {fitTone(chosen)}">{fitText(chosen)}</span>
        </div>
      </div>
    </div>
    {#if options.length > 1 && !downloading}
      <button class="linkish" onclick={() => (showOthers = !showOthers)}>{showOthers ? t("models.hideOthers") : t("models.otherChoices")}</button>
      {#if showOthers}
        <div class="others">
          {#each options as m (m.id)}
            <label class="other">
              <input type="radio" name="model-{role}" checked={chosen.id === m.id} onchange={() => (chosenId = m.id)} />
              <span class="oname">{modelName(m)}</span>
              <span class="muted small">{formatBytes(m.sizeBytes)}</span>
              <span class="fit small {fitTone(m)}">{fitText(m)}</span>
            </label>
          {/each}
        </div>
      {/if}
    {/if}

    {#if dl && dl.state !== "done"}
      <DownloadBar entry={dl} oncancel={() => models.cancel(chosen.id)} />
    {/if}

    {#if role === "embed" && !skipped}
      <ImageSearchToggle downloadOnEnable={downloading} pendingWithModel={!downloading} />
    {/if}

    {#if !downloading}
      <div class="actions">
        {#if chosen.installed && models.localFor(chosen.id)}
          <button class="btn primary" onclick={useInstalled}>{t("models.use")}</button>
        {:else}
          <button class="btn primary" onclick={download} disabled={chosen.fit === "too-big" && options.some((o) => o.fit !== "too-big")}>
            <Icon name="download" size={14} />{t("models.download")}
          </button>
        {/if}
        <button class="btn" onclick={fromDisk} disabled={busy}>{busy ? t("models.copying") : t("models.haveFile")}</button>
        {#if onSkip && !skipped}
          <button class="btn ghost" onclick={onSkip}>{t("common.skipForNow")}</button>
        {/if}
      </div>
      <label class="copy small"><input type="checkbox" bind:checked={copy} /> {t("models.copyInto")}</label>
    {:else}
      <div class="muted small">{t("models.keepGoing")}</div>
    {/if}
  {:else}
    <div class="muted small">{models.catalogError ?? t("models.noCatalog")}</div>
    <div class="actions">
      <button class="btn" onclick={fromDisk} disabled={busy}>{busy ? t("models.copying") : t("models.haveFile")}</button>
      {#if onSkip && !skipped}<button class="btn ghost" onclick={onSkip}>{t("common.skipForNow")}</button>{/if}
    </div>
    <label class="copy small"><input type="checkbox" bind:checked={copy} /> {t("models.copyInto")}</label>
  {/if}

  {#if skipped && role === "embed" && !ready}
    <div class="muted small">{t("models.embedSkipped")}</div>
  {/if}
  {#if error}<div class="err small">{error}</div>{/if}
</div>

<style>
  .card {
    border: 1px solid var(--border);
    border-radius: calc(var(--radius) * 1.5);
    background: var(--bg);
    padding: 14px;
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .card.ready {
    border-color: var(--ok);
  }
  .top {
    display: flex;
    gap: 10px;
    align-items: flex-start;
  }
  .icon {
    width: 32px;
    height: 32px;
    border-radius: var(--radius);
    background: var(--bg-2);
    color: var(--accent);
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
  }
  .titles {
    flex: 1;
  }
  .title {
    font-weight: 600;
  }
  .why {
    font-size: 0.85em;
    color: var(--fg-2);
  }
  .state {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: 0.85em;
    color: var(--fg-2);
    white-space: nowrap;
  }
  .state.ok {
    color: var(--ok);
  }
  .pick {
    background: var(--bg-2);
    border-radius: var(--radius);
    padding: 10px;
  }
  .name {
    font-weight: 600;
    display: flex;
    gap: 6px;
    align-items: center;
    flex-wrap: wrap;
  }
  .rec {
    font-size: 0.72em;
    font-weight: 600;
    background: var(--accent);
    color: var(--accent-fg);
    border-radius: 999px;
    padding: 1px 8px;
  }
  .desc {
    font-size: 0.85em;
    color: var(--fg-2);
    margin: 2px 0 6px;
  }
  .meta {
    display: flex;
    gap: 12px;
    font-size: 0.8em;
    color: var(--fg-2);
    flex-wrap: wrap;
  }
  .fit.ok {
    color: var(--ok);
  }
  .fit.warn {
    color: var(--warn);
  }
  .fit.bad {
    color: var(--danger);
  }
  .others {
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .other {
    display: flex;
    gap: 8px;
    align-items: center;
    font-size: 0.88em;
    cursor: pointer;
  }
  .oname {
    flex: 1;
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
  .btn.ghost {
    background: none;
    border-color: transparent;
    color: var(--fg-2);
  }
  .btn:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .linkish {
    align-self: flex-start;
    background: none;
    border: none;
    color: var(--accent);
    font: inherit;
    font-size: 0.82em;
    padding: 0;
    cursor: pointer;
    text-decoration: underline;
  }
  .copy {
    display: flex;
    gap: 6px;
    align-items: center;
    color: var(--fg-2);
  }
  .muted {
    color: var(--fg-2);
  }
  .small {
    font-size: 0.82em;
  }
  .err {
    color: var(--danger);
  }
</style>
