// Print a Word document, or save it as PDF, through the system print dialog (both Mac and
// Windows offer "Save as PDF" there). The editor only builds the pages near the viewport, so
// for printing every page is painted from the engine's layout into a print-only container,
// with the same fonts the editor registered. Free engine only: eigenpal's PDF converter is
// part of the paid Pro package.
import { invoke } from "@tauri-apps/api/core";
import type { DocxEditorInstance } from "@docx-editor.dev/core";
import { paintSemanticLayout } from "@docx-editor.dev/core/output";

const ROOT_CLASS = "ob-print-root";

/** Font aliases the editor registered (declared family → private face name), read from its painted text. */
export function fontAliases(scope: ParentNode): Map<string, string> {
  const map = new Map<string, string>();
  scope.querySelectorAll<HTMLElement>("[style*='font-family']").forEach((el) => {
    const fams = el.style.fontFamily
      .split(",")
      .map((f) => f.trim().replace(/^["']|["']$/g, ""))
      .filter(Boolean);
    if (fams.length >= 2 && fams[0] !== fams[1] && !map.has(fams[1].toLowerCase())) map.set(fams[1].toLowerCase(), fams[0]);
  });
  return map;
}

function cleanup() {
  document.querySelectorAll(`.${ROOT_CLASS}, style[data-ob-print]`).forEach((n) => n.remove());
  document.body.classList.remove("ob-printing");
}

/** Paint all pages into a print container. Returns the container (for tests / smoke checks). */
export function preparePrint(editor: DocxEditorInstance, editorHost: HTMLElement, title: string): HTMLElement {
  cleanup();
  const surface = (editor as unknown as { surface?: { layout(): unknown } | null }).surface;
  if (!surface) throw new Error("The document is not ready yet.");
  const layout = surface.layout() as Parameters<typeof paintSemanticLayout>[1];
  const aliases = fontAliases(editorHost);
  const root = document.createElement("div");
  root.className = ROOT_CLASS;
  // Visible but off-screen while painting and measuring (hidden by CSS otherwise).
  root.style.cssText = "display:block;position:fixed;left:-100000px;top:0;";
  root.setAttribute("aria-hidden", "true");
  root.dataset.title = title;
  document.body.appendChild(root);
  paintSemanticLayout(root, layout, {
    // The layout is in points; 96/72 paints a point as a CSS point, i.e. true paper size.
    scale: 96 / 72,
    ariaHidden: true,
    fontAlias: (family) => aliases.get(family.toLowerCase()),
  });
  // Paper size from the first painted page; a document with mixed page sizes prints on the
  // first page's size.
  const first = root.querySelector<HTMLElement>(".docx-page");
  const w = Math.ceil(first?.getBoundingClientRect().width || 794);
  const h = Math.ceil(first?.getBoundingClientRect().height || 1123);
  root.style.cssText = "";
  const style = document.createElement("style");
  style.dataset.obPrint = "";
  style.textContent = `@page { size: ${w}px ${h}px; margin: 0; }`;
  document.head.appendChild(style);
  document.body.classList.add("ob-printing");
  return root;
}

/** Open the system print dialog for the document; the print container is removed afterwards. */
export async function printDocx(editor: DocxEditorInstance, editorHost: HTMLElement, title: string): Promise<void> {
  const prevTitle = document.title;
  try {
    preparePrint(editor, editorHost, title);
    // The PDF file name in "Save as PDF" defaults to the page title.
    document.title = title.replace(/\.docx?$/i, "");
    // Let fonts and images in the painted pages settle before the dialog snapshots them.
    await document.fonts.ready;
    await new Promise((r) => requestAnimationFrame(() => requestAnimationFrame(r)));
    await invoke("print_window");
  } catch (e) {
    cleanup();
    throw e;
  } finally {
    // The print-only pages are invisible on screen, so they can stay until the dialog is done
    // (macOS shows it as a sheet and returns at once); the next print also clears them.
    const finish = () => {
      window.removeEventListener("afterprint", finish);
      cleanup();
      document.title = prevTitle;
    };
    window.addEventListener("afterprint", finish);
    setTimeout(() => {
      if (document.title !== prevTitle) document.title = prevTitle;
    }, 5000);
    setTimeout(finish, 10 * 60_000);
  }
}
