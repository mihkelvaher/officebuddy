// Models, AI engine (runtime) and downloads — shared by Onboarding and Settings › Models. OWNER: workstream E2.
import {
  cancelDownload,
  downloadModel,
  hardwareInfo,
  installRuntime,
  listLocalModels,
  modelCatalog,
  onDownloadProgress,
  onRuntimeStatus,
  runtimeStatus,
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

export interface DownloadEntry extends DownloadProgress {
  /** catalog id, or "runtime" for the AI engine */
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
      key: prev?.key ?? null,
      role: prev?.role ?? null,
      speed,
      eta,
      lastAt: moved ? now : prev!.lastAt,
      lastReceived: moved ? p.received : prev!.lastReceived,
    };
    this.downloads[p.id] = entry;
    if (p.state === "done" && prev?.state !== "done" && entry.key) this.onDone(entry);
  }

  private async onDone(d: DownloadEntry) {
    if (d.key === RUNTIME_KEY) {
      // A different build changes the acceleration (and so the model fit labels).
      await Promise.all([this.refreshRuntime(), this.loadHardware(true).then(() => this.refreshCatalog())]);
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
