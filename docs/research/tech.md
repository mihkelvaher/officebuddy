# OfficeBuddy - Technology Research (2026-12-03)

Legend: **[V]** = verified today via crates.io / HF API / docs; **[K]** = from background knowledge, not re-verified (check before committing).
No models were downloaded; sizes come from the HF tree API.

---------------------------------------------------------------------
## 0. TL;DR
| Area | Recommendation |
|---|---|
| LLM runtime | `llama-cpp-2` in-process (one process, embeddings + chat), static link. `metal` on macOS arm64 (auto-enabled), `vulkan` on Windows with CPU fallback build. |
| Chat model | Gemma 4 **E2B-it** Q4 (~2.6-3.1 GB file), optional E4B (~5 GB) as "better" tier. |
| Embeddings | **EmbeddingGemma 2** (released 2026-10-06, 740M multimodal, text tower ~270M). GGUF Q8_0 310 MB or UD-Q4_K_XL 176 MB. Truncate to 256 dims. |
| Estonian | Vabamorf (LGPL) as an *optional, dynamically separated* module; Snowball Estonian stemmer (BSD, via compiled .sbl -> Rust) as the default light stemmer. Pluggable `LanguageModule` trait. |
| Office read | calamine (xlsx/ods), `zip`+`quick-xml` (docx/pptx/odt, own thin extractors), `pdfium-render` or `pdf-extract`/`lopdf` (pdf), `rtf-parser`. |
| Office edit v1 | docx: TipTap (ProseMirror) via mammoth (docx->HTML) + `docx` (JS) export, with explicit fidelity warning; xlsx: SheetJS CE + a light grid (Univer is too heavy for v1); pdf: pdf.js view-only. |
| Vector store | SQLite (rusqlite bundled) + FTS5, vectors as int8/f16 BLOBs with **brute-force SIMD scan in Rust**. sqlite-vec optional later. |
| Frontend | **Svelte 5** + Vite; **CodeMirror 6** (not Monaco). |

---------------------------------------------------------------------
## 1. LLM runtime in Rust

### Options
| Option | State [V] | Verdict |
|---|---|---|
| [`llama-cpp-2`](https://crates.io/crates/llama-cpp-2) (utilityai/llama-cpp-rs) | **0.1.161** (2026-11-03); main branch already at 0.1.162; releases follow llama.cpp weekly | **Recommended** |
| [`llama_cpp`](https://crates.io/crates/llama_cpp) | 0.3.2, last update **2024-04-29** - dead; will not know `gemma4` arch or EmbeddingGemma 2 | Reject |
| `llama-server` sidecar (Tauri `externalBin`) | Official llama.cpp release binaries exist for macOS arm64 (Metal), Windows (CPU/Vulkan/CUDA) | Good fallback / plan B |

### Why in-process `llama-cpp-2`
- One process hosts both the embedding model (`with_embeddings(true)`, mean pooling) and chat model; single memory budget, no port management, no extra AV-flagged .exe on Windows, trivial lifecycle (app quits -> model freed).
- Features [V] (from main `Cargo.toml`): `metal`, `vulkan`, `cuda`, `opencl`, `openmp` (default), `common` (default, JSON-schema->grammar, ~14 MB static lib), `mtmd` (multimodal), `llguidance`, `static-stdcxx`, `dynamic-backends`, `system-ggml`, `webgpu`, `rocm`, `mkl`. `metal` is **automatically enabled** on `macos + aarch64` via a target-specific dependency.
- Build cost: needs CMake + C++ toolchain (Xcode CLT on Mac; MSVC Build Tools + CMake on Windows; Vulkan SDK for `vulkan` on Windows - `glslc` + headers). First build 5-10 min; CI cache `target/` and `llama-cpp-sys-2` out dir.
- Downsides: wrapper lags llama.cpp by days; **no OpenAI-compat tool-call parsing** in the Rust wrapper (only `LlamaModel::apply_chat_template` with plain role/content messages and `chat_template()`) [V by grep of `model.rs`]. llama.cpp's own `common/chat` tool-call parsers live in the server, not exposed here. So tool-calling is app-side (see below).
- Gemma 4 (`gemma4` arch) needs a recent llama.cpp; 0.1.161 (Nov 2026) is far after Gemma 4 support. EmbeddingGemma 2 needs llama.cpp >= **b11454** (PR [#30054](https://github.com/ggml-org/llama.cpp/pull/30054), merged 2026-10-06) - confirm the vendored submodule of the sys crate is newer than that (it should be at 0.1.161; **check `llama-cpp-sys-2/llama.cpp` commit**).

### Recommended Cargo
```toml
# src-tauri/Cargo.toml
[dependencies]
llama-cpp-2 = { version = "0.1.161", default-features = false, features = ["common", "static-stdcxx"] }

[target.'cfg(target_os = "macos")'.dependencies]
# metal auto-enabled on aarch64 by the crate; being explicit is harmless
llama-cpp-2 = { version = "0.1.161", default-features = false, features = ["common", "metal"] }

[features]
default = []
gpu-vulkan = ["llama-cpp-2/vulkan"]   # Windows "GPU" build; ship CPU build as default
```
Notes:
- Drop `openmp` on macOS if linking trouble (Metal does the heavy lifting; Apple libomp is not shipped). On Windows keep `openmp` for CPU speed.
- Ship **two Windows installers/variants** (or one with `dynamic-backends`): CPU (AVX2) and Vulkan. Vulkan on iGPUs in office PCs is frequently *slower or flaky* vs. AVX2 CPU for a 2B model; default to CPU, offer "GPU acceleration (beta)" toggle. [K]
- Mac Apple Silicon: set `n_gpu_layers = 999`; E2B Q4 runs ~50-100+ tok/s on M-series. [K]
- `unsafe` global `LlamaBackend::init()` once; guard with a `OnceLock`. Run inference on a dedicated thread pool (not tokio workers); use `mpsc` to stream tokens to the frontend via Tauri `Channel`.

### Tool calling / chat templates with Gemma 4
- Gemma 4 turn format [V via Unsloth docs]: `<|turn>user ... <turn|>`, `<|turn>model`; supports a real `system` role. Thinking: put `<|think|>` at start of system prompt; output wrapped in `<|channel>thought ... <channel|>`. Disable thinking via template kwarg `enable_thinking=false`; **don't feed thought blocks back** in history.
- Recommended sampling [V]: temp 1.0, top_p 0.95, top_k 64. For tool calls/JSON drop temp to ~0.2.
- Model is advertised as good at function calling, but the wire format is defined by the GGUF-embedded Jinja template. With `llama-cpp-2` you have two paths:
  1. (Recommended v1) **Own tool protocol**: system prompt describes 4-6 tools (`search_files`, `open_file`, `read_snippet`, `list_recent`...), model must answer with a single JSON object; enforce with a **GBNF grammar from JSON schema** (`common` feature -> `json_schema_to_grammar`) or `llguidance`. Robust even for a 2B model and independent of template quirks.
  2. Render the GGUF's template with `minijinja` + `tools` var and parse the model's native tool-call tokens yourself. More fragile; do later.
- Keep chat context small (4-8k) to bound KV memory; E2B has 128K max context [V] but KV cost grows.

### Plan B: sidecar
If Windows GPU/Vulkan build pain is too high: bundle upstream `llama-server` (prebuilt, per-OS) as Tauri sidecar (`bundle.externalBin`, `tauri-plugin-shell`), speak OpenAI-compat HTTP on `127.0.0.1:<random port>`. Gets you `--jinja` native tool-call parsing and `-hf` support for free, at the cost of a second process, ~+60-100 MB per OS, and macOS notarization of the extra binary. Keep the `LlmBackend` trait so either can sit behind it.

---------------------------------------------------------------------
## 2. Models

### 2.1 Gemma 4 (released ~spring 2026) [V]
Sizes (Unsloth docs): **E2B, E4B, 12B (Unified, dense), 26B-A4B (MoE), 31B**. No 1B. License of E2B: **Apache-2.0**. E2B/E4B: 128K context; larger: 256K. "E" = effective params (per-layer-embedding trick): E2B is ~5.1B total params in the safetensors but runs like ~2B compute. Multimodal (image; E2B/E4B also audio) via `mmproj-*.gguf` - skip in v1.

RAM guidance (Unsloth, total RAM incl. KV): E2B 4-bit ~4 GB, 8-bit 5-8 GB; E4B 4-bit 5.5-6 GB. 

**GGUF repos** (all exist, [V] via HF API):
| Repo | Notable files (size) |
|---|---|
| [`unsloth/gemma-4-E2B-it-GGUF`](https://huggingface.co/unsloth/gemma-4-E2B-it-GGUF) | `gemma-4-E2B-it-Q4_K_M.gguf` (3.11 GB), `gemma-4-E2B-it-UD-Q4_K_XL.gguf` (3.18 GB), `gemma-4-E2B-it-IQ4_XS.gguf` (2.98 GB), `gemma-4-E2B-it-Q8_0.gguf` (5.05 GB), `mmproj-F16.gguf` (0.99 GB), `mtp-gemma-4-E2B-it.gguf` (59 MB, speculative/MTP draft) |
| [`unsloth/gemma-4-E2B-it-qat-GGUF`](https://huggingface.co/unsloth/gemma-4-E2B-it-qat-GGUF) | **`gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf` (2.62 GB)**, `...-qat-UD-Q2_K_XL.gguf` (2.19 GB) - quantization-aware-trained, best quality/size for 4-bit |
| [`unsloth/gemma-4-E2B-it-qat-mobile-GGUF`](https://huggingface.co/unsloth/gemma-4-E2B-it-qat-mobile-GGUF) | mobile-tuned QAT (listing showed only MTP file at query time; re-check) |
| [`ggml-org/gemma-4-E2B-it-GGUF`](https://huggingface.co/ggml-org/gemma-4-E2B-it-GGUF) | Q4_0 2.84 GB, Q8_0 4.97 GB, BF16 9.31 GB (+ MTP files) |
| [`unsloth/gemma-4-E4B-it-GGUF`](https://huggingface.co/unsloth/gemma-4-E4B-it-GGUF) | `gemma-4-E4B-it-Q4_K_M.gguf` (4.98 GB), `...-UD-Q4_K_XL.gguf` (5.13 GB), `...-IQ4_XS.gguf` (4.72 GB), `...-Q8_0.gguf` (8.19 GB) |
| [`unsloth/gemma-4-E4B-it-qat-GGUF`](https://huggingface.co/unsloth/gemma-4-E4B-it-qat-GGUF), [`ggml-org/gemma-4-E4B-it-GGUF`](https://huggingface.co/ggml-org/gemma-4-E4B-it-GGUF) | QAT / Q4_K_M variants |

Recommendation: default **`unsloth/gemma-4-E2B-it-qat-GGUF` : `gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf`** (2.6 GB; ~3.5-4 GB RSS with 4k ctx). Offer E4B Q4_K_M as "Better answers (needs 16 GB RAM)". Download on first run from HF (not bundled in installer) with resume + SHA256 check; store under app data dir. "Portable" = keep `models/` next to the exe.
Caveat: a ~2B model's Estonian is mediocre; use chat mainly for summarizing/answering over retrieved snippets, and keep prompts in English with Estonian content. [K]

### 2.2 EmbeddingGemma 2 [V]
Released **2026-10-06**, Apache-2.0 (no gating, unlike v1). 740M params total = ~270M text tower + ~170M vision + ~300M audio encoders; built on Gemma 4 architecture. Context **8192**. Output **768** dims; MRL truncation to **512/256/128** then L2 re-normalize (quality ~lossless to 256). 100+ languages (Estonian not explicitly listed - **must evaluate on Estonian test set**, see below). Do **not** use FP16 (NaN risk); BF16/F32 or quantized only.

GGUF repos (text tower only, multimodal needs mmproj + `mtmd`):
- [`ggml-org/embeddinggemma-2-GGUF`](https://huggingface.co/ggml-org/embeddinggemma-2-GGUF): `embeddinggemma-2-Q8_0.gguf` **310 MB**, `embeddinggemma-2-BF16.gguf` 558 MB, `mmproj-embeddinggemma-2-{Q8_0 555 MB,BF16 982 MB}.gguf`
- [`unsloth/embeddinggemma-2-GGUF`](https://huggingface.co/unsloth/embeddinggemma-2-GGUF): `embeddinggemma-2-UD-Q4_K_XL.gguf` **176 MB**, `-UD-Q5_K_XL` 210 MB, `-UD-Q6_K_XL` 249 MB, `-Q8_0` 310 MB, `-BF16` 558 MB

Recommendation: `ggml-org/embeddinggemma-2-GGUF : embeddinggemma-2-Q8_0.gguf` (safe default; Q8 ~ lossless) with `unsloth ... UD-Q4_K_XL` as "lite" option. Original (v1) for fallback: `unsloth/embeddinggemma-300m-GGUF` (`embeddinggemma-300M-Q8_0.gguf` 329 MB, Q4_0 278 MB; 2K ctx; Gemma license/gated upstream).

Prompts (you add them yourself with raw llama.cpp):
- Query: `task: search result | query: {query}`
- Document: `title: {title} | text: {content}` (use `title: none` if unknown; filename as title is a cheap win)
- Other tasks: `task: question answering | query: `, `task: fact checking | query: `, `task: code retrieval | query: `, `task: sentence similarity | query: ` [K for exact strings beyond the two verified]
- Pooling: mean; L2-normalize; `ctx`/`n_batch`/`n_ubatch` must be >= chunk token length (set all to 512-1024; chunks of ~256-400 tokens are best for CPU speed).

Estonian caveat: Run a small eval (50 Estonian query/passage pairs from your own docs) comparing EmbeddingGemma 2 vs v1 vs `multilingual-e5-small`; hybrid with FTS/lemma keyword search covers weaknesses anyway.

---------------------------------------------------------------------
## 3. Estonian morphology

### 3.1 Vabamorf ([Filosoft/vabamorf](https://github.com/Filosoft/vabamorf))
- **License: LGPL** (Filosoft, 2015+) [V]. Fine for a closed or open app if the library is **dynamically linked / replaceable** (or you publish your object files / the app is open source). Static linking into a proprietary binary needs care. Recommended: build as a `cdylib`/shared lib (`vabamorf.dll` / `libvabamorf.dylib`) loaded at runtime, or ship OfficeBuddy's morphology module as an open-source separate crate. Get legal review. [K on LGPL nuance]
- Code: C++ (CMake + Makefiles; docs in `doc/make_programs_and_lexicons.md`), tools `vmeta` (analyzer+disambiguator) and `etana`/`etmrf` (JSON in/out), Java example, LibreOffice spell plugin. Third-party Python binding: EstNLTK bundles it (pybind/SWIG-style `estnltk.vabamorf`, 1.7.x, py3.8-3.11 on macOS/Win/Linux) and the old [`pyvabamorf`](https://pypi.org/project/pyvabamorf) (2015, SWIG). **No Rust binding found** [V search].
- Lexicons: `et.dct` (analyzer/generator, ~ several MB), `et3.dct` (disambiguator), plus `.dct` user dict; built from source lists in `dct/` using the repo's `mkdict`-style tools; prebuilt `.dct` files ship with EstNLTK's python package (`estnltk/vabamorf/dct/`) - easiest place to grab them, with license check. [K: names/locations]
- Lemmas: analyzer returns per word `root`, `ending`, `clitic`, `pos`, `form`, and `lemma` (root + "ma"/"da" for verbs, nominative sg for nouns), with compound-word boundaries (`_` / `=`) - the compound split is valuable for Estonian search ("õppematerjal" -> "õppe+materjal"). Disambiguation (et3) gives one best analysis per sentence; for search you can skip it and index **all candidate lemmas** (higher recall).
- **Rust build via `cc`/`cmake` crate: feasible but not tested.** The C++ is plain ISO C++11-ish with `std::` and some `wchar_t`/UTF-16 conversions (a Windows-vs-Unix `wchar_t` width difference is the usual trap: 2 vs 4 bytes). Plan: new crate `vabamorf-sys` with `build.rs` using `cc::Build::new().cpp(true).std("c++17").files(...)`, write a tiny C-ABI wrapper (`vm_open(dct_dir)`, `vm_lemmatize(utf8_in, out_json)`, `vm_close`) because upstream has no stable C API; consume JSON via `serde_json`. MSVC + clang on macOS should both work; budget **2-4 days** for the wrapper + CI. Fallback: spawn `vmeta`/`etana` as a sidecar (JSON over stdin/stdout) - ugly but zero FFI risk. Alternatively compile to WASM (Emscripten) - not needed.
- Resource use: lexicons mmapped ~10-30 MB RAM; analysis is fast (>100k words/s). [K]

### 3.2 Snowball / others
- Snowball **Estonian stemmer** (Linda Freienthal 2019, BSD) merged into official Snowball in 2023 [V]. Rust: **`rust-stemmers` 1.2.0 (2019) and `snowball_stemmers_rs` 1.0.1 do NOT list Estonian**; [`tantivy-stemmers`](https://crates.io/crates/tantivy-stemmers) 0.4.0 (2024-06) has `estonian_freienthal` [V]. You can depend on it without tantivy if it exposes the algorithm standalone (check features), or generate Rust from `estonian.sbl` with the Snowball compiler (`snowball -rust`) yourself.
- Hunspell et_EE: exists (Estonian dictionary in LibreOffice, derived from Vabamorf-ish data) but Hunspell stems are unreliable for retrieval; use `zspell`/`spellbook` crate only for spell-check, not v1. [K]
- Estonian stemming quality: Snowball is rule-based over inflection (14 cases, consonant gradation `jalg/jala`), gets maybe 70-85% conflation; Vabamorf lemmatization is the gold standard. Use Snowball as default, Vabamorf as "Estonian Pro" module.

### 3.3 Pluggable language-module design
```rust
pub trait LanguageModule: Send + Sync {
    fn id(&self) -> &'static str;                // "et", "en", ...
    fn detect_score(&self, text: &str) -> f32;   // cheap stopword/ngram detector; or use `whatlang` crate
    /// Normalized index terms for a token (may return several: lemma + compound parts)
    fn index_terms(&self, token: &str, out: &mut Vec<String>);
    /// For queries: same but may expand (all candidate lemmas)
    fn query_terms(&self, token: &str, out: &mut Vec<String>);
    fn stopwords(&self) -> &HashSet<String>;
}
```
- Registry: `HashMap<LangId, Arc<dyn LanguageModule>>`; per-document language via `whatlang` (small, pure Rust) or per-folder user setting. Store `lang` per doc in SQLite.
- Pipeline: Unicode NFKC -> casefold -> split (`unicode-segmentation`) -> strip diacritics *only for Latin languages where safe (not Estonian: õ ä ö ü š ž are distinct letters)* -> language module -> terms.
- Modules loaded as: (a) built-in Rust (English via `rust-stemmers`, Estonian Snowball), (b) optional downloadable shared lib implementing a C-ABI vtable (Vabamorf), (c) later WASM modules (wasmtime is too heavy; `wasmi`/`extism` possible). Ship manifest `module.toml` + files in `modules/<lang>/`. Keep ABI versioned.
- Index stored text is the **stemmed/lemmatized stream**; FTS5 uses a trivial `unicode61` tokenizer over pre-processed text (see section 5), so module changes = reindex of that language's docs; store `module_version` per doc.

---------------------------------------------------------------------
## 4. Office formats

### 4.1 Text extraction (indexing) in Rust [V versions]
| Format | Approach | Notes |
|---|---|---|
| xlsx/xls/xlsb/ods | [`calamine`](https://crates.io/crates/calamine) **0.39.0** (2026-11-29) | Read-only, fast; cells->text rows per sheet. Also reads ods. |
| docx | `zip` **9.9.0** + `quick-xml` **0.42.0**: parse `word/document.xml` (`w:t`, `w:p`, `w:tab`, `w:br`), plus headers/footers/footnotes/comments | ~150 LOC, tiny, robust. `docx-rs` 0.4.22 (2026-07) is mostly a *writer/reader to model*; heavier. `docx-lite` is stale (2025-09). |
| pptx | same: `ppt/slides/slideN.xml` `a:t`, plus `ppt/notesSlides` | order by slide number |
| odt/odp/ods | `zip` + `quick-xml` on `content.xml` (`text:p`, `text:h`) | no good maintained crate |
| rtf | [`rtf-parser`](https://crates.io/crates/rtf-parser) 0.5.0 (2026-11) or hand-rolled strip (handle `\'xx` hex in cp1257 for Estonian!) | check Estonian codepage handling |
| pdf | (a) [`pdfium-render`](https://crates.io/crates/pdfium-render) **0.9.6** (2026-11-21) - best text quality, layout order, but needs bundling `pdfium` binary per OS (~4-6 MB, bblanchon/pdfium-binaries, BSD/Apache); (b) [`pdf-extract`](https://crates.io/crates/pdf-extract) 0.12.1 pure Rust, sometimes garbles fonts/ligatures; (c) [`lopdf`](https://crates.io/crates/lopdf) 0.47.0 low-level only | **v1: pdfium-render** (also usable for page rendering thumbnails), `pdf-extract` as fallback. Scanned PDFs: no OCR in v1 (flag "no text found"); later Tesseract/`ocrs`. |
| txt/md/csv/code | `encoding_rs` + `chardetng` for legacy codepages (windows-1257/ISO-8859-4/-15 for Estonian files) | |
| legacy .doc/.xls/.ppt | skip v1 (calamine does .xls) | |

Use `ignore` + `notify` for walking/watching; extract in a rayon pool capped at ~N-2 threads and run at low priority (`thread-priority` crate) for "very low resource use".

### 4.2 Editing in the web view
**DOCX**
| Option | Fidelity | Size | Verdict |
|---|---|---|---|
| mammoth.js (docx->HTML) + TipTap/ProseMirror + [`docx`](https://www.npmjs.com/package/docx) (HTML/JSON->docx export) | Medium-low: drops headers/footers, complex tables, text boxes, tracked changes, styles; round-trip rewrites the file | mammoth ~100 KB, docx ~350 KB min, TipTap core+starter ~150-250 KB | **v1 pick**, with "Save as copy" default and a visible "formatting may be simplified" notice |
| docx-preview (render only) | High for viewing | ~100 KB | Use as **read-only high-fidelity preview**, edit mode switches to TipTap |
| SuperDoc ([superdoc-dev/superdoc](https://github.com/superdoc-dev/superdoc)) | High, OOXML-native editing | large (MBs) and **AGPLv3 / commercial** | Skip unless budget for license |
| Apryse WebViewer, OnlyOffice DocSpace, Collabora | Highest | huge / server / commercial | Not "very low resource" |
| Round-trip surgical editing in Rust: edit only `w:t` runs in `document.xml` and keep the rest of the zip | Preserves 100% formatting for text replacements | tiny | **Good v1.5**: "find/replace & simple paragraph text edits" (the Chat "tool" can use it) |

**XLSX**
| Option | Notes |
|---|---|
| [SheetJS CE](https://www.npmjs.com/package/xlsx) (`xlsx` on npm is stale at 0.18.5; install from cdn.sheetjs.com) | parse/write xlsx ~ 400-900 KB min; Apache-2.0; loses some styling on write (Pro keeps more) |
| [Univer](https://github.com/dream-num/univer) | Excel-like, formulas, many MB, plugin-heavy; Apache-2.0 core. Best UX but heavy - v2 candidate |
| [Fortune-sheet](https://github.com/ruilisi/fortune-sheet) | React-based, medium weight; license MIT. Less polished, aging |
| x-spreadsheet / `@wolf-table/table` | Light (~100-200 KB), canvas, minimal formulas, unmaintained [K] |
| Handsontable | Non-commercial licence - avoid |
| Own: Tauri Rust (`rust_xlsxwriter`) for write + calamine read + simple HTML table grid with Svelte | Smallest; cell-values-only edits; preserve nothing else |
**v1:** SheetJS for read/write + a light virtualized grid (e.g. Svelte component or `@wolf-table/table`) with plain values + simple formulas displayed (not recomputed, or `hot-formula-parser`). Warn that charts/pivots/conditional formats are dropped when saving -> always "save as copy" or keep `.bak`. "Open in default app" (`tauri-plugin-opener`) button on every file as escape hatch for full fidelity. 

**PDF:** [pdf.js](https://github.com/mozilla/pdf.js) (`pdfjs-dist`, Apache-2.0; ~400 KB core + 1 MB worker, lazy-load) view-only with text-layer search highlight (jump to the matching chunk). Annotation/form editing out of v1. On macOS you could alternatively use the WKWebView's native PDF but not cross-platform.

**PPTX/ODT/RTF:** preview-only in v1 (extract text + show slide text, or convert to PDF if LibreOffice is installed - optional detection); open externally for editing.

**Pragmatic v1 scope:** full-text search of everything + preview of all; edit = txt/md/code (CodeMirror), docx (TipTap with warnings), xlsx/csv (grid), others "open externally".

---------------------------------------------------------------------
## 5. Vector + keyword storage

### Candidates [V versions]
| Option | Notes |
|---|---|
| SQLite + [`sqlite-vec`](https://crates.io/crates/sqlite-vec) **0.1.9** (2026-05-18; 0.1.10-alpha seen) | pure C ext; Rust crate exposes `sqlite3_vec_init` registered via `sqlite3_auto_extension`; **depends on rusqlite ^0.31 era** while current rusqlite is **0.43.0** -> version friction (call the FFI init directly, avoid crate coupling); upstream commit activity slow (reports of last commits early 2025) = bus-factor risk. Only brute-force KNN (no ANN) - which is fine here. |
| Brute force in Rust over contiguous int8/f16 arrays | For a personal office corpus: 100k chunks x 256 dims int8 = 25 MB, scan ~ 5-15 ms single thread with SIMD (i8 dot products, `std::arch`/`simsimd`); 1M chunks = 256 MB int8 (mmap) ~50-100 ms. Zero dependency, tiny, deterministic. |
| [`usearch`](https://crates.io/crates/usearch) 2.26.6 (2026-10-31) | HNSW, f16/i8 quantization, mmap `view()`. Great but C++ build (via `cc`, already building llama.cpp C++ so toolchain exists), index must be rebuilt/saved separately, deletes awkward. Overkill under ~1M vectors. |
| `hnsw_rs` 0.3.5, `instant-distance` | pure Rust ANN; same "rebuild/delete" issues |
| LanceDB / Qdrant embedded | too heavy |

### Recommendation
- **Single SQLite file** (`rusqlite` 0.43 `bundled` feature, WAL) as the source of truth: `files`, `chunks(id, file_id, ord, text, lang, hash)`, `vectors(chunk_id, dims, int8 BLOB, scale f32)`.
- **Vectors:** 256-dim MRL-truncated, L2-normalized, quantized to **int8 with per-vector scale** (or f16 if you want zero quality loss: 512 B/chunk). Load into a `Vec<i8>` arena at startup (or `memmap2`), brute-force top-K with rayon + SIMD, 2 threads max. Add a ScaNN-like trick later: 128-dim prefilter then 256 rescoring. Keep `sqlite-vec` out of v1; if the corpus grows >1M chunks switch the `VectorIndex` trait impl to `usearch`.
- **Keyword:** FTS5 `chunks_fts(text_stemmed, content='', tokenize='unicode61 remove_diacritics 0')` where `text_stemmed` is the *already language-processed* token stream (lemmas, compound parts) joined by spaces. This sidesteps writing a custom FTS5 tokenizer in C/Rust (rusqlite supports custom tokenizers only via unsafe `fts5_tokenizer` API; doable but a maintenance burden and breaks when the stemmer changes). Query side: run the same module's `query_terms()` and build `"term1" OR "term2"` MATCH with `bm25()` ranking, prefix `*` for last token.
  - Also store raw text for snippets (`snippet()` works on external content table; or compute highlights yourself).
- **Hybrid fusion:** Reciprocal Rank Fusion (k=60) of top-50 BM25 and top-50 vector results; optional weight boost for filename/title match. No reranker in v1.
- **Chunking:** by structure (paragraph/sheet-row-group/slide/PDF page) -> 200-400 tokens with 15% overlap; prepend `title: filename` into the doc prompt.
- Incremental: file hash (mtime+size, then blake3) -> only re-embed changed chunks; embed in background batches (8-32 chunks), pause when on battery or user active.

---------------------------------------------------------------------
## 6. Frontend

### Framework (Tauri 2.13.0 [V])
| | Runtime size (min+gz) | Notes |
|---|---|---|
| **Svelte 5** | ~2-10 KB runtime (compiler removes framework) | Runes reactivity, small bundles, low memory, great for lots of small widgets; ecosystem smaller (TipTap has `@tiptap/core` framework-agnostic; Svelte wrappers community-maintained). Tauri's `create-tauri-app` has a Svelte template. |
| SolidJS | ~7 KB | Fastest fine-grained runtime; smaller ecosystem than React; fewer devs. |
| React 19 | ~45 KB + deps | Biggest ecosystem (Univer/Fortune-sheet/TipTap React, shadcn), highest memory/CPU; some spreadsheet libs are React-only (Fortune-sheet). |
**Pick Svelte 5 + Vite + TypeScript** (use Tailwind or plain CSS vars; avoid heavy UI kits; `bits-ui`/`melt-ui` for accessible primitives). Heavy editors (TipTap, SheetJS, pdf.js, CodeMirror) are framework-agnostic and lazy-loaded via dynamic `import()` per file type, so the framework choice barely affects size. Mark: if you ever need Fortune-sheet/Univer, they mount into a div regardless (Univer is vanilla-ish with its own React internals, adds bundle size).

### Code/text editor
| | Size (min+gz) | Notes |
|---|---|---|
| **CodeMirror 6** | ~120-200 KB core+essentials, modular, tree-shakable | Mobile/accessibility good, low memory, lazy language packs; MIT. |
| Monaco | ~2-5 MB, workers, AMD loader quirks | Heavyweight; overkill for office users. |
**Pick CodeMirror 6** for txt/md/csv/code/json; markdown live preview via `@codemirror/lang-markdown`. Rich text goes to TipTap (docx path).

### Other app-shell notes
- Tauri 2 plugins: `fs` (scoped), `dialog`, `opener`, `store`, `updater`, `os`, `window-state`; *avoid* `shell` unless sidecar plan B. Use `tauri::ipc::Channel` for streaming tokens/progress.
- Windows WebView2 is evergreen (Win10/11 preinstalled; embed bootstrapper for older). macOS WKWebView: test `Intl.Segmenter`, `structuredClone` etc. Avoid Chrome-only APIs.
- "Portable": Windows = zip with exe + `data/` next to it (check `portable` flag file, set app data dir accordingly); WebView2 data dir must be redirected via `WEBVIEW2_USER_DATA_FOLDER`. Mac = signed/notarized .app (+ dmg); Apple Silicon only (`aarch64-apple-darwin`).
- Idle budget: no polling; file watcher with debounce; model unload after N min idle (`LlamaModel` drop) to free ~3 GB; keep embedding model resident only during indexing/search (load ~100-300 ms).

---------------------------------------------------------------------
## 7. Risks / open questions
1. **Vabamorf FFI build + LGPL** - spike for 2 days early; fallback to Snowball-only.
2. **llama-cpp-2 submodule version** must include `gemma4` + EmbeddingGemma 2 (b11454+). Verify with a smoke test on both OS before building features.
3. **Estonian embedding quality** of EmbeddingGemma 2 unverified -> build a tiny eval harness (recall@10 on your own Estonian docs) before locking in dims (256 vs 512).
4. Windows Vulkan variability; ship CPU build as default.
5. docx round-trip fidelity - set user expectations; prefer surgical XML edits for chat-driven edits.
6. Model download UX (3-4 GB) on first run: resumable, mirrors, SHA256, optional "offline bundle" zip for portable.
7. 2B-model tool calling reliability: use grammar-constrained JSON, limit tools, keep retrieval-augmented answering as the main chat mode.

## 8. Suggested crate list (src-tauri)
`tauri 2.13`, `llama-cpp-2 0.1.161`, `rusqlite 0.43 (bundled, fts5 enabled by default in bundled)`, `calamine 0.39`, `zip 9.9`, `quick-xml 0.42`, `pdfium-render 0.9.6`, `pdf-extract 0.12.1` (fallback), `rtf-parser 0.5`, `encoding_rs`, `chardetng`, `ignore`, `notify`, `rayon`, `whatlang`, `unicode-normalization`, `unicode-segmentation`, `tantivy-stemmers 0.4` (or generated Snowball Estonian), `rust-stemmers 1.2` (English etc.), `memmap2`, `half 2.7`, `blake3`, `reqwest` (rustls, stream) for model download, `serde`, `tracing`.

## Sources
- crates.io API (versions checked 2026-12-03); docs.rs llama-cpp-2 features; [llama-cpp-rs Cargo.toml](https://github.com/utilityai/llama-cpp-rs/blob/main/llama-cpp-2/Cargo.toml)
- HF API tree listings for ggml-org / unsloth Gemma 4 and EmbeddingGemma 2 repos
- [Unsloth Gemma 4](https://unsloth.ai/docs/models/gemma-4), [Unsloth EmbeddingGemma 2](https://unsloth.ai/docs/models/embeddinggemma-2), [google/embeddinggemma-2](https://huggingface.co/google/embeddinggemma-2), [llama.cpp PR #30054](https://github.com/ggml-org/llama.cpp/pull/30054)
- [Filosoft/vabamorf](https://github.com/Filosoft/vabamorf), [EstNLTK](https://github.com/estnltk/estnltk), [Snowball Estonian thread](https://lists.tartarus.org/pipermail/snowball-discuss/2023-September/001757.html), [tantivy-stemmers](https://github.com/testuj-to/tantivy-stemmers)
