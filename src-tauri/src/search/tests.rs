use super::*;
use crate::indexer::tests::Fixture;
use vectors::Matrix;

fn chunk_ids(f: &Fixture) -> Vec<(i64, i64, String)> {
    f.db.lock()
        .prepare("SELECT c.id, c.file_id, f.name FROM chunks c JOIN files f ON f.id = c.file_id ORDER BY c.id")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect()
}

/// Build a corpus with synthetic 4-d embeddings: most chunks point one way, one file
/// ("cats.txt") points along the query direction.
fn corpus() -> (Fixture, Matrix) {
    let f = Fixture::new();
    let root = f.add("c");
    for i in 0..30 {
        f.write(&format!("c/filler{i}.txt"), &format!("unrelated filler text number {i}"));
    }
    f.write("c/cats.txt", "Felines purr and sleep all day.");
    f.write("c/invoice.txt", "Invoice INV2024 for kittens and cats food.");
    f.write("c/sub/cats notes.md", "just a few notes");
    f.sync(root, "c");
    f.index_all();
    let rows = chunk_ids(&f)
        .into_iter()
        .map(|(c, file, name)| {
            let v = if name == "cats.txt" { vec![1.0, 0.0, 0.0, 0.0] } else { vec![0.0, 1.0, 0.0, 0.0] };
            (c, file, v)
        })
        .collect();
    (f, Matrix::from_rows(4, rows))
}

fn q(text: &str) -> SearchQuery {
    SearchQuery { text: text.into(), ..Default::default() }
}

#[test]
fn hybrid_finds_meaning_words_and_names() {
    let (f, m) = corpus();
    let conn = f.db.lock();
    let qv = [1.0f32, 0.0, 0.0, 0.0];
    let hits = run_search(&conn, &f.lang, &q("cats"), Some((&qv, &m))).unwrap();
    let kinds: Vec<(&str, &str)> = hits.iter().map(|h| (h.name.as_str(), h.match_kind.as_str())).collect();
    // Meaning-only hit (no word "cats" inside, but its vector stands out).
    assert_eq!(hits[0].name, "cats.txt", "{kinds:?}");
    assert_eq!(hits[0].match_kind, "both", "name contains 'cats' too: {kinds:?}");
    assert!(kinds.contains(&("invoice.txt", "words")), "{kinds:?}");
    assert!(kinds.contains(&("cats notes.md", "name")), "{kinds:?}");
    assert!(hits[0].strong);
    assert!(!kinds.iter().any(|(n, _)| n.starts_with("filler")));
    // Scores sorted descending.
    assert!(hits.windows(2).all(|w| w[0].score >= w[1].score));

    let hits = run_search(&conn, &f.lang, &q("sleeping animals"), Some((&qv, &m))).unwrap();
    assert_eq!(hits[0].name, "cats.txt");
    assert_eq!(hits[0].match_kind, "both", "'sleeping' stems to 'sleep'");
    let hits = run_search(&conn, &f.lang, &q("zebra"), Some((&qv, &m))).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].match_kind, "meaning");
    assert!(!hits[0].snippet.is_empty());
}

#[test]
fn coverage_gates_keyword_results() {
    let (f, _) = corpus();
    // 1 of 3 words → below 0.5 coverage → not shown.
    assert!(f.search("kittens zebra giraffe").is_empty());
    // 2 of 3 words → shown.
    let hits = f.search("kittens food giraffe");
    assert_eq!(hits.len(), 1);
    assert!(hits[0].snippet.contains("«kittens»") && hits[0].snippet.contains("«food»"), "{}", hits[0].snippet);
}

#[test]
fn lookup_and_filters() {
    let (f, m) = corpus();
    let conn = f.db.lock();
    let qv = [1.0f32, 0.0, 0.0, 0.0];
    // Lookup mode: the ID match beats the meaning outlier.
    let hits = run_search(&conn, &f.lang, &q("inv2024"), Some((&qv, &m))).unwrap();
    assert_eq!(hits[0].name, "invoice.txt");
    let mut query = q("cats");
    query.exts = Some(vec![".md".into()]);
    let hits = run_search(&conn, &f.lang, &query, None).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].ext, "md");
    let mut query = q("cats");
    query.folder = Some(f.dir.join("c/sub").to_string_lossy().into_owned());
    let hits = run_search(&conn, &f.lang, &query, None).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].name, "cats notes.md");
    // Folder prefix must match whole folder names.
    query.folder = Some(f.dir.join("c/su").to_string_lossy().into_owned());
    assert!(run_search(&conn, &f.lang, &query, None).unwrap().is_empty());
    // Files deleted from disk are dropped at the end.
    std::fs::remove_file(f.dir.join("c/invoice.txt")).unwrap();
    assert!(run_search(&conn, &f.lang, &q("kittens"), None).unwrap().is_empty());
    // Odd input never breaks the FTS query.
    for s in ["\"", "AND", "NOT OR", "*", "a\"b(c)", "{name}:x", "   ", "ü"] {
        run_search(&conn, &f.lang, &q(s), None).unwrap();
    }
    let mut query = q("filler");
    query.limit = Some(5);
    assert_eq!(run_search(&conn, &f.lang, &query, None).unwrap().len(), 5);
}

#[test]
fn scoped_keywords_keep_late_matches_after_many_excluded_rows() {
    let f = Fixture::new();
    let root = f.add("r");
    f.write("r/outside.txt", "");
    f.write("r/sub/inside.md", "");
    f.sync(root, "r");
    let conn = f.db.lock();
    let tx = conn.unchecked_transaction().unwrap();
    tx.execute_batch(
        "WITH RECURSIVE n(i) AS (VALUES(1) UNION ALL SELECT i+1 FROM n WHERE i < 20000)
         INSERT INTO chunks (file_id, ord, text) SELECT (SELECT id FROM files WHERE name='outside.txt'), i, 'quarterly' FROM n;
         INSERT INTO chunks (file_id, ord, text) SELECT id, 0, 'quarterly' FROM files WHERE name='inside.md';
         INSERT INTO chunks_fts (rowid, text) SELECT id, text FROM chunks;"
    ).unwrap();
    tx.commit().unwrap();
    for query in [
        SearchQuery { folder: Some(f.dir.join("r/sub").to_string_lossy().into_owned()), ..q("quarterly") },
        SearchQuery { exts: Some(vec![".MD".into()]), ..q("quarterly") },
    ] {
        let hits = run_search(&conn, &f.lang, &query, None).unwrap();
        assert_eq!(hits.iter().map(|h| h.name.as_str()).collect::<Vec<_>>(), ["inside.md"]);
    }
}

#[test]
fn scoped_meaning_keeps_a_match_below_the_global_candidate_limit() {
    let f = Fixture::new();
    let root = f.add("r");
    f.write("r/sub/inside.md", "visible");
    f.sync(root, "r");
    f.index_all();
    let conn = f.db.lock();
    let (cid, fid) = conn.query_row("SELECT id, file_id FROM chunks", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    let mut rows = vec![(cid, fid, vec![0.9, 0.43589])];
    for i in 1..=MAX_MEANING_FILES as i64 {
        rows.push((cid + i, fid + i, vec![1.0, 0.0]));
    }
    for i in 1..=3000 {
        rows.push((cid + MAX_MEANING_FILES as i64 + i, fid + 1, vec![0.0, 1.0]));
    }
    let m = Matrix::from_rows(2, rows);
    let query = SearchQuery { exts: Some(vec!["md".into()]), ..q("paraphrase") };
    let hits = run_search(&conn, &f.lang, &query, Some((&[1.0, 0.0], &m))).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].name, "inside.md");
}

#[test]
fn prefix_while_typing() {
    let (f, _) = corpus();
    assert_eq!(f.search("kitt").len(), 1);
    assert_eq!(f.search("felin").len(), 1);
}

#[test]
fn hyphenated_id_is_lookup_and_beats_meaning_outlier() {
    let f = Fixture::new();
    let root = f.add("h");
    for i in 0..20 {
        f.write(&format!("h/filler{i}.txt"), &format!("unrelated filler text number {i}"));
    }
    f.write("h/id.txt", "Payment reference AB-77-123 received.");
    f.write("h/other.txt", "Payment reference AB-77-999 pending.");
    f.write("h/meaning.txt", "Something conceptually close to the query.");
    f.sync(root, "h");
    f.index_all();
    let rows = chunk_ids(&f)
        .into_iter()
        .map(|(c, file, name)| (c, file, if name == "meaning.txt" { vec![1.0, 0.0] } else { vec![0.0, 1.0] }))
        .collect();
    let m = Matrix::from_rows(2, rows);
    let conn = f.db.lock();
    let hits = run_search(&conn, &f.lang, &q("AB-77-123"), Some((&[1.0, 0.0], &m))).unwrap();
    let names: Vec<&str> = hits.iter().map(|h| h.name.as_str()).collect();
    assert_eq!(names[0], "id.txt", "{names:?}");
}

#[test]
fn picture_hits_are_fused_per_modality_and_can_be_ignored() {
    let (f, m) = corpus();
    // Add 8 pictures: one ("beach.jpg") matches the query far better than the others, but with a
    // raw cosine (0.35) below every text cosine (cross-modal scores run lower).
    let photo = f.write("c/beach.jpg", "x");
    let mut rows: Vec<(i64, i64, Vec<f32>)> = Vec::new();
    {
        let conn = f.db.lock();
        for i in 0..8 {
            let path = if i == 0 { photo.to_string_lossy().into_owned() } else { f.write(&format!("c/p{i}.jpg"), "x").to_string_lossy().into_owned() };
            let name = std::path::Path::new(&path).file_name().unwrap().to_string_lossy().into_owned();
            conn.execute(
                "INSERT INTO files (root_id, path, name, ext, size, mtime, status) VALUES (1, ?1, ?2, 'jpg', 1, 1, 'embedded')",
                rusqlite::params![path, name],
            )
            .unwrap();
            let fid = conn.last_insert_rowid();
            conn.execute("INSERT INTO chunks (file_id, ord, text, locator, modality) VALUES (?1, 0, '', '{\"image\":true}', 'image')", [fid]).unwrap();
            let cos = if i == 0 { 0.35f32 } else { 0.05 };
            rows.push((conn.last_insert_rowid(), fid, vec![cos, (1.0 - cos * cos).sqrt(), 0.0, 0.0]));
        }
    }
    let mut all: Vec<(i64, i64, Vec<f32>)> = m
        .chunk_ids
        .iter()
        .zip(&m.file_ids)
        .zip(m.scores(&[1.0, 0.0, 0.0, 0.0]).iter().zip(m.scores(&[0.0, 1.0, 0.0, 0.0])))
        .map(|((c, fid), (a, b))| (*c, *fid, vec![*a, b, 0.0, 0.0]))
        .collect();
    let n_text = all.len();
    all.extend(rows);
    let images: Vec<bool> = (0..all.len()).map(|i| i >= n_text).collect();
    let m = Matrix::from_rows(4, all).with_images(images);
    let conn = f.db.lock();
    let qv = [1.0f32, 0.0, 0.0, 0.0];
    let hits = run_search(&conn, &f.lang, &q("sunny holiday"), Some((&qv, &m))).unwrap();
    let names: Vec<(&str, &str)> = hits.iter().map(|h| (h.name.as_str(), h.modality.as_str())).collect();
    assert!(names.contains(&("beach.jpg", "image")), "{names:?}");
    assert!(names.contains(&("cats.txt", "text")), "{names:?}");
    assert!(!names.iter().any(|(n, _)| n.starts_with('p') && n.ends_with(".jpg")), "{names:?}");
    let beach = hits.iter().find(|h| h.name == "beach.jpg").unwrap();
    assert_eq!((beach.match_kind.as_str(), beach.locator.clone()), ("meaning", Some(serde_json::json!({"image": true}))));
    // Image search off: picture vectors are ignored.
    let hits = run_search_with(&conn, &f.lang, &q("sunny holiday"), Some((&qv, &m)), false).unwrap();
    assert!(hits.iter().all(|h| h.modality == "text"), "{:?}", hits.iter().map(|h| &h.name).collect::<Vec<_>>());
}
