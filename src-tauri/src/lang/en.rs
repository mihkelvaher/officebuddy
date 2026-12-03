use super::LanguageModule;
use rust_stemmers::{Algorithm, Stemmer};

pub(super) struct English(Stemmer);

impl English {
    pub(super) fn new() -> Self {
        Self(Stemmer::create(Algorithm::English))
    }
}

impl LanguageModule for English {
    fn code(&self) -> &'static str {
        "en"
    }
    fn name(&self) -> &'static str {
        "English"
    }
    fn description(&self) -> &'static str {
        "Finds English words with related endings, like “runs” and “running”."
    }
    fn terms(&self, token: &str) -> Vec<String> {
        const STOPWORDS: &[&str] = &[
            "a", "an", "and", "are", "as", "at", "be", "been", "but", "by", "for", "from", "had",
            "has", "have", "he", "her", "his", "i", "in", "is", "it", "its", "of", "on", "or",
            "our", "she", "that", "the", "their", "them", "there", "they", "this", "to", "was",
            "we", "were", "with", "you", "your",
        ];
        if STOPWORDS.contains(&token) {
            return Vec::new();
        }
        vec![self.0.stem(token).into_owned()]
    }
}
