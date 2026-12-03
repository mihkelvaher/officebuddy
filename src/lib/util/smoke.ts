// Dev-only: when the backend runs with OFFICEBUDDY_SMOKE=1 (debug build), report the rendered
// page text and collected errors to officebuddy_data/logs/smoke.txt so automation can verify
// the real window (CSP, IPC, rendering) without screen capture.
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
  setTimeout(async () => {
    const report =
      `URL ${location.href}\n--- ERRORS (${errs.length})\n${errs.join("\n")}\n--- TEXT\n` +
      (document.body?.innerText ?? "(no body)");
    await invoke("smoke_report", { report });
  }, 6000);
}
