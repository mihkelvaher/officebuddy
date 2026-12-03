// Shared indexing state: IndexStatus (live) + indexed roots. OWNER: workstream E2.
import { indexStatus, listIndexRoots, onIndexStatus, type IndexRoot, type IndexStatus } from "$lib/api";

class IndexingStore {
  status = $state<IndexStatus | null>(null);
  roots = $state<IndexRoot[]>([]);
  /** null until listIndexRoots answered; false when the backend is unavailable */
  rootsLoaded = $state<boolean | null>(null);
  private started = false;
  private rootsTimer: ReturnType<typeof setTimeout> | null = null;

  get busy(): boolean {
    const s = this.status?.state;
    return s === "scanning" || s === "indexing";
  }

  get percent(): number {
    const s = this.status;
    if (!s || !s.total) return 0;
    return Math.min(100, Math.round((s.done / s.total) * 100));
  }

  /** Start listening (idempotent). */
  ensure() {
    if (this.started) return;
    this.started = true;
    indexStatus()
      .then((s) => (this.status = s))
      .catch(() => {});
    onIndexStatus((s) => {
      const wasBusy = this.busy;
      this.status = s;
      // refresh root counts now and then while indexing, and once when it finishes
      if (wasBusy && !this.busy) this.refreshRoots();
      else if (this.busy && !this.rootsTimer) {
        this.rootsTimer = setTimeout(() => {
          this.rootsTimer = null;
          this.refreshRoots();
        }, 5000);
      }
    }).catch(() => {});
    this.refreshRoots();
  }

  async refreshRoots(): Promise<IndexRoot[]> {
    try {
      this.roots = await listIndexRoots();
      this.rootsLoaded = true;
    } catch {
      this.rootsLoaded = false;
    }
    return this.roots;
  }
}

export const indexing = new IndexingStore();
