// Small UI helpers shared by chat, search, setup and settings. OWNER: workstream E2.
import { i18n, t } from "$lib/i18n";

export type SettingsSection = "general" | "models" | "folders" | "languages" | "memory" | "glossary";

/** Window event E1 listens to in order to open the SettingsDialog at a section. */
export const OPEN_SETTINGS_EVENT = "officebuddy:open-settings";
/** Window event fired after settings were saved (detail = Settings). */
export const SETTINGS_CHANGED_EVENT = "officebuddy:settings-changed";
/** Window event asking the app shell to show the first-run wizard again. */
export const OPEN_ONBOARDING_EVENT = "officebuddy:open-onboarding";

export function openSettings(section: SettingsSection = "general") {
  window.dispatchEvent(new CustomEvent(OPEN_SETTINGS_EVENT, { detail: { section } }));
}

export function errorText(e: unknown): string {
  if (e === null || e === undefined) return "";
  if (typeof e === "string") return e;
  if (e instanceof Error) return e.message;
  if (typeof e === "object" && "message" in e && typeof (e as { message: unknown }).message === "string")
    return (e as { message: string }).message;
  try {
    return JSON.stringify(e);
  } catch {
    return String(e);
  }
}

/** Turn backend/invoke errors into something an office user can read. */
export function friendlyError(e: unknown): string {
  const raw = errorText(e);
  const low = raw.toLowerCase();
  if (!raw) return t("err.generic");
  if (
    /command .* not found/.test(low) ||
    low.includes("__tauri") ||
    low.includes("ipc") ||
    low.includes("not implemented") ||
    low.includes("cannot read properties of undefined (reading 'invoke')")
  )
    return t("err.notReady");
  if (low.includes("network") || low.includes("dns") || low.includes("connection refused") || low.includes("timed out"))
    return t("err.network");
  if (low.includes("no space") || low.includes("disk full")) return t("err.disk");
  if (low.includes("permission denied") || low.includes("access is denied")) return t("err.permission");
  return raw.length > 300 ? raw.slice(0, 300) + "…" : raw;
}

/** True when an error means the chat model / AI engine is not set up. */
export function isNoModelError(e: unknown): boolean {
  const low = errorText(e).toLowerCase();
  return (
    /no (chat )?model/.test(low) ||
    /model (is )?not (set|configured|found|installed|selected)/.test(low) ||
    low.includes("chat model") ||
    low.includes("llama-server") ||
    /runtime (is )?not installed/.test(low) ||
    low.includes("no runtime")
  );
}

/** Confirmation dialog (native when available). */
export async function askConfirm(message: string, okLabel?: string): Promise<boolean> {
  try {
    const { confirm } = await import("@tauri-apps/plugin-dialog");
    return await confirm(message, { title: "OfficeBuddy", kind: "warning", okLabel: okLabel ?? t("common.ok"), cancelLabel: t("common.cancel") });
  } catch {
    return window.confirm(message);
  }
}

/** Native folder picker; returns [] on cancel or when unavailable. */
export async function pickFolders(multiple = true): Promise<string[]> {
  try {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const res = await open({ directory: true, multiple, title: t("folders.pickTitle") });
    if (!res) return [];
    return Array.isArray(res) ? res : [res];
  } catch {
    return [];
  }
}

/** Native file picker for one file with extension filter. */
export async function pickFile(name: string, extensions: string[]): Promise<string | null> {
  try {
    const { open } = await import("@tauri-apps/plugin-dialog");
    const res = await open({ multiple: false, directory: false, filters: extensions.length ? [{ name, extensions }] : undefined });
    if (!res) return null;
    return Array.isArray(res) ? (res[0] ?? null) : res;
  } catch {
    return null;
  }
}

export async function openExternal(url: string) {
  try {
    const { openUrl } = await import("@tauri-apps/plugin-opener");
    await openUrl(url);
  } catch {
    window.open(url, "_blank", "noopener");
  }
}

/** Localized "how well does this model run here" label (backend fitLabel is English only). */
export function fitText(m: { fit: string; fitLabel: string }): string {
  const key = `model.fit.${m.fit}`;
  const s = t(key);
  return s === key ? m.fitLabel : s;
}

/** One-line description of this computer in the UI language (backend summary is English only). */
export function hardwareText(hw: { summary: string; cpuName: string; ramGb: number; gpu: string | null; acceleration: string }): string {
  if (i18n.lang === "en") return hw.summary;
  const accel = hw.acceleration === "cpu" ? t("onb.computer.noGpu") : t("onb.computer.gpu", { gpu: hw.gpu ?? hw.acceleration });
  return [hw.cpuName, accel, t("onb.computer.memory", { gb: Math.round(hw.ramGb) })].join(" · ");
}
