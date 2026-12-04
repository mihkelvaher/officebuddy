// Shared workspace store — OWNER: workstream E1 (workbench). E2 (chat) consumes this interface.
// Keep the exported names/signatures stable.
import { createFile, setOpenFiles, type CellChange, type ContextItem, type EditProposal, type OpenDoc } from "$lib/api";
import { kindOf, isEditable } from "$lib/editors/kinds";
import { basename, isWithin, rebase } from "$lib/workbench/paths";
import { ui } from "./ui.svelte";
import { t } from "$lib/i18n";

export interface EditorTab {
  /** stable id (editor components are keyed by it, so renames keep the buffer) */
  id: number;
  path: string;
  name: string;
  kind: OpenDoc["kind"];
  dirty: boolean;
  /** preview tabs are replaced by the next single-click open (VS Code behaviour) */
  preview: boolean;
}

export type Locator = Record<string, unknown>;

/** Max characters of one open document sent to the assistant per message. */
export const OPEN_DOC_MAX_CHARS = 60_000;

/** What an editor component registers once its content is loaded. */
export interface EditorInstance {
  /** Text representation for the assistant (see OpenDoc.text). */
  getText(): string | Promise<string>;
  /** Replace exact oldText with newText in the buffer. false if not found. */
  applyEdit?(oldText: string, newText: string): boolean;
  /** Add Markdown text at the start or end (Word files get real formatting). */
  insertText?(markdown: string, at: "start" | "end"): boolean;
  applyCell?(change: CellChange): boolean;
  /** Scroll to a locator ({page}|{sheet,cell}|{line}|{slide}) */
  reveal?(loc: Locator): void;
  /** Scroll to and briefly highlight this text */
  highlight?(text: string): void;
  /** Save to disk; resolves false if it failed or was cancelled */
  save?(): Promise<boolean>;
  /** Re-read from disk (after restoring a version). */
  reload?(): Promise<void>;
  focus?(): void;
}

class Workspace {
  tabs = $state<EditorTab[]>([]);
  activePath = $state<string | null>(null);
  /** Current editor selection as chat context (debounced ~300ms). null when nothing selected. */
  selection = $state<ContextItem | null>(null);

  private nextId = 1;
  private instances = new Map<number, EditorInstance>();
  private pendingLocators = new Map<number, Locator>();
  private waiters = new Map<number, ((i: EditorInstance) => void)[]>();
  private selTimer: ReturnType<typeof setTimeout> | null = null;
  private syncTimer: ReturnType<typeof setTimeout> | null = null;
  private lastSynced = "";

  get activeTab(): EditorTab | undefined {
    return this.tabs.find((t) => t.path === this.activePath);
  }
  tabFor(path: string): EditorTab | undefined {
    return this.tabs.find((t) => t.path === path);
  }

  /** Open (or focus) a file in the editor. locator: {page}|{sheet}|{slide}|{line} to reveal. */
  async openFile(path: string, locator?: Record<string, unknown> | null, preview = false): Promise<void> {
    let tab = this.tabFor(path);
    if (tab) {
      if (!preview && tab.preview) tab.preview = false;
    } else {
      tab = {
        id: this.nextId++,
        path,
        name: basename(path),
        kind: kindOf(path),
        dirty: false,
        preview,
      };
      const existingPreview = preview ? this.tabs.findIndex((t) => t.preview && !t.dirty) : -1;
      if (existingPreview >= 0) {
        const old = this.tabs[existingPreview];
        this.dropInstance(old.id);
        this.tabs[existingPreview] = tab;
      } else {
        const ai = this.tabs.findIndex((t) => t.path === this.activePath);
        if (ai >= 0) this.tabs.splice(ai + 1, 0, tab);
        else this.tabs.push(tab);
      }
      this.syncOpenFiles();
    }
    this.setActive(path);
    if (locator && !("chunk" in locator && Object.keys(locator).length === 1)) {
      const inst = this.instances.get(tab.id);
      if (inst?.reveal) inst.reveal(locator);
      else this.pendingLocators.set(tab.id, locator);
    }
  }

  setActive(path: string | null) {
    if (this.activePath !== path) {
      this.activePath = path;
      this.selection = null;
      ui.cursorInfo = "";
    }
  }

  pin(path: string) {
    const t = this.tabFor(path);
    if (t) t.preview = false;
  }

  setDirty(tabId: number, dirty: boolean) {
    const t = this.tabs.find((x) => x.id === tabId);
    if (!t) return;
    if (t.dirty !== dirty) t.dirty = dirty;
    if (dirty && t.preview) t.preview = false;
  }

  /** Editors call this when their content is ready. Returns an unregister function. */
  register(tabId: number, inst: EditorInstance): () => void {
    this.instances.set(tabId, inst);
    const loc = this.pendingLocators.get(tabId);
    if (loc && inst.reveal) {
      this.pendingLocators.delete(tabId);
      queueMicrotask(() => inst.reveal!(loc));
    }
    const ws = this.waiters.get(tabId);
    if (ws) {
      this.waiters.delete(tabId);
      ws.forEach((w) => w(inst));
    }
    return () => {
      if (this.instances.get(tabId) === inst) this.instances.delete(tabId);
    };
  }
  instanceFor(path: string): EditorInstance | undefined {
    const t = this.tabFor(path);
    return t ? this.instances.get(t.id) : undefined;
  }
  private waitInstance(tabId: number, ms = 15000): Promise<EditorInstance | undefined> {
    const i = this.instances.get(tabId);
    if (i) return Promise.resolve(i);
    return new Promise((resolve) => {
      const list = this.waiters.get(tabId) ?? [];
      list.push(resolve);
      this.waiters.set(tabId, list);
      setTimeout(() => resolve(this.instances.get(tabId)), ms);
    });
  }
  private dropInstance(tabId: number) {
    this.instances.delete(tabId);
    this.pendingLocators.delete(tabId);
  }

  /** Editors report the current selection; published debounced (300 ms). */
  reportSelection(item: ContextItem | null) {
    if (this.selTimer) clearTimeout(this.selTimer);
    if (!item) {
      this.selTimer = null;
      if (this.selection) this.selection = null;
      return;
    }
    this.selTimer = setTimeout(() => {
      this.selTimer = null;
      if (item.path === this.activePath) this.selection = item;
    }, 300);
  }

  /** Close a tab; asks Save / Don't save / Cancel when dirty. Returns false if cancelled. */
  async closeTab(path: string, force = false): Promise<boolean> {
    const tab = this.tabFor(path);
    if (!tab) return true;
    if (tab.dirty && !force) {
      this.setActive(path);
      const r = await ui.choose(
        t("wb.unsaved.title", { name: tab.name }),
        t("wb.unsaved.text"),
        [
          { id: "discard", label: t("wb.unsaved.discard") },
          { id: "cancel", label: t("common.cancel") },
          { id: "save", label: t("common.save"), kind: "primary" },
        ],
      );
      if (r === "cancel") return false;
      if (r === "save") {
        const ok = await this.save(path);
        if (!ok || tab.dirty) return false;
      }
    }
    const idx = this.tabs.findIndex((t) => t.id === tab.id);
    if (idx < 0) return true;
    this.tabs.splice(idx, 1);
    this.dropInstance(tab.id);
    if (this.activePath === path) {
      const next = this.tabs[idx] ?? this.tabs[idx - 1];
      this.setActive(next?.path ?? null);
    }
    if (this.selection?.path === path) this.selection = null;
    this.syncOpenFiles();
    return true;
  }

  async closeOthers(path: string) {
    for (const t of [...this.tabs]) if (t.path !== path) if (!(await this.closeTab(t.path))) return;
  }
  async closeAll() {
    for (const t of [...this.tabs]) if (!(await this.closeTab(t.path))) return;
  }
  /** Before the app quits: ask Save / Don't save / Cancel for every tab with unsaved changes. false = stay open. */
  async confirmQuit(): Promise<boolean> {
    // Saving can yield to editor updates in other tabs.
    let dirty;
    while ((dirty = this.tabs.find((tab) => tab.dirty))) {
      if (!(await this.closeTab(dirty.path))) return false;
    }
    return true;
  }

  async save(path = this.activePath): Promise<boolean> {
    if (!path) return false;
    const inst = this.instanceFor(path);
    if (!inst?.save) return false;
    return inst.save();
  }

  /** A file or folder was renamed/moved on disk: open tabs follow it. */
  renamed(from: string, to: string) {
    for (const t of this.tabs) {
      if (isWithin(t.path, from)) {
        const np = rebase(t.path, from, to);
        if (this.activePath === t.path) this.activePath = np;
        t.path = np;
        t.name = basename(np);
      }
    }
    if (ui.historyPath && isWithin(ui.historyPath, from)) ui.historyPath = rebase(ui.historyPath, from, to);
    this.syncOpenFiles();
  }

  /** Files were deleted/trashed: close their tabs without asking. */
  removed(paths: string[]) {
    for (const t of [...this.tabs]) {
      if (paths.some((p) => isWithin(t.path, p))) void this.closeTab(t.path, true);
    }
  }

  syncOpenFiles() {
    if (this.syncTimer) clearTimeout(this.syncTimer);
    this.syncTimer = setTimeout(() => {
      const paths = this.tabs.map((t) => t.path);
      const key = paths.join("\n");
      if (key === this.lastSynced) return;
      this.lastSynced = key;
      setOpenFiles(paths).catch((e) => console.warn("set_open_files failed", e));
    }, 150);
  }

  /** Text representations of all open tabs, as the assistant sees them (see OpenDoc in api.ts). */
  async getOpenDocs(): Promise<OpenDoc[]> {
    const docs: OpenDoc[] = [];
    for (const t of this.tabs) {
      const inst = this.instances.get(t.id);
      let text = "";
      let truncated = !inst;
      try {
        text = inst ? await inst.getText() : "";
      } catch (e) {
        truncated = true;
        console.warn("getText failed", t.path, e);
      }
      if (text.length > OPEN_DOC_MAX_CHARS) {
        truncated = true;
        // Rust strings require valid Unicode even when a surrogate pair straddles the cut.
        const last = text.charCodeAt(OPEN_DOC_MAX_CHARS - 1);
        const end = last >= 0xd800 && last <= 0xdbff ? OPEN_DOC_MAX_CHARS - 1 : OPEN_DOC_MAX_CHARS;
        text = text.slice(0, end) + "\n[…truncated]";
      }
      docs.push({
        path: t.path,
        kind: t.kind,
        text,
        truncated,
        editable: isEditable(t.path),
        active: t.path === this.activePath,
        dirty: t.dirty,
      });
    }
    return docs;
  }

  /** Apply accepted hunks of a proposal to the open editor buffer (marks tab dirty; user saves). Returns ids that failed to apply. */
  async applyHunks(proposal: EditProposal, hunkIds: string[], stillPending: () => boolean = () => true): Promise<string[]> {
    if (!hunkIds.length) return [];
    let tab = this.tabFor(proposal.path);
    if (!tab && proposal.kind === "create") {
      // A new file the assistant wrote: create it now (blank), then add the text like an insert.
      try {
        await createFile(proposal.path);
      } catch (e) {
        console.warn("create file", e);
        return hunkIds;
      }
    }
    if (!tab) {
      await this.openFile(proposal.path, null, false);
      tab = this.tabFor(proposal.path);
    }
    if (!tab) return hunkIds;
    const inst = await this.waitInstance(tab.id);
    if (!inst || !stillPending()) return hunkIds;
    const failed: string[] = [];
    for (const id of hunkIds) {
      const h = proposal.hunks.find((x) => x.id === id);
      if (!h) {
        failed.push(id);
        continue;
      }
      let ok = false;
      try {
        if (h.cell) ok = inst.applyCell?.(h.cell) ?? false;
        else if (h.insert && h.newText != null) ok = inst.insertText?.(h.newText, h.insert) ?? false;
        else if (h.oldText != null && h.newText != null) ok = inst.applyEdit?.(h.oldText, h.newText) ?? false;
      } catch (e) {
        console.warn("apply hunk failed", e);
      }
      if (!ok) failed.push(id);
    }
    return failed;
  }

  /** Focus the tab and highlight where a proposal would change it. */
  revealProposal(proposal: EditProposal): void {
    if (proposal.kind === "create" && !this.tabFor(proposal.path) && proposal.hunks.every((h) => h.status === "pending")) return;
    const hunk = proposal.hunks.find((h) => h.status === "pending") ?? proposal.hunks[0];
    void (async () => {
      await this.openFile(proposal.path, null, false);
      const tab = this.tabFor(proposal.path);
      if (!tab || !hunk) return;
      const inst = await this.waitInstance(tab.id);
      if (!inst) return;
      if (hunk.cell) inst.reveal?.({ sheet: hunk.cell.sheet, cell: hunk.cell.cell });
      else if (hunk.oldText) inst.highlight?.(hunk.oldText);
    })();
  }
}

export const workspace = new Workspace();
// dev-only handle for automated checks (smoke runs, browser preview)
if (import.meta.env.DEV && typeof window !== "undefined") (window as unknown as { __obWorkspace: Workspace }).__obWorkspace = workspace;
