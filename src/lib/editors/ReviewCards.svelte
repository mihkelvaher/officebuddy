<script lang="ts">
  // The assistant's pending changes shown in the document: a small card under each changed
  // place with the new text and Keep / Undo. The editor marks the old text and tells us where a
  // change is (`locate`, client coordinates); cards follow scrolling. Changes on pages that are
  // not painted yet have no place and show no card (the floating bar still counts them).
  import type { EditHunk, EditProposal } from "$lib/api";
  import { proposals } from "$lib/stores/proposals.svelte";
  import { wordDiff } from "$lib/chat/ProposalCard.svelte";
  import Markdown from "$lib/chat/Markdown.svelte";
  import Icon from "$lib/workbench/Icon.svelte";
  import { t } from "$lib/i18n";

  let {
    path,
    container,
    scroller,
    locate,
    pageRight,
    tick = 0,
  }: {
    path: string;
    /** positioned element the cards are placed in */
    container: HTMLElement;
    /** element that scrolls the document */
    scroller: HTMLElement;
    locate: (h: EditHunk) => DOMRect | null;
    /** right edge of the page (client x): with room beside it, cards sit in that margin */
    pageRight?: () => number | null;
    /** bump when the document's layout changed */
    tick?: number;
  } = $props();

  type Item = { p: EditProposal; h: EditHunk };
  const items = $derived.by((): Item[] => {
    const out: Item[] = [];
    for (const p of proposals.forPath(path)) {
      if (p.kind === "cells") continue;
      for (const h of p.hunks) if (h.status === "pending" && h.newText != null) out.push({ p, h });
    }
    return out;
  });

  let side = $state(false);
  let pos = $state<Record<string, { top: number; left: number; width: number }>>({});
  const cards: Record<string, HTMLElement> = {};
  let frame = 0;

  function place() {
    frame = 0;
    const box = container.getBoundingClientRect();
    const view = scroller.getBoundingClientRect();
    const found: { id: string; top: number; left: number; width: number }[] = [];
    // beside the page (like Word comments) when there is room, else under the changed paragraph
    const pr = pageRight?.() ?? null;
    const margin = pr != null ? box.right - pr - 20 : 0;
    const beside = margin >= 220;
    side = beside;
    for (const { h } of items) {
      const r = locate(h);
      if (!r || r.bottom < view.top - 400 || r.top > view.bottom + 400) continue;
      if (beside) {
        found.push({ id: h.id, top: r.top - box.top, left: pr! - box.left + 12, width: Math.min(320, margin) });
      } else {
        const width = Math.max(240, Math.min(r.width, 520));
        const left = Math.min(Math.max(8, r.left - box.left), box.width - width - 8);
        found.push({ id: h.id, top: r.bottom - box.top + 4, left, width });
      }
    }
    // keep cards from covering each other
    found.sort((a, b) => a.top - b.top);
    let floor = -Infinity;
    const next: typeof pos = {};
    // only inside the visible part of the document (never over the toolbar)
    const minTop = view.top - box.top;
    const maxTop = view.bottom - box.top - 24;
    for (const f of found) {
      const top = Math.max(f.top, floor);
      floor = top + (cards[f.id]?.offsetHeight ?? 60) + 6;
      if (top < minTop || top > maxTop) continue;
      next[f.id] = { top, left: f.left, width: f.width };
    }
    pos = next;
  }

  function schedule() {
    if (!frame) frame = requestAnimationFrame(place);
  }

  $effect(() => {
    void items;
    void tick;
    schedule();
  });
  $effect(() => {
    const s = scroller;
    s.addEventListener("scroll", schedule, { passive: true });
    const ro = new ResizeObserver(schedule);
    ro.observe(s);
    return () => {
      s.removeEventListener("scroll", schedule);
      ro.disconnect();
      if (frame) cancelAnimationFrame(frame);
    };
  });

  function decide(p: EditProposal, h: EditHunk, d: "accepted" | "rejected") {
    void proposals.decide(p.id, { [h.id]: d });
  }
</script>

{#each items as { p, h } (h.id)}
  {@const at = pos[h.id]}
  <div
    class="card"
    class:side
    class:hidden={!at}
    bind:this={cards[h.id]}
    style:top={at ? `${at.top}px` : "0"}
    style:left={at ? `${at.left}px` : "0"}
    style:width={at ? `${at.width}px` : "auto"}
    role="group"
    aria-label={t("review.change")}
  >
    <div class="body">
      {#if h.insert}
        <div class="label">{t(h.insert === "start" ? "review.addStart" : "review.addEnd")}</div>
        <div class="added"><Markdown text={h.newText ?? ""} /></div>
      {:else}
        <div class="diff">
          {#each wordDiff(h.oldText ?? "", h.newText ?? "") as part, i (i)}
            {#if part.kind === "add"}<ins>{part.text}</ins>{:else if part.kind === "del"}<del>{part.text}</del>{:else}<span>{part.text}</span>{/if}
          {/each}
        </div>
      {/if}
    </div>
    <div class="actions">
      <button class="btn keep" disabled={!!proposals.busy[p.id]} onclick={() => decide(p, h, "accepted")} title={t("editor.hunk.keep")}>
        <Icon name="check" size={13} /><span>{t("editor.hunk.keep")}</span>
      </button>
      <button class="btn" disabled={!!proposals.busy[p.id]} onclick={() => decide(p, h, "rejected")} title={t("editor.hunk.undo")} aria-label={t("editor.hunk.undo")}>
        <Icon name="undo" size={13} />
      </button>
    </div>
  </div>
{/each}

<style>
  .card {
    position: absolute;
    z-index: 5;
    display: flex;
    align-items: flex-start;
    gap: 4px;
    background: var(--bg);
    color: var(--fg);
    border: 1px solid var(--border);
    border-left: 3px solid var(--accent);
    border-radius: var(--radius);
    box-shadow: 0 4px 16px rgba(0, 0, 0, 0.18);
    font-size: 0.85rem;
    line-height: 1.45;
    user-select: text;
    -webkit-user-select: text;
  }
  .hidden {
    visibility: hidden;
    pointer-events: none;
  }
  .body {
    flex: 1;
    min-width: 0;
    padding: 5px 8px;
    max-height: 7.5em;
    overflow: auto;
  }
  .card:hover .body {
    max-height: 260px;
  }
  .card.side {
    box-shadow: 0 2px 8px rgba(0, 0, 0, 0.12);
  }
  /* under the text there is little room: one line each, the whole change on hover */
  .card:not(.side):not(:hover) .body {
    max-height: 1.9em;
    overflow: hidden;
  }
  .card:not(.side):not(:hover) .diff {
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .card:not(.side):not(:hover) .added {
    background: none;
    padding: 0;
  }
  .card:hover {
    z-index: 6;
  }
  .card:not(.side):not(:hover) .label {
    display: none;
  }
  .label {
    font-size: 0.8em;
    color: var(--fg-2);
    margin-bottom: 2px;
  }
  .diff {
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .added {
    background: var(--diff-add);
    border-radius: 4px;
    padding: 2px 8px;
  }
  ins {
    background: var(--diff-add);
    text-decoration: none;
  }
  del {
    background: var(--diff-del);
    color: var(--fg-2);
  }
  .actions {
    flex: none;
    display: flex;
    gap: 4px;
    padding: 4px 6px 4px 0;
  }
  .btn {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: 0.8rem;
    padding: 2px 7px;
    border-radius: var(--radius);
    border: 1px solid var(--border);
    background: var(--bg-2);
    color: var(--fg);
    cursor: pointer;
  }
  .btn.keep {
    background: var(--ok);
    border-color: var(--ok);
    color: #fff;
  }
  .btn:disabled {
    opacity: 0.6;
    cursor: default;
  }
</style>
