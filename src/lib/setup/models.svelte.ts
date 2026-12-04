// Models, AI engine (runtime) and downloads — shared by Onboarding and Settings › Models. OWNER: workstream E2.
import {
  addMmprojFromDisk,
  cancelDownload,
  deleteModel,
  downloadMmproj,
  downloadModel,
  hardwareInfo,
  installRuntime,
  listLocalModels,
  modelCatalog,
  onDownloadProgress,
  onRuntimeStatus,
  runtimeStatus,
  setActiveMmproj,
  setActiveModel,
  setRuntimeBackend,
  type CatalogModel,
  type DownloadProgress,
  type Hardware,
  type LocalModel,
  type ModelRole,
  type RuntimeBackend,
  type RuntimeStatus,
} from "$lib/api";
import { settingsStore } from "$lib/settings/settings.svelte";
import { friendlyError } from "$lib/settings/ui";
import { t } from "$lib/i18n";

export interface DownloadEntry extends DownloadProgress {
  /** catalog id, "runtime" for the AI engine, or "mmproj:<catalogId>" for an image projector */
  key: string | null;
  role: ModelRole | null;
  /** bytes per second (smoothed) */
  speed: number;
  /** seconds left, null when unknown */
  eta: number | null;
  lastAt: number;
  lastReceived: number;
}

export const RUNTIME_KEY = "runtime";
/** Download key of a catalog model's image projector (same as the backend's download id). */
export const mmprojKey = (catalogId: string) => `mmproj:${catalogId}`;
/** Image search is on by default on computers with at least this much memory. */
export const IMAGE_SEARCH_MIN_RAM_GB = 12;

class ModelsStore {
  hardware = $state<Hardware | null>(null);
  hardwareError = $state<string | null>(null);
  hardwareLoading = $state(false);
  runtime = $state<RuntimeStatus | null>(null);
  runtimeError = $state<string | null>(null);
  catalog = $state<CatalogModel[]>([]);
  catalogError = $state<string | null>(null);
  local = $state<LocalModel[]>([]);
  /** download id → entry */
  downloads = $state<Record<string, DownloadEntry>>({});
  /** catalog id (or RUNTIME_KEY) → download id */
  byKey = $state<Record<string, string>>({});
  private listening = false;

  ensureListening() {
    if (this.listening) return;
    this.listening = true;
    onDownloadProgress((p) => this.onProgress(p)).catch(() => {});
    onRuntimeStatus((s) => (this.runtime = s)).catch(() => {});
  }

  async loadHardware(force = false): Promise<void> {
    if ((this.hardware && !force) || this.hardwareLoading) return;
    this.hardwareLoading = true;
    try {
      this.hardware = await hardwareInfo();
      this.hardwareError = null;
    } catch (e) {
      this.hardwareError = friendlyError(e);
    } finally {
      this.hardwareLoading = false;
    }
  }

  async refreshRuntime(): Promise<void> {
    try {
      this.runtime = await runtimeStatus();
      this.runtimeError = null;
    } catch (e) {
      this.runtimeError = friendlyError(e);
    }
  }

  async refreshCatalog(): Promise<void> {
    try {
      this.catalog = await modelCatalog();
      this.catalogError = null;
    } catch (e) {
      this.catalogError = friendlyError(e);
    }
  }

  async refreshLocal(): Promise<void> {
    try {
      this.local = await listLocalModels();
    } catch {
      /* keep old list */
    }
  }

  async refreshAll(): Promise<void> {
    this.ensureListening();
    // Runtime status names the build for the detected graphics card, so ask after detection.
    await Promise.all([this.loadHardware().then(() => this.refreshRuntime()), this.refreshCatalog(), this.refreshLocal()]);
  }

  /** Best catalog pick for a role: recommended first, then best fit, never "too-big" if avoidable. */
  recommended(role: ModelRole): CatalogModel | null {
    const list = this.catalog.filter((m) => m.role === role);
    const rank: Record<string, number> = { great: 0, ok: 1, slow: 2, "too-big": 3 };
    const sorted = [...list].sort((a, b) => (b.recommended ? 1 : 0) - (a.recommended ? 1 : 0) || rank[a.fit] - rank[b.fit] || a.sizeBytes - b.sizeBytes);
    return sorted[0] ?? null;
  }

  /** Path of the active model for a role, as stored in settings. */
  activePath(role: ModelRole): string | null {
    return role === "chat" ? settingsStore.value.chatModel : settingsStore.value.embedModel;
  }

  isActive(m: LocalModel, role: ModelRole): boolean {
    const a = this.activePath(role);
    if (!a) return false;
    return a === m.path || a === m.fileName || a.endsWith("/" + m.fileName) || a.endsWith("\\" + m.fileName);
  }

  localFor(catalogId: string): LocalModel | undefined {
    return this.local.find((l) => l.catalogId === catalogId);
  }

  /** Is any model of this role ready to use (installed and active)? */
  roleReady(role: ModelRole): boolean {
    return !!this.activePath(role) || this.local.some((l) => l.role === role && this.isActive(l, role));
  }

  // ── image search (image projector of the embedding model) ──

  /** Effective "Search images too" setting: the user's choice, else on with 12 GB memory or more. */
  get imageSearchOn(): boolean {
    const v = settingsStore.value.imageSearch;
    if (v !== null && v !== undefined) return v;
    if (this.hardware) return this.hardware.ramGb >= IMAGE_SEARCH_MIN_RAM_GB;
    return this.runtime?.imageSearch ?? false;
  }

  /** Catalog model that offers the image projector (prefers the active search model). */
  get mmprojModel(): CatalogModel | null {
    const withProj = this.catalog.filter((m) => m.role === "embed" && m.mmproj);
    const active = this.activePath("embed");
    const own = active ? withProj.find((m) => this.localFor(m.id)?.path === active || active === m.file || active.endsWith("/" + m.file) || active.endsWith("\\" + m.file)) : undefined;
    return own ?? withProj[0] ?? null;
  }

  /** Is an image projector configured and on disk? */
  get mmprojInstalled(): boolean {
    return !!this.runtime?.mmproj || (!!this.mmprojModel?.mmproj?.installed && !!settingsStore.value.embedMmproj);
  }

  /** The projector file as a local model entry (for removing it), if listed. */
  get mmprojLocal(): LocalModel | null {
    const names = [this.mmprojModel?.mmproj?.file, this.runtime?.mmproj].filter(Boolean) as string[];
    const active = settingsStore.value.embedMmproj;
    const isActive = (l: LocalModel) =>
      !!active && (l.path === active || active === l.fileName || active.endsWith("/" + l.fileName) || active.endsWith("\\" + l.fileName));
    return this.local.find((l) => this.isMmprojFile(l) && (names.includes(l.fileName) || isActive(l))) ?? null;
  }

  /** Is this local file an image projector (not a model of its own)? */
  isMmprojFile(m: LocalModel): boolean {
    if (/mmproj/i.test(m.fileName)) return true;
    return this.catalog.some((c) => c.mmproj?.file === m.fileName);
  }

  async startMmprojDownload(model: CatalogModel): Promise<void> {
    if (!model.mmproj) return;
    this.ensureListening();
    const id = await downloadMmproj(model.id);
    this.register(id, mmprojKey(model.id), null, model.mmproj.file, model.mmproj.sizeBytes);
  }

  /** Save the "Search images too" choice; with download=true also fetch the projector if it is missing. */
  async setImageSearch(on: boolean, download = false): Promise<void> {
    await settingsStore.update({ imageSearch: on });
    const m = this.mmprojModel;
    if (on && download && m && !this.mmprojInstalled && !this.isDownloading(mmprojKey(m.id))) await this.startMmprojDownload(m);
  }

  /** Use an image projector file picked from disk. */
  async addMmprojFromDisk(path: string, copy: boolean): Promise<void> {
    const lm = await addMmprojFromDisk(path, copy);
    await setActiveMmproj(lm.path);
    await this.afterMmprojChange();
  }

  /** Stop using and delete the image projector file. */
  async removeMmproj(): Promise<void> {
    const path = this.mmprojLocal?.path ?? settingsStore.value.embedMmproj;
    await setActiveMmproj(null);
    if (path) await deleteModel(path);
    await this.afterMmprojChange();
  }

  private async afterMmprojChange(): Promise<void> {
    await Promise.all([settingsStore.load(true), this.refreshCatalog(), this.refreshLocal(), this.refreshRuntime()]);
  }

  download(key: string): DownloadEntry | null {
    const id = this.byKey[key];
    return id ? (this.downloads[id] ?? null) : null;
  }

  isDownloading(key: string): boolean {
    const d = this.download(key);
    return !!d && (d.state === "running" || d.state === "verifying");
  }

  async startDownload(model: CatalogModel): Promise<void> {
    this.ensureListening();
    const id = await downloadModel(model.id);
    this.register(id, model.id, model.role, model.name, model.sizeBytes);
    // One step for the user: a model is useless without the engine, so fetch that too.
    if (this.runtime && !this.runtime.installed && !this.isDownloading(RUNTIME_KEY)) {
      await this.startRuntimeInstall(t("runtime.name")).catch((e) => console.warn("engine install", e));
    }
  }

  async startRuntimeInstall(label: string): Promise<void> {
    this.ensureListening();
    const id = await installRuntime();
    this.register(id, RUNTIME_KEY, null, label, 0);
  }

  /** Save the AI engine choice (auto / cpu / vulkan / cuda); also retries the graphics card after a fallback. */
  async setBackend(backend: RuntimeBackend): Promise<void> {
    this.runtime = await setRuntimeBackend(backend);
    await this.loadHardware(true);
  }

  async cancel(key: string): Promise<void> {
    const id = this.byKey[key];
    if (!id) return;
    try {
      await cancelDownload(id);
    } finally {
      const d = this.downloads[id];
      if (d && d.state === "running") this.downloads[id] = { ...d, state: "cancelled" };
    }
  }

  /** Activate a model for a role and refresh settings. */
  async activate(role: ModelRole, path: string | null): Promise<void> {
    await setActiveModel(role, path);
    await settingsStore.load(true);
    await this.refreshLocal();
  }

  private register(id: string, key: string, role: ModelRole | null, label: string, total: number) {
    const existing = this.downloads[id];
    this.byKey[key] = id;
    this.downloads[id] = {
      id,
      label: existing?.label ?? label,
      received: existing?.received ?? 0,
      total: existing?.total || total,
      state: existing?.state ?? "running",
      error: existing?.error ?? null,
      key,
      role,
      speed: existing?.speed ?? 0,
      eta: existing?.eta ?? null,
      lastAt: existing?.lastAt ?? performance.now(),
      lastReceived: existing?.lastReceived ?? 0,
    };
    if (existing?.state === "done") this.onDone(this.downloads[id]);
  }

  private onProgress(p: DownloadProgress) {
    const now = performance.now();
    const prev = this.downloads[p.id];
    let speed = prev?.speed ?? 0;
    if (prev) {
      const dt = (now - prev.lastAt) / 1000;
      if (dt >= 0.5) {
        const inst = Math.max(0, (p.received - prev.lastReceived) / dt);
        speed = speed ? speed * 0.7 + inst * 0.3 : inst;
      }
    }
    const total = p.total || prev?.total || 0;
    const eta = speed > 0 && total > 0 ? Math.max(0, (total - p.received) / speed) : null;
    const moved = !prev || (now - prev.lastAt) / 1000 >= 0.5;
    const entry: DownloadEntry = {
      ...p,
      total,
      // "runtime" may also be started by the backend (fallback ladder: CUDA failed → Vulkan)
      key: prev?.key ?? (p.id === RUNTIME_KEY ? RUNTIME_KEY : null),
      role: prev?.role ?? null,
      speed,
      eta,
      lastAt: moved ? now : prev!.lastAt,
      lastReceived: moved ? p.received : prev!.lastReceived,
    };
    this.downloads[p.id] = entry;
    if (entry.key && !this.byKey[entry.key]) this.byKey[entry.key] = p.id;
    if (p.state === "done" && prev?.state !== "done" && entry.key) this.onDone(entry);
  }

  private async onDone(d: DownloadEntry) {
    if (d.key === RUNTIME_KEY) {
      // A different build changes the acceleration (and so the model fit labels).
      await Promise.all([this.refreshRuntime(), this.loadHardware(true).then(() => this.refreshCatalog())]);
      return;
    }
    if (d.key?.startsWith("mmproj:")) {
      // backend sets settings.embedMmproj (if none was set) and restarts the search helper
      await this.afterMmprojChange();
      return;
    }
    await Promise.all([this.refreshLocal(), this.refreshCatalog()]);
    // Use the freshly downloaded model if nothing is active for that role yet.
    if (d.role && d.key && !this.activePath(d.role)) {
      const lm = this.localFor(d.key);
      if (lm) {
        try {
          await this.activate(d.role, lm.path);
        } catch {
          /* backend may already have activated it */
        }
      }
    }
  }
}

export const models = new ModelsStore();
