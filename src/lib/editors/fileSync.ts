// Save-conflict and size-limit helpers shared by the editors.
// Backend errors: "CONFLICT: …" when the file changed on disk since expectedMtime, "TOO_LARGE: …" when a file
// is too big to open.
import { listDir } from "$lib/api";
import { ui, errText } from "$lib/stores/ui.svelte";
import { dirname } from "$lib/workbench/paths";
import { t } from "$lib/i18n";

export const isConflict = (e: unknown) => /^(?:\w*Error:\s*)?CONFLICT:/.test(errText(e).trim());
export const isTooLarge = (e: unknown) => /^(?:\w*Error:\s*)?TOO_LARGE:/.test(errText(e ?? "").trim());

/** Modification time (unix ms) of a file from its folder listing; null if it can't be found. */
export async function fileMtime(path: string): Promise<number | null> {
  try {
    const entries = await listDir(dirname(path), true);
    const norm = (p: string) => p.replace(/\\/g, "/");
    const e = entries.find((x) => norm(x.path) === norm(path));
    return e && !e.isDir ? e.mtime : null;
  } catch {
    return null;
  }
}

export type SaveResult = { ok: true; mtime: number } | { ok: false; reload: boolean };

/**
 * Write with an mtime check. `write(expected)` must pass `expected` as expectedMtime to the backend.
 * On CONFLICT asks: Keep my version (overwrite) / Reload from disk / Cancel.
 * Errors the caller handles with another save method can be rethrown. All others are shown here.
 */
export async function saveChecked(
  name: string,
  expectedMtime: number | null,
  write: (expected: number | null) => Promise<number>,
  rethrow?: (error: unknown) => boolean,
): Promise<SaveResult> {
  try {
    return { ok: true, mtime: await write(expectedMtime) };
  } catch (e) {
    if (rethrow?.(e)) throw e;
    if (!isConflict(e)) {
      ui.error(t("editor.err.save"), e);
      return { ok: false, reload: false };
    }
  }
  const r = await ui.choose(t("editor.conflict.title", { name }), t("editor.conflict.text"), [
    { id: "cancel", label: t("common.cancel") },
    { id: "reload", label: t("editor.conflict.reload") },
    { id: "keep", label: t("editor.conflict.keep") },
  ]);
  if (r === "reload") return { ok: false, reload: true };
  if (r !== "keep") return { ok: false, reload: false };
  try {
    return { ok: true, mtime: await write(null) };
  } catch (e) {
    if (rethrow?.(e)) throw e;
    ui.error(t("editor.err.save"), e);
    return { ok: false, reload: false };
  }
}
