use super::LanguageModule;
use tantivy_stemmers::algorithms::estonian_freienthal;

pub(super) struct Estonian;

impl LanguageModule for Estonian {
    fn code(&self) -> &'static str {
        "et"
    }
    fn name(&self) -> &'static str {
        "Estonian"
    }
    fn description(&self) -> &'static str {
        "Finds Estonian words with related endings, like “majad” and “majas”."
    }
    fn terms(&self, token: &str) -> Vec<String> {
        const STOPWORDS: &[&str] = &[
            "aga", "ei", "ega", "ehk", "et", "ja", "juba", "ka", "kas", "kes", "kui", "kuid",
            "kõik", "ma", "me", "meie", "mida", "midagi", "mis", "mitte", "mu", "mul", "nad",
            "nagu", "neid", "neil", "nende", "ning", "nii", "nüüd", "ole", "oleks", "olema",
            "olen", "oli", "olid", "on", "ongi", "sa", "seda", "see", "seal", "selle", "sest",
            "siin", "siis", "sina", "ta", "te", "teie", "tema", "vaid", "veel", "või", "ühe",
            "üks",
        ];
        if STOPWORDS.contains(&token) {
            return Vec::new();
        }
        vec![estonian_freienthal(token).into_owned()]
    }
}
