// OfficeBuddy frontend ⇄ backend CONTRACT.
// Every Tauri command and event the UI uses is declared here. Rust command names are the
// snake_case function names; argument keys are camelCase (Tauri converts). All Rust structs
// serialize with #[serde(rename_all = "camelCase")]. Rust owners: see docs/CONTRACT.md.

import { invoke, Channel } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

// ───────────────────────────── settings (lib.rs) ─────────────────────────────
export interface Settings {
  onboarded: boolean;
  uiLanguage: string;
  languages: string[];
  embedModel: string | null;
  /** image projector file for the embedding model (data-folder-relative or absolute); null = none */
  embedMmproj: string | null;
  /** search pictures by meaning too; null = automatic (on when the computer has 12 GB memory or more) */
  imageSearch: boolean | null;
  chatModel: string | null;
  chatContext: number;
  chatTemperature: number;
  modelIdleUnloadSecs: number;
  maxThreads: number;
  pauseOnBattery: boolean;
  versioning: boolean;
  maxVersionsPerFile: number;
  workspaceFolders: string[];
  treeSort: "default" | "type" | "modified";
  showHidden: boolean;
  theme: "system" | "light" | "dark";
  /** underline misspelled Estonian words in the editors (needs the Estonian language module) */
  spellCheck: boolean;
}
export const getSettings = () => invoke<Settings>("get_settings");
export const saveSettings = (settings: Settings) => invoke<void>("save_settings", { settings });
export const dataDir = () => invoke<string>("data_dir");
/** Tell backend which files are open in editor tabs (assistant may only edit these). */
export const setOpenFiles = (paths: string[]) => invoke<void>("set_open_files", { paths });

// ───────────────────────────── fs_ops.rs ─────────────────────────────
export interface DirEntry {
  name: string;
  path: string; // absolute
  isDir: boolean;
  size: number;
  mtime: number; // unix ms
  ext: string; // lowercase, no dot, "" for none/dirs
  hidden: boolean;
  /** this folder is an indexed root */
  indexedRoot: boolean;
  /** this entry lives under an indexed root (and is a supported type, for files) */
  indexed: boolean;
}
export const listDir = (path: string, showHidden = false) =>
  invoke<DirEntry[]>("list_dir", { path, showHidden });
export const createFile = (path: string) => invoke<string>("create_file", { path }); // returns final path
export const createDir = (path: string) => invoke<string>("create_dir", { path });
export const renamePath = (from: string, newName: string) => invoke<string>("rename_path", { from, newName });
/** Move or copy into destDir; name collisions get "name copy.ext", "name copy 2.ext". Returns new paths. */
export const movePaths = (sources: string[], destDir: string, copy: boolean) =>
  invoke<string[]>("move_paths", { sources, destDir, copy });
export const duplicatePath = (path: string) => invoke<string>("duplicate_path", { path });
export const trashPaths = (paths: string[]) => invoke<void>("trash_paths", { paths });
export const revealInOs = (path: string) => invoke<void>("reveal_in_os", { path });
export const openWithOs = (path: string) => invoke<void>("open_with_os", { path });
export interface TextFile { text: string; encoding: string; mtime: number }
export const readTextFile = (path: string) => invoke<TextFile>("read_text_file", { path });
/** Writes atomically; takes a version snapshot first if versioning is on. Returns new mtime. */
export const writeTextFile = (path: string, text: string, expectedMtime?: number | null) =>
  invoke<number>("write_text_file", { path, text, expectedMtime: expectedMtime ?? null });
/** Raw bytes (for docx/pdf/images). */
export const readBinaryFile = (path: string) =>
  invoke<ArrayBuffer>("read_binary_file", { path }).then((b) => new Uint8Array(b));
/** Write bytes (docx export). Takes version snapshot first. Returns new mtime. */
export const writeBinaryFile = (path: string, data: Uint8Array, expectedMtime?: number | null) =>
  invoke<number>("write_binary_file", data, {
    headers: expectedMtime != null
      ? { path: encodeURIComponent(path), "expected-mtime": String(expectedMtime) }
      : { path: encodeURIComponent(path) },
  });
/** Start watching folders shown in the tree; backend emits "fs-changed". Replaces previous watch set. */
export const watchPaths = (paths: string[]) => invoke<void>("watch_paths", { paths });
export interface FsChanged { paths: string[] } // parent dirs whose listing changed
export const onFsChanged = (cb: (e: FsChanged) => void) => listen<FsChanged>("fs-changed", (e) => cb(e.payload));

// Spreadsheets (formatting-preserving, via umya-spreadsheet / calamine)
export type CellValue = string | number | boolean | null;
export interface Sheet { name: string; rows: CellValue[][]; /** formulas by "A1" ref */ formulas: Record<string, string> }
export interface Workbook { sheets: Sheet[] }
export const readWorkbook = (path: string) => invoke<Workbook>("read_workbook", { path });
export interface CellChange { sheet: string; cell: string /* "B3" */; value: CellValue; formula?: string | null }
export const writeCells = (path: string, changes: CellChange[], expectedMtime?: number | null) =>
  invoke<number>("write_cells", { path, changes, expectedMtime: expectedMtime ?? null });
// Presentations (read-only text v1)
export interface Slide { index: number; title: string; text: string; notes: string }
export const readSlides = (path: string) => invoke<Slide[]>("read_slides", { path });
export const writeSlideText = (
  path: string, edits: { slide: number; oldText: string; newText: string }[], expectedMtime?: number | null,
) => invoke<number>("write_slide_text", { path, edits, expectedMtime: expectedMtime ?? null });

// ───────────────────────────── versions.rs ─────────────────────────────
export interface Version { id: number; path: string; size: number; createdAt: string; reason: "save" | "ai-edit" | "manual" | "restore"; label: string | null }
export const listVersions = (path: string) => invoke<Version[]>("list_versions", { path });
export const snapshotVersion = (path: string, reason: Version["reason"], label?: string) =>
  invoke<Version>("snapshot_version", { path, reason, label: label ?? null });
/** Restores the snapshot over the file (snapshots current content first with reason "restore"). */
export const restoreVersion = (id: number) => invoke<void>("restore_version", { id });
export const readVersionText = (id: number) => invoke<string>("read_version_text", { id });
export const deleteVersion = (id: number) => invoke<void>("delete_version", { id });

// ───────────────────────────── indexer.rs ─────────────────────────────
export interface IndexRoot {
  id: number;
  path: string;
  enabled: boolean;
  files: number;
  done: number;
  errors: number;
  /** folder not reachable right now (drive unplugged, VPN off, moved); its index is kept */
  offline: boolean;
  /** files whose content is only in the cloud (OneDrive/iCloud): found by name only */
  cloudOnly: number;
  /** ISO time of the last complete check of the folder */
  lastSynced: string | null;
}
export const listIndexRoots = () => invoke<IndexRoot[]>("list_index_roots");
export const addIndexRoot = (path: string) => invoke<IndexRoot>("add_index_root", { path });
export const removeIndexRoot = (id: number) => invoke<void>("remove_index_root", { id });
export interface IndexStatus {
  state: "idle" | "scanning" | "indexing" | "paused" | "waiting-model";
  queued: number;
  done: number;
  total: number;
  current: string | null;
  /** keyword search works without the embedding model; meaning search needs it */
  semanticReady: boolean;
  message: string | null;
  /** indexed folders that can't be reached right now */
  offlineRoots: number;
  /** files found by name only because their content is only in the cloud */
  cloudOnly: number;
  /** ISO time: the least recently checked reachable folder */
  lastSynced: string | null;
  /** pictures waiting to be read for image search (0 when image search is off or not ready) */
  imagesQueued: number;
}
export const indexStatus = () => invoke<IndexStatus>("index_status");
export const setIndexPaused = (paused: boolean) => invoke<void>("set_index_paused", { paused });
export const reindexAll = () => invoke<void>("reindex_all");
export const onIndexStatus = (cb: (s: IndexStatus) => void) => listen<IndexStatus>("index-status", (e) => cb(e.payload));
/** Estimate before adding a folder: number of supported files and bytes. */
export const estimateFolder = (path: string) => invoke<{ files: number; bytes: number; seconds: number }>("estimate_folder", { path });

// ───────────────────────────── search.rs ─────────────────────────────
export interface SearchQuery { text: string; limit?: number; folder?: string | null; meaning?: boolean; exts?: string[] | null }
export interface SearchHit {
  path: string;
  name: string;
  ext: string;
  score: number;
  /** text with matches wrapped in «» */
  snippet: string;
  /** e.g. {"page":3} | {"sheet":"Q1"} | {"slide":2} | {"chunk":4};
   *  image hits: {"image":true} for an image file, {"image":"word/media/image1.png"} for a picture inside a docx/pptx */
  locator: Record<string, unknown> | null;
  matchKind: "meaning" | "words" | "both" | "name";
  strong: boolean;
  /** "image": found by what a picture shows (an image file, or a picture inside the document at `path`) */
  modality: "text" | "image";
}
export const searchFiles = (query: SearchQuery) => invoke<SearchHit[]>("search_files", { query });

// ───────────────────────────── llm/ ─────────────────────────────
export interface Hardware {
  os: "macos" | "windows" | "linux";
  arch: string;
  cpuName: string;
  cores: number;
  ramGb: number;
  freeRamGb: number;
  gpu: string | null; // "Apple M2 (Metal)", "NVIDIA GeForce RTX 3060 (12 GB)" ... (the card the engine uses / would use)
  gpus: GpuAdapter[]; // all graphics adapters found (virtual / basic display adapters left out)
  acceleration: Acceleration; // of the installed engine, or of the one that would be installed
  freeDiskGb: number; // on the drive holding officebuddy_data
  summary: string; // plain language: "Apple Silicon, accelerated with Metal · 16 GB memory"
}
export const hardwareInfo = () => invoke<Hardware>("hardware_info");
export type Acceleration = "metal" | "vulkan" | "cuda" | "cpu";
export interface GpuAdapter {
  name: string;
  vendor: "nvidia" | "amd" | "intel" | "apple" | "other";
  vramMb: number | null;
  driverVersion: string | null;
  cudaVersion: [number, number] | null; // NVIDIA: highest CUDA version the driver supports
  computeCap: [number, number] | null; // NVIDIA compute capability
}

export type ModelRole = "chat" | "embed";
export type Fit = "great" | "ok" | "slow" | "too-big";
export interface CatalogModel {
  id: string; // stable id e.g. "gemma-4-e2b-q4"
  role: ModelRole;
  name: string; // "Gemma 4 E2B (small, fast)"
  nameEt?: string;
  description: string; // plain language
  descriptionEt?: string;
  repo: string; // HF repo
  file: string; // GGUF filename
  sizeBytes: number;
  sha256: string | null;
  fit: Fit;
  fitLabel: string; // "Runs well on this computer"
  recommended: boolean;
  installed: boolean;
  /** optional image projector that lets this (embedding) model search pictures */
  mmproj: CatalogCompanion | null;
}
/** A companion file downloaded next to a catalog model (e.g. the image projector, mmproj-*.gguf). */
export interface CatalogCompanion { file: string; sizeBytes: number; sha256: string | null; installed: boolean }
export const modelCatalog = () => invoke<CatalogModel[]>("model_catalog");
export interface LocalModel { path: string; fileName: string; sizeBytes: number; role: ModelRole | null; catalogId: string | null; inDataDir: boolean }
export const listLocalModels = () => invoke<LocalModel[]>("list_local_models");
/** Register a GGUF picked from disk. copy=true copies it into officebuddy_data/models (portable). */
export const addModelFromDisk = (path: string, role: ModelRole, copy: boolean) =>
  invoke<LocalModel>("add_model_from_disk", { path, role, copy });
export const setActiveModel = (role: ModelRole, path: string | null) => invoke<void>("set_active_model", { role, path });
/** Deletes a model file (also an image projector file). */
export const deleteModel = (path: string) => invoke<void>("delete_model", { path });
/** Starts a resumable download; progress via "download-progress". Returns download id. */
export const downloadModel = (catalogId: string) => invoke<string>("download_model", { catalogId });
/** Downloads the image projector of a catalog (embedding) model. Returns download id "mmproj:<catalogId>";
 *  progress via "download-progress". When done, sets settings.embedMmproj if none was set and emits "runtime-status". */
export const downloadMmproj = (catalogId: string) => invoke<string>("download_mmproj", { catalogId });
/** Register an image projector (.gguf) picked from disk. copy=true copies it into officebuddy_data/models. */
export const addMmprojFromDisk = (path: string, copy: boolean) => invoke<LocalModel>("add_mmproj_from_disk", { path, copy });
/** Use this image projector file for image search (null = none). */
export const setActiveMmproj = (path: string | null) => invoke<void>("set_active_mmproj", { path });
/** JPEG bytes of a downscaled copy of an image file (longest side ≤ maxPx). Only for image files. */
export const imageThumbnail = (path: string, maxPx: number) =>
  invoke<ArrayBuffer>("image_thumbnail", { path, maxPx }).then((b) => new Uint8Array(b));
export const cancelDownload = (id: string) => invoke<void>("cancel_download", { id });
export interface DownloadProgress { id: string; label: string; received: number; total: number; state: "running" | "verifying" | "done" | "error" | "cancelled"; error: string | null }
export const onDownloadProgress = (cb: (p: DownloadProgress) => void) => listen<DownloadProgress>("download-progress", (e) => cb(e.payload));

export interface RuntimeStatus {
  installed: boolean; // llama-server binary present
  version: string | null;
  variant: string | null; // "macos-arm64-metal" | "win-x64-cpu" | "win-x64-vulkan" | "win-x64-cuda-12.4" | "win-x64-cuda-13.5" | "linux-x64-cpu" | "linux-x64-vulkan" | "custom"
  chat: "stopped" | "starting" | "ready" | "error";
  embed: "stopped" | "starting" | "ready" | "error";
  chatModel: string | null;
  embedModel: string | null;
  error: string | null;
  /** User choice for the engine build. */
  backend: RuntimeBackend;
  /** Build that fits this computer + choice; null while graphics cards are being detected. */
  wantedVariant: string | null;
  wantedDownloadBytes: number | null;
  /** Graphics card the engine uses / would use. */
  gpuName: string | null;
  acceleration: Acceleration | null;
  /** Set when the graphics card failed to start the AI and the engine switched to the processor. */
  cpuFallback: { variant: string; reason: string; at: string } | null;
  /** effective image search setting (after the automatic memory-based default) */
  imageSearch: boolean;
  /** file name of the configured image projector, if the file exists */
  mmproj: string | null;
  /** set when the engine could not load the image projector; text search keeps working */
  imageError: string | null;
}
export type RuntimeBackend = "auto" | "cpu" | "vulkan" | "cuda";
export const runtimeStatus = () => invoke<RuntimeStatus>("runtime_status");
/** Downloads the llama.cpp server build chosen for this computer (status.wantedVariant) into officebuddy_data/runtime. Progress via "download-progress". */
export const installRuntime = () => invoke<string>("install_runtime");
/** Use a llama-server binary already on disk. */
export const setRuntimeFromDisk = (path: string) => invoke<RuntimeStatus>("set_runtime_from_disk", { path });
/** Save the engine choice; also clears cpuFallback (same value = "try the graphics card again"). Never downloads. */
export const setRuntimeBackend = (backend: RuntimeBackend) => invoke<RuntimeStatus>("set_runtime_backend", { backend });
export const onRuntimeStatus = (cb: (s: RuntimeStatus) => void) => listen<RuntimeStatus>("runtime-status", (e) => cb(e.payload));

// ───────────────────────────── chat/ ─────────────────────────────
export interface Conversation { id: string; title: string; createdAt: string; updatedAt: string; pinned: boolean; archived: boolean; preview: string }
export const listConversations = (includeArchived = false) => invoke<Conversation[]>("list_conversations", { includeArchived });
export const createConversation = (title?: string) => invoke<Conversation>("create_conversation", { title: title ?? null });
export const renameConversation = (id: string, title: string) => invoke<void>("rename_conversation", { id, title });
export const deleteConversation = (id: string) => invoke<void>("delete_conversation", { id });
export const setConversationFlags = (id: string, pinned: boolean, archived: boolean) =>
  invoke<void>("set_conversation_flags", { id, pinned, archived });

/** Context attached to a user message (selection or whole file), like VS Code implicit context. */
export interface ContextItem {
  kind: "selection" | "file";
  path: string;
  /** For selection: the selected text. For file: omitted (backend uses openDocs text). */
  text?: string | null;
  /** human label: "report.docx: lines 4-9" */
  label: string;
}
/** Current text of an open editor tab as the assistant sees it. */
export interface OpenDoc {
  path: string;
  kind: "text" | "markdown" | "docx" | "spreadsheet" | "pdf" | "slides" | "image" | "other";
  /** Only a prefix of this editor snapshot was available. */
  truncated?: boolean;
  /** Text representation. docx: paragraphs separated by blank lines. spreadsheet: per sheet "## Sheet: name" + TSV with A1 refs header. */
  text: string;
  editable: boolean;
  active: boolean;
  dirty: boolean;
}

export interface ToolCallInfo { id: string; name: string; args: Record<string, unknown>; result?: string | null; isError?: boolean }

export interface EditHunk {
  id: string;
  /** text edits */
  oldText?: string;
  newText?: string;
  /** spreadsheet edits */
  cell?: CellChange;
  /** add newText (Markdown) at the start / end of the file instead of replacing oldText */
  insert?: "start" | "end";
  status: "pending" | "accepted" | "rejected";
}
export interface EditProposal {
  id: string;
  conversationId: string;
  messageId: string;
  path: string;
  /** "create": a new file; Keep creates it and adds the content */
  kind: "text" | "cells" | "create";
  summary: string;
  hunks: EditHunk[];
}

export interface ChatMessage {
  id: string;
  conversationId: string;
  role: "user" | "assistant" | "tool";
  content: string;
  createdAt: string;
  context?: ContextItem[];
  toolCalls?: ToolCallInfo[];
  proposals?: EditProposal[];
  /** model reasoning, if any (collapsed in UI) */
  reasoning?: string | null;
}
export const getMessages = (conversationId: string) => invoke<ChatMessage[]>("get_messages", { conversationId });

/** Events streamed while the assistant works, via a Tauri Channel. */
export type ChatEvent =
  | { type: "userMessage"; message: ChatMessage }
  | { type: "assistantStart"; messageId: string }
  | { type: "delta"; messageId: string; text: string }
  | { type: "contentReset"; messageId: string; text: string }
  | { type: "reasoningDelta"; messageId: string; text: string }
  | { type: "toolStart"; messageId: string; call: ToolCallInfo }
  | { type: "toolEnd"; messageId: string; call: ToolCallInfo }
  | { type: "proposal"; proposal: EditProposal }
  | { type: "memorySuggestion"; kind: "memory" | "glossary"; text: string; term?: string | null }
  | { type: "titleChanged"; conversationId: string; title: string }
  | { type: "done"; messageId: string }
  | { type: "error"; message: string };

export function sendMessage(
  conversationId: string,
  text: string,
  context: ContextItem[],
  openDocs: OpenDoc[],
  onEvent: (e: ChatEvent) => void,
) {
  const channel = new Channel<ChatEvent>();
  channel.onmessage = onEvent;
  return invoke<void>("send_message", { conversationId, text, context, openDocs, channel });
}
export const cancelChat = (conversationId: string) => invoke<void>("cancel_chat", { conversationId });
/** Record the user's decision on hunks (UI applies accepted hunks to the editor buffer itself). */
export const resolveProposal = (proposalId: string, decisions: Record<string, "accepted" | "rejected">) =>
  invoke<void>("resolve_proposal", { proposalId, decisions });

export interface HistoryHit { conversationId: string; messageId: string; title: string; snippet: string; createdAt: string; score: number }
/** Hybrid (keyword + semantic) search over past conversations. */
export const searchHistory = (query: string) => invoke<HistoryHit[]>("search_history", { query });

// Memory & glossary
export interface Memory { id: number; text: string; createdAt: string; source: "user" | "assistant" }
export const listMemories = () => invoke<Memory[]>("list_memories");
export const addMemory = (text: string) => invoke<Memory>("add_memory", { text });
export const updateMemory = (id: number, text: string) => invoke<void>("update_memory", { id, text });
export const deleteMemory = (id: number) => invoke<void>("delete_memory", { id });
export interface GlossaryEntry { id: number; term: string; definition: string; aliases: string | null; createdAt: string }
export const listGlossary = () => invoke<GlossaryEntry[]>("list_glossary");
export const upsertGlossary = (term: string, definition: string, aliases: string | null) =>
  invoke<GlossaryEntry>("upsert_glossary", { term, definition, aliases });
export const deleteGlossary = (id: number) => invoke<void>("delete_glossary", { id });

// ───────────────────────────── lang/ ─────────────────────────────
export interface LanguageInfo { code: string; name: string; description: string; enabled: boolean; quality: "basic" | "full"; available: boolean }
export const listLanguages = () => invoke<LanguageInfo[]>("list_languages");
/** Install a language module (.zip or folder); takes effect after restart. Returns its code. */
export const installLanguageModule = (path: string) => invoke<string>("install_language_module", { path });
/** Debug helper for the settings page: shows how a text is normalized for search. */
export const analyzeText = (text: string) => invoke<{ token: string; terms: string[] }[]>("analyze_text", { text });

// ───────────────────────────── lang/spell.rs ─────────────────────────────
export interface SpellStatus {
  /** spell checking can run now (the Estonian language module is installed and turned on) */
  available: boolean;
  /** the user's on/off setting */
  enabled: boolean;
  /** languages that can be checked now, e.g. ["et"] */
  languages: string[];
  /** why it is not available */
  reason: "languageOff" | "noModule" | null;
}
export interface SpellResult {
  word: string;
  ok: boolean;
  /** best first; only when asked for (suggest = true) and the word is wrong */
  suggestions: string[];
}
export const spellStatus = () => invoke<SpellStatus>("spell_status");
/** Check up to 2000 distinct words. suggest = true also returns corrections (slower: one word at a time). */
export const spellCheck = (lang: string, words: string[], suggest = false) =>
  invoke<SpellResult[]>("spell_check", { lang, words, suggest });
/** "Add to dictionary": stored in the data folder, accepted everywhere from now on. */
export const spellAddWord = (word: string) => invoke<void>("spell_add_word", { word });
export const spellRemoveWord = (word: string) => invoke<void>("spell_remove_word", { word });
export const spellDictionary = () => invoke<string[]>("spell_dictionary");

export type { UnlistenFn };

