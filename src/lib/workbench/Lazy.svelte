<script module lang="ts">
  import type { Component } from "svelte";
  // Components owned by workstream E2. Globbed so a missing file just shows a placeholder.
  const modules = import.meta.glob([
    "../chat/ChatPanel.svelte",
    "../search/SearchPanel.svelte",
    "../setup/Onboarding.svelte",
    "../settings/SettingsDialog.svelte",
    "../settings/IndexStatusBadge.svelte",
  ]) as Record<string, () => Promise<{ default: Component<any> }>>;

  export type LazyName = "ChatPanel" | "SearchPanel" | "Onboarding" | "SettingsDialog" | "IndexStatusBadge";
  const files: Record<LazyName, string> = {
    ChatPanel: "../chat/ChatPanel.svelte",
    SearchPanel: "../search/SearchPanel.svelte",
    Onboarding: "../setup/Onboarding.svelte",
    SettingsDialog: "../settings/SettingsDialog.svelte",
    IndexStatusBadge: "../settings/IndexStatusBadge.svelte",
  };
  const cache = new Map<LazyName, Promise<Component<any> | null>>();
  export function loadLazy(name: LazyName): Promise<Component<any> | null> {
    let p = cache.get(name);
    if (!p) {
      const loader = modules[files[name]];
      p = loader
        ? loader()
            .then((m) => m.default)
            .catch((e) => {
              console.error(`failed to load ${name}`, e);
              return null;
            })
        : Promise.resolve(null);
      cache.set(name, p);
    }
    return p;
  }
</script>

<script lang="ts">
  import { t } from "$lib/i18n";
  let { name, props = {}, placeholder = true }: { name: LazyName; props?: Record<string, unknown>; placeholder?: boolean } =
    $props();
  const promise = $derived(loadLazy(name));
</script>

{#await promise then C}
  {#if C}
    <C {...props} />
  {:else if placeholder}
    <div class="ph">{t("wb.lazy.unavailable")}</div>
  {/if}
{/await}

<style>
  .ph {
    padding: 16px;
    color: var(--fg-2);
    font-size: 12px;
  }
</style>
