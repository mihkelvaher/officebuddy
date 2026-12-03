<script lang="ts">
  import type { EditProposal } from "$lib/api";
  import { proposals } from "$lib/stores/proposals.svelte";
  import { workspace } from "$lib/stores/workspace.svelte";
  import { t, basename } from "$lib/i18n";
  import Icon from "./Icon.svelte";

  let open = $state(false);
  const count = $derived(proposals.pendingCount());
  const files = $derived.by(() => {
    const map = new Map<string, { path: string; n: number; first: EditProposal }>();
    for (const p of proposals.pending) {
      const n = p.hunks.filter((h) => h.status === "pending").length;
      const e = map.get(p.path);
      if (e) e.n += n;
      else map.set(p.path, { path: p.path, n, first: p });
    }
    return [...map.values()];
  });
  let working = $state(false);

  async function all(accept: boolean) {
    working = true;
    try {
      if (accept) await proposals.acceptAll();
      else await proposals.rejectAll();
    } finally {
      working = false;
    }
  }

  function reveal(p: EditProposal) {
    try {
      workspace.revealProposal($state.snapshot(p) as EditProposal);
    } catch {
      /* ignore */
    }
  }
</script>

{#if count > 0}
  <div class="bar">
    <div class="row">
      <button class="toggle" onclick={() => (open = !open)} aria-expanded={open}>
        <Icon name={open ? "chevronDown" : "chevronRight"} size={12} />
        {t(count === 1 ? "review.waiting.one" : "review.waiting.other", { n: count })}
      </button>
      <button class="btn keep" disabled={working} onclick={() => all(true)}>{t("proposals.keepAll")}</button>
      <button class="btn" disabled={working} onclick={() => all(false)}>{t("proposals.undoAll")}</button>
    </div>
    {#if open}
      <ul class="files">
        {#each files as f (f.path)}
          <li>
            <button class="file" onclick={() => reveal(f.first)} title={f.path}>
              <Icon name="file" size={12} /><span class="name">{basename(f.path)}</span><span class="n">{f.n}</span>
            </button>
            <button class="mini" disabled={working} onclick={() => proposals.acceptAll(f.path)} title={t("proposals.keepAll")} aria-label={t("proposals.keepAll")}><Icon name="check" size={12} /></button>
            <button class="mini" disabled={working} onclick={() => proposals.rejectAll(f.path)} title={t("proposals.undoAll")} aria-label={t("proposals.undoAll")}><Icon name="undo" size={12} /></button>
          </li>
        {/each}
      </ul>
    {/if}
  </div>
{/if}

<style>
  .bar {
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg-2);
    margin-bottom: 6px;
    font-size: 0.85em;
  }
  .row {
    display: flex;
    align-items: center;
    gap: 6px;
    padding: 4px 6px;
  }
  .toggle {
    flex: 1;
    display: inline-flex;
    align-items: center;
    gap: 4px;
    background: none;
    border: none;
    color: var(--fg);
    font: inherit;
    cursor: pointer;
    text-align: left;
    padding: 0;
  }
  .btn {
    font: inherit;
    font-size: 0.92em;
    padding: 2px 8px;
    border-radius: var(--radius);
    border: 1px solid var(--border);
    background: var(--bg);
    color: var(--fg);
    cursor: pointer;
  }
  .btn.keep {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--accent-fg);
  }
  .btn:disabled,
  .mini:disabled {
    opacity: 0.5;
  }
  .files {
    list-style: none;
    margin: 0;
    padding: 0 6px 4px;
  }
  .files li {
    display: flex;
    align-items: center;
    gap: 2px;
  }
  .file {
    flex: 1;
    min-width: 0;
    display: flex;
    align-items: center;
    gap: 6px;
    background: none;
    border: none;
    color: var(--fg);
    font: inherit;
    padding: 3px 4px;
    cursor: pointer;
    border-radius: 4px;
  }
  .file:hover {
    background: var(--bg-3);
  }
  .name {
    flex: 1;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    text-align: left;
  }
  .n {
    color: var(--fg-2);
  }
  .mini {
    background: none;
    border: none;
    color: var(--fg-2);
    cursor: pointer;
    padding: 3px;
    display: inline-flex;
    border-radius: 4px;
  }
  .mini:hover {
    color: var(--fg);
    background: var(--bg-3);
  }
</style>
