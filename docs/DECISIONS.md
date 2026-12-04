# Decisions log — items needing your input

Each item has the **default I took** so work could continue. Change any of them and I'll adapt.
Status: 🟡 = needs your call, 🟢 = decided (reversible), ⚪ = later.

## Runtime & models

1. 🟡 **LLM runtime: `llama-server` sidecar processes (default) vs in-process `llama-cpp-2`.**
   Took: sidecar. Two child processes (chat + embeddings), started on first use, stopped after 10 min idle (frees all RAM), killed with the app. Gemma 4 chat templates + native tool calling come "for free" via `--jinja`; no C++ toolchain in our build, so Mac+Windows CI stays simple.
   Cost: ~15–25 MB extra binary, slower first answer (model load 2–5 s). In-process (`llama-cpp-2`) is the fallback if you want one binary; DigUp does in-process for embeddings.
2. 🟡 **Where the llama.cpp binary comes from.** Took: downloaded on first run from the official ggml-org GitHub release, pinned tag (now `b12870`; ≥ b11619 needed for the EmbeddingGemma 2 image fixes), into `officebuddy_data/runtime/`. Alternative: bundle it in the installer (bigger download, works fully offline, needs code-signing/notarization of the extra binary on macOS).
3. 🟢 **Windows GPU (decided 2026-12-04: autodetect like Unsloth).** `choose_variant()` picks a build. NVIDIA cards with ≥3.5 GB and a recent enough driver get CUDA 13.5 or 12.4, depending on driver and architecture; older drivers get Vulkan. AMD or Intel cards with ≥3.5 GB, Intel Arc and recent Radeon APUs get Vulkan. Everything else runs on the CPU. The user can override this in Settings. Fallback ladder (Automatic): **CUDA → Vulkan → processor.** If CUDA fails to start, the assistant switches to the processor at once (same files, no wait) and the Vulkan build (33 MB) downloads in the background and takes over. If Vulkan fails too, it stays on the processor with the Vulkan files. Failed builds are remembered in `runtime.json` (`gpuFailed`) until the user picks an engine in Settings or presses "Try the graphics card again". Not run on real Windows yet. Decided (revised 2026-12-04): **Automatic picks CUDA on NVIDIA with a recent driver** (~600 MB, downloaded with the models during first setup, which can take longer). Vulkan (33 MB) is used for older drivers and can be chosen in Settings. A model download also installs the engine, so setup is one step. 🟡 Open: Should existing CPU installs upgrade automatically, or only via the Settings button?
4. 🟢 **Recommended models (nothing downloaded):**
   | Role | Default | Size | Alternative |
   |---|---|---|---|
   | Search (embeddings) | `ggml-org/embeddinggemma-2-GGUF` → `embeddinggemma-2-Q8_0.gguf` | 310 MB | `unsloth/embeddinggemma-2-GGUF` → `UD-Q4_K_XL` 176 MB (lite) |
   | Chat | `unsloth/gemma-4-E2B-it-qat-GGUF` → `gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf` | 2.6 GB | `unsloth/gemma-4-E4B-it-GGUF` → `Q4_K_M` 5.0 GB (16 GB RAM+) |
   Never F16 for EmbeddingGemma (activations overflow). Text tower only — no `mmproj` (images/audio search) in v1.
5. 🟢 **Image search (decided 2026-12-04: multimodal).** EmbeddingGemma 2 is multimodal. Image search adds `mmproj-embeddinggemma-2-Q8_0.gguf` (555 MB, also holds the audio encoder) and needs llama.cpp ≥ b11619. Being implemented; see `docs/research/multimodal-embeddings.md`.
6. 🟡 **Embedding vector size.** Took: full 768-d stored as f16 (DigUp-proven; ~1.5 KB/chunk, 30 MB per 20k chunks). Option: Matryoshka 256-d (3× smaller) after an Estonian eval.
7. ⚪ **Estonian retrieval quality of EmbeddingGemma 2** is unverified (Estonian isn't explicitly listed). Proposal: small eval set (30 Estonian queries over your real docs) before locking in. Do you have sample documents I can use?

## Search & language modules

8. 🟢 **Ranking** = DigUp's z-score fusion (meaning z-score + keyword coverage^1.5, ID-lookup mode), not RRF — DigUp measured it better.
9. 🟢 **Estonian module (decided 2026-12-04: not bundled, user adds it).** The Snowball stemmer is built in. The Vabamorf plugin is a separate free download, installed from **Settings › Languages › Install from .zip…** (copied into the data folder, checked by loading it, older copies retired; takes effect after a restart). Loading it dynamically and offering it separately keeps the LGPL obligations to that one file. We still have to publish its source and build. Built and tested on macOS; **the Windows build script is untested**. Remaining questions:
   - Where do users download it from? Proposal: a GitHub release asset per platform with a link in the user guide. Needs a remote.
   - LGPL: upstream LICENSE has no version number → needs legal confirmation; we must ship/offer the plugin source.
   - Compound parts are indexed (so *aruanne* finds *raamatupidamisaruanne*) but not expanded at query time. Lexicalized compounds also split (*aruanne → aru + anne*), adding some noise. Keep?
   - macOS notarization: plugin must be signed with the same Team ID (or the app needs the disable-library-validation entitlement).
   - **Spell checking (added 2026-12-04)** comes from the same module (`ob_lang_spell`, optional symbol, ABI stays 1). Defaults taken: on by default when the module is present; only Estonian is checked; paragraphs where most words are unknown (English, Russian…) are left unmarked; Word's `noProof` is respected and `et-*` language tags force checking; "Add to dictionary" is a per-data-folder JSON list (not synced, not shared between users); "Ignore" lasts until the app closes. Old module builds without the symbol keep working for search but show "needs the module". Open: should English be spell-checked too (needs a Hunspell-style dictionary, licensing)? Should the dictionary also feed search?
10. ⚪ More languages (Finnish, Russian, Latvian, Lithuanian have Snowball stemmers → trivial to add). Which matter?

## Documents & editing

11. 🟢 **Word editing (decided 2026-12-04: eigenpal).** Now on `@docx-editor.dev/core` 2.43 (eigenpal's renamed engine, Apache-2.0, no React). It edits OOXML directly and keeps headers, footers, styles, numbering and run formatting. AI proposals apply on Keep and replace only the span that differs. The old mammoth/TipTap path and the "Save as copy" warning are gone.
    - 🟢 **Tracked changes: no licence (decided 2026-12-04).** We don't buy `@docx-editor.dev/pro`. AI edits stay simple: the proposal shows in chat, Keep applies it to the open document, Undo (and file version history) takes it back. Existing tracked changes in a file are kept on save. Writing our own Word revisions (`w:ins`/`w:del`) on Keep is possible later if users ask for it.
    - 🟢 **Layout accuracy (decided 2026-12-04: bundle fonts).** `@docx-editor.dev/fonts` ships open-licensed stand-ins with Word's character widths (Calibri → Carlito, Cambria → Caladea, Arial/Times New Roman/Courier New → Liberation, Century Gothic, Segoe UI), plus symbol, maths, Arabic and emoji fallbacks. Text is shaped with HarfBuzz (WebAssembly; the CSP now allows `'wasm-unsafe-eval'`). Each face loads from the app bundle when a document first uses it. Adds about 13 MB of fonts and 0.44 MB of WebAssembly to the app. Licences ship in `static/licenses/fonts/`. **Aptos** (Office default since 2023) can't be bundled (© Microsoft, redistribution needs a licence) and no verified open metric clone exists (Akasia's repository is gone). Decided: use Aptos when installed in the system font folders (Microsoft offers a free download; Office's private cloud-font cache is not read), else map it to Carlito/Calibri as older Word does (Aptos Serif → Cambria, Aptos Mono → Courier New).
    - 🟢 **Print / PDF (decided 2026-12-04: system print dialog).** eigenpal's PDF converter (`exportPdf`, `runChromePrint`) is part of the paid Pro package and needs a Node.js server, so it is not used. The Print button (Cmd/Ctrl+P) paints every page from the engine's layout into a print-only container at true paper size (the editor itself only builds pages near the screen), with the same bundled fonts, and opens the system print dialog through Tauri. "Save as PDF" there (Mac) or "Microsoft Print to PDF" (Windows) gives the PDF. Limits: the PDF is made by the system, so text is selectable but there are no PDF bookmarks or links; a document with mixed page sizes prints every page on the first page's size. A one-click "Export PDF" without the dialog would need our own PDF writer: later, if users ask.
    - 🟡 **Size:** the app grows by about 5.8 MB of JavaScript (one chunk, loaded only when a Word file opens). Keep it bundled or make it an on-demand download?
    - ⚪ The version is pinned with `~2.43`, so a policy for updates is needed. Undoing back to the saved state still shows the tab as unsaved. Pages stay white in dark mode.
    - ⚪ The full OnlyOffice pack (docx/xlsx/pptx, AGPL) is still an option later; see `docs/research/office-editor.md`.

12. 🟢 **Excel**: grid editor; saves cell changes into the original file via `umya-spreadsheet` (keeps formatting). No charts/pivots editing.
13. 🟢 **PDF**: view only (pdf.js). **PowerPoint**: slide text editable in place (formatting kept, no layout editing). Legacy `.doc/.xls/.ppt`: `.xls` readable; `.doc/.ppt` not supported.
14. 🟡 **Versioning.** Took: automatic snapshot on every save and before applying AI edits, kept in `officebuddy_data/versions/`, max 30 per file (manual ones kept). Alternative: git-backed history (heavier, not user-friendly).

## Assistant

15. 🟢 **Tools** (no shell/scripts): `search_files`, `read_file`, `list_folder`, `edit_file` (exact text replace, pi-style), `replace_in_files` (bulk find/replace across open files — the "script-like" bulk edit, but declarative and previewable), `set_cells`, `remember`, `define_term`, `calculate`, `date_calc`, `write_text`. All edits are proposals → Keep/Undo per change or all.
    - 🟢 **Writing (added 2026-12-04).** Users asked it to "create elulugu.docx and write…"; it could only replace existing text, so it refused, and `edit_file` failed on an empty file. Now one tool, `write_text` (path, Markdown content, at end/start): an open file gets the text appended (also an empty one); any other name proposes a **new** .docx (default), .md or .txt file. New files may go only into indexed folders, folders shown in the file list, or the folder of an open file, never over an existing file. Keep creates the file (A4, Calibri 11, Word's heading/list/table styles, Estonian language) and pastes the Markdown as real Word formatting (headings, bold, lists, bordered tables); the user then saves. One tool rather than create/insert pairs keeps the 4096-token budget for low-end laptops (the tool list is ~4 k characters). Tested with Gemma 4 E4B: it writes and calls the tool for letters and new documents. Open: should Keep also save a new file right away?
    - 🟢 **Review in the document (added 2026-12-04).** Word files show each pending change in place: old text highlighted, a compact card (diff or Markdown preview of added text) with Keep/Undo beside the page when there is margin, else one line under the paragraph. A floating bar at the bottom of the editor keeps/undoes all changes in that file. Chat messages are selectable and have a hover Copy button (assistant replies copy as formatted text too).
    - 🟢 **AI servers locked to the app (added 2026-12-04).** llama-server listens on localhost with CORS open to any origin, so a web page could have used the local model. Each run now starts the servers with a random key (`LLAMA_API_KEY`, in the environment, not the command line); only the app sends it.
16. 🟡 **Bulk edit ideas beyond find/replace** (full brainstorm: `docs/BRAINSTORM_TOOLS.md`). **Built idea (a) as tool `transform_each`** (paragraph/line/spreadsheet-column units, ≤60 per run, one proposal). Others not built: (a) "apply instruction to each paragraph/row" — app loops the model over each unit and shows all proposals together (e.g. "translate column C", "make every heading Title Case"); (b) regex with capture groups in replace; (c) templated fill ("fill this letter for each row in sheet X") producing new files *as drafts* only. (a) fits a small model best. Want it?
17. 🟡 **Memory**: assistant can only *suggest* memories/glossary terms; user confirms. Memory is injected every turn (capped ~600 chars), glossary only when a term appears. OK, or should the assistant save automatically?
18. 🟡 **Can the assistant read files that are not open?** Took: yes, read-only, but only inside indexed folders (so it can answer "what does the contract say about…"). Editing only open files.
19. 🟡 **Outlook email search** (research in `docs/research/outlook.md`). With M365, mail is only local for classic Windows Outlook: an OST that holds 12 months, is locked while Outlook runs, and is fiddly to parse. New Outlook (the default from March 2027), Mac Outlook and the web have nothing usable locally. Proposal:
    - **v1:** import a **.pst export** through a guided Estonian wizard. The user does *File › Open & Export › Import/Export › Export to .pst* and drops the file in. Fully local, IT does nothing, but it is a snapshot.
    - **v2:** **"Connect Microsoft 365" through Graph** with delta sync into the local index. Works on Mac and new Outlook and covers the full history. **Needs one admin consent per organisation**, because `Mail.Read` is excluded from default user consent. We need an Entra app registration and ideally Verified Publisher status.
    - Skip live OST reading.
    - Decide: is that order right? Will your customers' IT grant consent?

## Packaging

20. 🟢 **Data location (decided 2026-12-04: standard install on Mac).** macOS uses `~/Library/Application Support/OfficeBuddy`. Windows uses `officebuddy_data` next to the .exe (the per-user installer location is writable), falling back to `%LOCALAPPDATA%\OfficeBuddy`. An existing `officebuddy_data/` folder or a `portable` marker next to the app forces portable mode on any OS.
21. ⚪ Code signing / notarization (Apple Developer ID, Windows signing cert) — needed before giving it to non-technical users (otherwise scary warnings).
22. 🟢 Release build: **16 MB app**, ~96 MB RAM at idle (plus the system web view), portable `officebuddy_data/` created next to the `.app`. CI workflow for macOS + Windows added (`.github/workflows/build.yml`) — needs a GitHub remote to run; Windows is otherwise unverified.

## Indexing freshness (added 2026-12-04)

23. 🟡 **Results from unreachable drives.** The index is kept while a drive is unplugged or the VPN is off, but search hides results whose file can't be reached. Should they show greyed out as "not reachable" instead? The existence check can also stall on a dead network path.
24. 🟡 **Folders unreachable for a long time.** Keep them forever and show "Not reachable" (current behaviour), or offer to remove them after N days?
25. ⚪ **Content-hash reuse.** It would catch copies and moves between folders without re-embedding, at the cost of reading each file once more. Not done; moves matched by name, size and date are already reused.
26. ⚪ **Index the file the user opens first.** Needs a hook from the editor. Check intervals (45 min local, 10 min network, 2 min unreachable or locked) are constants, not settings.
27. ⚪ **Windows battery detection** still always reports mains power, so on Windows the background check doesn't pause on battery. Network drives are detected by path only.

## Image search (added 2026-12-04)

28. 🟡 **Upgrading the old engine.** Engines installed with b11461 keep running. Should the app prompt the user to upgrade to b12870, or upgrade automatically?
29. 🟡 **Image search default and download.** It is on by default for machines with ≥12 GB RAM. Should the wizard download the 555 MB projector automatically when the toggle is on?
30. 🟡 **Speed of image mode.** Image mode runs the embed server with `-np 1 -c 2048`, which serialises embeddings, so text indexing is slower. Should it use parallel slots instead (more RAM)?
31. 🟡 **Small picture collections.** Pictures must reach z ≥ 2 to rank, so with fewer than about 6 pictures they are found only by name. Should there be a raw-cosine fallback?
32. ⚪ HEIC (iPhone photos) needs libheif, so it is skipped for now. Scanned PDFs are not embedded as images yet. Pictures inside older Word/PowerPoint files are found only after "Rebuild". Should we force a rescan? The CUDA 13.5 build currently requires a driver that supports 13.5.
