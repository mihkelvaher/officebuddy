<script lang="ts">
  import { t } from "$lib/i18n";
  import { settingsStore } from "./settings.svelte";
  import type { SettingsSection } from "./ui";
  import Icon from "$lib/chat/Icon.svelte";
  import GeneralSection from "./sections/GeneralSection.svelte";
  import ModelsSection from "./sections/ModelsSection.svelte";
  import FoldersSection from "./sections/FoldersSection.svelte";
  import LanguagesSection from "./sections/LanguagesSection.svelte";
  import MemorySection from "./sections/MemorySection.svelte";
  import GlossarySection from "./sections/GlossarySection.svelte";

  let { open, onClose, section }: { open: boolean; onClose: () => void; section?: string } = $props();

  const sections: { key: SettingsSection; icon: string }[] = [
    { key: "general", icon: "settings" },
    { key: "models", icon: "spark" },
    { key: "folders", icon: "folder" },
    { key: "languages", icon: "globe" },
    { key: "memory", icon: "brain" },
    { key: "glossary", icon: "book" },
  ];

  let current = $state<SettingsSection>("general");
  let dialog: HTMLDivElement | undefined = $state();

  // Follow the requested section each time the dialog opens (or the section prop changes).
  $effect(() => {
    if (!open) return;
    const s = section as SettingsSection | undefined;
    if (s && sections.some((x) => x.key === s)) current = s;
    settingsStore.load();
    queueMicrotask(() => dialog?.focus());
  });

  function onkeydown(e: KeyboardEvent) {
    if (e.key === "Escape") {
      e.stopPropagation();
      onClose();
    }
  }
</script>

{#if open}
  <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
  <div class="overlay" onclick={(e) => { if (e.target === e.currentTarget) onClose(); }}>
    <div class="dialog" role="dialog" aria-modal="true" aria-label={t("settings.title")} tabindex="-1" bind:this={dialog} {onkeydown}>
      <nav class="nav">
        <div class="nav-title">{t("settings.title")}</div>
        {#each sections as s (s.key)}
          <button class="nav-item" class:on={current === s.key} onclick={() => (current = s.key)} aria-current={current === s.key ? "page" : undefined}>
            <Icon name={s.icon} size={15} />{t("settings.section." + s.key)}
          </button>
        {/each}
      </nav>
      <div class="content">
        <header class="head">
          <h2>{t("settings.section." + current)}</h2>
          {#if settingsStore.saving}<span class="muted small">{t("settings.saving")}</span>{/if}
          {#if settingsStore.error}<span class="err small" title={settingsStore.error}>{t("settings.notSaved")}</span>{/if}
          <button class="close" onclick={onClose} aria-label={t("common.close")} title={t("common.close")}><Icon name="x" size={16} /></button>
        </header>
        <div class="scroll">
          {#if current === "general"}
            <GeneralSection />
          {:else if current === "models"}
            <ModelsSection />
          {:else if current === "folders"}
            <FoldersSection />
          {:else if current === "languages"}
            <LanguagesSection />
          {:else if current === "memory"}
            <MemorySection />
          {:else}
            <GlossarySection />
          {/if}
        </div>
      </div>
    </div>
  </div>
{/if}

<style>
  .overlay {
    position: fixed;
    inset: 0;
    z-index: 90;
    background: rgb(0 0 0 / 0.35);
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 24px;
    font-family: var(--font);
  }
  :global([data-theme="dark"]) .overlay {
    background: rgb(0 0 0 / 0.55);
  }
  .dialog {
    width: min(900px, 100%);
    height: min(640px, 100%);
    display: flex;
    background: var(--bg);
    color: var(--fg);
    border: 1px solid var(--border);
    border-radius: calc(var(--radius) * 2);
    box-shadow: 0 20px 60px rgb(0 0 0 / 0.3);
    overflow: hidden;
    outline: none;
  }
  .nav {
    width: 200px;
    flex: none;
    background: var(--bg-2);
    border-right: 1px solid var(--border);
    padding: 12px 8px;
    display: flex;
    flex-direction: column;
    gap: 2px;
  }
  .nav-title {
    font-weight: 700;
    padding: 4px 10px 12px;
  }
  .nav-item {
    display: flex;
    align-items: center;
    gap: 8px;
    background: none;
    border: none;
    color: var(--fg-2);
    font: inherit;
    font-size: 0.92em;
    padding: 7px 10px;
    border-radius: var(--radius);
    cursor: pointer;
    text-align: left;
  }
  .nav-item:hover {
    color: var(--fg);
    background: var(--bg-3);
  }
  .nav-item.on {
    color: var(--fg);
    background: var(--bg);
    font-weight: 600;
  }
  .content {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .head {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 14px 20px;
    border-bottom: 1px solid var(--border);
  }
  h2 {
    margin: 0;
    font-size: 1.15em;
    flex: 1;
  }
  .close {
    background: none;
    border: none;
    color: var(--fg-2);
    cursor: pointer;
    padding: 4px;
    border-radius: var(--radius);
    display: inline-flex;
  }
  .close:hover {
    background: var(--bg-3);
    color: var(--fg);
  }
  .scroll {
    flex: 1;
    overflow: auto;
    padding: 16px 20px 24px;
  }
  .muted,
  .scroll :global(.muted) {
    color: var(--fg-2);
  }
  .small,
  .scroll :global(.small) {
    font-size: 0.82em;
  }
  .err,
  .scroll :global(.err) {
    color: var(--danger);
  }
  /* Shared form styles for the section components rendered inside .scroll */
  .scroll :global(.group) {
    margin-bottom: 22px;
  }
  .scroll :global(.group > h3) {
    font-size: 0.95em;
    margin: 0 0 8px;
  }
  .scroll :global(.field) {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 16px;
    padding: 9px 0;
    border-bottom: 1px solid var(--border);
  }
  .scroll :global(.field .label) {
    display: flex;
    flex-direction: column;
    gap: 2px;
    min-width: 0;
  }
  .scroll :global(.field .label .hint) {
    font-size: 0.82em;
    color: var(--fg-2);
  }
  .scroll :global(input[type="text"]),
  .scroll :global(input[type="number"]),
  .scroll :global(input[type="search"]),
  .scroll :global(select),
  .scroll :global(textarea) {
    font: inherit;
    font-size: 0.92em;
    padding: 5px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg);
    color: var(--fg);
  }
  .scroll :global(input:focus),
  .scroll :global(select:focus),
  .scroll :global(textarea:focus) {
    outline: none;
    border-color: var(--accent);
  }
  .scroll :global(input[type="checkbox"]) {
    accent-color: var(--accent);
    width: 16px;
    height: 16px;
  }
  .scroll :global(input[type="range"]) {
    accent-color: var(--accent);
  }
  .scroll :global(.btn) {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font: inherit;
    font-size: 0.88em;
    padding: 5px 12px;
    border-radius: var(--radius);
    border: 1px solid var(--border);
    background: var(--bg-2);
    color: var(--fg);
    cursor: pointer;
    white-space: nowrap;
  }
  .scroll :global(.btn:hover) {
    border-color: var(--fg-2);
  }
  .scroll :global(.btn.primary) {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--accent-fg);
  }
  .scroll :global(.btn.danger) {
    color: var(--danger);
  }
  .scroll :global(.btn:disabled) {
    opacity: 0.5;
    cursor: default;
  }
  .scroll :global(.icon-btn) {
    background: none;
    border: none;
    color: var(--fg-2);
    cursor: pointer;
    padding: 4px;
    border-radius: var(--radius);
    display: inline-flex;
  }
  .scroll :global(.icon-btn:hover) {
    background: var(--bg-3);
    color: var(--fg);
  }
  .scroll :global(.actions) {
    display: flex;
    flex-wrap: wrap;
    gap: 8px;
    align-items: center;
  }
  .scroll :global(.list) {
    list-style: none;
    margin: 0;
    padding: 0;
    border: 1px solid var(--border);
    border-radius: var(--radius);
  }
  .scroll :global(.list > li) {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 10px;
    border-bottom: 1px solid var(--border);
  }
  .scroll :global(.list > li:last-child) {
    border-bottom: none;
  }
  .scroll :global(.grow) {
    flex: 1;
    min-width: 0;
  }
  .scroll :global(.ellipsis) {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .scroll :global(.ok) {
    color: var(--ok);
  }
  .scroll :global(.warn) {
    color: var(--warn);
  }
  .scroll :global(.intro) {
    color: var(--fg-2);
    font-size: 0.9em;
    margin: 0 0 14px;
  }
</style>
