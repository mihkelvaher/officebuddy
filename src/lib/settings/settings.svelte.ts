// Shared settings store (load once, patch + save). OWNER: workstream E2.
// E1 may use `settingsStore.value` too (theme, workspaceFolders) and listen to SETTINGS_CHANGED_EVENT.
import { getSettings, saveSettings, type Settings } from "$lib/api";
import { i18n } from "$lib/i18n";
import { SETTINGS_CHANGED_EVENT, friendlyError } from "./ui";

export const DEFAULT_SETTINGS: Settings = {
  onboarded: false,
  uiLanguage: "en",
  languages: ["en", "et"],
  embedModel: null,
  embedMmproj: null,
  imageSearch: null,
  chatModel: null,
  chatContext: 8192,
  chatTemperature: 0.6,
  modelIdleUnloadSecs: 600,
  maxThreads: 0,
  pauseOnBattery: true,
  versioning: true,
  maxVersionsPerFile: 20,
  workspaceFolders: [],
  treeSort: "default",
  showHidden: false,
  theme: "system",
  spellCheck: true,
};

class SettingsStore {
  value = $state<Settings>({ ...DEFAULT_SETTINGS, uiLanguage: i18n.lang });
  /** true once loaded from the backend successfully */
  loaded = $state(false);
  error = $state<string | null>(null);
  saving = $state(false);
  private loading: Promise<Settings> | null = null;

  /** Load from backend (once; pass force to reload). Never throws. */
  load(force = false): Promise<Settings> {
    if (this.loading && !force) return this.loading;
    this.loading = (async () => {
      try {
        const s = await getSettings();
        this.value = { ...DEFAULT_SETTINGS, ...s };
        this.loaded = true;
        this.error = null;
        i18n.set(this.value.uiLanguage);
      } catch (e) {
        this.error = friendlyError(e);
      }
      return this.value;
    })();
    return this.loading;
  }

  /** Patch and save. Returns true when saved to disk. */
  async update(patch: Partial<Settings>): Promise<boolean> {
    const next: Settings = { ...this.value, ...patch };
    this.value = next;
    if (patch.uiLanguage) i18n.set(patch.uiLanguage);
    this.saving = true;
    try {
      await saveSettings($state.snapshot(next) as Settings);
      this.error = null;
      window.dispatchEvent(new CustomEvent(SETTINGS_CHANGED_EVENT, { detail: $state.snapshot(next) }));
      return true;
    } catch (e) {
      this.error = friendlyError(e);
      return false;
    } finally {
      this.saving = false;
    }
  }
}

export const settingsStore = new SettingsStore();
