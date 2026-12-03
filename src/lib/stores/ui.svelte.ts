// Workbench UI state: context menu, modal dialogs, toasts, layout (OWNER: E1).
import type { IconName } from "$lib/workbench/Icon.svelte";
import { t } from "$lib/i18n";

export interface MenuItem {
  label: string;
  icon?: IconName;
  shortcut?: string;
  disabled?: boolean;
  danger?: boolean;
  run?: () => unknown;
}
export type MenuEntry = MenuItem | "separator";

export interface DialogButton {
  id: string;
  label: string;
  kind?: "primary" | "danger" | "default";
}
export interface DialogState {
  title: string;
  message?: string;
  buttons: DialogButton[];
  /** id returned on Esc / backdrop */
  cancelId: string;
  resolve: (id: string) => void;
}

export interface Toast {
  id: number;
  text: string;
  kind: "info" | "error" | "ok";
}

class Ui {
  menu = $state<{ x: number; y: number; items: MenuEntry[] } | null>(null);
  dialog = $state<DialogState | null>(null);
  toasts = $state<Toast[]>([]);
  /** path whose File history view is open */
  historyPath = $state<string | null>(null);
  settingsOpen = $state(false);
  settingsSection = $state<string | undefined>(undefined);
  leftView = $state<"explorer" | "search">("explorer");
  /** Explorer → "Search in this folder": the search panel picks this up and clears it. */
  searchScope = $state<string | null>(null);
  leftCollapsed = $state(false);
  rightCollapsed = $state(false);
  /** "Ln 4, Col 7" style info of the active editor */
  cursorInfo = $state("");
  private toastId = 0;

  openMenu(e: MouseEvent | { x: number; y: number }, items: MenuEntry[]) {
    const x = "clientX" in e ? e.clientX : e.x;
    const y = "clientY" in e ? e.clientY : e.y;
    this.menu = { x, y, items };
  }
  closeMenu() {
    this.menu = null;
  }

  /** Modal choice dialog; resolves with the id of the chosen button (cancelId on Esc). */
  choose(title: string, message: string | undefined, buttons: DialogButton[], cancelId = "cancel"): Promise<string> {
    return new Promise((resolve) => {
      this.dialog?.resolve(this.dialog.cancelId);
      this.dialog = { title, message, buttons, cancelId, resolve };
    });
  }
  async confirm(title: string, message?: string, okLabel?: string, danger = false): Promise<boolean> {
    const r = await this.choose(title, message, [
      { id: "cancel", label: t("common.cancel") },
      { id: "ok", label: okLabel ?? t("common.ok"), kind: danger ? "danger" : "primary" },
    ]);
    return r === "ok";
  }
  closeDialog(id: string) {
    const d = this.dialog;
    this.dialog = null;
    d?.resolve(id);
  }

  toast(text: string, kind: Toast["kind"] = "info", ms = 4000) {
    const id = ++this.toastId;
    this.toasts = [...this.toasts, { id, text, kind }];
    setTimeout(() => (this.toasts = this.toasts.filter((t) => t.id !== id)), ms);
  }
  error(prefix: string, e: unknown) {
    console.error(prefix, e);
    this.toast(`${prefix}: ${errText(e)}`, "error", 7000);
  }
  openSettings(section?: string) {
    this.settingsSection = section;
    this.settingsOpen = true;
  }
}

export function errText(e: unknown): string {
  if (typeof e === "string") return e;
  if (e && typeof e === "object" && "message" in e) return String((e as { message: unknown }).message);
  return String(e);
}

export const ui = new Ui();
