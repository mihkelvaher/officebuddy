<script lang="ts">
  import { isTooLarge } from "./fileSync";
  import TooLarge from "./TooLarge.svelte";
  import { onMount, tick } from "svelte";
  import { openWithOs, readSlides, type Slide } from "$lib/api";
  import { workspace, type EditorTab, type Locator } from "$lib/stores/workspace.svelte";
  import { ui } from "$lib/stores/ui.svelte";
  import { t, tn } from "$lib/i18n";
  import Icon from "$lib/workbench/Icon.svelte";

  let { tab, active }: { tab: EditorTab; active: boolean } = $props();
  let slides = $state<Slide[]>([]);
  let error = $state<string | null>(null);
  let loading = $state(true);
  let scroller = $state<HTMLDivElement>();
  let flashIdx = $state<number | null>(null);

  async function load() {
    loading = true;
    error = null;
    try {
      slides = await readSlides(tab.path);
    } catch (e) {
      error = String(e);
    }
    loading = false;
  }

  function getText() {
    return slides
      .map((s) => `## Slide ${s.index}${s.title ? `: ${s.title}` : ""}\n${s.text}${s.notes ? `\n\nNotes: ${s.notes}` : ""}`)
      .join("\n\n");
  }

  function goTo(n: number) {
    const el = scroller?.querySelector<HTMLElement>(`[data-slide="${n}"]`);
    if (el) {
      el.scrollIntoView({ block: "start", behavior: "smooth" });
      flashIdx = n;
      setTimeout(() => (flashIdx = null), 1500);
    }
  }

  function onSelectionChange() {
    if (!active || !scroller) return;
    const s = document.getSelection();
    if (!s || !scroller.contains(s.anchorNode)) return;
    const text = s.toString();
    if (!text.trim()) {
      workspace.reportSelection(null);
      return;
    }
    const el = (s.anchorNode instanceof Element ? s.anchorNode : s.anchorNode?.parentElement)?.closest<HTMLElement>("[data-slide]");
    workspace.reportSelection({ kind: "selection", path: tab.path, text, label: `${tab.name}: ${t("loc.slide", { n: el?.dataset.slide ?? "?" })}` });
  }

  onMount(() => {
    let unregister: (() => void) | null = null;
    load().then(() => {
      if (error) return;
      unregister = workspace.register(tab.id, {
        getText,
        reveal: (loc: Locator) => {
          const n = Number(loc.slide ?? loc.page);
          if (Number.isFinite(n)) tick().then(() => goTo(n));
        },
        highlight: (text) => {
          const s = slides.find((x) => x.text.includes(text) || x.title.includes(text) || x.notes.includes(text));
          if (s) goTo(s.index);
        },
        reload: load,
      });
    });
    document.addEventListener("selectionchange", onSelectionChange);
    return () => {
      unregister?.();
      document.removeEventListener("selectionchange", onSelectionChange);
    };
  });

  $effect(() => {
    if (active) ui.cursorInfo = slides.length ? tn("editor.slides.count", slides.length) : "";
  });
</script>

<div class="slides">
  <div class="toolbar">
    <span class="muted">{t("editor.slides.readOnly")}</span>
    <span class="grow"></span>
    <button class="btn small" onclick={() => openWithOs(tab.path).catch((e) => ui.error(t("explorer.err.open"), e))}>
      <Icon name="open" size={14} /> {t("editor.slides.openOs")}
    </button>
  </div>
  <div class="scroll selectable" bind:this={scroller}>
    {#if error && isTooLarge(error)}
      <TooLarge {tab} />
    {:else if error}
      <div class="msg">{t("editor.slides.err", { error })}</div>
    {:else if loading}
      <div class="msg muted">{t("editor.opening")}</div>
    {:else if !slides.length}
      <div class="msg muted">{t("editor.slides.empty")}</div>
    {/if}
    {#each slides as s (s.index)}
      <div class="card" class:flash={flashIdx === s.index} data-slide={s.index}>
        <div class="num">{s.index}</div>
        <div class="body">
          {#if s.title}<h3>{s.title}</h3>{/if}
          {#if s.text}<div class="text">{s.text}</div>{/if}
          {#if s.notes}
            <div class="notes"><span class="label">{t("editor.slides.notes")}</span>{s.notes}</div>
          {/if}
        </div>
      </div>
    {/each}
  </div>
</div>

<style>
  .slides {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .toolbar {
    flex: none;
    display: flex;
    align-items: center;
    height: 36px;
    padding: 0 10px 0 14px;
    border-bottom: 1px solid var(--border);
  }
  .grow {
    flex: 1;
  }
  .btn.small {
    height: 26px;
  }
  .scroll {
    flex: 1;
    min-height: 0;
    overflow: auto;
    background: var(--bg-2);
    padding: 20px;
  }
  .msg {
    padding: 12px;
  }
  .card {
    display: flex;
    gap: 14px;
    max-width: 820px;
    margin: 0 auto 14px;
    padding: 18px 22px;
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: 8px;
    transition: box-shadow 0.3s;
  }
  .card.flash {
    box-shadow: 0 0 0 3px var(--accent-soft), 0 0 0 1px var(--accent);
  }
  .num {
    flex: none;
    width: 28px;
    height: 28px;
    border-radius: 50%;
    background: var(--bg-3);
    color: var(--fg-2);
    display: flex;
    align-items: center;
    justify-content: center;
    font-size: 12px;
    font-weight: 600;
  }
  .body {
    flex: 1;
    min-width: 0;
  }
  h3 {
    margin: 2px 0 8px;
    font-size: 16px;
  }
  .text {
    white-space: pre-wrap;
    line-height: 1.55;
  }
  .notes {
    margin-top: 12px;
    padding: 8px 12px;
    background: var(--bg-2);
    border-radius: 6px;
    color: var(--fg-2);
    white-space: pre-wrap;
  }
  .label {
    display: block;
    font-size: 11px;
    font-weight: 600;
    text-transform: uppercase;
    letter-spacing: 0.04em;
    margin-bottom: 4px;
  }
</style>
