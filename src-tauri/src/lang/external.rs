//! Language modules loaded at runtime from `officebuddy_data/modules/<dir>/`.
//!
//! A module directory holds a `module.json` manifest, a shared library with the
//! C ABI below and whatever data files the library needs (the Vabamorf module
//! in `modules/vabamorf/` ships `et.dct`). Loading is dynamic on purpose: the
//! Estonian module wraps LGPL code that must stay a separately replaceable
//! library, never linked into the app.
//!
//! ```text
//! module.json: {"code":"et","name":"…","description":"…","quality":"full","abi":1,"library":"libob_lang_et.dylib"}
//! int   ob_lang_abi_version(void);                       // must be ABI_VERSION
//! void* ob_lang_open(const char* data_dir_utf8);          // NULL on failure
//! int   ob_lang_terms(void*, const char* token_utf8, char* out, int out_len);
//!       // writes "lemma\nlemma\n+part\n+part\0"; returns bytes needed without NUL
//!       // (retry with a bigger buffer if >= out_len), 0 = no analysis, <0 = error
//! void  ob_lang_close(void*);
//! // Optional (same ABI 1; a module without it simply has no spell checker):
//! int   ob_lang_spell(void*, const char* word_utf8, char* out, int out_len);
//!       // 1 = correct, 0 = misspelled ("sugg\nsugg\0" in out when out_len > 0),
//!       // <= -3 = suggestions need -(r) - 1 bytes (retry), -1 = error
//! ```
//!
//! A handle is not thread-safe, so every call goes through a mutex. Loaded
//! libraries are cached for the life of the process (the registry is rebuilt on
//! every settings change; the dictionary should be read once and the library is
//! never unloaded while a module might still be in use).

use super::{fold, LanguageModule, Spelling};
use crate::paths::DataPaths;
use libloading::Library;
use parking_lot::Mutex;
use serde::Deserialize;
use std::{
    collections::HashMap,
    ffi::{c_char, c_int, c_void, CString},
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
};

pub const ABI_VERSION: c_int = 1;
/// Index compound parts ("raamatupidamisaruanne" → "raamat", "pidamine", "aru",
/// "anne") so a search for a part finds the compound. Query words get the same
/// terms (OR-ed), which also widens queries; see modules/vabamorf/README.md.
const COMPOUND_PARTS: bool = true;
/// Longer tokens (hashes, URLs glued together) skip the analyzer.
const MAX_TOKEN_BYTES: usize = 64;

#[derive(Deserialize)]
struct Manifest {
    code: String,
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default = "full")]
    quality: String,
    abi: c_int,
    library: String,
}

fn full() -> String {
    "full".into()
}

type AbiVersionFn = unsafe extern "C" fn() -> c_int;
type OpenFn = unsafe extern "C" fn(*const c_char) -> *mut c_void;
type TermsFn = unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_char, c_int) -> c_int;
type CloseFn = unsafe extern "C" fn(*mut c_void);
type SpellFn = unsafe extern "C" fn(*mut c_void, *const c_char, *mut c_char, c_int) -> c_int;
/// Words longer than this are never sent to the spell checker.
const MAX_SPELL_BYTES: usize = 100;
/// Upper bound for one word's suggestion list (the plugin returns at most ~5).
const MAX_SUGGESTION_BYTES: usize = 64 * 1024;

struct Handle(*mut c_void);
// SAFETY: the handle is only used while holding `Plugin::handle`'s mutex, and
// the plugin documents that a handle may be used from any thread when calls are
// serialized.
unsafe impl Send for Handle {}

struct Plugin {
    code: &'static str,
    name: &'static str,
    description: &'static str,
    quality: &'static str,
    handle: Mutex<Handle>,
    terms: TermsFn,
    /// `ob_lang_spell`, if this build of the module has it.
    spell: Option<SpellFn>,
    close: CloseFn,
    // Keeps the code behind `terms`/`close` mapped; dropped after `Drop::drop`.
    _lib: Library,
}

impl Drop for Plugin {
    fn drop(&mut self) {
        let handle = self.handle.get_mut();
        // SAFETY: handle came from this library's ob_lang_open and is closed once.
        unsafe { (self.close)(handle.0) };
    }
}

impl Plugin {
    fn load(dir: &Path) -> anyhow::Result<Self> {
        let manifest: Manifest =
            serde_json::from_slice(&std::fs::read(dir.join("module.json"))?)?;
        anyhow::ensure!(
            manifest.abi == ABI_VERSION,
            "module.json abi {} != {ABI_VERSION}",
            manifest.abi
        );
        let file = library_file(&manifest)?;
        let dir_c = CString::new(
            dir.to_str()
                .ok_or_else(|| anyhow::anyhow!("module path is not UTF-8"))?,
        )?;
        // SAFETY: loading runs the library's initializers. Only libraries placed
        // in the app's own data directory are loaded.
        let lib = unsafe { Library::new(dir.join(file))? };
        // SAFETY: symbol types match the documented C ABI.
        unsafe {
            let version = *lib.get::<AbiVersionFn>(b"ob_lang_abi_version\0")?;
            let open = *lib.get::<OpenFn>(b"ob_lang_open\0")?;
            let terms = *lib.get::<TermsFn>(b"ob_lang_terms\0")?;
            let close = *lib.get::<CloseFn>(b"ob_lang_close\0")?;
            let spell = lib.get::<SpellFn>(b"ob_lang_spell\0").ok().map(|f| *f);
            let abi = version();
            anyhow::ensure!(abi == ABI_VERSION, "library abi {abi} != {ABI_VERSION}");
            let handle = open(dir_c.as_ptr());
            anyhow::ensure!(!handle.is_null(), "ob_lang_open failed (missing data files?)");
            let leak = |s: String| -> &'static str { Box::leak(s.into_boxed_str()) };
            Ok(Self {
                code: leak(manifest.code),
                name: leak(manifest.name),
                description: leak(manifest.description),
                quality: leak(manifest.quality),
                handle: Mutex::new(Handle(handle)),
                terms,
                spell,
                close,
                _lib: lib,
            })
        }
    }

    /// Raw analyzer output lines, or None on error.
    fn raw_terms(&self, token: &str) -> Option<String> {
        let token = CString::new(token).ok()?;
        let mut buf = vec![0u8; 256];
        let handle = self.handle.lock();
        loop {
            let len = c_int::try_from(buf.len()).ok()?;
            // SAFETY: buffer is valid for `len` bytes; handle is locked.
            let need =
                unsafe { (self.terms)(handle.0, token.as_ptr(), buf.as_mut_ptr().cast(), len) };
            let need = usize::try_from(need).ok()?;
            if need < buf.len() {
                buf.truncate(need);
                return String::from_utf8(buf).ok();
            }
            buf.resize(need + 1, 0);
        }
    }
}

impl Plugin {
    /// Spell one word as written (case matters). None: no speller in this module, or an error.
    fn spell(&self, word: &str, suggest: bool) -> Option<Spelling> {
        let spell = self.spell?;
        if word.is_empty() || word.len() > MAX_SPELL_BYTES {
            return None;
        }
        let word = CString::new(word).ok()?;
        let handle = self.handle.lock();
        if !suggest {
            // SAFETY: NULL/0 output is allowed by the ABI; handle is locked.
            let r = unsafe { spell(handle.0, word.as_ptr(), std::ptr::null_mut(), 0) };
            return verdict(r, Vec::new());
        }
        let mut buf = vec![0u8; 256];
        loop {
            let len = c_int::try_from(buf.len()).ok()?;
            // SAFETY: buffer is valid for `len` bytes; handle is locked.
            let r = unsafe { spell(handle.0, word.as_ptr(), buf.as_mut_ptr().cast(), len) };
            if r <= -3 {
                let need = usize::try_from(-(r as i64) - 2).ok()?;
                if need >= MAX_SUGGESTION_BYTES || need < buf.len() {
                    return None;
                }
                buf.resize(need + 1, 0);
                continue;
            }
            let suggestions = if r == 0 {
                let end = buf.iter().position(|&b| b == 0).unwrap_or(0);
                parse_suggestions(std::str::from_utf8(&buf[..end]).ok()?)
            } else {
                Vec::new()
            };
            return verdict(r, suggestions);
        }
    }
}

fn verdict(r: c_int, suggestions: Vec<String>) -> Option<Spelling> {
    match r {
        1 => Some(Spelling::Correct),
        0 => Some(Spelling::Misspelled(suggestions)),
        _ => None,
    }
}

fn parse_suggestions(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for s in raw.lines().map(str::trim).filter(|s| !s.is_empty()) {
        if !out.iter().any(|o| o == s) {
            out.push(s.to_owned());
        }
    }
    out
}

/// The manifest's library as a plain file name inside the module directory.
fn library_file(manifest: &Manifest) -> anyhow::Result<&Path> {
    let file = Path::new(&manifest.library);
    anyhow::ensure!(
        file.components().count() == 1 && matches!(file.components().next(), Some(std::path::Component::Normal(_))),
        "library must be a file name inside the module directory"
    );
    Ok(file)
}

/// Parses plugin output into folded terms: lemmas, then (optionally) compound parts.
fn parse_terms(raw: &str, parts: bool) -> Vec<String> {
    raw.lines()
        .filter_map(|line| match line.strip_prefix('+') {
            Some(part) if parts => Some(part),
            Some(_) => None,
            None => Some(line),
        })
        .map(fold)
        .filter(|t| !t.is_empty())
        .collect()
}

pub(super) struct ExternalModule {
    plugin: Arc<Plugin>,
    /// Built-in module for the same language: stopwords and error fallback.
    builtin: Box<dyn LanguageModule>,
}

impl LanguageModule for ExternalModule {
    fn code(&self) -> &'static str {
        self.plugin.code
    }
    fn name(&self) -> &'static str {
        self.plugin.name
    }
    fn description(&self) -> &'static str {
        self.plugin.description
    }
    fn quality(&self) -> &'static str {
        self.plugin.quality
    }
    fn terms(&self, token: &str) -> Vec<String> {
        self.terms_with(token, COMPOUND_PARTS)
    }
    fn can_spell(&self) -> bool {
        self.plugin.spell.is_some()
    }
    fn spell(&self, word: &str, suggest: bool) -> Option<Spelling> {
        self.plugin.spell(word, suggest)
    }
    fn query_terms(&self, token: &str) -> Vec<String> {
        // Lemmas only: compound parts are indexed so "aruanne" finds "raamatupidamisaruanne",
        // but a query for a compound must not expand to its parts.
        self.terms_with(token, false)
    }
}

impl ExternalModule {
    fn terms_with(&self, token: &str, compound_parts: bool) -> Vec<String> {
        let basic = self.builtin.terms(token);
        if basic.is_empty() {
            return basic; // stopword
        }
        if token.len() > MAX_TOKEN_BYTES {
            return basic;
        }
        let Some(raw) = self.plugin.raw_terms(token) else {
            return basic;
        };
        let mut terms = vec![token.to_owned()];
        for term in parse_terms(&raw, compound_parts) {
            // Drop compound parts that are stopwords ("tal" → "tema").
            if !terms.contains(&term) && (term == token || !self.builtin.terms(&term).is_empty()) {
                terms.push(term);
            }
        }
        terms
    }
}

fn cache() -> &'static Mutex<HashMap<PathBuf, Arc<Plugin>>> {
    static CACHE: OnceLock<Mutex<HashMap<PathBuf, Arc<Plugin>>>> = OnceLock::new();
    CACHE.get_or_init(Default::default)
}

/// Finds `modules/*/module.json` with the given language code and wraps its
/// library around `builtin`. Returns `Err(builtin)` (after logging why) when
/// there is no usable module, so the caller keeps the built-in one.
pub(super) fn load(
    paths: &DataPaths,
    builtin: Box<dyn LanguageModule>,
) -> Result<Box<dyn LanguageModule>, Box<dyn LanguageModule>> {
    let code = builtin.code();
    for dir in candidate_dirs(paths, code) {
        let mut cache = cache().lock();
        let plugin = match cache.get(&dir) {
            Some(plugin) => plugin.clone(),
            None => match Plugin::load(&dir) {
                Ok(plugin) => {
                    log::info!("language module {code}: loaded {}", dir.display());
                    let plugin = Arc::new(plugin);
                    cache.insert(dir, plugin.clone());
                    plugin
                }
                Err(e) => {
                    log::warn!(
                        "language module {code}: {} unusable, using built-in: {e:#}",
                        dir.display()
                    );
                    continue;
                }
            },
        };
        return Ok(Box::new(ExternalModule { plugin, builtin }));
    }
    Err(builtin)
}

/// Module folders whose manifest is for `code`, in name order.
fn candidate_dirs(paths: &DataPaths, code: &str) -> Vec<PathBuf> {
    let Ok(entries) = std::fs::read_dir(paths.modules()) else {
        return vec![];
    };
    let mut dirs: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        // `.import-*`: a module being installed (or left by an interrupted install)
        .filter(|dir| !dir.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')))
        .filter(|dir| {
            std::fs::read(dir.join("module.json"))
                .ok()
                .and_then(|json| serde_json::from_slice::<serde_json::Value>(&json).ok())
                .is_some_and(|m| m.get("code").and_then(|c| c.as_str()) == Some(code))
        })
        .collect();
    dirs.sort();
    dirs
}


const MAX_MODULE_BYTES: u64 = 512 * 1024 * 1024;

/// Copy a module the user picked (a `.zip` or a folder containing `module.json`, at the top
/// or one folder down) into `modules/`, check that it loads, and retire older modules for
/// the same language. Returns the language code. The user restarts OfficeBuddy to use it.
pub(super) fn install(paths: &DataPaths, src: &Path, known_codes: &[&str]) -> anyhow::Result<String> {
    let modules = paths.modules();
    std::fs::create_dir_all(&modules)?;
    let staging = modules.join(format!(".import-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&staging)?;
    let result = (|| -> anyhow::Result<String> {
        if src.is_dir() {
            copy_tree(src, &staging, 0, &mut 0)?;
        } else {
            unzip(src, &staging)?;
        }
        let root = find_manifest_dir(&staging)
            .ok_or_else(|| anyhow::anyhow!("module.json not found in the chosen file or folder"))?;
        let manifest: Manifest = serde_json::from_slice(&std::fs::read(root.join("module.json"))?)?;
        anyhow::ensure!(
            known_codes.contains(&manifest.code.as_str()),
            "unknown language code {:?}",
            manifest.code
        );
        // Checked before anything touches it: an absolute or `../` library would point outside
        // the module (and get its quarantine flag removed below).
        let lib = root.join(library_file(&manifest)?);
        anyhow::ensure!(lib.is_file(), "the module's library file {} is missing", manifest.library);
        #[cfg(target_os = "macos")]
        {
            // The user chose this module explicitly; un-quarantine only our own copy of it.
            let _ = std::process::Command::new("xattr")
                .args(["-d", "com.apple.quarantine"])
                .arg(&lib)
                .output();
        }
        let dest = modules.join(format!("{}-{}", manifest.code, &uuid::Uuid::new_v4().simple().to_string()[..8]));
        std::fs::rename(&root, &dest)?;
        if let Err(e) = Plugin::load(&dest) {
            let _ = std::fs::remove_dir_all(&dest);
            anyhow::bail!("the module does not work on this computer: {e:#}");
        }
        // Retire other modules for this language; a loaded library may be locked (Windows),
        // so at least rename its manifest so it is never picked again.
        for entry in std::fs::read_dir(&modules)?.flatten() {
            let dir = entry.path();
            if dir == dest || !dir.is_dir() {
                continue;
            }
            let same = std::fs::read(dir.join("module.json"))
                .ok()
                .and_then(|j| serde_json::from_slice::<serde_json::Value>(&j).ok())
                .is_some_and(|m| m.get("code").and_then(|c| c.as_str()) == Some(manifest.code.as_str()));
            if same && std::fs::remove_dir_all(&dir).is_err() {
                let _ = std::fs::rename(dir.join("module.json"), dir.join("module.json.old"));
            }
        }
        Ok(manifest.code)
    })();
    let _ = std::fs::remove_dir_all(&staging);
    result
}

fn find_manifest_dir(dir: &Path) -> Option<PathBuf> {
    if dir.join("module.json").is_file() {
        return Some(dir.to_path_buf());
    }
    let subdirs: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_dir() && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with("__MACOSX")))
        .collect();
    subdirs.into_iter().find(|d| d.join("module.json").is_file())
}

fn copy_tree(src: &Path, dst: &Path, depth: usize, total: &mut u64) -> anyhow::Result<()> {
    anyhow::ensure!(depth < 4, "the folder is nested too deeply");
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)?.flatten() {
        let ft = entry.file_type()?;
        let to = dst.join(entry.file_name());
        if ft.is_dir() {
            copy_tree(&entry.path(), &to, depth + 1, total)?;
        } else if ft.is_file() {
            *total += entry.metadata()?.len();
            anyhow::ensure!(*total <= MAX_MODULE_BYTES, "the module is too large");
            std::fs::copy(entry.path(), to)?;
        } // symlinks are skipped
    }
    Ok(())
}

fn unzip(zip_path: &Path, dst: &Path) -> anyhow::Result<()> {
    let mut archive = zip::ZipArchive::new(std::fs::File::open(zip_path)?)
        .map_err(|_| anyhow::anyhow!("choose the module's .zip file or its folder"))?;
    let mut total = 0u64;
    for i in 0..archive.len() {
        let mut f = archive.by_index(i)?;
        let Some(rel) = f.enclosed_name() else { continue };
        anyhow::ensure!(rel.components().count() <= 4, "the archive is nested too deeply");
        let out = dst.join(rel);
        if f.is_dir() {
            std::fs::create_dir_all(&out)?;
            continue;
        }
        if f.is_symlink() {
            continue;
        }
        total += f.size();
        anyhow::ensure!(total <= MAX_MODULE_BYTES, "the module is too large");
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut w = std::fs::File::create(&out)?;
        let n = std::io::copy(&mut std::io::Read::take(&mut f, MAX_MODULE_BYTES), &mut w)?;
        anyhow::ensure!(n == f.size(), "damaged archive entry");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lang::{et::Estonian, LangRegistry};

    fn temp_paths() -> DataPaths {
        let root = std::env::temp_dir().join(format!("ob-lang-ext-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(root.join("modules")).unwrap();
        DataPaths { root }
    }

    #[test]
    fn missing_or_broken_modules_fall_back_to_builtin() {
        let paths = DataPaths { root: std::env::temp_dir().join("ob-lang-ext-does-not-exist") };
        assert!(load(&paths, Box::new(Estonian)).is_err());

        let paths = temp_paths();
        let modules = paths.modules();
        assert!(load(&paths, Box::new(Estonian)).is_err(), "empty modules dir");

        // Garbage manifest, manifest for another language, wrong ABI, path escape,
        // and a "library" that is not a shared library at all.
        let write = |dir: &str, json: &str| {
            std::fs::create_dir_all(modules.join(dir)).unwrap();
            std::fs::write(modules.join(dir).join("module.json"), json).unwrap();
        };
        write("garbage", "{not json");
        write("other", r#"{"code":"de","name":"x","abi":1,"library":"x"}"#);
        write("abi", r#"{"code":"et","name":"x","abi":99,"library":"lib.so"}"#);
        write("escape", r#"{"code":"et","name":"x","abi":1,"library":"../garbage/lib.so"}"#);
        write("notalib", r#"{"code":"et","name":"x","abi":1,"library":"lib.so"}"#);
        std::fs::write(modules.join("notalib").join("lib.so"), b"garbage bytes").unwrap();
        std::fs::write(modules.join("stray-file"), b"").unwrap();
        let module = load(&paths, Box::new(Estonian)).err().expect("falls back");
        assert_eq!(module.quality(), "basic");

        let registry = LangRegistry::new(&["et".into()], &paths);
        assert_eq!(registry.query_terms("majade")[0][0], "majade");
        std::fs::remove_dir_all(&paths.root).unwrap();
    }

    #[test]
    fn install_rejects_library_outside_the_module() {
        let paths = temp_paths();
        let outside = paths.root.join("outside.dylib");
        std::fs::write(&outside, b"x").unwrap();
        #[cfg(target_os = "macos")]
        let quarantined = || {
            std::process::Command::new("xattr").args(["-p", "com.apple.quarantine"]).arg(&outside).output().unwrap().status.success()
        };
        #[cfg(target_os = "macos")]
        {
            let set = std::process::Command::new("xattr")
                .args(["-w", "com.apple.quarantine", "0081;00000000;Test;"])
                .arg(&outside)
                .status()
                .unwrap();
            assert!(set.success() && quarantined());
        }
        for lib in [outside.to_string_lossy().into_owned(), "../outside.dylib".into()] {
            let src = paths.root.join(format!("src-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&src).unwrap();
            let json = serde_json::json!({"code":"et","name":"x","abi":1,"library":lib});
            std::fs::write(src.join("module.json"), json.to_string()).unwrap();
            let err = install(&paths, &src, &["et"]).unwrap_err().to_string();
            assert!(err.starts_with("library must be a file name"), "{lib}: {err}");
        }
        #[cfg(target_os = "macos")]
        assert!(quarantined(), "a file outside the module keeps its quarantine flag");
        // nothing left behind in modules/
        assert_eq!(std::fs::read_dir(paths.modules()).unwrap().count(), 0);
        std::fs::remove_dir_all(&paths.root).unwrap();
    }

    #[test]
    fn staging_folders_are_not_loaded() {
        let paths = temp_paths();
        let staging = paths.modules().join(".import-1234");
        std::fs::create_dir_all(&staging).unwrap();
        std::fs::write(staging.join("module.json"), r#"{"code":"et","name":"x","abi":1,"library":"lib.so"}"#).unwrap();
        assert!(candidate_dirs(&paths, "et").is_empty());
        std::fs::create_dir_all(paths.modules().join("et-1")).unwrap();
        std::fs::copy(staging.join("module.json"), paths.modules().join("et-1").join("module.json")).unwrap();
        assert_eq!(candidate_dirs(&paths, "et"), [paths.modules().join("et-1")]);
        std::fs::remove_dir_all(&paths.root).unwrap();
    }

    #[test]
    fn parses_lemmas_and_compound_parts() {
        let raw = "Raamatupidamisaruanne\n+raamat\n+pidamine\n\n";
        assert_eq!(
            parse_terms(raw, true),
            ["raamatupidamisaruanne", "raamat", "pidamine"]
        );
        assert_eq!(parse_terms(raw, false), ["raamatupidamisaruanne"]);
        assert!(parse_terms("", true).is_empty());
    }

    /// Needs the built plugin: `modules/vabamorf/build.sh`, then
    /// `cargo test --lib lang::external -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn vabamorf_plugin_lemmatizes() {
        let paths = DataPaths {
            root: Path::new(env!("CARGO_MANIFEST_DIR")).join("../officebuddy_data"),
        };
        let started = std::time::Instant::now();
        let module = load(&paths, Box::new(Estonian))
            .ok()
            .expect("build the plugin with modules/vabamorf/build.sh first");
        println!("load: {:?}", started.elapsed());
        assert_eq!(module.quality(), "full");

        let terms = |w: &str| module.terms(w);
        println!("koosolekul → {:?}", terms("koosolekul"));
        println!("majade → {:?}", terms("majade"));
        println!("raamatupidamisaruanne → {:?}", terms("raamatupidamisaruanne"));
        println!("tallinnas → {:?}", terms("tallinnas"));
        println!("läks → {:?}", terms("läks"));
        assert!(terms("koosolekul").contains(&"koosolek".into()));
        assert!(terms("majade").contains(&"maja".into()));
        assert!(terms("läks").contains(&"minema".into()));
        let compound = terms("raamatupidamisaruanne");
        assert!(compound.contains(&"raamat".into()) && compound.contains(&"pidamine".into()));
        assert!(terms("ja").is_empty(), "stopwords stay stopwords");
        assert_eq!(terms("xyzqwe")[0], "xyzqwe");

        // Registry prefers the external module over the built-in one.
        let registry = LangRegistry::new(&["et".into()], &paths);
        let forms = registry.query_terms("maja majade majas majja");
        assert!(forms.iter().all(|f| f.contains(&"maja".to_string())), "{forms:?}");

        let words: Vec<String> = "Koosolekul arutati eelarvest tulenevaid muudatusi ning \
            raamatupidamisaruanne kinnitati ühehäälselt. Järgmine koosolek toimub Tallinnas \
            maakonnavalitsuse hoones, kus lepingud allkirjastatakse ja töötasud makstakse."
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(fold)
            .collect();
        let rounds = 200;
        let started = std::time::Instant::now();
        for _ in 0..rounds {
            for w in &words {
                std::hint::black_box(module.terms(w));
            }
        }
        let per = started.elapsed() / (rounds * words.len()) as u32;
        println!("{} tokens x {rounds}: {per:?} per token", words.len());

        // Concurrent callers are serialized by the mutex and must not crash.
        let module: Arc<dyn LanguageModule> = Arc::from(module);
        let threads: Vec<_> = (0..4)
            .map(|_| {
                let module = module.clone();
                let words = words.clone();
                std::thread::spawn(move || {
                    for w in words.iter().cycle().take(2000) {
                        std::hint::black_box(module.terms(w));
                    }
                })
            })
            .collect();
        threads.into_iter().for_each(|t| t.join().unwrap());
    }
}
