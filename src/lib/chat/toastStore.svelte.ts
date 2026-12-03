// Minimal toast notifications (rendered by Toasts.svelte inside ChatPanel). OWNER: workstream E2.
export interface Toast {
  id: number;
  text: string;
  kind: "info" | "error" | "ok";
}

class Toasts {
  items = $state<Toast[]>([]);
  private next = 1;

  show(text: string, kind: Toast["kind"] = "info", ms = 5000) {
    const id = this.next++;
    this.items.push({ id, text, kind });
    setTimeout(() => this.dismiss(id), ms);
  }

  dismiss(id: number) {
    this.items = this.items.filter((t) => t.id !== id);
  }
}

export const toasts = new Toasts();
