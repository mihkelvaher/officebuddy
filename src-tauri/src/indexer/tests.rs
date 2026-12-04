use super::commands::{add_root, list_roots, remove_root, AddOutcome};
use super::{process, scan};
use crate::lang::LangRegistry;
use crate::paths::DataPaths;
use crate::search::{keyword_search_conn, SearchQuery};
use std::path::{Path, PathBuf};

pub(crate) struct Fixture {
    pub dir: PathBuf,
    pub data: PathBuf,
    pub db: crate::db::Db,
    pub lang: LangRegistry,
}

impl Fixture {
    pub fn new() -> Self {
        let dir = std::env::temp_dir().join(format!("ob-idx-{}", uuid::Uuid::new_v4()));
        let data = dir.join("officebuddy_data");
        std::fs::create_dir_all(&data).unwrap();
        let dir = scan::canonical(&dir).unwrap();
        let data = scan::canonical(&data).unwrap();
        let db = crate::db::open(&data.join("t.sqlite")).unwrap();
        let lang = LangRegistry::new(&["en".to_string()], &DataPaths { root: data.clone() });
        Self { dir, data, db, lang }
    }
    pub fn write(&self, rel: &str, text: &str) -> PathBuf {
        let p = self.dir.join(rel);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, text).unwrap();
        p
    }
    pub fn add(&self, rel: &str) -> i64 {
        let p = self.dir.join(rel);
        std::fs::create_dir_all(&p).unwrap();
        match add_root(&self.db.lock(), &p, &self.data).unwrap() {
            AddOutcome::Added(id) | AddOutcome::Existing(id) => id,
        }
    }
    pub fn sync(&self, root_id: i64, rel: &str) -> scan::SyncStats {
        let root = self.dir.join(rel);
        scan::sync_scope(&self.db.lock(), &self.lang, root_id, &root, &root, &self.data, &|| false).unwrap()
    }
    /// Run the text phase for everything pending (plain text files, no extract dependency).
    pub fn index_all(&self) {
        let conn = self.db.lock();
        while let Some(p) = process::next_pending(&conn).unwrap() {
            let text = std::fs::read_to_string(&p.path).unwrap_or_default();
            let chunks = process::prepare_chunks(&self.lang, vec![(text, Some(serde_json::json!({"chunk": 1})))]);
            assert!(process::commit_text(&conn, &p, &chunks).unwrap());
        }
    }
    pub fn search(&self, q: &str) -> Vec<crate::search::SearchHit> {
        keyword_search_conn(&self.db.lock(), &self.lang, &SearchQuery { text: q.into(), ..Default::default() }).unwrap()
    }
    fn count(&self, sql: &str) -> i64 {
        self.db.lock().query_row(sql, [], |r| r.get(0)).unwrap()
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

#[test]
fn sync_indexes_names_then_text() {
    let f = Fixture::new();
    f.write("docs/Budget Plan.txt", "The quarterly budget for marketing is approved.");
    f.write("docs/sub/notes.md", "Meeting notes about the office party.");
    f.write("docs/node_modules/x.txt", "should be skipped");
    f.write("docs/.hidden/y.txt", "should be skipped");
    f.write("docs/~$lock.txt", "lock file");
    f.write("docs/image.exe", "binary");
    let root = f.add("docs");
    let s = f.sync(root, "docs");
    assert_eq!(s.added, 2, "{s:?}");

    // File names are searchable before any text is read.
    let hits = f.search("budget");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].match_kind, "name");
    assert_eq!(hits[0].name, "Budget Plan.txt");
    // Folder words are part of the name row.
    assert_eq!(f.search("sub").len(), 1);

    f.index_all();
    assert_eq!(f.count("SELECT count(*) FROM files WHERE status = 'text'"), 2);
    let hits = f.search("party");
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].match_kind, "words");
    assert!(hits[0].snippet.contains("«party»"), "{}", hits[0].snippet);
    assert_eq!(hits[0].locator, Some(serde_json::json!({"chunk": 1})));
    // Stemming via the norm column: "approving" → "approv" matches "approved".
    let hits = f.search("approving");
    assert_eq!(hits.len(), 1, "{hits:?}");

    // Unchanged → no work; changed → re-queued; deleted → removed with its FTS rows.
    assert_eq!(f.sync(root, "docs"), scan::SyncStats::default());
    std::thread::sleep(std::time::Duration::from_millis(20));
    f.write("docs/sub/notes.md", "Meeting notes about the office picnic, much longer now.");
    std::fs::remove_file(f.dir.join("docs/Budget Plan.txt")).unwrap();
    let s = f.sync(root, "docs");
    assert_eq!((s.changed, s.removed), (1, 1), "{s:?}");
    assert!(f.search("party").is_empty());
    assert!(f.search("budget").is_empty());
    f.index_all();
    assert_eq!(f.search("picnic").len(), 1);
}

#[test]
fn sync_single_path_and_subfolder() {
    let f = Fixture::new();
    let root = f.add("r");
    let p = f.write("r/a/one.txt", "alpha");
    f.write("r/b/two.txt", "beta");
    let root_path = f.dir.join("r");
    let conn = f.db.lock();
    let s = scan::sync_scope(&conn, &f.lang, root, &root_path, &p, &f.data, &|| false).unwrap();
    assert_eq!(s.added, 1);
    // Removing a folder removes everything under it, but not siblings with the same prefix.
    let s = scan::sync_scope(&conn, &f.lang, root, &root_path, &root_path, &f.data, &|| false).unwrap();
    assert_eq!(s.added, 1);
    std::fs::remove_dir_all(f.dir.join("r/a")).unwrap();
    let s = scan::sync_scope(&conn, &f.lang, root, &root_path, &f.dir.join("r/a"), &f.data, &|| false).unwrap();
    assert_eq!(s.removed, 1);
    let n: i64 = conn.query_row("SELECT count(*) FROM files", [], |r| r.get(0)).unwrap();
    assert_eq!(n, 1);
}

#[test]
fn roots_nesting_and_removal() {
    let f = Fixture::new();
    let inner = f.add("p/child");
    f.write("p/child/x.txt", "xylophone");
    f.sync(inner, "p/child");
    // Adding a folder inside an indexed one just reports the existing root.
    std::fs::create_dir_all(f.dir.join("p/child/deeper")).unwrap();
    assert_eq!(
        add_root(&f.db.lock(), &f.dir.join("p/child/deeper"), &f.data).unwrap(),
        AddOutcome::Existing(inner)
    );
    // Adding the parent absorbs the child root and keeps its files.
    let parent = f.add("p");
    assert_ne!(parent, inner);
    let roots = list_roots(&f.db.lock()).unwrap();
    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0].files, 1);
    // The data folder can't be indexed.
    assert!(add_root(&f.db.lock(), &f.data, &f.data).is_err());
    assert!(add_root(&f.db.lock(), &f.dir.join("missing"), &f.data).is_err());

    f.index_all();
    assert_eq!(f.search("xylophone").len(), 1);
    remove_root(&f.db.lock(), parent).unwrap();
    assert!(f.search("xylophone").is_empty());
    assert_eq!(f.count("SELECT count(*) FROM files"), 0);
    assert_eq!(f.count("SELECT count(*) FROM chunks"), 0);
}

#[test]
fn embed_queue_and_fingerprint_reset() {
    let f = Fixture::new();
    let root = f.add("e");
    f.write("e/a.txt", "Some real words in a sentence here.");
    f.sync(root, "e");
    f.index_all();
    let conn = f.db.lock();
    // Digits-only chunk never gets queued for embedding.
    conn.execute(
        "INSERT INTO chunks (file_id, ord, text, embed_model) SELECT id, 9, '123 456', ?1 FROM files",
        [process::NO_PROSE],
    )
    .unwrap();
    let b = process::next_embed_batch(&conn, 8).unwrap().unwrap();
    assert_eq!(b.title, "a");
    assert_eq!(b.chunks.len(), 1);
    let v = vec![0.5f32; 4];
    process::store_embeddings(&conn, "m1", &[(b.chunks[0].0, Some(v))]).unwrap();
    assert!(process::next_embed_batch(&conn, 8).unwrap().is_none());
    let st: String = conn.query_row("SELECT status FROM files", [], |r| r.get(0)).unwrap();
    assert_eq!(st, "embedded");
    let m = crate::search::vectors::Matrix::load(&conn, "m1").unwrap();
    assert_eq!((m.len(), m.dims), (1, 4));
    // New model: vectors cleared, file re-queued, no-prose marker kept.
    assert_eq!(process::reset_embeddings(&conn, "m2").unwrap(), 1);
    assert!(process::next_embed_batch(&conn, 8).unwrap().is_some());
    let np: i64 = conn.query_row("SELECT count(*) FROM chunks WHERE embed_model = '-'", [], |r| r.get(0)).unwrap();
    assert_eq!(np, 1);
}

#[test]
fn renormalize_keeps_search_working() {
    let f = Fixture::new();
    let root = f.add("n");
    f.write("n/a.txt", "walking happily");
    for i in 0..4 {
        f.write(&format!("n/aruanne{i}.txt"), "x");
    }
    f.sync(root, "n");
    f.index_all();
    let conn = f.db.lock();
    let mut cur = Some(0);
    while let Some(after) = cur {
        cur = process::renormalize_batch(&conn, &f.lang, after, 1).unwrap();
    }
    // file-name rows are rebuilt in small transactions (not one long write lock)
    assert_eq!(process::renormalize_names_in(&conn, &f.lang, 2).unwrap(), 3);
    let names: i64 = conn.query_row("SELECT count(*) FROM chunks_fts WHERE rowid < 0", [], |r| r.get(0)).unwrap();
    assert_eq!(names, 5);
    process::renormalize_names(&conn, &f.lang).unwrap();
    drop(conn);
    assert_eq!(f.search("walked").len(), 1);
    assert_eq!(f.search("a.txt").len(), 1);
    assert_eq!(f.search("aruanne3").len(), 1);
}

#[test]
fn estimate_is_monotonic() {
    assert!(super::commands::estimate_seconds(10, 1_000_000) > super::commands::estimate_seconds(1, 1000));
    let _ = Path::new("");
}

#[test]
fn batch_commit_isolates_failures_and_waits_for_busy_db() {
    let f = Fixture::new();
    f.write("b/one.txt", "alpha words here");
    f.write("b/two.txt", "beta words here");
    f.write("b/three.txt", "gamma words here");
    let id = f.add("b");
    f.sync(id, "b");
    let conn = f.db.lock();
    let batch = process::next_pending_batch(&conn, 25).unwrap();
    assert_eq!(batch.len(), 3);
    let items: Vec<(process::Pending, process::Prepared)> = batch
        .into_iter()
        .map(|p| {
            let prep = if p.name == "two.txt" {
                process::Prepared::Failed("broken".into())
            } else {
                let text = std::fs::read_to_string(&p.path).unwrap();
                process::Prepared::Chunks(process::prepare_chunks(&f.lang, vec![(text, None)]))
            };
            (p, prep)
        })
        .collect();
    // Another connection holds the write lock for a moment: BEGIN IMMEDIATE waits/retries
    // instead of failing the files.
    let other = crate::db::open_secondary(&f.data.join("t.sqlite")).unwrap();
    other.execute_batch("PRAGMA busy_timeout=0; BEGIN IMMEDIATE;").unwrap();
    conn.execute_batch("PRAGMA busy_timeout=0").unwrap();
    let releaser = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(300));
        other.execute_batch("COMMIT").unwrap();
    });
    let stored = process::retry_busy(|| process::commit_text_batch(&conn, &items)).unwrap();
    releaser.join().unwrap();
    conn.execute_batch("PRAGMA busy_timeout=5000").unwrap();
    assert_eq!(stored.iter().filter(|s| **s).count(), 2);
    drop(conn);
    assert_eq!(f.count("SELECT count(*) FROM files WHERE status = 'text'"), 2);
    assert_eq!(f.count("SELECT count(*) FROM files WHERE status = 'error' AND error = 'broken'"), 1);
    assert_eq!(f.search("gamma").len(), 1);
    // busy errors are recognized
    let e: anyhow::Error = rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(5), None).into();
    assert!(process::is_busy(&e));
    assert!(!process::is_busy(&anyhow::anyhow!("other")));
}

// ───────────────────────── keeping the index fresh ─────────────────────────

fn status_of(f: &Fixture, name: &str) -> String {
    f.db.lock().query_row("SELECT status FROM files WHERE name = ?1", [name], |r| r.get(0)).unwrap()
}

#[test]
fn unreachable_root_keeps_its_index_and_resumes() {
    let f = Fixture::new();
    let id = f.add("drive/work");
    f.write("drive/work/a.txt", "offline aardvark");
    f.write("drive/work/b.txt", "second file");
    f.sync(id, "drive/work");
    f.index_all();
    assert_eq!(f.search("aardvark").len(), 1);
    // "Unplug" the drive: the root folder disappears.
    std::fs::rename(f.dir.join("drive"), f.dir.join("drive-away")).unwrap();
    let s = f.sync(id, "drive/work");
    assert!(s.offline, "{s:?}");
    assert_eq!(s.removed, 0);
    assert_eq!(f.count("SELECT count(*) FROM files"), 2);
    // The index (text included) is kept; search itself hides paths that don't exist right now.
    assert_eq!(f.count("SELECT count(*) FROM chunks"), 2);
    // Offline roots' pending files are not picked up for reading.
    {
        let conn = f.db.lock();
        assert!(scan::set_root_offline(&conn, id, true).unwrap());
        assert!(!scan::set_root_offline(&conn, id, true).unwrap(), "no change");
        conn.execute("UPDATE files SET status = 'pending'", []).unwrap();
        assert!(process::next_pending_batch(&conn, 10).unwrap().is_empty());
        assert_eq!(list_roots(&conn).unwrap()[0].offline, true);
    }
    // Back again: reconcile, flag cleared, last sync recorded.
    std::fs::rename(f.dir.join("drive-away"), f.dir.join("drive")).unwrap();
    let s = f.sync(id, "drive/work");
    assert!(!s.offline);
    let conn = f.db.lock();
    scan::set_root_synced(&conn, id).unwrap();
    let r = &list_roots(&conn).unwrap()[0];
    assert!(!r.offline && r.last_synced.is_some(), "{r:?}");
    assert_eq!(process::next_pending_batch(&conn, 10).unwrap().len(), 2);
}

#[cfg(unix)]
#[test]
fn unreadable_subfolder_is_not_treated_as_deleted() {
    use std::os::unix::fs::PermissionsExt;
    let f = Fixture::new();
    let id = f.add("u");
    f.write("u/open/a.txt", "visible");
    f.write("u/locked/b.txt", "hidden from us later");
    assert_eq!(f.sync(id, "u").added, 2);
    let locked = f.dir.join("u/locked");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
    let can_read = std::fs::read_dir(&locked).is_ok(); // running as root ignores permissions
    let s = f.sync(id, "u");
    std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
    if !can_read {
        assert_eq!(s.removed, 0, "{s:?}");
        assert_eq!(f.count("SELECT count(*) FROM files"), 2);
    }
}

#[test]
fn rename_and_move_keep_text_and_vectors() {
    let f = Fixture::new();
    let id = f.add("m");
    f.write("m/old name.txt", "Quarterly zebra report for the board.");
    f.write("m/a/moved.txt", "Giraffe inventory list for storage.");
    f.sync(id, "m");
    f.index_all();
    let emb = |f: &Fixture| f.count("SELECT count(*) FROM chunks WHERE embed_model = 'm1'");
    {
        let conn = f.db.lock();
        let ids: Vec<i64> = conn.prepare("SELECT id FROM chunks").unwrap().query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect();
        let items: Vec<(i64, Option<Vec<f32>>)> = ids.iter().map(|i| (*i, Some(vec![0.5f32; 4]))).collect();
        process::store_embeddings(&conn, "m1", &items).unwrap();
    }
    assert_eq!(emb(&f), 2);
    let chunk_ids = |f: &Fixture| -> Vec<i64> {
        f.db.lock().prepare("SELECT id FROM chunks ORDER BY id").unwrap().query_map([], |r| r.get(0)).unwrap().map(|r| r.unwrap()).collect()
    };
    let before = chunk_ids(&f);

    // Rename in place + move to another folder (same name), seen in one full walk.
    std::fs::rename(f.dir.join("m/old name.txt"), f.dir.join("m/new title.txt")).unwrap();
    std::fs::create_dir_all(f.dir.join("m/b")).unwrap();
    std::fs::rename(f.dir.join("m/a/moved.txt"), f.dir.join("m/b/moved.txt")).unwrap();
    let s = f.sync(id, "m");
    assert_eq!((s.moved, s.added, s.removed), (2, 0, 0), "{s:?}");
    assert_eq!(chunk_ids(&f), before, "chunks kept");
    assert_eq!(emb(&f), 2, "vectors kept");
    assert_eq!(f.count("SELECT count(*) FROM files WHERE status = 'pending'"), 0, "nothing re-read");
    // Name search uses the new name; content search still works; old name is gone.
    assert_eq!(f.search("title").len(), 1);
    assert!(f.search("old").is_empty());
    assert_eq!(f.search("zebra").len(), 1);
    let hits = f.search("giraffe");
    assert_eq!(hits.len(), 1);
    assert!(hits[0].path.replace('\\', "/").ends_with("/b/moved.txt"), "{}", hits[0].path);

    // A move reported as two watcher paths (two scopes) in one batch.
    std::fs::create_dir_all(f.dir.join("m/c")).unwrap();
    std::fs::rename(f.dir.join("m/b/moved.txt"), f.dir.join("m/c/moved.txt")).unwrap();
    let root = f.dir.join("m");
    let conn = f.db.lock();
    let s = scan::sync_scopes(&conn, &f.lang, id, &root, &[root.join("b/moved.txt"), root.join("c/moved.txt")], &f.data, &|| false).unwrap();
    assert_eq!((s.moved, s.added, s.removed), (1, 0, 0), "{s:?}");
    drop(conn);
    assert_eq!(chunk_ids(&f), before);

    // Two candidates with identical size/mtime/name → ambiguous → treated as new files.
    let d = f.dir.join("m/d");
    std::fs::create_dir_all(&d).unwrap();
    f.write("m/x/same.txt", "same");
    f.write("m/y/same.txt", "same");
    let t = std::time::SystemTime::UNIX_EPOCH + std::time::Duration::from_secs(1_700_000_000);
    for p in ["m/x/same.txt", "m/y/same.txt"] {
        std::fs::File::options().write(true).open(f.dir.join(p)).unwrap().set_modified(t).unwrap();
    }
    f.sync(id, "m");
    std::fs::remove_dir_all(f.dir.join("m/x")).unwrap();
    std::fs::remove_dir_all(f.dir.join("m/y")).unwrap();
    f.write("m/d/same.txt", "same");
    std::fs::File::options().write(true).open(d.join("same.txt")).unwrap().set_modified(t).unwrap();
    let s = f.sync(id, "m");
    assert_eq!((s.moved, s.added, s.removed), (0, 1, 2), "{s:?}");
}

#[test]
fn cloud_only_files_are_found_by_name_but_never_read() {
    let f = Fixture::new();
    let id = f.add("od");
    let a = f.write("od/Contract draft.txt", "confidential clause");
    f.write("od/local.txt", "local words");
    let root = f.dir.join("od");
    let found = |cloud_a: bool| scan::Walked {
        found: scan::walk(&root, &f.data, &|| false)
            .into_iter()
            .map(|mut x| {
                if x.name == "Contract draft.txt" {
                    x.cloud = cloud_a;
                }
                x
            })
            .collect(),
        unreadable: vec![],
    };
    let scope = vec![root.to_string_lossy().into_owned()];
    {
        let conn = f.db.lock();
        let s = scan::apply_scopes(&conn, &f.lang, id, &root, &scope, &found(true)).unwrap();
        assert_eq!(s.added, 2);
        let pending = process::next_pending_batch(&conn, 10).unwrap();
        assert_eq!(pending.len(), 1, "the cloud-only file is not queued for reading");
        assert_eq!(pending[0].name, "local.txt");
    }
    assert_eq!(status_of(&f, "Contract draft.txt"), "cloud");
    assert_eq!(f.search("contract").len(), 1, "found by name");
    assert_eq!(list_roots(&f.db.lock()).unwrap()[0].cloud_only, 1);
    // Downloaded ("always keep on this device"): same size/mtime, now readable → queued.
    {
        let conn = f.db.lock();
        let s = scan::apply_scopes(&conn, &f.lang, id, &root, &scope, &found(false)).unwrap();
        assert_eq!(s.changed, 1);
    }
    assert_eq!(status_of(&f, "Contract draft.txt"), "pending");
    f.index_all();
    assert_eq!(f.search("clause").len(), 1);
    // "Free up space" makes it cloud-only again: the text already indexed stays.
    {
        let conn = f.db.lock();
        let s = scan::apply_scopes(&conn, &f.lang, id, &root, &scope, &found(true)).unwrap();
        assert_eq!(s, scan::SyncStats::default());
    }
    assert_eq!(status_of(&f, "Contract draft.txt"), "text");
    assert_eq!(f.search("clause").len(), 1);
    // Changed in the cloud while cloud-only: old text dropped, name only again.
    std::thread::sleep(std::time::Duration::from_millis(20));
    std::fs::write(&a, "rewritten elsewhere, longer").unwrap();
    {
        let conn = f.db.lock();
        let s = scan::apply_scopes(&conn, &f.lang, id, &root, &scope, &found(true)).unwrap();
        assert_eq!(s.changed, 1);
    }
    assert_eq!(status_of(&f, "Contract draft.txt"), "cloud");
    assert!(f.search("clause").is_empty());
    // Real files on this disk are never reported as cloud-only.
    assert!(!scan::is_cloud_only(&std::fs::metadata(&a).unwrap()));
}

#[test]
fn temp_and_partial_files_are_skipped() {
    for n in ["~$Budget.xlsx", "~WRL0001.tmp", "report.docx.crdownload", "big.pdf.part", "notes.txt~", "x.partial", "a.download", "Book1.tmp"] {
        assert!(scan::is_temp_file(n), "{n}");
        assert!(!scan::accept_file(n, Some(10)), "{n}");
    }
    for n in ["Budget.xlsx", "temperature.txt", "partner.docx"] {
        assert!(!scan::is_temp_file(n), "{n}");
    }
}

#[test]
fn locked_files_are_retried_not_failed() {
    let f = Fixture::new();
    let id = f.add("l");
    f.write("l/open.xlsx.txt", "busy");
    f.sync(id, "l");
    let conn = f.db.lock();
    let p = process::next_pending(&conn).unwrap().unwrap();
    process::set_status(&conn, p.id, "locked").unwrap();
    assert!(process::next_pending(&conn).unwrap().is_none());
    assert_eq!(process::retry_locked(&conn).unwrap(), 1);
    assert!(process::next_pending(&conn).unwrap().is_some());
    // Windows sharing/lock violations are recognized; other errors are not.
    let other = std::io::Error::from(std::io::ErrorKind::PermissionDenied);
    assert!(!process::is_lock_error(&other));
    assert_eq!(process::is_lock_error(&std::io::Error::from_raw_os_error(32)), cfg!(windows));
}

#[test]
fn freshness_schedule_helpers() {
    use super::{reconcile_due, reconcile_interval, slept};
    use std::time::Duration;
    let now = chrono::Utc::now();
    let ago = |m: i64| (now - chrono::Duration::minutes(m)).to_rfc3339();
    assert!(reconcile_due(None, reconcile_interval(false), now), "never synced");
    assert!(!reconcile_due(Some(&ago(5)), reconcile_interval(false), now));
    assert!(reconcile_due(Some(&ago(50)), reconcile_interval(false), now));
    assert!(reconcile_due(Some(&ago(11)), reconcile_interval(true), now), "remote roots more often");
    assert!(!reconcile_due(Some(&ago(-5)), reconcile_interval(true), now), "clock moved back");
    // A night of sleep: wall clock ran 8 h, the monotonic clock 1 s.
    assert!(slept(Some(Duration::from_secs(8 * 3600)), Duration::from_secs(1)));
    assert!(!slept(Some(Duration::from_secs(5)), Duration::from_secs(5)));
    assert!(!slept(None, Duration::from_secs(1)), "wall clock went backwards");
    if cfg!(windows) {
        assert!(scan::likely_remote(Path::new(r"\\server\share\docs")));
    } else {
        assert!(scan::likely_remote(Path::new("/Volumes/Share/docs")));
        assert!(!scan::likely_remote(Path::new("/Users/me/Documents")));
    }
}

#[test]
fn watcher_paths_group_per_root() {
    let roots = vec![(1, PathBuf::from("/r")), (2, PathBuf::from("/s"))];
    let dirty = vec![
        PathBuf::from("/r/a/x.txt"),
        PathBuf::from("/r/a"),
        PathBuf::from("/r/b/y.txt"),
        PathBuf::from("/r/node_modules/z.txt"),
        PathBuf::from("/s/q.txt"),
        PathBuf::from("/elsewhere/q.txt"),
    ];
    let g = super::group_dirty(&roots, dirty);
    assert_eq!(g.len(), 2);
    assert_eq!(g[0].2, vec![PathBuf::from("/r/a"), PathBuf::from("/r/b/y.txt")]);
    assert_eq!(g[1].2, vec![PathBuf::from("/s/q.txt")]);
}

fn sync_scopes_of(f: &Fixture, id: i64, root_rel: &str, scopes: &[&str]) -> scan::SyncStats {
    let root = f.dir.join(root_rel);
    let scopes: Vec<PathBuf> = scopes.iter().map(|s| f.dir.join(s)).collect();
    scan::sync_scopes(&f.db.lock(), &f.lang, id, &root, &scopes, &f.data, &|| false).unwrap()
}

fn paths_in_db(f: &Fixture) -> Vec<String> {
    let conn = f.db.lock();
    let mut st = conn.prepare("SELECT path FROM files ORDER BY path").unwrap();
    st.query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect()
}

#[test]
fn watcher_event_on_a_skipped_folder_does_not_index_it() {
    // `npm install` / a new `node_modules` or `__pycache__` folder: the watcher reports the
    // folder itself; its contents must stay out of the index like in a full walk.
    let f = Fixture::new();
    let id = f.add("r");
    f.write("r/keep.txt", "keep");
    f.write("r/node_modules/pkg/readme.md", "package docs");
    f.write("r/sub/__pycache__/notes.txt", "cache");
    assert_eq!(f.sync(id, "r").added, 1);
    let s = sync_scopes_of(&f, id, "r", &["r/node_modules", "r/sub/__pycache__"]);
    assert_eq!(s.added, 0, "{s:?} {:?}", paths_in_db(&f));
    let root = f.dir.join("r");
    let g = super::group_dirty(&[(id, root.clone())], vec![root.join("node_modules"), root.join("sub/__pycache__")]);
    assert!(g.is_empty(), "{g:?}");
}

#[cfg(unix)]
#[test]
fn watcher_event_on_a_symlink_does_not_follow_it_out_of_the_root() {
    let f = Fixture::new();
    let id = f.add("r");
    f.write("outside/secret plan.txt", "not in an indexed folder");
    f.write("outside/sub/more.txt", "also outside");
    std::os::unix::fs::symlink(f.dir.join("outside"), f.dir.join("r/link")).unwrap();
    std::os::unix::fs::symlink(f.dir.join("outside/secret plan.txt"), f.dir.join("r/file link.txt")).unwrap();
    assert_eq!(f.sync(id, "r").added, 0, "a full walk doesn't follow links");
    let s = sync_scopes_of(&f, id, "r", &["r/link", "r/file link.txt", "r/link/sub", "r/link/secret plan.txt"]);
    assert!(scan::checked_metadata(&f.dir.join("r"), &f.dir.join("r/link/sub/more.txt")).is_err());
    assert_eq!(s.added, 0, "{s:?} {:?}", paths_in_db(&f));
}

#[test]
fn case_only_rename_does_not_duplicate_files() {
    // Windows / macOS file systems are case-insensitive: after "Report.txt" → "report.txt"
    // the old spelling still "exists", and the watcher reports both spellings.
    let f = Fixture::new();
    let id = f.add("r");
    f.write("r/Report.txt", "quarterly figures");
    f.write("r/Docs/a.txt", "alpha words");
    f.sync(id, "r");
    f.index_all();
    std::fs::rename(f.dir.join("r/Report.txt"), f.dir.join("r/report.txt")).unwrap();
    std::fs::rename(f.dir.join("r/Docs"), f.dir.join("r/docs")).unwrap();
    let s = sync_scopes_of(&f, id, "r", &["r/Report.txt", "r/report.txt", "r/Docs", "r/docs"]);
    let paths = paths_in_db(&f);
    assert_eq!(paths.len(), 2, "{s:?} {paths:?}");
    assert!(paths.iter().any(|p| p.ends_with("report.txt")) && paths.iter().any(|p| p.ends_with("a.txt") && p.contains("docs")), "{paths:?}");
    assert_eq!(s.moved, 2, "text is kept: {s:?}");
    assert_eq!(f.count("SELECT count(*) FROM files WHERE status = 'text'"), 2);
    // A full walk agrees (nothing left to fix).
    assert_eq!(f.sync(id, "r"), scan::SyncStats::default());
}

#[test]
fn walk_stopped_then_resumed_deletes_nothing() {
    // The stop flag is polled by the walk and again afterwards; if it flips back in between
    // (pause toggled), the partial walk must not be applied (it would delete the rest).
    let f = Fixture::new();
    let id = f.add("r");
    for i in 0..5 {
        f.write(&format!("r/f{i}.txt"), "text");
    }
    assert_eq!(f.sync(id, "r").added, 5);
    let root = f.dir.join("r");
    let calls = std::cell::Cell::new(0);
    let stop = || {
        calls.set(calls.get() + 1);
        calls.get() == 1 // stop requested once, then resumed
    };
    let s = scan::sync_scope(&f.db.lock(), &f.lang, id, &root, &root, &f.data, &stop).unwrap();
    assert!(s.interrupted);
    assert_eq!(s.removed, 0, "{s:?}");
    assert_eq!(f.count("SELECT count(*) FROM files"), 5);
}

#[test]
fn interrupted_watcher_walk_is_requeued_and_completed_on_resume() {
    use super::*;
    let f = Fixture::new();
    let paths = DataPaths { root: f.data.clone() };
    let db = crate::db::open(&paths.db()).unwrap();
    let file = f.write("r/unchanged.txt", "already on disk");
    let root = f.dir.join("r");
    let AddOutcome::Added(id) = add_root(&db.lock(), &root, &f.data).unwrap() else { panic!("new root") };
    let settings = Settings::default();
    let llm = Arc::new(LlmManager::new(paths.clone(), settings.clone()));
    let (tx, rx) = channel();
    let inner = Arc::new(Inner {
        tx: Mutex::new(tx.clone()), fs: Mutex::new(FsQueue::default()),
        status: RwLock::new(IndexStatus::default()), paused: AtomicBool::new(true),
        lang: RwLock::new(Arc::new(LangRegistry::new(&settings.languages, &paths))),
    });
    let mut worker = Worker::new(inner.clone(), None, paths, llm, settings, tx, rx).unwrap();
    worker.sync_paths(vec![file]).unwrap();
    worker.full_sync().unwrap();
    assert_eq!(worker.reconcile, vec![id], "both paths must schedule the same root only once");
    assert_eq!(list_roots(&db.lock()).unwrap()[0].last_synced, None);
    inner.paused.store(false, Ordering::Relaxed);
    let queued = worker.reconcile.pop().unwrap();
    worker.reconcile_root(queued, false).unwrap();
    let roots = list_roots(&db.lock()).unwrap();
    assert_eq!(roots[0].files, 1);
    assert!(roots[0].last_synced.is_some());
}

#[test]
fn scope_lookup_uses_the_path_index() {
    // A watcher batch with thousands of scopes must not scan every file of the root per scope.
    let f = Fixture::new();
    let conn = f.db.lock();
    let plan: Vec<String> = conn
        .prepare(&format!("EXPLAIN QUERY PLAN {}", scan::EXISTING_UNDER_SCOPE))
        .unwrap()
        .query_map(rusqlite::params![1, "/r/a", "/r/a/", "/r/a0"], |r| r.get::<_, String>(3))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert!(plan.iter().all(|p| !p.starts_with("SCAN") && !p.contains("files_root")), "{plan:?}");
    assert!(plan.iter().any(|p| p.contains("sqlite_autoindex_files_1")), "{plan:?}");
    drop(conn);
    // Prefix bounds: "/r/a b" and "/r/a0" are not inside "/r/a".
    let id = f.add("r");
    for p in ["r/a/x.txt", "r/a/deep/y.txt", "r/a b/z.txt", "r/a0.txt", "r/b.txt"] {
        f.write(p, "w");
    }
    assert_eq!(f.sync(id, "r").added, 5);
    for p in ["r/a/x.txt", "r/a/deep/y.txt"] {
        std::fs::remove_file(f.dir.join(p)).unwrap();
    }
    std::fs::remove_dir_all(f.dir.join("r/a")).unwrap();
    let s = sync_scopes_of(&f, id, "r", &["r/a"]);
    assert_eq!(s.removed, 2, "{s:?}");
    assert_eq!(f.count("SELECT count(*) FROM files"), 3);
}

#[test]
fn status_counts_match_join_query() {
    let f = Fixture::new();
    let a = f.add("a");
    let b = f.add("b");
    let c = f.add("c");
    for (dir, n) in [("a", 4), ("b", 3), ("c", 2)] {
        for i in 0..n {
            f.write(&format!("{dir}/f{i}.txt"), "some words here");
        }
    }
    f.sync(a, "a");
    f.sync(b, "b");
    f.sync(c, "c");
    {
        let conn = f.db.lock();
        conn.execute_batch(&format!(
            "UPDATE files SET status = 'text' WHERE id IN (SELECT id FROM files WHERE root_id = {a} LIMIT 1);
             UPDATE files SET status = 'embedded' WHERE id IN (SELECT id FROM files WHERE root_id = {b} LIMIT 1);
             UPDATE files SET status = 'cloud' WHERE id IN (SELECT id FROM files WHERE root_id = {c} LIMIT 1);"
        ))
        .unwrap();
    }
    let old = |conn: &rusqlite::Connection| -> (i64, i64, i64, i64, i64) {
        conn.query_row(
            "SELECT count(*), coalesce(sum(f.status = 'pending' AND r.offline = 0), 0), coalesce(sum(f.status = 'text'), 0),
                    coalesce(sum(f.status = 'embedded'), 0), coalesce(sum(f.status = 'cloud'), 0)
             FROM files f JOIN roots r ON r.id = f.root_id WHERE r.enabled = 1",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .unwrap()
    };
    let conn = f.db.lock();
    assert_eq!(super::status_counts(&conn).unwrap(), old(&conn));
    assert_eq!(super::status_counts(&conn).unwrap(), (9, 6, 1, 1, 1));
    conn.execute("UPDATE roots SET offline = 1 WHERE id = ?1", [b]).unwrap();
    assert_eq!(super::status_counts(&conn).unwrap(), old(&conn));
    conn.execute("UPDATE roots SET enabled = 0 WHERE id = ?1", [c]).unwrap();
    assert_eq!(super::status_counts(&conn).unwrap(), old(&conn));
    conn.execute("UPDATE roots SET offline = 1, enabled = 0 WHERE id = ?1", [a]).unwrap();
    assert_eq!(super::status_counts(&conn).unwrap(), old(&conn));
}

/// First sync of a large root: how long the write lock is held.
/// `cargo test --release --lib bench_first_sync -- --ignored --nocapture`
#[test]
#[ignore]
fn bench_first_sync_100k() {
    let f = Fixture::new();
    let root_id = f.add("big");
    let root = f.dir.join("big");
    let found: Vec<scan::Found> = (0..100_000)
        .map(|i| {
            let path = root.join(format!("Folder {}/Sub {}/Document number {i} final version.docx", i / 5000, i / 100));
            scan::Found {
                name: path.file_name().unwrap().to_string_lossy().into_owned(),
                path: path.to_string_lossy().into_owned(),
                ext: "docx".into(),
                size: 1000 + i,
                mtime: 1_700_000_000_000 + i,
                cloud: false,
            }
        })
        .collect();
    let walked = scan::Walked { found, unreadable: vec![] };
    let scopes = vec![root.to_string_lossy().into_owned()];
    let conn = f.db.lock();
    let t = std::time::Instant::now();
    let s = scan::apply_scopes(&conn, &f.lang, root_id, &root, &scopes, &walked).unwrap();
    eprintln!("first sync of {} files: {:?}", s.added, t.elapsed());
    let t = std::time::Instant::now();
    let s = scan::apply_scopes(&conn, &f.lang, root_id, &root, &scopes, &walked).unwrap();
    eprintln!("unchanged re-sync: {:?} ({s:?})", t.elapsed());
}
