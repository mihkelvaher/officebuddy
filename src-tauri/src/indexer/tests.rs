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
    f.sync(root, "n");
    f.index_all();
    let conn = f.db.lock();
    let mut cur = Some(0);
    while let Some(after) = cur {
        cur = process::renormalize_batch(&conn, &f.lang, after, 1).unwrap();
    }
    process::renormalize_names(&conn, &f.lang).unwrap();
    drop(conn);
    assert_eq!(f.search("walked").len(), 1);
    assert_eq!(f.search("a.txt").len(), 1);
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
