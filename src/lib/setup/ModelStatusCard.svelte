<script lang="ts">
  // Settings › Models: one plain card per model ("Search model" / "Assistant model") with its status,
  // size and Download / Remove / change actions. Engine details stay in the "Advanced" section.
  import { addModelFromDisk, deleteModel, type CatalogModel, type LocalModel, type ModelRole } from "$lib/api";
  import { models, RUNTIME_KEY } from "./models.svelte";
  import { t, formatBytes, modelName, modelDescription } from "$lib/i18n";
  import { askConfirm, fitText, friendlyError, pickFile } from "$lib/settings/ui";
  import DownloadBar from "./DownloadBar.svelte";
  import ImageSearchToggle from "./ImageSearchToggle.svelte";
  import Icon from "$lib/workbench/Icon.svelte";

  let { role }: { role: ModelRole } = $props();

  let error = $state<string | null>(null);
  let busy = $state(false);
  let showList = $state(false);
  let copy = $state(true);

  const options = $derived(models.catalog.filter((m) => m.role === role));
  const recommended = $derived(models.recommended(role));
  const activePath = $derived(models.activePath(role));
  const activeLocal = $derived<LocalModel | null>(models.local.find((l) => models.isActive(l, role)) ?? null);
  const activeCat = $derived<CatalogModel | null>(
    activeLocal?.catalogId
      ? (models.catalog.find((c) => c.id === activeLocal.catalogId) ?? null)
      : activePath
        ? (models.catalog.find((c) => activePath === c.file || activePath.endsWith("/" + c.file) || activePath.endsWith("\\" + c.file)) ?? null)
        : null,
  );
  const activeName = $derived(activeCat ? modelName(activeCat) : (activeLocal?.fileName ?? activePath?.split(/[\\/]/).pop() ?? ""));
  const activeSize = $derived(activeLocal?.sizeBytes ?? activeCat?.sizeBytes ?? null);

  // a model picked in the list wins; otherwise the recommended one
  let pickedId = $state<string | null>(null);
  const target = $derived(options.find((m) => m.id === pickedId) ?? recommended);
  const rt = $derived(models.runtime);
  const engineMissing = $derived(!!rt && !rt.installed);
  // model + engine as one bar (the image search file has its own bar in the toggle below);
  // an engine update while the model already works is not "downloading" for this card
  const keys = $derived(
    activePath
      ? engineMissing
        ? [RUNTIME_KEY]
        : []
      : models.setupKeys(role, target).filter((k) => !k.startsWith("mmproj:")),
  );
  const dl = $derived(models.combined(keys));
  const downloading = $derived(!!dl && (dl.state === "running" || dl.state === "verifying"));
  const procState = $derived(rt ? (role === "chat" ? rt.chat : rt.embed) : "stopped");
  type Status = "missing" | "downloading" | "ready" | "starting" | "running" | "problem";
  const status = $derived.by<Status>(() => {
    if (downloading) return "downloading";
    if (!activePath) return "missing";
    if (engineMissing) return "missing";
    if (procState === "ready") return "running";
    if (procState === "starting") return "starting";
    if (procState === "error") return "problem";
    return "ready";
  });
  const usesGpu = $derived(!!rt?.acceleration && rt.acceleration !== "cpu");
  const fallback = $derived(role === "chat" && !!rt?.cpuFallback && !!activePath);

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

  function download(m: CatalogModel | null) {
    pickedId = m?.id ?? null;
    void run(() => models.setUpRole(role, m));
  }

  /** Switch to another model of this role (downloads it first when needed). */
  function useModel(m: CatalogModel) {
    const local = models.localFor(m.id);
    if (local) void run(() => models.activate(role, local.path));
    else {
      pickedId = m.id;
      void run(() => models.startDownload(m));
    }
  }

  async function removeFile(lm: LocalModel) {
    if (!(await askConfirm(t("models.removeConfirmActive", { name: models.catalog.find((c) => c.id === lm.catalogId)?.name ?? lm.fileName, size: formatBytes(lm.sizeBytes) }), t("common.remove")))) return;
    await run(async () => {
      if (models.isActive(lm, role)) await models.activate(role, null);
      await deleteModel(lm.path);
      await Promise.all([models.refreshLocal(), models.refreshCatalog()]);
    });
  }

  async function removeActive() {
    if (activeLocal) return removeFile(activeLocal);
    if (!(await askConfirm(t("models.removeConfirmActive", { name: activeName, size: formatBytes(activeSize) }), t("common.remove")))) return;
    await run(() => models.activate(role, null));
  }

  async function fromDisk() {
    const path = await pickFile(t("models.ggufFilter"), ["gguf"]);
    if (!path) return;
    await run(async () => {
      const m = await addModelFromDisk(path, role, copy);
      await models.activate(role, m.path);
    });
  }

  function fitTone(m: CatalogModel) {
    return m.fit === "great" || m.fit === "ok" ? "ok" : m.fit === "slow" ? "warn" : "bad";
  }

  const statusText = $derived(
    {
      missing: t("models.status.missing"),
      downloading: t("models.status.downloading"),
      ready: t("models.status.ready"),
      starting: t("models.status.starting"),
      running: t("models.status.running"),
      problem: t("models.status.problem"),
    }[status],
  );
</script>

<div class="card" class:ready={status === "ready" || status === "running"}>
  <div class="top">
    <div class="icon"><Icon name={role === "chat" ? "chat" : "search"} size={18} /></div>
    <div class="titles">
      <div class="title">{role === "chat" ? t("models.card.chat") : t("models.card.search")}</div>
      <div class="why">{role === "chat" ? t("models.card.chatWhy") : t("models.card.searchWhy")}</div>
    </div>
    <span class="state {status}">
      {#if status === "ready" || status === "running"}<Icon name="check" size={14} />{/if}
      {statusText}
    </span>
  </div>

  {#if activePath}
    <div class="pick">
      <div class="name">{activeName}</div>
      <div class="meta">
        {#if activeSize}<span>{t("models.size", { size: formatBytes(activeSize) })}</span>{/if}
        {#if fallback}
          <span class="warn">{t("models.runsOn.fallback")}</span>
        {:else if status === "running" || status === "starting"}
          <span>{usesGpu ? (rt?.gpuName ? t("models.runsOn.gpuNamed", { gpu: rt.gpuName }) : t("models.runsOn.gpu")) : t("models.runsOn.cpu")}</span>
        {/if}
      </div>
    </div>
    {#if fallback}<div class="small muted">{t("models.runsOn.fallbackHint")}</div>{/if}
    {#if status === "problem"}<div class="small warn">{t("models.status.problemHint")}</div>{/if}
  {:else if target}
    <div class="pick">
      <div class="name">{modelName(target)}{#if target.recommended}<span class="rec">{t("models.recommended")}</span>{/if}</div>
      <div class="desc">{modelDescription(target)}</div>
      <div class="meta">
        <span>{t("models.downloadSize", { size: formatBytes(target.sizeBytes) })}</span>
        <span class="fit {fitTone(target)}">{fitText(target)}</span>
      </div>
    </div>
  {:else}
    <div class="small muted">{models.catalogError ?? t("models.notChosen")}</div>
  {/if}

  {#if dl && dl.state !== "done" && dl.state !== "cancelled"}
    <DownloadBar entry={dl} oncancel={() => models.cancelAll(keys)} />
  {/if}

  {#if !downloading}
    <div class="actions">
      {#if !activePath}
        {#if target}
          <button class="btn primary" onclick={() => download(target)} disabled={busy}>
            <Icon name={dl?.state === "error" ? "refresh" : "download"} size={14} />{dl?.state === "error" ? t("modelSetup.retry") : models.localFor(target.id) ? t("models.use") : t("models.download")}
          </button>
        {/if}
      {:else if engineMissing}
        <button class="btn primary" onclick={() => download(null)} disabled={busy}>
          <Icon name={dl?.state === "error" ? "refresh" : "download"} size={14} />{dl?.state === "error" ? t("modelSetup.retry") : t("models.download")}
        </button>
      {:else}
        <button class="btn danger" onclick={removeActive} disabled={busy}><Icon name="trash" size={14} />{t("common.remove")}</button>
      {/if}
      <button class="btn" onclick={() => (showList = !showList)} aria-expanded={showList}>{showList ? t("models.hideChange") : t("models.change")}</button>
    </div>
  {/if}

  {#if showList}
    <ul class="list">
      {#each options as m (m.id)}
        {@const local = models.localFor(m.id)}
        {@const active = !!local && models.isActive(local, role)}
        {@const mdl = models.download(m.id)}
        <li>
          <div class="grow">
            <div><strong>{modelName(m)}</strong>{#if m.recommended} <span class="muted small">· {t("models.recommended")}</span>{/if}{#if active} <span class="ok small">· {t("models.active")}</span>{/if}</div>
            <div class="muted small">{modelDescription(m)}</div>
            <div class="small"><span class="muted">{formatBytes(m.sizeBytes)}</span> · <span class="fit {fitTone(m)}">{fitText(m)}</span></div>
            {#if mdl && mdl.state !== "done" && !(activePath === null && m.id === target?.id)}<DownloadBar entry={mdl} oncancel={() => models.cancel(m.id)} />{/if}
          </div>
          <div class="actions">
            {#if local}
              {#if !active}<button class="btn" onclick={() => useModel(m)} disabled={busy}>{t("models.use")}</button>{/if}
              <button class="btn danger" onclick={() => removeFile(local)} disabled={busy}>{t("common.delete")}</button>
            {:else if !models.isDownloading(m.id)}
              <button class="btn" onclick={() => useModel(m)} disabled={busy}>{t("models.download")}</button>
            {/if}
          </div>
        </li>
      {/each}
    </ul>
    <div class="actions">
      <button class="btn" onclick={fromDisk} disabled={busy}>{busy ? t("models.copying") : t("models.haveFile")}</button>
      <label class="small muted copy"><input type="checkbox" bind:checked={copy} /> {t("models.copyInto")}</label>
    </div>
  {/if}

  {#if role === "embed"}<ImageSearchToggle advanced />{/if}
  {#if error}<div class="small err">{error}</div>{/if}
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
    margin-bottom: 12px;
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
  .state.ready,
  .state.running {
    color: var(--ok);
  }
  .state.downloading,
  .state.starting {
    color: var(--accent);
  }
  .state.problem {
    color: var(--warn);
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
    word-break: break-word;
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
    margin-top: 2px;
  }
  .fit.ok,
  .ok {
    color: var(--ok);
  }
  .fit.warn,
  .warn {
    color: var(--warn);
  }
  .fit.bad,
  .err {
    color: var(--danger);
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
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
  .list {
    list-style: none;
    margin: 0;
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .list li {
    display: flex;
    gap: 10px;
    align-items: flex-start;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
  }
  .grow {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .copy {
    display: flex;
    gap: 6px;
    align-items: center;
  }
  .muted {
    color: var(--fg-2);
  }
  .small {
    font-size: 0.82em;
  }
</style>
