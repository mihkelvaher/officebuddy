//! In-memory copy of all chunk embeddings for brute-force meaning search.
//!
//! Stored as f16 (half the RAM of f32: 70k vectors ≈ 108 MB) and converted to f32 in blocks
//! of 1024 rows while scoring. Loaded lazily on the first meaning query, reloaded when the
//! indexer has written new embeddings (generation counter, at most every 30 s), dropped
//! after 5 minutes without searches.

use half::f16;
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
    data: Vec<f16>,
}

struct Cached {
    fingerprint: String,
    generation: u64,
    loaded_at: Instant,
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

    pub fn from_rows(dims: usize, rows: Vec<(i64, i64, Vec<f32>)>) -> Self {
        let mut m = Matrix { dims, chunk_ids: vec![], file_ids: vec![], images: vec![], data: vec![] };
        for (c, f, v) in rows {
            if v.len() == dims {
                m.chunk_ids.push(c);
                m.file_ids.push(f);
                m.images.push(false);
                m.data.extend(v.into_iter().map(f16::from_f32));
            }
        }
        m
    }

    /// Load all embeddings of the current model.
    pub fn load(conn: &Connection, fingerprint: &str) -> anyhow::Result<Self> {
        let mut st = conn.prepare(
            "SELECT id, file_id, embedding, modality = 'image' FROM chunks
             WHERE embedding IS NOT NULL AND embed_model = ?1 ORDER BY id",
        )?;
        let mut rows = st.query([fingerprint])?;
        let mut m = Matrix { dims: 0, chunk_ids: vec![], file_ids: vec![], images: vec![], data: vec![] };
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
            m.chunk_ids.push(r.get(0)?);
            m.file_ids.push(r.get(1)?);
            m.images.push(r.get::<_, bool>(3)?);
            m.data.extend(blob.chunks_exact(2).map(|c| f16::from_le_bytes([c[0], c[1]])));
        }
        m.data.shrink_to_fit();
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
        for block in self.data.chunks(BLOCK * d) {
            let buf = &mut buf[..block.len()];
            for (o, h) in buf.iter_mut().zip(block) {
                *o = h.to_f32();
            }
            for row in buf.chunks_exact(d) {
                out.push(row.iter().zip(q).map(|(a, b)| a * b).sum());
            }
        }
        out
    }
}

/// The current matrix for `fingerprint`, loading it if needed. None when no embeddings exist.
pub fn get(conn: &Connection, fingerprint: &str) -> anyhow::Result<Option<Arc<Matrix>>> {
    let generation = GENERATION.load(Ordering::Relaxed);
    let mut cache = CACHE.lock();
    if let Some(c) = cache.as_mut() {
        if c.fingerprint == fingerprint
            && (c.generation == generation || c.loaded_at.elapsed() < MIN_RELOAD)
        {
            c.last_used = Instant::now();
            return Ok((!c.matrix.is_empty()).then(|| c.matrix.clone()));
        }
    }
    *cache = None; // free the old copy before loading the new one
    let matrix = Arc::new(Matrix::load(conn, fingerprint)?);
    let now = Instant::now();
    *cache = Some(Cached {
        fingerprint: fingerprint.to_string(),
        generation,
        loaded_at: now,
        last_used: now,
        matrix: matrix.clone(),
    });
    Ok((!matrix.is_empty()).then_some(matrix))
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
}
