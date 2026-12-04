<script lang="ts">
  // The "AI engine" (llama.cpp server) — install it or point to one on disk.
  import { setRuntimeFromDisk, type RuntimeBackend } from "$lib/api";
  import { models, RUNTIME_KEY } from "./models.svelte";
  import { t } from "$lib/i18n";
  import { friendlyError, pickFile } from "$lib/settings/ui";
  import DownloadBar from "./DownloadBar.svelte";
  import Icon from "$lib/chat/Icon.svelte";

  let { advanced = false }: { advanced?: boolean } = $props();
  let error = $state<string | null>(null);

  const rt = $derived(models.runtime);
  const dl = $derived(models.download(RUNTIME_KEY));
  const installing = $derived(models.isDownloading(RUNTIME_KEY));

  async function install() {
    error = null;
    try {
      await models.startRuntimeInstall(t("runtime.name"));
    } catch (e) {
      error = friendlyError(e);
    }
  }

  const isMac = $derived(models.hardware?.os === "macos");
  const isWindows = $derived(models.hardware?.os === "windows");
  const wantedMb = $derived(rt?.wantedDownloadBytes ? Math.max(1, Math.round(rt.wantedDownloadBytes / 1_000_000)) : null);
  /** Installed build differs from what the choice + graphics card call for. */
  const needsSwitch = $derived(
    !!rt?.installed && !!rt.wantedVariant && rt.variant !== "custom" && rt.wantedVariant !== rt.variant,
  );
  const backends = $derived<RuntimeBackend[]>(isWindows ? ["auto", "cpu", "vulkan", "cuda"] : ["auto", "cpu", "vulkan"]);

  function kind(variant: string | null | undefined): string {
    const v = variant ?? "";
    if (v.includes("cuda")) return t("runtime.kind.cuda");
    if (v.includes("vulkan")) return t("runtime.kind.vulkan");
    if (v.includes("metal")) return t("runtime.kind.metal");
    return t("runtime.kind.cpu");
  }
  const usesGpu = $derived(!!rt?.acceleration && rt.acceleration !== "cpu");
  const wouldUseGpu = $derived(!!rt?.wantedVariant && !/cpu$/.test(rt.wantedVariant));

  async function chooseBackend(b: RuntimeBackend) {
    error = null;
    try {
      await models.setBackend(b);
    } catch (e) {
      error = friendlyError(e);
    }
  }

  async function retryGpu() {
    if (rt) await chooseBackend(rt.backend);
  }

  async function fromDisk() {
    error = null;
    const path = await pickFile(t("runtime.binaryFilter"), []);
    if (!path) return;
    try {
      models.runtime = await setRuntimeFromDisk(path);
    } catch (e) {
      error = friendlyError(e);
    }
  }
</script>

<div class="card" class:ready={rt?.installed}>
  <div class="top">
    <div class="icon"><Icon name="cpu" size={18} /></div>
    <div class="titles">
      <div class="title">{t("runtime.name")}</div>
      <div class="why">{t("runtime.why")}</div>
    </div>
    {#if rt?.installed}
      <span class="state ok"><Icon name="check" size={14} />{t("runtime.installed")}</span>
    {/if}
  </div>
  {#if rt?.installed}
    {#if advanced}
      <div class="small muted">
        {t("runtime.version", { version: rt.version ?? "?", variant: rt.variant ?? "?" })}
        · {t("runtime.chatState", { state: t("runtime.state." + rt.chat) })}
        · {t("runtime.embedState", { state: t("runtime.state." + rt.embed) })}
      </div>
      {#if rt.error}<div class="small err">{rt.error}</div>{/if}
    {/if}
    {#if !isMac}
      <div class="small muted">
        {usesGpu ? t("runtime.uses.gpu", { gpu: rt.gpuName ?? kind(rt.variant) }) : t("runtime.uses.cpu")}
      </div>
    {/if}
    {#if rt.cpuFallback}
      <div class="small warn">{t(installing ? "runtime.fallback.switching" : "runtime.fallback.note")}</div>
      {#if advanced}
        <details class="small muted"><summary>{t("runtime.fallback.details")}</summary><pre>{rt.cpuFallback.reason}</pre></details>
        <div class="actions"><button class="btn" onclick={retryGpu}>{t("runtime.fallback.retry")}</button></div>
      {/if}
    {/if}
  {:else}
    {#if rt?.wantedVariant && !isMac}
      <div class="small muted">
        {wouldUseGpu ? t("runtime.willUse.gpu", { gpu: rt.gpuName ?? kind(rt.wantedVariant) }) : t("runtime.willUse.cpu")}
        {#if wantedMb}· {t("runtime.downloadSize", { mb: wantedMb })}{/if}
      </div>
    {/if}
    {#if dl && dl.state !== "done"}
      <DownloadBar entry={dl} oncancel={() => models.cancel(RUNTIME_KEY)} />
    {/if}
    {#if !installing}
      <div class="actions">
        <button class="btn primary" onclick={install}><Icon name="download" size={14} />{t("runtime.install")}</button>
        {#if advanced}
          <button class="btn" onclick={fromDisk}>{t("runtime.fromDisk")}</button>
        {/if}
      </div>
    {/if}
    {#if models.runtimeError && !rt}<div class="small muted">{models.runtimeError}</div>{/if}
  {/if}
  {#if advanced && rt && !isMac}
    <label class="choice small">
      <span>{t("runtime.backend.label")}</span>
      <select value={rt.backend} disabled={installing} onchange={(e) => chooseBackend(e.currentTarget.value as RuntimeBackend)}>
        {#each backends as b (b)}
          <option value={b}>{t("runtime.backend." + b)}</option>
        {/each}
      </select>
    </label>
    <div class="small muted">{t("runtime.backend.help")}</div>
    {#if needsSwitch && !installing}
      <div class="small">
        {t(rt.backend === "auto" ? "runtime.switch.noteAuto" : "runtime.switch.note", { kind: kind(rt.wantedVariant), mb: wantedMb ?? "?" })}
      </div>
      <div class="actions">
        <button class="btn primary" onclick={install}><Icon name="download" size={14} />{t("runtime.switch.button")}</button>
      </div>
    {/if}
    {#if rt.installed && dl && dl.state !== "done"}
      <DownloadBar entry={dl} oncancel={() => models.cancel(RUNTIME_KEY)} />
    {/if}
  {/if}
  {#if advanced && rt?.installed}
    <div class="actions"><button class="btn" onclick={fromDisk}>{t("runtime.fromDisk")}</button></div>
  {/if}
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
    white-space: nowrap;
  }
  .state.ok {
    color: var(--ok);
  }
  .actions {
    display: flex;
    gap: 8px;
    flex-wrap: wrap;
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
  .small {
    font-size: 0.82em;
  }
  .muted {
    color: var(--fg-2);
  }
  .err {
    color: var(--danger);
  }
  .warn {
    color: var(--warn);
  }
  .choice {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  pre {
    white-space: pre-wrap;
    margin: 4px 0 0;
    font-size: 0.95em;
  }
</style>
