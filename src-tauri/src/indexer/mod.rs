//! Background indexer (DigUp design, docs/research/digup.md §1, §4).
//!
//! One low-priority worker thread with its own DB connection:
//! 1. sync: walk enabled roots, diff by path+size+mtime, file names searchable immediately;
//! 2. text phase: extract → chunks + FTS (keyword search works without any model);
//! 3. embed phase: when an embedding model is configured, vectors for prose chunks.
//! Roots are watched with `notify` (2 s debounce). Control via a channel; status via events.
//!
//! Freshness (docs/ARCHITECTURE.md "Keeping the index fresh"): a full reconcile walk at start,
//! after watcher overflow/errors and after waking from sleep; a periodic stat-only reconcile
//! per root (more often for network/external drives and roots that can't be watched);
//! unreachable roots are marked offline and keep their index.

pub mod commands;
mod power;
pub mod process;
pub mod scan;

use crate::{lang::LangRegistry, llm::LlmManager, paths::DataPaths, settings::Settings};
use rusqlite::OptionalExtension;
use parking_lot::{Mutex, RwLock};
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{channel, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum IndexState {
    Idle,
    Scanning,
    Indexing,
    Paused,
    WaitingModel,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct IndexStatus {
    pub state: IndexState,
    pub queued: u64,
    pub done: u64,
    pub total: u64,
    pub current: Option<String>,
    pub semantic_ready: bool,
    pub message: Option<String>,
    /// Indexed folders that can't be reached right now (drive unplugged, VPN off, moved).
    pub offline_roots: u64,
    /// Files whose content is only in the cloud (OneDrive / iCloud): found by name only.
    pub cloud_only: u64,
    /// Oldest "last checked" time (RFC 3339) of the reachable folders.
    pub last_synced: Option<String>,
    /// Pictures waiting for their image-search vector (0 while image search is off / not ready).
    pub images_queued: u64,
}

impl Default for IndexStatus {
    fn default() -> Self {
        Self {
            state: IndexState::Idle,
            queued: 0,
            done: 0,
            total: 0,
            current: None,
            semantic_ready: false,
            message: None,
            offline_roots: 0,
            cloud_only: 0,
            last_synced: None,
            images_queued: 0,
        }
    }
}

pub(crate) enum Ctl {
    /// Roots added/removed/enabled: re-watch and sync.
    RootsChanged,
    /// File system changes are waiting in `Inner::fs` (sent once per batch, not per event).
    FsQueued,
    SettingsChanged,
    /// Re-extract every file.
    Reindex,
    /// Just wake up (pause toggled).
    Wake,
}

/// Watcher events not yet picked up by the worker. Filled by the watcher thread, coalesced
/// (a file saved ten times is one entry) and bounded: past [`DIRTY_MAX`] paths only the
/// "rescan everything" flag is kept, so a huge copy/unzip during a long walk can't pile up
/// hundreds of MB of events in the channel.
#[derive(Default)]
struct FsQueue {
    paths: HashSet<PathBuf>,
    overflow: bool,
}

impl FsQueue {
    /// Add watcher paths (`None` = the watcher lost events: rescan). Returns true if the queue
    /// was empty before, i.e. the worker needs a wake-up message.
    fn push(&mut self, paths: Option<Vec<PathBuf>>) -> bool {
        let was_empty = self.paths.is_empty() && !self.overflow;
        match paths {
            None => self.set_overflow(),
            Some(_) if self.overflow => {}
            Some(p) => {
                self.paths.extend(p);
                if self.paths.len() > DIRTY_MAX {
                    self.set_overflow();
                }
            }
        }
        was_empty
    }

    fn set_overflow(&mut self) {
        self.overflow = true;
        self.paths = HashSet::new();
    }
}

struct Inner {
    tx: Mutex<Sender<Ctl>>,
    fs: Mutex<FsQueue>,
    status: RwLock<IndexStatus>,
    paused: AtomicBool,
    lang: RwLock<Arc<LangRegistry>>,
}

/// Cheap to share; all state lives behind an Arc.
#[derive(Clone)]
pub struct IndexerHandle {
    inner: Arc<Inner>,
}

impl IndexerHandle {
    pub fn start(app: tauri::AppHandle, paths: DataPaths, llm: Arc<LlmManager>) -> anyhow::Result<Self> {
        Self::start_with(Some(app), paths, llm)
    }

    /// Like [`start`](Self::start); without an app handle no "index-status" events are emitted
    /// (headless use: tests, tools). Poll [`status`](Self::status) instead.
    pub fn start_with(app: Option<tauri::AppHandle>, paths: DataPaths, llm: Arc<LlmManager>) -> anyhow::Result<Self> {
        let settings = Settings::load(&paths.settings());
        let lang = Arc::new(LangRegistry::new(&settings.languages, &paths));
        let (tx, rx) = channel();
        let inner = Arc::new(Inner {
            tx: Mutex::new(tx.clone()),
            fs: Mutex::new(FsQueue::default()),
            status: RwLock::new(IndexStatus::default()),
            paused: AtomicBool::new(false),
            lang: RwLock::new(lang),
        });
        let worker = Worker::new(inner.clone(), app, paths, llm, settings, tx, rx)?;
        std::thread::Builder::new().name("officebuddy-indexer".into()).spawn(move || worker.run())?;
        Ok(Self { inner })
    }

    pub(crate) fn send(&self, msg: Ctl) {
        let _ = self.inner.tx.lock().send(msg);
    }

    /// Settings were saved: reload languages / battery policy (and re-normalize if needed).
    pub fn notify_settings_changed(&self) {
        self.send(Ctl::SettingsChanged);
    }

    pub fn status(&self) -> IndexStatus {
        self.inner.status.read().clone()
    }

    pub fn set_paused(&self, paused: bool) {
        self.inner.paused.store(paused, Ordering::Relaxed);
        self.send(Ctl::Wake);
    }

    pub fn reindex_all(&self) {
        self.send(Ctl::Reindex);
    }

    pub fn roots_changed(&self) {
        self.send(Ctl::RootsChanged);
    }

    /// The indexer's language registry (same settings as search).
    pub fn lang(&self) -> Arc<LangRegistry> {
        self.inner.lang.read().clone()
    }
}

const DEBOUNCE: Duration = Duration::from_secs(2);
const EMBED_RETRY: Duration = Duration::from_secs(60);
const EMBED_BATCH: usize = 8;
/// Pictures read and embedded per step.
const IMAGE_BATCH: usize = 4;
const EMIT_EVERY: Duration = Duration::from_millis(250);
const COUNT_EVERY: Duration = Duration::from_secs(1);
/// Longest pause between batches so the machine stays responsive.
const GENTLE: Duration = Duration::from_millis(15);
/// Text-phase files committed per transaction.
const TEXT_BATCH: usize = 25;
/// Stop filling a text batch after this much work (big files commit sooner / alone).
const TEXT_BATCH_WORK: Duration = Duration::from_millis(250);
const TEXT_BATCH_CHUNKS: usize = 2000;
/// Safety reconcile (stat-only walk) of a local root: catches anything the watcher missed.
const RECONCILE_LOCAL: Duration = Duration::from_secs(45 * 60);
/// ... of a network/external root or one that can't be watched (watch events from other
/// computers are not reported on network shares; Windows drops the watch silently when the
/// share disconnects).
const RECONCILE_REMOTE: Duration = Duration::from_secs(10 * 60);
/// How often an offline root is checked for coming back.
const OFFLINE_POLL: Duration = Duration::from_secs(2 * 60);
/// How often files locked by another program are retried.
const LOCKED_RETRY: Duration = Duration::from_secs(2 * 60);
/// Wall clock ran this much further than the monotonic clock: the computer was asleep.
const WAKE_GAP: Duration = Duration::from_secs(60);
/// After waking up, give network drives / VPN / OneDrive a moment to reconnect.
const WAKE_GRACE: Duration = Duration::from_secs(20);
/// Watcher overflow/errors trigger at most one full rescan per this interval.
const RESCAN_MIN_GAP: Duration = Duration::from_secs(30);
/// More pending watcher paths than this (huge copy/unzip): rescan instead of tracking each.
const DIRTY_MAX: usize = 20_000;
/// Changed paths are handled at the latest this long after the first one, even while changes
/// keep coming (a log file written every second would otherwise postpone them forever).
const DIRTY_MAX_WAIT: Duration = Duration::from_secs(30);
/// How often the schedule (offline polling, locked retry, periodic reconcile) is evaluated.
const SCHEDULE_EVERY: Duration = Duration::from_secs(15);

/// Interval for the periodic reconcile of a root.
pub(crate) fn reconcile_interval(remote: bool) -> Duration {
    if remote { RECONCILE_REMOTE } else { RECONCILE_LOCAL }
}

/// Is a reconcile due, given the last complete walk (RFC 3339, wall clock so that time spent
/// asleep counts)?
pub(crate) fn reconcile_due(last_sync: Option<&str>, interval: Duration, now: chrono::DateTime<chrono::Utc>) -> bool {
    match last_sync.and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok()) {
        None => true,
        Some(t) => (now - t.with_timezone(&chrono::Utc)).to_std().map_or(false, |d| d >= interval),
    }
}

/// Did the computer sleep between two loop ticks? (`Instant` does not advance during sleep on
/// macOS; wall-clock time does.)
pub(crate) fn slept(wall_delta: Option<Duration>, mono_delta: Duration) -> bool {
    wall_delta.is_some_and(|w| w > mono_delta + WAKE_GAP)
}

/// Handle the watcher's changed paths now? After [`DEBOUNCE`] of quiet, or at the latest
/// [`DIRTY_MAX_WAIT`] after the first one.
fn dirty_due(empty: bool, since_last: Duration, since_first: Option<Duration>) -> bool {
    !empty && (since_last >= DEBOUNCE || since_first.is_some_and(|d| d >= DIRTY_MAX_WAIT))
}

/// Pause after a piece of background work: about as long as the work took (≈50% duty cycle
/// on this thread), at most [`GENTLE`], none for trivial work (< 1 ms).
fn gentle_pause(work: Duration) -> Duration {
    if work < Duration::from_millis(1) { Duration::ZERO } else { work.min(GENTLE) }
}

/// [`gentle_pause`] on battery (when indexing isn't paused on battery): ≈25% duty cycle, at
/// most 4 × [`GENTLE`], so a laptop on battery indexes more slowly but stays cool and quiet.
fn battery_pause(work: Duration) -> Duration {
    if work < Duration::from_millis(1) { Duration::ZERO } else { (work * 3).min(GENTLE * 4) }
}

#[derive(Clone, Default, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
struct IndexMeta {
    embed_fingerprint: Option<String>,
}

struct Worker {
    inner: Arc<Inner>,
    app: Option<tauri::AppHandle>,
    paths: DataPaths,
    data_dir: PathBuf,
    llm: Arc<LlmManager>,
    settings: Settings,
    conn: rusqlite::Connection,
    tx: Sender<Ctl>,
    rx: Receiver<Ctl>,
    need_sync: bool,
    rewatch: bool,
    dirty: HashSet<PathBuf>,
    last_fs: Instant,
    /// When the oldest path in `dirty` came in.
    first_dirty: Option<Instant>,
    renorm: Option<i64>,
    embed_retry_at: Option<Instant>,
    embed_error: Option<String>,
    image_retry_at: Option<Instant>,
    /// "Search images too" as last seen (switching it off clears the picture vectors).
    image_search: bool,
    meta: IndexMeta,
    battery: power::BatteryCheck,
    /// Full rescan requested (watcher overflow/error, wake) not before this time.
    rescan_at: Option<Instant>,
    last_full_sync: Option<Instant>,
    /// Roots that couldn't be watched: polled with the short interval.
    unwatched: HashSet<i64>,
    /// Roots queued for a (gentle) reconcile walk.
    reconcile: Vec<i64>,
    last_schedule: Instant,
    last_offline_poll: Instant,
    last_locked_retry: Instant,
    /// After waking from sleep: check remote/offline roots at this time.
    wake_check_at: Option<Instant>,
    clock: (SystemTime, Instant),
    last_emit: Instant,
    last_count: Option<Instant>,
    emitted_state: Option<IndexState>,
    status_dirty: bool,
}

impl Worker {
    fn new(
        inner: Arc<Inner>,
        app: Option<tauri::AppHandle>,
        paths: DataPaths,
        llm: Arc<LlmManager>,
        settings: Settings,
        tx: Sender<Ctl>,
        rx: Receiver<Ctl>,
    ) -> anyhow::Result<Self> {
        let conn = crate::db::open_secondary(&paths.db())?;
        let data_dir = scan::canonical(&paths.root).unwrap_or_else(|_| paths.root.clone());
        let image_search = settings.image_search_enabled();
        if !image_search {
            // Switched off while the app was closed (or never on): no picture vectors stay.
            if let Err(e) = process::clear_image_vectors(&conn) {
                log::warn!("clear picture vectors: {e}");
            }
        }
        let meta = std::fs::read(meta_path(&paths))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default();
        Ok(Self {
            inner,
            app,
            data_dir,
            paths,
            llm,
            settings,
            conn,
            tx,
            rx,
            need_sync: true,
            rewatch: true,
            dirty: HashSet::new(),
            last_fs: Instant::now(),
            first_dirty: None,
            renorm: None,
            embed_retry_at: None,
            embed_error: None,
            image_retry_at: None,
            image_search,
            meta,
            battery: power::BatteryCheck::new(),
            rescan_at: None,
            last_full_sync: None,
            unwatched: HashSet::new(),
            reconcile: Vec::new(),
            last_schedule: Instant::now(),
            last_offline_poll: Instant::now(),
            last_locked_retry: Instant::now(),
            wake_check_at: None,
            clock: (SystemTime::now(), Instant::now()),
            last_emit: Instant::now() - EMIT_EVERY,
            last_count: None,
            emitted_state: None,
            status_dirty: true,
        })
    }

    fn lang(&self) -> Arc<LangRegistry> {
        self.inner.lang.read().clone()
    }

    fn handle(&mut self, msg: Ctl) {
        match msg {
            Ctl::RootsChanged => {
                self.need_sync = true;
                self.rewatch = true;
                self.last_count = None;
            }
            Ctl::FsQueued => {
                let FsQueue { paths, overflow } = std::mem::take(&mut *self.inner.fs.lock());
                if overflow {
                    log::info!("index: too many changes at once (or events lost), rescanning");
                    self.request_rescan();
                }
                for p in paths {
                    if !p.starts_with(&self.data_dir) && !p.starts_with(&self.paths.root) {
                        self.dirty.insert(p);
                        self.last_fs = Instant::now();
                    }
                }
                if self.dirty.len() > DIRTY_MAX {
                    log::info!("index: {} changed paths pending, rescanning instead", self.dirty.len());
                    self.dirty = HashSet::new();
                    self.request_rescan();
                }
            }
            Ctl::SettingsChanged => {
                let s = Settings::load(&self.paths.settings());
                if s.languages != self.settings.languages {
                    *self.inner.lang.write() = Arc::new(LangRegistry::new(&s.languages, &self.paths));
                    let _ = process::renormalize_names(&self.conn, &self.lang());
                    self.renorm = Some(0);
                }
                let image_search = s.image_search_enabled();
                if self.image_search && !image_search {
                    match process::retry_busy(|| Ok(process::clear_image_vectors(&self.conn)?)) {
                        Ok(n) => log::info!("image search off: {n} picture vector(s) removed"),
                        Err(e) => log::warn!("clear picture vectors: {e:#}"),
                    }
                }
                self.image_search = image_search;
                self.settings = s;
                self.embed_retry_at = None; // a model may have been configured
                self.image_retry_at = None;
            }
            Ctl::Reindex => {
                // Cloud-only files stay name-only (re-checked by the sync below).
                let _ = self.conn.execute("UPDATE files SET status = 'pending', error = NULL WHERE status != 'cloud'", []);
                self.need_sync = true;
                self.last_count = None;
            }
            Ctl::Wake => {}
        }
        self.status_dirty = true;
    }

    /// Full rescan soon (rate-limited: watcher errors can repeat).
    fn request_rescan(&mut self) {
        let now = Instant::now();
        let earliest = self.last_full_sync.map_or(now, |t| (t + RESCAN_MIN_GAP).max(now));
        self.rescan_at = Some(self.rescan_at.map_or(earliest, |t| t.min(earliest)));
    }

    /// Detect sleep/wake: re-create the watcher (network watches die across sleep) and check
    /// remote / offline roots after a short grace period.
    fn check_clock(&mut self) {
        let (pw, pm) = self.clock;
        let (wall, mono) = (SystemTime::now(), Instant::now());
        if slept(wall.duration_since(pw).ok(), mono - pm) {
            log::info!("index: woke from sleep, re-checking folders");
            self.rewatch = true;
            self.wake_check_at = Some(mono + WAKE_GRACE);
        }
        self.clock = (wall, mono);
    }

    /// Sleep after a piece of work (longer on battery).
    fn pace(&mut self, work: Duration) {
        let d = if self.battery.on_battery() { battery_pause(work) } else { gentle_pause(work) };
        if !d.is_zero() {
            std::thread::sleep(d);
        }
    }

    fn drain(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            self.handle(m);
        }
    }

    /// Wait for a message up to `d` (flushes status first).
    fn wait(&mut self, d: Duration) {
        self.flush_status(false);
        match self.rx.recv_timeout(d) {
            Ok(m) => self.handle(m),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => std::thread::sleep(d),
        }
    }

    fn run(mut self) {
        power::lower_thread_priority();
        let mut watcher: Option<notify::RecommendedWatcher> = None;
        loop {
            self.drain();
            crate::search::vectors::evict_idle();
            self.check_clock();
            if self.rewatch {
                drop(watcher.take());
                watcher = self.make_watcher();
                self.rewatch = false;
            }
            let _keep = &watcher;

            let paused = self.inner.paused.load(Ordering::Relaxed)
                || (self.settings.pause_on_battery && self.battery.on_battery());
            if paused {
                self.set_state(IndexState::Paused, None, None);
                self.wait(Duration::from_secs(5));
                continue;
            }
            if self.rescan_at.is_some_and(|t| Instant::now() >= t) {
                self.rescan_at = None;
                self.need_sync = true;
            }
            if self.need_sync {
                self.need_sync = false;
                self.dirty.clear();
                self.reconcile.clear();
                self.set_state(IndexState::Scanning, None, None);
                self.flush_status(true);
                if let Err(e) = self.full_sync() {
                    log::warn!("index sync failed: {e:#}");
                }
                self.last_full_sync = Some(Instant::now());
                self.last_count = None;
                continue;
            }
            if self.dirty.is_empty() {
                self.first_dirty = None;
            } else if self.first_dirty.is_none() {
                self.first_dirty = Some(Instant::now());
            }
            if dirty_due(self.dirty.is_empty(), self.last_fs.elapsed(), self.first_dirty.map(|t| t.elapsed())) {
                let dirty: Vec<PathBuf> = std::mem::take(&mut self.dirty).into_iter().collect();
                if let Err(e) = self.sync_paths(dirty) {
                    log::warn!("index update failed: {e:#}");
                }
                self.last_count = None;
                continue;
            }
            self.schedule();
            if let Some(id) = self.reconcile.pop() {
                if let Err(e) = self.reconcile_root(id, true) {
                    log::warn!("index reconcile failed: {e:#}");
                }
                self.last_count = None;
                continue;
            }
            match process::next_pending_batch(&self.conn, TEXT_BATCH) {
                Ok(batch) if !batch.is_empty() => {
                    self.set_state(IndexState::Indexing, Some(batch[0].name.clone()), None);
                    self.flush_status(false);
                    let t = Instant::now();
                    self.index_text_batch(batch);
                    self.status_dirty = true;
                    self.pace(t.elapsed());
                    continue;
                }
                Ok(_) => {}
                Err(e) => log::warn!("index queue: {e}"),
            }
            if let Some(after) = self.renorm {
                let lang = self.lang();
                let t = Instant::now();
                self.renorm = process::renormalize_batch(&self.conn, &lang, after, 500).unwrap_or(None);
                self.pace(t.elapsed());
                continue;
            }
            let t = Instant::now();
            if self.embed_step() {
                self.status_dirty = true;
                self.pace(t.elapsed());
                continue;
            }
            // Pictures after text: text search is useful sooner, pictures are slower.
            let t = Instant::now();
            if self.image_step() {
                self.status_dirty = true;
                self.pace(t.elapsed());
                continue;
            }
            let state = if self.embed_retry_at.is_some() { IndexState::WaitingModel } else { IndexState::Idle };
            let msg = self.embed_error.clone();
            self.set_state(state, None, msg);
            let d = if self.dirty.is_empty() { Duration::from_secs(1) } else { Duration::from_millis(300) };
            self.wait(d);
        }
    }

    fn make_watcher(&mut self) -> Option<notify::RecommendedWatcher> {
        use notify::{EventKind, RecursiveMode, Watcher};
        self.unwatched.clear();
        let roots = enabled_roots(&self.conn).ok()?;
        if roots.is_empty() {
            return None;
        }
        let tx = self.tx.clone();
        let inner = self.inner.clone();
        let w = notify::recommended_watcher(move |res: notify::Result<notify::Event>| {
            let paths = match res {
                Ok(ev) if matches!(ev.kind, EventKind::Access(_)) => return,
                Ok(ev) if ev.need_rescan() => None,
                Ok(ev) if ev.paths.is_empty() => return,
                Ok(ev) => Some(ev.paths),
                Err(e) => {
                    // Watch broke (folder gone, share disconnected, queue overflow): reconcile.
                    log::info!("index watcher: {e}");
                    None
                }
            };
            if inner.fs.lock().push(paths) {
                let _ = tx.send(Ctl::FsQueued);
            }
        });
        let mut w = match w {
            Ok(w) => w,
            Err(e) => {
                log::warn!("no file watcher ({e}); folders are checked periodically");
                self.unwatched.extend(roots.iter().map(|(id, _)| *id));
                return None;
            }
        };
        for (id, r) in roots {
            if let Err(e) = w.watch(Path::new(&r), RecursiveMode::Recursive) {
                // e.g. a network drive or an unplugged disk: fall back to polling.
                log::warn!("can't watch {r}: {e}; checking it periodically instead");
                self.unwatched.insert(id);
            }
        }
        Some(w)
    }

    /// Offline polling, retry of locked files and the periodic safety reconcile.
    fn schedule(&mut self) {
        let now = Instant::now();
        let wake = self.wake_check_at.is_some_and(|t| now >= t);
        if !wake && now.duration_since(self.last_schedule) < SCHEDULE_EVERY {
            return;
        }
        self.last_schedule = now;
        if wake {
            self.wake_check_at = None;
        }
        if now.duration_since(self.last_locked_retry) >= LOCKED_RETRY {
            self.last_locked_retry = now;
            let _ = process::retry_locked(&self.conn);
        }
        let Ok(roots) = root_freshness(&self.conn) else { return };
        let poll_offline = wake || now.duration_since(self.last_offline_poll) >= OFFLINE_POLL;
        if poll_offline {
            self.last_offline_poll = now;
        }
        let mut on_battery: Option<bool> = None; // asked only when a reconcile is due
        let wall = chrono::Utc::now();
        for r in roots {
            if self.reconcile.contains(&r.id) {
                continue;
            }
            let path = Path::new(&r.path);
            if r.offline {
                if poll_offline && path.is_dir() {
                    log::info!("index: {} is reachable again", r.path);
                    let _ = scan::set_root_offline(&self.conn, r.id, false);
                    self.rewatch = true;
                    self.reconcile.push(r.id);
                    self.status_dirty = true;
                }
                continue;
            }
            let remote = self.unwatched.contains(&r.id) || scan::likely_remote(path);
            let due = (wake && remote)
                || (reconcile_due(r.last_sync.as_deref(), reconcile_interval(remote), wall)
                    && !*on_battery.get_or_insert_with(|| self.battery.on_battery()));
            if due {
                if remote {
                    self.rewatch = true; // revive a watch the OS may have dropped silently
                }
                self.reconcile.push(r.id);
            }
        }
    }

    /// Stat-only walk of one root (diff by size + mtime). `gentle` paces the walk.
    fn reconcile_root(&mut self, id: i64, gentle: bool) -> anyhow::Result<()> {
        let Some(root) = self
            .conn
            .query_row("SELECT path FROM roots WHERE id = ?1 AND enabled = 1", [id], |r| r.get::<_, String>(0))
            .optional()?
        else {
            return Ok(());
        };
        let lang = self.lang();
        let root = PathBuf::from(root);
        let inner = self.inner.clone();
        let stop = move || {
            if gentle {
                std::thread::sleep(Duration::from_millis(2)); // ≈ every 256 entries
            }
            inner.paused.load(Ordering::Relaxed)
        };
        let stats = scan::sync_scope(&self.conn, &lang, id, &root, &root, &self.data_dir, &stop)?;
        self.after_sync(id, &root, stats);
        Ok(())
    }

    /// Record the outcome of a complete walk of a root.
    fn after_sync(&mut self, id: i64, root: &Path, stats: scan::SyncStats) {
        if stats.interrupted {
            if !self.reconcile.contains(&id) {
                self.reconcile.push(id);
            }
            return;
        }
        if stats.offline {
            if process::retry_busy(|| Ok(scan::set_root_offline(&self.conn, id, true)?)).unwrap_or(false) {
                log::info!("index: {} is not reachable; keeping its index", root.display());
                self.status_dirty = true;
            }
        } else if !self.stop_flag() {
            let _ = process::retry_busy(|| Ok(scan::set_root_synced(&self.conn, id)?));
            self.status_dirty = true;
        }
        if stats != scan::SyncStats::default() {
            log::info!("index sync {}: {stats:?}", root.display());
        }
    }

    fn stop_flag(&self) -> bool {
        // A newer full-sync request or pause makes the current walk pointless.
        self.inner.paused.load(Ordering::Relaxed)
    }

    /// Reconcile every enabled root (start, rescan after watcher overflow / wake).
    fn full_sync(&mut self) -> anyhow::Result<()> {
        for (id, _) in enabled_roots(&self.conn)? {
            self.reconcile_root(id, false)?;
            self.drain();
        }
        Ok(())
    }

    fn sync_paths(&mut self, dirty: Vec<PathBuf>) -> anyhow::Result<()> {
        let lang = self.lang();
        let roots: Vec<(i64, PathBuf)> = enabled_roots(&self.conn)?.into_iter().map(|(i, p)| (i, PathBuf::from(p))).collect();
        let groups = group_dirty(&roots, dirty);
        for (id, root, scopes) in groups {
            let stop = || self.stop_flag();
            let stats = scan::sync_scopes(&self.conn, &lang, id, &root, &scopes, &self.data_dir, &stop)?;
            if stats.offline || stats.interrupted {
                self.after_sync(id, &root, stats);
            }
        }
        Ok(())
    }

    /// Text phase for up to [`TEXT_BATCH`] pending files: extract each (CPU, no transaction),
    /// then store all of them in one IMMEDIATE transaction (per-file savepoints keep errors
    /// isolated). A busy database leaves the files pending for the next round.
    fn index_text_batch(&mut self, batch: Vec<process::Pending>) {
        let lang = self.lang();
        let started = Instant::now();
        let mut items: Vec<(process::Pending, process::Prepared)> = Vec::new();
        let mut chunks_total = 0usize;
        let mut lost_roots: HashSet<i64> = HashSet::new();
        for p in batch {
            if lost_roots.contains(&p.root_id) {
                continue; // stays pending until the folder is reachable again
            }
            if !items.is_empty() && (started.elapsed() >= TEXT_BATCH_WORK || chunks_total >= TEXT_BATCH_CHUNKS || self.stop_flag()) {
                break; // the rest stays pending for the next round
            }
            let path = PathBuf::from(&p.path);
            // The file may have changed since it was queued: re-check before reading.
            match scan::checked_metadata(Path::new(&p.root), &path) {
                Ok(md) if md.len() as i64 == p.size && scan::mtime_ms(&md) == p.mtime => {
                    if scan::is_cloud_only(&md) {
                        // Reading would download it: keep it findable by name only.
                        let _ = process::retry_busy(|| Ok(process::set_status(&self.conn, p.id, "cloud")?));
                        continue;
                    }
                    if let Err(e) = std::fs::File::open(&path) {
                        if process::is_lock_error(&e) {
                            let _ = process::retry_busy(|| Ok(process::set_status(&self.conn, p.id, "locked")?));
                            continue;
                        }
                    }
                }
                Ok(_) => {
                    self.dirty.insert(path);
                    self.last_fs = Instant::now() - DEBOUNCE;
                    let _ = self.conn.execute("UPDATE files SET status = 'error', error = 'changed while reading' WHERE id = ?1 AND status = 'pending'", [p.id]);
                    continue;
                }
                Err(_) if !Path::new(&p.root).is_dir() => {
                    // The whole folder is unreachable (drive unplugged, VPN off): keep its
                    // index; its files stay pending until it is back.
                    self.after_sync(p.root_id, Path::new(&p.root), scan::SyncStats { offline: true, ..Default::default() });
                    lost_roots.insert(p.root_id);
                    continue;
                }
                Err(_) => {
                    let _ = process::retry_busy(|| Ok(scan::delete_file(&self.conn, p.id)?));
                    continue;
                }
            }
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| process::prepare(&lang, &path)));
            let prepared = match result {
                Ok(Ok(chunks)) => {
                    chunks_total += chunks.len();
                    process::Prepared::Chunks(chunks)
                }
                Ok(Err(e)) if process::chain_is_lock_error(&e) => {
                    let _ = process::retry_busy(|| Ok(process::set_status(&self.conn, p.id, "locked")?));
                    continue;
                }
                Ok(Err(_)) if !Path::new(&p.root).is_dir() => {
                    // Lost the drive while reading: not the file's fault.
                    self.after_sync(p.root_id, Path::new(&p.root), scan::SyncStats { offline: true, ..Default::default() });
                    lost_roots.insert(p.root_id);
                    continue;
                }
                Ok(Err(e)) => process::Prepared::Failed(format!("{e:#}")),
                Err(_) => process::Prepared::Failed("This file couldn’t be read.".into()),
            };
            items.push((p, prepared));
        }
        if items.is_empty() {
            return;
        }
        if let Err(e) = process::retry_busy(|| process::commit_text_batch(&self.conn, &items)) {
            if process::is_busy(&e) {
                // Another connection holds the write lock: keep the files pending, try later.
                log::warn!("index: database busy, {} file(s) stay pending", items.len());
                return;
            }
            // Unexpected failure of the batch as a whole: isolate per file.
            log::warn!("index batch failed ({e:#}); committing files one by one");
            for (p, prep) in &items {
                let res = match prep {
                    process::Prepared::Chunks(chunks) => process::retry_busy(|| process::commit_text(&self.conn, p, chunks)).map(|_| ()),
                    process::Prepared::Failed(m) => process::mark_error(&self.conn, p.id, m).map_err(Into::into),
                };
                if let Err(e) = res {
                    if !process::is_busy(&e) {
                        log::warn!("index {}: {e:#}", p.path);
                        let _ = process::mark_error(&self.conn, p.id, &format!("{e:#}"));
                    }
                }
            }
        }
    }

    /// One embedding batch. Returns true if work was done.
    fn embed_step(&mut self) -> bool {
        let Some(fp) = self.llm.embed_fingerprint() else {
            self.embed_retry_at = None;
            self.embed_error = None;
            return false;
        };
        if self.meta.embed_fingerprint.as_deref() != Some(fp.as_str()) {
            if let Err(e) = process::reset_embeddings(&self.conn, &fp) {
                log::warn!("reset embeddings: {e}");
                return false;
            }
            self.meta.embed_fingerprint = Some(fp.clone());
            if let Ok(b) = serde_json::to_vec(&self.meta) {
                let _ = std::fs::write(meta_path(&self.paths), b);
            }
        }
        if self.embed_retry_at.is_some_and(|t| Instant::now() < t) {
            return false;
        }
        let batch = match process::next_embed_batch(&self.conn, EMBED_BATCH) {
            Ok(Some(b)) => b,
            Ok(None) => {
                self.embed_retry_at = None;
                self.embed_error = None;
                return false;
            }
            Err(e) => {
                log::warn!("embed queue: {e}");
                return false;
            }
        };
        let name = self.conn
            .query_row("SELECT name FROM files WHERE id = ?1", [batch.file_id], |r| r.get::<_, String>(0))
            .ok();
        self.set_state(IndexState::Indexing, name, None);
        self.flush_status(false);
        let title = Some(batch.title.clone());
        let items: Vec<(Option<String>, String)> = batch.chunks.iter().map(|(_, t)| (title.clone(), t.clone())).collect();
        let llm = self.llm.clone();
        let res = tauri::async_runtime::block_on(async move { llm.embed_documents(&items).await });
        let stored: Vec<(i64, Option<Vec<f32>>)> = match res {
            Ok(vecs) if vecs.len() == batch.chunks.len() => {
                batch.chunks.iter().map(|(id, _)| *id).zip(vecs.into_iter().map(Some)).collect()
            }
            other => {
                // Try one by one: if nothing works the model is unavailable → wait and retry later.
                let first_err = match other {
                    Err(e) => format!("{e:#}"),
                    Ok(_) => "unexpected number of vectors".into(),
                };
                let mut out = Vec::new();
                let mut any_ok = false;
                for (id, text) in &batch.chunks {
                    let llm = self.llm.clone();
                    let item = vec![(title.clone(), text.clone())];
                    match tauri::async_runtime::block_on(async move { llm.embed_documents(&item).await }) {
                        Ok(mut v) if v.len() == 1 => {
                            any_ok = true;
                            out.push((*id, Some(v.remove(0))));
                        }
                        _ => out.push((*id, None)),
                    }
                }
                if !any_ok {
                    log::info!("embedding unavailable: {first_err}");
                    self.embed_retry_at = Some(Instant::now() + EMBED_RETRY);
                    self.embed_error = Some("Waiting for the search model to be ready.".into());
                    return false;
                }
                out
            }
        };
        if let Err(e) = process::store_embeddings(&self.conn, &fp, &stored) {
            log::warn!("store embeddings: {e}");
        }
        self.embed_retry_at = None;
        self.embed_error = None;
        true
    }

    /// One batch of pictures for image search: read (never cloud-only files), downscale to
    /// JPEG, embed, store. Returns true if work was done.
    fn image_step(&mut self) -> bool {
        if !self.image_search || self.image_retry_at.is_some_and(|t| Instant::now() < t) {
            return false;
        }
        // Vectors must belong to the current model (embed_step resets them on a model change).
        let Some(fp) = self.llm.embed_fingerprint() else { return false };
        if self.meta.embed_fingerprint.as_deref() != Some(fp.as_str()) || !self.llm.image_search_ready() {
            return false;
        }
        let batch = match process::next_image_batch(&self.conn, IMAGE_BATCH) {
            Ok(b) if !b.is_empty() => b,
            Ok(_) => return false,
            Err(e) => {
                log::warn!("picture queue: {e}");
                return false;
            }
        };
        let name = Path::new(&batch[0].path).file_name().map(|n| n.to_string_lossy().into_owned());
        self.set_state(IndexState::Indexing, name, None);
        self.flush_status(false);
        let mut failed: Vec<(i64, Option<Vec<f32>>)> = Vec::new();
        let mut ready: Vec<(i64, Vec<u8>)> = Vec::new();
        for p in &batch {
            let path = PathBuf::from(&p.path);
            match scan::checked_metadata(Path::new(&p.root), &path) {
                Ok(md) if md.len() as i64 == p.size && scan::mtime_ms(&md) == p.mtime => {
                    if scan::is_cloud_only(&md) {
                        // Made cloud-only after it was read: reading would download it. The
                        // file is re-read when it is downloaded again (status 'cloud').
                        let _ = process::retry_busy(|| Ok(process::set_status(&self.conn, p.file_id, "cloud")?));
                        continue;
                    }
                }
                _ => {
                    // Changed or gone since it was read: let the sync re-queue it.
                    self.dirty.insert(path);
                    self.last_fs = Instant::now() - DEBOUNCE;
                    continue;
                }
            }
            let min_side = if p.entry.is_some() { crate::imaging::MIN_DOC_SIDE } else { crate::imaging::MIN_SIDE };
            let jpeg = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                crate::imaging::read_picture(&path, p.entry.as_deref())
                    .and_then(|b| crate::imaging::to_jpeg(&b, crate::imaging::EMBED_MAX_SIDE, min_side))
            }));
            match jpeg {
                Ok(Ok(j)) => ready.push((p.chunk_id, j)),
                Ok(Err(e)) => {
                    log::info!("picture {} skipped: {e:#}", p.path);
                    failed.push((p.chunk_id, None));
                }
                Err(_) => failed.push((p.chunk_id, None)),
            }
        }
        let mut stored = failed;
        if !ready.is_empty() {
            let jpegs: Vec<Vec<u8>> = ready.iter().map(|(_, j)| j.clone()).collect();
            let llm = self.llm.clone();
            match tauri::async_runtime::block_on(async move { llm.embed_images(&jpegs).await }) {
                Ok(vecs) if vecs.len() == ready.len() => {
                    stored.extend(ready.iter().map(|(id, _)| *id).zip(vecs.into_iter().map(Some)));
                }
                other => {
                    let err = match other {
                        Err(e) => format!("{e:#}"),
                        Ok(_) => "unexpected number of vectors".into(),
                    };
                    if err.starts_with("AI engine error") && ready.len() == 1 {
                        // The engine refused this one picture: don't retry it forever.
                        stored.push((ready[0].0, None));
                    } else if err.starts_with("AI engine error") {
                        // Find the picture(s) it refuses one by one.
                        for (id, j) in &ready {
                            let llm = self.llm.clone();
                            let one = vec![j.clone()];
                            let v = tauri::async_runtime::block_on(async move { llm.embed_images(&one).await });
                            stored.push((*id, v.ok().and_then(|mut v| (v.len() == 1).then(|| v.remove(0)))));
                        }
                    } else {
                        log::info!("picture embedding unavailable: {err}");
                        self.image_retry_at = Some(Instant::now() + EMBED_RETRY);
                    }
                }
            }
        }
        if !stored.is_empty() {
            if let Err(e) = process::retry_busy(|| Ok(process::store_embeddings(&self.conn, &fp, &stored)?)) {
                log::warn!("store picture embeddings: {e:#}");
            }
        }
        true
    }

    fn set_state(&mut self, state: IndexState, current: Option<String>, message: Option<String>) {
        let mut s = self.inner.status.write();
        if s.state != state || s.current != current || s.message != message {
            s.state = state;
            s.current = current;
            s.message = message;
            self.status_dirty = true;
        }
    }

    fn refresh_counts(&mut self) {
        if self.last_count.is_some() && !self.status_dirty {
            return;
        }
        if self.last_count.is_some_and(|t| t.elapsed() < COUNT_EVERY) {
            return;
        }
        self.last_count = Some(Instant::now());
        let fp = self.llm.embed_fingerprint();
        let counts = status_counts(&self.conn);
        let roots = self.conn.query_row(
            "SELECT coalesce(sum(offline), 0), min(CASE WHEN offline = 0 THEN last_sync END) FROM roots WHERE enabled = 1",
            [],
            |r| Ok((r.get::<_, i64>(0)?, r.get::<_, Option<String>>(1)?)),
        );
        let images = if fp.is_some() && self.image_search && self.image_retry_at.is_none() && self.llm.image_search_ready() {
            process::pending_image_count(&self.conn).unwrap_or(0)
        } else {
            0
        };
        if let (Ok((total, pending, text, embedded, cloud)), Ok((offline, last_synced))) = (counts, roots) {
            let queued = pending + if fp.is_some() && self.embed_retry_at.is_none() { text } else { 0 };
            let mut s = self.inner.status.write();
            let semantic = fp.is_some() && embedded > 0;
            if s.total != total as u64
                || s.queued != queued as u64
                || s.semantic_ready != semantic
                || s.cloud_only != cloud as u64
                || s.offline_roots != offline as u64
                || s.last_synced != last_synced
                || s.images_queued != images as u64
            {
                s.total = total as u64;
                s.queued = queued as u64;
                s.done = (total - queued).max(0) as u64;
                s.semantic_ready = semantic;
                s.cloud_only = cloud as u64;
                s.offline_roots = offline as u64;
                s.last_synced = last_synced;
                s.images_queued = images as u64;
                self.status_dirty = true;
            }
        }
    }

    /// Emit "index-status" (≤ 4/s; state changes go out immediately).
    fn flush_status(&mut self, force_counts: bool) {
        if force_counts {
            self.last_count = None;
        }
        self.refresh_counts();
        if !self.status_dirty {
            return;
        }
        let status = self.inner.status.read().clone();
        let state_changed = self.emitted_state != Some(status.state);
        if !state_changed && self.last_emit.elapsed() < EMIT_EVERY {
            return;
        }
        if let Some(app) = &self.app {
            use tauri::Emitter;
            let _ = app.emit("index-status", &status);
        }
        self.emitted_state = Some(status.state);
        self.last_emit = Instant::now();
        self.status_dirty = false;
    }
}

fn meta_path(paths: &DataPaths) -> PathBuf {
    paths.root.join("index-meta.json")
}

pub(crate) struct RootFreshness {
    pub id: i64,
    pub path: String,
    pub offline: bool,
    pub last_sync: Option<String>,
}

pub(crate) fn root_freshness(conn: &rusqlite::Connection) -> rusqlite::Result<Vec<RootFreshness>> {
    conn.prepare("SELECT id, path, offline, last_sync FROM roots WHERE enabled = 1")?
        .query_map([], |r| Ok(RootFreshness { id: r.get(0)?, path: r.get(1)?, offline: r.get::<_, i64>(2)? != 0, last_sync: r.get(3)? }))?
        .collect()
}

/// Watcher paths → per root, the scopes to re-walk (most specific root wins; a changed folder
/// covers changes inside it; excluded paths are dropped).
pub(crate) fn group_dirty(roots: &[(i64, PathBuf)], mut dirty: Vec<PathBuf>) -> Vec<(i64, PathBuf, Vec<PathBuf>)> {
    dirty.sort_by_key(|p| p.components().count());
    let mut groups: HashMap<i64, (PathBuf, Vec<PathBuf>)> = HashMap::new();
    for p in dirty {
        let Some((id, root)) = roots.iter().filter(|(_, r)| p.starts_with(r)).max_by_key(|(_, r)| r.as_os_str().len()) else {
            continue;
        };
        if p != *root && scan::excluded_under(root, &p) {
            continue;
        }
        let g = groups.entry(*id).or_insert_with(|| (root.clone(), Vec::new()));
        if g.1.iter().any(|s| p.starts_with(s)) {
            continue;
        }
        g.1.push(p);
    }
    let mut out: Vec<_> = groups.into_iter().map(|(id, (root, scopes))| (id, root, scopes)).collect();
    out.sort_by_key(|g| g.0);
    out
}

/// (total, pending, text, embedded, cloud) over the files of enabled roots; pending files of
/// offline roots can't be read now and are not counted as pending.
///
/// Runs about once a second while indexing, so it avoids reading the `files` table: the
/// per-status totals come from the covering `files_status` index (≈ 2 MB at 100k files instead
/// of a 30 MB table scan joined with `roots`, ~7× faster); the rare disabled / offline roots are
/// then subtracted through the `files_root` index.
pub(crate) fn status_counts(conn: &rusqlite::Connection) -> rusqlite::Result<(i64, i64, i64, i64, i64)> {
    fn add(acc: &mut [i64; 5], status: &str, n: i64, pending: bool) {
        acc[0] += n;
        match status {
            "pending" if pending => acc[1] += n,
            "text" => acc[2] += n,
            "embedded" => acc[3] += n,
            "cloud" => acc[4] += n,
            _ => {}
        }
    }
    let mut acc = [0i64; 5];
    let mut st = conn.prepare_cached("SELECT status, count(*) FROM files GROUP BY status")?;
    let mut rows = st.query([])?;
    while let Some(r) = rows.next()? {
        add(&mut acc, r.get_ref(0)?.as_str()?, r.get(1)?, true);
    }
    let excluded: Vec<(i64, bool)> = conn
        .prepare_cached("SELECT id, enabled = 0 FROM roots WHERE enabled = 0 OR offline != 0")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<Result<_, _>>()?;
    let mut per_root = conn.prepare_cached("SELECT status, count(*) FROM files WHERE root_id = ?1 GROUP BY status")?;
    for (id, disabled) in excluded {
        let mut minus = [0i64; 5];
        let mut rows = per_root.query([id])?;
        while let Some(r) = rows.next()? {
            let status = r.get_ref(0)?.as_str()?;
            let n: i64 = r.get(1)?;
            if disabled {
                add(&mut minus, status, n, true);
            } else if status == "pending" {
                minus[1] += n; // offline: still counted in the total, just not queued
            }
        }
        for (a, m) in acc.iter_mut().zip(minus) {
            *a -= m;
        }
    }
    Ok((acc[0], acc[1], acc[2], acc[3], acc[4]))
}

pub(crate) fn enabled_roots(conn: &rusqlite::Connection) -> rusqlite::Result<Vec<(i64, String)>> {
    conn.prepare("SELECT id, path FROM roots WHERE enabled = 1")?
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect()
}

#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
mod pause_tests {
    use super::*;
    #[test]
    fn adaptive_pause() {
        assert_eq!(gentle_pause(Duration::from_micros(300)), Duration::ZERO);
        assert_eq!(gentle_pause(Duration::from_millis(4)), Duration::from_millis(4));
        assert_eq!(gentle_pause(Duration::from_secs(2)), GENTLE);
        assert_eq!(battery_pause(Duration::from_micros(300)), Duration::ZERO);
        assert_eq!(battery_pause(Duration::from_millis(4)), Duration::from_millis(12));
        assert_eq!(battery_pause(Duration::from_secs(2)), GENTLE * 4);
    }

    #[test]
    fn dirty_paths_debounced_but_not_starved() {
        let s = Duration::from_secs;
        assert!(!dirty_due(true, s(10), Some(s(100))));
        assert!(!dirty_due(false, Duration::from_millis(500), Some(s(5))));
        assert!(dirty_due(false, DEBOUNCE, Some(DEBOUNCE)));
        // Changes keep coming (never 2 s of quiet): handled after 30 s anyway.
        assert!(dirty_due(false, Duration::from_millis(500), Some(DIRTY_MAX_WAIT)));
    }

    #[test]
    fn fs_queue_coalesces_and_bounds() {
        let p = |s: &str| PathBuf::from(s);
        let mut q = FsQueue::default();
        assert!(q.push(Some(vec![p("/a"), p("/b")])), "first change wakes the worker");
        assert!(!q.push(Some(vec![p("/a")])), "later ones don't");
        assert_eq!(q.paths.len(), 2);
        let big: Vec<PathBuf> = (0..=DIRTY_MAX).map(|i| p(&format!("/f{i}"))).collect();
        assert!(!q.push(Some(big)));
        assert!(q.overflow && q.paths.is_empty(), "too many: rescan instead");
        assert!(!q.push(Some(vec![p("/c")])));
        assert!(q.paths.is_empty());
        let mut q = FsQueue::default();
        assert!(q.push(None));
        assert!(q.overflow);
        assert!(!q.push(None));
    }
}
