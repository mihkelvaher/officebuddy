<script lang="ts">
  import { onMount } from "svelte";
  import { openWithOs, revealInOs } from "$lib/api";
  import { workspace, type EditorTab } from "$lib/stores/workspace.svelte";
  import { ui } from "$lib/stores/ui.svelte";
  import Icon from "$lib/workbench/Icon.svelte";
  import { revealLabel } from "$lib/workbench/paths";
  import { fileIcon, iconColor } from "./kinds";
  import { t } from "$lib/i18n";

  let { tab }: { tab: EditorTab; active: boolean } = $props();
  const ic = $derived(fileIcon(tab.path));

  onMount(() => workspace.register(tab.id, { getText: () => "" }));
</script>

<div class="other">
  <Icon name={ic} size={48} stroke={1.1} color={iconColor(ic)} />
  <h3>{tab.name}</h3>
  <p class="muted">{t("editor.other.cantShow")}</p>
  <div class="actions">
    <button class="btn primary" onclick={() => openWithOs(tab.path).catch((e) => ui.error(t("explorer.err.open"), e))}>
      <Icon name="open" size={14} /> {t("explorer.menu.openWithOs")}
    </button>
    <button class="btn" onclick={() => revealInOs(tab.path).catch((e) => ui.error(t("explorer.err.reveal"), e))}>{revealLabel()}</button>
  </div>
</div>

<style>
  .other {
    flex: 1;
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: 6px;
    padding: 40px;
    text-align: center;
  }
  h3 {
    margin: 10px 0 0;
    font-size: 15px;
  }
  .actions {
    display: flex;
    gap: 8px;
    margin-top: 14px;
  }
</style>
