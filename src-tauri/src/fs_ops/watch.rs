use crate::error::CmdResult;
use anyhow::Context;
use notify::{Event, EventKind, RecommendedWatcher, RecursiveMode, Watcher};
use once_cell::sync::Lazy;
use parking_lot::{Condvar, Mutex};
use serde::Serialize;
use std::collections::{BTreeSet, HashMap};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tauri::Emitter;

const DEBOUNCE: Duration = Duration::from_millis(300);
static WATCH: Lazy<Mutex<Option<TreeWatch>>> = Lazy::new(|| Mutex::new(None));

#[derive(Clone, Serialize)]
struct FsChanged {
    paths: Vec<String>,
}

#[derive(Default)]
struct Pending {
    paths: BTreeSet<String>,
    deadline: Option<Instant>,
    stopped: bool,
}

#[derive(Default)]
struct Queue {
    pending: Mutex<Pending>,
    ready: Condvar,
}

struct TreeWatch {
    _watcher: RecommendedWatcher,
    queue: Arc<Queue>,
}

impl Drop for TreeWatch {
    fn drop(&mut self) {
        self.queue.pending.lock().stopped = true;
        self.queue.ready.notify_one();
    }
}

fn emit_changes(app: tauri::AppHandle, queue: Arc<Queue>) {
    let mut pending = queue.pending.lock();
    while !pending.stopped {
        match pending.deadline {
            None => queue.ready.wait(&mut pending),
            Some(deadline) if deadline > Instant::now() => {
                queue.ready.wait_until(&mut pending, deadline);
            }
            Some(_) => {
                let paths = std::mem::take(&mut pending.paths).into_iter().collect();
                pending.deadline = None;
                drop(pending);
                let _ = app.emit("fs-changed", FsChanged { paths });
                pending = queue.pending.lock();
            }
        }
    }
}

#[tauri::command(async)]
pub fn watch_paths(app: tauri::AppHandle, paths: Vec<String>) -> CmdResult<()> {
    let mut active = WATCH.lock();
    if paths.is_empty() {
        *active = None;
        return Ok(());
    }

    let mut dirs = HashMap::<PathBuf, BTreeSet<String>>::new();
    for path in paths {
        let dir =
            std::fs::canonicalize(&path).with_context(|| format!("Could not watch {path}."))?;
        dirs.entry(dir).or_default().insert(path);
    }
    let dirs = Arc::new(dirs);
    let queue = Arc::new(Queue::default());
    let event_queue = Arc::clone(&queue);
    let watched = Arc::clone(&dirs);
    let mut watcher = notify::recommended_watcher(move |result: notify::Result<Event>| {
        let mut pending = event_queue.pending.lock();
        if pending.stopped {
            return;
        }
        match result {
            Ok(event) if !event.need_rescan() => {
                if matches!(event.kind, EventKind::Access(_)) {
                    return;
                }
                let mut relevant = false;
                for path in &event.paths {
                    for key in path.parent().into_iter().chain([path.as_path()]) {
                        if let Some(names) = watched.get(key) {
                            pending.paths.extend(names.iter().cloned());
                            relevant = true;
                        }
                    }
                }
                if !relevant {
                    return;
                }
            }
            _ => pending.paths.extend(watched.values().flatten().cloned()),
        }
        pending.deadline = Some(Instant::now() + DEBOUNCE);
        event_queue.ready.notify_one();
    })
    .context("Could not start watching these folders.")?;
    for dir in dirs.keys() {
        watcher
            .watch(dir, RecursiveMode::NonRecursive)
            .with_context(|| format!("Could not watch {}.", dir.display()))?;
    }
    let worker_queue = Arc::clone(&queue);
    std::thread::Builder::new()
        .name("file-tree-watch".into())
        .spawn(move || emit_changes(app, worker_queue))?;
    *active = Some(TreeWatch {
        _watcher: watcher,
        queue,
    });
    Ok(())
}
