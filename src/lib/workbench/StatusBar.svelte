<script lang="ts">
  import { ui } from "$lib/stores/ui.svelte";
  import { workspace } from "$lib/stores/workspace.svelte";
  import Icon from "./Icon.svelte";
  import Lazy from "./Lazy.svelte";
  import { modLabel, isMac } from "./paths";
  import { t } from "$lib/i18n";

  const tab = $derived(workspace.activeTab);
</script>

<footer class="status">
  <div class="left">
    <Lazy name="IndexStatusBadge" placeholder={false} />
  </div>
  <div class="right">
    {#if ui.cursorInfo}<span class="item">{ui.cursorInfo}</span>{/if}
    {#if tab?.dirty}<span class="item muted">{t("explorer.unsaved")}</span>{/if}
    <button
      class="sb-btn"
      class:on={!ui.leftCollapsed}
      title={t("wb.toggleFiles", { key: modLabel("B") })}
      onclick={() => (ui.leftCollapsed = !ui.leftCollapsed)}
    >
      <Icon name="sidebar-left" size={14} />
    </button>
    <button
      class="sb-btn"
      class:on={!ui.rightCollapsed}
      title={t("wb.toggleAssistant", { key: isMac() ? "⌘⌥B" : "Ctrl+Alt+B" })}
      onclick={() => (ui.rightCollapsed = !ui.rightCollapsed)}
    >
      <Icon name="sidebar-right" size={14} />
    </button>
    <button class="sb-btn" title={t("wb.settings", { key: modLabel(",") })} onclick={() => ui.openSettings()}>
      <Icon name="settings" size={14} />
    </button>
  </div>
</footer>

<style>
  .status {
    flex: none;
    height: 26px;
    display: flex;
    align-items: center;
    justify-content: space-between;
    padding: 0 6px 0 10px;
    border-top: 1px solid var(--border);
    background: var(--bg-2);
    color: var(--fg-2);
    font-size: 12px;
  }
  .left,
  .right {
    display: flex;
    align-items: center;
    gap: 8px;
    min-width: 0;
  }
  .item {
    white-space: nowrap;
  }
  .sb-btn {
    display: inline-flex;
    align-items: center;
    justify-content: center;
    width: 24px;
    height: 20px;
    border: none;
    border-radius: 4px;
    background: transparent;
    color: var(--fg-2);
  }
  .sb-btn:hover {
    background: var(--hover);
    color: var(--fg);
  }
  .sb-btn.on {
    color: var(--fg);
  }
</style>
