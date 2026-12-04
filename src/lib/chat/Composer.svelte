<script lang="ts">
  import { tick } from "svelte";
  import { upsertGlossary, type ContextItem } from "$lib/api";
  import { workspace } from "$lib/stores/workspace.svelte";
  import { t, basename } from "$lib/i18n";
  import { friendlyError } from "$lib/settings/ui";
  import { toasts } from "./toastStore.svelte";
  import Icon from "./Icon.svelte";

  let {
    text = $bindable(""),
    attached = $bindable([]),
    busy = false,
    waiting = false,
    onsend,
    onstop,
  }: {
    text?: string;
    /** explicit attachments: pinned selections and added files */
    attached?: ContextItem[];
    busy?: boolean;
    /** the conversation is still loading: sending now would race with the loaded messages */
    waiting?: boolean;
    onsend: (text: string, context: ContextItem[]) => void;
    onstop: () => void;
  } = $props();

  let textarea: HTMLTextAreaElement | undefined = $state();
  let selectionEnabled = $state(true);
  let activeFileEnabled = $state(true);
  let pickerOpen = $state(false);
  /** "Add to glossary" form opened from the selected text */
  let glossary = $state<{ term: string; definition: string; saving: boolean } | null>(null);
  let glossTermEl: HTMLInputElement | undefined = $state();
  let glossDefEl: HTMLTextAreaElement | undefined = $state();

  const selection = $derived(workspace.selection);
  const activePath = $derived(workspace.activePath);

  // A new selection re-enables the implicit chip (VS Code behaviour).
  let lastSelKey = "";
  $effect(() => {
    const key = selection ? `${selection.path}\u0000${selection.text ?? ""}` : "";
    if (key !== lastSelKey) {
      lastSelKey = key;
      selectionEnabled = true;
    }
  });

  const selectionPinned = $derived(
    !!selection && attached.some((a) => a.kind === "selection" && a.path === selection.path && a.text === selection.text),
  );
  const activeAttached = $derived(!!activePath && attached.some((a) => a.kind === "file" && a.path === activePath));
  const pickableTabs = $derived(workspace.tabs.filter((tab) => !attached.some((a) => a.kind === "file" && a.path === tab.path)));

  // autosize
  $effect(() => {
    void text;
    if (!textarea) return;
    textarea.style.height = "auto";
    textarea.style.height = Math.min(textarea.scrollHeight, 200) + "px";
  });

  export function focus() {
    textarea?.focus();
  }

  function pinSelection() {
    if (!selection || selectionPinned) return;
    attached.push({ ...($state.snapshot(selection) as ContextItem), kind: "selection" });
    textarea?.focus();
  }

  function addFile(path: string) {
    if (!attached.some((a) => a.kind === "file" && a.path === path)) attached.push({ kind: "file", path, label: basename(path), text: null });
    pickerOpen = false;
    textarea?.focus();
  }

  /** Short selections become the term, longer ones the explanation. */
  function openGlossary() {
    const sel = (selection?.text ?? "").replace(/\s+/g, " ").trim();
    const short = sel.length <= 60 && sel.split(" ").length <= 5;
    glossary = { term: short ? sel : "", definition: short ? "" : sel.slice(0, 500), saving: false };
    pickerOpen = false;
    tick().then(() => (short && sel ? glossDefEl : glossTermEl)?.focus());
  }

  async function saveGlossary() {
    if (!glossary || glossary.saving) return;
    const term = glossary.term.trim();
    const definition = glossary.definition.trim();
    if (!term || !definition) return;
    glossary.saving = true;
    try {
      await upsertGlossary(term, definition, null);
      toasts.show(t("glossary.addedFromSelection", { term }), "ok");
      glossary = null;
      textarea?.focus();
    } catch (e) {
      toasts.show(friendlyError(e), "error", 7000);
      if (glossary) glossary.saving = false;
    }
  }

  function glossaryKey(e: KeyboardEvent) {
    if (e.key === "Escape") {
      e.stopPropagation();
      glossary = null;
    } else if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      saveGlossary();
    }
  }

  function removeAttached(i: number) {
    attached.splice(i, 1);
  }

  function buildContext(): ContextItem[] {
    const items: ContextItem[] = $state.snapshot(attached) as ContextItem[];
    if (selection && selectionEnabled && !selectionPinned) items.push($state.snapshot(selection) as ContextItem);
    if (activePath && activeFileEnabled && !items.some((i) => i.kind === "file" && i.path === activePath))
      items.push({ kind: "file", path: activePath, label: basename(activePath), text: null });
    return items;
  }

  function submit() {
    if (busy || waiting || !text.trim()) return;
    onsend(text, buildContext());
    text = "";
    attached = [];
  }

  function onkeydown(e: KeyboardEvent) {
    if (e.key === "Enter" && !e.shiftKey && !e.isComposing) {
      e.preventDefault();
      submit();
    }
  }
</script>

<div class="composer">
  {#if glossary}
    <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
    <div class="backdrop" onclick={() => (glossary = null)}></div>
    <div class="picker gloss-pop" role="dialog" aria-label={t("chat.ctx.addGlossary")}>
      <div class="picker-title">{t("chat.ctx.addGlossary")}</div>
      <input type="text" bind:this={glossTermEl} bind:value={glossary.term} placeholder={t("glossary.term")} aria-label={t("glossary.term")} onkeydown={glossaryKey} />
      <textarea rows="3" bind:this={glossDefEl} bind:value={glossary.definition} placeholder={t("glossary.definitionHint")} aria-label={t("glossary.definition")} onkeydown={glossaryKey}></textarea>
      <div class="gloss-actions">
        <button class="gbtn" onclick={() => (glossary = null)}>{t("common.cancel")}</button>
        <button class="gbtn primary" onclick={saveGlossary} disabled={glossary.saving || !glossary.term.trim() || !glossary.definition.trim()}>{t("common.save")}</button>
      </div>
    </div>
  {/if}
  <div class="chips">
    {#each attached as a, i (i)}
      <span class="chip explicit" title={a.path}>
        <Icon name={a.kind === "file" ? "file" : "text"} size={12} />
        <span class="chip-label">{a.label}</span>
        <button class="chip-btn" onclick={() => removeAttached(i)} aria-label={t("chat.ctx.remove")} title={t("chat.ctx.remove")}><Icon name="x" size={11} /></button>
      </span>
    {/each}

    {#if selection && !selectionPinned}
      <span class="chip implicit" class:off={!selectionEnabled} title={t("chat.ctx.selectionTip", { label: selection.label })}>
        <button class="chip-btn" onclick={() => (selectionEnabled = !selectionEnabled)} aria-pressed={selectionEnabled}
          title={selectionEnabled ? t("chat.ctx.disable") : t("chat.ctx.enable")} aria-label={selectionEnabled ? t("chat.ctx.disable") : t("chat.ctx.enable")}>
          <Icon name={selectionEnabled ? "eye" : "eyeOff"} size={12} />
        </button>
        <span class="chip-label">{selection.label}</span>
        <button class="chip-btn" onclick={pinSelection} title={t("chat.ctx.pin")} aria-label={t("chat.ctx.pin")}><Icon name="pin" size={11} /></button>
        <button class="chip-btn" onclick={openGlossary} title={t("chat.ctx.addGlossary")} aria-label={t("chat.ctx.addGlossary")}><Icon name="book" size={11} /></button>
      </span>
    {/if}


    {#if activePath && !activeAttached}
      <span class="chip implicit" class:off={!activeFileEnabled} title={activePath}>
        <button class="chip-btn" onclick={() => (activeFileEnabled = !activeFileEnabled)} aria-pressed={activeFileEnabled}
          title={activeFileEnabled ? t("chat.ctx.disableFile") : t("chat.ctx.enableFile")} aria-label={activeFileEnabled ? t("chat.ctx.disableFile") : t("chat.ctx.enableFile")}>
          <Icon name={activeFileEnabled ? "eye" : "eyeOff"} size={12} />
        </button>
        <span class="chip-label">{basename(activePath)}</span>
        <span class="chip-hint">{t("chat.ctx.activeFile")}</span>
      </span>
    {/if}

    <span class="picker-wrap">
      <button class="add" onclick={() => (pickerOpen = !pickerOpen)} aria-expanded={pickerOpen}>
        <Icon name="plus" size={12} />{t("chat.ctx.addFile")}
      </button>
      {#if pickerOpen}
        <!-- svelte-ignore a11y_click_events_have_key_events, a11y_no_static_element_interactions -->
        <div class="backdrop" onclick={() => (pickerOpen = false)}></div>
        <div class="picker" role="menu">
          {#if pickableTabs.length}
            <div class="picker-title">{t("chat.ctx.openFiles")}</div>
            {#each pickableTabs as tab (tab.path)}
              <button class="picker-item" role="menuitem" onclick={() => addFile(tab.path)} title={tab.path}>
                <Icon name="file" size={12} /><span>{tab.name}</span>
              </button>
            {/each}
          {:else}
            <div class="picker-empty">{t("chat.ctx.noOpenFiles")}</div>
          {/if}
        </div>
      {/if}
    </span>
  </div>

  <div class="input-row">
    <textarea
      bind:this={textarea}
      bind:value={text}
      {onkeydown}
      rows="1"
      placeholder={t("chat.placeholder")}
      aria-label={t("chat.placeholder")}
    ></textarea>
    {#if busy}
      <button class="send stop" onclick={onstop} title={t("chat.stop")} aria-label={t("chat.stop")}><Icon name="stop" size={14} /></button>
    {:else}
      <button class="send" onclick={submit} disabled={waiting || !text.trim()} title={t("chat.send")} aria-label={t("chat.send")}><Icon name="send" size={14} /></button>
    {/if}
  </div>
  <div class="hint">{t("chat.enterHint")}</div>
</div>

<style>
  .composer {
    position: relative;
    border: 1px solid var(--border);
    border-radius: calc(var(--radius) * 1.5);
    background: var(--bg);
    padding: 6px;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .composer:focus-within {
    border-color: var(--accent);
  }
  .chips {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    align-items: center;
  }
  .chip {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: 0.78em;
    border: 1px solid var(--border);
    background: var(--bg-2);
    border-radius: var(--radius);
    padding: 1px 4px;
    max-width: 100%;
    min-width: 0;
  }
  .chip.implicit {
    border-style: dashed;
  }
  .chip.off .chip-label {
    text-decoration: line-through;
    opacity: 0.6;
  }
  .chip-label {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
    max-width: 180px;
  }
  .chip-hint {
    color: var(--fg-2);
  }
  .chip-btn {
    background: none;
    border: none;
    color: var(--fg-2);
    padding: 1px;
    cursor: pointer;
    display: inline-flex;
    border-radius: 3px;
  }
  .chip-btn:hover {
    color: var(--fg);
    background: var(--bg-3);
  }
  .picker-wrap {
    position: relative;
  }
  .add {
    display: inline-flex;
    align-items: center;
    gap: 3px;
    font: inherit;
    font-size: 0.78em;
    background: none;
    border: 1px dashed var(--border);
    border-radius: var(--radius);
    color: var(--fg-2);
    padding: 1px 6px;
    cursor: pointer;
  }
  .add:hover {
    color: var(--fg);
  }
  .backdrop {
    position: fixed;
    inset: 0;
    z-index: 19;
  }
  .picker {
    position: absolute;
    bottom: calc(100% + 4px);
    left: 0;
    z-index: 20;
    min-width: 220px;
    max-width: 320px;
    max-height: 260px;
    overflow: auto;
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: var(--radius);
    box-shadow: 0 6px 20px rgb(0 0 0 / 0.18);
    padding: 4px;
  }
  .picker-title {
    font-size: 0.75em;
    color: var(--fg-2);
    padding: 2px 6px;
  }
  .picker-item {
    display: flex;
    align-items: center;
    gap: 6px;
    width: 100%;
    background: none;
    border: none;
    color: var(--fg);
    font: inherit;
    font-size: 0.85em;
    padding: 4px 6px;
    border-radius: 4px;
    cursor: pointer;
    text-align: left;
  }
  .picker-item span {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .picker-item:hover {
    background: var(--bg-2);
  }
  .picker.gloss-pop {
    left: 6px;
    right: 6px;
    width: auto;
    max-width: none;
    display: flex;
    flex-direction: column;
    gap: 6px;
    padding: 8px;
  }
  .gloss-pop input,
  .gloss-pop textarea {
    font: inherit;
    font-size: 0.85em;
    color: var(--fg);
    background: var(--bg-2);
    border: 1px solid var(--border);
    border-radius: 4px;
    padding: 4px 6px;
    max-height: none;
    resize: vertical;
  }
  .gloss-actions {
    display: flex;
    justify-content: flex-end;
    gap: 6px;
  }
  .gbtn {
    font: inherit;
    font-size: 0.8em;
    padding: 3px 10px;
    border-radius: var(--radius);
    border: 1px solid var(--border);
    background: var(--bg-2);
    color: var(--fg);
    cursor: pointer;
  }
  .gbtn.primary {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--accent-fg);
  }
  .gbtn:disabled {
    opacity: 0.5;
    cursor: default;
  }
  .picker-empty {
    font-size: 0.85em;
    color: var(--fg-2);
    padding: 6px;
  }
  .input-row {
    display: flex;
    align-items: flex-end;
    gap: 6px;
  }
  textarea {
    flex: 1;
    resize: none;
    border: none;
    outline: none;
    background: transparent;
    color: var(--fg);
    font: inherit;
    line-height: 1.4;
    max-height: 200px;
    padding: 4px;
  }
  .send {
    flex: none;
    width: 30px;
    height: 30px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    border-radius: var(--radius);
    border: none;
    background: var(--accent);
    color: var(--accent-fg);
    cursor: pointer;
  }
  .send:disabled {
    opacity: 0.4;
    cursor: default;
  }
  .send.stop {
    background: var(--danger);
  }
  .hint {
    font-size: 0.7em;
    color: var(--fg-2);
    padding: 0 4px;
  }
</style>
