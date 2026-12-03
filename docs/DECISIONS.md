# Decisions log — items needing your input

Each item has the **default I took** so work could continue. Change any of them and I'll adapt.
Status: 🟡 = needs your call, 🟢 = decided (reversible), ⚪ = later.

## Runtime & models

1. 🟡 **LLM runtime: `llama-server` sidecar processes (default) vs in-process `llama-cpp-2`.**
   Took: sidecar. Two child processes (chat + embeddings), started on first use, stopped after 10 min idle (frees all RAM), killed with the app. Gemma 4 chat templates + native tool calling come "for free" via `--jinja`; no C++ toolchain in our build, so Mac+Windows CI stays simple.
   Cost: ~15–25 MB extra binary, slower first answer (model load 2–5 s). In-process (`llama-cpp-2`) is the fallback if you want one binary; DigUp does in-process for embeddings.
2. 🟡 **Where the llama.cpp binary comes from.** Took: downloaded on first run from the official ggml-org GitHub release, pinned tag (`b11461`, first with EmbeddingGemma 2), into `officebuddy_data/runtime/`. Alternative: bundle it in the installer (bigger download, works fully offline, needs code-signing/notarization of the extra binary on macOS).
3. 🟡 **Windows GPU.** Took: CPU build by default (Vulkan is flaky on office laptops with Intel iGPUs). Option: auto-detect + speed test like DigUp and switch to Vulkan/CUDA.
4. 🟢 **Recommended models (nothing downloaded):**
   | Role | Default | Size | Alternative |
   |---|---|---|---|
   | Search (embeddings) | `ggml-org/embeddinggemma-2-GGUF` → `embeddinggemma-2-Q8_0.gguf` | 310 MB | `unsloth/embeddinggemma-2-GGUF` → `UD-Q4_K_XL` 176 MB (lite) |
   | Chat | `unsloth/gemma-4-E2B-it-qat-GGUF` → `gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf` | 2.6 GB | `unsloth/gemma-4-E4B-it-GGUF` → `Q4_K_M` 5.0 GB (16 GB RAM+) |
   Never F16 for EmbeddingGemma (activations overflow). Text tower only — no `mmproj` (images/audio search) in v1.
5. 🟡 **Image/audio search (multimodal EmbeddingGemma 2).** Took: text only (saves 555 MB + compute). Could add photos/scans later — would also give "OCR-free" search over scanned PDFs.
6. 🟡 **Embedding vector size.** Took: full 768-d stored as f16 (DigUp-proven; ~1.5 KB/chunk, 30 MB per 20k chunks). Option: Matryoshka 256-d (3× smaller) after an Estonian eval.
7. ⚪ **Estonian retrieval quality of EmbeddingGemma 2** is unverified (Estonian isn't explicitly listed). Proposal: small eval set (30 Estonian queries over your real docs) before locking in. Do you have sample documents I can use?

## Search & language modules

8. 🟢 **Ranking** = DigUp's z-score fusion (meaning z-score + keyword coverage^1.5, ID-lookup mode), not RRF — DigUp measured it better.
9. 🟡 **Estonian module.** Built both: Snowball stemmer (built-in, "basic") and a **Vabamorf plugin** (`modules/vabamorf/`, "full": lemmas + compound parts, e.g. *läks → minema*, *raamatupidamisaruanne → raamat, pidamine, aruanne*). The plugin is a separate .dylib/.dll loaded at runtime from `officebuddy_data/modules/et/` (~3 MB, ~35 µs/token), so the LGPL code never links into the app; app falls back to Snowball if missing. Built & tested on macOS; **Windows build script untested**. Open questions:
   - Ship the plugin inside the app download by default, or as an optional "Estonian Pro" download?
   - LGPL: upstream LICENSE has no version number → needs legal confirmation; we must ship/offer the plugin source.
   - Compound parts are indexed (so *aruanne* finds *raamatupidamisaruanne*) but not expanded at query time. Lexicalized compounds also split (*aruanne → aru + anne*), adding some noise. Keep?
   - macOS notarization: plugin must be signed with the same Team ID (or the app needs the disable-library-validation entitlement).
10. ⚪ More languages (Finnish, Russian, Latvian, Lithuanian have Snowball stemmers → trivial to add). Which matter?

## Documents & editing

11. 🟡 **Word (.docx) editing fidelity.** Now two save paths: **text-only changes** (typing, accepted AI edits, no added/removed paragraphs, no formatting changes) are patched **in place** into `document.xml` — all formatting, headers/footers, images, styles kept. **Structural/formatting edits** fall back to rebuild via mammoth → TipTap → `docx` library, which loses complex layout; the user gets a warning listing what would be lost, with "Save as copy" as the default, and a version snapshot is always taken. Open question: is that enough, or do we need full-fidelity editing (OnlyOffice/Collabora = heavy; SuperDoc = AGPL)?
12. 🟢 **Excel**: grid editor; saves cell changes into the original file via `umya-spreadsheet` (keeps formatting). No charts/pivots editing.
13. 🟢 **PDF**: view only (pdf.js). **PowerPoint**: slide text editable in place (formatting kept, no layout editing). Legacy `.doc/.xls/.ppt`: `.xls` readable; `.doc/.ppt` not supported.
14. 🟡 **Versioning.** Took: automatic snapshot on every save and before applying AI edits, kept in `officebuddy_data/versions/`, max 30 per file (manual ones kept). Alternative: git-backed history (heavier, not user-friendly).

## Assistant

15. 🟢 **Tools** (no shell/scripts): `search_files`, `read_file`, `list_folder`, `edit_file` (exact text replace, pi-style), `replace_in_files` (bulk find/replace across open files — the "script-like" bulk edit, but declarative and previewable), `set_cells`, `remember`, `define_term`. All edits are proposals → Keep/Undo per change or all.
16. 🟡 **Bulk edit ideas beyond find/replace** (full brainstorm: `docs/BRAINSTORM_TOOLS.md`). **Built idea (a) as tool `transform_each`** (paragraph/line/spreadsheet-column units, ≤60 per run, one proposal). Others not built: (a) "apply instruction to each paragraph/row" — app loops the model over each unit and shows all proposals together (e.g. "translate column C", "make every heading Title Case"); (b) regex with capture groups in replace; (c) templated fill ("fill this letter for each row in sheet X") producing new files *as drafts* only. (a) fits a small model best. Want it?
17. 🟡 **Memory**: assistant can only *suggest* memories/glossary terms; user confirms. Memory is injected every turn (capped ~600 chars), glossary only when a term appears. OK, or should the assistant save automatically?
18. 🟡 **Can the assistant read files that are not open?** Took: yes, read-only, but only inside indexed folders (so it can answer "what does the contract say about…"). Editing only open files.
19. ⚪ **Outlook email search** (later): options are (a) read `.pst/.ost` (Windows, libpff), (b) Microsoft Graph API (needs Azure app registration + sign-in), (c) Outlook COM automation on Windows (only classic Outlook). Which Outlook do your users have (classic desktop, new Outlook, web/M365)?

## Packaging

20. 🟡 **Portable layout.** `officebuddy_data/` next to the app (on macOS next to `OfficeBuddy.app`). On macOS an app in `/Applications` usually can't write next to itself → we'd need to fall back to `~/Library/Application Support/OfficeBuddy` or ship as a folder (app + data) to run from anywhere (e.g. USB / Documents). Which matters more: true portability or standard install?
21. ⚪ Code signing / notarization (Apple Developer ID, Windows signing cert) — needed before giving it to non-technical users (otherwise scary warnings).
22. 🟢 Release build: **16 MB app**, ~96 MB RAM at idle (plus the system web view), portable `officebuddy_data/` created next to the `.app`. CI workflow for macOS + Windows added (`.github/workflows/build.yml`) — needs a GitHub remote to run; Windows is otherwise unverified.
