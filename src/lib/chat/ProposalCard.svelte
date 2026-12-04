<script lang="ts" module>
  import { diffWordsWithSpace } from "diff";

  export interface DiffPart {
    text: string;
    kind: "same" | "add" | "del";
  }

  /** Word-level diff; long unchanged stretches are shortened with "…". */
  export function wordDiff(oldText: string, newText: string): DiffPart[] {
    const parts = diffWordsWithSpace(oldText, newText).map(
      (c): DiffPart => ({ text: c.value, kind: c.added ? "add" : c.removed ? "del" : "same" }),
    );
    return parts.map((p, i) => {
      if (p.kind !== "same" || p.text.length <= 120) return p;
      const first = i === 0;
      const last = i === parts.length - 1;
      if (first) return { ...p, text: "…" + p.text.slice(-60) };
      if (last) return { ...p, text: p.text.slice(0, 60) + "…" };
      return { ...p, text: p.text.slice(0, 50) + " … " + p.text.slice(-50) };
    });
  }
</script>

<script lang="ts">
  import type { EditHunk, EditProposal } from "$lib/api";
  import { proposals } from "$lib/stores/proposals.svelte";
  import { workspace } from "$lib/stores/workspace.svelte";
  import { t, basename } from "$lib/i18n";
  import Icon from "./Icon.svelte";
  import Markdown from "./Markdown.svelte";

  let { proposalId }: { proposalId: string } = $props();
  const p = $derived(proposals.get(proposalId));
  const pendingHunks = $derived(p ? p.hunks.filter((h) => h.status === "pending") : []);
  const busy = $derived(!!proposals.busy[proposalId]);
  let expanded = $state(true);

  function reveal() {
    if (!p) return;
    try {
      workspace.revealProposal($state.snapshot(p) as EditProposal);
    } catch {
      /* editor may not support it yet */
    }
  }

  function decideHunk(h: EditHunk, d: "accepted" | "rejected") {
    proposals.decide(proposalId, { [h.id]: d });
  }

  function cellValue(v: unknown): string {
    if (v === null || v === undefined) return "";
    return String(v);
  }
</script>

{#if p}
  <div class="card" class:done={!pendingHunks.length}>
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
    <div class="head" onclick={reveal} title={t("proposals.showInFile")}>
      <Icon name="file" size={14} />
      <div class="titles">
        <span class="name">{basename(p.path)}</span>
        {#if p.kind === "create"}<span class="summary">{t("proposals.newFile")}</span>
        {:else if p.hunks.some((h) => h.insert)}<span class="summary">{t("proposals.addText")}</span>
        {:else if p.summary}<span class="summary">{p.summary}</span>{/if}
      </div>
      <span class="count">
        {#if pendingHunks.length}
          {t(pendingHunks.length === 1 ? "proposals.pending.one" : "proposals.pending.other", { n: pendingHunks.length })}
        {:else}
          {t("proposals.reviewed")}
        {/if}
      </span>
      <button class="icon-btn" onclick={(e) => { e.stopPropagation(); expanded = !expanded; }} aria-label={expanded ? t("common.collapse") : t("common.expand")}>
        <Icon name={expanded ? "chevronDown" : "chevronRight"} size={14} />
      </button>
    </div>

    {#if expanded}
      <ul class="hunks">
        {#each p.hunks as h (h.id)}
          <li class="hunk" class:accepted={h.status === "accepted"} class:rejected={h.status === "rejected"}>
            <div class="diff">
              {#if p.kind === "cells" && h.cell}
                <span class="ref">{h.cell.sheet ? `${h.cell.sheet}!` : ""}{h.cell.cell}:</span>
                {#if h.oldText !== undefined && h.oldText !== null}
                  <del>{h.oldText}</del> → <ins>{h.cell.formula ? "=" + h.cell.formula.replace(/^=/, "") : cellValue(h.cell.value)}</ins>
                {:else}
                  → <ins>{h.cell.formula ? "=" + h.cell.formula.replace(/^=/, "") : cellValue(h.cell.value)}</ins>
                {/if}
              {:else if h.insert && h.newText}
                <!-- new text the assistant wrote: shown as it will look -->
                <div class="written"><Markdown text={h.newText} /></div>
              {:else}
                {#each wordDiff(h.oldText ?? "", h.newText ?? "") as part, i (i)}
                  {#if part.kind === "add"}<ins>{part.text}</ins>{:else if part.kind === "del"}<del>{part.text}</del>{:else}<span>{part.text}</span>{/if}
                {/each}
              {/if}
            </div>
            <div class="actions">
              {#if h.status === "pending"}
                <button class="btn keep" disabled={busy} onclick={() => decideHunk(h, "accepted")}>
                  <Icon name="check" size={12} />{t("proposals.keep")}
                </button>
                <button class="btn" disabled={busy} onclick={() => decideHunk(h, "rejected")}>
                  <Icon name="undo" size={12} />{t("proposals.undo")}
                </button>
              {:else if h.status === "accepted"}
                <span class="status ok">{t("proposals.kept")}</span>
              {:else}
                <span class="status">{t("proposals.undone")}</span>
              {/if}
            </div>
          </li>
        {/each}
      </ul>
      {#if pendingHunks.length > 1}
        <div class="all">
          <button class="btn keep" disabled={busy} onclick={() => proposals.decideProposal(proposalId, "accepted")}>{t("proposals.keepAll")}</button>
          <button class="btn" disabled={busy} onclick={() => proposals.decideProposal(proposalId, "rejected")}>{t("proposals.undoAll")}</button>
        </div>
      {/if}
    {/if}
  </div>
{/if}

<style>
  .card {
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg);
    margin: 6px 0;
    overflow: hidden;
  }
  .card.done {
    opacity: 0.8;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 6px 8px;
    background: var(--bg-2);
    cursor: pointer;
  }
  .titles {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .name {
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .written {
    max-height: 320px;
    overflow: auto;
    padding: 4px 8px;
    border-left: 3px solid var(--ok, #2e7d32);
    background: color-mix(in srgb, var(--ok, #2e7d32) 7%, transparent);
    border-radius: 4px;
  }
  .summary {
    color: var(--fg-2);
    font-size: 0.85em;
  }
  .count {
    color: var(--fg-2);
    font-size: 0.8em;
    white-space: nowrap;
  }
  .hunks {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .hunk {
    padding: 6px 8px;
    border-top: 1px solid var(--border);
    display: flex;
    flex-direction: column;
    gap: 4px;
  }
  .hunk.rejected .diff {
    opacity: 0.55;
  }
  .diff {
    font-size: 0.88em;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
    max-height: 180px;
    overflow: auto;
  }
  .ref {
    font-family: var(--font-mono);
    color: var(--fg-2);
    margin-right: 4px;
  }
  ins {
    text-decoration: none;
    background: color-mix(in srgb, var(--ok) 22%, transparent);
    color: var(--fg);
    border-radius: 2px;
  }
  del {
    background: color-mix(in srgb, var(--danger) 18%, transparent);
    color: var(--fg-2);
    text-decoration: line-through;
    border-radius: 2px;
  }
  .actions,
  .all {
    display: flex;
    gap: 6px;
    align-items: center;
  }
  .all {
    padding: 6px 8px;
    border-top: 1px solid var(--border);
    justify-content: flex-end;
  }
  .btn {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font: inherit;
    font-size: 0.8em;
    padding: 2px 8px;
    border-radius: var(--radius);
    border: 1px solid var(--border);
    background: var(--bg-2);
    color: var(--fg);
    cursor: pointer;
  }
  .btn.keep {
    background: var(--accent);
    color: var(--accent-fg);
    border-color: var(--accent);
  }
  .btn:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .status {
    font-size: 0.8em;
    color: var(--fg-2);
  }
  .status.ok {
    color: var(--ok);
  }
  .icon-btn {
    background: none;
    border: none;
    color: var(--fg-2);
    cursor: pointer;
    padding: 2px;
    display: inline-flex;
  }
</style>
