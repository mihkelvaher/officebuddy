<script lang="ts">
  import { onMount, tick, untrack } from "svelte";
  import { onFsChanged } from "$lib/api";
  import { ui } from "$lib/stores/ui.svelte";
  import { workspace } from "$lib/stores/workspace.svelte";
  import { appSettings } from "$lib/stores/settings.svelte";
  import Icon from "$lib/workbench/Icon.svelte";
  import { fileIcon, iconColor } from "$lib/editors/kinds";
  import { dirname, isMac, isWithin, modKey, stemLength } from "$lib/workbench/paths";
  import { tree, type Row } from "./tree.svelte";
  import ModelSetupCard from "$lib/setup/ModelSetupCard.svelte";
  import { t, tn } from "$lib/i18n";
  import {
    cancelEdit,
    commitEdit,
    menuFor,
    openFolderDialog,
    paste,
    setClipboard,
    startNew,
    startRename,
    transfer,
    trash,
  } from "./actions";

  const ROW_H = 24;
  let listEl = $state<HTMLDivElement>();
  let filterEl = $state<HTMLInputElement>();
  let scrollTop = $state(0);
  let viewH = $state(400);
  let filterOpen = $state(false);

  const rows = $derived(tree.rows);
  const start = $derived(Math.max(0, Math.floor(scrollTop / ROW_H) - 8));
  const end = $derived(Math.min(rows.length, Math.ceil((scrollTop + viewH) / ROW_H) + 8));
  const visible = $derived(rows.slice(start, end));

  // ── lifecycle ──
  onMount(() => {
    let unlisten: (() => void) | null = null;
    let unDrop: (() => void) | null = null;
    let disposed = false;
    void tree.loadIndexRoots();
    for (const r of tree.roots) if (!tree.children.has(r)) void tree.expand(r);
    onFsChanged((e) => void tree.onFsChanged(e.paths))
      .then((u) => (disposed ? u() : (unlisten = u)))
      .catch(() => {});
    setupOsDrop()
      .then((u) => (disposed ? u?.() : (unDrop = u)))
      .catch(() => {});
    const ro = new ResizeObserver(() => (viewH = listEl?.clientHeight ?? viewH));
    if (listEl) ro.observe(listEl);
    return () => {
      disposed = true;
      unlisten?.();
      unDrop?.();
      ro.disconnect();
    };
  });

  // new workspace folders get expanded automatically; settings changes reload listings
  let prevRoots = "";
  $effect(() => {
    const key = tree.roots.join("\n");
    if (key !== prevRoots) {
      const before = new Set(prevRoots.split("\n"));
      prevRoots = key;
      untrack(() => {
        for (const r of tree.roots) if (!before.has(r) && !tree.children.has(r)) void tree.expand(r);
        tree.scheduleWatch();
      });
    }
  });
  let prevHidden: boolean | null = null;
  $effect(() => {
    const h = appSettings.value.showHidden;
    if (prevHidden !== null && prevHidden !== h) untrack(() => void tree.refreshAll());
    prevHidden = h;
  });

  // ── auto reveal active editor file ──
  $effect(() => {
    const p = workspace.activePath;
    if (!p) return;
    untrack(() => void reveal(p));
  });

  async function reveal(p: string) {
    const root = tree.roots.find((r) => isWithin(p, r));
    if (!root || dragging) return;
    {
      const chain: string[] = [];
      let d = dirname(p);
      while (d && isWithin(d, root)) {
        chain.unshift(d);
        if (d === root || d.length <= root.length) break;
        d = dirname(d);
      }
      for (const dir of chain) if (!tree.expanded.has(dir)) await tree.expand(dir);
      if (tree.selected.size <= 1) {
        tree.selected.clear();
        tree.selected.add(p);
        tree.focused = p;
        tree.anchor = p;
      }
      await tick();
      scrollToPath(p);
    }
  }

  function scrollToPath(p: string) {
    const i = tree.rows.findIndex((r) => r.path === p);
    if (i < 0 || !listEl) return;
    const top = i * ROW_H;
    if (top < listEl.scrollTop) listEl.scrollTop = top;
    else if (top + ROW_H > listEl.scrollTop + listEl.clientHeight) listEl.scrollTop = top + ROW_H - listEl.clientHeight;
  }

  // ── mouse ──
  let suppressClick = false;
  function rowClick(e: MouseEvent, row: Row) {
    if (suppressClick || row.phantom) return;
    if (tree.editing && tree.editing.path === row.path) return;
    const toggle = modKey(e);
    const range = e.shiftKey;
    tree.select(row.path, { toggle, range });
    listEl?.focus();
    if (toggle || range) return;
    if (row.isDir) void tree.toggle(row.path);
    else void workspace.openFile(row.path, null, true);
  }
  function rowDblClick(row: Row) {
    if (!row.isDir && !row.phantom) void workspace.openFile(row.path, null, false);
  }
  function rowMenu(e: MouseEvent, row: Row | null) {
    e.preventDefault();
    e.stopPropagation();
    if (row && !tree.selected.has(row.path)) tree.select(row.path);
    ui.openMenu(e, menuFor(row));
  }

  // ── pointer based drag & drop (works inside Tauri on all platforms) ──
  let dragging = $state(false);
  let dragPaths: string[] = [];
  let ghost = $state<{ x: number; y: number; label: string } | null>(null);
  let hoverTimer: ReturnType<typeof setTimeout> | null = null;
  let hoverDir: string | null = null;

  function dropDirAt(x: number, y: number, sources: string[], copy: boolean): string | null {
    const el = document.elementFromPoint(x, y) as HTMLElement | null;
    const rowEl = el?.closest<HTMLElement>("[data-path]");
    if (!rowEl) {
      if (el?.closest(".tree-list")) return tree.roots.length === 1 ? tree.roots[0] : null;
      return null;
    }
    const path = rowEl.dataset.path!;
    const isDir = rowEl.dataset.dir === "1";
    const dir = isDir ? path : dirname(path);
    if (sources.some((s) => isWithin(dir, s))) return null;
    if (!copy && sources.every((s) => dirname(s) === dir)) return null;
    return dir;
  }

  function rowPointerDown(e: PointerEvent, row: Row) {
    if (e.button !== 0 || row.phantom || row.isRoot || tree.editing) return;
    const sx = e.clientX;
    const sy = e.clientY;
    let started = false;
    const move = (ev: PointerEvent) => {
      if (!started) {
        if (Math.abs(ev.clientX - sx) + Math.abs(ev.clientY - sy) < 6) return;
        started = true;
        dragging = true;
        dragPaths = tree.selected.has(row.path) ? tree.selectedDistinct() : [row.path];
        if (!tree.selected.has(row.path)) tree.select(row.path);
      }
      const copy = isMac() ? ev.altKey : ev.ctrlKey;
      const n = dragPaths.length;
      ghost = { x: ev.clientX, y: ev.clientY, label: t(copy ? "explorer.drag.copy" : "explorer.drag.move", { what: n === 1 ? row.name : tn("explorer.items", n) }) };
      const dir = dropDirAt(ev.clientX, ev.clientY, dragPaths, copy);
      tree.dropTarget = dir;
      if (dir !== hoverDir) {
        hoverDir = dir;
        if (hoverTimer) clearTimeout(hoverTimer);
        if (dir && !tree.expanded.has(dir)) hoverTimer = setTimeout(() => void tree.expand(dir), 700);
      }
    };
    const up = (ev: PointerEvent) => {
      window.removeEventListener("pointermove", move);
      window.removeEventListener("pointerup", up);
      if (hoverTimer) clearTimeout(hoverTimer);
      if (!started) return;
      suppressClick = true;
      setTimeout(() => (suppressClick = false), 50);
      const copy = isMac() ? ev.altKey : ev.ctrlKey;
      const dir = tree.dropTarget;
      dragging = false;
      ghost = null;
      tree.dropTarget = null;
      hoverDir = null;
      if (dir) {
        void transfer(dragPaths, dir, copy);
      } else {
        const target = document.elementFromPoint(ev.clientX, ev.clientY);
        if (target && !target.closest(".explorer")) {
          // e.g. the chat panel can attach these files as context
          window.dispatchEvent(
            new CustomEvent("officebuddy:drop-paths", {
              detail: { paths: dragPaths, x: ev.clientX, y: ev.clientY, target },
            }),
          );
        }
      }
    };
    window.addEventListener("pointermove", move);
    window.addEventListener("pointerup", up);
  }

  // Files dropped from Finder / File Explorer → copy into the folder under the cursor.
  async function setupOsDrop(): Promise<(() => void) | null> {
    const { getCurrentWebview } = await import("@tauri-apps/api/webview");
    return getCurrentWebview().onDragDropEvent((ev) => {
      const p = ev.payload;
      if (p.type === "leave") {
        tree.dropTarget = null;
        return;
      }
      const scale = window.devicePixelRatio || 1;
      const x = p.position.x / scale;
      const y = p.position.y / scale;
      const el = document.elementFromPoint(x, y);
      const inTree = !!el?.closest(".explorer");
      if (p.type === "over" || p.type === "enter") {
        tree.dropTarget = inTree ? dropDirAt(x, y, [], true) : null;
      } else if (p.type === "drop") {
        const dir = inTree ? dropDirAt(x, y, [], true) : null;
        tree.dropTarget = null;
        if (dir) void transfer(p.paths, dir, true);
        else if (el)
          window.dispatchEvent(new CustomEvent("officebuddy:drop-paths", { detail: { paths: p.paths, x, y, target: el, external: true } }));
      }
    });
  }

  // ── keyboard ──
  function focusIndex(): number {
    return rows.findIndex((r) => r.path === tree.focused);
  }
  function moveFocus(i: number, extend: boolean) {
    const r = rows[Math.max(0, Math.min(rows.length - 1, i))];
    if (!r) return;
    if (extend) tree.select(r.path, { range: true });
    else tree.select(r.path);
    scrollToPath(r.path);
  }
  function openRow(r: Row, preview: boolean) {
    if (r.isDir) void tree.toggle(r.path);
    else void workspace.openFile(r.path, null, preview);
  }

  function onKey(e: KeyboardEvent) {
    if (tree.editing) return;
    const i = focusIndex();
    const cur = rows[i];
    const mod = modKey(e);
    switch (e.key) {
      case "ArrowDown":
        e.preventDefault();
        if (mod && isMac() && cur) openRow(cur, false);
        else moveFocus(i + 1, e.shiftKey);
        return;
      case "ArrowUp":
        e.preventDefault();
        moveFocus(i - 1, e.shiftKey);
        return;
      case "Home":
        e.preventDefault();
        moveFocus(0, e.shiftKey);
        return;
      case "End":
        e.preventDefault();
        moveFocus(rows.length - 1, e.shiftKey);
        return;
      case "ArrowRight":
        e.preventDefault();
        if (cur?.isDir) {
          if (!tree.expanded.has(cur.path)) void tree.expand(cur.path);
          else moveFocus(i + 1, false);
        }
        return;
      case "ArrowLeft":
        e.preventDefault();
        if (cur?.isDir && tree.expanded.has(cur.path)) tree.collapse(cur.path);
        else if (cur?.parent) moveFocus(rows.findIndex((r) => r.path === cur.parent), false);
        return;
      case "Enter":
        e.preventDefault();
        if (!cur) return;
        if (isMac() && !mod) startRename(cur.path);
        else openRow(cur, false);
        return;
      case " ":
        e.preventDefault();
        if (cur) openRow(cur, true);
        return;
      case "F2":
        e.preventDefault();
        if (cur) startRename(cur.path);
        return;
      case "Delete":
        e.preventDefault();
        void trash(tree.selectedDistinct());
        return;
      case "Backspace":
        if (mod) {
          e.preventDefault();
          void trash(tree.selectedDistinct());
        }
        return;
      case "Escape":
        if (tree.clipboard?.cut) tree.clipboard = null;
        if (tree.filter) clearFilter();
        return;
    }
    if (mod && !e.altKey) {
      const k = e.key.toLowerCase();
      if (k === "c") {
        e.preventDefault();
        setClipboard(tree.selectedDistinct(), false);
      } else if (k === "x") {
        e.preventDefault();
        setClipboard(tree.selectedDistinct(), true);
      } else if (k === "v") {
        e.preventDefault();
        void paste();
      } else if (k === "a") {
        e.preventDefault();
        rows.forEach((r) => !r.phantom && tree.selected.add(r.path));
      } else if (k === "f") {
        e.preventDefault();
        openFilter("");
      }
      return;
    }
    if (e.key.length === 1 && !e.ctrlKey && !e.metaKey && !e.altKey && e.key !== " ") {
      e.preventDefault();
      openFilter(tree.filter + e.key);
    }
  }

  // ── type to filter ──
  function openFilter(v: string) {
    tree.filter = v;
    filterOpen = true;
    tick().then(() => {
      filterEl?.focus();
      const n = filterEl?.value.length ?? 0;
      filterEl?.setSelectionRange(n, n);
    });
  }
  function clearFilter() {
    tree.filter = "";
    filterOpen = false;
    listEl?.focus();
  }
  function filterKey(e: KeyboardEvent) {
    if (e.key === "Escape") {
      e.preventDefault();
      clearFilter();
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      const first = rows.find((r) => r.match) ?? rows[0];
      if (first) tree.select(first.path);
      listEl?.focus();
    } else if (e.key === "Enter") {
      e.preventDefault();
      const first = rows.find((r) => r.match && !r.isDir);
      if (first) {
        tree.select(first.path);
        void workspace.openFile(first.path, null, false);
      }
    }
  }

  // ── inline edit ──
  function editInput(node: HTMLInputElement) {
    const ed = tree.editing;
    node.focus();
    if (ed?.mode === "rename") node.setSelectionRange(0, stemLength(ed.value));
    let committing = false;
    const onBlur = () => {
      if (!committing && tree.editing) void commitEdit().then((ok) => !ok && cancelEdit());
    };
    node.addEventListener("blur", onBlur);
    const onKey = async (e: KeyboardEvent) => {
      e.stopPropagation();
      if (e.key === "Enter") {
        e.preventDefault();
        committing = true;
        const ok = await commitEdit();
        committing = false;
        if (ok) listEl?.focus();
      } else if (e.key === "Escape") {
        e.preventDefault();
        committing = true;
        cancelEdit();
        listEl?.focus();
      }
    };
    node.addEventListener("keydown", onKey);
    return {
      destroy() {
        node.removeEventListener("blur", onBlur);
        node.removeEventListener("keydown", onKey);
      },
    };
  }
  function onEditInput(e: Event) {
    const ed = tree.editing;
    if (!ed) return;
    ed.value = (e.target as HTMLInputElement).value;
    const dir = ed.mode === "rename" ? dirname(ed.path) : ed.path;
    const v = tree.validateName(ed.value, dir, ed.mode === "rename" ? ed.path : undefined);
    ed.error = ed.value === "" && ed.mode !== "rename" ? null : v.error;
    ed.warning = v.warning;
  }

  function isEditingRow(r: Row) {
    const ed = tree.editing;
    if (!ed) return false;
    return r.phantom ? true : ed.mode === "rename" && ed.path === r.path;
  }

  function rowIcon(r: Row): { name: string; color: string } {
    if (r.isDir) {
      if (tree.isIndexedRoot(r)) return { name: "folder-indexed", color: "var(--accent)" };
      return { name: tree.expanded.has(r.path) ? "folder-open" : "folder", color: "var(--fg-2)" };
    }
    const n = fileIcon(r.path);
    return { name: n, color: iconColor(n) };
  }
  const isCut = (p: string) => !!tree.clipboard?.cut && tree.clipboard.paths.includes(p);
</script>

<div class="explorer">
  <div class="header">
    <span class="title">{t("explorer.title")}</span>
    <div class="tools">
      <button class="icon-btn" title={t("explorer.menu.newFile")} onclick={() => startNew("file")}><Icon name="new-file" size={15} /></button>
      <button class="icon-btn" title={t("explorer.menu.newFolder")} onclick={() => startNew("folder")}><Icon name="new-folder" size={15} /></button>
      <button class="icon-btn" title={t("explorer.menu.refresh")} onclick={() => tree.refreshAll()}><Icon name="refresh" size={15} /></button>
      <button class="icon-btn" title={t("explorer.collapseAll")} onclick={() => tree.collapseAll()}><Icon name="collapse" size={15} /></button>
      <button class="icon-btn" title={t("explorer.menu.openFolder")} onclick={openFolderDialog}><Icon name="plus" size={15} /></button>
    </div>
  </div>

  {#if filterOpen || tree.filter}
    <div class="filter">
      <Icon name="search" size={14} />
      <input
        bind:this={filterEl}
        class="filter-input"
        placeholder={t("explorer.filter")}
        value={tree.filter}
        oninput={(e) => (tree.filter = (e.target as HTMLInputElement).value)}
        onkeydown={filterKey}
        onblur={() => !tree.filter && (filterOpen = false)}
      />
      <button class="icon-btn small" title={t("explorer.clearFilter")} onclick={clearFilter}><Icon name="close" size={13} /></button>
    </div>
  {/if}

  <ModelSetupCard role="embed" />

  {#if tree.roots.length === 0}
    <div class="empty">
      <Icon name="folder-open" size={36} stroke={1.2} />
      <p>{t("explorer.empty")}</p>
      <button class="btn primary" onclick={openFolderDialog}>{t("explorer.menu.openFolder")}</button>
    </div>
  {:else}
    <div
      class="tree-list"
      role="tree"
      tabindex="0"
      aria-multiselectable="true"
      bind:this={listEl}
      onscroll={() => (scrollTop = listEl?.scrollTop ?? 0)}
      onkeydown={onKey}
      oncontextmenu={(e) => rowMenu(e, null)}
      class:drop-root={tree.dropTarget && tree.roots.length === 1 && tree.dropTarget === tree.roots[0]}
    >
      <div class="spacer" style="height:{rows.length * ROW_H}px">
        {#each visible as row, k (row.path)}
          {@const ic = rowIcon(row)}
          {@const editing = isEditingRow(row)}
          <!-- svelte-ignore a11y_click_events_have_key_events -->
          <div
            class="row"
            role="treeitem"
            tabindex="-1"
            aria-selected={tree.selected.has(row.path)}
            aria-expanded={row.isDir ? tree.expanded.has(row.path) : undefined}
            data-path={row.phantom ? undefined : row.path}
            data-dir={row.isDir ? "1" : "0"}
            class:selected={tree.selected.has(row.path)}
            class:focused={tree.focused === row.path}
            class:root={row.isRoot}
            class:cut={isCut(row.path)}
            class:drop={tree.dropTarget === row.path}
            class:active-file={workspace.activePath === row.path}
            style="top:{(start + k) * ROW_H}px;padding-left:{8 + row.depth * 14}px"
            title={row.isRoot ? row.path : undefined}
            onclick={(e) => rowClick(e, row)}
            ondblclick={() => rowDblClick(row)}
            oncontextmenu={(e) => !row.phantom && rowMenu(e, row)}
            onpointerdown={(e) => rowPointerDown(e, row)}
          >
            <span class="chev" class:open={tree.expanded.has(row.path)}>
              {#if row.isDir && !row.phantom}<Icon name="chevron" size={12} stroke={2} />{/if}
            </span>
            <span
              class="ic"
              title={ic.name === "folder-indexed" ? t("explorer.indexedFolder") : undefined}
            >
              <Icon name={row.phantom === "folder" ? "folder" : row.phantom === "file" ? "file" : ic.name} size={16} color={ic.color} />
            </span>
            {#if editing && tree.editing}
              <div class="edit-wrap">
                <input
                  class="edit"
                  class:invalid={!!tree.editing.error}
                  value={tree.editing.value}
                  spellcheck="false"
                  placeholder={row.phantom === "folder" ? t("explorer.ph.folder") : row.phantom === "file" ? t("explorer.ph.file") : ""}
                  oninput={onEditInput}
                  onclick={(e) => e.stopPropagation()}
                  ondblclick={(e) => e.stopPropagation()}
                  onpointerdown={(e) => e.stopPropagation()}
                  use:editInput
                />
                {#if tree.editing.error || tree.editing.warning}
                  <div class="edit-msg" class:err={!!tree.editing.error}>{tree.editing.error ?? tree.editing.warning}</div>
                {/if}
              </div>
            {:else}
              <span class="name" class:rootname={row.isRoot}>
                {#if row.match}{row.name.slice(0, row.match[0])}<mark>{row.name.slice(row.match[0], row.match[1])}</mark>{row.name.slice(
                    row.match[1],
                  )}{:else}{row.name}{/if}
              </span>
              {#if workspace.tabFor(row.path)?.dirty}<span class="dirty" title={t("explorer.unsaved")}></span>{/if}
              {#if row.isDir && tree.errors.has(row.path) && tree.expanded.has(row.path)}
                <span class="err" title={tree.errors.get(row.path)}><Icon name="warning" size={13} /></span>
              {/if}
            {/if}
          </div>
        {/each}
      </div>
    </div>
  {/if}
</div>

{#if ghost}
  <div class="ghost" style="left:{ghost.x + 14}px;top:{ghost.y + 10}px">{ghost.label}</div>
{/if}

<style>
  .explorer {
    flex: 1;
    min-height: 0;
    display: flex;
    flex-direction: column;
  }
  .header {
    flex: none;
    display: flex;
    align-items: center;
    height: 30px;
    padding: 0 6px 0 14px;
  }
  .title {
    flex: 1;
    font-size: 11px;
    font-weight: 600;
    letter-spacing: 0.04em;
    text-transform: uppercase;
    color: var(--fg-2);
  }
  .tools {
    display: flex;
    gap: 1px;
    opacity: 0.85;
  }
  .filter {
    flex: none;
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 0 8px 6px;
    padding: 0 4px 0 8px;
    height: 28px;
    border: 1px solid var(--accent);
    border-radius: var(--radius);
    background: var(--bg);
    color: var(--fg-2);
  }
  .filter-input {
    flex: 1;
    min-width: 0;
    border: none;
    outline: none;
    background: transparent;
    color: var(--fg);
  }
  .icon-btn.small {
    width: 20px;
    height: 20px;
  }
  .empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: 10px;
    padding: 40px 20px;
    text-align: center;
    color: var(--fg-2);
  }
  .tree-list {
    flex: 1;
    min-height: 0;
    overflow: auto;
    outline: none;
    padding-bottom: 24px;
  }
  .tree-list.drop-root {
    background: var(--accent-soft);
  }
  .spacer {
    position: relative;
    min-width: 100%;
  }
  .row {
    position: absolute;
    left: 0;
    right: 0;
    height: 24px;
    display: flex;
    align-items: center;
    gap: 4px;
    padding-right: 8px;
    white-space: nowrap;
    border-radius: 0;
  }
  .row:hover {
    background: var(--hover);
  }
  .row.selected {
    background: var(--selected);
  }
  .tree-list:focus-within .row.focused {
    box-shadow: inset 0 0 0 1px var(--accent);
  }
  .row.cut {
    opacity: 0.5;
  }
  .row.drop {
    background: var(--accent-soft);
    box-shadow: inset 0 0 0 1px var(--accent);
  }
  .chev {
    width: 14px;
    flex: none;
    display: flex;
    justify-content: center;
    color: var(--fg-2);
    transition: transform 0.12s;
  }
  .chev.open {
    transform: rotate(90deg);
  }
  .ic {
    display: flex;
  }
  .name {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
  }
  .rootname {
    font-weight: 600;
  }
  .row.active-file .name {
    color: var(--accent);
  }
  mark {
    background: color-mix(in srgb, var(--warn) 35%, transparent);
    color: inherit;
    border-radius: 2px;
  }
  .dirty {
    flex: none;
    width: 7px;
    height: 7px;
    border-radius: 50%;
    background: var(--fg-2);
  }
  .err {
    color: var(--warn);
    display: flex;
  }
  .edit-wrap {
    flex: 1;
    min-width: 0;
    position: relative;
  }
  .edit {
    width: 100%;
    height: 21px;
    padding: 0 4px;
    border: 1px solid var(--accent);
    border-radius: 3px;
    background: var(--bg);
    outline: none;
  }
  .edit.invalid {
    border-color: var(--danger);
  }
  .edit-msg {
    position: absolute;
    top: 22px;
    left: 0;
    right: 0;
    z-index: 3;
    padding: 4px 6px;
    font-size: 12px;
    white-space: normal;
    background: color-mix(in srgb, var(--warn) 18%, var(--bg));
    border: 1px solid var(--warn);
    border-radius: 0 0 4px 4px;
  }
  .edit-msg.err {
    background: color-mix(in srgb, var(--danger) 14%, var(--bg));
    border-color: var(--danger);
  }
  .ghost {
    position: fixed;
    z-index: 2000;
    pointer-events: none;
    padding: 3px 8px;
    border-radius: 4px;
    background: var(--accent);
    color: var(--accent-fg);
    font-size: 12px;
    box-shadow: var(--shadow);
  }
</style>
