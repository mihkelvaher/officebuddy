<script lang="ts">
  import { ui, type MenuItem } from "$lib/stores/ui.svelte";
  import Icon from "./Icon.svelte";
  import { tick } from "svelte";

  let el = $state<HTMLDivElement>();
  let pos = $state({ x: 0, y: 0 });
  let active = $state(-1);

  $effect(() => {
    const m = ui.menu;
    if (!m) return;
    pos = { x: m.x, y: m.y };
    active = -1;
    tick().then(() => {
      if (!el) return;
      const r = el.getBoundingClientRect();
      const x = Math.min(m.x, window.innerWidth - r.width - 6);
      const y = m.y + r.height > window.innerHeight - 6 ? Math.max(6, m.y - r.height) : m.y;
      pos = { x: Math.max(6, x), y };
      el.focus();
    });
  });

  const items = $derived((ui.menu?.items ?? []) as (MenuItem | "separator")[]);

  function run(it: MenuItem) {
    if (it.disabled) return;
    ui.closeMenu();
    void it.run?.();
  }

  function onKey(e: KeyboardEvent) {
    const idx = items.map((it, i) => (it !== "separator" && !it.disabled ? i : -1)).filter((i) => i >= 0);
    if (e.key === "Escape") {
      e.preventDefault();
      ui.closeMenu();
    } else if (e.key === "ArrowDown" || e.key === "ArrowUp") {
      e.preventDefault();
      const cur = idx.indexOf(active);
      const n = e.key === "ArrowDown" ? (cur + 1) % idx.length : (cur - 1 + idx.length) % idx.length;
      active = idx[n] ?? -1;
    } else if (e.key === "Enter" && active >= 0) {
      e.preventDefault();
      const it = items[active];
      if (it !== "separator") run(it);
    }
  }
</script>

{#if ui.menu}
  <!-- svelte-ignore a11y_no_static_element_interactions -->
  <div
    class="backdrop"
    onmousedown={() => ui.closeMenu()}
    oncontextmenu={(e) => {
      e.preventDefault();
      ui.closeMenu();
    }}
  ></div>
  <div class="menu" role="menu" tabindex="-1" bind:this={el} style="left:{pos.x}px;top:{pos.y}px" onkeydown={onKey}>
    {#each items as it, i}
      {#if it === "separator"}
        <div class="sep"></div>
      {:else}
        <button
          class="item"
          class:danger={it.danger}
          class:active={i === active}
          role="menuitem"
          disabled={it.disabled}
          onmouseenter={() => (active = i)}
          onclick={() => run(it)}
        >
          <span class="ic">{#if it.icon}<Icon name={it.icon} size={15} />{/if}</span>
          <span class="label">{it.label}</span>
          {#if it.shortcut}<span class="sc">{it.shortcut}</span>{/if}
        </button>
      {/if}
    {/each}
  </div>
{/if}

<style>
  .backdrop {
    position: fixed;
    inset: 0;
    z-index: 900;
  }
  .menu {
    position: fixed;
    z-index: 901;
    min-width: 220px;
    max-width: 340px;
    padding: 5px;
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: 8px;
    box-shadow: var(--shadow);
    outline: none;
  }
  .item {
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    height: 28px;
    padding: 0 8px;
    border: none;
    border-radius: 5px;
    background: none;
    text-align: left;
  }
  .item.active:not(:disabled) {
    background: var(--accent);
    color: var(--accent-fg);
  }
  .item.active:not(:disabled) .sc,
  .item.active:not(:disabled) .ic {
    color: var(--accent-fg);
  }
  .item:disabled {
    opacity: 0.45;
  }
  .item.danger:not(.active) {
    color: var(--danger);
  }
  .ic {
    width: 16px;
    display: flex;
    color: var(--fg-2);
  }
  .label {
    flex: 1;
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .sc {
    color: var(--fg-2);
    font-size: 12px;
  }
  .sep {
    height: 1px;
    margin: 4px 6px;
    background: var(--border);
  }
</style>
