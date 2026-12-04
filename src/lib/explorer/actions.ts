// Explorer file operations, shared by the context menu, toolbar and keyboard handler.
import {
  addIndexRoot,
  createDir,
  createFile,
  duplicatePath,
  estimateFolder,
  movePaths,
  openWithOs,
  removeIndexRoot,
  renamePath,
  revealInOs,
  trashPaths,
  writeBinaryFile,
} from "$lib/api";
import { appSettings } from "$lib/stores/settings.svelte";
import { ui, type MenuEntry } from "$lib/stores/ui.svelte";
import { workspace } from "$lib/stores/workspace.svelte";
import {
  basename,
  dirname,
  extOf,
  formatBytes,
  isMac,
  isWindows,
  isWithin,
  join,
  modLabel,
  revealLabel,
  trashLabel,
} from "$lib/workbench/paths";
import { tree, type Row } from "./tree.svelte";
import { t, tn } from "$lib/i18n";

export async function openFolderDialog() {
  try {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const picked = await open({ directory: true, multiple: false, title: t("explorer.pickFolder") });
    if (typeof picked === "string" && picked) await addWorkspaceFolder(picked);
  } catch (e) {
    ui.error(t("explorer.err.picker"), e);
  }
}

export async function addWorkspaceFolder(path: string) {
  const list = appSettings.value.workspaceFolders ?? [];
  // already visible inside another folder: just open it there
  if (tree.roots.some((r) => isWithin(path, r))) return tree.revealPath(path);
  if (!list.includes(path)) await appSettings.update({ workspaceFolders: [...list, path] });
  await tree.expand(path);
  tree.select(path);
}

export async function removeWorkspaceFolder(path: string) {
  const list = appSettings.value.workspaceFolders ?? [];
  await appSettings.update({ workspaceFolders: list.filter((p) => p !== path) });
  tree.collapse(path);
  tree.selected.delete(path);
}

export async function startNew(kind: "file" | "folder", dir = tree.targetDir()) {
  if (!dir) {
    ui.toast(t("explorer.openFolderFirst"));
    return;
  }
  await tree.expand(dir);
  tree.editing = { mode: kind === "file" ? "new-file" : "new-folder", path: dir, value: "", error: null, warning: null };
}

export function startRename(path: string) {
  if (tree.roots.includes(path)) return;
  tree.editing = { mode: "rename", path, value: basename(path), error: null, warning: null };
}

/** Commit the inline edit row. Returns false if validation blocks it. */
export async function commitEdit(): Promise<boolean> {
  const ed = tree.editing;
  if (!ed) return true;
  const name = ed.value;
  if (ed.mode === "rename") {
    if (name === basename(ed.path)) {
      tree.editing = null;
      return true;
    }
    const dir = dirname(ed.path);
    const v = tree.validateName(name, dir, ed.path);
    if (v.error) {
      ed.error = v.error;
      return false;
    }
    tree.editing = null;
    try {
      const np = await renamePath(ed.path, name);
      workspace.renamed(ed.path, np);
      if (tree.expanded.has(ed.path)) {
        tree.expanded.delete(ed.path);
        tree.expanded.add(np);
      }
      await tree.load(dir);
      tree.select(np);
    } catch (e) {
      ui.error(t("explorer.err.rename"), e);
    }
    return true;
  }
  if (!name.trim()) {
    tree.editing = null;
    return true;
  }
  // a name without an extension would make a file nothing can open: default to a plain text note
  const fileName = ed.mode === "new-file" && !extOf(name.trim()) ? `${name.trim()}.txt` : name;
  const v = tree.validateName(fileName, ed.path);
  if (v.error) {
    ed.error = v.error;
    return false;
  }
  tree.editing = null;
  try {
    const target = join(ed.path, fileName);
    const created = ed.mode === "new-file" ? await createFile(target) : await createDir(target);
    // an empty .docx is not a valid Word document: write a blank one
    if (ed.mode === "new-file" && extOf(created) === "docx") {
      const { blankDocumentBytes } = await import("@docx-editor.dev/core");
      await writeBinaryFile(created, blankDocumentBytes());
    }
    await tree.load(ed.path);
    tree.select(created);
    if (ed.mode === "new-file") await workspace.openFile(created, null, false);
  } catch (e) {
    ui.error(ed.mode === "new-file" ? t("explorer.err.createFile") : t("explorer.err.createFolder"), e);
  }
  return true;
}

export function cancelEdit() {
  tree.editing = null;
}

export async function trash(paths: string[]) {
  paths = paths.filter((p) => !tree.roots.includes(p));
  if (!paths.length) return;
  const what = paths.length === 1 ? `“${basename(paths[0])}”` : tn("explorer.items", paths.length);
  const ok = await ui.confirm(
    `${trashLabel()}: ${what}?`,
    isWindows() ? t("explorer.trash.detailWin") : t("explorer.trash.detailMac"),
    trashLabel(),
    true,
  );
  if (!ok) return;
  try {
    await trashPaths(paths);
    workspace.removed(paths);
    for (const p of paths) tree.selected.delete(p);
    await Promise.all([...new Set(paths.map(dirname))].map((d) => tree.load(d)));
  } catch (e) {
    ui.error(t("explorer.err.trash"), e);
  }
}

export function setClipboard(paths: string[], cut: boolean) {
  paths = cut ? paths.filter((p) => !tree.roots.includes(p)) : paths;
  if (!paths.length) return;
  tree.clipboard = { paths, cut };
  void navigator.clipboard?.writeText(paths.join("\n")).catch(() => {});
}

export async function paste(dir = tree.targetDir()) {
  const cb = tree.clipboard;
  if (!cb || !dir) return;
  await transfer(cb.paths, dir, !cb.cut, false);
  if (cb.cut) tree.clipboard = null;
}

/** Move or copy paths into dir (drag&drop, paste). */
export async function transfer(sources: string[], dir: string, copy: boolean, confirmMove = true): Promise<void> {
  // a workspace folder itself is never moved (it can be in a multi-selection that is dragged)
  const valid = sources.filter((s) => !isWithin(dir, s) && (copy || (dirname(s) !== dir && !tree.roots.includes(s))));
  if (!valid.length) return;
  if (!copy && confirmMove) {
    const what = valid.length === 1 ? `“${basename(valid[0])}”` : tn("explorer.items", valid.length);
    const ok = await ui.confirm(t("explorer.move.confirm", { what, dir: basename(dir) }), undefined, t("explorer.move.button"));
    if (!ok) return;
  }
  try {
    const result = await movePaths(valid, dir, copy);
    if (!copy) valid.forEach((s, i) => result[i] && workspace.renamed(s, result[i]));
    const dirs = new Set([dir, ...(copy ? [] : valid.map(dirname))]);
    await Promise.all([...dirs].map((d) => tree.load(d)));
    await tree.expand(dir);
    tree.selected.clear();
    result.forEach((p) => tree.selected.add(p));
    if (result[0]) tree.focused = result[0];
  } catch (e) {
    ui.error(copy ? t("explorer.err.copy") : t("explorer.err.move"), e);
  }
}

export async function duplicate(path: string) {
  try {
    const np = await duplicatePath(path);
    await tree.load(dirname(path));
    tree.select(np);
  } catch (e) {
    ui.error(t("explorer.err.duplicate"), e);
  }
}

function copyText(text: string) {
  navigator.clipboard?.writeText(text).then(
    () => ui.toast(t("explorer.copied"), "ok", 1800),
    (e) => ui.error(t("explorer.err.copy"), e),
  );
}

export async function indexFolder(path: string) {
  let detail = t("explorer.index.detail");
  try {
    const est = await estimateFolder(path);
    const mins = Math.max(1, Math.round(est.seconds / 60));
    detail = t("explorer.index.estimate", {
      docs: tn("explorer.docs", est.files),
      size: formatBytes(est.bytes),
      time: tn("explorer.minutes", mins),
    });
  } catch {}
  const ok = await ui.confirm(t("explorer.index.confirm", { name: basename(path) }), detail, t("explorer.index.button"));
  if (!ok) return;
  try {
    await addIndexRoot(path);
    await tree.refreshAll();
    ui.toast(t("explorer.index.done", { name: basename(path) }), "ok");
  } catch (e) {
    ui.error(t("explorer.err.index"), e);
  }
}

export async function stopIndexing(path: string) {
  const r = tree.indexRootFor(path);
  if (!r) return;
  const ok = await ui.confirm(
    t("explorer.unindex.confirm", { name: basename(path) }),
    t("explorer.unindex.detail"),
    t("explorer.unindex.button"),
  );
  if (!ok) return;
  try {
    await removeIndexRoot(r.id);
    await tree.refreshAll();
  } catch (e) {
    ui.error(t("explorer.err.unindex"), e);
  }
}

/** Open the search panel limited to this (searchable) folder. */
function searchIn(path: string) {
  ui.searchScope = path;
  ui.leftView = "search";
  ui.leftCollapsed = false;
}

/** Build the context menu for a row (null = empty area). */
export function menuFor(row: Row | null): MenuEntry[] {
  const cb = tree.clipboard;
  const pasteItem: MenuEntry = {
    label: t("explorer.menu.paste"),
    icon: "paste",
    shortcut: modLabel("V"),
    disabled: !cb,
    run: () => paste(row ? (row.isDir ? row.path : (row.parent ?? dirname(row.path))) : tree.targetDir()),
  };
  if (!row) {
    return [
      { label: t("explorer.menu.newFile"), icon: "new-file", run: () => startNew("file") },
      { label: t("explorer.menu.newFolder"), icon: "new-folder", run: () => startNew("folder") },
      pasteItem,
      "separator",
      { label: t("explorer.menu.openFolder"), icon: "folder-open", run: openFolderDialog },
      { label: t("explorer.menu.refresh"), icon: "refresh", run: () => tree.refreshAll() },
    ];
  }
  const sel = tree.selected.has(row.path) ? tree.selectedDistinct() : [row.path];
  const multi = sel.length > 1;
  const path = row.path;
  // (a "relative path" copy entry was dropped: it is a developer concept and cluttered the menu)
  const copyPaths: MenuEntry[] = [{ label: t("explorer.menu.copyPath"), run: () => copyText(sel.join("\n")) }];
  if (multi) {
    return [
      { label: t("explorer.menu.cut"), icon: "cut", shortcut: modLabel("X"), run: () => setClipboard(sel, true) },
      { label: t("explorer.menu.copy"), icon: "copy", shortcut: modLabel("C"), run: () => setClipboard(sel, false) },
      "separator",
      ...copyPaths,
      "separator",
      { label: trashLabel(), icon: "trash", danger: true, run: () => trash(sel) },
    ];
  }
  const indexItems: MenuEntry[] = [];
  if (row.isDir) {
    if (tree.indexRootFor(path)) indexItems.push({ label: t("explorer.unindex.button"), icon: "folder", run: () => stopIndexing(path) });
    else if (tree.isUnderIndexRoot(path))
      indexItems.push({ label: t("explorer.menu.alreadyIndexed"), icon: "folder-indexed", disabled: true });
    else indexItems.push({ label: t("explorer.menu.index"), icon: "folder-indexed", run: () => indexFolder(path) });
  }
  if (row.isDir && (tree.indexRootFor(path) || tree.isUnderIndexRoot(path)))
    indexItems.unshift({ label: t("explorer.menu.searchHere"), icon: "search", run: () => searchIn(path) });
  if (row.isRoot) {
    return [
      { label: t("explorer.menu.newFile"), icon: "new-file", run: () => startNew("file", path) },
      { label: t("explorer.menu.newFolder"), icon: "new-folder", run: () => startNew("folder", path) },
      pasteItem,
      "separator",
      { label: revealLabel(), icon: "reveal", run: () => revealInOs(path).catch((e) => ui.error(t("explorer.err.reveal"), e)) },
      ...copyPaths.slice(0, 1),
      "separator",
      ...indexItems,
      "separator",
      { label: t("explorer.menu.removeRoot"), icon: "close", run: () => removeWorkspaceFolder(path) },
    ];
  }
  const common: MenuEntry[] = [
    "separator",
    { label: t("explorer.menu.cut"), icon: "cut", shortcut: modLabel("X"), run: () => setClipboard([path], true) },
    { label: t("explorer.menu.copy"), icon: "copy", shortcut: modLabel("C"), run: () => setClipboard([path], false) },
    pasteItem,
    { label: t("explorer.menu.duplicate"), run: () => duplicate(path) },
    "separator",
    ...copyPaths,
    "separator",
    { label: t("explorer.menu.rename"), icon: "rename", shortcut: isMac() ? "↩" : "F2", run: () => startRename(path) },
    { label: trashLabel(), icon: "trash", danger: true, shortcut: isMac() ? "⌘⌫" : "Del", run: () => trash([path]) },
  ];
  if (row.isDir) {
    return [
      { label: t("explorer.menu.newFile"), icon: "new-file", run: () => startNew("file", path) },
      { label: t("explorer.menu.newFolder"), icon: "new-folder", run: () => startNew("folder", path) },
      "separator",
      { label: revealLabel(), icon: "reveal", run: () => revealInOs(path).catch((e) => ui.error(t("explorer.err.reveal"), e)) },
      "separator",
      ...indexItems,
      ...common,
    ];
  }
  return [
    { label: t("explorer.menu.open"), icon: "open", run: () => workspace.openFile(path, null, false) },
    { label: t("explorer.menu.openWithOs"), run: () => openWithOs(path).catch((e) => ui.error(t("explorer.err.open"), e)) },
    { label: revealLabel(), icon: "reveal", run: () => revealInOs(path).catch((e) => ui.error(t("explorer.err.reveal"), e)) },
    { label: t("explorer.menu.history"), icon: "history", run: () => (ui.historyPath = path) },
    ...common,
  ];
}
