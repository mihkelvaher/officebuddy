// Browser dev mock of the Tauri backend. Loaded ONLY by src/routes/+layout.ts in `vite dev` when the page
// is not running inside Tauri, so the UI can be clicked through in a normal browser.
// Implements every command declared in src/lib/api.ts with in-memory data.
// URL flags: ?onboarded=1 skips the setup wizard and pre-installs the models;
// ?models=0 skips the setup wizard but installs no models (shows the "needs a model" cards);
// ?vabamorf=0 simulates a computer without the full Estonian grammar module (basic stemmer only).
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { emit } from "@tauri-apps/api/event";
import type {
  ChatEvent,
  ChatMessage,
  Conversation,
  DirEntry,
  DownloadProgress,
  EditProposal,
  GlossaryEntry,
  HistoryHit,
  IndexRoot,
  IndexStatus,
  LocalModel,
  Memory,
  OpenDoc,
  RuntimeStatus,
  SearchHit,
  SearchQuery,
  Settings,
  ToolCallInfo,
  Version,
  CellChange,
  ContextItem,
} from "$lib/api";
import { CATALOG, HARDWARE, HOME, LANGUAGES, LANGUAGE_ET_FULL, buildFs, plainText, type FsNode } from "./fixtures";

type Args = Record<string, any>;

const params = new URLSearchParams(location.search);
const NO_MODELS = params.get("models") === "0";
const PRE_ONBOARDED = params.get("onboarded") === "1" || NO_MODELS;
/** models + engine pre-installed */
const WITH_MODELS = PRE_ONBOARDED && !NO_MODELS;
const DATA_DIR = "/Applications/OfficeBuddy/officebuddy_data";
const MODELS_DIR = `${DATA_DIR}/models`;

const sleep = (ms: number) => new Promise((r) => setTimeout(r, ms));
const iso = (msAgo = 0) => new Date(Date.now() - msAgo).toISOString();
const err = (msg: string) => Promise.reject(msg);

// ───────────────────────────── state ─────────────────────────────
const fs = buildFs();
let settings: Settings = {
  onboarded: PRE_ONBOARDED,
  uiLanguage: "en",
  languages: ["en", "et"],
  embedModel: WITH_MODELS ? `${MODELS_DIR}/embeddinggemma-2-Q8_0.gguf` : null,
  embedMmproj: WITH_MODELS ? `${MODELS_DIR}/mmproj-embeddinggemma-2-Q8_0.gguf` : null,
  imageSearch: null,
  chatModel: WITH_MODELS ? `${MODELS_DIR}/gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf` : null,
  chatContext: 8192,
  chatTemperature: 0.6,
  modelIdleUnloadSecs: 600,
  maxThreads: 0,
  pauseOnBattery: true,
  versioning: true,
  maxVersionsPerFile: 20,
  workspaceFolders: [HOME],
  treeSort: "default",
  showHidden: false,
  theme: "system",
  spellCheck: true,
};
let openFiles: string[] = [];

let rootSeq = 2;
const roots: IndexRoot[] = [{ id: 1, path: `${HOME}/Work`, enabled: true, files: 8, done: 8, errors: 0, offline: false, cloudOnly: 0, lastSynced: new Date().toISOString() }];

const localModels: LocalModel[] = [];
const catalog = CATALOG.map((m) => structuredClone(m));
function installMmproj(id: string) {
  const m = catalog.find((c) => c.id === id)!;
  if (!m.mmproj) return;
  m.mmproj.installed = true;
  const path = `${MODELS_DIR}/${m.mmproj.file}`;
  if (!localModels.some((l) => l.path === path))
    localModels.push({ path, fileName: m.mmproj.file, sizeBytes: m.mmproj.sizeBytes, role: null, catalogId: null, inDataDir: true });
  if (!settings.embedMmproj) settings.embedMmproj = path;
}
/** Effective "Search images too" (null = on with 12 GB memory or more), like the backend. */
const imageSearchOn = () => settings.imageSearch ?? HARDWARE.ramGb >= 12;
const imagesReady = () => imageSearchOn() && !!settings.embedMmproj && !!settings.embedModel;
function installModel(id: string) {
  const m = catalog.find((c) => c.id === id)!;
  m.installed = true;
  if (!localModels.some((l) => l.catalogId === id))
    localModels.push({ path: `${MODELS_DIR}/${m.file}`, fileName: m.file, sizeBytes: m.sizeBytes, role: m.role, catalogId: m.id, inDataDir: true });
}
let runtime: RuntimeStatus = {
  installed: WITH_MODELS,
  version: WITH_MODELS ? "b6123" : null,
  variant: WITH_MODELS ? "macos-arm64-metal" : null,
  chat: "stopped",
  embed: "stopped",
  chatModel: null,
  embedModel: null,
  error: null,
  backend: "auto",
  wantedVariant: "macos-arm64-metal",
  wantedDownloadBytes: 12_007_683,
  gpuName: "Apple GPU (Metal)",
  acceleration: WITH_MODELS ? "metal" : null,
  cpuFallback: null,
  imageSearch: settings.imageSearch ?? HARDWARE.ramGb >= 12,
  mmproj: null,
  imageError: null,
};
if (WITH_MODELS) {
  installModel("gemma-4-e2b-qat-q4");
  installModel("embeddinggemma-2-q8");
  installMmproj("embeddinggemma-2-q8");
}
function syncImageRuntime() {
  runtime = { ...runtime, imageSearch: imageSearchOn(), mmproj: settings.embedMmproj?.split("/").pop() ?? null };
}
syncImageRuntime();

let status: IndexStatus = {
  state: "idle",
  queued: 0,
  done: 8,
  total: 8,
  current: null,
  semanticReady: !!settings.embedModel,
  message: null,
  offlineRoots: 0,
  cloudOnly: 0,
  lastSynced: new Date().toISOString(),
  imagesQueued: 0,
};

let versionSeq = 10;
const versions: Version[] = [
  { id: 1, path: `${HOME}/Work/Meeting notes.md`, size: 600, createdAt: iso(3 * 86_400_000), reason: "save", label: null },
  { id: 2, path: `${HOME}/Work/Meeting notes.md`, size: 640, createdAt: iso(86_400_000), reason: "ai-edit", label: null },
];
const versionText: Record<number, string> = {
  1: "# Weekly meeting notes\n\n**Date:** 25 November 2026\n\n## Agenda\n\n1. Budget review\n2. Office lease\n",
  2: "# Weekly meeting notes\n\n**Date:** 2 December 2026\n\n## Agenda\n\n1. Budget review for Q1\n2. New office lease\n",
};

const conversations: Conversation[] = [
  { id: "c1", title: "Budget questions", createdAt: iso(2 * 3600_000), updatedAt: iso(2 * 3600_000), pinned: true, archived: false, preview: "The marketing budget for Q1 is 12 000 €." },
  { id: "c2", title: "Acme contract notice period", createdAt: iso(3 * 86_400_000), updatedAt: iso(3 * 86_400_000), pinned: false, archived: false, preview: "Either party may end the agreement with 60 days notice." },
  { id: "c3", title: "Vacation planning", createdAt: iso(40 * 86_400_000), updatedAt: iso(40 * 86_400_000), pinned: false, archived: true, preview: "Saaremaa in July sounds lovely." },
];
const messages: Record<string, ChatMessage[]> = {
  c1: [
    { id: "m1", conversationId: "c1", role: "user", content: "How big is the marketing budget for Q1?", createdAt: iso(2 * 3600_000) },
    {
      id: "m2",
      conversationId: "c1",
      role: "assistant",
      content: "The marketing budget for Q1 is **12 000 €** (4 000 € per month), see *Budget 2026.xlsx*, sheet Q1.",
      createdAt: iso(2 * 3600_000 - 5000),
      toolCalls: [{ id: "t1", name: "search_files", args: { query: "marketing budget Q1" }, result: "3 results", isError: false }],
    },
  ],
  c2: [
    { id: "m3", conversationId: "c2", role: "user", content: "What is the notice period in the Acme contract?", createdAt: iso(3 * 86_400_000) },
    { id: "m4", conversationId: "c2", role: "assistant", content: "Either party may end the agreement with **60 days notice** (point 3 of *Contract - Acme.pdf*).", createdAt: iso(3 * 86_400_000 - 4000) },
  ],
  c3: [
    { id: "m5", conversationId: "c3", role: "user", content: "Where should we go in summer?", createdAt: iso(40 * 86_400_000) },
    { id: "m6", conversationId: "c3", role: "assistant", content: "Saaremaa in July sounds lovely — your notes mention a cottage near Kuressaare.", createdAt: iso(40 * 86_400_000 - 3000) },
  ],
};
const proposalsById: Record<string, EditProposal> = {};
let convSeq = 10;
let msgSeq = 100;
const cancelled = new Set<string>();

let memSeq = 3;
const memories: Memory[] = [
  { id: 1, text: "I work at Demo Office OÜ as an office manager.", createdAt: iso(10 * 86_400_000), source: "user" },
  { id: 2, text: "Prefers answers in Estonian when the question is in Estonian.", createdAt: iso(5 * 86_400_000), source: "assistant" },
];
let glossSeq = 3;
const glossary: GlossaryEntry[] = [
  { id: 1, term: "KMKR", definition: "Käibemaksukohustuslase registreerimisnumber (VAT number)", aliases: "VAT number", createdAt: iso(9 * 86_400_000) },
  { id: 2, term: "Acme", definition: "Our biggest client, bookkeeping contract since 2021", aliases: "Acme OÜ", createdAt: iso(8 * 86_400_000) },
];
const VABAMORF = params.get("vabamorf") !== "0";
const userDict = new Set<string>();
const SPELL_TYPOS: Record<string, string[]> = {
  koosolekl: ["koosolek", "koosolekul"],
  krijutatud: ["kirjutatud"],
  tanan: ["tänan", "tahan", "taban"],
  kokuleppida: ["kokku leppida"],
};
const languages = LANGUAGES.map((l) => (l.code === "et" && VABAMORF ? { ...LANGUAGE_ET_FULL } : { ...l }));

// ───────────────────────────── helpers ─────────────────────────────
const parentOf = (p: string) => p.slice(0, p.lastIndexOf("/")) || "/";
const nameOf = (p: string) => p.slice(p.lastIndexOf("/") + 1);
const extOf = (p: string) => {
  const n = nameOf(p);
  const i = n.lastIndexOf(".");
  return i > 0 ? n.slice(i + 1).toLowerCase() : "";
};
const SUPPORTED = new Set(["txt", "md", "csv", "docx", "xlsx", "pdf", "pptx", "json", "html", "log"]);
const rootFor = (p: string) => roots.find((r) => p === r.path || p.startsWith(r.path + "/"));

function childrenOf(dir: string): string[] {
  const out: string[] = [];
  for (const k of fs.keys()) if (parentOf(k) === dir && k !== dir) out.push(k);
  return out;
}
function descendants(dir: string): string[] {
  return [...fs.keys()].filter((k) => k.startsWith(dir + "/"));
}
function sizeOf(n: FsNode): number {
  return n.size ?? new TextEncoder().encode(n.text ?? "").length;
}
function entry(p: string): DirEntry {
  const n = fs.get(p)!;
  const name = nameOf(p);
  const ext = n.isDir ? "" : extOf(p);
  return {
    name,
    path: p,
    isDir: n.isDir,
    size: n.isDir ? 0 : sizeOf(n),
    mtime: n.mtime,
    ext,
    hidden: name.startsWith("."),
    indexedRoot: n.isDir && roots.some((r) => r.path === p),
    indexed: !!rootFor(p) && (n.isDir || SUPPORTED.has(ext)),
  };
}
/** Files above this are refused like the real backend does ("TOO_LARGE: …"). */
const MAX_OPEN_BYTES = 100_000_000;
function notTooLarge(p: string, n: FsNode) {
  if (sizeOf(n) > MAX_OPEN_BYTES) throw `TOO_LARGE: ${p} is ${Math.round(sizeOf(n) / 1e6)} MB`;
}
/** Optimistic-concurrency check like the real writers: expectedMtime must match the file on disk. */
function checkMtime(p: string, n: FsNode, expected: unknown) {
  if (expected != null && expected !== n.mtime) throw `CONFLICT: ${p} was changed on disk`;
}
/** Bump mtime by at least 1 ms so a quick second save still differs. */
function touch(n: FsNode): number {
  n.mtime = Math.max(Date.now(), n.mtime + 1);
  return n.mtime;
}
function need(p: string): FsNode {
  const n = fs.get(p);
  if (!n) throw `File not found: ${p}`;
  return n;
}
function uniqueName(dir: string, name: string, copy = false): string {
  const dot = name.lastIndexOf(".");
  const base = dot > 0 ? name.slice(0, dot) : name;
  const ext = dot > 0 ? name.slice(dot) : "";
  let candidate = `${dir}/${name}`;
  if (!fs.has(candidate)) return candidate;
  for (let i = 1; ; i++) {
    const suffix = copy ? (i === 1 ? " copy" : ` copy ${i}`) : ` ${i + 1}`;
    candidate = `${dir}/${base}${suffix}${ext}`;
    if (!fs.has(candidate)) return candidate;
  }
}
function movePath(from: string, to: string) {
  const all = [from, ...descendants(from)];
  for (const k of all) {
    const n = fs.get(k)!;
    fs.delete(k);
    fs.set(to + k.slice(from.length), n);
  }
}
function copyPath(from: string, to: string) {
  const all = [from, ...descendants(from)];
  for (const k of all) fs.set(to + k.slice(from.length), structuredClone(fs.get(k)!));
}
function fsChanged(...dirs: string[]) {
  void emit("fs-changed", { paths: [...new Set(dirs)] });
}

// binary generators -------------------------------------------------------
/** rich: add a header/footer and a coloured run, so the "parts would be lost" save warning shows. */
async function makeDocx(paras: string[], rich = false): Promise<ArrayBuffer> {
  const { Document, Packer, Paragraph, HeadingLevel, TextRun, Header, Footer } = await import("docx");
  const doc = new Document({
    sections: [
      {
        headers: rich ? { default: new Header({ children: [new Paragraph("Demo Office OÜ — confidential")] }) } : undefined,
        footers: rich ? { default: new Footer({ children: [new Paragraph("Page footer")] }) } : undefined,
        children: paras.map((p, i) =>
          i === 0
            ? new Paragraph({ text: p, heading: HeadingLevel.HEADING_1 })
            : new Paragraph({ children: [new TextRun(rich && i === 1 ? { text: p, color: "C00000" } : p)] }),
        ),
      },
    ],
  });
  return Packer.toArrayBuffer(doc);
}
function makePdf(lines: string[]): ArrayBuffer {
  const esc = (s: string) => s.normalize("NFD").replace(/[\u0300-\u036f]/g, "").replace(/€/g, "EUR").replace(/[^\x20-\x7e]/g, "-").replace(/([\\()])/g, "\\$1");
  const body = ["BT", "/F1 18 Tf", "72 740 Td", "22 TL", `(${esc(lines[0] ?? "")}) Tj`, "/F1 12 Tf", "16 TL", "T*"];
  for (const l of lines.slice(1)) body.push(`T* (${esc(l)}) Tj`);
  body.push("ET");
  const stream = body.join("\n");
  const objs = [
    "<< /Type /Catalog /Pages 2 0 R >>",
    "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
    "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Resources << /Font << /F1 5 0 R >> >> /Contents 4 0 R >>",
    `<< /Length ${stream.length} >>\nstream\n${stream}\nendstream`,
    "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
  ];
  let out = "%PDF-1.4\n";
  const offsets: number[] = [];
  objs.forEach((o, i) => {
    offsets.push(out.length);
    out += `${i + 1} 0 obj\n${o}\nendobj\n`;
  });
  const xref = out.length;
  out += `xref\n0 ${objs.length + 1}\n0000000000 65535 f \n`;
  for (const o of offsets) out += `${String(o).padStart(10, "0")} 00000 n \n`;
  out += `trailer\n<< /Size ${objs.length + 1} /Root 1 0 R >>\nstartxref\n${xref}\n%%EOF\n`;
  return new TextEncoder().encode(out).buffer as ArrayBuffer;
}
async function makePng(): Promise<ArrayBuffer> {
  const c = document.createElement("canvas");
  c.width = 640;
  c.height = 400;
  const g = c.getContext("2d")!;
  const grad = g.createLinearGradient(0, 0, 0, 400);
  grad.addColorStop(0, "#f7b267");
  grad.addColorStop(0.6, "#f25c54");
  grad.addColorStop(1, "#3d2c8d");
  g.fillStyle = grad;
  g.fillRect(0, 0, 640, 400);
  g.fillStyle = "#ffe8a3";
  g.beginPath();
  g.arc(320, 270, 70, 0, Math.PI * 2);
  g.fill();
  g.fillStyle = "#1b1446";
  g.fillRect(0, 300, 640, 100);
  const blob: Blob = await new Promise((r) => c.toBlob((b) => r(b!), "image/png"));
  return blob.arrayBuffer();
}

async function makeThumb(maxPx: number): Promise<ArrayBuffer> {
  const img = await createImageBitmap(new Blob([await makePng()], { type: "image/png" }));
  const scale = Math.min(1, maxPx / Math.max(img.width, img.height));
  const c = document.createElement("canvas");
  c.width = Math.round(img.width * scale);
  c.height = Math.round(img.height * scale);
  c.getContext("2d")!.drawImage(img, 0, 0, c.width, c.height);
  const blob: Blob = await new Promise((r) => c.toBlob((b) => r(b!), "image/jpeg", 0.8));
  return blob.arrayBuffer();
}

// search -------------------------------------------------------------------
function words(q: string): string[] {
  return q
    .toLowerCase()
    .split(/[^\p{L}\p{N}]+/u)
    .filter((w) => w.length > 1);
}
function makeSnippet(text: string, ws: string[]): string | null {
  const flat = text.replace(/\s+/g, " ");
  const low = flat.toLowerCase();
  let first = -1;
  for (const w of ws) {
    const i = low.indexOf(w.slice(0, Math.max(3, w.length - 2)));
    if (i >= 0 && (first < 0 || i < first)) first = i;
  }
  if (first < 0) return null;
  const start = Math.max(0, first - 60);
  let snip = flat.slice(start, start + 200);
  for (const w of ws) {
    const stem = w.slice(0, Math.max(3, w.length - 2)).replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
    snip = snip.replace(new RegExp(`(${stem}\\p{L}*)`, "giu"), "«$1»");
  }
  return (start > 0 ? "…" : "") + snip + (start + 200 < flat.length ? "…" : "");
}
function search(q: SearchQuery): SearchHit[] {
  const ws = words(q.text);
  if (!ws.length) return [];
  const hits: SearchHit[] = [];
  for (const [p, n] of fs) {
    if (n.isDir || !rootFor(p) || !SUPPORTED.has(extOf(p))) continue;
    if (q.folder && !p.startsWith(q.folder + "/")) continue;
    const ext = extOf(p);
    if (q.exts?.length && !q.exts.includes(ext)) continue;
    const name = nameOf(p).toLowerCase();
    const nameHit = ws.some((w) => name.includes(w));
    const snippet = makeSnippet(plainText(n), ws);
    if (!snippet && !nameHit) continue;
    const count = ws.filter((w) => plainText(n).toLowerCase().includes(w.slice(0, 4))).length;
    let locator: Record<string, unknown> | null = null;
    if (ext === "pdf") locator = { page: 1 };
    else if (ext === "xlsx") locator = { sheet: "Q1" };
    else if (ext === "pptx") locator = { slide: 2 };
    else if (snippet) locator = { chunk: 0 };
    hits.push({
      path: p,
      name: nameOf(p),
      ext,
      score: count + (nameHit ? 1 : 0),
      snippet: snippet ?? "",
      locator,
      matchKind: !snippet ? "name" : q.meaning && status.semanticReady ? "both" : "words",
      strong: count >= Math.min(2, ws.length),
      modality: "text",
    });
  }
  if (q.meaning && imagesReady()) hits.push(...imageHits(q, ws));
  hits.sort((a, b) => b.score - a.score);
  return hits.slice(0, q.limit ?? 30);
}

/** Mock image search: matches query words against fixture captions (image files anywhere, pictures in documents). */
function imageHits(q: SearchQuery, ws: string[]): SearchHit[] {
  const out: SearchHit[] = [];
  const score = (caption: string) => ws.filter((w) => caption.includes(w.slice(0, Math.max(3, w.length - 2)))).length;
  for (const [p, n] of fs) {
    if (n.isDir || (q.folder && !p.startsWith(q.folder + "/"))) continue;
    const ext = extOf(p);
    if (q.exts?.length && !q.exts.includes(ext)) continue;
    if (n.caption) {
      const c = score(n.caption);
      if (c) out.push({ path: p, name: nameOf(p), ext, score: c + 0.5, snippet: "", locator: { image: true }, matchKind: "meaning", strong: true, modality: "image" });
    }
    for (const pic of n.pictures ?? []) {
      const c = score(pic.caption);
      if (c) out.push({ path: p, name: nameOf(p), ext, score: c, snippet: "", locator: { image: pic.entry }, matchKind: "meaning", strong: c >= 1, modality: "image" });
    }
  }
  return out;
}

// background "work" ---------------------------------------------------------
let indexTimer: ReturnType<typeof setInterval> | null = null;
let paused = false;
function pushStatus() {
  void emit("index-status", { ...status });
}
function runIndexing(total: number) {
  status = { ...status, state: "scanning", queued: total, done: 0, total, current: null, message: null };
  pushStatus();
  if (indexTimer) clearInterval(indexTimer);
  const files = [...fs.keys()].filter((k) => !fs.get(k)!.isDir && rootFor(k));
  indexTimer = setInterval(() => {
    if (paused) return;
    if (status.done >= status.total) {
      status = { ...status, state: "idle", queued: 0, current: null };
      for (const r of roots) r.done = r.files;
      clearInterval(indexTimer!);
      indexTimer = null;
    } else {
      status = { ...status, state: "indexing", done: status.done + 1, queued: status.total - status.done - 1, current: files[status.done % Math.max(1, files.length)] ?? null };
    }
    pushStatus();
  }, 450);
}

/** Pretend to read the pictures for image search in the background. */
function queueImages() {
  let left = [...fs.values()].reduce((s, n) => s + (n.caption ? 1 : 0) + (n.pictures?.length ?? 0), 0);
  status = { ...status, imagesQueued: left };
  pushStatus();
  const tick = setInterval(() => {
    left = Math.max(0, left - 1);
    status = { ...status, imagesQueued: imagesReady() ? left : 0 };
    pushStatus();
    if (!left || !imagesReady()) clearInterval(tick);
  }, 900);
}

let dlSeq = 1;
function runDownload(label: string, total: number, onDone: () => void, fixedId?: string): string {
  const id = fixedId ?? `dl-${dlSeq++}`;
  cancelledDownloads.delete(id);
  let received = 0;
  const tick = setInterval(() => {
    if (cancelledDownloads.has(id)) {
      clearInterval(tick);
      void emit("download-progress", { id, label, received, total, state: "cancelled", error: null } satisfies DownloadProgress);
      return;
    }
    received = Math.min(total, received + total / 12);
    const state: DownloadProgress["state"] = received >= total ? "verifying" : "running";
    void emit("download-progress", { id, label, received, total, state, error: null } satisfies DownloadProgress);
    if (received >= total) {
      clearInterval(tick);
      setTimeout(() => {
        onDone();
        void emit("download-progress", { id, label, received, total, state: "done", error: null } satisfies DownloadProgress);
      }, 500);
    }
  }, 300);
  return id;
}
const cancelledDownloads = new Set<string>();

// chat ------------------------------------------------------------------------
function pickEdit(doc: OpenDoc): { oldText: string; newText: string } | null {
  const lines = doc.text.split("\n").filter((l) => l.trim().length > 12 && !l.startsWith("|"));
  const line = lines.find((l) => !l.startsWith("#")) ?? lines[0];
  if (!line) return null;
  const newText = line.replace(/\bstays\b/, "remains").replace(/\bWe\b/, "We will").replace(/\.$/, "") + " (confirmed).";
  return { oldText: line, newText: newText === line ? line + " ✓" : newText };
}

async function streamChat(args: Args): Promise<void> {
  const convId: string = args.conversationId;
  const text: string = args.text;
  const context: ContextItem[] = args.context ?? [];
  const openDocs: OpenDoc[] = args.openDocs ?? [];
  const channelId: number = args.channel.id;
  let idx = 0;
  const send = (m: ChatEvent) => (window as any).__TAURI_INTERNALS__.runCallback(channelId, { index: idx++, message: m });
  const end = () => (window as any).__TAURI_INTERNALS__.runCallback(channelId, { index: idx, end: true });

  if (!settings.chatModel) {
    end();
    throw "Chat model not configured";
  }
  const conv = conversations.find((c) => c.id === convId);
  if (!conv) throw "Conversation not found";
  cancelled.delete(convId);
  const list = (messages[convId] ??= []);

  const user: ChatMessage = { id: `m${msgSeq++}`, conversationId: convId, role: "user", content: text, createdAt: iso(), context };
  list.push(user);
  send({ type: "userMessage", message: user });
  await sleep(250);

  const mid = `m${msgSeq++}`;
  const asst: ChatMessage = { id: mid, conversationId: convId, role: "assistant", content: "", createdAt: iso(), toolCalls: [], proposals: [] };
  list.push(asst);
  send({ type: "assistantStart", messageId: mid });

  const reasoning = "The user asks about their files. I should search first.";
  for (const w of reasoning.split(/(?<= )/)) {
    send({ type: "reasoningDelta", messageId: mid, text: w });
    await sleep(25);
  }
  asst.reasoning = reasoning;

  const query = words(text).slice(0, 4).join(" ") || "budget";
  const call: ToolCallInfo = { id: `t${msgSeq++}`, name: "search_files", args: { query } };
  send({ type: "toolStart", messageId: mid, call });
  await sleep(900);
  const hits = search({ text: query, limit: 5 });
  const done: ToolCallInfo = { ...call, result: `${hits.length} results:\n${hits.map((h) => `- ${h.name}`).join("\n")}`, isError: false };
  asst.toolCalls!.push(done);
  send({ type: "toolEnd", messageId: mid, call: done });

  const textual = (d: OpenDoc) => d.kind === "markdown" || d.kind === "text" || d.kind === "docx";
  const target = openDocs.find((d) => d.active && d.editable && textual(d)) ?? openDocs.find((d) => d.editable && textual(d));
  let edit: { oldText: string; newText: string } | null = null;
  if (target) {
    const call2: ToolCallInfo = { id: `t${msgSeq++}`, name: "read_file", args: { path: target.path } };
    send({ type: "toolStart", messageId: mid, call: call2 });
    await sleep(600);
    const done2 = { ...call2, result: `${target.text.length} characters`, isError: false };
    asst.toolCalls!.push(done2);
    send({ type: "toolEnd", messageId: mid, call: done2 });
    edit = pickEdit(target);
  }

  const answer = hits.length
    ? `I found **${hits.length}** matching file${hits.length > 1 ? "s" : ""}. The most relevant is *${hits[0].name}*:\n\n> ${hits[0].snippet.replace(/[«»*#|]/g, "").replace(/\s+/g, " ")}\n\n` +
      (edit && target ? `I also suggest a small wording change in **${nameOf(target.path)}** — review it below and choose *Keep* or *Undo*.` : "Open the file to see more, or ask me to summarise it.")
    : edit && target
      ? `I could not find other files about that, but I suggest a small change in **${nameOf(target.path)}**.`
      : "I could not find anything about that in your searchable folders. Try different words, or add more folders in Settings → Folders.";
  for (const w of answer.split(/(?<= )/)) {
    if (cancelled.has(convId)) break;
    send({ type: "delta", messageId: mid, text: w });
    asst.content += w;
    await sleep(35);
  }

  if (edit && target && !cancelled.has(convId)) {
    const p: EditProposal = {
      id: `p${msgSeq++}`,
      conversationId: convId,
      messageId: mid,
      path: target.path,
      kind: "text",
      summary: "Clarify one sentence",
      hunks: [{ id: `h${msgSeq++}`, oldText: edit.oldText, newText: edit.newText, status: "pending" }],
    };
    proposalsById[p.id] = p;
    asst.proposals!.push(p);
    send({ type: "proposal", proposal: p });
  }
  if (/remember|mäleta/i.test(text)) send({ type: "memorySuggestion", kind: "memory", text: "Prefers short answers with bullet points." });

  if (!conv.title || conv.title === "New chat") {
    conv.title = text.slice(0, 40);
    send({ type: "titleChanged", conversationId: convId, title: conv.title });
  }
  conv.updatedAt = iso();
  conv.preview = asst.content.slice(0, 80);
  send({ type: "done", messageId: mid });
  end();
}

// ───────────────────────────── command table ─────────────────────────────
const handlers: Record<string, (a: Args) => unknown> = {
  // settings
  get_settings: () => structuredClone(settings),
  save_settings: (a) => {
    const before = imagesReady();
    settings = structuredClone(a.settings);
    syncImageRuntime();
    void emit("runtime-status", runtime);
    if (imagesReady() && !before) queueImages();
    else if (!imagesReady()) {
      status = { ...status, imagesQueued: 0 };
      pushStatus();
    }
  },
  data_dir: () => DATA_DIR,
  set_open_files: (a) => {
    openFiles = a.paths;
  },

  // fs
  list_dir: (a) => {
    const n = need(a.path);
    if (!n.isDir) throw `Not a folder: ${a.path}`;
    return childrenOf(a.path)
      .map(entry)
      .filter((e) => a.showHidden || !e.hidden);
  },
  create_file: (a) => {
    const p = uniqueName(parentOf(a.path), nameOf(a.path));
    // like the backend: a new .docx is a real document with one empty paragraph
    const docx = /\.docx$/i.test(p);
    fs.set(p, docx ? { isDir: false, bin: "docx", paras: [""], mtime: Date.now() } : { isDir: false, text: "", mtime: Date.now() });
    fsChanged(parentOf(p));
    return p;
  },
  create_dir: (a) => {
    const p = uniqueName(parentOf(a.path), nameOf(a.path));
    fs.set(p, { isDir: true, mtime: Date.now() });
    fsChanged(parentOf(p));
    return p;
  },
  rename_path: (a) => {
    need(a.from);
    if (!a.newName || /[/\\]/.test(a.newName)) throw "Invalid name";
    const to = `${parentOf(a.from)}/${a.newName}`;
    if (to !== a.from && fs.has(to)) throw `"${a.newName}" already exists in this folder`;
    movePath(a.from, to);
    fsChanged(parentOf(a.from));
    return to;
  },
  move_paths: (a) => {
    const out: string[] = [];
    for (const s of a.sources as string[]) {
      need(s);
      if (a.destDir === s || a.destDir.startsWith(s + "/")) throw "Cannot move a folder into itself";
      const to = uniqueName(a.destDir, nameOf(s), true);
      if (a.copy) copyPath(s, to);
      else movePath(s, to);
      out.push(to);
    }
    fsChanged(a.destDir, ...(a.sources as string[]).map(parentOf));
    return out;
  },
  duplicate_path: (a) => {
    need(a.path);
    const to = uniqueName(parentOf(a.path), nameOf(a.path), true);
    copyPath(a.path, to);
    fsChanged(parentOf(a.path));
    return to;
  },
  trash_paths: (a) => {
    for (const p of a.paths as string[]) for (const k of [p, ...descendants(p)]) fs.delete(k);
    fsChanged(...(a.paths as string[]).map(parentOf));
  },
  reveal_in_os: (a) => console.info("[devmock] reveal", a.path),
  open_with_os: (a) => console.info("[devmock] open with OS", a.path),
  read_text_file: (a) => {
    const n = need(a.path);
    if (n.isDir) throw "Is a folder";
    notTooLarge(a.path, n);
    if (n.text === undefined) throw "This file is not a text file";
    return { text: n.text, encoding: "utf-8", mtime: n.mtime };
  },
  write_text_file: (a) => {
    const n = need(a.path);
    checkMtime(a.path, n, a.expectedMtime);
    if (settings.versioning && n.text !== undefined) {
      const v: Version = { id: versionSeq++, path: a.path, size: n.text.length, createdAt: iso(), reason: "save", label: null };
      versions.unshift(v);
      versionText[v.id] = n.text;
    }
    n.text = a.text;
    return touch(n);
  },
  read_binary_file: async (a) => {
    const n = need(a.path);
    notTooLarge(a.path, n);
    switch (n.bin) {
      case "docx":
        return makeDocx(n.paras ?? [], a.path.includes("Q3 report"));
      case "pdf":
        return makePdf(n.paras ?? []);
      case "png":
        return makePng();
      default:
        return new TextEncoder().encode(n.text ?? "").buffer;
    }
  },
  write_binary_file: () => Date.now(), // path travels in a header the mock cannot see
  watch_paths: () => {},
  read_workbook: (a) => {
    const n = need(a.path);
    notTooLarge(a.path, n);
    if (!n.workbook) throw "Could not read this spreadsheet";
    return structuredClone(n.workbook);
  },
  write_cells: (a) => {
    const n = need(a.path);
    if (!n.workbook) throw "Could not write this spreadsheet";
    checkMtime(a.path, n, a.expectedMtime);
    for (const c of a.changes as CellChange[]) {
      const sheet = n.workbook.sheets.find((s) => s.name === c.sheet);
      if (!sheet) continue;
      const m = /^([A-Z]+)(\d+)$/.exec(c.cell);
      if (!m) continue;
      const col = [...m[1]].reduce((acc, ch) => acc * 26 + ch.charCodeAt(0) - 64, 0) - 1;
      const row = Number(m[2]) - 1;
      while (sheet.rows.length <= row) sheet.rows.push([]);
      while (sheet.rows[row].length <= col) sheet.rows[row].push(null);
      sheet.rows[row][col] = c.value;
      if (c.formula) sheet.formulas[c.cell] = c.formula;
      else delete sheet.formulas[c.cell];
    }
    return touch(n);
  },
  write_slide_text: (a) => {
    const n = need(a.path);
    if (!n.slides) throw "Could not read this presentation";
    for (const e of a.edits as { slide: number; oldText: string; newText: string }[]) {
      const sl = n.slides[e.slide - 1];
      if (!sl) throw `Slide ${e.slide} not found`;
      if (sl.title === e.oldText) sl.title = e.newText;
      else if (sl.text.includes(e.oldText)) sl.text = sl.text.replace(e.oldText, e.newText);
      else throw "The text to change was not found on that slide";
    }
    return touch(n);
  },
  // Plain text for the Word editor's read-only fallback view.
  read_docx_paragraphs: (a) => need(a.path).paras ?? [],
  read_slides: (a) => {
    const n = need(a.path);
    if (!n.slides) throw "Could not read this presentation";
    return structuredClone(n.slides);
  },

  // versions
  list_versions: (a) => versions.filter((v) => v.path === a.path),
  snapshot_version: (a) => {
    const n = need(a.path);
    const v: Version = { id: versionSeq++, path: a.path, size: sizeOf(n), createdAt: iso(), reason: a.reason, label: a.label ?? null };
    versions.unshift(v);
    versionText[v.id] = plainText(n);
    return v;
  },
  restore_version: (a) => {
    const v = versions.find((x) => x.id === a.id);
    if (!v) throw "Version not found";
    const n = need(v.path);
    const snap: Version = { id: versionSeq++, path: v.path, size: sizeOf(n), createdAt: iso(), reason: "restore", label: null };
    versions.unshift(snap);
    versionText[snap.id] = plainText(n);
    if (n.text !== undefined) n.text = versionText[v.id];
    n.mtime = Date.now();
  },
  read_version_text: (a) => versionText[a.id] ?? "",
  delete_version: (a) => {
    const i = versions.findIndex((v) => v.id === a.id);
    if (i >= 0) versions.splice(i, 1);
  },

  // indexer
  list_index_roots: () => structuredClone(roots),
  add_index_root: (a) => {
    need(a.path);
    if (roots.some((r) => r.path === a.path)) throw "This folder is already searchable";
    const files = descendants(a.path).filter((k) => !fs.get(k)!.isDir).length;
    const r: IndexRoot = { id: rootSeq++, path: a.path, enabled: true, files, done: 0, errors: 0, offline: false, cloudOnly: 0, lastSynced: null };
    roots.push(r);
    runIndexing(files);
    fsChanged(parentOf(a.path), a.path);
    return r;
  },
  remove_index_root: (a) => {
    const i = roots.findIndex((r) => r.id === a.id);
    if (i >= 0) {
      const [r] = roots.splice(i, 1);
      fsChanged(parentOf(r.path), r.path);
    }
  },
  index_status: () => ({ ...status }),
  set_index_paused: (a) => {
    paused = a.paused;
    status = { ...status, state: a.paused ? "paused" : status.done >= status.total ? "idle" : "indexing" };
    pushStatus();
  },
  reindex_all: () => runIndexing(roots.reduce((s, r) => s + r.files, 0)),
  estimate_folder: async (a) => {
    await sleep(600);
    const files = descendants(a.path).filter((k) => !fs.get(k)!.isDir);
    const bytes = files.reduce((s, k) => s + sizeOf(fs.get(k)!), 0);
    return { files: files.length, bytes, seconds: files.length * 2 };
  },

  // search
  search_files: async (a) => {
    await sleep(150);
    return search(a.query);
  },

  // llm
  hardware_info: () => HARDWARE,
  model_catalog: () => structuredClone(catalog),
  list_local_models: () => structuredClone(localModels),
  add_model_from_disk: (a) => {
    const fileName = nameOf(a.path);
    const lm: LocalModel = { path: a.copy ? `${MODELS_DIR}/${fileName}` : a.path, fileName, sizeBytes: 2_000_000_000, role: a.role, catalogId: null, inDataDir: !!a.copy };
    localModels.push(lm);
    return lm;
  },
  set_active_model: (a) => {
    if (a.role === "chat") settings.chatModel = a.path;
    else {
      settings.embedModel = a.path;
      status = { ...status, semanticReady: !!a.path };
      pushStatus();
    }
    runtime = { ...runtime, [a.role === "chat" ? "chatModel" : "embedModel"]: a.path ? nameOf(a.path) : null };
    void emit("runtime-status", runtime);
  },
  delete_model: (a) => {
    const i = localModels.findIndex((l) => l.path === a.path);
    if (i >= 0) {
      const [lm] = localModels.splice(i, 1);
      const c = catalog.find((x) => x.id === lm.catalogId);
      if (c) c.installed = false;
      for (const x of catalog) if (x.mmproj?.file === lm.fileName) x.mmproj.installed = false;
      if (settings.embedMmproj === a.path) {
        settings.embedMmproj = null;
        syncImageRuntime();
        void emit("runtime-status", runtime);
      }
      if (settings.chatModel === a.path) settings.chatModel = null;
      if (settings.embedModel === a.path) settings.embedModel = null;
    }
  },
  download_model: (a) => {
    const m = catalog.find((c) => c.id === a.catalogId);
    if (!m) throw "Unknown model";
    return runDownload(m.name, m.sizeBytes, () => installModel(m.id));
  },
  download_mmproj: (a) => {
    const m = catalog.find((c) => c.id === a.catalogId);
    if (!m?.mmproj) throw "This model has no image search file";
    return runDownload(
      m.mmproj.file,
      m.mmproj.sizeBytes,
      () => {
        installMmproj(m.id);
        syncImageRuntime();
        void emit("runtime-status", runtime);
        if (imagesReady()) queueImages();
      },
      `mmproj:${m.id}`,
    );
  },
  add_mmproj_from_disk: (a) => {
    const fileName = nameOf(a.path);
    const lm: LocalModel = { path: a.copy ? `${MODELS_DIR}/${fileName}` : a.path, fileName, sizeBytes: 554_821_056, role: null, catalogId: null, inDataDir: !!a.copy };
    if (!localModels.some((l) => l.path === lm.path)) localModels.push(lm);
    return lm;
  },
  set_active_mmproj: (a) => {
    settings.embedMmproj = a.path;
    syncImageRuntime();
    void emit("runtime-status", runtime);
    if (imagesReady()) queueImages();
  },
  image_thumbnail: (a) => {
    const n = need(a.path);
    if (n.bin !== "png") throw "Not an image file";
    return makeThumb(a.maxPx);
  },
  cancel_download: (a) => {
    cancelledDownloads.add(a.id);
  },
  runtime_status: () => ({ ...runtime }),
  install_runtime: () =>
    runDownload("AI engine (llama.cpp)", 48_000_000, () => {
      runtime = { ...runtime, installed: true, version: "b12870", variant: "macos-arm64-metal", acceleration: "metal", cpuFallback: null };
      void emit("runtime-status", runtime);
    }),
  set_runtime_backend: (a) => {
    runtime = { ...runtime, backend: a.backend, cpuFallback: null };
    void emit("runtime-status", runtime);
    return { ...runtime };
  },
  set_runtime_from_disk: (a) => {
    runtime = { ...runtime, installed: true, version: "custom", variant: nameOf(a.path) };
    return { ...runtime };
  },

  // chat
  list_conversations: (a) =>
    conversations
      .filter((c) => a.includeArchived || !c.archived)
      .sort((x, y) => Number(y.pinned) - Number(x.pinned) || y.updatedAt.localeCompare(x.updatedAt)),
  create_conversation: (a) => {
    if (!settings.chatModel) throw "Chat model not configured";
    const c: Conversation = { id: `c${convSeq++}`, title: a.title ?? "", createdAt: iso(), updatedAt: iso(), pinned: false, archived: false, preview: "" };
    conversations.unshift(c);
    messages[c.id] = [];
    return c;
  },
  rename_conversation: (a) => {
    const c = conversations.find((x) => x.id === a.id);
    if (c) c.title = a.title;
  },
  delete_conversation: (a) => {
    const i = conversations.findIndex((x) => x.id === a.id);
    if (i >= 0) conversations.splice(i, 1);
  },
  set_conversation_flags: (a) => {
    const c = conversations.find((x) => x.id === a.id);
    if (c) Object.assign(c, { pinned: a.pinned, archived: a.archived });
  },
  get_messages: (a) => structuredClone(messages[a.conversationId] ?? []),
  send_message: (a) => streamChat(a),
  cancel_chat: (a) => {
    cancelled.add(a.conversationId);
  },
  resolve_proposal: (a) => {
    const p = proposalsById[a.proposalId];
    if (p) for (const h of p.hunks) if (a.decisions[h.id]) h.status = a.decisions[h.id];
  },
  search_history: (a) => {
    const ws = words(a.query);
    const out: HistoryHit[] = [];
    for (const c of conversations)
      for (const m of messages[c.id] ?? []) {
        const s = makeSnippet(m.content, ws);
        if (s) out.push({ conversationId: c.id, messageId: m.id, title: c.title, snippet: s, createdAt: m.createdAt, score: 1 });
      }
    return out;
  },
  list_memories: () => structuredClone(memories),
  add_memory: (a) => {
    const m: Memory = { id: memSeq++, text: a.text, createdAt: iso(), source: "user" };
    memories.push(m);
    return m;
  },
  update_memory: (a) => {
    const m = memories.find((x) => x.id === a.id);
    if (m) m.text = a.text;
  },
  delete_memory: (a) => {
    const i = memories.findIndex((x) => x.id === a.id);
    if (i >= 0) memories.splice(i, 1);
  },
  list_glossary: () => structuredClone(glossary),
  upsert_glossary: (a) => {
    let g = glossary.find((x) => x.term.toLowerCase() === String(a.term).toLowerCase());
    if (g) Object.assign(g, { definition: a.definition, aliases: a.aliases });
    else glossary.push((g = { id: glossSeq++, term: a.term, definition: a.definition, aliases: a.aliases, createdAt: iso() }));
    return g;
  },
  delete_glossary: (a) => {
    const i = glossary.findIndex((x) => x.id === a.id);
    if (i >= 0) glossary.splice(i, 1);
  },

  // lang
  install_language_module: async () => { await new Promise((r) => setTimeout(r, 400)); return "et"; },
  list_languages: () =>
    languages.map((l) => ({ ...l, enabled: settings.languages.includes(l.code) })),
  // lang/spell.rs: a tiny fake speller (the real one is Vabamorf). Knows a few typos; words
  // that look English (w, th, c, y, q, x) are unknown, like for the real Estonian speller.
  spell_status: () => ({
    available: VABAMORF && settings.languages.includes("et"),
    enabled: settings.spellCheck,
    languages: VABAMORF && settings.languages.includes("et") ? ["et"] : [],
    reason: !settings.languages.includes("et") ? "languageOff" : VABAMORF ? null : "noModule",
  }),
  spell_check: (a) => {
    const uniq = [...new Set(a.words as string[])].slice(0, 2000);
    return uniq.map((word) => {
      const lower = word.toLowerCase();
      const skip = !/^[\p{L}'’-]{2,}$/u.test(word) || word === word.toUpperCase() || userDict.has(word) || userDict.has(lower);
      const typo = SPELL_TYPOS[lower];
      const english = /w|th|c|y|q|x/i.test(word) && !/[õäöüšž]/i.test(word);
      const ok = skip || (!typo && !english);
      const suggestions = ok || !a.suggest ? [] : typo ?? [];
      return { word, ok, suggestions };
    });
  },
  spell_add_word: (a) => {
    userDict.add(String(a.word).trim());
  },
  spell_remove_word: (a) => {
    userDict.delete(String(a.word).trim());
  },
  spell_dictionary: () => [...userDict].sort(),
  analyze_text: (a) =>
    words(a.text).map((w) => ({ token: w, terms: [w.length > 5 ? w.slice(0, w.length - 2) : w] })),

  // plugins
  "plugin:dialog|open": (a) => {
    const o = a.options ?? {};
    if (o.directory) return o.multiple ? [`${HOME}/Projects`] : `${HOME}/Projects`;
    return o.multiple ? [`${MODELS_DIR}/my-model.gguf`] : "/Users/demo/Downloads/my-model.gguf";
  },
  "plugin:dialog|save": () => null,
  "plugin:dialog|message": (a) => {
    // auto-confirm (a blocking window.confirm would freeze automated browser testing)
    console.info("[devmock] dialog:", a.message);
    const b = a.buttons;
    if (b && typeof b === "object") return (b.OkCancelCustom ?? b.YesNoCancelCustom ?? [b.OkCustom])[0];
    return b === "YesNo" ? "Yes" : "Ok";
  },
  "plugin:opener|open_url": (a) => console.info("[devmock] open url", a.url),
  "plugin:opener|open_path": () => {},
  "plugin:opener|reveal_item_in_dir": () => {},
};

// Test hook: simulate another program changing a file on disk (→ CONFLICT on the next save).
(window as unknown as { __devmock: unknown }).__devmock = {
  touchFile(path: string, text?: string) {
    const n = need(path);
    if (text !== undefined && n.text !== undefined) n.text = text;
    return touch(n);
  },
};

mockWindows("main");
mockIPC(
  async (cmd, payload) => {
    const h = handlers[cmd];
    if (!h) {
      console.warn("[devmock] unhandled command", cmd, payload);
      return err(`Unknown command: ${cmd}`);
    }
    try {
      return await h((payload ?? {}) as Args);
    } catch (e) {
      console.debug("[devmock]", cmd, "failed:", e);
      throw e;
    }
  },
  { shouldMockEvents: true },
);
void openFiles;
console.info("[devmock] browser mock backend active", WITH_MODELS ? "(onboarded)" : NO_MODELS ? "(onboarded, no models)" : "");
