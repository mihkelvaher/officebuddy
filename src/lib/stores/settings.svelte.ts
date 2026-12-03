// Workbench view of app settings. Delegates to E2's shared `settingsStore` so there is one source of truth;
// this wrapper adds theme application and a "load attempted" flag for the first paint.
import type { Settings } from "$lib/api";
import { settingsStore } from "$lib/settings/settings.svelte";

class AppSettings {
  /** true once a load was attempted (even if the backend was unreachable) */
  loaded = $state(false);

  get value(): Settings {
    return settingsStore.value;
  }
  /** false when the backend could not be reached (e.g. running in a plain browser) */
  get backend(): boolean {
    return settingsStore.loaded;
  }

  async load(): Promise<Settings> {
    const s = await settingsStore.load(true);
    if (!settingsStore.loaded) {
      console.warn("get_settings failed, using defaults", settingsStore.error);
      // without a backend, skip onboarding so the workbench is usable
      settingsStore.value = { ...settingsStore.value, onboarded: true };
    }
    this.loaded = true;
    applyTheme(s.theme);
    return settingsStore.value;
  }

  async update(patch: Partial<Settings>): Promise<void> {
    await settingsStore.update(patch);
    applyTheme(settingsStore.value.theme);
  }
}

export const appSettings = new AppSettings();

let mq: MediaQueryList | null = null;
let currentPref: Settings["theme"] = "system";

export function applyTheme(pref: Settings["theme"]) {
  if (typeof document === "undefined") return;
  currentPref = pref;
  try {
    localStorage.setItem("ob.theme", pref);
  } catch {}
  if (!mq) {
    mq = matchMedia("(prefers-color-scheme: dark)");
    mq.addEventListener("change", () => applyTheme(currentPref));
  }
  const dark = pref === "dark" || (pref === "system" && mq.matches);
  document.documentElement.setAttribute("data-theme", dark ? "dark" : "light");
  document.documentElement.setAttribute("data-theme-pref", pref);
}
