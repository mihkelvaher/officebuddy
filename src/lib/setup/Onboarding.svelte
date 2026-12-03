<script lang="ts">
  import { onMount } from "svelte";
  import { addIndexRoot, estimateFolder } from "$lib/api";
  import { models } from "./models.svelte";
  import { settingsStore } from "$lib/settings/settings.svelte";
  import { indexing } from "$lib/settings/indexing.svelte";
  import { i18n, t, tn, basename, formatDuration, formatBytes } from "$lib/i18n";
  import { friendlyError, hardwareText, pickFolders } from "$lib/settings/ui";
  import RuntimeCard from "./RuntimeCard.svelte";
  import ModelRoleCard from "./ModelRoleCard.svelte";
  import Icon from "$lib/chat/Icon.svelte";

  let { onDone }: { onDone: () => void } = $props();

  const steps = ["welcome", "computer", "assistant", "folders", "done"] as const;
  type Step = (typeof steps)[number];
  let step = $state<Step>("welcome");
  const index = $derived(steps.indexOf(step));

  interface FolderPick {
    path: string;
    files: number | null;
    bytes: number | null;
    seconds: number | null;
    state: "estimating" | "ready" | "added" | "error";
    error?: string;
  }
  let folders = $state<FolderPick[]>([]);
  let addingFolders = $state(false);
  let skippedRoles = $state<Record<string, boolean>>({});
  let finishing = $state(false);

  onMount(() => {
    settingsStore.load();
    models.refreshAll();
  });

  function setLang(lang: "et" | "en") {
    i18n.set(lang);
    // save right away: later settings reloads (e.g. after a model download) would otherwise switch it back
    void settingsStore.update({ uiLanguage: lang });
  }

  async function next() {
    if (step === "folders") await addFolders();
    if (index < steps.length - 1) step = steps[index + 1];
    else await finish();
  }

  function back() {
    if (index > 0) step = steps[index - 1];
  }

  function skip() {
    if (index < steps.length - 1) step = steps[index + 1];
    else finish();
  }

  async function chooseFolders() {
    const picked = await pickFolders(true);
    for (const path of picked) {
      if (folders.some((f) => f.path === path)) continue;
      folders.push({ path, files: null, bytes: null, seconds: null, state: "estimating" });
      const f = folders[folders.length - 1];
      estimateFolder(path)
        .then((e) => {
          f.files = e.files;
          f.bytes = e.bytes;
          f.seconds = e.seconds;
          f.state = "ready";
        })
        .catch(() => {
          f.state = "ready";
        });
    }
  }

  function removeFolder(path: string) {
    folders = folders.filter((f) => f.path !== path || f.state === "added");
  }

  async function addFolders() {
    const todo = folders.filter((f) => f.state !== "added");
    if (!todo.length) return;
    addingFolders = true;
    for (const f of todo) {
      try {
        await addIndexRoot(f.path);
        f.state = "added";
      } catch (e) {
        f.state = "error";
        f.error = friendlyError(e);
      }
    }
    addingFolders = false;
    indexing.refreshRoots();
  }

  async function finish() {
    if (finishing) return;
    finishing = true;
    const added = folders.filter((f) => f.state === "added" || f.state === "error").map((f) => f.path);
    const ws = [...settingsStore.value.workspaceFolders];
    for (const p of added) if (!ws.includes(p)) ws.push(p);
    await settingsStore.update({ onboarded: true, uiLanguage: i18n.lang, workspaceFolders: ws });
    finishing = false;
    onDone();
  }

  function estimateText(f: FolderPick): string {
    if (f.state === "estimating") return t("onb.folders.estimating");
    if (f.state === "error") return f.error ?? t("err.generic");
    if (f.files === null) return f.state === "added" ? t("onb.folders.added") : "";
    const parts = [tn("onb.folders.files", f.files)];
    if (f.bytes) parts.push(formatBytes(f.bytes));
    if (f.seconds) parts.push(t("onb.folders.time", { time: formatDuration(f.seconds) }));
    return parts.join(" · ") + (f.state === "added" ? ` · ${t("onb.folders.added")}` : "");
  }

  const hw = $derived(models.hardware);
</script>

<div class="onb" role="dialog" aria-modal="true" aria-label={t("onb.title")}>
  <div class="panel">
    <header class="top">
      <div class="dots" aria-label={t("onb.stepOf", { n: index + 1, total: steps.length })}>
        {#each steps as s, i (s)}
          <span class="dot" class:on={i === index} class:past={i < index}></span>
        {/each}
      </div>
      <span class="muted small">{t("onb.stepOf", { n: index + 1, total: steps.length })}</span>
      {#if step !== "done"}
        <button class="linkish" onclick={finish} disabled={finishing}>{t("onb.skipAll")}</button>
      {/if}
    </header>

    <main class="body">
      {#if step === "welcome"}
        <div class="hero"><Icon name="spark" size={36} /></div>
        <h1>{t("onb.welcome.title")}</h1>
        <p class="lead">{t("onb.welcome.text")}</p>
        <p class="muted">{t("onb.welcome.private")}</p>
        <div class="lang">
          <div class="label">{t("onb.welcome.language")}</div>
          <div class="lang-btns">
            <button class="choice" class:on={i18n.lang === "et"} onclick={() => setLang("et")} aria-pressed={i18n.lang === "et"}>Eesti</button>
            <button class="choice" class:on={i18n.lang === "en"} onclick={() => setLang("en")} aria-pressed={i18n.lang === "en"}>English</button>
          </div>
        </div>
      {:else if step === "computer"}
        <h1>{t("onb.computer.title")}</h1>
        {#if models.hardwareLoading || (!hw && !models.hardwareError)}
          <p class="lead"><span class="spinner"></span> {t("onb.computer.looking")}</p>
        {:else if hw}
          <p class="lead">{hardwareText(hw)}</p>
          <ul class="facts">
            <li><Icon name="cpu" size={14} />{t("onb.computer.cpu", { name: hw.cpuName, cores: hw.cores })}</li>
            <li><Icon name="brain" size={14} />{t("onb.computer.memory", { gb: Math.round(hw.ramGb) })}</li>
            <li><Icon name="download" size={14} />{t("onb.computer.disk", { gb: Math.round(hw.freeDiskGb) })}</li>
            <li><Icon name="spark" size={14} />{hw.acceleration === "cpu" ? t("onb.computer.noGpu") : t("onb.computer.gpu", { gpu: hw.gpu ?? hw.acceleration })}</li>
          </ul>
          <p class="muted">{hw.ramGb >= 12 ? t("onb.computer.good") : hw.ramGb >= 7 ? t("onb.computer.ok") : t("onb.computer.small")}</p>
          {#if hw.freeDiskGb < 5}<p class="warn">{t("onb.computer.lowDisk")}</p>{/if}
        {:else}
          <p class="lead">{t("onb.computer.failed")}</p>
        {/if}
      {:else if step === "assistant"}
        <h1>{t("onb.assistant.title")}</h1>
        <p class="lead">{t("onb.assistant.text")}</p>
        <p class="muted small">{t("onb.assistant.background")}</p>
        <div class="cards">
          <RuntimeCard />
          <ModelRoleCard role="chat" skipped={skippedRoles.chat} onSkip={() => (skippedRoles.chat = true)} />
          <ModelRoleCard role="embed" skipped={skippedRoles.embed} onSkip={() => (skippedRoles.embed = true)} />
        </div>
      {:else if step === "folders"}
        <h1>{t("onb.folders.title")}</h1>
        <p class="lead">{t("onb.folders.text")}</p>
        <p class="muted small">{t("onb.folders.privacy")}</p>
        <button class="btn primary" onclick={chooseFolders}><Icon name="folder" size={14} />{t("onb.folders.choose")}</button>
        {#if folders.length}
          <ul class="folders">
            {#each folders as f (f.path)}
              <li>
                <Icon name="folder" size={16} />
                <div class="fmain">
                  <div class="fname" title={f.path}>{basename(f.path)}</div>
                  <div class="muted small" class:err={f.state === "error"}>{estimateText(f)}</div>
                </div>
                {#if f.state !== "added"}
                  <button class="icon-btn" onclick={() => removeFolder(f.path)} aria-label={t("common.remove")} title={t("common.remove")}><Icon name="x" size={14} /></button>
                {:else}
                  <Icon name="check" size={14} />
                {/if}
              </li>
            {/each}
          </ul>
        {:else}
          <p class="muted small">{t("onb.folders.examples")}</p>
        {/if}
      {:else}
        <div class="hero"><Icon name="check" size={36} /></div>
        <h1>{t("onb.done.title")}</h1>
        <ul class="tips">
          <li>{t("onb.done.tip1")}</li>
          <li>{t("onb.done.tip2")}</li>
          <li>{t("onb.done.tip3")}</li>
          <li>{t("onb.done.tip4")}</li>
        </ul>
        {#if Object.values(models.downloads).some((d) => d.state === "running")}
          <p class="muted small">{t("onb.done.downloading")}</p>
        {/if}
      {/if}
    </main>

    <footer class="foot">
      {#if index > 0}
        <button class="btn" onclick={back}>{t("common.back")}</button>
      {/if}
      <span class="spacer"></span>
      {#if step !== "welcome" && step !== "done"}
        <button class="btn ghost" onclick={skip}>{t("common.skip")}</button>
      {/if}
      <button class="btn primary" onclick={next} disabled={addingFolders || finishing}>
        {#if step === "done"}{t("onb.done.start")}{:else if step === "welcome"}{t("onb.welcome.start")}{:else if addingFolders}{t("onb.folders.adding")}{:else}{t("common.continue")}{/if}
      </button>
    </footer>
  </div>
</div>

<style>
  .onb {
    position: fixed;
    inset: 0;
    z-index: 100;
    background: var(--bg-2);
    color: var(--fg);
    font-family: var(--font);
    display: flex;
    align-items: center;
    justify-content: center;
    padding: 24px;
    overflow: auto;
  }
  .panel {
    width: min(640px, 100%);
    max-height: 100%;
    display: flex;
    flex-direction: column;
    background: var(--bg);
    border: 1px solid var(--border);
    border-radius: calc(var(--radius) * 2);
    box-shadow: 0 20px 60px rgb(0 0 0 / 0.15);
  }
  .top {
    display: flex;
    align-items: center;
    gap: 12px;
    padding: 14px 20px;
  }
  .dots {
    display: flex;
    gap: 6px;
  }
  .dot {
    width: 8px;
    height: 8px;
    border-radius: 50%;
    background: var(--bg-3);
  }
  .dot.past {
    background: color-mix(in srgb, var(--accent) 45%, var(--bg-3));
  }
  .dot.on {
    background: var(--accent);
    width: 20px;
    border-radius: 999px;
  }
  .top .linkish {
    margin-left: auto;
  }
  .body {
    flex: 1;
    overflow: auto;
    padding: 8px 32px 20px;
    display: flex;
    flex-direction: column;
    gap: 12px;
  }
  h1 {
    font-size: 1.5em;
    margin: 0;
  }
  .lead {
    font-size: 1.05em;
    margin: 0;
    display: flex;
    align-items: center;
    gap: 8px;
  }
  p {
    margin: 0;
  }
  .hero {
    color: var(--accent);
  }
  .lang {
    margin-top: 12px;
  }
  .label {
    font-weight: 600;
    margin-bottom: 6px;
  }
  .lang-btns {
    display: flex;
    gap: 10px;
  }
  .choice {
    font: inherit;
    font-size: 1.05em;
    padding: 12px 24px;
    border-radius: calc(var(--radius) * 1.5);
    border: 2px solid var(--border);
    background: var(--bg);
    color: var(--fg);
    cursor: pointer;
    min-width: 140px;
  }
  .choice.on {
    border-color: var(--accent);
    background: color-mix(in srgb, var(--accent) 10%, var(--bg));
  }
  .facts {
    list-style: none;
    padding: 0;
    margin: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .facts li {
    display: flex;
    gap: 8px;
    align-items: center;
  }
  .cards {
    display: flex;
    flex-direction: column;
    gap: 10px;
  }
  .folders {
    list-style: none;
    padding: 0;
    margin: 0;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .folders li {
    display: flex;
    align-items: center;
    gap: 10px;
    padding: 8px 10px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
  }
  .fmain {
    flex: 1;
    min-width: 0;
  }
  .fname {
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .tips {
    margin: 0;
    padding-left: 1.2em;
    display: flex;
    flex-direction: column;
    gap: 6px;
  }
  .foot {
    display: flex;
    align-items: center;
    gap: 8px;
    padding: 14px 20px;
    border-top: 1px solid var(--border);
  }
  .spacer {
    flex: 1;
  }
  .btn {
    display: inline-flex;
    align-items: center;
    gap: 6px;
    font: inherit;
    padding: 8px 16px;
    border-radius: var(--radius);
    border: 1px solid var(--border);
    background: var(--bg-2);
    color: var(--fg);
    cursor: pointer;
    align-self: flex-start;
  }
  .btn.primary {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--accent-fg);
  }
  .btn.ghost {
    background: none;
    border-color: transparent;
    color: var(--fg-2);
  }
  .btn:disabled {
    opacity: 0.6;
  }
  .linkish {
    background: none;
    border: none;
    color: var(--fg-2);
    font: inherit;
    font-size: 0.85em;
    text-decoration: underline;
    cursor: pointer;
  }
  .icon-btn {
    background: none;
    border: none;
    color: var(--fg-2);
    cursor: pointer;
    display: inline-flex;
    padding: 2px;
  }
  .muted {
    color: var(--fg-2);
  }
  .small {
    font-size: 0.85em;
  }
  .warn {
    color: var(--warn);
  }
  .err {
    color: var(--danger);
  }
  .spinner {
    display: inline-block;
    width: 14px;
    height: 14px;
    border: 2px solid var(--border);
    border-top-color: var(--accent);
    border-radius: 50%;
    animation: spin 0.8s linear infinite;
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
</style>
