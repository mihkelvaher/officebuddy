// Explorer tree model (kept at module level so it survives sidebar toggling).
import { SvelteMap, SvelteSet } from "svelte/reactivity";
import { listDir, listIndexRoots, watchPaths, type DirEntry, type IndexRoot } from "$lib/api";
import { appSettings } from "$lib/stores/settings.svelte";
import { t } from "$lib/i18n";
import { basename, dirname, extOf, isWithin, naturalCompare, isWindows } from "$lib/workbench/paths";

export interface Row {
  path: string;
  name: string;
  isDir: boolean;
  depth: number;
  isRoot: boolean;
  parent: string | null;
  entry?: DirEntry;
  /** placeholder row for inline "new file/folder" */
  phantom?: "file" | "folder";
  /** filter match range in name */
  match?: [number, number];
}

export interface EditState {
  mode: "rename" | "new-file" | "new-folder";
  /** rename: the item; new-*: the parent folder */
  path: string;
  value: string;
  error: string | null;
  warning: string | null;
}

function normKey(p: string) {
  const s = p.replace(/\\/g, "/").replace(/\/+$/, "");
  return isWindows() ? s.toLowerCase() : s;
}

class Tree {
  children = new SvelteMap<string, DirEntry[]>();
  errors = new SvelteMap<string, string>();
  expanded = new SvelteSet<string>();
  selected = new SvelteSet<string>();
  focused = $state<string | null>(null);
  anchor: string | null = null;
  clipboard = $state<{ paths: string[]; cut: boolean } | null>(null);
  editing = $state<EditState | null>(null);
  filter = $state("");
  indexRoots = $state<IndexRoot[]>([]);
  dropTarget = $state<string | null>(null);

  private loading = new Map<string, Promise<void>>();
  private reloads = new Map<string, Promise<void>>();
  private watchTimer: ReturnType<typeof setTimeout> | null = null;
  private lastWatch = "";

  /** Workspace folders shown at the top level. A folder inside another one is shown only once, nested. */
  get roots(): string[] {
    const list = [...new Set(appSettings.value.workspaceFolders ?? [])];
    return list.filter((p) => !list.some((q) => q !== p && normKey(q) !== normKey(p) && isWithin(p, q)));
  }

  /** Expand every folder from the workspace root down to `path` (inclusive) and select it. */
  async revealPath(path: string) {
    const root = this.roots.find((r) => isWithin(path, r));
    if (!root) return;
    let dir = root;
    await this.expand(dir);
    const sep = root.includes("\\") ? "\\" : "/";
    const rest = path.slice(root.length).split(/[\\/]/).filter(Boolean);
    for (const part of rest) {
      dir = `${dir.replace(/[\\/]+$/, "")}${sep}${part}`;
      await this.expand(dir);
    }
    this.select(path);
  }

  rows = $derived.by(() => this.computeRows());

  private sortEntries(list: DirEntry[]): DirEntry[] {
    const mode = appSettings.value.treeSort;
    const showHidden = appSettings.value.showHidden;
    const l = showHidden ? [...list] : list.filter((e) => !e.hidden);
    return l.sort((a, b) => {
      if (a.isDir !== b.isDir) return a.isDir ? -1 : 1;
      if (mode === "modified" && !a.isDir) return b.mtime - a.mtime || naturalCompare(a.name, b.name);
      if (mode === "type" && !a.isDir) return naturalCompare(a.ext, b.ext) || naturalCompare(a.name, b.name);
      return naturalCompare(a.name, b.name);
    });
  }

  private computeRows(): Row[] {
    const out: Row[] = [];
    const f = this.filter.trim().toLowerCase();
    const edit = this.editing;
    const matches = (name: string) => !f || name.toLowerCase().includes(f);
    // with a filter, a folder is shown if it or a loaded descendant matches
    const memo = new Map<string, boolean>();
    const hasMatch = (dir: string): boolean => {
      if (!f) return true;
      const m = memo.get(dir);
      if (m !== undefined) return m;
      memo.set(dir, false);
      const kids = this.children.get(dir) ?? [];
      const r = kids.some((k) => (!k.hidden || appSettings.value.showHidden) && (matches(k.name) || (k.isDir && hasMatch(k.path))));
      memo.set(dir, r);
      return r;
    };
    const mk = (r: Row): Row => {
      if (f) {
        const i = r.name.toLowerCase().indexOf(f);
        if (i >= 0) r.match = [i, i + f.length];
      }
      return r;
    };
    const walk = (dir: string, depth: number) => {
      if (edit && edit.mode !== "rename" && edit.path === dir) {
        out.push({
          path: dir + "\u0000new",
          name: "",
          isDir: edit.mode === "new-folder",
          depth,
          isRoot: false,
          parent: dir,
          phantom: edit.mode === "new-file" ? "file" : "folder",
        });
      }
      const kids = this.children.get(dir);
      if (!kids) return;
      for (const e of this.sortEntries(kids)) {
        if (f && !matches(e.name) && !(e.isDir && hasMatch(e.path))) continue;
        out.push(mk({ path: e.path, name: e.name, isDir: e.isDir, depth, isRoot: false, parent: dir, entry: e }));
        if (e.isDir && (this.expanded.has(e.path) || (f && hasMatch(e.path) && this.children.has(e.path)))) {
          walk(e.path, depth + 1);
        }
      }
    };
    for (const root of this.roots) {
      out.push(mk({ path: root, name: basename(root) || root, isDir: true, depth: 0, isRoot: true, parent: null }));
      if (this.expanded.has(root)) walk(root, 1);
    }
    return out;
  }

  // ── loading ──
  async load(dir: string): Promise<void> {
    // A listing already in flight may predate a change we just made (rename, move, new file):
    // wait for it and list once more, so callers always see the folder as it is now.
    const inFlight = this.loading.get(dir);
    if (inFlight) {
      let again = this.reloads.get(dir);
      if (!again) {
        again = inFlight.then(() => {
          this.reloads.delete(dir);
          return this.load(dir);
        });
        this.reloads.set(dir, again);
      }
      return again;
    }
    const run = (async () => {
      try {
        const list = await listDir(dir, appSettings.value.showHidden);
        this.children.set(dir, list);
        this.errors.delete(dir);
      } catch (e) {
        this.errors.set(dir, String(e));
        if (!this.children.has(dir)) this.children.set(dir, []);
      } finally {
        this.loading.delete(dir);
      }
    })();
    this.loading.set(dir, run);
    return run;
  }
  async expand(dir: string) {
    this.expanded.add(dir);
    if (!this.children.has(dir)) await this.load(dir);
    this.scheduleWatch();
  }
  collapse(dir: string) {
    this.expanded.delete(dir);
    this.scheduleWatch();
  }
  async toggle(dir: string) {
    if (this.expanded.has(dir)) this.collapse(dir);
    else await this.expand(dir);
  }
  collapseAll() {
    this.expanded.clear();
    this.scheduleWatch();
  }
  /** Reload every loaded folder (refresh button / settings change). */
  async refreshAll() {
    const dirs = [...this.children.keys()];
    // drop listings of collapsed folders to free memory; they reload on expand
    for (const d of dirs) if (!this.expanded.has(d)) this.children.delete(d);
    await Promise.all([...this.expanded].map((d) => this.load(d)));
    await this.loadIndexRoots();
  }
  /** fs-changed event from the backend */
  async onFsChanged(paths: string[]) {
    for (const p of paths) {
      for (const d of this.children.keys()) {
        if (normKey(d) === normKey(p)) {
          await this.load(d);
          break;
        }
      }
    }
  }

  scheduleWatch() {
    if (this.watchTimer) clearTimeout(this.watchTimer);
    this.watchTimer = setTimeout(() => {
      const set = [...new Set([...this.roots.filter((r) => this.expanded.has(r)), ...this.expanded])];
      const key = set.join("\n");
      if (key === this.lastWatch) return;
      this.lastWatch = key;
      watchPaths(set).catch((e) => console.warn("watch_paths failed", e));
    }, 300);
  }

  async loadIndexRoots() {
    try {
      this.indexRoots = await listIndexRoots();
    } catch (e) {
      console.warn("list_index_roots failed", e);
    }
  }
  indexRootFor(path: string): IndexRoot | undefined {
    const k = normKey(path);
    return this.indexRoots.find((r) => normKey(r.path) === k);
  }
  isUnderIndexRoot(path: string): boolean {
    return this.indexRoots.some((r) => r.enabled !== false && isWithin(path, r.path));
  }
  isIndexedRoot(row: Row): boolean {
    return !!row.entry?.indexedRoot || !!this.indexRootFor(row.path);
  }
  isIndexedFile(row: Row): boolean {
    if (row.isDir) return false;
    return row.entry ? row.entry.indexed : this.isUnderIndexRoot(row.path);
  }

  // ── selection ──
  select(path: string, opts: { toggle?: boolean; range?: boolean } = {}) {
    if (opts.range && this.anchor) {
      const rows = this.rows;
      const a = rows.findIndex((r) => r.path === this.anchor);
      const b = rows.findIndex((r) => r.path === path);
      if (a >= 0 && b >= 0) {
        if (!opts.toggle) this.selected.clear();
        const [s, e] = a < b ? [a, b] : [b, a];
        for (let i = s; i <= e; i++) if (!rows[i].phantom) this.selected.add(rows[i].path);
        this.focused = path;
        return;
      }
    }
    if (opts.toggle) {
      if (this.selected.has(path)) this.selected.delete(path);
      else this.selected.add(path);
    } else {
      this.selected.clear();
      this.selected.add(path);
    }
    this.anchor = path;
    this.focused = path;
  }
  /** Selected paths with nested selections removed (folder + its child → folder only). */
  selectedDistinct(): string[] {
    const sel = [...this.selected];
    return sel.filter((p) => !sel.some((q) => q !== p && isWithin(p, q)));
  }

  // ── editing ──
  siblingsOf(dir: string): DirEntry[] {
    return this.children.get(dir) ?? [];
  }
  validateName(name: string, dir: string, except?: string): { error: string | null; warning: string | null } {
    if (!name.trim()) return { error: t("explorer.name.empty"), warning: null };
    if (/[\\/:*?"<>|]/.test(name)) return { error: t("explorer.name.badChars"), warning: null };
    if (name === "." || name === "..") return { error: t("explorer.name.notAllowed"), warning: null };
    if (name.length > 255) return { error: t("explorer.name.tooLong"), warning: null };
    const lower = name.toLowerCase();
    const clash = this.siblingsOf(dir).some(
      (e) => e.name.toLowerCase() === lower && (!except || normKey(e.path) !== normKey(except)),
    );
    if (clash) return { error: t("explorer.name.exists", { name }), warning: null };
    if (name !== name.trim()) return { error: null, warning: t("explorer.name.spaces") };
    if (except && !except.endsWith(".") && extOf(except) && extOf(name) !== extOf(except)) {
      return { error: null, warning: t("explorer.name.extChange") };
    }
    return { error: null, warning: null };
  }

  /** Target folder for new items / paste: focused folder, or the parent of the focused file. */
  targetDir(): string | null {
    const f = this.focused;
    if (!f) return this.roots[0] ?? null;
    const row = this.rows.find((r) => r.path === f);
    if (row?.isDir) return row.path;
    return row?.parent ?? dirname(f);
  }
}

export const tree = new Tree();
