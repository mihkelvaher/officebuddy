<script lang="ts">
  import { onMount } from "svelte";
  import { deleteVersion, listVersions, readTextFile, readVersionText, restoreVersion, snapshotVersion, type Version } from "$lib/api";
  import { workspace } from "$lib/stores/workspace.svelte";
  import { ui } from "$lib/stores/ui.svelte";
  import Icon from "$lib/workbench/Icon.svelte";
  import { basename, formatBytes } from "$lib/workbench/paths";
  import { kindOf } from "./kinds";
  import { i18n, t, tn } from "$lib/i18n";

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

  const REASON_KEY: Record<Version["reason"], string> = {
    save: "versions.reason.save",
    "ai-edit": "versions.reason.aiEdit",
    manual: "versions.reason.manual",
    restore: "versions.reason.restore",
  };
  const reasonLabel = (r: Version["reason"]) => (REASON_KEY[r] ? t(REASON_KEY[r]) : "");

  function fmtDate(s: string) {
    const d = new Date(s);
    if (isNaN(d.getTime())) return s;
    return d.toLocaleString(i18n.locale, { dateStyle: "medium", timeStyle: "short" });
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
      const text = await readVersionText(v.id);
      if (sel?.id !== v.id) return; // another version was clicked meanwhile
      versionText = text;
      await computeDiff();
    } catch (e) {
      if (sel?.id === v.id) versionText = t("versions.err.read", { error: String(e) });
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
        out.push({ kind: "skip", text: String(ls.length - 6) });
        out.push(...ls.slice(-3).map((text) => ({ kind, text }) as const));
      } else out.push(...ls.map((text) => ({ kind, text }) as const));
    }
    lines = out;
  }

  async function restore() {
    if (!sel) return;
    const tab = workspace.tabFor(path);
    const ok = await ui.confirm(
      t("versions.restore.confirm", { date: fmtDate(sel.createdAt) }),
      (tab?.dirty ? t("versions.restore.dirty") + " " : "") + t("versions.restore.detail"),
      t("versions.restore.button"),
    );
    if (!ok) return;
    busy = true;
    try {
      await restoreVersion(sel.id);
      if (tab) workspace.setDirty(tab.id, false);
      await workspace.instanceFor(path)?.reload?.();
      ui.toast(t("versions.restored"), "ok");
      await loadList();
      await loadCurrent();
      await computeDiff();
    } catch (e) {
      ui.error(t("versions.err.restore"), e);
    }
    busy = false;
  }

  async function snapshotNow() {
    busy = true;
    try {
      if (workspace.tabFor(path)?.dirty) {
        const r = await ui.choose(t("versions.saveFirst.title"), t("versions.saveFirst.text"), [
          { id: "cancel", label: t("common.cancel") },
          { id: "skip", label: t("versions.saveFirst.skip") },
          { id: "save", label: t("versions.saveFirst.save"), kind: "primary" },
        ]);
        if (r === "cancel") return;
        if (r === "save" && !(await workspace.save(path))) return;
      }
      await snapshotVersion(path, "manual");
      ui.toast(t("versions.saved"), "ok");
      await loadList();
    } catch (e) {
      ui.error(t("versions.err.save"), e);
    } finally {
      busy = false;
    }
  }

  async function remove(v: Version) {
    const ok = await ui.confirm(t("versions.delete.confirm", { date: fmtDate(v.createdAt) }), t("versions.delete.detail"), t("common.delete"), true);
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
      ui.error(t("versions.err.delete"), e);
    }
  }

  onMount(() => {
    void loadList().then(() => versions[0] && pick(versions[0]));
    void loadCurrent();
  });

  function onKey(e: KeyboardEvent) {
    if (e.key === "Escape" && !ui.dialog && !e.defaultPrevented) {
      e.preventDefault();
      onClose();
    }
  }
</script>

<svelte:window onkeydown={onKey} />

<div class="overlay" role="presentation" onmousedown={(e) => e.target === e.currentTarget && onClose()}>
  <div class="panel" role="dialog" aria-label={t("versions.title")}>
    <header>
      <Icon name="history" size={18} />
      <div class="ttl">
        <div class="name">{t("versions.titleFor", { name: basename(path) })}</div>
        <div class="muted small">{t("versions.intro")}</div>
      </div>
      <button class="btn" onclick={snapshotNow} disabled={busy}><Icon name="save" size={14} /> {t("versions.saveNow")}</button>
      <button class="icon-btn" title={t("common.close")} onclick={onClose}><Icon name="close" size={16} /></button>
    </header>
    <div class="body">
      <div class="list">
        {#if loading}
          <div class="pad muted">{t("common.loading")}</div>
        {:else if error}
          <div class="pad err">{t("versions.err.load", { error })}</div>
        {:else if !versions.length}
          <div class="pad muted">{t("versions.none")}</div>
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
            <div class="muted small">{v.label || reasonLabel(v.reason) || v.reason} · {formatBytes(v.size)}</div>
            <button
              class="icon-btn ver-del"
              title={t("versions.delete.title")}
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
              <button class:on={mode === "diff"} onclick={() => (mode = "diff")} disabled={currentText == null}>{t("versions.mode.diff")}</button>
              <button class:on={mode === "text"} onclick={() => (mode = "text")}>{t("versions.mode.text")}</button>
            </div>
            <span class="grow"></span>
            <button class="btn primary" onclick={restore} disabled={busy}><Icon name="undo" size={14} /> {t("versions.restore.this")}</button>
          </div>
          <div class="content selectable">
            {#if versionText == null}
              <div class="pad muted">{t("common.loading")}</div>
            {:else if mode === "diff" && currentText != null}
              {#if lines.every((l) => l.kind === "same" || l.kind === "skip")}
                <div class="pad muted">{t("versions.same")}</div>
              {/if}
              <div class="legend muted small">
                <span class="sw sw-del"></span> {t("versions.legend.old")} <span class="sw sw-add"></span> {t("versions.legend.new")}
              </div>
              {#each lines as l}
                <div class="line {l.kind}">{l.kind === "skip" ? tn("versions.unchanged", Number(l.text)) : l.text || " "}</div>
              {/each}
            {:else}
              {#if mode === "diff"}<div class="pad muted small">{t("versions.noCompare")}</div>{/if}
              <pre class="full">{versionText}</pre>
            {/if}
          </div>
        {:else}
          <div class="pad muted">{t("versions.pick")}</div>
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
  .ver-del {
    position: absolute;
    right: 4px;
    top: 50%;
    transform: translateY(-50%);
    visibility: hidden;
  }
  .ver:hover .ver-del {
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
  .sw-add {
    background: var(--diff-add);
  }
  .sw-del {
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
