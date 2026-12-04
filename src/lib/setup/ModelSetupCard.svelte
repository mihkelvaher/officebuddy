<script lang="ts">
  // "This needs a model" card for the side panels (search model above the file tree, assistant model
  // in the chat panel). Shows nothing once the role is ready. Uses the shared models store, so a
  // download started here also shows in Settings › Models and the setup wizard (and the other way round).
  import { onMount } from "svelte";
  import type { ModelRole } from "$lib/api";
  import { models, RUNTIME_KEY } from "./models.svelte";
  import { t, formatBytes } from "$lib/i18n";
  import { fitText, friendlyError, openSettings } from "$lib/settings/ui";
  import DownloadBar from "./DownloadBar.svelte";
  import Icon from "$lib/workbench/Icon.svelte";

  let { role, variant = "sidebar" }: { role: ModelRole; variant?: "sidebar" | "panel" } = $props();

  let error = $state<string | null>(null);
  let busy = $state(false);

  onMount(() => models.watchSetup());

  const needed = $derived(models.needsSetup(role));
  let listLoaded = $state(false);
  $effect(() => {
    if (needed) void models.loadForSetup().then(() => (listLoaded = true));
  });

  /** Same pick as the setup wizard: recommended for this computer's memory, never "too big" if avoidable. */
  const model = $derived(models.recommended(role));
  /**
   * The engine is shared: its download belongs to this card only while this card's own model is
   * downloading or already here (only the engine missing). Otherwise starting the other role would
   * make this card look busy too.
   */
  const ownModel = $derived(
    !model || !!models.download(model.id) || !!models.activePath(role) || !!models.localFor(model.id),
  );
  const keys = $derived(models.setupKeys(role, model).filter((k) => k !== RUNTIME_KEY || ownModel));
  const dl = $derived(models.combined(keys));
  const downloading = $derived(!!dl && (dl.state === "running" || dl.state === "verifying"));
  const failed = $derived(!downloading && (dl?.state === "error" || !!error));
  /** Download finished, waiting for the model to be switched on / the engine to report in. */
  const finishing = $derived(
    !downloading &&
      ((!!model && models.download(model.id)?.state === "done" && !models.activePath(role)) ||
        (ownModel && models.download(RUNTIME_KEY)?.state === "done" && !!models.runtime && !models.runtime.installed)),
  );
  const bytes = $derived(models.setupBytes(role, model));
  const haveLocal = $derived(!!model && !!models.localFor(model.id) && !models.activePath(role));
  const slow = $derived(!!model && !models.activePath(role) && (model.fit === "slow" || model.fit === "too-big"));
  const loading = $derived(!listLoaded && !model && !models.activePath(role));

  async function start() {
    error = null;
    busy = true;
    try {
      await models.setUpRole(role, model);
    } catch (e) {
      error = friendlyError(e);
    } finally {
      busy = false;
    }
  }
</script>

{#if needed}
  <div class="card {variant}" role="region" aria-label={role === "chat" ? t("modelSetup.chat.title") : t("modelSetup.search.title")}>
    <div class="top">
      <div class="icon"><Icon name={role === "chat" ? "chat" : "search"} size={variant === "panel" ? 20 : 16} /></div>
      <div class="title">{role === "chat" ? t("modelSetup.chat.title") : t("modelSetup.search.title")}</div>
    </div>
    <p class="text">{role === "chat" ? t("modelSetup.chat.text") : t("modelSetup.search.text")}</p>

    {#if downloading && dl}
      <DownloadBar entry={dl} oncancel={() => models.cancelAll(keys)} />
      <p class="muted small">{t("modelSetup.keepWorking")}</p>
    {:else if finishing}
      <p class="muted small"><span class="spinner"></span> {t("modelSetup.finishing")}</p>
    {:else if loading}
      <p class="muted small">{t("common.loading")}</p>
    {:else if !model && !models.activePath(role)}
      <p class="muted small">{models.catalogError ?? t("modelSetup.noList")}</p>
      <div class="actions">
        <button class="btn" onclick={() => openSettings("models")}>{t("modelSetup.openSettings")}</button>
      </div>
    {:else}
      {#if failed}
        {#if dl?.state === "error"}<DownloadBar entry={dl} />{/if}
        {#if error}<p class="err small">{error}</p>{/if}
      {/if}
      {#if bytes > 0}
        <p class="muted small">
          {t("modelSetup.size", { size: formatBytes(bytes) })}{#if slow && model} · <span class="warn">{fitText(model)}</span>{/if}
        </p>
      {/if}
      <div class="actions">
        <button class="btn primary" onclick={start} disabled={busy}>
          <Icon name={failed ? "refresh" : "download"} size={14} />
          {failed ? t("modelSetup.retry") : haveLocal ? t("models.use") : t("models.download")}
        </button>
        {#if variant === "panel"}
          <button class="linkish" onclick={() => openSettings("models")}>{t("modelSetup.moreChoices")}</button>
        {/if}
      </div>
    {/if}
  </div>
{/if}

<style>
  .card {
    border: 1px solid var(--border);
    border-radius: calc(var(--radius) * 1.5);
    background: var(--bg);
    display: flex;
    flex-direction: column;
    gap: 8px;
  }
  .card.sidebar {
    flex: none;
    margin: 0 8px 8px;
    padding: 10px 12px;
    font-size: 12.5px;
  }
  .card.panel {
    margin: 24px auto;
    max-width: 420px;
    padding: 16px;
  }
  .top {
    display: flex;
    gap: 8px;
    align-items: center;
  }
  .icon {
    width: 28px;
    height: 28px;
    border-radius: var(--radius);
    background: var(--bg-2);
    color: var(--accent);
    display: inline-flex;
    align-items: center;
    justify-content: center;
    flex: none;
  }
  .panel .icon {
    width: 34px;
    height: 34px;
  }
  .title {
    font-weight: 600;
  }
  .panel .title {
    font-size: 1.05em;
  }
  p {
    margin: 0;
  }
  .text {
    color: var(--fg-2);
    line-height: 1.4;
  }
  .actions {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: 10px;
  }
  .btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font: inherit;
    padding: 5px 12px;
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
  .btn:disabled {
    opacity: 0.6;
    cursor: default;
  }
  .linkish {
    background: none;
    border: none;
    color: var(--accent);
    font: inherit;
    font-size: 0.9em;
    padding: 0;
    cursor: pointer;
    text-decoration: underline;
  }
  .muted {
    color: var(--fg-2);
  }
  .small {
    font-size: 0.9em;
  }
  .warn {
    color: var(--warn);
  }
  .err {
    color: var(--danger);
  }
  .spinner {
    display: inline-block;
    width: 10px;
    height: 10px;
    border: 2px solid var(--border);
    border-top-color: var(--accent);
    border-radius: 50%;
    animation: spin 0.8s linear infinite;
    vertical-align: -1px;
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
</style>
