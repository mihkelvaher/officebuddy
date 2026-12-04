# OfficeBuddy — Architecture

Portable, local-first office assistant. Tauri 2 (Rust) + SvelteKit SPA (Svelte 5).
Targets: macOS (Apple Silicon) and Windows 10/11 x64. Goal: runs well on a regular laptop (8–16 GB RAM).

```
┌──────────────┬───────────────────────────────┬──────────────────┐
│ Explorer     │  Editor tabs                  │  Chat tabs       │
│  file tree   │  text / md / docx / xlsx /    │  conversation    │
│  (indexed    │  pdf / image viewer+editor    │  context chips   │
│   dirs badge)│                               │  edit proposals  │
│ Search panel │  selection → chat context     │  history/search  │
└──────────────┴───────────────────────────────┴──────────────────┘
```

## Storage (portable)

Everything in one data folder (`paths.rs`): `~/Library/Application Support/OfficeBuddy` on macOS, `officebuddy_data/` next to the .exe on Windows (falls back to `%LOCALAPPDATA%\OfficeBuddy` if not writable); an existing `officebuddy_data/` or `portable` marker next to the app forces portable mode:

| Path | Content |
|---|---|
| `officebuddy.sqlite` | roots, files, chunks (text or picture, +f16 embeddings), FTS5, conversations, messages, memories, glossary, versions |
| `settings.json` | user settings |
| `models/` | GGUF models (downloaded or chosen from disk) |
| `runtime/` | llama.cpp `llama-server` binaries for this platform |
| `versions/` | file snapshots |
| `modules/` | language module data (e.g. Estonian lexicon) |
| `logs/` | logs |

Dev builds use `<repo>/officebuddy_data`; override with `OFFICEBUDDY_DATA`.

### Environment overrides

| Variable | Effect |
|---|---|
| `OFFICEBUDDY_DATA` | Data folder (see above). |
| `OFFICEBUDDY_CHAT_URL` | Use an already running OpenAI-compatible server for chat (e.g. your own `llama-server --jinja`) instead of starting the sidecar. Base URL like `http://127.0.0.1:8080` (a trailing `/v1` is accepted). Needs streaming `/v1/chat/completions` with tool calls. |
| `OFFICEBUDDY_EMBED_URL` | Same for embeddings (`/v1/embeddings`, must return 768-d vectors, e.g. `llama-server --embedding --pooling mean` with EmbeddingGemma). The embedding fingerprint is the configured embed model's file name, or `external`; changing the model behind the URL needs "Reindex". |

Both are read once at start; `LlmManager::set_server_url` does the same at runtime (used by tests).
With an external server no model file or runtime install is required for that role and the
runtime status reports it as ready.

## Backend modules (`src-tauri/src`)

| Module | Responsibility |
|---|---|
| `paths`, `db`, `settings`, `state`, `error` | core |
| `fs_ops` | file tree listing, create/rename/move/copy/duplicate/trash, reveal, read/write files |
| `extract` | text extraction per format → `Vec<Chunk>` with locators (page/sheet/slide) |
| `imaging` | pictures for image search: size limits, decode → downscale → JPEG, pictures inside docx/pptx, thumbnails |
| `lang` | language modules: normalization/stemming/lemmatization (`LanguageModule` trait), Estonian first; `lang/spell.rs`: Estonian spell checking for the editors through the optional `ob_lang_spell` of the Vabamorf module (cached, user dictionary in `spelling-dictionary.json`) |
| `indexer` | crawl roots, watch changes (notify), extract → chunk → FTS → embed, throttled background worker |
| `search` | hybrid search: FTS5 BM25 (raw + normalized) + vector cosine (text and pictures), DigUp z-score fusion, snippets |
| `llm` | hardware detection, model catalog/recommendations, downloads, `llama-server` sidecar lifecycle (lazy start, idle unload), embeddings + chat API |
| `chat` | conversations store, agent loop with small tool set, edit proposals, memory + glossary injection, semantic history search |
| `versions` | snapshot on save / before AI edits, list, restore, prune. Keyed by canonical path (older absolute-path keys and other spellings are adopted); history follows renames/moves done in the app (`fs_ops`); history of a deleted file is pruned at start after 180 days if its folder still exists and nothing was kept by hand |
| `office` | office document models for the editors: xlsx cells, pptx slide text, csv, and `docx::read_docx_paragraphs` (plain body text for the Word editor's read-only fallback) |

## Documents: Word (.docx) editing

Word files open in `src/lib/editors/DocxEditor.svelte`, built on **@docx-editor.dev/core** (Apache-2.0,
the framework-agnostic engine of eigenpal's docx editor; no React/Vue). The engine reads the .docx bytes
into a tree of the OOXML, lays out and paints real pages, and saves the tree back as a complete package.
Parts it does not model (headers/footers, pictures, fields, comments, tracked changes, unknown XML) are
carried through untouched, so there is no lossy save path and no "Save as copy" warning any more.

- **Open:** `read_binary_file` → `createDocxEditor({ container, document: bytes, mode: "edit" })`. The engine
  and its stylesheet (~5.4 MB JS + 190 KB CSS + 440 KB HarfBuzz wasm) are a lazy chunk, loaded only when
  a Word file is opened (or a new one is created).
- **Dirty:** every non-load `change` event bumps a revision; the tab is dirty while it differs from the
  revision of the last save.
- **Save:** `editor.save()` → bytes → `write_binary_file` with `expectedMtime` (`saveChecked` handles
  `CONFLICT`); the backend takes the version snapshot before it overwrites the file.
- **Toolbar:** our own buttons driven by the engine's chrome API (`toolbarCommandState`/`runToolbarCommand`:
  undo/redo, paragraph style, bold/italic/underline, lists, alignment).
- **Assistant text:** `getText()` = every paragraph's accepted text (`editor.getParagraphs()`: body, then
  headers/footers/notes), joined by a blank line; objects (U+FFFC) are left out. `edit_file` validates hunks
  against this text (`OpenDoc.text`).
- **AI proposals:** applied on *Keep*, like the other editors (`src/lib/editors/docxText.ts` plans them,
  unit-tested with `npm test`). The hunk's old text must match once; only the part that differs is replaced
  (`replaceAcceptedText`), so the run keeps its formatting. Changes that add or join paragraphs select the
  range and paste the new text as plain text (`pasteWithoutFormatting`, or `deleteText` for a pure deletion).
  A hunk that would delete a picture/object, or that crosses from the body into a header, is refused
  ("couldn't apply"). Tracked changes are **not** used: authoring suggestions and accept/reject need
  `@docx-editor.dev/pro`, which is under a non-production evaluation licence.
- **Fallback:** if the engine refuses a file (corrupt, unsupported), the tab shows its body text read-only
  (`read_docx_paragraphs`) with an "Open in Word" button; nothing is editable or saved.
- **Fonts:** no font bytes are bundled, so line breaks use the engine's fixed-width estimate (fonts embedded
  in a document are still used). Shaped (HarfBuzz) measurement would need `'wasm-unsafe-eval'` in the CSP
  and font files (`@docx-editor.dev/fonts`, ~13 MB).

## Models and the AI engine

- **Engine:** llama.cpp `llama-server`, pinned to `LLAMA_CPP_TAG` (b12870) in `llm/runtime.rs` with
  the SHA-256 and size of every release asset (CUDA builds plus their `cudart` archives). The build
  is chosen per computer (`hardware::choose_variant`); a GPU build that fails falls back to CPU.
  An engine installed with an older pin keeps running; reinstalling picks up the new pin.
- **Catalog** (`llm/catalog.rs`): chat (Gemma 4 E2B / E4B) and embedding (EmbeddingGemma 2 Q8_0,
  Lite Q4) models, downloaded with the resumable, SHA-checked downloader. The EmbeddingGemma 2
  entry has an optional companion, the image projector `mmproj-embeddinggemma-2-Q8_0.gguf`
  (555 MB, ~0.9 GB of weights in memory), downloaded the same way (`download_mmproj`, id
  `mmproj:<catalog id>`) or chosen from disk (`add_mmproj_from_disk`); stored as
  `settings.embedMmproj`.
- **Embedding server:** text only: `--embedding --pooling mean -c 8192 -b 2048 -ub 2048
  --parallel 4`. With "Search images too" on and the projector present: `--mmproj <file>
  --image-max-tokens 280 -ub 2048 -b 2048 -c 2048 -np 1` (non-causal model: a whole input must
  fit one micro-batch). If the server can't start with the projector it is restarted text-only and
  `RuntimeStatus.imageError` is set (until the projector or the setting changes).
- **Prompts** (EmbeddingGemma 2): queries `task: search result | query: …`, documents
  `title: … | text: …`, pictures no prefix. Changing a prefix invalidates every stored text vector
  (bump the fingerprint so they are re-embedded).
- **Pictures** are sent to `POST /v1/embeddings` as OpenAI content parts:
  `{"input":[{"content":[{"type":"image_url","image_url":{"url":"data:image/jpeg;base64,…"}}]}]}`,
  decoded, shrunk to ≤ 1024 px on the long side and re-encoded as JPEG in Rust (`imaging.rs`,
  `image` crate with jpeg/png/webp/gif/bmp/tiff only). `/embedding` with `image_data` is not used:
  it silently returns text-only vectors. A batch of different pictures that all come back with
  the same vector is rejected for the same reason.

## Search

Hybrid, DigUp-style (`search/`): FTS5 keyword search (raw + language-normalized text + file
name) and brute-force cosine over all stored vectors, fused by z-score + word coverage
(`search/fusion.rs`, not RRF). A file qualifies when its best chunk's meaning z ≥ 2 or at least
half of the query words are found.

**Image search** ("Search images too", setting `imageSearch`; `null` = on with ≥ 12 GB memory):

| | |
|---|---|
| What is indexed | Image files (jpg/jpeg/png/webp/gif/bmp/tif/tiff) are always indexed by name. One picture chunk (`chunks.modality = 'image'`, schema v4, empty text, locator `{"image":true}`) per image file of 64 px … 40 MP and ≤ 30 MB. Word/PowerPoint files also get up to 10 picture chunks for pictures in `word/media` / `ppt/media` of at least 200 × 200 px (locator `{"image":"word/media/image1.png"}`; the hit opens the document). |
| Not indexed | HEIC/HEIF (needs libheif, a new native dependency: skipped, not even by name). Scanned PDFs: future work (pages would have to be rasterized and sent as pictures, or OCR'd). Pictures in xlsx/odt/odp and in docx/pptx indexed before this change (until the file changes or "Rebuild"). |
| When | Picture chunks are created by the text phase whether image search is on or not; vectors are made after text vectors, in batches of 4, with the indexer's throttle and backlog order (newest first). Cloud-only files are never read (a file that became cloud-only is set to `cloud` and re-read when downloaded). |
| Toggle | Off: all picture vectors are deleted (also at start if it was switched off). On: existing pictures are embedded in the background. `IndexStatus.imagesQueued` counts the waiting pictures. |
| Ranking | Cosines are z-scored **per modality** (`fusion::z_scores_by_modality`): text→picture cosines run much lower (~0.73) than text→text, so pictures are standardized among pictures before the usual fusion. With very few pictures (< ~6) a picture can't reach z ≥ 2 and is found by name only. |
| Results | `SearchHit.modality = "image"`; the search panel shows a thumbnail (`image_thumbnail`, never for cloud-only files) and opens the image viewer; the chat tool `search_files` lists `[image] path`. |

## Keeping the index fresh

The indexer (`src-tauri/src/indexer`) keeps the index in step with disk without user action.
Everything is diffed by path + size + mtime (stat only; nothing is read unless it changed).

| Situation | Behavior |
|---|---|
| Changes while the app was closed | Full reconcile walk of every root at start: new files added, changed ones re-queued, vanished ones removed. |
| Normal edits | `notify` recursive watcher per root, 2 s debounce; changed paths are re-walked per root in one transaction. |
| Watcher overflow / errors | `need_rescan()` (macOS FSEvents dropped events) or a watcher error → full rescan, at most once per 30 s. >20 000 queued paths (huge copy/unzip) → one rescan instead of tracking each path. Note: on Windows `notify` silently drops a ReadDirectoryChangesW buffer overflow and silently stops watching a share that disconnects, which is why the periodic reconcile below exists. |
| Missed events in general | Periodic stat-only reconcile per root: every 45 min for local folders, every 10 min for network/external drives (UNC paths and non-system drive letters on Windows, `/Volumes/*` on macOS) and roots whose watch failed. Paced, invisible in the UI, skipped while on battery (macOS detection only). Due times use wall-clock `roots.last_sync`, so time asleep counts. |
| Sleep / wake | A jump of wall clock vs. monotonic clock (> 60 s) means the machine slept: the watcher is re-created and, after a 20 s grace for Wi-Fi/VPN/OneDrive, network roots are reconciled and offline roots re-checked. |
| Root unreachable (USB unplugged, VPN off, root moved/deleted) | Nothing is deleted. The root is marked `offline` (schema v3), its pending files are not read, the index is kept; checked every 2 min and reconciled when back. A drive lost in the middle of a walk or a read is detected the same way. Folders inside a root that can't be listed (permissions, network hiccup) keep their entries. The UI shows "Not reachable" with a hint to remove/re-add a moved folder. |
| Cloud-only files (OneDrive Files On-Demand, iCloud/File Provider) | Detected from metadata only (Windows attributes `RECALL_ON_DATA_ACCESS`/`RECALL_ON_OPEN`/`OFFLINE`; macOS `SF_DATALESS`). Status `cloud`: found by name, content never read (that would download it). Re-checked before every read. Downloaded later → read; made cloud-only after indexing → existing text kept. |
| Files being written | Office `~$` owner files, `~WRL*.tmp`, `*.tmp`, `*~`, `.crdownload`/`.part`/`.partial`/`.download` are never indexed. A file that changes between queueing and reading is re-queued. |
| Locked files (Windows sharing/lock violation) | Status `locked`, retried every 2 min instead of being marked unreadable. Other read failures are `error` and retried when the file changes or on "Rebuild". |
| Renames / moves | A vanished and a new file in the same batch with equal size + mtime + type and the same name or folder are treated as a move: the row is re-pointed, text and vectors are kept (only FTS name rows are rebuilt). Ambiguous matches and moves between two roots are re-read. No content hash is computed. |
| Nested / overlapping roots, links | Adding a folder inside a root returns that root; adding a parent absorbs the child roots' files. Paths are canonicalized; symlinks/junctions inside roots are not followed (no loops, no duplicates). |
| Embedding model installed later / changed | `text` files are embedded in the background once a model is configured; a different model fingerprint clears all vectors (text and pictures) and re-embeds (no stale vectors of other dimensions are used). |
| Priority | Pending files are read newest-mtime first, so files just saved are read before an old backlog; watcher changes are handled before the backlog. |
| Very large folders | Startup walk is stat-only; one watcher per root (macOS FSEvents and Windows handle one root recursively). On Linux a recursive inotify watch needs one watch per folder (`fs.inotify.max_user_watches`) — not a target platform. |

Status: `IndexStatus` carries `offlineRoots`, `cloudOnly` and `lastSynced` (least recently
checked reachable root); `IndexRoot` carries `offline`, `cloudOnly`, `lastSynced`. Shown in the
status-bar badge tooltip and in Settings → Folders.

## Chat assistant tools (no shell, no script execution)

Read-only:
- `search_files(query, limit?, folder?)` — same hybrid search as the UI
- `read_file(path, offset?, limit?)` — extracted text of any indexed/open file, paged
- `list_folder(path)` — directory listing (indexed roots / workspace only)
- `open_files()` — list of open editor tabs + which is active
- `glossary_lookup(term)` / `recall(query)` — memory & glossary

Write (only to files open in the editor; each produces a *proposal* the user accepts/rejects):
- `edit_file(path, edits:[{old_text,new_text}])` — exact-match replacement (pi-style), multiple per call
- `replace_all(path_or_"*open*", find, replace, regex?, match_case?)` — bulk find/replace across open files: the "script-like" bulk edit, but declarative and previewable
- `set_cells(path, sheet, cells:[{ref,value}])` — spreadsheet edits
- `remember(text)` / `add_glossary(term, definition)` — require user confirmation chip

## Edit approval flow

Model calls a write tool → backend validates (file open? match unique?) → creates `EditProposal {id, path, hunks[]}` → UI shows inline diff in the editor + list in chat → user accepts/rejects per hunk or all → frontend applies to the editor buffer (unsaved) → user saves (a version snapshot is taken first).

See `docs/DECISIONS.md` for open questions.

## Tests

- `cargo test --offline --lib` — unit tests next to the code.
- `cargo test --offline --test e2e` — end-to-end without a window (`src-tauri/tests/`): headless
  `AppState::open(paths, None)` with the real indexer thread, generated docx/xlsx/pptx/csv/md/txt
  files, versions/fs_ops/write_cells, and the chat agent loop + semantic search against a fake
  OpenAI-compatible server (scripted SSE chat, bag-of-words embeddings; pictures sent as content
  parts are embedded as the word for their dominant color, so "red" finds a red picture). `OFFICEBUDDY_TEST_TRASH=1`
  also exercises moving a file to the real OS trash.

### Live-window smoke check (dev)

`OFFICEBUDDY_SMOKE=1 npm run tauri dev` — after ~6 s the page writes its rendered text plus any
JS/CSP errors to `officebuddy_data/logs/smoke.txt` (debug builds only). Useful for automation that
can't screenshot the native window.
