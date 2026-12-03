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
} from "$lib/api";
import { appSettings } from "$lib/stores/settings.svelte";
import { ui, type MenuEntry } from "$lib/stores/ui.svelte";
import { workspace } from "$lib/stores/workspace.svelte";
import {
  basename,
  dirname,
  formatBytes,
  isMac,
  isWithin,
  join,
  modLabel,
  relativeTo,
  revealLabel,
  trashLabel,
} from "$lib/workbench/paths";
import { tree, type Row } from "./tree.svelte";

export async function openFolderDialog() {
  try {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const picked = await open({ directory: true, multiple: false, title: "Choose a folder to show" });
    if (typeof picked === "string" && picked) await addWorkspaceFolder(picked);
  } catch (e) {
    ui.error("Could not open the folder picker", e);
  }
}

export async function addWorkspaceFolder(path: string) {
  const list = appSettings.value.workspaceFolders ?? [];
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
    ui.toast("Open a folder first.");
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
      ui.error("Could not rename", e);
    }
    return true;
  }
  if (!name.trim()) {
    tree.editing = null;
    return true;
  }
  const v = tree.validateName(name, ed.path);
  if (v.error) {
    ed.error = v.error;
    return false;
  }
  tree.editing = null;
  try {
    const target = join(ed.path, name);
    const created = ed.mode === "new-file" ? await createFile(target) : await createDir(target);
    await tree.load(ed.path);
    tree.select(created);
    if (ed.mode === "new-file") await workspace.openFile(created, null, false);
  } catch (e) {
    ui.error(ed.mode === "new-file" ? "Could not create the file" : "Could not create the folder", e);
  }
  return true;
}

export function cancelEdit() {
  tree.editing = null;
}

export async function trash(paths: string[]) {
  paths = paths.filter((p) => !tree.roots.includes(p));
  if (!paths.length) return;
  const what = paths.length === 1 ? `“${basename(paths[0])}”` : `${paths.length} items`;
  const ok = await ui.confirm(
    `${trashLabel()}: ${what}?`,
    isMac() ? "You can put it back from the Trash." : "You can restore it from the Recycle Bin.",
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
    ui.error("Could not move to trash", e);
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
  const valid = sources.filter((s) => !isWithin(dir, s) && (copy || dirname(s) !== dir));
  if (!valid.length) return;
  if (!copy && confirmMove) {
    const what = valid.length === 1 ? `“${basename(valid[0])}”` : `${valid.length} items`;
    const ok = await ui.confirm(`Move ${what} into “${basename(dir)}”?`, undefined, "Move");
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
    ui.error(copy ? "Could not copy" : "Could not move", e);
  }
}

export async function duplicate(path: string) {
  try {
    const np = await duplicatePath(path);
    await tree.load(dirname(path));
    tree.select(np);
  } catch (e) {
    ui.error("Could not duplicate", e);
  }
}

function copyText(t: string) {
  navigator.clipboard?.writeText(t).then(
    () => ui.toast("Copied to clipboard", "ok", 1800),
    (e) => ui.error("Could not copy", e),
  );
}

function rootOf(path: string): string | undefined {
  return tree.roots.find((r) => isWithin(path, r));
}

export async function indexFolder(path: string) {
  let detail = "OfficeBuddy will read the documents in this folder in the background so you can search by their content.";
  try {
    const est = await estimateFolder(path);
    const mins = Math.max(1, Math.round(est.seconds / 60));
    detail = `About ${est.files.toLocaleString()} documents (${formatBytes(est.bytes)}). OfficeBuddy reads them in the background — roughly ${mins} minute${mins === 1 ? "" : "s"}. You can keep working meanwhile.`;
  } catch {}
  const ok = await ui.confirm(`Make “${basename(path)}” searchable by content?`, detail, "Make searchable");
  if (!ok) return;
  try {
    await addIndexRoot(path);
    await tree.refreshAll();
    ui.toast(`“${basename(path)}” will be searchable soon.`, "ok");
  } catch (e) {
    ui.error("Could not add the folder to search", e);
  }
}

export async function stopIndexing(path: string) {
  const r = tree.indexRootFor(path);
  if (!r) return;
  const ok = await ui.confirm(
    `Stop making “${basename(path)}” searchable?`,
    "Its documents will no longer appear in content search. Your files are not changed.",
    "Stop indexing",
  );
  if (!ok) return;
  try {
    await removeIndexRoot(r.id);
    await tree.refreshAll();
  } catch (e) {
    ui.error("Could not stop indexing", e);
  }
}

/** Build the context menu for a row (null = empty area). */
export function menuFor(row: Row | null): MenuEntry[] {
  const cb = tree.clipboard;
  const pasteItem: MenuEntry = {
    label: "Paste",
    icon: "paste",
    shortcut: modLabel("V"),
    disabled: !cb,
    run: () => paste(row ? (row.isDir ? row.path : (row.parent ?? dirname(row.path))) : tree.targetDir()),
  };
  if (!row) {
    return [
      { label: "New File", icon: "new-file", run: () => startNew("file") },
      { label: "New Folder", icon: "new-folder", run: () => startNew("folder") },
      pasteItem,
      "separator",
      { label: "Open Folder…", icon: "folder-open", run: openFolderDialog },
      { label: "Refresh", icon: "refresh", run: () => tree.refreshAll() },
    ];
  }
  const sel = tree.selected.has(row.path) ? tree.selectedDistinct() : [row.path];
  const multi = sel.length > 1;
  const path = row.path;
  const copyPaths: MenuEntry[] = [
    { label: "Copy Path", run: () => copyText(sel.join("\n")) },
    {
      label: "Copy Relative Path",
      run: () => copyText(sel.map((p) => (rootOf(p) ? relativeTo(p, rootOf(p)!) || basename(p) : p)).join("\n")),
    },
  ];
  if (multi) {
    return [
      { label: "Cut", icon: "cut", shortcut: modLabel("X"), run: () => setClipboard(sel, true) },
      { label: "Copy", icon: "copy", shortcut: modLabel("C"), run: () => setClipboard(sel, false) },
      "separator",
      ...copyPaths,
      "separator",
      { label: `${trashLabel()}`, icon: "trash", danger: true, run: () => trash(sel) },
    ];
  }
  const indexItems: MenuEntry[] = [];
  if (row.isDir) {
    if (tree.indexRootFor(path)) indexItems.push({ label: "Stop indexing", icon: "folder", run: () => stopIndexing(path) });
    else if (tree.isUnderIndexRoot(path))
      indexItems.push({ label: "Already searchable (inside a searchable folder)", icon: "folder-indexed", disabled: true });
    else indexItems.push({ label: "Index this folder for search", icon: "folder-indexed", run: () => indexFolder(path) });
  }
  if (row.isRoot) {
    return [
      { label: "New File", icon: "new-file", run: () => startNew("file", path) },
      { label: "New Folder", icon: "new-folder", run: () => startNew("folder", path) },
      pasteItem,
      "separator",
      { label: revealLabel(), icon: "reveal", run: () => revealInOs(path).catch((e) => ui.error("Could not show", e)) },
      ...copyPaths.slice(0, 1),
      "separator",
      ...indexItems,
      "separator",
      { label: "Remove Folder from List", icon: "close", run: () => removeWorkspaceFolder(path) },
    ];
  }
  const common: MenuEntry[] = [
    "separator",
    { label: "Cut", icon: "cut", shortcut: modLabel("X"), run: () => setClipboard([path], true) },
    { label: "Copy", icon: "copy", shortcut: modLabel("C"), run: () => setClipboard([path], false) },
    pasteItem,
    { label: "Duplicate", run: () => duplicate(path) },
    "separator",
    ...copyPaths,
    "separator",
    { label: "Rename…", icon: "rename", shortcut: isMac() ? "↩" : "F2", run: () => startRename(path) },
    { label: trashLabel(), icon: "trash", danger: true, shortcut: isMac() ? "⌘⌫" : "Del", run: () => trash([path]) },
  ];
  if (row.isDir) {
    return [
      { label: "New File", icon: "new-file", run: () => startNew("file", path) },
      { label: "New Folder", icon: "new-folder", run: () => startNew("folder", path) },
      "separator",
      { label: revealLabel(), icon: "reveal", run: () => revealInOs(path).catch((e) => ui.error("Could not show", e)) },
      "separator",
      ...indexItems,
      ...common,
    ];
  }
  return [
    { label: "Open", icon: "open", run: () => workspace.openFile(path, null, false) },
    { label: "Open with Default App", run: () => openWithOs(path).catch((e) => ui.error("Could not open", e)) },
    { label: revealLabel(), icon: "reveal", run: () => revealInOs(path).catch((e) => ui.error("Could not show", e)) },
    { label: "File History…", icon: "history", run: () => (ui.historyPath = path) },
    ...common,
  ];
}
