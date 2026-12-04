// Dev-only: when the backend runs with OFFICEBUDDY_SMOKE=1 (debug build), report the rendered
// page text and collected errors to officebuddy_data/logs/smoke.txt so automation can verify
// the real window (CSP, IPC, rendering) without screen capture.
// With OFFICEBUDDY_SMOKE_OPEN=<file> it also opens that file, makes one edit through the
// editor's applyEdit (OFFICEBUDDY_SMOKE_EDIT is not needed: the first sentence's last word gets
// " (smoke)" appended), saves it and reports each step.
// Run it with the window's background throttling off, or WebKit pauses the page while the
// window is behind other windows:
//   OFFICEBUDDY_SMOKE=1 OFFICEBUDDY_SMOKE_OPEN=<file> npm run tauri dev -- --config src-tauri/tauri.smoke.conf.json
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
  let reported = false;
  const report = async () => {
    if (reported) return;
    reported = true;
    const text =
      `URL ${location.href}\n--- STEPS\n${steps.join("\n")}\n--- ERRORS (${errs.length})\n${errs.join("\n")}\n--- TEXT\n` +
      (document.body?.innerText ?? "(no body)");
    await invoke("smoke_report", { report: text });
  };
  // Always report, even if a step hangs.
  setTimeout(() => {
    steps.push("(timed out waiting for steps)");
    report();
  }, 25_000);
  const openPath = await invoke<string | null>("smoke_open_path").catch(() => null);
  if (openPath) {
    try {
      await new Promise((r) => setTimeout(r, 1500));
      const { workspace } = await import("$lib/stores/workspace.svelte");
      const t0 = performance.now();
      steps.push("opening…");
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
        steps.push("saving…");
        if (inst.save) steps.push(`save: ${await inst.save()}`);
        const pages = document.querySelectorAll("[class*='page']").length;
        const loaded = performance
          .getEntriesByType("resource")
          .map((e) => e.name.split("/").pop() ?? "")
          .filter((n) => /\.(ttf|otf|woff2?|wasm)(\?|$)/.test(n));
        steps.push(`fonts/wasm fetched: ${loaded.join(", ") || "none"}`);
        const classes = new Map<string, number>();
        document.querySelectorAll(".docx [class]").forEach((el) => {
          for (const c of el.classList) if (/page/i.test(c)) classes.set(c, (classes.get(c) ?? 0) + 1);
        });
        steps.push(`page classes: ${[...classes].map(([c, n]) => `${c}×${n}`).join(", ")}`);
        try {
          await new Promise((r) => setTimeout(r, 2500));
          const st = await invoke("spell_status").catch((e) => String(e));
          const hl: string[] = [];
          const reg = (CSS as any).highlights as Map<string, any> | undefined;
          reg?.forEach((h: any, name: string) => hl.push(`${name}[${[...h].map((r: Range) => r.toString()).join("|")}]`));
          const marks = document.querySelectorAll(".docx-text-highlight").length;
          let menu = "";
          reg?.forEach((h: any) => {
            for (const r of h as Iterable<Range>) {
              if (menu || r.toString() !== "eelarvt") continue;
              const b = r.getBoundingClientRect();
              const target = document.elementFromPoint(b.x + b.width / 2, b.y + b.height / 2);
              target?.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true, cancelable: true, clientX: b.x + b.width / 2, clientY: b.y + b.height / 2, button: 2 }));
              menu = "sent";
            }
          });
          if (menu) {
            await new Promise((r) => setTimeout(r, 1200));
            const m = document.querySelector<HTMLElement>("[role='menu']");
            menu = m ? m.innerText.replace(/\s+/g, " / ") : "no [role=menu]";
            document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
          }
          steps.push(`spell menu: ${menu}`);
          steps.push(`spelling: status=${JSON.stringify(st)} highlights=${hl.join(" ") || "none"} markEls=${marks} api=${!!reg}`);
        } catch (e) {
          steps.push(`spelling EXCEPTION: ${e}`);
        }
        try {
          const { preparePrint } = await import("$lib/editors/docxPrint");
          const ed = (window as any).__obDocxEditor;
          const hostEl = document.querySelector<HTMLElement>(".docx .host, .docx [data-docx-host]") ?? document.querySelector<HTMLElement>(".docx");
          if (ed && hostEl) {
            const root = preparePrint(ed, hostEl, "smoke.docx");
            const pagesEls = root.querySelectorAll<HTMLElement>(".docx-page");
            const first = pagesEls[0];
            const cs = first ? getComputedStyle(first) : null;
            const span = root.querySelector<HTMLElement>("[style*='font-family']");
            const fams = new Set<string>();
            (document.fonts as unknown as Iterable<FontFace>)[Symbol.iterator] && [...(document.fonts as unknown as Iterable<FontFace>)].forEach((f) => fams.add(`${f.family}:${f.status}`));
            steps.push(`document.fonts: ${[...fams].slice(0, 12).join(", ")}; @page: ${document.querySelector("style[data-ob-print]")?.textContent}`);
            // Apply the @media print rules on screen to measure the printed flow.
            const printCss: string[] = [];
            for (const sheet of document.styleSheets) {
              try {
                for (const r of sheet.cssRules) if (r instanceof CSSMediaRule && r.media.mediaText.includes("print")) for (const x of r.cssRules) printCss.push(x.cssText);
              } catch {
                /* cross-origin sheet */
              }
            }
            const sim = document.createElement("style");
            sim.textContent = printCss.join("\n");
            document.head.appendChild(sim);
            const tops = [...pagesEls].map((p) => Math.round(p.getBoundingClientRect().top));
            const r0 = pagesEls[0]?.getBoundingClientRect();
            const hiddenApp = [...document.body.children].filter((c) => !c.classList.contains("ob-print-root") && getComputedStyle(c).display !== "none").length;
            steps.push(`print flow: rules=${printCss.length} page0=${Math.round(r0?.width ?? 0)}x${Math.round(r0?.height ?? 0)} tops=${tops.slice(0, 4).join(",")}…${tops.at(-1)} visibleOther=${hiddenApp} pos=${pagesEls[0] && getComputedStyle(pagesEls[0]).position}`);
            sim.remove();
            steps.push(`print: pages=${pagesEls.length} size=${first?.offsetWidth}x${first?.offsetHeight} position=${cs?.position} top=${cs?.top} lastPara=${root.textContent?.includes("VIIMANE LÕIK")} font=${span?.style.fontFamily} parentPos=${getComputedStyle(root.firstElementChild as Element).position} rootH=${root.offsetHeight}`);
          } else steps.push("print: no editor handle");
        } catch (e) {
          steps.push(`print EXCEPTION: ${(e as Error)?.stack ?? e}`);
        }
        steps.push(`elements with 'page' class: ${pages}`);
      }
    } catch (e) {
      steps.push(`EXCEPTION: ${(e as Error)?.stack ?? e}`);
    }
  }
  setTimeout(report, openPath ? 4000 : 6000);
}
