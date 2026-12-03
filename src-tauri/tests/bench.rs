//! Resource benchmark for the indexer text phase + keyword search.
//! Run: BENCH_DIR=/some/folder cargo test --offline --release --test bench -- --ignored --nocapture
mod common;
use common::Env;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};
use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};

#[test]
#[ignore]
fn bench_index_and_search() {
    let dir = std::env::var("BENCH_DIR").expect("set BENCH_DIR");
    let dir = std::path::PathBuf::from(dir).canonicalize().unwrap();
    let env = Env::new(|_| {});

    // RSS sampler (every 200 ms)
    let stop = Arc::new(AtomicBool::new(false));
    let peak = Arc::new(AtomicU64::new(0));
    let cpu_ms = Arc::new(AtomicU64::new(0));
    let (s2, p2, c2) = (stop.clone(), peak.clone(), cpu_ms.clone());
    let sampler = std::thread::spawn(move || {
        let pid = Pid::from_u32(std::process::id());
        let mut sys = System::new();
        while !s2.load(Ordering::Relaxed) {
            sys.refresh_processes_specifics(ProcessesToUpdate::Some(&[pid]), true, ProcessRefreshKind::everything());
            if let Some(p) = sys.process(pid) {
                p2.fetch_max(p.memory(), Ordering::Relaxed);
                c2.store(p.accumulated_cpu_time(), Ordering::Relaxed);
            }
            std::thread::sleep(Duration::from_millis(200));
        }
    });

    let t0 = Instant::now();
    let data = officebuddy_lib::indexer::scan::canonical(&env.state.paths.root).unwrap();
    {
        let conn = env.state.db.lock();
        officebuddy_lib::indexer::commands::add_root(&conn, &dir, &data).unwrap();
    }
    env.state.indexer.roots_changed();

    // done = files known, none pending, count stable for 1.5 s
    let mut last = -1i64;
    let mut stable_since = Instant::now();
    let mut done_at = t0;
    loop {
        std::thread::sleep(Duration::from_millis(100));
        let n = env.count("SELECT count(*) FROM files");
        let pend = env.count("SELECT count(*) FROM files WHERE status = 'pending'");
        if n != last || pend > 0 {
            last = n;
            stable_since = Instant::now();
            done_at = Instant::now();
        } else if (n > 0 && stable_since.elapsed() > Duration::from_millis(1500)) || (n == 0 && t0.elapsed() > Duration::from_secs(5)) {
            break; // n == 0: nothing supported in the folder
        }
        assert!(t0.elapsed() < Duration::from_secs(1800), "timeout");
    }
    let wall = done_at.duration_since(t0).as_secs_f64();
    let cpu_idx = cpu_ms.load(Ordering::Relaxed) as f64 / 1000.0;
    let files = env.count("SELECT count(*) FROM files");
    let text = env.count("SELECT count(*) FROM files WHERE status IN ('text','embedded')");
    let errs = env.count("SELECT count(*) FROM files WHERE status = 'error'");
    let chunks = env.state.db.lock().query_row("SELECT count(*) FROM chunks", [], |r| r.get::<_, i64>(0)).unwrap_or(-1);
    let by_ext: Vec<(String, i64)> = env
        .state
        .db
        .lock()
        .prepare("SELECT ext, count(*) c FROM files GROUP BY ext ORDER BY c DESC LIMIT 8")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let _ = env.state.db.lock().execute_batch("PRAGMA wal_checkpoint(TRUNCATE)");
    let dbp = env.state.paths.db();
    let db_size: u64 = ["", "-wal", "-shm"]
        .iter()
        .map(|s| std::fs::metadata(format!("{}{}", dbp.display(), s)).map(|m| m.len()).unwrap_or(0))
        .sum();
    let src_bytes: i64 = env.count("SELECT coalesce(sum(size),0) FROM files");
    let peak_idx = peak.load(Ordering::Relaxed);

    // search
    let queries = [
        "the", "license", "agreement", "invoice", "protocol", "report", "settings", "function", "error handling",
        "lease notes", "koosolek", "install", "typescript", "config json", "meeting", "project plan", "readme",
        "return value", "user interface", "zzzznotfound",
    ];
    for q in queries.iter().take(3) { env.search(q); } // warm-up
    let mut lat: Vec<f64> = vec![];
    let mut hits_total = 0;
    for _round in 0..3 {
        for q in queries {
            let t = Instant::now();
            let h = env.search(q);
            lat.push(t.elapsed().as_secs_f64() * 1000.0);
            hits_total += h.len();
        }
    }
    lat.sort_by(|a, b| a.partial_cmp(b).unwrap());
    let pct = |p: f64| lat[((lat.len() as f64 * p).ceil() as usize).clamp(1, lat.len()) - 1];
    stop.store(true, Ordering::Relaxed);
    sampler.join().unwrap();
    let peak_all = peak.load(Ordering::Relaxed);

    println!("\n=== BENCH {} ===", dir.display());
    println!("files known        : {files} (text-indexed {text}, error {errs}, chunks {chunks}); source bytes {:.1} MB", src_bytes as f64 / 1e6);
    println!("by ext (top)       : {by_ext:?}");
    println!("index wall         : {wall:.2} s  ({:.1} files/s)", files as f64 / wall.max(0.001));
    println!("cpu time (index)   : {cpu_idx:.2} s  (avg {:.2} cores)", cpu_idx / wall.max(0.001));
    println!("peak RSS index     : {:.0} MB   (after search: {:.0} MB)", peak_idx as f64 / 1048576.0, peak_all as f64 / 1048576.0);
    println!("db size on disk    : {:.2} MB  ({:.2}x source)", db_size as f64 / 1048576.0, db_size as f64 / src_bytes.max(1) as f64);
    println!("search ({} q)      : p50 {:.2} ms  p95 {:.2} ms  max {:.2} ms  (avg hits {:.1})", lat.len(), pct(0.5), pct(0.95), lat[lat.len() - 1], hits_total as f64 / lat.len() as f64);
}
