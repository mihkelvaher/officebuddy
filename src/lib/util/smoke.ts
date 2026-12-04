// Dev-only: when the backend runs with OFFICEBUDDY_SMOKE=1 (debug build), report the rendered
// page text and collected errors to officebuddy_data/logs/smoke.txt so automation can verify
// the real window (CSP, IPC, rendering) without screen capture.
// With OFFICEBUDDY_SMOKE_OPEN=<file> it also opens that file, makes one edit through the
// editor's applyEdit (OFFICEBUDDY_SMOKE_EDIT is not needed: the first sentence's last word gets
// " (smoke)" appended), saves it and reports each step.
import { invoke } from "@tauri-apps/api/core";

export async function runSmoke(): Promise<void> {
  if (!import.meta.env.DEV) return;
  let enabled = false;
  try {
    enabled = await invoke<boolean>("smoke_enabled");
  } catch {
    return;
  }
  if (!enabled) return;
  const errs: string[] = ((window as any).__obSmokeErrors as string[]) ?? ["(init script missing)"];
  const steps: string[] = [];
  const openPath = await invoke<string | null>("smoke_open_path").catch(() => null);
  if (openPath) {
    try {
      await new Promise((r) => setTimeout(r, 1500));
      const { workspace } = await import("$lib/stores/workspace.svelte");
      const t0 = performance.now();
      await workspace.openFile(openPath, null, false);
      let inst = workspace.instanceFor(openPath);
      for (let i = 0; !inst && i < 100; i++) {
        await new Promise((r) => setTimeout(r, 100));
        inst = workspace.instanceFor(openPath);
      }
      steps.push(`open: ${inst ? "ok" : "NO INSTANCE"} in ${Math.round(performance.now() - t0)} ms`);
      if (inst) {
        const text = String(await inst.getText());
        steps.push(`text: ${JSON.stringify(text.slice(0, 400))}`);
        const m = /([^\s.]+)\./.exec(text);
        if (m && inst.applyEdit) {
          const ok = inst.applyEdit(m[0], `${m[1]} (smoke).`);
          steps.push(`applyEdit ${JSON.stringify(m[0])}: ${ok}`);
          await new Promise((r) => setTimeout(r, 500));
          steps.push(`text after: ${JSON.stringify(String(await inst.getText()).slice(0, 400))}`);
        }
        if (inst.save) steps.push(`save: ${await inst.save()}`);
        const pages = document.querySelectorAll("[class*='page']").length;
        const loaded = performance
          .getEntriesByType("resource")
          .map((e) => e.name.split("/").pop() ?? "")
          .filter((n) => /\.(ttf|otf|woff2?|wasm)(\?|$)/.test(n));
        steps.push(`fonts/wasm fetched: ${loaded.join(", ") || "none"}`);
        steps.push(`elements with 'page' class: ${pages}`);
      }
    } catch (e) {
      steps.push(`EXCEPTION: ${(e as Error)?.stack ?? e}`);
    }
  }
  setTimeout(async () => {
    const report =
      `URL ${location.href}\n--- STEPS\n${steps.join("\n")}\n--- ERRORS (${errs.length})\n${errs.join("\n")}\n--- TEXT\n` +
      (document.body?.innerText ?? "(no body)");
    await invoke("smoke_report", { report });
  }, openPath ? 4000 : 6000);
}
