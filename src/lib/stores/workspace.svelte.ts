// Shared workspace store — OWNER: workstream E1 (workbench). E2 (chat) consumes this interface.
// Keep the exported names/signatures stable; E1 fills in the implementation.
import type { ContextItem, EditProposal, OpenDoc } from "$lib/api";

export interface EditorTab {
  path: string;
  name: string;
  kind: OpenDoc["kind"];
  dirty: boolean;
  /** preview tabs are replaced by the next single-click open (VS Code behaviour) */
  preview: boolean;
}

class Workspace {
  tabs = $state<EditorTab[]>([]);
  activePath = $state<string | null>(null);
  /** Current editor selection as chat context (debounced ~300ms). null when nothing selected. */
  selection = $state<ContextItem | null>(null);

  /** Open (or focus) a file in the editor. locator: {page}|{sheet}|{slide}|{line} to reveal. */
  async openFile(path: string, locator?: Record<string, unknown> | null, preview = false): Promise<void> {
    throw new Error("not implemented");
  }
  /** Text representations of all open tabs, as the assistant sees them (see OpenDoc in api.ts). */
  async getOpenDocs(): Promise<OpenDoc[]> {
    return [];
  }
  /** Apply accepted hunks of a proposal to the open editor buffer (marks tab dirty; user saves). Returns ids that failed to apply. */
  async applyHunks(proposal: EditProposal, hunkIds: string[]): Promise<string[]> {
    return hunkIds;
  }
  /** Focus the tab and highlight where a proposal would change it. */
  revealProposal(proposal: EditProposal): void {}
}

export const workspace = new Workspace();
