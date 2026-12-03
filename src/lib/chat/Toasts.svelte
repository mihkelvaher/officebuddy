<script lang="ts">
  import { toasts } from "./toastStore.svelte";
  import Icon from "./Icon.svelte";
  import { t } from "$lib/i18n";
</script>

{#if toasts.items.length}
  <div class="toasts" role="status" aria-live="polite">
    {#each toasts.items as toast (toast.id)}
      <div class="toast {toast.kind}">
        <span>{toast.text}</span>
        <button onclick={() => toasts.dismiss(toast.id)} aria-label={t("common.close")}><Icon name="x" size={12} /></button>
      </div>
    {/each}
  </div>
{/if}

<style>
  .toasts {
    position: absolute;
    left: 8px;
    right: 8px;
    bottom: 8px;
    z-index: 30;
    display: flex;
    flex-direction: column;
    gap: 6px;
    pointer-events: none;
  }
  .toast {
    pointer-events: auto;
    display: flex;
    align-items: flex-start;
    gap: 8px;
    padding: 8px 10px;
    border-radius: var(--radius);
    background: var(--bg-3);
    color: var(--fg);
    border: 1px solid var(--border);
    box-shadow: 0 6px 20px rgb(0 0 0 / 0.18);
    font-size: 0.85em;
  }
  .toast.error {
    border-color: var(--danger);
  }
  .toast.ok {
    border-color: var(--ok);
  }
  .toast span {
    flex: 1;
  }
  button {
    background: none;
    border: none;
    color: var(--fg-2);
    cursor: pointer;
    display: inline-flex;
    padding: 2px;
  }
</style>
