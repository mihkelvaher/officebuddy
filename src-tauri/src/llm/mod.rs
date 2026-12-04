//! Local AI: hardware detection, model catalog, downloads, and `llama-server` sidecars
//! (one for chat, one for embeddings) started lazily and stopped when idle.

pub mod catalog;
pub mod client;
pub mod commands;
pub mod download;
pub mod hardware;
pub mod pids;
pub mod runtime;

pub use catalog::{CatalogModel, Fit, ModelRole};
pub use download::DownloadProgress;
pub use hardware::Hardware;

use crate::{paths::DataPaths, settings::Settings};
use anyhow::{anyhow, bail, Context};
use futures_util::StreamExt;
use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Weak};
use std::time::{Duration, Instant};
use tauri::{AppHandle, Emitter};
use tokio_util::sync::CancellationToken;

// ───────────────────────────── public types (contract) ─────────────────────────────

#[derive(Debug, Clone, Default)]
pub struct ChatRequest {
    pub messages: Vec<serde_json::Value>,
    pub tools: Vec<serde_json::Value>,
    pub temperature: Option<f32>,
    pub max_tokens: Option<u32>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ChatDelta {
    Content(String),
    Reasoning(String),
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ToolCall {
    pub id: String,
    pub name: String,
    /// Raw JSON arguments string as produced by the model.
    pub arguments: String,
}

#[derive(Debug, Clone, Default)]
pub struct ChatResponse {
    pub content: String,
    pub reasoning: Option<String>,
    pub tool_calls: Vec<ToolCall>,
    /// "stop" | "length" | "tool_calls" | "cancelled"
    pub finish_reason: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ServerState {
    #[default]
    Stopped,
    Starting,
    Ready,
    Error,
}

#[derive(Debug, Clone, Serialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct RuntimeStatus {
    pub installed: bool,
    pub version: Option<String>,
    pub variant: Option<String>,
    pub chat: ServerState,
    pub embed: ServerState,
    pub chat_model: Option<String>,
    pub embed_model: Option<String>,
    pub error: Option<String>,
    /// User choice for the engine build: "auto" | "cpu" | "vulkan" | "cuda".
    pub backend: hardware::Backend,
    /// The build that fits this computer + choice (None while graphics cards are being detected).
    pub wanted_variant: Option<String>,
    /// Download size of `wanted_variant` in bytes.
    pub wanted_download_bytes: Option<u64>,
    /// Graphics card the engine uses (or would use), e.g. "NVIDIA GeForce RTX 3060 (12 GB)".
    pub gpu_name: Option<String>,
    /// "metal" | "vulkan" | "cuda" | "cpu" for the installed engine.
    pub acceleration: Option<hardware::Acceleration>,
    /// Set when the graphics card failed and the engine switched to the processor.
    pub cpu_fallback: Option<runtime::CpuFallback>,
    /// "Search images too" (effective: the automatic default depends on memory).
    pub image_search: bool,
    /// File name of the configured image projector, if the file exists.
    pub mmproj: Option<String>,
    /// The engine could not load the image projector (text search keeps working).
    pub image_error: Option<String>,
}

// ───────────────────────────── path helpers ─────────────────────────────

/// Path stored in settings: relative (forward slashes) when inside the data dir, else absolute.
pub fn relativize(root: &Path, p: &Path) -> String {
    match p.strip_prefix(root) {
        Ok(rel) if !rel.as_os_str().is_empty() => rel
            .components()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect::<Vec<_>>()
            .join("/"),
        _ => p.to_string_lossy().into_owned(),
    }
}

/// Inverse of [`relativize`].
pub fn resolve_model_path(root: &Path, stored: &str) -> PathBuf {
    let p = Path::new(stored);
    if p.is_absolute() || stored.starts_with('/') || stored.starts_with('\\') {
        p.to_path_buf()
    } else {
        stored.split('/').fold(root.to_path_buf(), |acc, part| acc.join(part))
    }
}

fn file_name(p: &Path) -> String {
    p.file_name().map(|f| f.to_string_lossy().into_owned()).unwrap_or_default()
}

// ───────────────────────────── servers ─────────────────────────────

const TAIL_LINES: usize = 50;
const HEALTH_TIMEOUT: Duration = Duration::from_secs(120);
const EMBED_BATCH: usize = 16;
/// Pictures per `/v1/embeddings` request (each up to 280 tokens; one 2048-token slot).
const IMAGE_BATCH: usize = 4;

struct Proc {
    child: tokio::process::Child,
    /// Kept separately: `Child::id()` is None once the exit status was collected.
    pid: Option<u32>,
    port: u16,
    model: PathBuf,
    binary: PathBuf,
    /// Image projector the embedding server was started with.
    mmproj: Option<PathBuf>,
}

struct Server {
    start_lock: tokio::sync::Mutex<()>,
    proc: Mutex<Option<Proc>>,
    state: Mutex<(ServerState, Option<String>)>,
    last_used: Mutex<Instant>,
    busy: AtomicUsize,
}

impl Server {
    fn new(_role: ModelRole) -> Self {
        Self {
            start_lock: tokio::sync::Mutex::new(()),
            proc: Mutex::new(None),
            state: Mutex::new((ServerState::Stopped, None)),
            last_used: Mutex::new(Instant::now()),
            busy: AtomicUsize::new(0),
        }
    }
    /// Kill the running server; returns its PID (to drop from `pids.json`).
    fn kill(&self) -> Option<u32> {
        if let Some(mut p) = self.proc.lock().take() {
            let _ = p.child.start_kill();
            return Some(p.pid.unwrap_or(0));
        }
        None
    }
}

/// Marks a server busy (not idle-unloadable) for the guard's lifetime.
struct Busy<'a>(&'a Server);
impl<'a> Busy<'a> {
    fn new(s: &'a Server) -> Self {
        s.busy.fetch_add(1, Ordering::SeqCst);
        *s.last_used.lock() = Instant::now();
        Self(s)
    }
}
impl Drop for Busy<'_> {
    fn drop(&mut self) {
        *self.0.last_used.lock() = Instant::now();
        self.0.busy.fetch_sub(1, Ordering::SeqCst);
    }
}

struct SpawnError {
    msg: String,
    exited: bool,
}

struct Inner {
    paths: DataPaths,
    settings: Mutex<Settings>,
    app: Mutex<Option<AppHandle>>,
    /// Loopback client (no read timeout: CPU prompt processing can be slow).
    local: reqwest::Client,
    /// Internet client for downloads.
    net: reqwest::Client,
    chat: Server,
    embed: Server,
    downloads: Mutex<HashMap<String, CancellationToken>>,
    qcache: Mutex<client::LruCache<Vec<f32>>>,
    idle_started: AtomicBool,
    /// The automatic step down to the next engine build was started (once per run).
    step_down_started: AtomicBool,
    /// Externally managed OpenAI-compatible servers (base URL, no trailing `/v1`) that replace the
    /// sidecar for a role: `OFFICEBUDDY_CHAT_URL` / `OFFICEBUDDY_EMBED_URL` or [`LlmManager::set_server_url`].
    chat_url: Mutex<Option<String>>,
    embed_url: Mutex<Option<String>>,
    /// The embedding server failed to start with this image projector: it runs text-only until
    /// the projector or the image-search setting changes. (path, message)
    image_error: Mutex<Option<(PathBuf, String)>>,
}

/// `http://host:port/v1/` → `http://host:port` (we append `/v1/...` ourselves).
pub fn normalize_server_url(url: &str) -> Option<String> {
    let u = url.trim().trim_end_matches('/');
    let u = u.strip_suffix("/v1").unwrap_or(u).trim_end_matches('/');
    (!u.is_empty()).then(|| u.to_string())
}

fn env_url(name: &str) -> Option<String> {
    std::env::var(name).ok().and_then(|v| normalize_server_url(&v))
}

impl Inner {
    fn external(&self, role: ModelRole) -> Option<String> {
        match role {
            ModelRole::Chat => self.chat_url.lock().clone(),
            ModelRole::Embed => self.embed_url.lock().clone(),
        }
    }

    fn server(&self, role: ModelRole) -> &Server {
        match role {
            ModelRole::Chat => &self.chat,
            ModelRole::Embed => &self.embed,
        }
    }

    fn model_path(&self, role: ModelRole) -> Option<PathBuf> {
        let s = self.settings.lock();
        let stored = match role {
            ModelRole::Chat => s.chat_model.clone(),
            ModelRole::Embed => s.embed_model.clone(),
        }?;
        let stored = stored.trim().to_string();
        (!stored.is_empty()).then(|| resolve_model_path(&self.paths.root, &stored))
    }

    /// The configured image projector (resolved; may not exist).
    fn mmproj_path(&self) -> Option<PathBuf> {
        let stored = self.settings.lock().embed_mmproj.clone()?;
        let stored = stored.trim().to_string();
        (!stored.is_empty()).then(|| resolve_model_path(&self.paths.root, &stored))
    }

    /// Projector to start the embedding sidecar with: image search on, file present, and it has
    /// not failed to load before.
    fn wanted_mmproj(&self) -> Option<PathBuf> {
        if !self.settings.lock().image_search_enabled() {
            return None;
        }
        let p = self.mmproj_path().filter(|p| p.is_file())?;
        if self.image_error.lock().as_ref().is_some_and(|(failed, _)| *failed == p) {
            return None;
        }
        Some(p)
    }

    fn set_state(&self, role: ModelRole, st: ServerState, err: Option<String>) {
        *self.server(role).state.lock() = (st, err);
        self.emit_status();
    }

    fn status(&self) -> RuntimeStatus {
        let rt = runtime::find(&self.paths);
        let cfg = runtime::read_config(&self.paths);
        let wanted = runtime::wanted_variant_if_ready(&cfg);
        let gpu_variant = rt.as_ref().map(|r| r.variant.clone()).or_else(|| wanted.map(|w| w.variant.to_string()));
        let gpu_name = hardware::gpus_if_ready()
            .zip(gpu_variant)
            .and_then(|(g, v)| hardware::adapter_for_variant(g, &v).map(|a| a.name.clone()));
        let cpu_fallback = cfg.cpu_fallback.filter(|f| rt.as_ref().is_some_and(|r| r.variant == f.variant));
        let (mut chat, chat_err) = self.chat.state.lock().clone();
        let (mut embed, embed_err) = self.embed.state.lock().clone();
        let model = |role: ModelRole| {
            self.model_path(role).map(|p| file_name(&p)).or_else(|| self.external(role))
        };
        if self.external(ModelRole::Chat).is_some() {
            chat = ServerState::Ready;
        }
        if self.external(ModelRole::Embed).is_some() {
            embed = ServerState::Ready;
        }
        // Separate statements: a lock guard in the struct literal would live to its end.
        let image_search = self.settings.lock().image_search_enabled();
        let mmproj = self.mmproj_path().filter(|p| p.is_file()).map(|p| file_name(&p));
        let image_error = self.image_error.lock().as_ref().map(|(_, m)| m.clone());
        RuntimeStatus {
            installed: rt.is_some(),
            version: rt.as_ref().and_then(|r| r.version.clone()),
            variant: rt.as_ref().map(|r| r.variant.clone()),
            chat,
            embed,
            chat_model: model(ModelRole::Chat),
            embed_model: model(ModelRole::Embed),
            error: chat_err.or(embed_err),
            backend: cfg.backend,
            wanted_variant: wanted.map(|w| w.variant.to_string()),
            wanted_download_bytes: wanted.and_then(|w| runtime::asset(w.variant)).map(|a| a.download_size()),
            gpu_name,
            acceleration: rt.as_ref().map(|r| r.acceleration()),
            cpu_fallback,
            image_search,
            mmproj,
            image_error,
        }
    }

    fn emit_status(&self) {
        let app = self.app.lock().clone();
        if let Some(app) = app {
            let _ = app.emit("runtime-status", self.status());
        }
    }

    fn forget_pid(&self, pid: Option<u32>) {
        if let Some(pid) = pid.filter(|p| *p != 0) {
            pids::forget(&self.paths.runtime(), pid);
        }
    }

    fn stop(&self, role: ModelRole) {
        let srv = self.server(role);
        let pid = srv.kill();
        let killed = pid.is_some();
        self.forget_pid(pid);
        let changed = {
            let mut st = srv.state.lock();
            let was = st.0;
            if was != ServerState::Stopped {
                *st = (ServerState::Stopped, None);
            }
            was != ServerState::Stopped
        };
        if killed || changed {
            self.emit_status();
        }
    }

    fn threads(&self, role: ModelRole) -> usize {
        let max = self.settings.lock().max_threads as usize;
        let background = role == ModelRole::Embed;
        // Battery state is only asked for the background (embedding) server.
        let battery = background && max == 0 && hardware::on_battery();
        hardware::sidecar_threads(hardware::core_count(), max, background, battery).max(1)
    }

    async fn spawn(&self, role: ModelRole, rt: &runtime::RuntimeInfo, model: &Path, mmproj: Option<&Path>) -> Result<Proc, SpawnError> {
        use std::io::Write;
        use tokio::io::AsyncBufReadExt;
        let err = |msg: String| SpawnError { msg, exited: false };
        let port = runtime::free_port().map_err(|e| err(format!("No free network port: {e}")))?;
        let ngl = rt.gpu_layers();
        let args = match role {
            ModelRole::Chat => {
                let ctx = self.settings.lock().chat_context;
                runtime::chat_args(model, port, ctx, self.threads(role), ngl)
            }
            ModelRole::Embed => runtime::embed_args(model, port, self.threads(role), ngl, mmproj),
        };
        let args = [args, rt.extra_args()].concat();
        let log_path = self.paths.logs().join(format!("llama-{}.log", role.as_str()));
        let log = Arc::new(Mutex::new(std::fs::File::create(&log_path).ok()));
        if let Some(f) = log.lock().as_mut() {
            let _ = writeln!(f, "$ {} {}", rt.binary.display(), args.join(" "));
        }
        let mut cmd = tokio::process::Command::new(&rt.binary);
        cmd.args(&args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        if let Some(dir) = rt.binary.parent() {
            cmd.current_dir(dir);
        }
        for (k, v) in rt.extra_env() {
            cmd.env(k, v);
        }
        cmd.env("LLAMA_API_KEY", server_key());
        runtime::no_window(&mut cmd);
        if role == ModelRole::Embed {
            // Indexing embeds in the background: keep the window and the chat server responsive.
            runtime::below_normal_priority(&mut cmd);
        }
        let mut child = cmd
            .spawn()
            .map_err(|e| err(format!("Could not start the AI engine ({}): {e}", rt.binary.display())))?;
        let pid = child.id();
        if let Some(pid) = pid {
            pids::record(&self.paths.runtime(), pid);
        }
        // Forgets the PID on every way out except success, including this future being dropped
        // mid-load (the child is then killed by `kill_on_drop`).
        let pid_record = PidRecord { inner: self, pid };

        let tail: Arc<Mutex<VecDeque<String>>> = Arc::new(Mutex::new(VecDeque::new()));
        fn pump<R: tokio::io::AsyncRead + Unpin + Send + 'static>(
            r: R,
            tail: Arc<Mutex<VecDeque<String>>>,
            log: Arc<Mutex<Option<std::fs::File>>>,
        ) {
            tauri::async_runtime::spawn(async move {
                let mut lines = tokio::io::BufReader::new(r).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    if let Some(f) = log.lock().as_mut() {
                        let _ = writeln!(f, "{line}");
                    }
                    let mut t = tail.lock();
                    if t.len() >= TAIL_LINES {
                        t.pop_front();
                    }
                    t.push_back(line);
                }
            });
        }
        if let Some(out) = child.stdout.take() {
            pump(out, tail.clone(), log.clone());
        }
        if let Some(errp) = child.stderr.take() {
            pump(errp, tail.clone(), log.clone());
        }
        let tail_text = |tail: &Arc<Mutex<VecDeque<String>>>| tail.lock().iter().cloned().collect::<Vec<_>>().join("\n");

        let url = format!("http://127.0.0.1:{port}/health");
        let deadline = Instant::now() + HEALTH_TIMEOUT;
        loop {
            if let Ok(Some(st)) = child.try_wait() {
                drop(pid_record);
                tokio::time::sleep(Duration::from_millis(200)).await; // let readers drain
                return Err(SpawnError {
                    msg: format!(
                        "The AI engine stopped while loading the model ({st}). Details:\n{}",
                        tail_text(&tail)
                    ),
                    exited: true,
                });
            }
            if Instant::now() > deadline {
                let _ = child.start_kill();
                drop(pid_record);
                return Err(err(format!(
                    "The AI engine took too long to load the model. Details:\n{}",
                    tail_text(&tail)
                )));
            }
            if let Ok(r) = self.local.get(&url).timeout(Duration::from_secs(2)).send().await {
                if r.status().as_u16() == 200 {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(300)).await;
        }
        let pid = pid_record.keep();
        Ok(Proc { child, pid, port, model: model.to_path_buf(), binary: rt.binary.clone(), mmproj: mmproj.map(Path::to_path_buf) })
    }
}

/// A recorded sidecar PID that is dropped from `pids.json` unless [`PidRecord::keep`] is called.
struct PidRecord<'a> {
    inner: &'a Inner,
    pid: Option<u32>,
}
impl PidRecord<'_> {
    fn keep(mut self) -> Option<u32> {
        self.pid.take()
    }
}
impl Drop for PidRecord<'_> {
    fn drop(&mut self) {
        self.inner.forget_pid(self.pid.take());
    }
}

/// While `ensure` starts a server the role shows "starting". If that future is dropped (the user
/// stopped the chat while the model was loading) the half-started process is killed by
/// `kill_on_drop`; this puts the state back to "stopped" so it doesn't stay "starting".
struct StartingGuard<'a> {
    inner: &'a Inner,
    role: ModelRole,
}
impl Drop for StartingGuard<'_> {
    fn drop(&mut self) {
        let reset = {
            let mut st = self.inner.server(self.role).state.lock();
            let starting = st.0 == ServerState::Starting;
            if starting {
                *st = (ServerState::Stopped, None);
            }
            starting
        };
        if reset {
            self.inner.emit_status();
        }
    }
}

/// Below this much memory (an "8 GB" laptop) the search server is unloaded sooner.
const LOW_RAM_GB: f64 = 11.5;
const LOW_RAM_EMBED_IDLE_SECS: u64 = 300;

/// Idle seconds before a role's server is unloaded (0 = never). On low-memory computers the
/// search server (plus its image projector, if any) is freed after 5 minutes instead of the
/// setting, so it does not stay resident long after indexing finished; the chat model keeps the
/// setting (reloading it is the slow one).
fn idle_unload_secs(role: ModelRole, setting: u64, ram_gb: f64) -> u64 {
    match role {
        ModelRole::Embed if setting > 0 && ram_gb > 0.0 && ram_gb < LOW_RAM_GB => setting.min(LOW_RAM_EMBED_IDLE_SECS),
        _ => setting,
    }
}

fn start_idle_watcher(inner: &Arc<Inner>) {
    if inner.idle_started.swap(true, Ordering::SeqCst) {
        return;
    }
    let weak: Weak<Inner> = Arc::downgrade(inner);
    tauri::async_runtime::spawn(async move {
        loop {
            tokio::time::sleep(Duration::from_secs(10)).await;
            let Some(inner) = weak.upgrade() else { break };
            let setting = inner.settings.lock().model_idle_unload_secs;
            for role in [ModelRole::Chat, ModelRole::Embed] {
                let idle = idle_unload_secs(role, setting, hardware::total_ram_gb());
                let srv = inner.server(role);
                // Crash detection.
                let crashed = {
                    let mut p = srv.proc.lock();
                    match p.as_mut().map(|pr| pr.child.try_wait()) {
                        Some(Ok(Some(_))) | Some(Err(_)) => {
                            if let Some(pr) = p.take() {
                                inner.forget_pid(pr.pid);
                            }
                            true
                        }
                        _ => false,
                    }
                };
                if crashed {
                    inner.set_state(role, ServerState::Error, Some("The AI engine stopped unexpectedly. It will restart when needed.".into()));
                    continue;
                }
                if idle == 0 || srv.busy.load(Ordering::SeqCst) > 0 || srv.proc.lock().is_none() {
                    continue;
                }
                if srv.last_used.lock().elapsed() >= Duration::from_secs(idle) {
                    if let Ok(_g) = srv.start_lock.try_lock() {
                        if srv.busy.load(Ordering::SeqCst) == 0 {
                            log::info!("unloading idle {} model", role.as_str());
                            inner.stop(role);
                        }
                    }
                }
            }
        }
    });
}

fn is_connect_error(e: &reqwest::Error) -> bool {
    e.is_connect() || e.is_request() && !e.is_timeout()
}

/// Extract a readable error message from a llama-server error body.
fn server_error(status: u16, body: &str) -> String {
    let msg = serde_json::from_str::<serde_json::Value>(body)
        .ok()
        .and_then(|v| v.pointer("/error/message").and_then(|m| m.as_str()).map(String::from))
        .unwrap_or_else(|| body.chars().take(500).collect());
    format!("AI engine error (HTTP {status}): {msg}")
}

// ───────────────────────────── LlmManager ─────────────────────────────

/// Servers stopped and kept from starting (see [`LlmManager::pause_servers`]).
pub struct ServersPaused<'a> {
    _chat: tokio::sync::MutexGuard<'a, ()>,
    _embed: tokio::sync::MutexGuard<'a, ()>,
}

pub struct LlmManager {
    inner: Arc<Inner>,
}

/// Random key for this run's AI servers. They listen on localhost and allow any origin, so
/// without a key any web page open in a browser could use them. Passed in the environment
/// (`LLAMA_API_KEY`), not on the command line, so other programs can't read it from the
/// process list. `/health` stays open (llama-server exempts it).
fn server_key() -> &'static str {
    static KEY: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    KEY.get_or_init(|| uuid::Uuid::new_v4().simple().to_string())
}

impl LlmManager {
    pub const EMBED_DIMS: usize = 768;

    pub fn new(paths: DataPaths, settings: Settings) -> Self {
        // llama-servers left running by a crashed / force-quit earlier run
        let n = pids::cleanup_orphans(&paths.runtime());
        if n > 0 {
            log::info!("stopped {n} AI engine process(es) left over from the last run");
        }
        let local = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .no_proxy()
            .build()
            .unwrap_or_default();
        // Detect graphics cards in the background (can take seconds on Windows), so status
        // queries never wait for it.
        std::thread::spawn(|| {
            hardware::gpus();
        });
        Self {
            inner: Arc::new(Inner {
                paths,
                settings: Mutex::new(settings),
                app: Mutex::new(None),
                local,
                net: download::client(),
                chat: Server::new(ModelRole::Chat),
                embed: Server::new(ModelRole::Embed),
                downloads: Mutex::new(HashMap::new()),
                qcache: Mutex::new(client::LruCache::new(64)),
                idle_started: AtomicBool::new(false),
                step_down_started: AtomicBool::new(false),
                chat_url: Mutex::new(env_url("OFFICEBUDDY_CHAT_URL")),
                embed_url: Mutex::new(env_url("OFFICEBUDDY_EMBED_URL")),
                image_error: Mutex::new(None),
            }),
        }
    }

    /// Enables "runtime-status" events. Orchestrator calls this in `setup`.
    pub fn attach_app(&self, app: AppHandle) {
        *self.inner.app.lock() = Some(app);
    }

    pub fn paths(&self) -> &DataPaths {
        &self.inner.paths
    }

    pub fn update_settings(&self, s: &Settings) {
        let before = [ModelRole::Chat, ModelRole::Embed].map(|r| self.inner.model_path(r));
        let image_on = self.inner.settings.lock().image_search_enabled(); // guard dropped here
        let image_before = (image_on, self.inner.mmproj_path());
        let old_ctx = {
            let mut cur = self.inner.settings.lock();
            let old = cur.chat_context;
            *cur = s.clone();
            old
        };
        let after = [ModelRole::Chat, ModelRole::Embed].map(|r| self.inner.model_path(r));
        if before[0] != after[0] || old_ctx != s.chat_context {
            self.inner.stop(ModelRole::Chat);
        }
        let image_after = (s.image_search_enabled(), self.inner.mmproj_path());
        if image_before != image_after {
            // Another projector or the setting toggled: try loading pictures again.
            *self.inner.image_error.lock() = None;
        }
        if before[1] != after[1] || image_before != image_after {
            self.inner.qcache.lock().clear();
            self.inner.stop(ModelRole::Embed);
        }
        self.inner.emit_status();
    }

    /// Use an already running OpenAI-compatible server (e.g. your own `llama-server`) for a role
    /// instead of starting the sidecar; `None` goes back to the sidecar. Same as setting
    /// `OFFICEBUDDY_CHAT_URL` / `OFFICEBUDDY_EMBED_URL` before start.
    pub fn set_server_url(&self, role: ModelRole, url: Option<&str>) {
        let url = url.and_then(normalize_server_url);
        let slot = match role {
            ModelRole::Chat => &self.inner.chat_url,
            ModelRole::Embed => &self.inner.embed_url,
        };
        *slot.lock() = url;
        if role == ModelRole::Embed {
            self.inner.qcache.lock().clear();
        }
        self.inner.stop(role);
        self.inner.emit_status();
    }

    /// External server URL configured for a role, if any.
    pub fn server_url(&self, role: ModelRole) -> Option<String> {
        self.inner.external(role)
    }

    /// Path of the configured model for a role (resolved; may not exist).
    pub fn model_path(&self, role: ModelRole) -> Option<PathBuf> {
        self.inner.model_path(role)
    }

    /// "<file_name>|768|v1" when an embed model is configured, present, and the runtime is installed.
    pub fn embed_fingerprint(&self) -> Option<String> {
        if self.inner.external(ModelRole::Embed).is_some() {
            // The model behind an external server is unknown; a configured file name still counts.
            let name = self.inner.model_path(ModelRole::Embed).map(|p| file_name(&p)).unwrap_or_else(|| "external".into());
            return Some(format!("{name}|{}|v1", Self::EMBED_DIMS));
        }
        let p = self.inner.model_path(ModelRole::Embed)?;
        if !p.is_file() || runtime::find(&self.inner.paths).is_none() {
            return None;
        }
        Some(format!("{}|{}|v1", file_name(&p), Self::EMBED_DIMS))
    }

    pub fn status(&self) -> RuntimeStatus {
        self.inner.status()
    }

    pub fn emit_status(&self) {
        self.inner.emit_status();
    }

    /// Stop both servers (runtime binary changed, etc.).
    pub fn stop_all(&self) {
        self.inner.stop(ModelRole::Chat);
        self.inner.stop(ModelRole::Embed);
    }

    /// Stop the role's server if it is still the one listening on `port`.
    async fn stop_if_port(&self, role: ModelRole, port: u16) {
        let srv = self.inner.server(role);
        let _g = srv.start_lock.lock().await;
        let same = srv.proc.lock().as_ref().is_some_and(|p| p.port == port);
        if same {
            self.inner.stop(role);
        }
    }

    /// Stop both servers, wait until their processes have exited (Windows keeps the files of a
    /// running program locked) and keep them from starting again until the guard is dropped.
    /// Used while the engine's files are replaced or deleted.
    pub async fn pause_servers(&self) -> ServersPaused<'_> {
        let chat = self.inner.chat.start_lock.lock().await;
        let embed = self.inner.embed.start_lock.lock().await;
        for role in [ModelRole::Chat, ModelRole::Embed] {
            let taken = self.inner.server(role).proc.lock().take();
            if let Some(mut p) = taken {
                let _ = p.child.start_kill();
                let _ = tokio::time::timeout(Duration::from_secs(10), p.child.wait()).await;
                self.inner.forget_pid(p.pid);
            }
            self.inner.stop(role);
        }
        ServersPaused { _chat: chat, _embed: embed }
    }

    /// Kill child servers and cancel downloads. Orchestrator calls this on app exit.
    pub fn shutdown(&self) {
        let a = self.inner.chat.kill();
        let b = self.inner.embed.kill();
        self.inner.forget_pid(a);
        self.inner.forget_pid(b);
        for (_, t) in self.inner.downloads.lock().drain() {
            t.cancel();
        }
    }

    /// Register a running download; None if one with this id is already running.
    pub fn register_download(&self, id: &str) -> Option<CancellationToken> {
        let mut d = self.inner.downloads.lock();
        if d.contains_key(id) {
            return None;
        }
        let t = CancellationToken::new();
        d.insert(id.to_string(), t.clone());
        Some(t)
    }
    pub fn finish_download(&self, id: &str) {
        self.inner.downloads.lock().remove(id);
    }
    pub fn cancel_download(&self, id: &str) -> bool {
        match self.inner.downloads.lock().get(id) {
            Some(t) => {
                t.cancel();
                true
            }
            None => false,
        }
    }
    pub fn net_client(&self) -> reqwest::Client {
        self.inner.net.clone()
    }

    /// Ensure the server for `role` runs; returns its port.
    async fn ensure(&self, role: ModelRole) -> anyhow::Result<u16> {
        let inner = &self.inner;
        let srv = inner.server(role);
        let _g = srv.start_lock.lock().await;
        let model = inner.model_path(role).ok_or_else(|| match role {
            ModelRole::Chat => anyhow!("No assistant model is set up yet. Choose one in Settings → Models."),
            ModelRole::Embed => anyhow!("No search model is set up yet. Choose one in Settings → Models."),
        })?;
        if !model.is_file() {
            bail!("The model file is missing: {}", model.display());
        }
        let rt = runtime::find(&inner.paths)
            .ok_or_else(|| anyhow!("The AI engine is not installed yet. Install it in Settings → Models."))?;
        {
            let mut p = srv.proc.lock();
            if let Some(pr) = p.as_mut() {
                let alive = matches!(pr.child.try_wait(), Ok(None));
                let same_mmproj = role == ModelRole::Chat || pr.mmproj == inner.wanted_mmproj();
                if alive && pr.model == model && pr.binary == rt.binary && same_mmproj {
                    return Ok(pr.port);
                }
                let _ = pr.child.start_kill();
                let pid = pr.pid;
                *p = None;
                inner.forget_pid(pid);
            }
        }
        inner.set_state(role, ServerState::Starting, None);
        let _starting = StartingGuard { inner, role };
        let mmproj = if role == ModelRole::Embed { inner.wanted_mmproj() } else { None };
        let mut res = self.start_server(role, &rt, &model, mmproj.as_deref()).await;
        if let (Err(msg), Some(mm)) = (&res, &mmproj) {
            // A projector that does not fit the model (or a build without vision support) must
            // not break text search: run text-only and report it. Blame the projector only when
            // the text-only start works; otherwise the engine itself is the problem and pictures
            // must be tried again once it is fixed.
            log::warn!("search engine failed to start with the image projector, starting without it: {msg}");
            let msg = msg.clone();
            res = self.start_server(role, &rt, &model, None).await;
            if res.is_ok() {
                *inner.image_error.lock() = Some((mm.clone(), msg));
            }
        }
        match res {
            Ok(p) => {
                let port = p.port;
                *srv.proc.lock() = Some(p);
                *srv.last_used.lock() = Instant::now();
                inner.set_state(role, ServerState::Ready, None);
                start_idle_watcher(inner);
                Ok(port)
            }
            Err(msg) => {
                inner.set_state(role, ServerState::Error, Some(msg.clone()));
                Err(anyhow!(msg))
            }
        }
    }

    /// Start a server (one retry when it exits while loading; a GPU build that fails falls back
    /// to the processor once and remembers that).
    async fn start_server(&self, role: ModelRole, rt: &runtime::RuntimeInfo, model: &Path, mmproj: Option<&Path>) -> Result<Proc, String> {
        let inner = &self.inner;
        let mut attempt = 0;
        let res = loop {
            attempt += 1;
            match inner.spawn(role, rt, model, mmproj).await {
                Ok(p) => break Ok(p),
                Err(e) if e.exited && attempt < 2 => {
                    log::warn!("{} server exited while starting, retrying: {}", role.as_str(), e.msg);
                    continue;
                }
                Err(e) => break Err(e.msg),
            }
        };
        // A Vulkan / CUDA build that cannot start on the graphics card (driver problem, too little
        // video memory, …): try once more on the processor with the same build. If that works the
        // choice is remembered (runtime.json `cpuFallback`), so later starts don't wait for the GPU
        // again; the user can retry the GPU in Settings → Models.
        let res = match res {
            Err(gpu_err) if rt.can_fall_back_to_cpu() => {
                log::warn!("{} server failed on the graphics card ({}), trying the processor: {gpu_err}", role.as_str(), rt.variant);
                let cpu = runtime::RuntimeInfo { force_cpu: true, ..rt.clone() };
                match inner.spawn(role, &cpu, model, mmproj).await {
                    Ok(p) => {
                        log::warn!("{} server runs on the processor; the graphics card is not used from now on", role.as_str());
                        if let Err(e) = runtime::record_cpu_fallback(&inner.paths, &rt.variant, &gpu_err) {
                            log::warn!("could not save the CPU fallback: {e}");
                        }
                        Ok(p)
                    }
                    Err(cpu_err) => {
                        log::warn!("{} server failed on the processor too: {}", role.as_str(), cpu_err.msg);
                        Err(gpu_err)
                    }
                }
            }
            r => r,
        };
        self.maybe_step_down();
        res
    }

    /// Fallback ladder (CUDA → Vulkan → processor): when the installed build runs on the
    /// processor after a failed GPU start and Automatic now wants another build (CUDA failed →
    /// Vulkan), download that build in the background. The assistant keeps working on the
    /// processor meanwhile; the new build takes over once installed. At most once per run, so an
    /// offline computer retries on the next start.
    fn maybe_step_down(&self) {
        let inner = &self.inner;
        let cfg = runtime::read_config(&inner.paths);
        if cfg.backend != hardware::Backend::Auto {
            return;
        }
        let Some(rt) = runtime::find(&inner.paths) else { return };
        if !rt.force_cpu {
            return;
        }
        let Some(want) = runtime::wanted_variant_if_ready(&cfg) else { return };
        if want.variant == rt.variant || inner.step_down_started.swap(true, Ordering::SeqCst) {
            return;
        }
        let Some(app) = inner.app.lock().clone() else { return };
        log::warn!("AI engine: {} failed on the graphics card, switching to {}", rt.variant, want.variant);
        tauri::async_runtime::spawn(async move {
            use tauri::Manager;
            let Some(st) = app.try_state::<std::sync::Arc<crate::state::AppState>>().map(|s| s.inner().clone()) else {
                return;
            };
            if let Err(e) = commands::start_runtime_install(app.clone(), st).await {
                log::warn!("AI engine: could not start the switch: {e:?}");
            }
        });
    }

    /// POST JSON to a role's server, restarting it once if the connection fails (crash).
    async fn post(&self, role: ModelRole, path: &str, body: &serde_json::Value, timeout: Option<Duration>) -> anyhow::Result<reqwest::Response> {
        if let Some(base) = self.inner.external(role) {
            let mut req = self.inner.local.post(format!("{base}{path}")).json(body);
            if let Some(t) = timeout {
                req = req.timeout(t);
            }
            return req.send().await.map_err(|e| anyhow!("Could not reach the AI server at {base}: {e}"));
        }
        let mut retried = false;
        loop {
            let port = self.ensure(role).await?;
            let mut req = self.inner.local.post(format!("http://127.0.0.1:{port}{path}")).bearer_auth(server_key()).json(body);
            if let Some(t) = timeout {
                req = req.timeout(t);
            }
            match req.send().await {
                Ok(r) => return Ok(r),
                Err(e) if is_connect_error(&e) && !retried => {
                    retried = true;
                    log::warn!("{} server unreachable, restarting: {e}", role.as_str());
                    // Only the server this request used: a concurrent request may already have
                    // started a new one on another port.
                    self.stop_if_port(role, port).await;
                }
                Err(e) => return Err(anyhow!("Could not reach the AI engine: {e}")),
            }
        }
    }

    async fn embed_raw(&self, inputs: &[String]) -> anyhow::Result<Vec<Vec<f32>>> {
        let body = serde_json::json!({ "input": inputs, "encoding_format": "float" });
        let resp = self
            .post(ModelRole::Embed, "/v1/embeddings", &body, Some(Duration::from_secs(600)))
            .await?;
        let status = resp.status().as_u16();
        let text = resp.text().await.context("reading embeddings")?;
        if status != 200 {
            bail!(server_error(status, &text));
        }
        let v: serde_json::Value = serde_json::from_str(&text).context("parsing embeddings")?;
        let out = client::parse_embeddings(&v, inputs.len())?;
        if let Some(d) = out.first().map(|v| v.len()) {
            if d != Self::EMBED_DIMS {
                bail!("This search model makes {d}-number vectors; OfficeBuddy needs {}. Please choose EmbeddingGemma.", Self::EMBED_DIMS);
            }
        }
        Ok(out)
    }

    /// Embed a batch; on failure (e.g. input too long) fall back to one-by-one with shorter text.
    async fn embed_batch(&self, inputs: &[String], shorter: &[String]) -> anyhow::Result<Vec<Vec<f32>>> {
        match self.embed_raw(inputs).await {
            Ok(v) => Ok(v),
            Err(e) if e.to_string().starts_with("AI engine error") => {
                let mut out = Vec::with_capacity(inputs.len());
                for (full, short) in inputs.iter().zip(shorter) {
                    match self.embed_raw(std::slice::from_ref(full)).await {
                        Ok(mut v) => out.push(v.remove(0)),
                        Err(_) => out.push(self.embed_raw(std::slice::from_ref(short)).await?.remove(0)),
                    }
                }
                Ok(out)
            }
            Err(e) => Err(e),
        }
    }

    /// Document embeddings, L2-normalized. Prompt: "title: {title|none} | text: {text}".
    pub async fn embed_documents(&self, items: &[(Option<String>, String)]) -> anyhow::Result<Vec<Vec<f32>>> {
        if items.is_empty() {
            return Ok(vec![]);
        }
        let _busy = Busy::new(&self.inner.embed);
        let full: Vec<String> = items
            .iter()
            .map(|(t, x)| client::doc_prompt(t.as_deref(), x, client::EMBED_MAX_CHARS))
            .collect();
        let short: Vec<String> = items.iter().map(|(t, x)| client::doc_prompt(t.as_deref(), x, 1500)).collect();
        let mut out = Vec::with_capacity(items.len());
        for (f, s) in full.chunks(EMBED_BATCH).zip(short.chunks(EMBED_BATCH)) {
            out.extend(self.embed_batch(f, s).await?);
        }
        Ok(out)
    }

    /// Query embedding. Prompt: "task: search result | query: {q}". Small LRU cache.
    pub async fn embed_query(&self, q: &str) -> anyhow::Result<Vec<f32>> {
        if let Some(v) = self.inner.qcache.lock().get(q) {
            return Ok(v);
        }
        let _busy = Busy::new(&self.inner.embed);
        let v = self.embed_raw(&[client::query_prompt(q)]).await?.remove(0);
        self.inner.qcache.lock().put(q.to_string(), v.clone());
        Ok(v)
    }

    /// Pictures can be embedded now: "Search images too" is on and either an external embedding
    /// server is used (assumed to have a projector loaded) or the configured projector file is
    /// present and loaded without error, next to a configured embedding model.
    pub fn image_search_ready(&self) -> bool {
        let inner = &self.inner;
        if !inner.settings.lock().image_search_enabled() {
            return false;
        }
        if inner.external(ModelRole::Embed).is_some() {
            return true;
        }
        self.embed_fingerprint().is_some() && inner.wanted_mmproj().is_some()
    }

    /// "Search images too" is switched on (whether or not the projector is installed).
    pub fn image_search_enabled(&self) -> bool {
        self.inner.settings.lock().image_search_enabled()
    }

    /// Picture embeddings (JPEG bytes, see `imaging::to_jpeg`), L2-normalized, in the same space
    /// as text. Sent as OpenAI content parts to `/v1/embeddings`; images take no prompt prefix.
    /// (`/embedding` with `image_data` silently returns text-only vectors, so it is not used.)
    pub async fn embed_images(&self, jpegs: &[Vec<u8>]) -> anyhow::Result<Vec<Vec<f32>>> {
        if jpegs.is_empty() {
            return Ok(vec![]);
        }
        let _busy = Busy::new(&self.inner.embed);
        let mut out = Vec::with_capacity(jpegs.len());
        for batch in jpegs.chunks(IMAGE_BATCH) {
            let body = client::image_embeddings_body(batch);
            let resp = self.post(ModelRole::Embed, "/v1/embeddings", &body, Some(Duration::from_secs(600))).await?;
            let status = resp.status().as_u16();
            let text = resp.text().await.context("reading embeddings")?;
            if status != 200 {
                bail!(server_error(status, &text));
            }
            let v: serde_json::Value = serde_json::from_str(&text).context("parsing embeddings")?;
            let vecs = client::parse_embeddings(&v, batch.len())?;
            if vecs.first().is_some_and(|v| v.len() != Self::EMBED_DIMS) {
                bail!("This search model makes vectors of the wrong size for pictures.");
            }
            client::check_distinct_images(batch, &vecs)?;
            out.extend(vecs);
        }
        Ok(out)
    }

    /// OpenAI-compatible streaming chat against the chat llama-server (native tool calling via --jinja).
    /// On cancel returns the partial response with `finish_reason == "cancelled"`.
    pub async fn chat(
        &self,
        req: ChatRequest,
        cancel: CancellationToken,
        on_delta: &mut (dyn FnMut(ChatDelta) + Send),
    ) -> anyhow::Result<ChatResponse> {
        let _busy = Busy::new(&self.inner.chat);
        let temperature = req.temperature.unwrap_or_else(|| self.inner.settings.lock().chat_temperature);
        let mut body = serde_json::json!({
            "messages": req.messages,
            "stream": true,
            "temperature": temperature,
            "cache_prompt": true,
        });
        if let Some(m) = req.max_tokens {
            body["max_tokens"] = m.into();
        }
        if !req.tools.is_empty() {
            body["tools"] = serde_json::Value::Array(req.tools);
            body["tool_choice"] = "auto".into();
        }
        let resp = tokio::select! {
            _ = cancel.cancelled() => return Ok(client::SseAccumulator::new().finish(true)),
            r = self.post(ModelRole::Chat, "/v1/chat/completions", &body, None) => r?,
        };
        let status = resp.status().as_u16();
        if status != 200 {
            let text = resp.text().await.unwrap_or_default();
            bail!(server_error(status, &text));
        }
        let mut acc = client::SseAccumulator::new();
        let mut pending: Vec<u8> = Vec::new();
        let mut stream = resp.bytes_stream();
        loop {
            let next = tokio::select! {
                _ = cancel.cancelled() => {
                    drop(stream);
                    return Ok(acc.finish(true));
                }
                n = stream.next() => n,
            };
            match next {
                None => break,
                Some(Err(e)) => bail!("The answer was interrupted: {e}"),
                Some(Ok(bytes)) => {
                    pending.extend_from_slice(&bytes);
                    if let Some(pos) = pending.iter().rposition(|b| *b == b'\n') {
                        let text = String::from_utf8_lossy(&pending[..=pos]).into_owned();
                        pending.drain(..=pos);
                        for d in acc.feed(&text) {
                            on_delta(d);
                        }
                    }
                    if acc.done || acc.error.is_some() {
                        break;
                    }
                }
            }
        }
        if !pending.is_empty() {
            for d in acc.feed(&String::from_utf8_lossy(&pending)) {
                on_delta(d);
            }
        }
        for d in acc.flush() {
            on_delta(d);
        }
        if let Some(e) = acc.error.take() {
            bail!("AI engine error: {e}");
        }
        Ok(acc.finish(false))
    }
}

impl Drop for LlmManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relativize_paths() {
        let root = Path::new("/data/officebuddy_data");
        assert_eq!(relativize(root, Path::new("/data/officebuddy_data/models/a.gguf")), "models/a.gguf");
        assert_eq!(relativize(root, Path::new("/other/a.gguf")), "/other/a.gguf");
        assert_eq!(relativize(root, root), root.to_string_lossy());
        assert_eq!(resolve_model_path(root, "models/a.gguf"), root.join("models").join("a.gguf"));
        assert_eq!(resolve_model_path(root, "/other/a.gguf"), PathBuf::from("/other/a.gguf"));
        let p = root.join("models").join("b.gguf");
        assert_eq!(resolve_model_path(root, &relativize(root, &p)), p);
    }

    /// A data folder whose "engine" is a shell script (`body`) and a configured model file.
    #[cfg(unix)]
    fn fake_engine(body: &str, settings: Settings) -> (DataPaths, LlmManager) {
        use std::os::unix::fs::PermissionsExt;
        let root = std::env::temp_dir().join(format!("ob-llm-{}", uuid::Uuid::new_v4()));
        let paths = DataPaths { root };
        for d in [paths.models(), paths.runtime().join("custom"), paths.logs()] {
            std::fs::create_dir_all(d).unwrap();
        }
        let bin = paths.runtime().join("custom").join(runtime::binary_name());
        std::fs::write(&bin, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        runtime::write_config(&paths, &runtime::RuntimeInfo::new(bin, runtime::VARIANT_CUSTOM, None)).unwrap();
        std::fs::write(paths.models().join("m.gguf"), b"GGUF").unwrap();
        std::fs::write(paths.models().join("mmproj-m.gguf"), b"GGUF").unwrap();
        let settings = Settings {
            chat_model: Some("models/m.gguf".into()),
            embed_model: Some("models/m.gguf".into()),
            ..settings
        };
        let llm = LlmManager::new(paths.clone(), settings);
        (paths, llm)
    }

    /// Stopping the chat while the model is still loading must not leave the engine "starting"
    /// (nor its PID recorded for orphan cleanup).
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn cancel_while_loading_does_not_stay_starting() {
        let (paths, llm) = fake_engine("exec sleep 30", Settings::default());
        let cancel = CancellationToken::new();
        let c2 = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(700)).await;
            c2.cancel();
        });
        let req = ChatRequest { messages: vec![serde_json::json!({"role":"user","content":"hi"})], ..Default::default() };
        let r = llm.chat(req, cancel, &mut |_| {}).await.unwrap();
        assert_eq!(r.finish_reason, "cancelled");
        assert_eq!(llm.status().chat, ServerState::Stopped);
        assert!(!paths.runtime().join("pids.json").exists(), "killed child is not left in pids.json");
        drop(llm);
        let _ = std::fs::remove_dir_all(&paths.root);
    }

    /// When the engine fails with and without the image projector, the projector is not blamed
    /// (pictures are retried once the engine works).
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn engine_failure_is_not_blamed_on_the_projector() {
        let s = Settings { image_search: Some(true), embed_mmproj: Some("models/mmproj-m.gguf".into()), ..Default::default() };
        let (paths, llm) = fake_engine("exit 1", s);
        assert!(llm.inner.wanted_mmproj().is_some());
        assert!(llm.embed_query("x").await.is_err());
        let st = llm.status();
        assert_eq!(st.embed, ServerState::Error);
        assert_eq!(st.image_error, None);
        assert!(llm.inner.wanted_mmproj().is_some());
        drop(llm);
        let _ = std::fs::remove_dir_all(&paths.root);
    }

    /// A request that lost its server restarts only that server, never a newer one another
    /// request already started on a different port.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn connect_retry_stops_only_the_failed_server() {
        let (paths, llm) = fake_engine("exit 1", Settings::default());
        let child = tokio::process::Command::new("sleep").arg("30").kill_on_drop(true).spawn().unwrap();
        let pid = child.id();
        *llm.inner.chat.proc.lock() = Some(Proc {
            child,
            pid,
            port: 2,
            model: paths.models().join("m.gguf"),
            binary: PathBuf::new(),
            mmproj: None,
        });
        llm.stop_if_port(ModelRole::Chat, 1).await;
        assert!(llm.inner.chat.proc.lock().is_some(), "newer server on another port kept");
        llm.stop_if_port(ModelRole::Chat, 2).await;
        assert!(llm.inner.chat.proc.lock().is_none());
        drop(llm);
        let _ = std::fs::remove_dir_all(&paths.root);
    }

    /// While paused, servers are stopped and a start waits for the pause to end.
    #[cfg(unix)]
    #[tokio::test(flavor = "multi_thread")]
    async fn pause_servers_blocks_starts() {
        let (paths, llm) = fake_engine("exit 1", Settings::default());
        let child = tokio::process::Command::new("sleep").arg("30").kill_on_drop(true).spawn().unwrap();
        let pid = child.id();
        *llm.inner.embed.proc.lock() = Some(Proc {
            child,
            pid,
            port: 2,
            model: PathBuf::new(),
            binary: PathBuf::new(),
            mmproj: None,
        });
        let paused = llm.pause_servers().await;
        assert!(llm.inner.embed.proc.lock().is_none());
        assert!(tokio::time::timeout(Duration::from_millis(200), llm.ensure(ModelRole::Embed)).await.is_err(), "start waits");
        drop(paused);
        assert!(tokio::time::timeout(Duration::from_secs(20), llm.ensure(ModelRole::Embed)).await.is_ok());
        drop(llm);
        let _ = std::fs::remove_dir_all(&paths.root);
    }

    #[test]
    fn idle_unload_policy() {
        assert_eq!(idle_unload_secs(ModelRole::Embed, 600, 7.8), 300, "8 GB: search model freed sooner");
        assert_eq!(idle_unload_secs(ModelRole::Embed, 120, 7.8), 120, "a shorter setting wins");
        assert_eq!(idle_unload_secs(ModelRole::Embed, 0, 7.8), 0, "0 = never unload stays never");
        assert_eq!(idle_unload_secs(ModelRole::Embed, 600, 16.0), 600);
        assert_eq!(idle_unload_secs(ModelRole::Embed, 600, 0.0), 600, "unknown memory: setting");
        assert_eq!(idle_unload_secs(ModelRole::Chat, 600, 7.8), 600);
    }

    #[test]
    fn server_error_message() {
        assert_eq!(
            server_error(400, r#"{"error":{"code":400,"message":"input is too large"}}"#),
            "AI engine error (HTTP 400): input is too large"
        );
        assert_eq!(server_error(500, "boom"), "AI engine error (HTTP 500): boom");
    }
}
