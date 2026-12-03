<script lang="ts">
  import { onMount } from "svelte";
  import { deleteVersion, listVersions, readTextFile, readVersionText, restoreVersion, snapshotVersion, type Version } from "$lib/api";
  import { workspace } from "$lib/stores/workspace.svelte";
  import { ui } from "$lib/stores/ui.svelte";
  import Icon from "$lib/workbench/Icon.svelte";
  import { basename, formatBytes } from "$lib/workbench/paths";
  import { kindOf } from "./kinds";

  let { path, onClose }: { path: string; onClose: () => void } = $props();

  let versions = $state<Version[]>([]);
  let loading = $state(true);
  let error = $state<string | null>(null);
  let sel = $state<Version | null>(null);
  let versionText = $state<string | null>(null);
  let currentText = $state<string | null>(null);
  let lines = $state<{ kind: "add" | "del" | "same" | "skip"; text: string }[]>([]);
  let mode = $state<"diff" | "text">("diff");
  let busy = $state(false);

  const REASON: Record<Version["reason"], string> = {
    save: "Saved",
    "ai-edit": "Before an assistant edit",
    manual: "Saved by you",
    restore: "Before restoring an older version",
  };

  function fmtDate(s: string) {
    const d = new Date(s);
    if (isNaN(d.getTime())) return s;
    return d.toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
  }

  async function loadList() {
    loading = true;
    error = null;
    try {
      versions = (await listVersions(path)).sort((a, b) => (a.createdAt < b.createdAt ? 1 : -1));
    } catch (e) {
      error = String(e);
    }
    loading = false;
  }

  async function loadCurrent() {
    const inst = workspace.instanceFor(path);
    try {
      if (inst) {
        const t = await inst.getText();
        currentText = t || null;
      } else if (["text", "markdown"].includes(kindOf(path)) || /\.(csv|tsv)$/i.test(path)) {
        currentText = (await readTextFile(path)).text;
      } else currentText = null;
    } catch {
      currentText = null;
    }
  }

  async function pick(v: Version) {
    sel = v;
    versionText = null;
    lines = [];
    try {
      versionText = await readVersionText(v.id);
      await computeDiff();
    } catch (e) {
      versionText = `Could not read this version: ${e}`;
    }
  }

  async function computeDiff() {
    if (versionText == null || currentText == null) {
      lines = [];
      return;
    }
    const { diffLines } = await import("diff");
    const parts = diffLines(versionText, currentText);
    const out: typeof lines = [];
    for (const p of parts) {
      const ls = p.value.replace(/\n$/, "").split("\n");
      const kind = p.added ? "add" : p.removed ? "del" : "same";
      if (kind === "same" && ls.length > 7) {
        out.push(...ls.slice(0, 3).map((text) => ({ kind, text }) as const));
        out.push({ kind: "skip", text: `… ${ls.length - 6} unchanged lines …` });
        out.push(...ls.slice(-3).map((text) => ({ kind, text }) as const));
      } else out.push(...ls.map((text) => ({ kind, text }) as const));
    }
    lines = out;
  }

  async function restore() {
    if (!sel) return;
    const tab = workspace.tabFor(path);
    const ok = await ui.confirm(
      `Restore the version from ${fmtDate(sel.createdAt)}?`,
      (tab?.dirty ? "Your unsaved changes in the open tab will be lost. " : "") +
        "The current file is kept in File history first, so you can go back.",
      "Restore",
    );
    if (!ok) return;
    busy = true;
    try {
      await restoreVersion(sel.id);
      if (tab) workspace.setDirty(tab.id, false);
      await workspace.instanceFor(path)?.reload?.();
      ui.toast("Version restored", "ok");
      await loadList();
      await loadCurrent();
      await computeDiff();
    } catch (e) {
      ui.error("Could not restore", e);
    }
    busy = false;
  }

  async function snapshotNow() {
    busy = true;
    try {
      if (workspace.tabFor(path)?.dirty) {
        const r = await ui.choose("Save your changes first?", "A version is made from the file on disk. Unsaved changes are not included.", [
          { id: "cancel", label: "Cancel" },
          { id: "skip", label: "Use saved file" },
          { id: "save", label: "Save and continue", kind: "primary" },
        ]);
        if (r === "cancel") return;
        if (r === "save" && !(await workspace.save(path))) return;
      }
      await snapshotVersion(path, "manual");
      ui.toast("Version saved", "ok");
      await loadList();
    } catch (e) {
      ui.error("Could not save a version", e);
    } finally {
      busy = false;
    }
  }

  async function remove(v: Version) {
    const ok = await ui.confirm(`Delete the version from ${fmtDate(v.createdAt)}?`, "This can't be undone.", "Delete", true);
    if (!ok) return;
    try {
      await deleteVersion(v.id);
      if (sel?.id === v.id) {
        sel = null;
        versionText = null;
        lines = [];
      }
      await loadList();
    } catch (e) {
      ui.error("Could not delete the version", e);
    }
  }

  onMount(() => {
    void loadList().then(() => versions[0] && pick(versions[0]));
    void loadCurrent();
  });

  function onKey(e: KeyboardEvent) {
    if (e.key === "Escape" && !ui.dialog) {
      e.preventDefault();
      onClose();
    }
  }
</script>

<svelte:window onkeydown={onKey} />

<div class="overlay" role="presentation" onmousedown={(e) => e.target === e.currentTarget && onClose()}>
  <div class="panel" role="dialog" aria-label="File history">
    <header>
      <Icon name="history" size={18} />
      <div class="ttl">
        <div class="name">File history — {basename(path)}</div>
        <div class="muted small">OfficeBuddy keeps earlier versions when you save or when the assistant edits.</div>
      </div>
      <button class="btn" onclick={snapshotNow} disabled={busy}><Icon name="save" size={14} /> Save a version now</button>
      <button class="icon-btn" title="Close" onclick={onClose}><Icon name="close" size={16} /></button>
    </header>
    <div class="body">
      <div class="list">
        {#if loading}
          <div class="pad muted">Loading…</div>
        {:else if error}
          <div class="pad err">Could not load the history: {error}</div>
        {:else if !versions.length}
          <div class="pad muted">No earlier versions yet. A version is kept each time you save.</div>
        {/if}
        {#each versions as v (v.id)}
          <div
            class="ver"
            class:sel={sel?.id === v.id}
            role="button"
            tabindex="0"
            onclick={() => pick(v)}
            onkeydown={(e) => e.key === "Enter" && pick(v)}
          >
            <div class="date">{fmtDate(v.createdAt)}</div>
            <div class="muted small">{v.label || REASON[v.reason] || v.reason} · {formatBytes(v.size)}</div>
            <button
              class="icon-btn del"
              title="Delete this version"
              onclick={(e) => {
                e.stopPropagation();
                void remove(v);
              }}><Icon name="trash" size={14} /></button
            >
          </div>
        {/each}
      </div>
      <div class="preview">
        {#if sel}
          <div class="pbar">
            <div class="seg">
              <button class:on={mode === "diff"} onclick={() => (mode = "diff")} disabled={currentText == null}>Changes since then</button>
              <button class:on={mode === "text"} onclick={() => (mode = "text")}>Full text</button>
            </div>
            <span class="grow"></span>
            <button class="btn primary" onclick={restore} disabled={busy}><Icon name="undo" size={14} /> Restore this version</button>
          </div>
          <div class="content selectable">
            {#if versionText == null}
              <div class="pad muted">Loading…</div>
            {:else if mode === "diff" && currentText != null}
              {#if lines.every((l) => l.kind === "same" || l.kind === "skip")}
                <div class="pad muted">This version has the same text as the current file.</div>
              {/if}
              <div class="legend muted small">
                <span class="sw del"></span> only in this version <span class="sw add"></span> only in the current file
              </div>
              {#each lines as l}
                <div class="line {l.kind}">{l.text || " "}</div>
              {/each}
            {:else}
              {#if mode === "diff"}<div class="pad muted small">The current file can't be compared here; showing the text of this version.</div>{/if}
              <pre class="full">{versionText}</pre>
            {/if}
          </div>
        {:else}
          <div class="pad muted">Choose a version on the left.</div>
        {/if}
      </div>
    </div>
  </div>
</div>

<style>
  .overlay {
    position: fixed;
    inset: 0;
    z-index: 800;
    background: rgba(0, 0, 0, 0.25);
    display: flex;
    align-items: center;
    justify-content: center;
  }
  .panel {
    width: min(1100px, 94vw);
    height: min(760px, 88vh);
    display: flex;
    flex-direction: column;
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: 10px;
    box-shadow: var(--shadow);
    overflow: hidden;
  }
  header {
    flex: none;
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 12px 14px 12px 18px;
    border-bottom: 1px solid var(--border);
  }
  .ttl {
    flex: 1;
    min-width: 0;
  }
  .name {
    font-weight: 600;
    font-size: 14px;
  }
  .small {
    font-size: 12px;
  }
  .body {
    flex: 1;
    min-height: 0;
    display: flex;
  }
  .list {
    width: 270px;
    flex: none;
    overflow: auto;
    border-right: 1px solid var(--border);
    background: var(--bg-2);
    padding: 6px;
  }
  .pad {
    padding: 14px;
  }
  .err {
    color: var(--danger);
  }
  .ver {
    position: relative;
    padding: 8px 34px 8px 10px;
    border-radius: var(--radius);
  }
  .ver:hover {
    background: var(--hover);
  }
  .ver.sel {
    background: var(--selected);
  }
  .date {
    font-weight: 500;
  }
  .del {
    position: absolute;
    right: 4px;
    top: 50%;
    transform: translateY(-50%);
    visibility: hidden;
  }
  .ver:hover .del {
    visibility: visible;
  }
  .preview {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
  }
  .pbar {
    flex: none;
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 8px 12px;
    border-bottom: 1px solid var(--border);
  }
  .grow {
    flex: 1;
  }
  .seg {
    display: flex;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    overflow: hidden;
  }
  .seg button {
    border: none;
    background: var(--bg);
    padding: 4px 12px;
    color: var(--fg-2);
  }
  .seg button.on {
    background: var(--bg-3);
    color: var(--fg);
  }
  .content {
    flex: 1;
    min-height: 0;
    overflow: auto;
    padding: 8px 0;
    font-family: var(--font-mono);
    font-size: 12.5px;
  }
  .legend {
    font-family: var(--font);
    padding: 0 14px 8px;
    display: flex;
    align-items: center;
    gap: 6px;
  }
  .sw {
    display: inline-block;
    width: 12px;
    height: 12px;
    border-radius: 2px;
    margin-left: 8px;
  }
  .sw.add {
    background: var(--diff-add);
  }
  .sw.del {
    background: var(--diff-del);
  }
  .line {
    white-space: pre-wrap;
    word-break: break-word;
    padding: 0 14px 0 24px;
    position: relative;
    line-height: 1.55;
  }
  .line.add {
    background: var(--diff-add);
  }
  .line.add::before {
    content: "+";
    position: absolute;
    left: 9px;
    color: var(--ok);
  }
  .line.del {
    background: var(--diff-del);
  }
  .line.del::before {
    content: "−";
    position: absolute;
    left: 9px;
    color: var(--danger);
  }
  .line.skip {
    color: var(--fg-2);
    font-style: italic;
    font-family: var(--font);
    padding: 4px 24px;
  }
  .full {
    margin: 0;
    padding: 0 16px;
    white-space: pre-wrap;
    word-break: break-word;
    font-family: inherit;
  }
</style>
