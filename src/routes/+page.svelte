<script lang="ts">
  import { onMount } from "svelte";
  import type { Settings } from "$lib/api";
  import { appSettings, applyTheme } from "$lib/stores/settings.svelte";
  import { ui } from "$lib/stores/ui.svelte";
  import Workbench from "$lib/workbench/Workbench.svelte";
  import Lazy from "$lib/workbench/Lazy.svelte";
  import ContextMenu from "$lib/workbench/ContextMenu.svelte";
  import Dialogs from "$lib/workbench/Dialogs.svelte";

  let forceOnboarding = $state(false);

  onMount(() => {
    void appSettings.load();
    const onOpenSettings = (e: Event) => {
      const section = (e as CustomEvent<{ section?: string } | undefined>).detail?.section;
      ui.openSettings(section);
    };
    const onOpenOnboarding = () => {
      ui.settingsOpen = false;
      forceOnboarding = true;
    };
    const onSettingsChanged = (e: Event) => {
      const s = (e as CustomEvent<Settings | undefined>).detail;
      // the shared store already holds the new values (explorer, sort, hidden files react to it)
      if (s?.theme) applyTheme(s.theme);
    };
    window.addEventListener("officebuddy:open-settings", onOpenSettings);
    window.addEventListener("officebuddy:open-onboarding", onOpenOnboarding);
    window.addEventListener("officebuddy:settings-changed", onSettingsChanged);
    return () => {
      window.removeEventListener("officebuddy:open-settings", onOpenSettings);
      window.removeEventListener("officebuddy:open-onboarding", onOpenOnboarding);
      window.removeEventListener("officebuddy:settings-changed", onSettingsChanged);
    };
  });

  async function onboardingDone() {
    forceOnboarding = false;
    await appSettings.load();
  }
</script>

{#if appSettings.loaded}
  {#if appSettings.value.onboarded}
    <Workbench covered={forceOnboarding} />
  {/if}
  {#if forceOnboarding || !appSettings.value.onboarded}
    <div class="onboarding">
      <Lazy name="Onboarding" props={{ onDone: onboardingDone }} />
    </div>
  {/if}
{/if}

<ContextMenu />
<Dialogs />

<style>
  .onboarding {
    position: fixed;
    inset: 0;
    overflow: auto;
    background: var(--bg);
  }
</style>
