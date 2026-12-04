<script lang="ts">
  import { onMount } from "svelte";
  import { indexing } from "./indexing.svelte";
  import { openSettings } from "./ui";
  import { t, tn, formatNumber, formatDate } from "$lib/i18n";

  onMount(() => indexing.ensure());

  const s = $derived(indexing.status);
  const view = $derived.by(() => {
    const v = baseView();
    // pictures still waiting to be read for image search
    if (s?.imagesQueued) v.tip = [v.tip, tn("imgsearch.queued", s.imagesQueued)].filter(Boolean).join("\n");
    return v;
  });
  function baseView(): { text: string; tone: "busy" | "ok" | "warn" | "idle"; tip: string } {
    if (!s) return { text: t("badge.unknown"), tone: "idle", tip: t("badge.unknownTip") };
    if (indexing.rootsLoaded && !indexing.roots.length) return { text: t("badge.noFolders"), tone: "idle", tip: t("badge.noFoldersTip") };
    switch (s.state) {
      case "scanning":
        return { text: t("badge.scanning"), tone: "busy", tip: s.current ?? "" };
      case "indexing":
        return {
          text: t("badge.indexing", { pct: indexing.percent }),
          tone: "busy",
          tip: t("search.status.reading", { done: formatNumber(s.done), total: formatNumber(s.total) }) + (s.current ? `\n${s.current}` : ""),
        };
      case "paused":
        return { text: t("badge.paused"), tone: "warn", tip: s.message ?? t("badge.pausedTip") };
      case "waiting-model":
        return { text: t("badge.wordsOnly"), tone: "ok", tip: t("search.status.waitingModel") };
      default: {
        const tip = [s.semanticReady ? t("badge.readyTip") : t("search.status.wordsOnly")];
        if (s.offlineRoots) tip.push(tn("badge.offline", s.offlineRoots));
        if (s.lastSynced) tip.push(t("badge.checked", { time: formatDate(s.lastSynced) }));
        return { text: t("badge.ready"), tone: s.offlineRoots ? "warn" : "ok", tip: tip.join("\n") };
      }
    }
  }
</script>

<button class="badge {view.tone}" onclick={() => openSettings("folders")} title={view.tip}>
  {#if view.tone === "busy"}
    <span class="spinner" aria-hidden="true"></span>
  {:else}
    <span class="dot" aria-hidden="true"></span>
  {/if}
  <span>{view.text}</span>
</button>

<style>
  .badge {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    background: none;
    border: none;
    color: var(--fg-2);
    font: inherit;
    font-size: 0.78em;
    padding: 1px 6px;
    border-radius: var(--radius);
    cursor: pointer;
    white-space: nowrap;
  }
  .badge:hover {
    background: var(--bg-3);
    color: var(--fg);
  }
  .dot {
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--fg-2);
  }
  .ok .dot {
    background: var(--ok);
  }
  .warn .dot {
    background: var(--warn);
  }
  .spinner {
    width: 9px;
    height: 9px;
    border: 2px solid var(--border);
    border-top-color: var(--accent);
    border-radius: 50%;
    animation: spin 0.8s linear infinite;
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
</style>
