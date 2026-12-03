# DigUp research notes (for OfficeBuddy)

Source: `/Users/mihkel/repos/OfficeBuddy/dev-assets/DigUp` (upstream: github.com/ARahim3/DigUp, MIT, v0.7.0-beta.3).
All paths below are relative to that directory unless absolute. "Fact" = read from code; "Recommendation" = my suggestion for OfficeBuddy.

## 0. The big surprise: the Windows/Linux version is NOT a Rust engine

DigUp = one Swift 6.x engine + thin shells.

| Piece | Language | Where |
|---|---|---|
| Engine (crawl, extract, chunk, embed, SQLite, search) | **Swift** (`DigUpKit`, `LlamaRuntime`), cross-platform (macOS / Linux / **Windows via Swift 6.4**) | `Sources/DigUpKit`, `Sources/LlamaRuntime` |
| Helper CLI/daemon (`digup`) with `index-service`, `search-service`, `download-model`, `speed`, `estimate` | Swift | `Sources/digup/` |
| macOS app | SwiftUI | `Sources/DigUpApp/` |
| **Windows + Linux app** ("DigUp shell") | **Rust + Tauri 2 + plain JS/HTML (no bundler, no framework)** | `shell/src-tauri/` (Rust), `shell/ui/` (JS/HTML/CSS) |
| C deps vendored | SQLite amalgamation (FTS5), stb_image/resize/write, miniz, PDFium (prebuilt), llama.cpp (patched, pinned) | `scripts/fetch-vendor.sh`, `scripts/build-llama.sh`, `Package.swift` |
| `worker/digup_worker.py` | Python mlx-vlm reference embedder, **evals only**, not shipped | `worker/` |

The Tauri shell contains **no search/embedding/extraction logic**. It spawns the Swift helper `digup(.exe)` as child processes and talks JSON-lines over stdin/stdout. So the "Rust crate structure" is a *process supervisor + tray/hotkey/window UI*, and the reusable engine ideas are in the Swift code. Everything below ports cleanly to Rust, but nothing can be copy-pasted as Rust except the shell (section 6).

The model is **EmbeddingGemma 2** in this repo's world: *multimodal* (text + image + audio), 768-dim, Q8_0 GGUF, via llama.cpp `mtmd`. If OfficeBuddy only needs text, only the 310 MB text GGUF is needed (the 555 MB `mmproj` is for image/audio).

---

## 1. Crawling & text extraction

### 1.1 File kinds (`Sources/DigUpKit/Model.swift`)

```swift
enum FileKind { screenshot, image, pdf, doc, audio, video, code }
// first-pass order: screenshot, image, pdf, doc, audio, video, then code ; within kind: mtime DESC (newest first)
enum SegmentKind { name, image, ocr, page, page_image, chunk, audio, frame, lines, cells }
enum Modality { none, text, image, audio }
```

### 1.2 Classification (`Sources/DigUpKit/Rules.swift`, `Platform/Portable/Files+Portable.swift` for Win/Linux, `Platform/Apple/Files+Apple.swift` for Mac)

Classification is **by extension only** on Windows/Linux.

```swift
docExtensions   = txt text md markdown typ rtf docx doc odt html htm xlsx pptx ods odp
imageExtensions = jpg jpeg jpe jfif png gif bmp tif tiff webp heic heif avif psd tga pnm ppm pgm cr2 nef arw dng raf orf rw2
audioExtensions = mp3 m4a m4b aac wav wave flac ogg oga opus aiff aif wma amr caf mka
videoExtensions = mp4 m4v mov mkv webm avi wmv flv 3gp 3g2 mpg mpeg m2v ogv mxf
pdf             = "pdf"
protectedExtensions = ["m4p"]            // FairPlay: skipped, "copy-protected"
// .ts/.mts/.m2ts: only video if first 600 bytes show MPEG-TS sync bytes (0x47 at 0,188,376 or 4,196,388); else code
```

Code/data extensions (`codeExtensions`: py, c, cpp, swift, js, json, yaml, csv, log, lock, ...) are **skipped by default** ("code or data file") — "your editor and ripgrep search them better, and they flood an index". `.doc` (legacy Word), `.xls`, `.ppt`, RAW, SVG are only read on Mac. On Windows/Linux `.doc` throws "legacy Word (.doc) files aren't read on this system".

Screenshot detection (`Rules.isScreenshot`): Mac xattr; else file name starts with `Screenshot|Screen Shot|CleanShot|SCR-`, or parent folder named `Screenshots`.

### 1.3 Skip rules (crawler: `Sources/DigUpKit/Crawler.swift`, `Rules.swift`)

- Hidden files/folders (leading `.`; on Windows also `FILE_ATTRIBUTE_HIDDEN`), directory symlinks/junctions (not followed on Windows), `.noindex` folders, `~/Library`, cache dirs with the exact CACHEDIR.TAG signature `Signature: 8a477f597d28d172789f06886806bc55`.
- Folder names skipped: `node_modules bower_components venv site-packages __pycache__ DerivedData Pods Carthage`.
- Packages/bundles skipped whole (`app framework bundle plugin appex xpc kext xcodeproj xcworkspace playground photoslibrary musiclibrary tvlibrary imovielibrary fcpbundle logicx band pkg dmg`).
- Cloud placeholders never read (would trigger download): Windows `FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS (0x400000) | RECALL_ON_OPEN (0x40000) | OFFLINE` -> skipped as "in the cloud, not downloaded".
- Non-regular files / links skipped. User-excluded folders (`--exclude`) and extensions (`--exclude-ext`). A folder chosen *inside* a skipped one is walked whole (`FolderSelection`).
- **Code-project rule**: folder containing any of `.git package.json Package.swift pyproject.toml setup.py requirements.txt Cargo.toml go.mod pom.xml build.gradle(.kts) Gemfile composer.json CMakeLists.txt` or `*.xcodeproj|*.xcworkspace` is a "project"; inside, only screenshots are indexed (reason "inside a code project").
- **Dataset rule**: a folder with >= 300 same-kind machine-named media files (>= 70% match `^[0-9a-f]{8,}...` or `^[a-z]{0,16}[-_. ]?\d{3,}...`; camera names `img dsc pxl mvimg vid gopr dji photo whatsapp screenshot` and date-prefixed names are *not* machine names) is skipped. Roots the user picks are never datasets.
- **Secrets never read** (`Rules.isSecret`): ext `pem key p12 pfx keystore jks ppk kdbx gpg asc crt cer der p8 mobileprovision`; name prefixes `id_rsa id_dsa id_ecdsa id_ed25519 .env secret credential .netrc .npmrc .pypirc htpasswd`.
- Images smaller than `minImageSide = 256` px (longest side) -> `skipped` "small image".
- Files that run away: `Watchdog` (see section 4).
- Crawl uses a native Win32 `FindFirstFileExW` walker on Windows (`DirectoryWalk`) because Foundation's enumerator was buggy (skipDescendants emptied siblings, and trapped on 2-4 GiB files).

### 1.4 Libraries per format (Windows/Linux engine; Mac uses system frameworks)

| Format | Mac | Win/Linux |
|---|---|---|
| PDF text + page render | PDFKit | **PDFium** (prebuilt bblanchon/pdfium-binaries `chromium/8086`, via C module `CPDFium`; `FPDF_LoadCustomDocument` with a custom `FileReader`, `FPDFText_GetText`, `FPDFBitmap` render). PDFium is not thread-safe: global lock `PDFium.lock`. |
| docx / odt | Cocoa text system | **miniz** zip + regex XML: docx reads `word/document.xml` (paragraphs `w:p`, breaks `w:br w:cr`, tabs `w:tab`); odt reads `content.xml` (`text:p text:h`). XML -> pseudo-HTML -> `plainText(fromHTML:)`. |
| xlsx / pptx / ods / odp | own XML reader (`OfficeText.swift`, all OSes) | same. Custom streaming `XMLScanner`. xlsx: workbook rels -> sharedStrings -> each sheet: name line, then one line per row with cells joined by `\t`; formulas keep last cached value; bool/error cells dropped; phonetic runs (`rPh`) dropped. pptx: slides in `sldId` order each followed by speaker notes. Max 10,000,000 chars read. Password-protected Office files (OLE magic `D0 CF 11 E0 A1 B1 1A E1`) -> "locked". |
| rtf | Cocoa | hand-written RTF stripper (skips fonttbl, colortbl, pict, etc., handles `\uN`, `\'hh` as CP1252) |
| html/htm | regex tag-strip | same: drop `script/style/head/comments`, block-end -> `\n`, strip tags, decode entities |
| txt/md/typ | UTF-8, fall back to ISO-Latin-1 | same |
| images | ImageIO | **stb_image / stb_image_resize2 / stb_image_write** (vendored C). EXIF date parsed by own `EXIF.swift`. HEIC/AVIF/RAW not decoded on Win/Linux beyond what stb covers (HEIC listed as image but fails with note). |
| OCR (screenshots) | Apple Vision | **none** (keyword search on screenshot text not available on Win/Linux) |
| audio/video | AVFoundation | **ffmpeg/ffprobe** as subprocesses (custom static build, `scripts/build-ffmpeg.sh`; found beside helper, `$DIGUP_FFMPEG`, then PATH). |
| zip safety | | declared uncompressed entry size checked before allocation, `maxEntrySize` 64 MB (zip-bomb guard) |

### 1.5 Chunking (`Sources/DigUpKit/Extractors.swift`, `Model.swift IndexOptions`)

Document text chunking (`DocExtractor.chunks`):

```swift
static func chunks(_ text: String, size: Int = 1800, overlap: Int = 200, limit: Int) -> [String]
// normalise: [ \t ]+ -> " " ; 3+ newlines -> "\n\n" ; trim
// cut at `size` chars, back off to last whitespace if that is > size/2 into the chunk
// next chunk starts at (end - overlap), advanced to a word boundary
// ~1800 chars ~ 450 tokens
```

PDFs: **one segment per page** (not chunked). Page text -> `Prompts.document(title, String(text.prefix(4000)))`. If a page has `< minPageText = 200` chars (scan/slide) it is **rendered to a 1400 px PNG and embedded as an image** (`page_image`, vision budget 280 tokens). Glyph-order-garbled Bengali/Hindi and lost-letter Arabic text layers are detected (`PageTextProblem`) and handled (render as image / OCR on Mac).

Key limits (`IndexOptions`):

```swift
bigPDFPages = 50      // PDFs up to this many pages are read whole at once
pdfStep     = 30      // longer PDFs: first 30 pages now, rest later in 30-page steps
docStep     = 40      // docs: first 40 chunks (~64,000 chars) now, rest later
maxPages    = 5_000   // a PDF's pages past this are dropped
maxChunks   = 5_000   // ~8M chars
minPageText = 200
minImageSide= 256
photoBudget=140  screenshotBudget=280  pageBudget=280  frameBudget=70   // vision soft tokens (70/140/280/560/1120)
frameInterval = 3.0 s ; audioWindow = 30.0 s ; audioHop = 25.0 s
image max pixel before encoder: 1024 (photos), 1536 (screenshots)
maxCodeBytes = 1 MB ; maxNotebookBytes = 20 MB ; codeStretch = 1800 chars (whole lines)
```

**Digits-only text gets no vector** (keyword only): `SearchText.hasProse` = at least a fifth of non-space chars are letters (`letters*4 >= others`) AND >= 4 words containing a letter. Prevents a 970k-char number dump becoming 607 useless vectors and stubs like `DEBUG=true` winning generic queries.

Audio: decode to 16 kHz mono s16 with ffmpeg, 30 s windows every 25 s hop, silence skipped (RMS < 0.003 ~ -50 dBFS), min 2 s tail. Video: ffmpeg `fps=1/step` (step = max(3 s, duration/1200)), scale 1024, `-q:v 3`, then keep one frame per shot using an 8x8 average-hash (Hamming <= 4 bits = near-duplicate); audio track is windowed as above. Model ignores audio > 30 s per input.

### 1.6 Name / folder segment (always indexed, even before the model exists)

Each file gets a `name` segment inserted at crawl time: FTS `name` = normalized file name, `body` = normalized folder path relative to `$HOME` with `/` -> space. So file names are searchable immediately and without a model.

### 1.7 Unicode normalization for keyword search (`Sources/DigUpKit/SearchText.swift`)

NFKC; drop zero-width/BOM/direction marks/soft hyphen; Arabic: drop tatweel + harakat (U+064B-065F, 0670), fold alef-with-hamza/madda/wasla to bare alef; U+200B becomes a space. Stored twice: `body` normalized, `original` (UNINDEXED) only when normalization changed it (shown to user).

---

## 2. Embedding (llama.cpp)

### 2.1 Invocation

- **In-process C API from Swift** (`Sources/LlamaRuntime/LlamaEmbedder.swift`, C modules `CLlama` (mac, static, Metal), `CLlamaShared` (Linux), `CLlamaWindows`). No server, no llama-embedding binary, no Python.
- Uses `llama.h`, `ggml*.h`, `mtmd.h`, `mtmd-helper.h`. API calls: `llama_model_load_from_file`, `llama_init_from_model`, `llama_tokenize`, `llama_batch_ext_*`, `llama_process(ctx, LLAMA_PROCESS_TYPE_ENCODE, batch)`, `llama_get_embeddings_seq`, `mtmd_init_from_file`, `mtmd_tokenize`, `mtmd_encode_chunk`, `mtmd_helper_bitmap_init_from_*`. (This is a very recent llama.cpp API - `llama_batch_ext`, `llama_process` - pinned tag below.)
- llama.cpp pin: **tag `b11461`**, commit `4d756bc72bf00a4aacf410ae15a2d315f3db400d` ("first tags with EmbeddingGemma 2 (text+vision+audio) are b11452+"). Built by `scripts/build-llama.sh` with one patch (`scripts/llama.cpp-no-logits.patch`):

```diff
-    bool has_logits     = true;
+    bool has_logits     = !(cparams.embeddings && !cparams.causal_attn);
```
  (Without it every input token reserves/clears n_vocab floats = 1 MiB per token for Gemma's 262k vocab.)

- Build flags: Mac: static, `-DGGML_METAL=ON -DGGML_METAL_EMBED_LIBRARY=ON -DGGML_NATIVE=OFF -DLLAMA_BUILD_MTMD=ON`, tools/server/examples off, deployment target 14.0, only `llama mtmd` targets. Win/Linux: **shared libs with dynamic backends**: `-DBUILD_SHARED_LIBS=ON -DGGML_BACKEND_DL=ON -DGGML_CPU_ALL_VARIANTS=ON -DGGML_NATIVE=OFF`, plus `-DGGML_CUDA=ON` if nvcc found, else `-DGGML_VULKAN=ON` if glslc found, else CPU only. DLLs ship beside the helper; backends found via `$DIGUP_BACKENDS`, exe folder, then ggml default (`ggml_backend_load_all_from_path`).

### 2.2 Model files (`Sources/DigUpKit/ModelFiles.swift`) — pinned, Q8_0, never F16 ("activations overflow float16")

```swift
repository = "ggml-org/embeddinggemma-2-GGUF"
revision   = "bfcd298762cc34d0357ece5ebdd31791a3a374d8"
text  = File(name: "embeddinggemma-2-Q8_0.gguf",        bytes: 309_855_456,
             sha256: "2188ac1deca4b77dffefd603c2776a9d76d9d74ec01841392982ebb840b09135")
media = File(name: "mmproj-embeddinggemma-2-Q8_0.gguf", bytes: 554_821_024,
             sha256: "c4a8a52691ecef40618438928bdf9e68379b854e24166f292592353db0aab64f")
url = https://huggingface.co/ggml-org/embeddinggemma-2-GGUF/resolve/<revision>/<name>
```
Source weights: google/embeddinggemma-2 @ 914f7f8 (reference = mlx-vlm bf16; llama.cpp matches cosine >= 0.999 on text/images, 0.9998 on 30 s audio).

### 2.3 Context parameters

```swift
modelParams.n_gpu_layers = cpuOnly ? 0 : 999
maxTokens = textOnly ? 512 : 2048          // queries: 512; indexing: 2048 (fits a 1120-token image or 750-token 30 s clip)
params.n_ctx = n_batch = n_ubatch = maxTokens
params.n_seq_max = 16                      // up to 16 inputs packed in one batch (each its own sequence)
params.kv_unified = true
params.embeddings = true
params.pooling_type = LLAMA_POOLING_TYPE_MEAN
// Win/Linux only:
params.n_threads = params.n_threads_batch = min(activeProcessorCount, 8)   // override: DIGUP_THREADS
mtmd: use_gpu = !cpuOnly; image_min_tokens = 1; image_max_tokens = 1120; warmup = true
```
Thread tuning note in code: i5-8350U 4c/8t: 227 s on 4 threads, 174 s on 8; Core Ultra 9 285K: 48 s @4, 31 s @8, 29-30 s @12, **40 s @24** (E-cores hold others back). Hence cap 8.

Tokenization: `llama_tokenize(vocab, ..., add_special=true, parse_special=true)` giving `<bos> text <eos>`; if over `maxTokens`, truncate keeping both specials (`tokens[0..<max-1] + [eos]`). No KV cache (non-causal). Two warm-up embeds at start.

Batching: `embedTexts` packs inputs into one batch until `sequences == 16` or token total would exceed `maxTokens`, then runs `llama_process` ENCODE. Images/audio: one `llama_process` per input. Indexer feeds images 8 at a time (`Indexer.batches`), docs one file at a time (a doc's step = up to 40 chunks).

Output: mean-pooled `llama_get_embeddings_seq`, **manually L2-normalized in Double** (`1/sqrt(sum(x^2))`). Dimension = `llama_model_n_embd_out` = **768**.

### 2.4 Prompts / task prefixes (`Prompts` in `Model.swift`) — EmbeddingGemma model-card format

```swift
query:        "task: search result | query: \(text)"
code query:   "task: code retrieval | query: \(text)"     // only for "code:" prefixed searches
document:     "title: \(title ?? "none") | text: \(text)"  // title = PDF /Title metadata, else file stem; code: path in repo
media (image/audio): NO prompt - raw soft tokens: <bos> <|image> soft tokens <image|> <eos>
```
Documents: title = file name stem (docs), PDF Title meta falling back to stem (PDFs). Page text capped at 4000 chars before prompt; doc chunk ~1800 chars.

### 2.5 Matryoshka / quantization of vectors

- **No Matryoshka truncation anywhere** (grep for matryoshka/mrl: nothing). Full 768 dims used.
- **Vector storage precision: float16** (`Vectors.half`, Swift `Float16`), 768 x 2 B = **1,536 B per vector**, in SQLite BLOB. Search converts blocks to float32 for the dot product. No int8/binary quantization of vectors. (Recommendation: for OfficeBuddy, EmbeddingGemma officially supports MRL 512/256/128; truncating to 256 + renormalizing would cut storage 3x - DigUp did not do this, so it is untested here.)
- Model weights Q8_0 (text 310 MB, ~250 MB resident text-only; full ~1 GB loaded).
- `vectorVersion = 1`, `modelInfo.dtype = "text-q8_0+mmproj-q8_0"`, runtime string `llama.cpp-vectors1`. Index fingerprint = `"<model>@<rev7> llama.cpp-vectors1 text-q8_0+mmproj-q8_0 | photo140 shot280 page280 frame70/3.0s audio30.0/25.0s"`; any mismatch -> index auto-reset (`resetAll`) and re-embedded. `ReferenceVectorTests` guards llama.cpp bumps against stored reference vectors.

### 2.6 Image sizing (`Sources/LlamaRuntime/ImageSizing.swift`)

Reproduces transformers Gemma-4 processor: patch 16, pooling 3, `maxPatches = budget*9`, scale to fill budget keeping aspect, each side floored to multiple of 48 px, **bicubic (Pillow a=-0.5) resize done in Swift** (so mtmd gets final-size pixels; `image_min_tokens=1`). Budgets 70/140/280/560/1120.

### 2.7 GPU vs CPU decision on Win/Linux

`digup speed --model --if-needed --when-quiet 60` times a text / 960x720 picture / 30 s sound on GPU and CPU once after the model download, checks vector agreement between devices, keeps the faster (`MeasuredCosts.Speed.device`), result cached in `costs.json` beside the index. User override: Settings -> "processor only" sets `DIGUP_DEVICE=cpu` (unloads GPU backends entirely, since Vulkan init takes seconds). Baseline (M4 Pro, Metal Q8_0): text 0.026 s, picture 0.123, screen 0.265, frame 0.067, 30 s sound 0.220. CPU-only PCs: ~5 s per photo on a 2017 i5.

### 2.8 Processes / memory

- Query encoder: **text-only model** (`textOnly:true`, maxTokens 512), in the `search-service` process, started lazily, **stopped after 300 s idle** (`--encoder-idle`, vectors released too), process exits after 600 s idle; next request restarts it. Query-vector LRU-ish cache: dict of up to 256.
- Indexer: full model (text + mmproj, ~1 GB, up to ~2 GB RSS on first pass) in the `index-service` process, `qos .utility` / BELOW_NORMAL priority; closed on exit (60 s `--linger`).
- Python worker (`worker/digup_worker.py`, mlx-vlm, 198 lines, JSON-lines protocol) exists only as the eval reference.

---

## 3. Storage and search

### 3.1 SQLite schema (`Sources/DigUpKit/IndexStore.swift`, `schemaVersion = 5`)

One SQLite file per index: `index.sqlite` (main) and `code.sqlite` (code search, separate so it can't skew scores; deleting it = turning code off). Location: Win `%LOCALAPPDATA%\DigUp\index`, Linux `$XDG_DATA_HOME/digup/index`, Mac `~/Library/Application Support/DigUp/index.noindex`. Models in `<same root>/Models`.

```sql
PRAGMA journal_mode = WAL; PRAGMA synchronous = NORMAL; PRAGMA foreign_keys = ON;
PRAGMA mmap_size = 1073741824;      -- 1 GiB mapping: ~2x faster keystroke bm25 on a 64k-vector index
-- busy_timeout 5000 (60000 during migration); BEGIN IMMEDIATE transactions, savepoints when nested

CREATE TABLE meta(key TEXT PRIMARY KEY, value TEXT NOT NULL);   -- 'fingerprint', 'vector_source', one-shot flags
CREATE TABLE files(
    id INTEGER PRIMARY KEY,
    path TEXT NOT NULL UNIQUE,
    kind TEXT NOT NULL,
    size INTEGER NOT NULL,
    mtime REAL NOT NULL,
    inode INTEGER NOT NULL,      -- Windows: NTFS file index; device = volume serial
    device INTEGER NOT NULL,
    state TEXT NOT NULL DEFAULT 'pending',   -- pending | done | partial | skipped | failed
    detail TEXT,                              -- why skipped/failed, or "read to page 30 of 400"
    info TEXT,                                -- JSON: width,height,taken,pages,scanned_pages,chunks,chars,duration,read_to,read_end,...
    indexed_at REAL
);
CREATE INDEX files_inode ON files(device, inode);
CREATE INDEX files_state ON files(state, kind);
CREATE TABLE segments(
    id INTEGER PRIMARY KEY,
    file INTEGER NOT NULL REFERENCES files(id) ON DELETE CASCADE,
    kind TEXT NOT NULL,       -- name|image|ocr|page|page_image|chunk|audio|frame|lines|cells
    modality TEXT NOT NULL,   -- text|image|audio|none (none = no vector)
    loc REAL,                 -- PDF page / chunk number (1-based) / start second / first line
    loc_end REAL,
    excerpt TEXT,             -- one line, <= 240 chars + ellipsis
    vec BLOB                  -- 768 x float16 L2-normalised = 1536 bytes, or NULL
);
CREATE INDEX segments_file ON segments(file);
CREATE VIRTUAL TABLE fts USING fts5(
    name, body, original UNINDEXED,
    tokenize = "porter unicode61 remove_diacritics 2 categories 'L* N* Co M*'"
);   -- fts.rowid == segments.id
```
Tokenizer note: `categories 'L* N* Co M*'` keeps combining marks inside words (Bengali vowel signs, Arabic harakat), otherwise SQLite splits "কলকাতায়" into pieces. No Chinese/Japanese/Thai word segmentation.

Excerpts kept in `segments.excerpt`; full segment text lives only in `fts.body/original` (read back by `text(ofSegment:)` for previews). Storage choice rationale: vectors in same DB as metadata => crash-consistent. Rows are not deleted by cascade for FTS: code manually `DELETE FROM fts WHERE rowid IN (SELECT id FROM segments WHERE file = ?)` first.

### 3.2 Vector search = brute force, in memory

`Searcher` (`Sources/DigUpKit/Searcher.swift`, `Vectors.swift`):
- On first meaning query: `SELECT ... FROM segments JOIN files WHERE vec IS NOT NULL ORDER BY s.id`, copy BLOBs straight into one anonymous **mmap / VirtualAlloc** region (rows x 768 float16) - mmap'd so `munmap` actually returns memory (malloc cache did not). Parallel arrays: `rowFile`, `rowSegment`, `rowModality`, `rowSetsScale`.
- Score = blockwise (1024 rows) fp16->fp32 convert, matrix-vector product (Accelerate on Mac; portable loop elsewhere; `Math+Portable.swift`). 70,000 vectors = 108 MB fp16 (vs 215 MB fp32), ~2 ms extra per query. Typical: 20k vectors ~30 MB.
- No HNSW / ANN / sqlite-vec. Comment: "At this scale brute-force over an in-memory copy is a few milliseconds; no vector database needed."
- Vectors released after idle (`releaseVectors`), keyword search keeps working.

### 3.3 Hybrid ranking (exact formula; NOT RRF - it beat RRF on both evals: R@1 0.88 vs 0.73 synthetic, 0.86 vs 0.82 real)

Step A - **meaning z-score per query**:
```
cosine_i = q . v_i                                  // all stored vectors, L2-normalised
mean_m   = average cosine per modality m (text/image/audio); modalities with < 20 vectors use the global mean
c_i      = cosine_i - mean_{modality(i)}
mu, sigma over c_i (only rows with setsScale=true; later-pass pages of long files are scored but excluded from the scale)
sigma    = max(sigma, 0.02)
z_i      = (c_i - mu) / sigma
best[file] = max z over file's segments                       // keep best segment per file
```
(Measured: text vectors score 0.75-0.86 vs image/audio 0.67-0.78 for the same topic, hence per-modality centering; per-modality sigma was worse: 91 -> 94 of 105 queries right with the shared sigma.)

Step B - **keyword (FTS5 bm25)**:
```
terms   = normalise(query).lowercase split on non-alphanumerics, len>=2 scalars, minus stopwords (en + bn + ar incl. kind words like photo/pdf/video/screenshot)
pattern = "term" per word; last word gets * while typing (prefix_last); words of inflecting scripts (Indic/Arabic) always get *;
          words >= 3 letters not present in index as typed get * (so "grok" finds "Grok4"); 2-letter words stay whole
SELECT s.file, s.id, snippet(fts,1,'«','»','…',12), fts.original FROM fts JOIN segments s ON s.id=fts.rowid
WHERE fts MATCH '<p1> OR <p2> ...' ORDER BY bm25(fts, 3.0, 1.0) LIMIT 1000     -- name column weight 3.0, body 1.0
keep first 100 distinct files (rank = order)
coverage[file] = (# of patterns that match anywhere in the file) / (# patterns)   // extra query per pattern, restricted to those files
```

Step C - **fusion**:
```
wordWeight = 2.0   (code index: 1.0)
isLookup   = every term contains a digit AND (contains a letter OR has >= 4 chars)    // IDs/codes/long numbers
(meaningWeight, wordsWeight) = isLookup ? (0.5, wordWeight*2) : (1.0, wordWeight)
candidates = { files with best.z >= zGate (2.0) } U { files with coverage >= 0.5 }
score(f)   = meaningWeight * max(best[f].z, 0)  +  wordsWeight * coverage[f]^1.5  +  (kindHint(f) ? 1 : 0)
sort desc (tie: file id asc), top `limit` (panel asks 40)
```
- `zGate = 2.0` gives honest "nothing found": a file qualifies by standing out in meaning (z >= 2) or by containing >= half the query words.
- `kindHints`: words like photo/pdf/video/podcast/screenshot (+ bn, ar equivalents) add +1 (soft boost, not filter).
- Hit points at best-meaning segment if `z >= zGate` or there was no keyword match, else at the keyword segment (so PDF page 5 never shows page 2's words).
- `strongCount`: results scoring >= 0.5 x top are "strong", rest folded under "weaker matches" (cut avg list 26.2 -> 5.7 with no expected answer folded).
- Final filter in `search-service`: file still exists on disk, still under selected roots, extension not excluded.
- Code index differs: query prefixed `code:`, uses code-retrieval prompt, identifier lookup (`CodeLookup`), phrase match, definition finder.

Latency target: typing path = keyword-only query immediately (`meaning:false, prefix_last:true`) + `embed_ahead` (embeds typed text so vector is cached); after **120 ms typing pause** (`TYPING_PAUSE` in `shell/ui/panel.js`) the `meaning:true` search runs and replaces results. Mac: "tens of ms".

---

## 4. Incremental indexing, watching, throttling, scheduling

### 4.1 Sync algorithm (`Indexer.sync`)
Crawl -> compare with `files` rows under those roots:
- same path and (size, mtime within 1 ms, kind) unchanged -> nothing.
- changed -> `requeue` (delete non-name segments + fts rows, state `pending`).
- new path but same `(device, inode)` as a vanished path with same size/mtime -> **move/rename: only path + name row update, no re-embedding**.
- else insert as `pending` (name segment created immediately).
- rows not seen -> deleted (except under roots that vanished, e.g. unplugged drive: rows kept; `store.scope` limits pending/count queries to connected folders).
Writes batched: one transaction per sync; per-file commit in one transaction (segment + fts together).
No periodic rescan of the disk; change-driven only.

### 4.2 Pipeline (`Indexer.process`)
Two-stage overlap: preparation thread (decode/extract file N+1, scratch dir `$TMP/DigUp-<pid>/<uuid>/batch-N`) while the model embeds batch N. Batch = 8 images/screenshots, otherwise 1 file. Order: `pending ORDER BY kind-priority, mtime DESC`. `shouldStop` polled between batches. Stale scratch dirs of dead PIDs cleaned at start. Long files: first step in the first pass, `finishLongFiles()` later (steps of 30 pages / 40 chunks) only once nothing is pending, resumable via `files.info.read_to/read_end` and `state='partial'` (partial files are already searchable).

### 4.3 Helper loop (`Sources/digup/IndexService.swift`)
Protocol: stdin lines `sync | sync code | stop | backfill on | backfill off` (EOF = stop); stdout JSON events `missing pruned scanning sync file rest summary waiting idle error exit stopped rescan reindex`. Loop: sync -> if sync queued <= `--new-limit` (50) files, index just those immediately (always allowed) -> if `backfillAllowed` and still pending, index the backlog -> code index -> `finishLongFiles`. Yields: stop/backfill-off immediately between batches; new sync request after indexing got at least as long as the last sync took (`yieldAt = now + max(syncDuration, 2 s)`) to avoid starvation by a constantly changing folder. After idle waits **60 s `--linger`** (bursts of screenshots) then exits (frees ~1 GB model). If model files missing: only syncs (names searchable), emits `waiting for model`, exits.

### 4.4 File watching
- Mac: FSEvents, latency 0.25 s (main) / 2 s (code), `FileEvents|NoDefer`, hidden paths ignored (`Sources/DigUpApp/FolderWatcher.swift`).
- Win/Linux: Rust `notify` 8.2 (`ReadDirectoryChangesW` / inotify) `RecursiveMode::Recursive` (`shell/src-tauri/src/watcher.rs`). Debounce thread: after first event wait until **no event for `quiet`** or `longest` since burst start. Main folders: quiet = **2 s**, longest = unbounded. Code folders: quiet = **60 s**, longest = **600 s**. Filters events by `walked()` (same skip rules as crawler: dotted, developer folders, `.noindex`, user-skipped, Windows hidden attr) and ignores the index's own folder; event with no paths (overflow) = assume anything changed. `Access` events ignored. On callback -> `run_index()` -> either writes `sync` to running helper's stdin or starts a new `index-service`.

### 4.5 Power / CPU / scheduling policy
- **Mac** (`Sources/DigUpApp/PowerPolicy.swift`): backfill (big first pass) waits when Low Power Mode, thermal state serious/critical, or (setting "Index on battery", default ON) on battery when that setting is off. Event-driven (IOPS run-loop source, thermal and power-state notifications), not polled. New files (<= 50) always index immediately. Implemented by sending `backfill on/off` to the helper.
- **Windows/Linux: NO battery or thermal policy** (grep confirms none in shell). Instead:
  - Helper started with `BELOW_NORMAL_PRIORITY_CLASS (0x4000)` + `CREATE_NO_WINDOW (0x08000000)` on Windows; `nice(10)` via `pre_exec` on Unix (`helper.rs`, `Launch.background`). Search helper runs at normal priority.
  - Threads capped at 8 (`DIGUP_THREADS`), GPU used only if measured faster.
  - "Index only at set hours" (default 01:00-07:00): `hours.rs` — minutes-since-midnight range across midnight; shell polls the clock **every 30 s** (`watch_hours`), stops the helper when leaving window (`index.stop()` -> writes `stop`, 2 s grace then kill), restarts on entry. Search works any hour.
  - Pause/Resume from tray: stop helper; no new start until resume; not persisted (new launch isn't paused).
  - Speed check waits for quiet CPU (`SystemLoad`: GetSystemTimes busy fraction, up to 60 s) and for setup's folder estimates (<= 120 s) so it doesn't mismeasure.
  - Process memory/time **Watchdog** (`Sources/digup/Watchdog.swift`): 1 s loop; memory limit = clamp(physical/2, 4 GB, 8 GB); per-file time limit **15 min**; on breach writes `stopped-file.json` and exits **75 (EX_TEMPFAIL)**. Next helper marks that file `failed "It took more than 15 minutes to read"` (or partial->done) and continues. Shell restarts on 75, max 3 times per 10 min (`index_ended`).
  - On Windows all helpers are in a Job Object with `JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE` (die with the shell; `end_all()` before installer update); Unix helpers poll for parent death (`ParentWatch.swift`).
- `may_index()` gate in `main.rs`: needs model ready + at least one folder, not measuring, not quitting, not paused, not held by hours.

---

## 5. Model download / onboarding

### 5.1 Download (`Sources/DigUpKit/FileFetcher.swift`, `Sources/digup/DownloadModel.swift`, `shell/.../helper.rs ModelDownload`)
- Run as `digup download-model [--to DIR]` helper; events: `file{name,bytes,from:cache|download}`, `progress{bytes,total,all_bytes,all_total}` (<= 5/s), `waiting`, `verifying`, `retry{message,seconds}`, `done{folder}`, `error{message}`.
- Sizes: 309,855,456 + 554,821,024 = **864,676,480 bytes (~865 MB)**; order text first then mmproj.
- Sources: **Hugging Face** `resolve/<pinned-commit>/<file>` (redirect to CDN; Range header re-applied on redirect). First tries the HF cache (`$HF_HUB_CACHE`, `$HF_HOME/hub`, `~/.cache/huggingface/hub/models--ggml-org--embeddinggemma-2-GGUF/snapshots/<rev>/`) and copies if size AND sha256 match.
- Writes `<name>.partial`, resumes with `Range: bytes=N-`; validates `206` Content-Range starts at N, `200` restarts from 0; request timeout 60 s, resource timeout 7 days, `waitsForConnectivity` on Apple (elsewhere retry loop).
- Verify: size, then **SHA-256** (8 MB chunks, own SHA256.swift on Windows) before rename to final name -> "a file being there is a good one". 3 retries on bad checksum; transient errors (429, >=500, net) retried up to 20 times with backoff `min(60, 2^min(failures,6))` s (2,4,8,..60).
- Shell state machine (`model_event` in `main.rs`): checking | downloading | waiting | ready | failed; if helper ends with no final word, reruns once (verifies, says done).
- After "ready": Win/Linux run `digup speed --model --if-needed --when-quiet 60 --json` then start indexing.

### 5.2 Onboarding UI (`shell/ui/setup.{html,js,css}`, `website/content/docs/first-launch.md`)
1. Welcome (what it does + the one download; **download starts in background immediately**, progress bar at bottom of every step).
2. Folders: usual folders listed with file counts per kind and **time estimate measured on this computer** (`digup estimate <folders> --json`: `Costs` M4-Pro seconds/unit scaled by speed check, later replaced by `MeasuredCosts` from actual indexing); subfolder tri-state tree, Add Folder, skip folders/types. Downloads starts unchecked. "Start Indexing" applies.
3. Optional code-search step if code projects detected.
4. Try the hotkey (Ctrl+Shift+Space; `CommandOrControl+Shift+Space`), conflicts refused with reason.
5. "You're all set" + progress of download then indexing with time left. File names searchable before the model arrives.

### 5.3 Settings the shell persists (`shell/src-tauri/src/settings.rs`, JSON in app config dir: `%APPDATA%\com.abdurrahim.DigUp\` / `~/.config/com.abdurrahim.DigUp`, atomic write via `.json.new` + rename)
`folders, skipped, skipTypes, hotkey, setUp, centerPanel, indexHoursOn, indexHours{start,end}, codeFolders, codeSkipped, codeEditor, deleteCodeIndex, window{...}, trayClick, updateChecksOff, processorOnly, updateChecked`.

---

## 6. The Windows/Linux Tauri shell: crate structure and dependencies (the reusable Rust part)

Location: `shell/src-tauri/` (single binary crate `digup-shell`, edition 2021, `publish = false`, ~5.2k lines of Rust, no workspace, no library crate) + `shell/ui/` (static HTML/CSS/vanilla JS served by Tauri; `build.frontendDist = "../ui"`, `withGlobalTauri: true`, i.e. `window.__TAURI__.core.invoke` / `.event.listen`; **no npm build, no bundler, no framework**; `shell/tests/composition.test.cjs` is the only JS test). `build.rs` only emits `cargo:rerun-if-changed=../ui` then `tauri_build::build()`.

### 6.1 Cargo.toml (verbatim essentials)

```toml
[package]
name = "digup-shell"
edition = "2021"
[build-dependencies]
tauri-build = { version = "2.7.2" }
[dependencies]
tauri = { version = "2.12.3", features = ["tray-icon", "protocol-asset", "macos-private-api", "image-png"] }
tauri-plugin-global-shortcut = "2.4.1"
tauri-plugin-opener          = "2.7.1"
tauri-plugin-single-instance = "2.5.3"
tauri-plugin-dialog          = "2.8.2"
tauri-plugin-autostart       = "2.5.1"
tauri-plugin-updater         = "2.13.3"
notify     = "8.2.0"
serde      = { version = "1", features = ["derive"] }
serde_json = "1"
tokio      = { version = "1", features = ["sync"] }        # only oneshot channels
[target.'cfg(unix)'.dependencies]    libc = "0.2"
[target.'cfg(windows)'.dependencies]
windows-sys = { version = "0.61", features = ["Win32_Foundation","Win32_Security","Win32_System_JobObjects",
   "Win32_System_Registry","Win32_System_SystemInformation","Win32_UI_Shell","Win32_System_DataExchange","Win32_System_Memory"] }
[target.'cfg(target_os = "linux")'.dependencies]   gio = "0.18"  gtk = "0.18"  zbus = "5"
[target.'cfg(not(target_os = "linux"))'.dependencies]   drag = "2.1.1"     # drag a result file out of the window
[profile.release] codegen-units = 1  lto = true  opt-level = "s"  panic = "abort"  strip = true
```
`.cargo/config.toml`: `rustflags = ["-C", "target-feature=+crt-static"]` for `x86_64-pc-windows-msvc` and `aarch64-pc-windows-msvc` (no VC++ redist needed).
`tauri.conf.json` highlights: `windows: []` (all windows created in Rust), strict CSP `default-src 'self'; connect-src ipc: http://ipc.localhost; img-src 'self' asset: http://asset.localhost data:; media-src 'self' asset: ...; style-src 'self' 'unsafe-inline'`, `assetProtocol.enable` with **empty scope extended at runtime** (`app.asset_protocol_scope().allow_directory(folder, true)` for each chosen folder so the webview can show thumbnails via `asset:` URLs), NSIS `installMode: currentUser` (no admin), `installerHooks: windows/hooks.nsh`, updater with minisign pubkey + `requireSignedVersion`, endpoints `https://raw.githubusercontent.com/ARahim3/DigUp/main/updates/{{target}}-{{arch}}.json`. One capability file `capabilities/default.json` = `core:default` for windows `panel, panel-centered, main, setup, settings, code-folders`.

### 6.2 Module map (`shell/src-tauri/src/`, lines)

| File | Lines | Role |
|---|---|---|
| `main.rs` | 2027 | `Shell` state struct (settings, SearchService, IndexService, ModelDownload, status, watchers, tray items, flags); ~45 `#[tauri::command]`s; window creation (panel 780 px wide, `FIELD_HEIGHT 56`; main window; setup; settings); tray menu; `watch_hours`; `model_event`/`index_event`/`index_ended`; `measure_then_index`; `reload` (throttled to 1 per 3 s while indexing) |
| `helper.rs` | 411 | **The process supervisor.** `Launch{program,args,env,log,background}.spawn()`; `SearchService` (JSON-lines request/reply keyed by monotonically increasing id over child stdin/stdout, `HashMap<u64, oneshot::Sender<Value>>` pending map, lines without `id` are events, auto-restart on next request, `ask()` async); `IndexService` (single instance, `run()` either writes `sync\n` to running child if args equal, or stops (writes `stop`, drops stdin, 2 s = 40x50 ms then `kill`) and respawns; emits `ended{status,owed}`); `ModelDownload`; Windows Job Object (`KILL_ON_JOB_CLOSE`, `end_all()` for installer updates). Child stderr -> appended log files (`search.log`, `index.log`, `model.log`, `speed.log`) |
| `watcher.rs` | 114 | `notify` recursive watcher + debounce thread + `walked()` filter (see 4.4) |
| `hours.rs` | 79 | `Hours{start,end}` minutes-since-midnight, default 60..420; `now()` via `localtime_r` / `GetLocalTime` |
| `settings.rs` | 74 | serde camelCase JSON settings, atomic save |
| `options.rs` | 143 | CLI args (`--helper --index --models --roots --code-roots --hotkey --toggle --at-login --debug-*`), default helper lookup (`<exe dir>/helper/digup(.exe)` or `../lib/DigUp/helper`) |
| `status.rs` | 309 | `Status` reducer: index helper events + model state -> one text line, progress, "held until", "paused", "measuring"; JSON snapshot pushed to pages as `state` event |
| `hotkey.rs` | 342 | Global shortcut: Tauri plugin on Windows/macOS/X11; on Wayland GNOME custom keybinding running `DigUp --toggle` (gio), KDE KGlobalAccel via zbus. Not relevant for Win+Mac-only OfficeBuddy except the Windows path |
| `tray_icon.rs` | 102 | Draws tray icon with progress sweep in code (pixels), paused bars, update dot |
| `updates.rs` | 327 | Daily check, tray item "Update to X", download+verify+install with `tauri-plugin-updater` |
| `moments.rs` | 111 | Open file at PDF page / media second in the default app (when app supports it) |
| `launch.rs`, `editors.rs`, `code.rs` | 136/225/69 | Spawn external programs (clean env on AppImage), open code at line in editors, offered code folders |
| `clipboard.rs` | 77 | Copy a result as a file: `CF_HDROP` on Windows via `windows-sys` (DataExchange+Memory), GNOME targets on Linux |
| `wayland.rs` | 49 | Linux only |

Frontend (`shell/ui/`): `panel.js` (581: the search-as-you-type state machine, 120 ms `TYPING_PAUSE`, generation counter so late keyword results don't replace meaning results, `embed_ahead`, `prewarm` on panel open), `window.js` (1212: main window with grouped results/previews), `results.js` (269: shared rendering, mirrors the engine's stopword list), `setup.js` (719), `settings.js` (553), `shortcut.js`, plus `*.html/*.css`. The only commands the frontend may send to the search helper are whitelisted in `ask`: `search, embed_ahead, text, render, prewarm, status, summaries`.

### 6.3 Search-service JSON protocol (`Sources/digup/SearchService.swift` header; use as spec for OfficeBuddy's Rust core API)

```
{"op":"search","q":..,"code":bool,"kinds":[..],"limit":40,"meaning":bool,"prefix_last":bool}
   -> {"hits":[{"path","kind","segment","segment_id","score","z","cosine","keyword_rank","loc","loc_end","focus","excerpt","modified","size","info"}],
       "strong":n,"meaning":bool,"ms":{"embed":..,"search":..}, "warning"?:..}
{"op":"embed_ahead","q":..}  -> ok (pre-embeds + caches while typing)
{"op":"text","segment":id}   -> {"text":..}         (preview body)
{"op":"render","path","kind":"pdf|video|image","loc","pixels"} -> {"image": tmpfile.jpg}  (max 2 concurrent, cached per path|mtime|kind|loc|pixels)
{"op":"reload"} | {"op":"folders",...} | {"op":"prewarm"} | {"op":"status"} | {"op":"summaries"} | {"op":"quit"}
events (no id): {"event":"ready"|"encoder"{state:ready|stopped|unavailable}|"exit"}
```
Index-service events listed in 4.3. Window-count of processes: 1 shell + 1 search helper (alive while panel used, exits after 10 min idle) + 1 index helper (only while there is work + 60 s) + 1 download helper (first run) + transient speed/estimate processes + ffmpeg children.

### 6.4 Packaging (`scripts/package-windows.sh`)
`swift build -c release --product digup`; copy `digup.exe`, llama.cpp DLLs (`Vendor/llama/lib/*.dll` incl. CPU variants and CUDA/Vulkan backend if built), `pdfium.dll`, Swift runtime DLLs, MSVC CRT DLLs, `ffmpeg.exe`, `ffprobe.exe` into `helper/` -> Tauri resource `helper/`; `npx @tauri-apps/cli@2.12.2 build --bundles nsis`; installer hook wipes `$INSTDIR\helper` on update and optionally deletes `%LOCALAPPDATA%\DigUp\{Models,index}` on uninstall (never on update). Signing only via `TAURI_SIGNING_PRIVATE_KEY` for updater artifacts (Windows installer itself unsigned: "Windows may say it doesn't recognize the app"). CI: Swift 6.4.0 via `compnerd/gha-setup-swift`; Linux packages via `scripts/package-linux.sh`.

---

## 7. Recommendations for OfficeBuddy (Tauri + Rust, Mac + Windows, low resource)

These are my suggestions derived from what DigUp learned the hard way.

### 7.1 What to copy as-is (constants and algorithms)
1. **Model**: `ggml-org/embeddinggemma-2-GGUF` Q8_0 at a pinned revision; verify size + SHA-256; resume with `.partial` + Range; retry backoff 2..60 s; try HF cache first. Never F16 (overflow). Text part only (310 MB) if you skip images/audio.
2. **Prompts**: query `task: search result | query: {q}`, doc `title: {title|none} | text: {chunk}`. Tokenize with BOS/EOS, truncate to max ctx keeping EOS. Mean pooling + manual L2 normalize. `n_seq_max=16` batch packing.
3. **Chunking**: ~1800 chars, 200 overlap, word-boundary cut, PDFs per page capped at 4000 chars; `minPageText=200` -> treat as scan (needs OCR or vision if you want it); chunks/doc cap 5,000, pages cap 5,000; first pass reads first 40 chunks / 30 pages, rest later (keeps new files searchable fast and bounds time per file).
4. **Skip digits-only text for vectors** (`hasProse`), still index it in FTS.
5. **Storage**: single SQLite (WAL, `synchronous=NORMAL`, `mmap_size=1GiB`), tables `files`/`segments`/`fts`/`meta` exactly as above; vectors as fp16 BLOB; FTS5 tokenizer `porter unicode61 remove_diacritics 2 categories 'L* N* Co M*'`; fingerprint in `meta` to force re-embed on model/settings change; `inode+device` move detection.
6. **Search**: brute-force fp16 matrix in one big allocation (VirtualAlloc/mmap, not malloc), score in 1024-row blocks, per-modality centering + z-score (sigma floor 0.02), `zGate=2.0`, FTS5 OR-query with `bm25(fts, 3.0, 1.0)`, word coverage, fusion `meaningWeight*z + wordsWeight*coverage^1.5 (+1 kind hint)`, lookup mode (digit-bearing terms) flips weights to 0.5 / 4.0. Keyword-only instant results on keystroke, meaning results after a 120 ms pause, `embed_ahead` per keystroke.
7. **Lifecycle for low resource use**: text-only encoder (ctx 512) lives in the search process only after the panel opens; unload model and release vector matrix after 5 min idle; indexing model loaded only while there is work (+60 s linger) and in a **separate child process at BELOW_NORMAL priority** so memory returns to the OS when done; thread cap 8; watchdog (4-8 GB, 15 min per file, restart on exit 75, skip the culprit file next run).
8. **Watcher**: `notify` 8.x, recursive, ignore access events, debounce 2 s quiet, apply the same skip rules as the crawler to event paths, treat empty-path events as overflow, ignore own index folder.
9. **First-run UX**: start model download immediately in background, names searchable before model exists (`name` segment inserted at crawl), time estimate per folder measured on this machine (one-time speed check + `MeasuredCosts` learning).

### 7.2 What to do differently in Rust (suggestions, not facts from DigUp)
- **Embedding runtime**: use the `llama-cpp-2` / `llama-cpp-sys-2` crate (or vendor llama.cpp + bindgen) at a pinned tag; DigUp's `llama_batch_ext` / `llama_process` API is brand-new (b11461) - verify the crate version exposes encoder-only embedding; otherwise use `llama_decode` on an embeddings context with `pooling=MEAN` (classic API) and still apply the no-logits patch/equivalent (or verify your tag already avoids the 1 MiB/token logits reservation for non-causal models). Keep llama.cpp in a **child process** (a second `[[bin]]` of the same workspace, JSON-lines over stdio like `digup`), not in the Tauri process, for the memory-return and crash-isolation reasons DigUp documents.
- Compile llama.cpp with `GGML_BACKEND_DL=ON GGML_CPU_ALL_VARIANTS=ON GGML_NATIVE=OFF` on Windows so one build runs on any x86-64 (avoids AVX2-only crashes); ship Vulkan/CUDA as optional DLLs; Metal embedded library on Mac; make CPU-vs-GPU choice by a one-time benchmark and offer a "processor only" override.
- **PDF**: `pdfium-render` crate with the same prebuilt bblanchon binaries (`chromium/8086`-style pinned tag + SHA-256 pins in a json file); serialize all PDFium calls behind one mutex.
- **Office**: `zip` + `quick-xml` replacing miniz + custom XMLScanner; port `OfficeText.swift` logic (sharedStrings, sheet rows with `\t`, slide order via `sldId`, notes); enforce a declared-size cap before inflating (zip-bomb guard 64 MB/entry) and a 10M char cap.
- **SQLite**: `rusqlite` with `bundled` + FTS5 (`features = ["bundled"]` compiles FTS5 in), custom blocking single writer thread; load vectors with `Connection::query_row`/`get_ref` -> `&[u8]` directly into the preallocated fp16 matrix (`half` crate), dot products with `f32` blocks (`std::simd`/`wide`/`matrixmultiply`); on Windows use `VirtualAlloc`/`VirtualFree` (via `windows-sys`) or `memmap2` anonymous maps so `drop` truly frees.
- **Windows hidden/cloud placeholder checks** need `GetFileAttributesW` flags (`0x2 HIDDEN`, `0x400000`, `0x40000`, `0x1000 OFFLINE`); use `std::os::windows::fs::MetadataExt::file_attributes` and the file index via `GetFileInformationByHandle` (or `std::fs::Metadata::file_index()` on nightly) for move detection. Use `walkdir`/`ignore` with explicit native handling, do not follow junctions.
- **Power policy that DigUp lacks on Windows**: add `GetSystemPowerStatus` (AC/battery, battery saver flag) + `PowerRegisterSuspendResumeNotification`/`RegisterPowerSettingNotification`; on Mac `IOPSNotificationCreateRunLoopSource` + `NSProcessInfo.lowPowerModeEnabled` + `thermalState`. Map to a single `backfill_allowed` bool sent to the indexer exactly like DigUp's `backfill on/off`; always allow <= 50 new files. Consider `SetPriorityClass(IDLE_PRIORITY_CLASS)` + `PROCESS_MODE_BACKGROUND_BEGIN` (I/O+memory priority) for the indexer; DigUp only uses BELOW_NORMAL.
- **Embedding dimension**: DigUp stores full 768-d fp16 (1.5 KB/vector). EmbeddingGemma supports Matryoshka truncation to 512/256/128 (model-card fact, not exercised by DigUp): truncating to 256 + renormalizing would cut RAM/disk 3x; if you do it, put the dim in the index fingerprint and re-run an eval - DigUp's thresholds (`zGate 2.0`, sigma floor 0.02) were tuned at 768 and would need re-tuning.
- **Eval harness**: copy `evals/*.json` structure (`{q, expect:[path@start-end], tag}` per query) and metric set (R@1 / top-5 / MRR) - DigUp rejected many "obvious" ideas (RRF, per-modality sigma, OCR text vectors, longer/shorter code chunks) only because it measured them. Reference-vector regression test for llama.cpp bumps (`ReferenceVectorTests`, cosine tolerance) is worth porting.

### 7.3 Pitfalls DigUp documents (save yourselves the debugging)
- Windows: `fopen` in mtmd uses the ANSI code page -> read image/audio bytes yourself and use `mtmd_helper_bitmap_init_from_buf`. Foundation/CRT file-size APIs trapped on 2-4 GiB files; PDFium length is `unsigned long` (4 GB max on Windows).
- Vulkan backend init takes seconds and some GPUs return wrong/empty vectors -> need a cpu-only switch that *unloads* GPU backends, and a parity check between devices after the speed check.
- A virus scanner reads the freshly downloaded model right after download: speed checks must wait for a quiet CPU or they report a 30x slower machine.
- SQLite: two processes opening a new DB at once can get `SQLITE_BUSY` on the WAL switch; retry for up to 5 s. Run migrations under `BEGIN IMMEDIATE` with 60 s busy timeout. Deleting an open DB fails on Windows -> retry deletes for 60 s and again at next start.
- Apple's PDFKit once grew to 30 GB on a single page; PDFium/ffmpeg can also hang -> keep the watchdog (memory + per-file time), run extraction in the helper, never in the UI process.
- Don't use malloc for the big vector matrix and expect it to shrink; mmap/VirtualAlloc.
- macOS drag/Windows drag-out of result files needs the `drag` crate; clipboard copy of files needs raw `CF_HDROP` (`windows-sys`), no Tauri plugin does it.
- Tauri: create windows lazily in Rust (`windows: []`), `single-instance` plugin to route `--toggle`/second-launch, `ExitRequested{code:None}` -> `prevent_exit()` to live in the tray; asset-protocol scope must be extended at runtime for user folders.

### 7.4 Rough numbers to calibrate targets
- First pass (M4 Pro, Metal): ~0.12 s/photo (140 tok), 0.32 s/screenshot (OCR-bound), 0.09 s/PDF page, 0.045 s/doc chunk (40 batched), 0.0089 s per second of audio, 0.019 s per second of video. Win/Linux CPU-only: ~5 s/photo on a 2017 i5; text is ~50x slower on weak CPUs than M4 Pro.
- Memory: query encoder ~250 MB text-only; indexer ~1 GB model, up to ~2 GB RSS peak, watchdog cap 4-8 GB; vectors 70k = 108 MB fp16; idle app ~tens of MB (Mac idle figure from site config `site.numbers.idle_mac`).
- Index size: ~1.5 KB/vector + FTS text (~2.4 bytes index/char for code); a 64k-vector index is what mmap_size and keystroke search latency were tuned on (issue #93).
- Latency: query embed in ms-range warm; whole panel search tens of ms (Mac). Cold start of search helper pays model load (~sub-second to a few seconds), hence `prewarm` on panel open and `embed_ahead`.

### 7.5 Files worth reading first (absolute paths)
- `/Users/mihkel/repos/OfficeBuddy/dev-assets/DigUp/Sources/DigUpKit/Searcher.swift` (hybrid ranking)
- `/Users/mihkel/repos/OfficeBuddy/dev-assets/DigUp/Sources/DigUpKit/IndexStore.swift` (schema, migrations, move detection)
- `/Users/mihkel/repos/OfficeBuddy/dev-assets/DigUp/Sources/DigUpKit/Indexer.swift` (pipeline, long-file steps)
- `/Users/mihkel/repos/OfficeBuddy/dev-assets/DigUp/Sources/DigUpKit/Extractors.swift` (chunking)
- `/Users/mihkel/repos/OfficeBuddy/dev-assets/DigUp/Sources/DigUpKit/Model.swift` (IndexOptions constants, Prompts)
- `/Users/mihkel/repos/OfficeBuddy/dev-assets/DigUp/Sources/DigUpKit/ModelFiles.swift` (URLs, sizes, hashes)
- `/Users/mihkel/repos/OfficeBuddy/dev-assets/DigUp/Sources/LlamaRuntime/LlamaEmbedder.swift` (llama.cpp params, batching, backends)
- `/Users/mihkel/repos/OfficeBuddy/dev-assets/DigUp/Sources/digup/IndexService.swift`, `SearchService.swift`, `Watchdog.swift`, `DownloadModel.swift`
- `/Users/mihkel/repos/OfficeBuddy/dev-assets/DigUp/Sources/DigUpKit/Platform/Portable/PDF+Portable.swift`, `Docs+Portable.swift`, `Media+Portable.swift`, `Files+Portable.swift`; `Sources/DigUpKit/OfficeText.swift`
- `/Users/mihkel/repos/OfficeBuddy/dev-assets/DigUp/shell/src-tauri/Cargo.toml`, `src/main.rs`, `src/helper.rs`, `src/watcher.rs`, `src/hours.rs`
- `/Users/mihkel/repos/OfficeBuddy/dev-assets/DigUp/scripts/build-llama.sh`, `llama.cpp-no-logits.patch`, `fetch-vendor.sh`, `vendor-checksums.json`, `package-windows.sh`
- `/Users/mihkel/repos/OfficeBuddy/dev-assets/DigUp/evals/*.json`, `Tests/LlamaRuntimeTests/ReferenceVectorTests.swift`
