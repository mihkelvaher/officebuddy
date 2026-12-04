// Fonts for the Word editor's layout.
//
// 1. Bundled open-licensed stand-ins with Word's character widths (@docx-editor.dev/fonts:
//    Calibri → Carlito, Cambria → Caladea, Arial/Times/Courier → Liberation, …).
// 2. Microsoft's Aptos (the Office default since 2023) cannot be bundled (© Microsoft). If the
//    user has it installed (Microsoft offers a free download), the backend serves the installed
//    faces; otherwise Aptos families map to the stand-in older Word uses: Calibri (Carlito),
//    Aptos Serif → Cambria, Aptos Mono → Courier New.
import { invoke } from "@tauri-apps/api/core";
import {
  createFontSource,
  defineFontResolver,
  type FontResolutionRequest,
} from "@docx-editor.dev/core";
import { packagedFonts } from "@docx-editor.dev/fonts";

interface SystemFace {
  id: number;
  family: string;
  weight: number;
  italic: boolean;
}

type Face = { family: string; weight: number; style: "normal" | "italic" };

const isAptos = (f: string) => /^aptos\b/i.test(f.trim());

/** Stand-in family for an Aptos family that is not installed. */
export function aptosFallback(family: string): string {
  const f = family.toLowerCase();
  if (f.includes("mono")) return "Courier New";
  if (f.includes("serif") || f.includes("slab")) return "Cambria";
  return "Calibri";
}

const FOUR: Omit<Face, "family">[] = [
  { weight: 400, style: "normal" },
  { weight: 700, style: "normal" },
  { weight: 400, style: "italic" },
  { weight: 700, style: "italic" },
];

/** Installed face bytes, cached for all tabs (by backend id). */
const bytesCache = new Map<number, Promise<Uint8Array | null>>();
function faceBytes(id: number): Promise<Uint8Array | null> {
  let p = bytesCache.get(id);
  if (!p) {
    p = invoke<ArrayBuffer>("read_system_font", { id })
      .then((b) => new Uint8Array(b))
      .catch((e) => {
        console.warn("system font", e);
        return null;
      });
    bytesCache.set(id, p);
  }
  return p;
}

let resolver: ReturnType<typeof makeResolver> | null = null;
/** One resolver for all Word tabs, so loaded faces are shared. */
export function docxFonts() {
  return (resolver ??= makeResolver());
}

function makeResolver() {
  const packaged = packagedFonts();
  return defineFontResolver(async (req: FontResolutionRequest) => {
    const aptos = req.families.filter(isAptos);
    let installed: SystemFace[] = [];
    if (aptos.length) {
      installed = await invoke<SystemFace[]>("system_font_faces", { families: aptos }).catch(() => []);
    }
    const have = new Set(installed.map((f) => f.family.toLowerCase()));
    const missing = aptos.filter((f) => !have.has(f.toLowerCase()));

    // Faces asked for, per missing Aptos family (all four when the engine gives no list).
    const asked = (family: string): Face[] => {
      const fs = req.faces?.filter((f) => f.family.toLowerCase() === family.toLowerCase());
      return fs?.length ? fs.map((f) => ({ family, weight: f.weight, style: f.style })) : FOUR.map((f) => ({ family, ...f }));
    };
    const substitutions = missing.flatMap((family) =>
      asked(family).map((from) => ({ from, to: { ...from, family: aptosFallback(family), weight: from.weight >= 600 ? 700 : 400 } })),
    );
    // Ask the bundled pack for the stand-ins too.
    const extraFamilies = [...new Set(missing.map(aptosFallback))].filter((f) => !req.families.includes(f));
    const extraFaces = substitutions.map((s) => s.to);
    const base = await packaged({
      ...req,
      families: [...req.families, ...extraFamilies],
      faces: req.faces ? [...req.faces, ...extraFaces] : undefined,
    });

    const sources = [];
    for (const f of installed) {
      const bytes = await faceBytes(f.id);
      if (!bytes) continue;
      const r = createFontSource(bytes, { family: f.family, weight: f.weight, style: f.italic ? "italic" : "normal" });
      if ("source" in r) sources.push(r.source);
      else console.warn("system font rejected", f.family, r.failure);
    }
    if (!sources.length && !substitutions.length) return base;
    return {
      ...base,
      supportedFamilies: [...(base?.supportedFamilies ?? []), ...aptos],
      sources: [...(base?.sources ?? []), ...sources],
      substitutions: [...(base?.substitutions ?? []), ...substitutions],
    };
  });
}
