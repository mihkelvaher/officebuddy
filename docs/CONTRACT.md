# Implementation contract (for parallel work)

The UI ⇄ backend contract is `src/lib/api.ts` — **source of truth** for command names, args and
JSON shapes. Rust structs use `#[serde(rename_all = "camelCase")]`; enums serialize as the string
literals shown there (`#[serde(rename_all = "kebab-case")]` / `camelCase` as needed; ChatEvent uses
`#[serde(tag = "type", rename_all = "camelCase")]`).

Errors: commands return `crate::error::CmdResult<T>`.
State: commands take `state: tauri::State<'_, Arc<AppState>>` (see `src-tauri/src/state.rs`).
Background workers open their own DB connection with `db::open_secondary(&paths.db())`.
**Do not edit** `lib.rs`, `state.rs`, `db.rs`, `paths.rs`, `settings.rs`, `Cargo.toml`, `package.json`, `src/lib/api.ts`
— the orchestrator owns them. If you need a change there (new dep, new state field, schema column),
write it under "Requests to orchestrator" in your final report and work around it meanwhile.
List all `#[tauri::command]` functions you add in your report so they get registered.

## File ownership

| Workstream | Owns |
|---|---|
| A: extract + lang | `src-tauri/src/extract/**`, `src-tauri/src/lang/**` (replace `extract.rs`, `lang.rs` stubs with `mod.rs` dirs) |
| B: indexer + search | `src-tauri/src/indexer/**`, `src-tauri/src/search/**` |
| C: llm | `src-tauri/src/llm/**` |
| D1: chat | `src-tauri/src/chat/**` |
| D2: files | `src-tauri/src/fs_ops/**`, `src-tauri/src/versions/**`, `src-tauri/src/office/**` |
| E1: UI workbench | `src/routes/**`, `src/lib/stores/**`, `src/lib/workbench/**`, `src/lib/explorer/**`, `src/lib/editors/**`, `src/app.css` |
| E2: UI chat & setup | `src/lib/chat/**`, `src/lib/search/**`, `src/lib/setup/**`, `src/lib/settings/**`, `src/lib/i18n/**` |

## Rust internal interfaces

### `extract` (A)
```rust
pub struct Segment { pub text: String, pub locator: Option<serde_json::Value> } // {"page":3}|{"sheet":"Q1"}|{"slide":2}|{"chunk":4}
pub struct Extracted { pub title: Option<String>, pub segments: Vec<Segment> }
pub fn supported(ext: &str) -> bool;                       // lowercase, no dot
pub fn extract(path: &std::path::Path) -> anyhow::Result<Extracted>;
pub fn chunk_text(text: &str, size: usize, overlap: usize) -> Vec<String>; // DigUp: 1800 / 200, word boundaries
pub fn has_prose(text: &str) -> bool;                      // DigUp rule: letters*4 >= others && >= 4 words with a letter
pub const SUPPORTED_EXTS: &[&str];
```
Formats: txt md csv tsv json xml html htm rtf log ini yaml yml; docx odt (zip+quick-xml, paragraphs);
xlsx xlsm xls ods (calamine; one segment per ~40 rows per sheet, TSV with header); pptx odp (per slide incl. notes);
pdf (pdf-extract; one segment per page, cap 4000 chars). Use `encoding_rs` to decode non-UTF-8 text (Windows-1257/1252 fallback).
Caps: 5000 segments per file; skip files > 50 MB (pdf 200 MB).

### `lang` (A)
```rust
pub trait LanguageModule: Send + Sync {
    fn code(&self) -> &'static str;          // "en", "et"
    fn name(&self) -> &'static str;
    fn description(&self) -> &'static str;
    fn quality(&self) -> &'static str;       // "basic" (stemmer) | "full" (morph analyzer)
    /// Index/query terms for one already-folded token (lowercase). Empty vec = stopword.
    fn terms(&self, token: &str) -> Vec<String>;
}
pub struct LangRegistry { /* enabled modules */ }
impl LangRegistry {
    pub fn new(enabled: &[String], paths: &crate::paths::DataPaths) -> Self;
    pub fn available() -> Vec<(&'static str, &'static str)>;
    /// Text for the FTS `norm` column: all terms of all enabled modules, space separated.
    pub fn normalize(&self, text: &str) -> String;
    /// For a query: per word, the set of alternative terms (OR-ed together; words AND/OR-ed by search).
    pub fn query_terms(&self, query: &str) -> Vec<Vec<String>>;
    pub fn analyze(&self, text: &str) -> Vec<(String, Vec<String>)>;
}
pub fn fold(text: &str) -> String;            // NFKC, lowercase, drop zero-width/soft-hyphen
pub fn tokenize(text: &str) -> Vec<String>;   // unicode words on folded text
```
Modules v1: `en` (rust-stemmers English + small stopword list), `et` (tantivy-stemmers Snowball Estonian
+ stopwords; design so a Vabamorf-backed `et` "full" module can replace it later, loaded from
`officebuddy_data/modules/et/`). Commands: `list_languages`, `analyze_text`.

### `llm` (C)
```rust
pub struct LlmManager;
impl LlmManager {
    pub fn new(paths: DataPaths, settings: Settings) -> Self;
    pub fn update_settings(&self, s: &Settings);
    /// Stable fingerprint of embedding setup (model file name + dims); None if no embed model configured.
    pub fn embed_fingerprint(&self) -> Option<String>;
    pub const EMBED_DIMS: usize = 768;
    /// Document embeddings, L2-normalized. Prompt: "title: {title|none} | text: {text}".
    pub async fn embed_documents(&self, items: &[(Option<String>, String)]) -> anyhow::Result<Vec<Vec<f32>>>;
    /// Query embedding. Prompt: "task: search result | query: {q}". Small LRU cache.
    pub async fn embed_query(&self, q: &str) -> anyhow::Result<Vec<f32>>;
    /// OpenAI-compatible streaming chat against the chat llama-server (native tool calling via --jinja).
    pub async fn chat(&self, req: ChatRequest, cancel: tokio_util::sync::CancellationToken,
                      on_delta: &mut (dyn FnMut(ChatDelta) + Send)) -> anyhow::Result<ChatResponse>;
    pub fn status(&self) -> RuntimeStatus;
}
pub struct ChatRequest { pub messages: Vec<serde_json::Value>, pub tools: Vec<serde_json::Value>,
                         pub temperature: Option<f32>, pub max_tokens: Option<u32> }
pub enum ChatDelta { Content(String), Reasoning(String) }
pub struct ToolCall { pub id: String, pub name: String, pub arguments: String }
pub struct ChatResponse { pub content: String, pub reasoning: Option<String>, pub tool_calls: Vec<ToolCall>, pub finish_reason: String }
```
Runtime = `llama-server` sidecar processes (one chat, one embedding), started lazily, stopped after
`model_idle_unload_secs`, killed on app exit. Binary in `officebuddy_data/runtime/<variant>/`.

### `search` (B)
```rust
pub async fn search(state: &AppState, q: SearchQuery) -> anyhow::Result<Vec<SearchHit>>; // used by chat tool too
pub fn keyword_search_conn(conn: &rusqlite::Connection, lang: &LangRegistry, q: &SearchQuery) -> anyhow::Result<Vec<SearchHit>>;
```
DigUp fusion (see docs/research/digup.md §3.3), not RRF. Vectors f16 768-d in `chunks.embedding`;
brute-force scan from an in-memory matrix loaded lazily, dropped after idle.

### `indexer` (B)
```rust
pub struct IndexerHandle;
impl IndexerHandle {
    pub fn start(app: tauri::AppHandle, paths: DataPaths, llm: Arc<LlmManager>) -> anyhow::Result<Self>;
    /// Headless variant (no "index-status" events); used by `AppState::open(paths, None)` in tests.
    pub fn start_with(app: Option<tauri::AppHandle>, paths: DataPaths, llm: Arc<LlmManager>) -> anyhow::Result<Self>;
    pub fn notify_settings_changed(&self);
    pub fn status(&self) -> IndexStatus;
}
```
Uses its own `LangRegistry` built from settings. Two phases: text phase (extract → chunks + FTS, makes
keyword search work with no model) then embed phase (when embed model available). Watches roots with
`notify` (2 s debounce). Low priority: ≤ half the cores, pause on battery when setting on.

### `chat` (D1)
`ChatRuntime` holds running agent tasks (cancel tokens) and pending proposals.
Tools for the model (no shell): `search_files`, `read_file`, `list_folder`, `edit_file`, `replace_in_files`,
`set_cells`, `remember`, `define_term`. See docs/ARCHITECTURE.md. Edit tools only for paths in
`openDocs` with `editable=true` — produce `EditProposal`s; the UI applies accepted hunks.

### `fs_ops`, `versions`, `office` (D2)
All commands in api.ts sections fs_ops/versions/spreadsheets/presentations. `versions` exposes
`pub fn snapshot(state: &AppState, path: &Path, reason: &str, label: Option<&str>) -> anyhow::Result<Option<Version>>`
used by `write_text_file`/`write_binary_file`/`write_cells`.

## Frontend shared stores
- `src/lib/stores/workspace.svelte.ts` — owner E1; E2 uses `workspace.openFile/getOpenDocs/selection/applyHunks/revealProposal`.
- `src/lib/stores/proposals.svelte.ts` — owner E2; E1 editors may read `proposals.forPath(path)` for inline diff decorations and call `decide/acceptAll/rejectAll` from editor UI.
- Components E1 mounts from E2 (E2 must create with these props):
  - `src/lib/chat/ChatPanel.svelte` — no props; right sidebar, own tabs.
  - `src/lib/search/SearchPanel.svelte` — no props; uses `workspace.openFile`.
  - `src/lib/setup/Onboarding.svelte` — `{ onDone: () => void }`; full-screen first-run wizard.
  - `src/lib/settings/SettingsDialog.svelte` — `{ open: boolean; onClose: () => void; section?: string }` (sections: general, models, folders, languages, memory, glossary).
  - `src/lib/settings/IndexStatusBadge.svelte` — no props; compact status for the status bar.
- Styling: CSS variables defined by E1 in `src/app.css` (`--bg`, `--bg-2`, `--bg-3`, `--fg`, `--fg-2`, `--border`, `--accent`, `--accent-fg`, `--danger`, `--ok`, `--warn`, `--radius`, `--font`, `--font-mono`), light + dark via `[data-theme]`. E2 uses only these variables.
