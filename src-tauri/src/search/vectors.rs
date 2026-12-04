//! In-memory copy of all chunk embeddings for brute-force meaning search.
//!
//! Stored as f16 (half the RAM of f32: 70k vectors ≈ 108 MB) in blocks of 1024 rows (no
//! single huge allocation, no 2-3× peak from `Vec` doubling while loading) and converted to
//! f32 block by block while scoring (bulk F16C / NEON conversion + a multi-lane dot product
//! the compiler vectorizes: 50k × 768 in 7 ms instead of 41 ms on an M2). Loaded lazily on the
//! first meaning query, reloaded when the indexer has written new embeddings (generation
//! counter, at most every 30 s, or less often when loading is slow, see [`reload_after`]),
//! dropped after 5 minutes without searches.

use half::f16;
use half::slice::HalfFloatSliceExt;
use parking_lot::Mutex;
use rusqlite::Connection;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

static GENERATION: AtomicU64 = AtomicU64::new(1);
static CACHE: Mutex<Option<Cached>> = Mutex::new(None);

const IDLE_DROP: Duration = Duration::from_secs(300);
const MIN_RELOAD: Duration = Duration::from_secs(30);
const BLOCK: usize = 1024;

/// Called by the indexer whenever it writes or clears embeddings.
pub fn bump_generation() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

pub struct Matrix {
    pub dims: usize,
    pub chunk_ids: Vec<i64>,
    pub file_ids: Vec<i64>,
    /// Row is a picture (modality 'image'); its scores are standardized separately.
    pub images: Vec<bool>,
    /// Row-major vectors, [`BLOCK`] rows per block (the last block may be shorter).
    blocks: Vec<Vec<f16>>,
}

struct Cached {
    fingerprint: String,
    generation: u64,
    loaded_at: Instant,
    /// How long loading took (slow disk / big index → reload less often while indexing).
    load_took: Duration,
    last_used: Instant,
    matrix: Arc<Matrix>,
}

pub fn encode_f16(v: &[f32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(v.len() * 2);
    for &x in v {
        out.extend_from_slice(&f16::from_f32(x).to_le_bytes());
    }
    out
}

pub fn decode_f16(b: &[u8]) -> Vec<f32> {
    b.chunks_exact(2).map(|c| f16::from_le_bytes([c[0], c[1]]).to_f32()).collect()
}

impl Matrix {
    pub fn len(&self) -> usize {
        self.chunk_ids.len()
    }
    pub fn is_empty(&self) -> bool {
        self.chunk_ids.is_empty()
    }

    /// Mark rows as pictures (tests).
    pub fn with_images(mut self, images: Vec<bool>) -> Self {
        assert_eq!(images.len(), self.chunk_ids.len());
        self.images = images;
        self
    }

    fn empty(dims: usize) -> Self {
        Matrix { dims, chunk_ids: vec![], file_ids: vec![], images: vec![], blocks: vec![] }
    }

    /// Append one row (`v.len() == dims`).
    fn push_row(&mut self, chunk_id: i64, file_id: i64, image: bool, v: impl Iterator<Item = f16>) {
        let block_len = BLOCK * self.dims;
        if self.blocks.last().is_none_or(|b| b.len() >= block_len) {
            self.blocks.push(Vec::with_capacity(block_len));
        }
        self.blocks.last_mut().expect("block just ensured").extend(v);
        self.chunk_ids.push(chunk_id);
        self.file_ids.push(file_id);
        self.images.push(image);
    }

    fn finish(&mut self) {
        if let Some(b) = self.blocks.last_mut() {
            b.shrink_to_fit(); // only the last block is partly filled
        }
        self.chunk_ids.shrink_to_fit();
        self.file_ids.shrink_to_fit();
        self.images.shrink_to_fit();
    }

    pub fn from_rows(dims: usize, rows: Vec<(i64, i64, Vec<f32>)>) -> Self {
        let mut m = Matrix::empty(dims);
        for (c, f, v) in rows {
            if v.len() == dims {
                m.push_row(c, f, false, v.into_iter().map(f16::from_f32));
            }
        }
        m.finish();
        m
    }

    /// Load all embeddings of the current model.
    pub fn load(conn: &Connection, fingerprint: &str) -> anyhow::Result<Self> {
        let mut st = conn.prepare(
            "SELECT id, file_id, embedding, modality = 'image' FROM chunks
             WHERE embedding IS NOT NULL AND embed_model = ?1 ORDER BY id",
        )?;
        let mut rows = st.query([fingerprint])?;
        let mut m = Matrix::empty(0);
        while let Some(r) = rows.next()? {
            let blob = r.get_ref(2)?.as_blob()?;
            if blob.len() < 4 || blob.len() % 2 != 0 {
                continue;
            }
            let dims = blob.len() / 2;
            if m.dims == 0 {
                m.dims = dims;
            } else if dims != m.dims {
                continue;
            }
            let (c, f, image) = (r.get(0)?, r.get(1)?, r.get::<_, bool>(3)?);
            m.push_row(c, f, image, blob.chunks_exact(2).map(|c| f16::from_le_bytes([c[0], c[1]])));
        }
        m.finish();
        Ok(m)
    }

    /// Dot product of every row with `q` (= cosine; both sides are L2-normalized).
    pub fn scores(&self, q: &[f32]) -> Vec<f32> {
        let d = self.dims;
        if d == 0 || q.len() != d {
            return vec![];
        }
        let mut out = Vec::with_capacity(self.len());
        let mut buf = vec![0f32; BLOCK * d];
        for block in &self.blocks {
            let buf = &mut buf[..block.len()];
            block.convert_to_f32_slice(buf);
            out.extend(buf.chunks_exact(d).map(|row| dot(row, q)));
        }
        out
    }
}

/// Dot product with 8 independent partial sums, so the loop vectorizes (a single running f32
/// sum can't be reordered by the compiler).
#[inline]
fn dot(a: &[f32], b: &[f32]) -> f32 {
    const LANES: usize = 8;
    let mut acc = [0f32; LANES];
    let (ac, bc) = (a.chunks_exact(LANES), b.chunks_exact(LANES));
    let tail: f32 = ac.remainder().iter().zip(bc.remainder()).map(|(x, y)| x * y).sum();
    for (x, y) in ac.zip(bc) {
        for i in 0..LANES {
            acc[i] += x[i] * y[i];
        }
    }
    acc.iter().sum::<f32>() + tail
}

/// The current matrix for `fingerprint`, loading it if needed. None when no embeddings exist.
pub fn get(conn: &Connection, fingerprint: &str) -> anyhow::Result<Option<Arc<Matrix>>> {
    let generation = GENERATION.load(Ordering::Relaxed);
    let mut cache = CACHE.lock();
    if let Some(c) = cache.as_mut() {
        if c.fingerprint == fingerprint
            && (c.generation == generation || c.loaded_at.elapsed() < reload_after(c.load_took))
        {
            c.last_used = Instant::now();
            return Ok((!c.matrix.is_empty()).then(|| c.matrix.clone()));
        }
    }
    *cache = None; // free the old copy before loading the new one
    let started = Instant::now();
    let matrix = Arc::new(Matrix::load(conn, fingerprint)?);
    let now = Instant::now();
    *cache = Some(Cached {
        fingerprint: fingerprint.to_string(),
        generation,
        loaded_at: now,
        load_took: now - started,
        last_used: now,
        matrix: matrix.clone(),
    });
    Ok((!matrix.is_empty()).then_some(matrix))
}

/// While the indexer keeps adding vectors, a search reloads the matrix at most this often. A
/// reload reads every chunk row (on an HDD laptop seconds for a big index, and the search that
/// triggers it waits), so it happens at most ~5% of the time: 20 × the last load time, at least
/// [`MIN_RELOAD`], at most 5 minutes.
fn reload_after(load_took: Duration) -> Duration {
    (load_took * 20).clamp(MIN_RELOAD, Duration::from_secs(300))
}

/// True if a loaded matrix for this fingerprint has vectors (cheap, no DB access).
pub fn cached_nonempty(fingerprint: &str) -> bool {
    CACHE.lock().as_ref().is_some_and(|c| c.fingerprint == fingerprint && !c.matrix.is_empty())
}

/// Release the matrix after 5 minutes without searches (called periodically by the indexer).
pub fn evict_idle() {
    let mut cache = CACHE.lock();
    if cache.as_ref().is_some_and(|c| c.last_used.elapsed() >= IDLE_DROP) {
        *cache = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn f16_roundtrip() {
        let v: Vec<f32> = (0..768).map(|i| ((i as f32) * 0.37).sin() * 0.05).collect();
        let b = encode_f16(&v);
        assert_eq!(b.len(), 768 * 2);
        let back = decode_f16(&b);
        for (a, b) in v.iter().zip(&back) {
            assert!((a - b).abs() < 1e-4, "{a} vs {b}");
        }
        // little endian: 1.0 = 0x3C00
        assert_eq!(encode_f16(&[1.0]), vec![0x00, 0x3C]);
    }

    #[test]
    fn scores_blocks() {
        let d = 4;
        let rows: Vec<(i64, i64, Vec<f32>)> = (0..2500)
            .map(|i| (i, i / 10, if i == 2400 { vec![1.0, 0.0, 0.0, 0.0] } else { vec![0.0, 1.0, 0.0, 0.0] }))
            .collect();
        let m = Matrix::from_rows(d, rows);
        let s = m.scores(&[1.0, 0.0, 0.0, 0.0]);
        assert_eq!(s.len(), 2500);
        assert_eq!(s[2400], 1.0);
        assert_eq!(s.iter().filter(|&&x| x > 0.5).count(), 1);
        assert!(m.scores(&[1.0]).is_empty());
    }

    /// Pseudo-random unit vectors (xorshift, deterministic).
    fn random_rows(n: usize, d: usize, seed: u64) -> Vec<(i64, i64, Vec<f32>)> {
        let mut s = seed.max(1);
        let mut next = move || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            (s >> 40) as f32 / (1u64 << 24) as f32 - 0.5
        };
        (0..n)
            .map(|i| {
                let mut v: Vec<f32> = (0..d).map(|_| next()).collect();
                let norm = v.iter().map(|x| x * x).sum::<f32>().sqrt();
                v.iter_mut().for_each(|x| *x /= norm);
                (i as i64, (i / 5) as i64, v)
            })
            .collect()
    }

    #[test]
    fn slow_loads_reload_less_often() {
        assert_eq!(reload_after(Duration::from_millis(200)), MIN_RELOAD);
        assert_eq!(reload_after(Duration::from_secs(3)), Duration::from_secs(60));
        assert_eq!(reload_after(Duration::from_secs(60)), Duration::from_secs(300));
    }

    #[test]
    fn scores_match_naive_dot() {
        // Odd sizes: rows across block boundaries, dims not a multiple of the lane count.
        for (n, d) in [(1, 3), (1500, 13), (2100, 768)] {
            let rows = random_rows(n, d, 7 + d as u64);
            let q = random_rows(1, d, 99).remove(0).2;
            let naive: Vec<f32> = rows
                .iter()
                .map(|(_, _, v)| v.iter().zip(&q).map(|(a, b)| f16::from_f32(*a).to_f32() * b).sum())
                .collect();
            let m = Matrix::from_rows(d, rows);
            let s = m.scores(&q);
            assert_eq!(s.len(), n);
            for (a, b) in s.iter().zip(&naive) {
                assert!((a - b).abs() < 1e-5, "{a} vs {b}");
            }
        }
    }

    /// Brute-force meaning search cost: `cargo test --release --lib bench_scores -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn bench_scores_50k_768() {
        let (n, d) = (50_000, 768);
        let m = Matrix::from_rows(d, random_rows(n, d, 42));
        let q = random_rows(1, d, 4242).remove(0).2;
        let _ = m.scores(&q); // warm up
        let runs = 20;
        let t = Instant::now();
        let mut sink = 0f32;
        for _ in 0..runs {
            sink += m.scores(&q)[n / 2];
        }
        let per = t.elapsed() / runs;
        let t = Instant::now();
        for _ in 0..runs {
            let s = m.scores(&q);
            sink += crate::search::fusion::z_scores_by_modality(&s, &m.images)[0];
        }
        let with_z = t.elapsed() / runs;
        eprintln!("scores {n}x{d}: {per:?}/query, with z-scores {with_z:?}/query ({sink})");
    }
}
