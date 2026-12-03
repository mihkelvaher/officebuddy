// Pending AI edit proposals — OWNER: workstream E2 (chat). E1 editors may read `pending` to decorate diffs.
import type { EditProposal } from "$lib/api";

class Proposals {
  /** All proposals with at least one pending hunk. */
  pending = $state<EditProposal[]>([]);
  forPath(path: string): EditProposal[] {
    return this.pending.filter((p) => p.path === path);
  }
  /** Accept/reject hunks (applies accepted via workspace.applyHunks, records via resolveProposal). */
  async decide(proposalId: string, decisions: Record<string, "accepted" | "rejected">): Promise<void> {}
  async acceptAll(path?: string): Promise<void> {}
  async rejectAll(path?: string): Promise<void> {}
}

export const proposals = new Proposals();
