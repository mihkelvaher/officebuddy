//! DigUp hybrid ranking (docs/research/digup.md §3.3) — NOT reciprocal rank fusion.
//!
//! meaning: z-score of each chunk's cosine against all stored chunks of the same modality
//!          (σ floored at 0.02), best chunk per file. Text and pictures are standardized
//!          separately: text→picture cosines run much lower (~0.73 vs. text→text), so on a
//!          shared scale pictures would never stand out (DigUp's per-modality centering).
//! words:   coverage = fraction of query words found anywhere in the file (text or name).
//! score  = meaningWeight·max(z,0) + wordsWeight·coverage^1.5
//! A file qualifies when z ≥ 2 (stands out in meaning) or coverage ≥ 0.5.

pub const SIGMA_FLOOR: f32 = 0.02;
pub const Z_GATE: f32 = 2.0;
pub const WORD_WEIGHT: f32 = 2.0;
pub const MIN_COVERAGE: f32 = 0.5;
pub const STRONG_FRACTION: f32 = 0.5;

/// z-scores of cosines of one modality (centered on its mean, σ floored).
pub fn z_scores(cos: &[f32]) -> Vec<f32> {
    if cos.is_empty() {
        return vec![];
    }
    let n = cos.len() as f64;
    let mean = cos.iter().map(|&c| c as f64).sum::<f64>() / n;
    let var = cos.iter().map(|&c| (c as f64 - mean).powi(2)).sum::<f64>() / n;
    let sigma = var.sqrt().max(SIGMA_FLOOR as f64);
    cos.iter().map(|&c| ((c as f64 - mean) / sigma) as f32).collect()
}

/// z-scores computed per modality: `image[i]` tells whether row `i` is a picture. Each group is
/// standardized against its own mean and σ, then the results are merged back in row order.
pub fn z_scores_by_modality(cos: &[f32], image: &[bool]) -> Vec<f32> {
    if !image.iter().any(|&b| b) {
        return z_scores(cos);
    }
    let mut out = vec![0f32; cos.len()];
    for want in [false, true] {
        let idx: Vec<usize> = (0..cos.len()).filter(|&i| image.get(i).copied().unwrap_or(false) == want).collect();
        let z = z_scores(&idx.iter().map(|&i| cos[i]).collect::<Vec<_>>());
        for (k, &i) in idx.iter().enumerate() {
            out[i] = z[k];
        }
    }
    out
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Signals {
    /// Fraction of query words matched anywhere in the file (0..=1).
    pub coverage: f32,
    /// Best meaning z-score of the file's chunks, if meaning search ran.
    pub best_z: Option<f32>,
}

impl Signals {
    pub fn meaning_hit(&self) -> bool {
        self.best_z.is_some_and(|z| z >= Z_GATE)
    }
    pub fn qualifies(&self) -> bool {
        self.meaning_hit() || self.coverage >= MIN_COVERAGE
    }
    pub fn score(&self, lookup: bool) -> f32 {
        let (mw, ww) = if lookup { (0.5, WORD_WEIGHT * 2.0) } else { (1.0, WORD_WEIGHT) };
        mw * self.best_z.unwrap_or(0.0).max(0.0) + ww * self.coverage.clamp(0.0, 1.0).powf(1.5)
    }
}

pub fn coverage(matched_words: u32, total_words: usize) -> f32 {
    if total_words == 0 {
        0.0
    } else {
        matched_words.count_ones() as f32 / total_words as f32
    }
}

/// "Strong" results score ≥ half the top score; the rest are shown as weaker matches.
pub fn strong_flags(scores: &[f32]) -> Vec<bool> {
    let top = scores.iter().cloned().fold(f32::MIN, f32::max);
    scores.iter().map(|&s| top > 0.0 && s >= STRONG_FRACTION * top).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn z_scores_standardize_and_floor_sigma() {
        let z = z_scores(&[0.5, 0.5, 0.5, 0.5]);
        assert!(z.iter().all(|&v| v.abs() < 1e-6));
        // Tiny spread: sigma floor 0.02 keeps a 0.01 difference from looking huge.
        let z = z_scores(&[0.70, 0.70, 0.70, 0.71]);
        assert!(z[3] < 0.5, "{z:?}");
        // One clear outlier among many similar.
        let mut cos = vec![0.30f32; 99];
        cos.push(0.60);
        let z = z_scores(&cos);
        assert!(z[99] > Z_GATE && z[0] < 0.0, "{}", z[99]);
        assert!(z_scores(&[]).is_empty());
    }

    #[test]
    fn modalities_are_standardized_separately() {
        // Text cosines around 0.80, picture cosines around 0.20: one picture stands out among
        // pictures although its raw cosine is far below every text cosine.
        let mut cos: Vec<f32> = (0..50).map(|i| 0.80 + (i % 5) as f32 * 0.01).collect();
        let mut img = vec![false; 50];
        cos.extend((0..20).map(|i| if i == 7 { 0.40 } else { 0.20 + (i % 3) as f32 * 0.01 }));
        img.extend(vec![true; 20]);
        let z = z_scores_by_modality(&cos, &img);
        assert!(z[50 + 7] > Z_GATE, "{}", z[57]);
        assert!(z[50..].iter().enumerate().filter(|(i, _)| *i != 7).all(|(_, &v)| v < Z_GATE));
        // On a shared scale the picture would sink below the mean.
        assert!(z_scores(&cos)[57] < 0.0);
        // Text-only input: same as z_scores.
        assert_eq!(z_scores_by_modality(&cos[..50], &img[..50]), z_scores(&cos[..50]));
    }

    #[test]
    fn coverage_fraction() {
        assert_eq!(coverage(0b101, 3), 2.0 / 3.0);
        assert_eq!(coverage(0, 0), 0.0);
        assert_eq!(coverage(0b1111, 4), 1.0);
    }

    #[test]
    fn fusion_scores_and_gates() {
        let both = Signals { coverage: 1.0, best_z: Some(3.0) };
        let words = Signals { coverage: 1.0, best_z: Some(0.5) };
        let meaning = Signals { coverage: 0.0, best_z: Some(2.5) };
        let weak = Signals { coverage: 0.34, best_z: Some(1.9) };
        assert!(both.qualifies() && words.qualifies() && meaning.qualifies());
        assert!(!weak.qualifies());
        assert!((both.score(false) - 5.0).abs() < 1e-5);
        assert!((words.score(false) - 2.5).abs() < 1e-5);
        assert!((meaning.score(false) - 2.5).abs() < 1e-5);
        // coverage^1.5 with word weight 2
        let half = Signals { coverage: 0.5, best_z: None };
        assert!((half.score(false) - 2.0 * 0.5f32.powf(1.5)).abs() < 1e-5);
        // negative z never subtracts
        assert_eq!(Signals { coverage: 0.0, best_z: Some(-3.0) }.score(false), 0.0);
        // lookup mode: words x4, meaning x0.5
        assert!((both.score(true) - (1.5 + 4.0)).abs() < 1e-5);
        assert!(words.score(true) > meaning.score(true));
    }

    #[test]
    fn strong_is_half_of_top() {
        assert_eq!(strong_flags(&[4.0, 2.0, 1.9]), vec![true, true, false]);
        assert!(strong_flags(&[]).is_empty());
    }
}
