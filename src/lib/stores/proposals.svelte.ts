// Pending AI edit proposals — OWNER: workstream E2 (chat). E1 editors may read `pending` to decorate diffs.
import { deleteConversation, resolveProposal, type EditHunk, type EditProposal } from "$lib/api";
import { workspace } from "$lib/stores/workspace.svelte";
import { toasts } from "$lib/chat/toastStore.svelte";
import { t } from "$lib/i18n";

type Decision = "accepted" | "rejected";

function hasPending(p: EditProposal): boolean {
  return p.hunks.some((h) => h.status === "pending");
}

class Proposals {
  /** All proposals with at least one pending hunk. */
  pending = $state<EditProposal[]>([]);
  /** Every proposal seen in this session (incl. resolved ones), by id — chat cards read final statuses here. */
  byId = $state<Record<string, EditProposal>>({});
  /** proposal ids currently being applied */
  busy = $state<Record<string, boolean>>({});
  private deletingConversations = new Set<string>();
  private queue: Promise<void> = Promise.resolve();

  forPath(path: string): EditProposal[] {
    return this.pending.filter((p) => p.path === path);
  }

  get(id: string): EditProposal | undefined {
    return this.byId[id];
  }

  /** Number of pending hunks (optionally for one path). */
  pendingCount(path?: string): number {
    let n = 0;
    for (const p of this.pending) {
      if (path && p.path !== path) continue;
      n += p.hunks.filter((h) => h.status === "pending").length;
    }
    return n;
  }

  /** A proposal arrived live from the assistant: show it and queue it for review. */
  add(p: EditProposal) {
    this.byId[p.id] = p;
    const idx = this.pending.findIndex((x) => x.id === p.id);
    if (hasPending(p)) {
      if (idx >= 0) this.pending[idx] = p;
      else this.pending.push(p);
    } else if (idx >= 0) {
      this.pending.splice(idx, 1);
    }
  }

  /** A proposal loaded from history: remember it for display, do not put it in the review queue. */
  remember(p: EditProposal) {
    if (!this.byId[p.id]) this.byId[p.id] = p;
  }

  /** Suspend edits as soon as deletion starts, including one waiting for its editor to load. */
  async deleteConversation(id: string) {
    this.deletingConversations.add(id);
    try {
      await deleteConversation(id);
      this.pending = this.pending.filter((p) => p.conversationId !== id);
      for (const p of Object.values(this.byId)) {
        if (p.conversationId === id) delete this.byId[p.id];
      }
    } finally {
      this.deletingConversations.delete(id);
    }
  }

  /** Accept/reject hunks (applies accepted via workspace.applyHunks, records via resolveProposal). */
  decide(proposalId: string, decisions: Record<string, Decision>): Promise<void> {
    // serialize: hunks of the same file must be applied one after another
    const run = this.queue.then(() => this.doDecide(proposalId, decisions));
    this.queue = run.catch(() => {});
    return run;
  }

  private async doDecide(proposalId: string, decisions: Record<string, Decision>): Promise<void> {
    const p = this.byId[proposalId] ?? this.pending.find((x) => x.id === proposalId);
    if (!p || this.deletingConversations.has(p.conversationId)) return;
    const canApply = () => !!this.byId[proposalId] && !this.deletingConversations.has(p.conversationId);
    const final: Record<string, Decision> = {};
    for (const h of p.hunks) {
      const d = decisions[h.id];
      if (d && h.status === "pending") final[h.id] = d;
    }
    const acceptedIds = Object.keys(final).filter((id) => final[id] === "accepted");
    if (!Object.keys(final).length) return;
    this.busy[proposalId] = true;
    try {
      if (acceptedIds.length) {
        let failed: string[] = [];
        try {
          failed = await workspace.applyHunks($state.snapshot(p) as EditProposal, acceptedIds, canApply);
        } catch {
          failed = acceptedIds;
        }
        if (failed.length && !canApply()) return;
        if (failed.length) {
          for (const id of failed) final[id] = "rejected";
          toasts.show(failed.length === 1 ? t("proposals.applyFailedOne") : t("proposals.applyFailedMany", { n: failed.length }), "error", 7000);
        }
      }
      try {
        await resolveProposal(proposalId, final);
      } catch {
        // recording the decision is best-effort; the editor buffer is what matters
      }
      if (!this.byId[proposalId]) return;
      const updated: EditProposal = {
        ...p,
        hunks: p.hunks.map((h): EditHunk => (final[h.id] ? { ...h, status: final[h.id] } : h)),
      };
      this.byId[proposalId] = updated;
      const idx = this.pending.findIndex((x) => x.id === proposalId);
      if (hasPending(updated)) {
        if (idx >= 0) this.pending[idx] = updated;
        else this.pending.push(updated);
      } else if (idx >= 0) {
        this.pending.splice(idx, 1);
      }
    } finally {
      delete this.busy[proposalId];
    }
  }

  private async decideAllFor(list: EditProposal[], d: Decision): Promise<void> {
    for (const p of list) {
      const decisions: Record<string, Decision> = {};
      for (const h of p.hunks) if (h.status === "pending") decisions[h.id] = d;
      await this.decide(p.id, decisions);
    }
  }

  /** Keep every pending change (optionally only for one file). */
  async acceptAll(path?: string): Promise<void> {
    await this.decideAllFor(this.pending.filter((p) => !path || p.path === path), "accepted");
  }

  /** Undo every pending change (optionally only for one file). */
  async rejectAll(path?: string): Promise<void> {
    await this.decideAllFor(this.pending.filter((p) => !path || p.path === path), "rejected");
  }

  /** Keep/undo all pending hunks of one proposal. */
  async decideProposal(proposalId: string, d: Decision): Promise<void> {
    const p = this.byId[proposalId];
    if (p) await this.decideAllFor([p], d);
  }
}

export const proposals = new Proposals();
// dev-only handle for automated checks (browser preview)
if (import.meta.env.DEV && typeof window !== "undefined") (window as unknown as { __obProposals: Proposals }).__obProposals = proposals;
