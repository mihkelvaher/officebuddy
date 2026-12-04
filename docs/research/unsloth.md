# Unsloth Studio research for OfficeBuddy

Source: `/Users/mihkel/repos/OfficeBuddy/dev-assets/unsloth/studio` (AGPL-3.0, so copy IDEAS, not code).
All paths below are relative to that `studio/` dir unless absolute. Frontend = React + zustand + Dexie, backend = FastAPI (Python), shell = Tauri.

## 0. Architecture in one paragraph

Studio is a Tauri shell (`src-tauri/`) that on first launch runs `setup.sh` / `setup.ps1` as a subprocess
(`src-tauri/src/install.rs`, parses stdout markers `[TAURI:STEP]`, `[TAURI:ERROR]`, `[TAURI:NEED_SUDO]`),
creates a Python venv, installs a Python FastAPI backend (`backend/`), downloads a prebuilt `llama-server`
(`install_llama_prebuilt.py`), then the webview talks to the local backend over `http://localhost`.
The backend spawns `llama-server` (llama.cpp HTTP server) as a child process per loaded model.
It does NOT use llama-cpp-python. The Studio Python stack is heavy (PyTorch for training); OfficeBuddy only needs the
llama.cpp + HF download + hardware-fit parts, which in a Tauri app can be done in Rust with no Python.

Key lesson: Studio's "chat only" install mode ("Chat only: smaller install, no training") is essentially what OfficeBuddy is.

## 1. First-run / onboarding

### 1.1 Two distinct first-run phases

1. Desktop install phase (Tauri splash, before the web UI), i18n `desktopStartup.*` in `frontend/src/i18n/locales/en.ts:6131`.
   Flow: Checking... -> "To install Unsloth, click Get Started." -> [Get Started] button, with an option
   checkbox "Chat only: smaller install, no training", "Install location: <path> [Change] [Use default]" ->
   progress phases -> app starts. Failure screens: "Not enough disk space", "Setup ran into a problem",
   [Try Again], [Copy Diagnostics] (clipboard of logs for support). Collapsible "Show installation details" (raw log).
2. In-app onboarding dialog (after backend is up): `frontend/src/features/onboarding/`.
   Pages: `ONBOARDING_PAGES = ["welcome", "look", "done"]` (`lib/pages.ts`). Only 3 steps, with "Step {current} of {total}" dots,
   Back/Continue/Skip setup, can be re-opened from Settings ("Welcome guide - Walk through the first-run setup again").

### 1.2 What is asked

- Welcome: "Welcome to Unsloth" / "Run and train open models, right on your computer." One text input "What should we call you?"
  (display name), avatar picker (12 mascot images, upload, or initials).
- Look ("Make it yours" / "Change any of it later in Settings."): theme (light/dark/system), wallpaper, glass on/off.
- Done: "You're all set, {name}" / "Next, pick a model to download and start chatting." + "Show me around" (guided chat tour) + "Start chatting".
- Optional "Bring your own accounts" (ChatGPT / Claude) component exists (`components/connect-accounts.tsx`) - not essential.
- Notably NO model is downloaded inside onboarding. The model pick happens afterwards in the Chat page / Hub.
  Onboarding decision logic (`decideOnboarding` in `lib/pages.ts`): never saved + no chat history -> show all; saved but new pages
  shipped later -> show only unseen pages (nice versioned-onboarding trick); has history but no record -> silently "adopt".
  Also skipped under `navigator.webdriver` (automation).
- Persisted server-side (`backend/utils/onboarding_settings.py`, `frontend/.../onboarding/api.ts`) not just localStorage.

### 1.3 Hardware summary shown to the user

`frontend/src/features/onboarding/use-device-summary.ts` polls the backend every 1.5s (max 60s) until detection settles
("reactive, not a snapshot"), returning:

```ts
{ status:"ready", gpuName, gpuCount, vramGb, unifiedMemory, appleSilicon, ramGb, train, image, video }
```

Rendered by `AcceleratorRow` in `components/onboarding-steps.tsx` as a single plain line with capability chips (Chat / Training / Image gen / Video gen).
Copy (en.ts `onboarding.device`):

- "Looking at this computer…"
- "Couldn't check this computer. You can still start chatting."
- "No GPU found, running on the CPU"
- "Apple Silicon, accelerated with Metal"
- "{size} GB VRAM", "{size} GB unified memory", "{size} GB RAM", "+{count} more"
(Memory line: unified memory -> only unified RAM figure; discrete GPU -> "VRAM · RAM".)

Idea for OfficeBuddy: copy this exactly: one reassuring line + never block on detection failure.

### 1.4 Backend hardware detection (`backend/utils/hardware/`)

Files: `hardware.py` (8.6k lines, DeviceType enum CUDA/XPU/MLX/CPU, `detect_hardware()`), `nvidia.py` (NVML / nvidia-smi),
`amd.py` (ROCm, amd-smi, sysfs), `apple.py` (Apple GPU temp/power via IOKit, no sudo), `mig.py`, `npu.py`, `gpu_query.py`.
Endpoint: `GET /api/system` in `backend/main.py:3184` (memory total/available, GPU info, disk) and `/api/health` (carries `chat_only`,
`chat_only_reason`, `hardware_detecting` provisional flag). Frontend verdict handling: `frontend/src/config/hardware-verdict.ts`.

Techniques worth copying:
- Detection runs in a background thread at startup; health reports `hardware_detecting: true` so the UI shows "checking" rather than a wrong answer.
  UI keeps the previous verdict on provisional replies (`resolveVerdict`).
- Apple Silicon: unified memory. The usable budget is Metal's `recommendedMaxWorkingSetSize`, read from MLX, then torch.mps, then
  `Metal.framework` via ctypes (`hardware.py:2705 _metal_recommended_working_set_bytes`, `_metal_framework_working_set_bytes`).
  In Rust you can get the same number via `objc`/`metal` crate: `MTLDevice.recommendedMaxWorkingSetSize`.
  Rosetta detection: `_running_under_rosetta()` (x86_64 process on arm64 => Metal-less macos-x64 build; tell the user to reinstall native).
  Intel Mac => "chat_only_reason: intel_mac".
- NVIDIA: NVML library probe (`nvidia_probe.py`, top-level) maps driver version -> max CUDA runtime version to choose a CUDA llama.cpp build.
- AMD: ROCm/gfx target detection; Vulkan build fallback when ROCm unsupported (`install_llama_prebuilt.py` `_windows_rocm_vulkan_fallback_allowed`).
- Windows: live adapter names via WMI to avoid stale GPUs (`_windows_live_adapter_names`).
- iGPU carve-out notice (`frontend/src/features/igpu-carveout`) for Windows iGPUs where VRAM is a BIOS carve-out of RAM.
- Disk: `/api/system` also returns free/total GB of the volume the models live on; null (not 0) on read failure.

### 1.5 Hardware-based recommendation of models/quantizations

Studio does NOT auto-pick one model during onboarding. It (a) offers a static curated list and (b) colours every quant by fit.

(a) Curated defaults: `backend/core/inference/defaults.py` `DEFAULT_MODELS_GGUF` (unsloth/gemma-4-E2B-it-GGUF, gemma-4-E4B-it-GGUF,
Qwen3.5-0.8B/4B/9B-MTP-GGUF, Llama-3.2-1B/3B, gemma-3-1b/4b ...). `suggestions_for_host(models, device)` filters by platform.
Gemma 4 E2B/E4B ("edge") are the small ones; there is special chat-template handling for them (section 3.4).

(b) Per-quant fit classifier (single source of truth in `frontend/src/lib/gguf-fit.ts`, mirrors Python `_select_gpus`):

```ts
requiredGgufMemoryGb(sizeBytes, ctxOverheadGb = 1.0) = sizeGb * 1.15 + 1.0   // weights + 15% activations + flat 1 GB KV @ ~4K ctx
type GgufFitClass = "fits" | "marginal" | "partial" | "ram" | "streamed" | "oom"
DEFAULT_VRAM_BUDGET_FRACTION = 0.97   // lib/memory/thresholds.ts; 0.90 was tried and reverted because it pushed 91-94% fits to CPU offload
RAM_OFFLOAD_USABLE_RATIO = 0.5
reserve = max((1-frac)*gpuGb, min(512MiB, 3%))
no GPU:   required <= 0.5*RAM ? "ram" : "oom"
GPU:      required <= budget -> "fits" ; <= raw card -> "marginal" ; <= budget + 0.5*RAM -> "partial" (some layers on CPU) ; else "oom"
```

Memory-bar verdict (`lib/memory/verdict.ts`): `fits | tight (>85%) | exceeds | unknown`; `MEMORY_FIT_TIGHT_RATIO = 0.85`.
Unified memory (Apple) adds `unifiedLoadBudgetGb` -> "fits" downgraded to "marginal" (copy: "Tight fit - May load with a shorter context or run slower on this Mac.").

Variant ordering in the Hub quant list (`frontend/src/features/hub/lib/gguf-variant-sort.ts`): rank fits(0) < marginal(1) < partial/ram/streamed(2) < oom(3);
within fitting, LARGEST first (best quality that fits); within oom, SMALLEST first. Downloaded > partial > not downloaded.

Default quant when user does not choose: `GGUF_QUANT_PREFERENCE` in `backend/hub/utils/gguf.py:37`:
`UD-Q4_K_XL, UD-Q4_K_L, UD-Q5_K_XL, UD-Q3_K_XL, UD-Q6_K_XL ... UD-IQ1_S, Q4_K_M, Q4_K_S, Q5_K_M, Q5_K_S, Q6_K, Q8_0, Q3_K_M ... F16, BF16, F32`.
The takeaway: default to ~4-bit (Unsloth Dynamic "UD-Q4_K_XL", else Q4_K_M). Quant names are parsed from FILENAMES (regex), not GGUF headers.
mmproj / imatrix / drafter ("companion") files are filtered from the variant menu (`is_mmproj_filename`, `is_imatrix_filename`) and fetched automatically.

User-facing toggle (Settings > Chat): "Only show models that fit - Hide models too large for this device's GPU memory and RAM in the model picker and Hub. Downloaded models stay visible."

Memory estimation of KV cache: `GET /kv-cache-estimate?repo_id&quant&n_ctx&cache_type_kv` in `backend/routes/models.py:3341`,
reads GGUF header dims (layers, kv heads, head dim) to price the context; UI bar copy (`modelMemory`):
"Weights {model} + context {context} = {total} of {budget} usable VRAM", "With current settings OOM likely",
"Larger than VRAM, will offload to CPU. A smaller quantization runs faster".

## 2. Model management

### 2.1 Download from Hugging Face

Routes: `backend/hub/routes/inventory.py` (`POST /download` 202, `/download/cancel`, `/download-status`, `/active-downloads`, `/download-progress`,
`/transport-status`, `/gguf-variants`, `/cached-gguf`, `/cached-models`, `/delete-impact`, `DELETE /delete-cached`, `DELETE /local/delete`,
`POST /local/reveal`, `/scan-folders`, `/orphan-companions`).
Worker: `backend/hub/workers/hf_download.py` - the download runs in a SUBPROCESS so it can be SIGKILLed (cancel = kill), uses
`huggingface_hub.snapshot_download`. Docstring: "resume needs single-stream writes per file, enforced by HF_HUB_DISABLE_XET=1,
HF_HUB_ENABLE_HF_TRANSFER=0 (http), one writer per blob, purge of unprovable .incomplete blobs".

- Resumable: YES. HF's `<hash>.incomplete` partial blobs in the HF cache are the resume offset. `hub/utils/resumable_partials.py` pins/restores an
  older huggingface_hub HTTP writer because newer versions (1.18+) stopped leaving readable partials. Settings copy:
  "HTTPS is plain TLS: every network, proxy and VPN allows it, a cancelled or dropped transfer resumes from the bytes already on disk".
  Xet transport (hf_xet) is faster on first download but a cancelled file restarts; "Auto" picks per download
  (`hub/services/download_lifecycle.py resolve_auto_use_xet`: HTTP normally, Xet only for files too large for HTTPS or when probe says healthy).
  Lesson for OfficeBuddy: implement own HTTP Range-resume in Rust (`.part` file + `Range: bytes=N-`), skip Xet.
- Progress: polled, not pushed. Frontend `features/hub/download-manager/` (poll-loop.ts, visibility-poll.ts which slows polling when the tab is hidden,
  progress-reconcile.ts, download-manager-panel.tsx = floating "downloads" panel with queue/pause/resume/cancel/retry). Backend computes progress by
  summing blob sizes on disk vs manifest expected sizes (`hub/services/snapshot_progress.py`); capped at 0.99 until manifest-backed disk check verifies completion.
  A heartbeat file (`hub/utils/download_heartbeat.py`) + `utils/stall_watchdog.py` detect stalled downloads.
- Checksums: the planner (`hub/utils/gguf_plan.py`, `download_manifest.py`) records expected file names, sizes and sha256 from the HF tree API (LFS oid = sha256)
  and uses them to verify completeness ("verify_against_disk"). HF itself verifies via ETag/size. For llama.cpp binaries there is real sha256 pinning (see 3.2).
- Mirrors/endpoints: `HF_ENDPOINT` honored (`utils/hf_endpoint.py`, CSP-safe validation, rejects odd characters); `hub_mirror_probe.py` warns if a custom endpoint
  silently redirects to huggingface.co; ModelScope alternative (`backend/hub/modelscope/`, Settings "Use ModelScope"); download speed limit
  (`utils/download_speed_limit.py`); `native_tls.py` (OS trust store, important behind corporate proxies/TLS interception!);
  `happy_eyeballs.py` (IPv4/IPv6 fallback). The "rate limit" UI: "Hugging Face rate limit reached - Wait a moment, then retry".
- HF token (gated repos): `hub/utils/hf_tokens.py`, UI chip "HF token: Not set - Set a token to access private and gated repositories." Anonymous retry on 401.
- Pre-flight: free disk check before download (`utils/download_capacity.py`, `download_manager` "disk full" flag, `frontend/src/features/settings/low-disk.ts`:
  LOW=20 GB free -> warn, CRITICAL=5 GB -> critical, hysteresis re-arm +5 GB, absolute not percent).
- Deep link `unsloth://` (Tauri deep-link plugin) can ask "Load {model}? A link opened this page and asked to download and load this model."

### 2.2 Storage locations

`backend/utils/paths/storage_roots.py`:
- `studio_root()` = `$UNSLOTH_STUDIO_HOME` | `$STUDIO_HOME` | `$UNSLOTH_HOME/studio` | `~/.unsloth/studio`.
- Portable mode (`UNSLOTH_PORTABLE=1` or `UNSLOTH_HOME` set) = everything in one directory (relevant: OfficeBuddy is "portable").
  llama.cpp, node, whisper.cpp are siblings of `studio/`.
- `cache_root()` = `studio_root()/cache` (models + datasets; HF cache `cache/huggingface/hub`), `llama_cache` slot KV in `cache/llama-slots`,
  `studio_bin_root()` for helper binaries. Legacy: `~/.cache/huggingface/hub` is still scanned so pre-existing downloads are discovered.
- Models are stored in standard HF cache layout (`models--org--repo/snapshots/<commit>/file.gguf`, `blobs/`). The Tauri install dir is user-changeable
  at install time ("Install location: [Change]").
- Chats: `studio.db` SQLite at `studio_db_path()` (`backend/storage/studio_db.py`); legacy IndexedDB (Dexie "unsloth-chat") read-only for one-shot import.

### 2.3 Using a local GGUF from disk

- "On Device" tab in the model picker + Hub lists cached HF models AND "scan folders" (user-added directories): `POST /scan-folders`
  (`routes/models.py:564`, `hub/routes/inventory.py:111`), UI `features/hub/catalog/on-device-folders-dialog.tsx`, `local-on-device-card.tsx`.
- `GET /recommended-folders` offers one-click chips for well-known dirs that actually contain weights: LM Studio (`~/.lmstudio/models`, reads its
  `settings.json` downloadsFolder with utf-8-sig for BOM), `~/.cache/lm-studio/models`, Ollama (`OLLAMA_MODELS`, `~/.ollama/models`, `/usr/share/ollama`).
  Great onboarding idea: "We found models from LM Studio/Ollama - use them?"
- Native file dialogs through Tauri (`src-tauri/src/native_file_dialogs.rs`, `native_path_policy.rs`); `/browse-folders` fallback in web mode.
- GGUF metadata sniffing (`utils/models/gguf_metadata.py`, `utils/gguf_archs.py`): architecture, vision (mmproj) acceptance, embedding detection (`/check-embedding`).
- `POST /local/reveal` (show in Finder/Explorer), `DELETE /local/delete`.

### 2.4 Registry / catalog format

There is no JSON catalog of models in the app. The "catalog" is:
1. Curated id lists in Python (`core/inference/defaults.py`), above.
2. Live Hugging Face search (`frontend/src/features/hub/hooks/use-hub-model-search`, filters in `hub/lib/format-filters.ts`; "Recommended" browse requires a provider logo or >= 30 likes: `recommended-browse.ts`).
3. Per-family parameter defaults JSON, `backend/assets/configs/inference_defaults.json`: `{"families": {"qwen3.5": {temperature:0.7, top_p:0.8, top_k:20, min_p:0, repetition_penalty:1.0, presence_penalty:1.5}, ...}}`
   patterns matched longest-first (`utils/models/model_sampling_defaults.py`). Also YAML per-model defaults `assets/configs/model_defaults/<family>/<org>_<model>.yaml`
   (including `embedding/unsloth_embeddinggemma-300m.yaml`).
4. Per-model remembered run settings stored server-side (`frontend/src/features/model-picker/model-config/remembered-run-settings.ts`, `saved-run-settings.ts`).
   Inventory view-models are in `hub/inventory/types.ts` (`GgufVariantDetail`: filename, quant, size_bytes, download_size_bytes, downloaded, partial, download_remaining_bytes, lookup_table_bytes).
OfficeBuddy suggestion: ship a tiny signed `models.json` with {id, hf_repo, filename, sha256, size_bytes, role: chat|embedding, min_ram_gb, ctx_default, template} for the 2-3 supported models.

### 2.5 Deleting models

- Two-step: `POST /delete-impact` (preview, no mutation: what files, how many bytes freed, which other repos share companions) then `DELETE /delete-cached`
  (`routes/models.py:4829`, `hub/services/deletion`, UI `features/hub/catalog/delete-impact.tsx`, `use-delete-confirm-action.ts`).
- Per-quant delete (`variant`) vs whole repo; deleting the LAST variant also reclaims companion files (mmproj, MTP drafters) since they are invisible in UI
  (`is_reclaimable_drafter_path`). `free-up-space-dialog.tsx` lists "orphan companions" with `only_if_orphan` precondition (409 if now in use).
- Refuses/handles deleting a model that is currently loaded (`_loaded_model_matches_deleted_path`, unload first).
- Disk-low toast: "Disk space is running low - {free} free of {total}. Clearing caches can free space." [Review caches].
- Hidden models list (`/hidden-models`, `utils/hidden_models.py`) lets users hide without deleting.

## 3. Inference

### 3.1 Engine: llama.cpp `llama-server` child process (NOT llama-cpp-python)

`backend/core/inference/llama_cpp.py` (46k lines, class `LlamaCppBackend`). `load_model` spawns:

```
llama-server -m <model.gguf> --port <free port> --parallel N --flash-attn on --no-context-shift
   -c <ctx> [--jinja] [--chat-template-file <tmp.jinja>] [--chat-template-kwargs '{...}']
   [-ngl -1 --fit off | --fit on] --threads T --cache-type-k/-v <q8_0..> [--mmproj <file>] [--alias X] [--embedding]
```
(`llama_cpp.py` ~32087-32800). Talks to it over `http://127.0.0.1:<port>` with OpenAI-compatible `/v1/chat/completions`, `/v1/embeddings`, `/tokenize`, `/props`.
Capabilities of the installed binary are probed from `--help` (`_launch_caps(binary)`) and unsupported flags dropped ("fail open").
Other engines: MLX on Apple (`INFERENCE_ENGINES.md`, optional vLLM/SGLang on NVIDIA Linux) - skip.
Process hygiene to copy: `process_lifetime.py`, `parent_watchdog.py` (kill children when app dies), `gpu_exit_drain.py`, `utils/pid_records.py`, mid-session OOM respawn with larger `--fit-target`,
KV "slot save/restore" across idle unload (`llama_keepwarm.py`, `llama-slots` cache), `--no-context-shift` so overflow errors instead of silently dropping text.

### 3.2 How binaries are fetched per platform/backend

`install_llama_prebuilt.py` (11.8k lines, plus `prebuilt_core.py`, `backend/utils/prebuilt/llama_backend.py`):
- Downloads release archives from `ggml-org/llama.cpp` upstream and from fork `unslothai/llama.cpp` (CUDA/ROCm bundles), with a published
  `llama-prebuilt-sha256.json` checksum manifest (`DEFAULT_PUBLISHED_SHA256_ASSET`) - every archive is sha256-verified (`download_file_verified`, `expected_sha256`).
  Falls back to GitHub web scraping when API rate-limited, retries, memoizes metadata, validates the extracted binary functionally (`prebuilt_needs_functional_validation`: runs a tiny test model), then atomic swap; source build is last resort.
- Install kinds (the vocabulary, `llama_backend.py`):
  `macos-arm64` (Metal, only mac build, asset `llama-<tag>-bin-macos-arm64.tar.gz`), `macos-x64`, `windows-cuda`, `windows-arm64-cuda`, `windows-hip`/`windows-rocm`,
  `windows-vulkan`, `windows-cpu`, `windows-arm64`, `linux-cuda`, `linux-arm64-cuda`, `linux-rocm`, `linux-sycl`, `linux-vulkan`, `linux-cpu`, `linux-arm64`.
  User-requestable backends: `auto, cpu, cuda, rocm, vulkan` (Metal is not selectable; "UNSLOTH_LLAMA_CPP_BACKEND=cpu has no effect on macOS ... use -ngl 0").
- Selection logic = host probe (OS, arch, NVIDIA driver -> CUDA version via NVML, AMD gfx, Vulkan probe `core/inference/_vulkan_probe.py`) -> choose asset -> else CPU.
  Linux CUDA picks the build matching driver's max CUDA (e.g. cuda12 vs cuda13) and checks SM (compute capability) coverage.
- Resolution at runtime `_find_llama_server_binary` (`llama_cpp.py:11229`): `LLAMA_SERVER_PATH` env -> `UNSLOTH_LLAMA_CPP_PATH` -> Settings folder -> `~/.unsloth/llama.cpp` -> legacy -> PATH.
  Prefers a GPU-capable sibling over a CPU-only one. In-app "llama.cpp update available" flow (`utils/llama_cpp_freshness.py`, `llama_cpp_update.py`, `frontend ... llama-update-*`).
- Same installers exist for whisper.cpp, audio.cpp, sd.cpp, node (`install_*_prebuilt.py`, `*_pins.json` pin files).
OfficeBuddy suggestion: ship `llama-server` as a Tauri sidecar per target triple (macOS arm64 Metal build; Windows x64 CPU + Vulkan; optional CUDA download), pin sha256 in
a manifest, and only download the CUDA/Vulkan build on demand when hardware detection says so.

### 3.3 Context size choices

Constants in `llama_cpp.py` ~4375: `_FIT_MIN_CTX = 8192` ("llama.cpp 4096 is too short for chat"), `_LLAMA_FIT_MIN_CTX = 4096`, `_AUTO_OFFLOAD_CTX = 8192`,
`_APPLE_AUTO_CTX = 65536` (unified memory auto), `_VRAM_FLOOR_RESERVE_MIB = 512`, `_LLAMA_FIT_TARGET_DEFAULT_MIB = 1024`; dataclass default `n_ctx: int = 4096`.
Behaviour: "Auto" context = omit `-c` and let `--fit on` shrink ctx to fit memory (never below 8192 for chat); `-c 0` pins native context and disables fit;
user can override ("Context Length" setting). Optional KV cache quantization (`--cache-type-k/v q8_0` etc., validated against `_VALID_CACHE_TYPES`).
Rolling context in `core/inference/context_window.py`: trims BELOW the budget with 25% headroom (`ROLLING_COMPACTION_HEADROOM_RATIO`) so the prefix cache isn't invalidated every turn;
UI `context-usage-bar.tsx`, `live-context-usage-bar.tsx`; auto-compaction ("cloud_compaction", "compaction_transcript"). Embeddings: `-ub 512` fixed, `--fit off`, `--pooling` read from GGUF.

### 3.4 Chat template handling

- Default: `--jinja` (llama.cpp applies the GGUF-embedded Jinja chat template) unless the user's extra args set `--no-jinja`.
- Override files: `backend/assets/chat_templates/gemma-4.jinja` and `gemma-4-edge.jinja`, selected by regex on repo id (`core/inference/chat_templates.py`:
  `^unsloth/gemma-4-.+-gguf$`, edge = `^unsloth/gemma-4-e[24]b-it(-qat(-mobile)?)?-gguf$`) because Gemma 4's `preserve_thinking` is OFF by default and E2B/E4B must
  omit the empty thought block when thinking is off. Written to a temp `.jinja` and passed via `--chat-template-file`. DIRECTLY RELEVANT to the "tiny Gemma 4 chat model".
- Template flags detected from template text (`flags["supports_tools"]`, reasoning_always_on, `reasoning_effort_levels`, `supports_preserve_thinking`),
  reasoning toggled via `--chat-template-kwargs` (e.g. `{"enable_thinking": false}`); `chat_eos.py`, `cut_thought.py` strip thinking tokens.
- User-editable: `features/model-picker/components/chat-template-editor-dialog.tsx` + `model-picker/api/templates.ts` (size-limited, tested in `tests/chat-template-size-limit.test.ts`). Advanced - hide for office users.

### 3.5 Tool calling

- Native llama.cpp tool calling through `--jinja` + OpenAI `tools` param; Studio runs its OWN tool loop server-side (`core/inference/studio_tool_loop.py`, `tool_loop_controller.py`,
  `tool_call_parser.py` for models that emit tool calls as text, `tool_healing.py` to repair malformed JSON args, `llama_tool_schema.py` rewrites JSON schemas because llama.cpp's
  grammar only accepts optional keys in declared order, `tool_budget.py`, `native_tool_tokens.py`).
- Built-in tools (`core/inference/tools.py`): `web_search`, `python`, `terminal`, `edit_file`, `render_html`, `search_knowledge_base` (RAG), `search_conversation`, `read_skill`, `create_skill`, `deep_research`.
- Safety UX: permission modes (`features/chat/permission-mode-select.tsx`, `tool-approval.ts`; "Asks before every tool call ..."), OS sandboxes (`os_sandbox.py`, `sandbox_macos.py`, `sandbox_landlock.py`, `sandbox_windows_mxc.py`, `sandbox_egress.py`) for python/terminal, tool result size limit setting, MCP client support (`MCP.md`).
  Office users: copy the approval-card idea, not the sandbox complexity.

### 3.6 Embeddings (RAG) - directly matches OfficeBuddy

- `backend/core/rag/embed_llama_server.py`: a separate `llama-server --embedding --pooling <from GGUF> --fit off -ub 512 -ngl -1|0` subprocess, on `/v1/embeddings` and `/tokenize`;
  auto falls back GPU -> CPU; respawns on transport errors (httpx ConnectError/ReadError...); token-count cache; L2-normalizes in Python (not `--embd-normalize`, missing in some builds);
  env `LLAMA_SET_ROWS=1`.
- Default RAG model `unsloth/bge-small-en-v1.5` (GGUF repo `-GGUF`, F16 chosen over Q8_0: "faster and exact for ~30MB more"). EmbeddingGemma is supported:
  `unsloth/embeddinggemma-300m` and `unsloth/embeddinggemma-2` (multimodal; `core/rag/media.py` copy: "Images and videos need a multimodal embedding model. Pick EmbeddingGemma 2 ...").
  `core/rag/embeddings.py:95` note: EmbeddingGemma overflows float16 to NaN -> use float32/bfloat16 (relevant if converting; GGUF F16 via llama.cpp was fine in their default path but keep Q8_0/F32 fallback).
- Vector identity includes model + GGUF repo + backend (`EMBEDDING_IDENTITY_TAGS`, `embedding_identity_matches`): changing the embedding model invalidates stored vectors; UI warns that documents must be re-uploaded. COPY THIS: store `embedding_model_id+quant+dim` with every index.
- Settings keys: `rag_embedding_model`, `rag_embedding_gguf_repo`, `rag_embedding_backend` (`utils/embedding_model_settings.py`).

## 4. Chat UI features worth copying

(`frontend/src/features/chat/`, built on assistant-ui)
- Thread sidebar (`thread-sidebar.tsx`, `hooks/use-chat-sidebar-items.ts`): recents list, pinned chats (synced server-side), custom sections/folders with drag and drop
  (`use-sidebar-drag.ts`, `sidebar-organization-*`), projects (workspace folder with files + RAG, `projects-page.tsx`, `project-files-panel.tsx`), search dialog (`chat-search-dialog.tsx`, index of titles+content), rename (IME-safe), bulk select/delete/export ("Manage chats"), archive.
- Temporary chat ("This chat won't appear in your history and isn't saved. It disappears when you leave.") with "save temporary chat".
- Per-chat/run settings sheet (`chat-settings-sheet.tsx`): system prompt (editor dialog), temperature, top-p, top-k, min-p, repetition/presence penalty, max tokens, seed, reasoning toggle,
  context length, presets (`generation-presets`, `presets/preset-load-config.ts`), "Default" preset reset. Settings are remembered per model (`remembered-run-settings.ts`) and global defaults via family JSON.
  Settings panel is resizable/collapsible with drag handle.
- Model picker in composer (`features/model-picker/components/model-selector/`): tabs On Device / Hugging Face, memory-fit chips, loaded-model pill, "Show full model list" toggle; model load status component (`model-load-status.tsx`) with progress and "download" label if cache miss.
- Context usage bar (live tokens used / ctx), generation stats footer (tokens/s: `generationStats`, `sampling-footer.tsx`, `use-transfer-stats.ts`).
- Prompt queue while generating (queue / steer / reorder / edit queued prompts) - nice for slow CPU models.
- Branching/rewind (`rewind-dialog`, `fork-boundary-store`), edit-and-resubmit, regenerate, bookmarked turns.
- Attachments: PDF/DOCX/text/image (`docx-reader.ts`, `chat_pdf.py`, `PDF_OCR.md`), "Open document" side viewer; export chat (HTML, markdown, JSON: `chat-export-api.ts`).
- Generation survives navigation/reconnect (`chat_generation_runs.py`, `chat-generation-reconnect`), background-tab running.
- Window sizing: Tauri main window is 760x560 non-resizable only for the installer splash; app resizes later.
- i18n: 20+ locales in `frontend/src/i18n/locales/*.ts` with parity checker (`i18n/check-parity.ts`); typed keys `t("onboarding.device.vram", {size})`. Worth copying for Estonian etc.
- Keyboard shortcuts tab, appearance (theme, font, zoom, wallpaper), guided tour (`features/tour`).
- Persistence: chats in SQLite `studio.db` (server) with legacy IndexedDB (Dexie) import; zustand `persist` for UI prefs.

## 5. UX copy aimed at non-technical users (verbatim from `frontend/src/i18n/locales/en.ts`)

Good (plain language):
- "Looking at this computer…" / "Couldn't check this computer. You can still start chatting."
- "Apple Silicon, accelerated with Metal" / "No GPU found, running on the CPU"
- "Next, pick a model to download and start chatting."
- "Preparing your workspace... Checking what this computer needs." / "Downloading required components... Creating your local environment." /
  "Installing Unsloth... Setting up local AI tools..." / "Finishing setup... Getting everything ready."
- "Setup will continue automatically." / "This can take a few minutes." / "Some components take longer to configure."
- "Not enough disk space" / "Setup ran into a problem" [Try Again] [Copy Diagnostics]
- "Disk space is running low. {free} free of {total}. Clearing caches can free space."
- "Tight fit - May load with a shorter context or run slower on this Mac."
- "You're offline - Switch to Device to use cached or local models."
- Update flow: "Updating backend... This may take a few minutes. Do not close the app." / "The app will restart shortly." / [Later] [Remind me later]
- Delete: "This permanently deletes {count} chats and their messages. This cannot be undone."
- Greeting variety by time of day ("Good morning, {name}", "Night owl mode?", "What's on your mind today?").
Too technical for office users (avoid or hide behind Advanced): "usable VRAM", "KV reserved ~/token", "OOM likely", "Xet vs HTTPS transport", "GGUF", "quantization", "MTP draft", "tensor parallel", "--fit-target", "Inference engine".
Suggested translation for OfficeBuddy: replace quant names with "Faster / Balanced / Best quality"; map fit classes: fits -> "Runs well on this computer", marginal -> "May be slow",
partial/ram -> "Will run slowly", oom -> "Too large for this computer"; show "Download size 2.3 GB, needs about 4 GB of free memory".

## 6. Concrete take-aways for OfficeBuddy (Tauri + llama.cpp, no Python)

1. Keep onboarding to <= 3 screens: Welcome(+name) -> "Checking this computer" (one hardware line) -> model download with progress -> Start chatting. Never block on detection failure. Re-openable from Settings.
2. Hardware probe in Rust: `sysinfo` for RAM/disk; Metal working-set via `objc2-metal` (`recommendedMaxWorkingSetSize`) on macOS; NVML (`nvml-wrapper`) for NVIDIA VRAM+driver; Vulkan/DXGI for others; detect Rosetta (`sysctl.proc_translated`).
3. Port the fit formula (`size*1.15 + 1 GB ctx` vs `0.97*VRAM`, `0.5*RAM` for CPU) and the "largest quant that fits, default Q4_K_M/UD-Q4_K_XL" rule; for a fixed small catalog, precompute a recommendation per RAM tier instead of showing a quant list.
4. Download manager: HTTP Range resume with `.part` files, sha256 from HF tree API (`lfs.oid`) verified after download, single writer per file, free-disk check before start (warn at 20 GB free, block at 5 GB), cancel = kill task, progress via events (push) rather than Studio's polling. Honour `HF_ENDPOINT` and the OS trust store (corporate proxies!). Optional mirror setting.
5. Storage: one portable root dir (`<app data>/models/<role>/<file>.gguf` + `models.json` manifest); also offer "Use a model file from disk" via native file dialog plus auto-discovery of LM Studio/Ollama folders (Studio's recommended-folders).
6. Delete: preview impact ("frees 2.3 GB") -> confirm -> unload if loaded -> delete; remove orphaned companion files.
7. Inference: two `llama-server` sidecars (chat `--jinja --flash-attn on --no-context-shift -c 8192+ -ngl -1 --fit on`; embeddings `--embedding --pooling <gguf> -ub 512 --fit off`), random free port bound to 127.0.0.1, `--api-key`-less but loopback only, kill on parent exit, respawn on connection error, GPU->CPU fallback. Probe `--help` for flag support.
8. Gemma 4 small models: ship their template override (`assets/chat_templates/gemma-4-edge.jinja` idea) so thinking-off works; set sampling defaults by family from a JSON.
9. Store embedding model identity with every vector index and require re-index on change.
10. Copy chat features in priority: conversation list + search + pin/rename/delete, per-chat system prompt + temperature, context usage meter, tokens/s, temporary chat, export, prompt queue. Skip: training, MCP, sandboxes, multi-GPU, vLLM, image/video gen.
11. License: Studio is AGPL-3.0 (`LICENSE.AGPL-3.0`); the `unsloth` core is Apache-2.0 but `studio/` is AGPL. Re-implement ideas; do not copy source (copy of formulas/constants is low-risk but avoid verbatim code and the mascot assets).

## 7. File index (most useful starting points)

- Onboarding: `frontend/src/features/onboarding/{store.ts,use-device-summary.ts,lib/pages.ts,components/onboarding-dialog.tsx,components/onboarding-steps.tsx}`
- Desktop installer: `src-tauri/src/install.rs`, `setup.sh`, `setup.ps1`, `install_llama_prebuilt.py`, `prebuilt_core.py`, `backend/utils/prebuilt/llama_backend.py`
- Hardware: `backend/utils/hardware/{hardware.py,nvidia.py,amd.py,apple.py}`, `nvidia_probe.py`, `backend/main.py:3184 (/api/system)`
- Fit: `frontend/src/lib/gguf-fit.ts`, `frontend/src/lib/memory/{thresholds,verdict}.ts`, `frontend/src/features/model-picker/model-config/memory-fit.ts`, `backend/routes/models.py:3341`
- Downloads: `backend/hub/routes/inventory.py`, `backend/hub/workers/hf_download.py`, `backend/hub/services/{download_lifecycle,snapshot_progress}.py`, `backend/hub/utils/{gguf.py,gguf_plan.py,resumable_partials.py}`, `frontend/src/features/hub/download-manager/`
- Storage: `backend/utils/paths/storage_roots.py`
- Inference: `backend/core/inference/{llama_cpp.py,chat_templates.py,context_window.py,tools.py,studio_tool_loop.py,llama_tool_schema.py}`, `backend/assets/chat_templates/`, `backend/assets/configs/inference_defaults.json`
- Embeddings/RAG: `backend/core/rag/{config.py,embed_llama_server.py,embeddings.py}`, `backend/utils/embedding_model_settings.py`
- Chat UI: `frontend/src/features/chat/` (thread-sidebar.tsx, chat-settings-sheet.tsx, components/), `frontend/src/features/model-picker/`
- Copy: `frontend/src/i18n/locales/en.ts` (sections `onboarding` L6036, `desktopStartup` L6131, `picker` L930, `modelMemory` L4984, `welcome` L910)

## 8. GPU autodetect (how Studio picks a llama.cpp prebuilt)

Sources: `install_llama_prebuilt.py` (`detect_host` ~L2901, `resolve_upstream_asset_choice` ~L3882,
`pick_windows_cuda_runtime` ~L3263, `windows_cuda_upstream_asset_names` ~L751,
`windows_*_gpu_in_registry` ~L2805), `prebuilt_core.py` (`driver_below_cuda_prebuilt_floor`),
`setup.ps1` (`Invoke-BoundedVideoControllerScan` ~L2491, `Get-NvidiaSmiCandidatePaths` ~L3690),
`nvidia_probe.py`, `backend/core/rag/embed_llama_server.py` (`_spawn`, `_build_env`: runtime GPU→CPU fallback).

### 8.1 Detection (`detect_host`)

- NVIDIA: `nvidia-smi -L` must list a `GPU n:` row (a driverless nvidia-smi still prints the banner and exits 0).
  CUDA version the driver supports comes from the plain `nvidia-smi` banner, regex
  `CUDA(?: UMD)? Version:\s*(\d+)\.(\d+)` (new drivers print "CUDA UMD Version"). Compute capability via
  `--query-gpu=index,uuid,compute_cap --format=csv,noheader`. Every call has a 20 s timeout. setup.ps1 also searches
  System32 / SysNative / DriverStore for `nvidia-smi.exe`, because PATH can be missing it or point to a stale copy.
  Fallbacks when nvidia-smi is absent or wedged: NVML/driver library probe (`nvidia_probe.py`), and on Linux
  `/proc/driver/nvidia/gpus` + `/proc/driver/nvidia/version`.
- AMD ROCm: `rocminfo` / `amd-smi list` (Linux), `hipinfo` (Windows). Never `amd-smi` on Windows (it elevates and
  pops UAC).
- Intel / AMD without ROCm (only probed when there is no usable NVIDIA): Linux reads
  `/sys/class/drm/card*/device/vendor` (0x8086 Intel, 0x1002 AMD). Windows reads the display-adapter class key
  `HKLM\SYSTEM\CurrentControlSet\Control\Class\{4d36e968-e325-11ce-bfc1-08002be10318}\NNNN` (`MatchingDeviceId`
  `ven_8086`/`ven_1002`, or `DriverDesc` containing intel/amd/radeon) first, because a cold PowerShell +
  `Get-CimInstance Win32_VideoController` "routinely exceeds the 15 s budget" on machines with slow AV or a broken WMI
  repository (their issue #4452: an Arc A770 ended on the CPU build). CIM is only the fallback, run out of process
  with a wall-clock kill (`-OperationTimeoutSec` is not enforced locally). Caveat they note: registry keys can outlive
  removed hardware; harmless because a Vulkan build runs on the CPU when no Vulkan device exists.

### 8.2 Choice (upstream ggml-org assets)

| Host | Rule | Asset |
|---|---|---|
| Windows x64, usable NVIDIA | driver CUDA ≥ 13 → 13.x build, ≥ 12.4 → 12.4 build; highest build ≤ driver version (no minor-version guarantee assumed); Blackwell (sm_120) is dropped from cuda-12.4 | `llama-<tag>-bin-win-cuda-<rt>-x64.zip` **plus** `cudart-llama-bin-win-cuda-<rt>-x64.zip` (cudart/cuBLAS DLLs, unpacked into the same folder) |
| any, driver CUDA < 12.4 | "kernels fail with *device kernel image is invalid*; update to R550+" → no CUDA prebuilt | — |
| Windows x64, AMD with ROCm | `win-hip` / `win-rocm` build if the gfx target is in their allowlist, else Vulkan | `llama-<tag>-bin-win-hip-*.zip` |
| Windows x64, Intel or AMD w/o ROCm, no physical NVIDIA | Vulkan (any Intel adapter, incl. iGPU) | `llama-<tag>-bin-win-vulkan-x64.zip` |
| Linux x64 | ROCm tarball ≤ host ROCm, else Vulkan for Intel/AMD, else CPU; NVIDIA uses their own published CUDA bundles | `llama-<tag>-bin-ubuntu-{rocm-*,vulkan-x64,x64}.tar.gz` |
| macOS | arm64 / x64 build | `llama-<tag>-bin-macos-{arm64,x64}.tar.gz` |
| else | CPU | `llama-<tag>-bin-win-cpu-x64.zip` |

User override: `UNSLOTH_LLAMA_CPP_BACKEND=auto|cpu|cuda|vulkan|hip|rocm`; a concrete value is persisted across updates.
Integrity: they read the GitHub release asset `digest` (`sha256:…`, `github_release_asset_digests`) and verify downloads;
an optional llama-server smoke test (`validate_server`) is off by default (Blackwell CUDA JIT stalls installs).

### 8.3 Runtime fallback

`embed_llama_server._spawn`: if the GPU start raises, log "GPU start failed; falling back to CPU", set a sticky
`_force_cpu` and start again with `-ngl 0` and the devices hidden (`CUDA_VISIBLE_DEVICES=""`, `HIP_VISIBLE_DEVICES=-1`,
clear `LLAMA_ARG_DEVICE`) — same binary, no second download. "A sticky CPU fallback overrides auto, so a restart
does not pay the GPU startup timeout again." Auto also stays on CPU when free VRAM < 1 GiB.

### 8.4 What OfficeBuddy took (b11461, `src-tauri/src/llm/{hardware,runtime}.rs`)

- Detection without extra crates: `nvidia-smi` (banner → CUDA version; `--query-gpu=name,memory.total,driver_version,compute_cap`,
  retried without `compute_cap` for old drivers), 10 s timeout each. Windows: ONE hidden PowerShell call (15 s wall-clock
  kill) that returns `Win32_VideoController` (name, AdapterRAM, driver, PNPDeviceID) and the class-key
  `HardwareInformation.qwMemorySize` (64-bit VRAM; AdapterRAM caps at 4 GB) as JSON. Linux: sysfs vendor ids +
  `mem_info_vram_total`, Vulkan only if `libvulkan.so.1` exists. Basic/remote/virtual adapters ignored. Cached for the
  process; started in the background at app start so status calls never block.
- `choose_variant(os, adapters, preference, vulkan_ok)` (pure, unit-tested):
  Windows Auto: NVIDIA with ≥ 3.5 GB → `win-x64-cuda-13.4` if driver CUDA ≥ 13.4 and compute cap ≥ 7.5, else
  `win-x64-cuda-12.4` if driver ≥ 12.4 and not Blackwell, else Vulkan. AMD/Intel with ≥ 3.5 GB VRAM, Intel Arc, or
  RDNA2+ APUs (680M/780M/880M/890M/8060S) → `win-x64-vulkan`. Everything else (UHD, Iris Xe, Vega iGPU, MX 2 GB) → CPU.
  Linux: any capable GPU (incl. NVIDIA) → `linux-x64-vulkan`, else CPU (no Linux CUDA build: cudart is ~600 MB).
  User override in Settings → Models → AI engine: Automatic / Processor only / Graphics card (Vulkan) / NVIDIA (CUDA),
  stored in `runtime/runtime.json` (`backend`).
- CUDA download sizes (b11461): 12.4 = 265 MB + 391 MB cudart; 13.4 = 153 MB + 424 MB cudart. Vulkan 33 MB, CPU 19 MB.
- Fallback like Studio's: a Vulkan/CUDA server that fails to start (after the existing one retry) is started again with
  `-ngl 0 --device none` and `CUDA_VISIBLE_DEVICES=""`, `GGML_VK_VISIBLE_DEVICES=""`. Only if that works, the fallback is
  recorded (`runtime.json` `cpuFallback {variant, reason, at}`, log warning) and shown in the UI with a
  "Try the graphics card again" button (re-saving the preference clears it; a new install clears it too).
- All pinned assets now carry the release `digest` SHA-256 and size; macOS/Linux assets are `.tar.gz` in b11461
  (there is no `.zip` for them), so the asset table has an `ext` per variant.
