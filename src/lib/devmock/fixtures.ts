// Dev-only fake data for the browser mock backend (see ./index.ts). Never shipped.
import type { CatalogModel, Hardware, LanguageInfo, Slide, Workbook } from "$lib/api";

export const HOME = "/Users/demo/Documents";

export interface FsNode {
  isDir: boolean;
  /** text content for text-like files; binary kinds are generated on demand */
  text?: string;
  /** generator kind for binary files */
  bin?: "docx" | "pdf" | "png" | "xlsx" | "pptx";
  /** paragraphs for docx/pdf generation and searching */
  paras?: string[];
  workbook?: Workbook;
  slides?: Slide[];
  /** what an image file shows (mock image search) */
  caption?: string;
  /** pictures inside a docx/pptx: zip entry + what it shows (mock image search) */
  pictures?: { entry: string; caption: string }[];
  mtime: number;
  size?: number;
}

const now = Date.now();
const day = 86_400_000;

const meetingNotes = `# Weekly meeting notes

**Date:** 2 December 2026
**Present:** Mari, Jaan, Kadri, Peter

## Agenda

1. Budget review for Q1
2. New office lease
3. Client feedback from Acme

## Decisions

- The marketing budget stays at **12 000 €** for Q1.
- Kadri will contact the landlord about the new lease before Friday.
- We send the Acme proposal by 10 December.

## Action items

| Who | What | When |
| --- | --- | --- |
| Mari | Update the budget spreadsheet | 5 Dec |
| Jaan | Draft the Acme proposal | 8 Dec |
| Kadri | Call the landlord | 4 Dec |

> Next meeting: Wednesday at 10:00 in the small room.
`;

const q3Summary = `# Q3 summary

Sales grew by **14%** compared to Q2. The strongest month was September.

## Highlights

- 3 new clients signed (Acme, Nordlight, Tallinna Pagar)
- Customer satisfaction 4.6 / 5
- Support response time down to 3 hours

## Risks

The office lease ends in March and the new contract is not signed yet.
`;

const vacation = `# Vacation ideas

- Saaremaa in July — rent a cottage near Kuressaare
- Lapland in February — northern lights
- Lisbon long weekend — cheap flights in November

Packing list: rain jacket, walking shoes, power bank.
`;

const todo = `# To do

- [ ] Send invoice to Nordlight
- [ ] Renew car insurance
- [x] Book dentist appointment
- [ ] Ask Peter about the projector
`;

const readme = `# Projects

This folder holds the presentation for the spring conference and loose notes.

The conference is on **14 April 2027** in Tartu.
`;

const recipes = `Grandma's apple cake

200 g flour
150 g sugar
3 eggs
4 apples
1 tsp cinnamon

Bake at 180 °C for 40 minutes.

Kartulisalat (potato salad)
6 potatoes, 3 eggs, 2 pickles, 1 apple, sour cream, salt.
`;

const projNotes = `Conference talk ideas
- How small offices can use local AI safely
- Demo: search across Word, Excel and PDF files
- Keep it under 20 minutes
`;

const clientsCsv = `Name,Contact,Email,City,Since
Acme OÜ,Jaan Tamm,jaan@acme.ee,Tallinn,2021
Nordlight AS,Liis Kask,liis@nordlight.ee,Tartu,2023
Tallinna Pagar,Peeter Mets,peeter@pagar.ee,Tallinn,2026
Rannakivi OÜ,Anu Saar,anu@rannakivi.ee,Pärnu,2019
`;

const salesCsv = `Month,Revenue,Costs,Profit
July,41200,30100,11100
August,38900,29800,9100
September,47300,31200,16100
`;

const budget: Workbook = {
  sheets: [
    {
      name: "Q1",
      rows: [
        ["Category", "January", "February", "March", "Total"],
        ["Marketing", 4000, 4000, 4000, 12000],
        ["Rent", 2500, 2500, 2500, 7500],
        ["Salaries", 21000, 21000, 21500, 63500],
        ["Software", 600, 600, 650, 1850],
        ["Travel", 300, 1200, 400, 1900],
        ["Total", 28400, 29300, 29050, 86750],
      ],
      formulas: { E2: "SUM(B2:D2)", E3: "SUM(B3:D3)", E4: "SUM(B4:D4)", E5: "SUM(B5:D5)", E6: "SUM(B6:D6)", B7: "SUM(B2:B6)", C7: "SUM(C2:C6)", D7: "SUM(D2:D6)", E7: "SUM(E2:E6)" },
    },
    {
      name: "Notes",
      rows: [["Note"], ["Marketing budget agreed in the weekly meeting."], ["Travel in February: trade fair in Riga."]],
      formulas: {},
    },
  ],
};

const slides: Slide[] = [
  { index: 1, title: "Local AI for small offices", text: "Spring conference 2027\nTartu, 14 April", notes: "Welcome everyone, introduce myself." },
  { index: 2, title: "Why local?", text: "Your files never leave the computer\nWorks offline\nNo monthly fees", notes: "" },
  { index: 3, title: "Demo", text: "Search by meaning across Word, Excel and PDF\nAsk the assistant to fix a document", notes: "Show the budget spreadsheet." },
];

export const PROJECT_PLAN = [
  "Project plan: new customer portal",
  "Goal: give clients one place to see invoices, contracts and support tickets.",
  "Timeline: design in January, build in February and March, launch on 1 April 2027.",
  "Budget: 18 000 € including hosting for the first year.",
  "Risks: the contract with Acme must be signed before development starts.",
];
/** Estonian text with a few typos (spell-check demo; the mock speller knows these typos). */
export const MEETING_ET = [
  "Koosoleku protokoll",
  "Koosolekl arutati järgmise aasta eelarvet ja uue kontori üürilepingut.",
  "Otsustati, et raamatupidamisaruanne esitatakse hiljemalt märtsi lõpuks. Krijutatud otsus saadetakse kõigile osalejatele e-postiga.",
  "Tanan kõiki osalejaid! Järgmine koosolek toimub Tallinnas.",
  "The English summary of this meeting will be shared with our partners next week.",
];
const ESTONIAN_NOTES = `# Märkmed

Homme tuleb helistada raamatupidajale ja kokuleppida uus tähtaeg.
Arved on kaustas \`Arved/2026\` ja link on https://www.example.ee/arved.

Ostunimekiri: piim, leib, kohv, õunad.

This line is English and should not be underlined at all.
`;
const Q3_REPORT = [
  "Q3 report",
  "Revenue in the third quarter was 127 400 €, an increase of 14% from the previous quarter.",
  "The best month was September with 47 300 € in revenue.",
  "We signed three new clients: Acme, Nordlight and Tallinna Pagar.",
];
const CONTRACT = [
  "Service agreement between Acme OÜ and Demo Office OÜ",
  "1. The provider delivers bookkeeping services every month.",
  "2. The monthly fee is 850 € plus VAT, invoiced on the first working day.",
  "3. Either party may end the agreement with 60 days notice.",
  "4. The agreement is valid from 1 January 2027.",
];

const linksTest = `# Links test

Remote image (must be blocked): ![tracker](https://example.com/pixel.png?secret=1)

Inline data image (allowed): ![dot](data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==)

<img src="x" onerror="alert('xss')"> <span style="color:red" onclick="alert(1)">styled span</span>

<svg><circle r="5"/></svg><iframe src="https://example.com"></iframe><form action="https://example.com"><input name="q"></form>

- [Web link](https://example.com/page)
- [File link](/Users/demo/Documents/Work/Meeting%20notes.md)
- [Relative link](notes.txt)
- [Script link](javascript:alert(1))
- [Mail link](mailto:someone@example.com)
`;

export function buildFs(): Map<string, FsNode> {
  const fs = new Map<string, FsNode>();
  const dir = (p: string, age = 30) => fs.set(p, { isDir: true, mtime: now - age * day });
  const file = (p: string, n: Omit<FsNode, "isDir" | "mtime">, age = 3) => fs.set(p, { isDir: false, mtime: now - age * day, ...n });

  dir("/Users/demo", 400);
  dir(HOME, 200);
  dir(`${HOME}/Work`);
  dir(`${HOME}/Work/Reports`, 20);
  dir(`${HOME}/Personal`, 60);
  dir(`${HOME}/Projects`, 10);
  dir(`${HOME}/Projects/Old drafts`, 90);

  file(`${HOME}/Work/Meeting notes.md`, { text: meetingNotes }, 1);
  file(`${HOME}/Work/Budget 2026.xlsx`, { bin: "xlsx", workbook: budget, size: 18_432 }, 2);
  file(`${HOME}/Work/Project plan.docx`, { bin: "docx", paras: PROJECT_PLAN, size: 24_870, pictures: [{ entry: "word/media/image1.png", caption: "timeline chart diagram of project milestones graph" }] }, 5);
  file(`${HOME}/Work/Contract - Acme.pdf`, { bin: "pdf", paras: CONTRACT, size: 81_220 }, 12);
  file(`${HOME}/Work/clients.csv`, { text: clientsCsv }, 4);
  file(`${HOME}/Work/Koosoleku protokoll.docx`, { bin: "docx", paras: MEETING_ET, size: 14_200 }, 3);
  file(`${HOME}/Work/Märkmed.md`, { text: ESTONIAN_NOTES }, 3);
  file(`${HOME}/Work/Reports/Q3 report.docx`, { bin: "docx", paras: Q3_REPORT, size: 31_004 }, 40);
  file(`${HOME}/Work/Reports/Q3 summary.md`, { text: q3Summary }, 38);
  file(`${HOME}/Work/Reports/sales.csv`, { text: salesCsv }, 38);
  file(`${HOME}/Personal/Recipes.txt`, { text: recipes }, 70);
  file(`${HOME}/Personal/Vacation ideas.md`, { text: vacation }, 15);
  file(`${HOME}/Personal/Sunset.png`, { bin: "png", size: 2_402_112, caption: "sunset over the sea evening sky sun beach photo päikeseloojang meri rand" }, 100);
  file(`${HOME}/Projects/README.md`, { text: readme }, 9);
  file(`${HOME}/Projects/Conference talk.pptx`, { bin: "pptx", slides, size: 1_240_000 }, 9);
  file(`${HOME}/Projects/notes.txt`, { text: projNotes }, 8);
  // security / edge-case fixtures (sanitizer, link handling, TOO_LARGE)
  file(`${HOME}/Projects/Links test.md`, { text: linksTest }, 2);
  file(`${HOME}/Projects/Huge export.csv`, { text: "", size: 300_000_000 }, 6);
  file(`${HOME}/Projects/Old drafts/draft 1.txt`, { text: "First draft of the talk.\n" }, 90);
  file(`${HOME}/To do.md`, { text: todo }, 0);
  file(`${HOME}/.DS_Store`, { text: "" }, 0);
  return fs;
}

/** Plain text of a file for search / assistant. */
export function plainText(n: FsNode): string {
  if (n.text !== undefined) return n.text;
  if (n.paras) return n.paras.join("\n\n");
  if (n.workbook) return n.workbook.sheets.map((s) => s.rows.map((r) => r.join("\t")).join("\n")).join("\n");
  if (n.slides) return n.slides.map((s) => `${s.title}\n${s.text}`).join("\n");
  return "";
}

export const HARDWARE: Hardware = {
  os: "macos",
  arch: "aarch64",
  cpuName: "Apple M2",
  cores: 8,
  ramGb: 16,
  freeRamGb: 7.4,
  gpu: "Apple M2 (Metal)",
  gpus: [{ name: "Apple GPU (Metal)", vendor: "apple", vramMb: null, driverVersion: null, cudaVersion: null, computeCap: null }],
  acceleration: "metal",
  freeDiskGb: 182,
  summary: "Apple Silicon, accelerated with Metal · 16 GB memory",
};

// Mirrors src-tauri/src/llm/catalog.rs (fit/recommended are what the backend computes for HARDWARE).
export const CATALOG: CatalogModel[] = [
  {
    id: "gemma-4-e2b-qat-q4",
    role: "chat",
    name: "Gemma 4 E2B (small, fast)",
    nameEt: "Gemma 4 E2B (väike ja kiire)",
    description: "Google's small assistant model. Quick answers, works on most laptops (8 GB memory is enough).",
    descriptionEt: "Vastab kiiresti ja sobib enamikule sülearvutitele. Piisab 8 GB mälust.",
    repo: "unsloth/gemma-4-E2B-it-qat-GGUF",
    file: "gemma-4-E2B-it-qat-UD-Q4_K_XL.gguf",
    sizeBytes: 2_620_000_000,
    sha256: null,
    fit: "great",
    fitLabel: "Runs well on this computer",
    recommended: true,
    installed: false,
    mmproj: null,
  },
  {
    id: "gemma-4-e4b-q4",
    role: "chat",
    name: "Gemma 4 E4B (smarter)",
    nameEt: "Gemma 4 E4B (nutikam abiline)",
    description: "Larger version: better answers and writing, but slower. Needs 16 GB memory.",
    descriptionEt: "Annab põhjalikumaid vastuseid ja aitab tekste kirjutada. Vastamine võtab veidi kauem aega. Vajab 16 GB mälu.",
    repo: "unsloth/gemma-4-E4B-it-GGUF",
    file: "gemma-4-E4B-it-Q4_K_M.gguf",
    sizeBytes: 4_980_000_000,
    sha256: null,
    fit: "ok",
    fitLabel: "Works, a little slower",
    recommended: false,
    installed: false,
    mmproj: null,
  },
  {
    id: "embeddinggemma-2-q8",
    role: "embed",
    name: "EmbeddingGemma 2 (search by meaning)",
    nameEt: "Dokumendiotsing tähenduse järgi",
    description: "Lets search find documents by meaning, not just exact words. Small download.",
    descriptionEt: "Leiab dokumendi ka siis, kui kasutad otsingus teisi sõnu. Allalaaditav fail on väike.",
    repo: "ggml-org/embeddinggemma-2-GGUF",
    file: "embeddinggemma-2-Q8_0.gguf",
    sizeBytes: 309_855_456,
    sha256: "2188ac1deca4b77dffefd603c2776a9d76d9d74ec01841392982ebb840b09135",
    fit: "great",
    fitLabel: "Runs well on this computer",
    recommended: true,
    installed: false,
    mmproj: { file: "mmproj-embeddinggemma-2-Q8_0.gguf", sizeBytes: 554_821_056, sha256: null, installed: false },
  },
  {
    id: "embeddinggemma-2-q4-lite",
    role: "embed",
    name: "EmbeddingGemma 2 Lite",
    nameEt: "Dokumendiotsing väiksema mäluga arvutile",
    description: "Even smaller meaning-search model for computers with little memory. Slightly less accurate.",
    descriptionEt: "Otsib dokumente tähenduse järgi ja sobib väiksema mäluga arvutile. Otsingutulemused võivad olla veidi vähem täpsed.",
    repo: "unsloth/embeddinggemma-2-GGUF",
    file: "embeddinggemma-2-UD-Q4_K_XL.gguf",
    sizeBytes: 176_000_000,
    sha256: null,
    fit: "great",
    fitLabel: "Runs well on this computer",
    recommended: false,
    installed: false,
    mmproj: null,
  },
];

export const LANGUAGES: LanguageInfo[] = [
  { code: "en", name: "English", description: "Finds different word forms (report, reports, reporting).", enabled: true, quality: "basic", available: true },
  { code: "et", name: "Estonian", description: "Finds Estonian words with related endings, like “majad” and “majas”.", enabled: true, quality: "basic", available: true },
];
/** The Vabamorf plugin (officebuddy_data/modules/et) replaces the built-in Estonian module when installed. */
export const LANGUAGE_ET_FULL: LanguageInfo = {
  code: "et",
  name: "Estonian (Vabamorf)",
  description: "Finds Estonian words by their dictionary form (lemma) and compound parts, like “koosolekul” → “koosolek”.",
  enabled: true,
  quality: "full",
  available: true,
};
