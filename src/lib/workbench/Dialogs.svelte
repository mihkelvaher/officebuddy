<script lang="ts">
  // Modal choice dialog + toasts driven by the ui store.
  import { ui } from "$lib/stores/ui.svelte";
  import { tick } from "svelte";

  let box = $state<HTMLDivElement>();

  $effect(() => {
    if (ui.dialog && box) {
      tick().then(() => (box?.querySelector<HTMLButtonElement>("button.primary") ?? box?.querySelector<HTMLButtonElement>("button.danger"))?.focus());
    }
  });

  function onKey(e: KeyboardEvent) {
    if (!ui.dialog) return;
    if (e.key === "Escape") {
      e.preventDefault();
      // stop other window-level Escape handlers too (e.g. the File history view would close as well)
      e.stopImmediatePropagation();
      ui.closeDialog(ui.dialog.cancelId);
    }
  }
</script>

<svelte:window onkeydown={onKey} />

{#if ui.dialog}
  <div class="overlay" role="presentation" onmousedown={(e) => e.target === e.currentTarget && ui.closeDialog(ui.dialog!.cancelId)}>
    <div class="dialog" role="alertdialog" aria-modal="true" bind:this={box}>
      <div class="title">{ui.dialog.title}</div>
      {#if ui.dialog.message}<div class="msg">{ui.dialog.message}</div>{/if}
      <div class="buttons">
        {#each ui.dialog.buttons as b}
          <button class="btn {b.kind ?? ''}" onclick={() => ui.closeDialog(b.id)}>{b.label}</button>
        {/each}
      </div>
    </div>
  </div>
{/if}

<div class="toasts">
  {#each ui.toasts as t (t.id)}
    <div class="toast {t.kind}">{t.text}</div>
  {/each}
</div>

<style>
  .overlay {
    position: fixed;
    inset: 0;
    z-index: 1000;
    background: rgba(0, 0, 0, 0.25);
    display: flex;
    align-items: flex-start;
    justify-content: center;
    padding-top: 18vh;
  }
  .dialog {
    width: min(440px, 92vw);
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: 10px;
    box-shadow: var(--shadow);
    padding: 20px 20px 16px;
  }
  .title {
    font-size: 14px;
    font-weight: 600;
    margin-bottom: 6px;
  }
  .msg {
    color: var(--fg-2);
    margin-bottom: 4px;
    white-space: pre-wrap;
  }
  .buttons {
    display: flex;
    justify-content: flex-end;
    gap: 8px;
    margin-top: 18px;
  }
  .toasts {
    position: fixed;
    right: 16px;
    bottom: 36px;
    z-index: 1100;
    display: flex;
    flex-direction: column;
    gap: 8px;
    pointer-events: none;
  }
  .toast {
    max-width: 380px;
    padding: 10px 14px;
    border-radius: 8px;
    background: var(--bg);
    border: 1px solid var(--border);
    border-left: 3px solid var(--accent);
    box-shadow: var(--shadow);
  }
  .toast.error {
    border-left-color: var(--danger);
  }
  .toast.ok {
    border-left-color: var(--ok);
  }
</style>
