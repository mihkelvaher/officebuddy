<script lang="ts">
  import { onMount } from "svelte";
  import { addIndexRoot, estimateFolder, reindexAll, removeIndexRoot, setIndexPaused, type IndexRoot } from "$lib/api";
  import { indexing } from "../indexing.svelte";
  import { settingsStore } from "../settings.svelte";
  import { t, tn, basename, formatNumber, formatDuration, formatDate } from "$lib/i18n";
  import { askConfirm, friendlyError, pickFolders } from "../ui";
  import Icon from "$lib/chat/Icon.svelte";

  let error = $state<string | null>(null);
  let info = $state<string | null>(null);
  let adding = $state(false);

  onMount(() => {
    indexing.ensure();
    indexing.refreshRoots();
  });

  const status = $derived(indexing.status);
  const paused = $derived(status?.state === "paused");

  async function add() {
    error = null;
    info = null;
    const picked = await pickFolders(true);
    if (!picked.length) return;
    adding = true;
    const notes: string[] = [];
    const ws = [...settingsStore.value.workspaceFolders];
    for (const path of picked) {
      try {
        let est = "";
        try {
          const e = await estimateFolder(path);
          est = `${tn("onb.folders.files", e.files)}, ${t("onb.folders.time", { time: formatDuration(e.seconds) })}`;
        } catch {
          /* estimate is optional */
        }
        await addIndexRoot(path);
        if (!ws.includes(path)) ws.push(path);
        notes.push(est ? `${basename(path)}: ${est}` : basename(path));
      } catch (e) {
        error = friendlyError(e);
      }
    }
    if (ws.length !== settingsStore.value.workspaceFolders.length) await settingsStore.update({ workspaceFolders: ws });
    if (notes.length) info = t("folders.added", { list: notes.join("; ") });
    adding = false;
    await indexing.refreshRoots();
  }

  async function remove(r: IndexRoot) {
    if (!(await askConfirm(t("folders.removeConfirm", { name: basename(r.path) }), t("common.remove")))) return;
    try {
      await removeIndexRoot(r.id);
      await indexing.refreshRoots();
    } catch (e) {
      error = friendlyError(e);
    }
  }

  async function togglePause() {
    try {
      await setIndexPaused(!paused);
    } catch (e) {
      error = friendlyError(e);
    }
  }

  async function rebuild() {
    if (!(await askConfirm(t("folders.rebuildConfirm"), t("folders.rebuild")))) return;
    try {
      await reindexAll();
      info = t("folders.rebuildStarted");
    } catch (e) {
      error = friendlyError(e);
    }
  }

  function statusText(): string {
    const s = status;
    if (!s) return t("badge.unknownTip");
    switch (s.state) {
      case "scanning":
        return t("search.status.scanning");
      case "indexing":
        return t("search.status.reading", { done: formatNumber(s.done), total: formatNumber(s.total) });
      case "paused":
        return t("search.status.paused");
      case "waiting-model":
        return t("search.status.waitingModel");
      default:
        return s.semanticReady ? t("badge.readyTip") : t("search.status.wordsOnly");
    }
  }
</script>

<p class="intro">{t("folders.intro")}</p>
{#if error}<p class="err">{error}</p>{/if}
{#if info}<p class="ok small">{info}</p>{/if}

<div class="group">
  <div class="statusline">
    {#if indexing.busy}<span class="spinner" aria-hidden="true"></span>{/if}
    <span>{statusText()}</span>
    {#if status?.imagesQueued}<span class="muted small">· {tn("imgsearch.queued", status.imagesQueued)}</span>{/if}
    {#if status?.current && indexing.busy}<span class="muted small ellipsis" title={status.current}>{basename(status.current)}</span>{/if}
  </div>
  {#if indexing.busy && status?.total}
    <div class="track"><div class="fill" style="width: {indexing.percent}%"></div></div>
  {/if}
</div>

<div class="group">
  {#if indexing.roots.length}
    <ul class="list">
      {#each indexing.roots as r (r.id)}
        <li>
          <Icon name="folder" size={16} />
          <div class="grow">
            <div class="ellipsis" title={r.path}><strong>{basename(r.path)}</strong></div>
            <div class="muted small ellipsis" title={r.path}>{r.path}</div>
            <div class="small">
              {tn("onb.folders.files", r.files)}
              {#if r.done < r.files} · <span class="muted">{t("folders.doneOf", { done: formatNumber(r.done), total: formatNumber(r.files) })}</span>{/if}
              {#if r.errors} · <span class="warn" title={t("folders.errorsTip")}>{tn("folders.errors", r.errors)}</span>{/if}
              {#if r.cloudOnly} · <span class="muted" title={t("folders.cloudOnlyTip")}>{tn("folders.cloudOnly", r.cloudOnly)}</span>{/if}
              {#if r.offline}
                · <span class="warn" title={t("folders.offlineTip")}>{t("folders.offline")}</span>
              {:else if r.lastSynced}
                · <span class="muted">{t("folders.checked", { time: formatDate(r.lastSynced) })}</span>
              {/if}
            </div>
          </div>
          <button class="btn danger" onclick={() => remove(r)}>{t("common.remove")}</button>
        </li>
      {/each}
    </ul>
  {:else if indexing.rootsLoaded === false}
    <p class="muted">{t("err.notReady")}</p>
  {:else}
    <p class="muted">{t("folders.none")}</p>
  {/if}
  <div class="actions" style="margin-top: 10px">
    <button class="btn primary" onclick={add} disabled={adding}><Icon name="plus" size={14} />{adding ? t("onb.folders.adding") : t("folders.add")}</button>
    <button class="btn" onclick={togglePause} disabled={!status}>
      <Icon name={paused ? "play" : "pause"} size={14} />{paused ? t("folders.resume") : t("folders.pause")}
    </button>
    <button class="btn" onclick={rebuild}><Icon name="refresh" size={14} />{t("folders.rebuild")}</button>
  </div>
  <p class="muted small" style="margin-top: 10px">{t("folders.rebuildHint")}</p>
</div>

<style>
  .statusline {
    display: flex;
    align-items: center;
    gap: 8px;
  }
  .track {
    margin-top: 6px;
    height: 6px;
    background: var(--bg-3);
    border-radius: 999px;
    overflow: hidden;
  }
  .fill {
    height: 100%;
    background: var(--accent);
    transition: width 0.4s ease;
  }
  .spinner {
    width: 12px;
    height: 12px;
    border: 2px solid var(--border);
    border-top-color: var(--accent);
    border-radius: 50%;
    animation: spin 0.8s linear infinite;
    flex: none;
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
</style>
