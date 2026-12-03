<script lang="ts">
  import type { DownloadEntry } from "./models.svelte";
  import { t, formatBytes, formatSpeed, formatDuration } from "$lib/i18n";

  let { entry, oncancel }: { entry: DownloadEntry; oncancel?: () => void } = $props();
  const pct = $derived(entry.total > 0 ? Math.min(100, (entry.received / entry.total) * 100) : 0);
</script>

<div class="dl">
  {#if entry.state === "running" || entry.state === "verifying"}
    <div class="track" role="progressbar" aria-valuemin="0" aria-valuemax="100" aria-valuenow={Math.round(pct)}>
      <div class="fill" class:indeterminate={!entry.total || entry.state === "verifying"} style="width: {entry.total ? pct : 30}%"></div>
    </div>
    <div class="info">
      {#if entry.state === "verifying"}
        <span>{t("dl.verifying")}</span>
      {:else}
        <span>
          {formatBytes(entry.received)}{entry.total ? ` / ${formatBytes(entry.total)}` : ""}
          {#if entry.speed > 0} · {formatSpeed(entry.speed)}{/if}
          {#if entry.eta !== null && entry.speed > 0} · {t("dl.left", { time: formatDuration(entry.eta) })}{/if}
        </span>
      {/if}
      {#if oncancel && entry.state === "running"}
        <button class="cancel" onclick={oncancel}>{t("common.cancel")}</button>
      {/if}
    </div>
  {:else if entry.state === "done"}
    <div class="info ok">{t("dl.done")}</div>
  {:else if entry.state === "error"}
    <div class="info err">{t("dl.error")}{entry.error ? `: ${entry.error}` : ""}</div>
  {:else if entry.state === "cancelled"}
    <div class="info">{t("dl.cancelled")}</div>
  {/if}
</div>

<style>
  .dl {
    display: flex;
    flex-direction: column;
    gap: 4px;
    width: 100%;
  }
  .track {
    height: 6px;
    background: var(--bg-3);
    border-radius: 999px;
    overflow: hidden;
  }
  .fill {
    height: 100%;
    background: var(--accent);
    border-radius: 999px;
    transition: width 0.4s ease;
  }
  .fill.indeterminate {
    animation: slide 1.2s infinite ease-in-out;
  }
  @keyframes slide {
    from {
      transform: translateX(-100%);
    }
    to {
      transform: translateX(350%);
    }
  }
  .info {
    display: flex;
    justify-content: space-between;
    align-items: center;
    gap: 8px;
    font-size: 0.8em;
    color: var(--fg-2);
  }
  .ok {
    color: var(--ok);
  }
  .err {
    color: var(--danger);
  }
  .cancel {
    background: none;
    border: none;
    color: var(--fg-2);
    text-decoration: underline;
    font: inherit;
    cursor: pointer;
    padding: 0;
  }
</style>
