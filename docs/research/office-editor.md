# Full-fidelity Office editing with a small installer: research (2026-12-04)

Goal: keep the installer at about 16 MB and download a full Word/Excel/PowerPoint editor on first use.

## Options
| Option | Download | Fidelity | Runs in our webview offline | License |
|---|---|---|---|---|
| **OnlyOffice editors + x2t in WebAssembly**, modelled on [ranuts/document](https://github.com/ranuts/document) | est. **60–100 MB** trimmed pack (not measured; x2t ≈ 7 MB brotli, each `sdk-all.js` 14–16 MB, fonts are the bulk) | docx/xlsx very good, pptx good (OnlyOffice engine) | Yes, with COOP/COEP headers (cross-origin isolation for wasm threads). Unverified in WKWebView/WebView2: needs a spike | **AGPL-3.0** + OnlyOffice logo clause |
| **eigenpal/docx-js-editor** | small npm package | Word only; edits the docx XML directly; tracked changes | Yes | **Apache-2.0** |
| **SuperDoc** | small npm package | Word only; docx-native, ProseMirror | Yes | AGPL-3.0 or paid |
| ZetaOffice (LibreOffice in WebAssembly) | ~32 MB + 15 MB data (2024 figure) | LibreOffice-level | probably | MPL/MIT |
| LibreOffice headless helper | ~300 MB | conversion/PDF only, no embedded editor | n/a | MPL |
| OnlyOffice Desktop Editors / Document Builder | 266–340 MB / 40–84 MB | separate app / conversion engine | no | AGPL |
| Apryse WebViewer DOCX editor | tens of MB | Word edit; Excel/PPT view only | yes | commercial, quoted (~$1.5k+) |
| Syncfusion, TX Text Control | needs a server-side converter | | no | commercial |

## How the on-demand OnlyOffice pack would work
1. Settings › "Download full Office editor (~80 MB)". The pack is versioned and sha256-checked, and goes into the data folder. The existing resumable downloader handles it.
2. A Tauri custom protocol serves the pack, adding `Cross-Origin-Opener-Policy: same-origin` and `Cross-Origin-Embedder-Policy: require-corp` to every response.
3. The editor runs in an iframe. We pass in the file bytes, and on save x2t produces .docx/.xlsx/.pptx bytes, which Rust writes after taking a version snapshot.
4. The current editors stay as the fallback (no download, or the pack fails to load).

## Risks and decisions
- **Licence (decision for the PO).** AGPL: we must publish the source of the pack and of our changes to it, and keep the logo. Whether our app counts as a "combined work" is a legal question; keeping the pack as a separate optional download that talks only through iframe/postMessage helps. The alternative is an OnlyOffice OEM licence.
- **Technical.** Cross-origin isolation inside WKWebView and WebView2 is unproven. A spike of 1–2 days settles it.
- The chat assistant's proposal/approve flow would need to go through the OnlyOffice API, not our TipTap buffer.

## Recommendation
1. **Now (cheap):** swap the lossy mammoth→TipTap Word path for **eigenpal/docx-js-editor** (Apache-2.0, bundled, tiny). This fixes most Word fidelity complaints without any download.
2. **Optional "full editor" pack:** OnlyOffice WebAssembly, only after the spike passes and the PO signs off on AGPL (or buys OEM).
3. **Exact PDF output if needed:** LibreOffice as an optional downloaded helper.
