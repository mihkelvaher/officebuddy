<script lang="ts" module>
  export const TYPE_GROUPS: { key: string; exts: string[] }[] = [
    { key: "documents", exts: ["docx", "doc", "odt", "rtf"] },
    { key: "spreadsheets", exts: ["xlsx", "xlsm", "xls", "ods", "csv", "tsv"] },
    { key: "pdfs", exts: ["pdf"] },
    { key: "presentations", exts: ["pptx", "ppt", "odp"] },
    { key: "text", exts: ["txt", "md", "log", "json", "xml", "html", "htm", "ini", "yaml", "yml"] },
  ];
  /** Image files that image search finds (thumbnails are shown for these). */
  export const IMAGE_EXTS = new Set(["jpg", "jpeg", "png", "webp", "gif", "bmp", "tif", "tiff"]);
</script>

<script lang="ts">
  import { onMount } from "svelte";
  import { settingsStore } from "$lib/settings/settings.svelte";
  import { imageThumbnail, searchFiles, type SearchHit, type SearchQuery } from "$lib/api";
  import { workspace } from "$lib/stores/workspace.svelte";
  import { ui } from "$lib/stores/ui.svelte";
  import { indexing } from "$lib/settings/indexing.svelte";
  import { t, tn, basename, dirname, friendlyFolder, snippetHtml, locatorLabel, extBadge, formatNumber } from "$lib/i18n";
  import { friendlyError, openSettings } from "$lib/settings/ui";
  import { sanitizeHtml } from "$lib/util/sanitize";
  import Icon from "$lib/chat/Icon.svelte";

  let query = $state("");
  let types = $state<string[]>([]);
  let folder = $state<string>("");
  let results = $state<SearchHit[]>([]);
  let searched = $state(false);
  let loading = $state(false);
  let quick = $state(false); // showing keyword-only quick results
  let error = $state<string | null>(null);
  let moreOpen = $state(false);
  let selected = $state(-1);
  let seq = 0;
  let timer: ReturnType<typeof setTimeout> | null = null;
  let quickTimer: ReturnType<typeof setTimeout> | null = null;

  onMount(() => {
    indexing.ensure();
    return () => {
      if (timer) clearTimeout(timer);
      if (quickTimer) clearTimeout(quickTimer);
      for (const p of thumbs.values()) p.then((u) => u && URL.revokeObjectURL(u));
      thumbs.clear();
    };
  });

  // Thumbnails of image hits: loaded when scrolled into view, cached per path, object URLs revoked on destroy.
  const THUMB_PX = 128;
  const THUMB_CACHE = 200;
  const thumbs = new Map<string, Promise<string | null>>();
  function thumbUrl(path: string): Promise<string | null> {
    let p = thumbs.get(path);
    if (!p) {
      p = imageThumbnail(path, THUMB_PX)
        .then((bytes) => URL.createObjectURL(new Blob([bytes as BlobPart], { type: "image/jpeg" })))
        .catch(() => null);
      thumbs.set(path, p);
      if (thumbs.size > THUMB_CACHE) {
        const [oldPath, old] = thumbs.entries().next().value!;
        thumbs.delete(oldPath);
        old.then((u) => u && URL.revokeObjectURL(u));
      }
    }
    return p;
  }
  function lazyThumb(img: HTMLImageElement, path: string) {
    let current = path;
    let io: IntersectionObserver | null = null;
    const load = () => {
      const want = current;
      thumbUrl(want).then((u) => {
        if (want !== current) return;
        if (u) img.src = u;
        else img.classList.add("failed");
      });
    };
    const watch = () => {
      io?.disconnect();
      io = new IntersectionObserver((entries) => {
        if (entries.some((e) => e.isIntersecting)) {
          io?.disconnect();
          load();
        }
      });
      io.observe(img);
    };
    watch();
    return {
      update(next: string) {
        if (next === current) return;
        current = next;
        img.removeAttribute("src");
        img.classList.remove("failed", "loaded");
        watch();
      },
      destroy() {
        io?.disconnect();
      },
    };
  }
  const isImageFile = (hit: SearchHit) => hit.modality === "image" && IMAGE_EXTS.has(hit.ext.toLowerCase());
  const isPictureInDoc = (hit: SearchHit) => hit.modality === "image" && typeof hit.locator?.image === "string";

  // Explorer → "Search in this folder"
  let input: HTMLInputElement | undefined = $state();
  $effect(() => {
    const scope = ui.searchScope;
    if (!scope) return;
    ui.searchScope = null;
    folder = scope;
    queueMicrotask(() => input?.focus());
    schedule();
  });
  const scopeIsRoot = $derived(!folder || indexing.roots.some((r) => r.path === folder));

  const exts = $derived(types.length ? TYPE_GROUPS.filter((g) => types.includes(g.key)).flatMap((g) => g.exts) : null);
  const strong = $derived(results.filter((r) => r.strong));
  const weak = $derived(results.filter((r) => !r.strong));
  const primary = $derived(strong.length ? strong : weak);
  const secondary = $derived(strong.length ? weak : []);
  const noRoots = $derived(indexing.rootsLoaded === true && indexing.roots.length === 0);
  const status = $derived(indexing.status);

  async function run(meaning: boolean) {
    const text = query.trim();
    const my = ++seq;
    if (!text) {
      results = [];
      searched = false;
      loading = false;
      error = null;
      return;
    }
    loading = true;
    const q: SearchQuery = { text, limit: 40, folder: folder || null, meaning, exts };
    try {
      const hits = await searchFiles(q);
      if (my !== seq) return; // a newer search started
      results = hits;
      quick = !meaning;
      error = null;
      searched = true;
      selected = -1;
    } catch (e) {
      if (my !== seq) return;
      error = friendlyError(e);
      results = [];
      searched = true;
    } finally {
      if (my === seq && meaning) loading = false;
    }
  }

  /** Keyword-only quick query right away, full (meaning) query after a 300 ms pause. */
  function schedule() {
    if (timer) clearTimeout(timer);
    if (quickTimer) clearTimeout(quickTimer);
    quickTimer = null;
    if (!query.trim()) {
      run(false);
      return;
    }
    run(false); // loading indicator stays until the full query lands
    timer = setTimeout(() => run(true), 300);
  }

  /** While typing: coalesce keystrokes (quick query after a short pause, so fast typing doesn't
   *  send a backend query + re-render per key on slow machines), full query after 300 ms. */
  function onTyping() {
    if (!query.trim()) return schedule();
    if (timer) clearTimeout(timer);
    if (quickTimer) clearTimeout(quickTimer);
    loading = true;
    quickTimer = setTimeout(() => {
      quickTimer = null;
      run(false);
    }, 120);
    timer = setTimeout(() => run(true), 300);
  }

  function toggleType(key: string) {
    types = types.includes(key) ? types.filter((x) => x !== key) : [...types, key];
    schedule();
  }

  async function open(hit: SearchHit, preview = true) {
    try {
      await workspace.openFile(hit.path, hit.locator, preview);
    } catch (e) {
      error = friendlyError(e);
    }
  }

  const flat = $derived(moreOpen ? [...primary, ...secondary] : primary);

  function onkeydown(e: KeyboardEvent) {
    if (e.key === "Enter") {
      if (selected >= 0 && flat[selected]) open(flat[selected], false);
      else {
        if (timer) clearTimeout(timer);
        if (quickTimer) clearTimeout(quickTimer);
        quickTimer = null;
        run(true);
      }
    } else if (e.key === "ArrowDown") {
      e.preventDefault();
      selected = Math.min(flat.length - 1, selected + 1);
    } else if (e.key === "ArrowUp") {
      e.preventDefault();
      selected = Math.max(-1, selected - 1);
    } else if (e.key === "Escape") {
      query = "";
      schedule();
    }
  }

  function statusLine(): string | null {
    const s = status;
    if (!s) return null;
    if (s.state === "scanning") return t("search.status.scanning");
    if (s.state === "indexing")
      return s.total ? t("search.status.reading", { done: formatNumber(s.done), total: formatNumber(s.total) }) : t("search.status.scanning");
    if (s.state === "paused") return t("search.status.paused");
    if (s.state === "waiting-model") return t("search.status.waitingModel");
    if (!s.semanticReady && indexing.roots.length) return t("search.status.wordsOnly");
    return null;
  }
</script>

{#snippet hitRow(hit: SearchHit, index: number)}
  {@const badge = extBadge(hit.ext)}
  {@const loc = locatorLabel(hit.locator)}
  <li>
    <button
      class="hit"
      class:sel={selected === index}
      onclick={() => open(hit, true)}
      ondblclick={() => open(hit, false)}
      title={hit.path}
    >
      {#if isImageFile(hit)}
        <span class="thumb" aria-hidden="true">
          <span class="thumb-label">{badge.label}</span>
          <img use:lazyThumb={hit.path} alt="" onload={(e) => e.currentTarget.classList.add("loaded")} onerror={(e) => e.currentTarget.classList.add("failed")} />
        </span>
      {:else}
        <span class="badge {badge.tone}">{badge.label}</span>
      {/if}
      <span class="main">
        <span class="name">{hit.name || basename(hit.path)}{#if loc}<span class="loc"> · {loc}</span>{/if}</span>
        <span class="folder">{friendlyFolder(dirname(hit.path), settingsStore.value.workspaceFolders ?? [])}</span>
        {#if hit.snippet}<span class="snippet">{@html sanitizeHtml(snippetHtml(hit.snippet))}</span>
        {:else if isPictureInDoc(hit)}<span class="snippet">{t("search.pictureInDoc")}</span>{/if}
      </span>
    </button>
  </li>
{/snippet}

<section class="search" aria-label={t("search.title")}>
  <div class="box">
    <Icon name="search" size={14} />
    <input
      bind:this={input}
      type="search"
      bind:value={query}
      oninput={onTyping}
      {onkeydown}
      placeholder={t("search.placeholder")}
      aria-label={t("search.placeholder")}
    />
    {#if loading}<span class="spinner" aria-hidden="true"></span>{/if}
  </div>

  {#if statusLine()}
    <div class="status">
      {#if indexing.busy}<span class="spinner small" aria-hidden="true"></span>{/if}
      {statusLine()}
    </div>
  {/if}

  <div class="filters">
    {#each TYPE_GROUPS as g (g.key)}
      <button class="chip" class:on={types.includes(g.key)} aria-pressed={types.includes(g.key)} onclick={() => toggleType(g.key)}>
        {t("search.type." + g.key)}
      </button>
    {/each}
    {#if indexing.roots.length > 1 || folder}
      <select bind:value={folder} onchange={schedule} aria-label={t("search.folder")}>
        <option value="">{t("search.allFolders")}</option>
        {#if !scopeIsRoot}<option value={folder}>{basename(folder)}</option>{/if}
        {#each indexing.roots as r (r.id)}
          <option value={r.path}>{basename(r.path)}</option>
        {/each}
      </select>
    {/if}
  </div>

  <div class="results">
    {#if noRoots}
      <div class="empty">
        <Icon name="folder" size={28} />
        <p><strong>{t("search.noRoots.title")}</strong></p>
        <p class="muted">{t("search.noRoots.text")}</p>
        <button class="primary" onclick={() => openSettings("folders")}>{t("search.noRoots.button")}</button>
      </div>
    {:else if error}
      <div class="empty muted">{error}</div>
    {:else if !query.trim()}
      <div class="empty muted small">{t("search.hint")}</div>
    {:else if searched && !results.length && !loading}
      <div class="empty muted">
        <p>{t("search.nothing", { q: query.trim() })}</p>
        <p class="small">{t("search.nothingTip")}</p>
      </div>
    {:else}
      {#if quick && loading}<div class="quick muted small">{t("search.quick")}</div>{/if}
      <ul>
        {#each primary as hit, i (hit.path + i)}
          {@render hitRow(hit, i)}
        {/each}
      </ul>
      {#if secondary.length}
        <button class="more" onclick={() => (moreOpen = !moreOpen)} aria-expanded={moreOpen}>
          <Icon name={moreOpen ? "chevronDown" : "chevronRight"} size={12} />
          {tn("search.more", secondary.length)}
        </button>
        {#if moreOpen}
          <ul class="weak">
            {#each secondary as hit, i (hit.path + "w" + i)}
              {@render hitRow(hit, primary.length + i)}
            {/each}
          </ul>
        {/if}
      {/if}
    {/if}
  </div>
</section>

<style>
  .search {
    display: flex;
    flex-direction: column;
    height: 100%;
    min-height: 0;
    color: var(--fg);
    font-family: var(--font);
  }
  .box {
    display: flex;
    align-items: center;
    gap: 6px;
    margin: 8px 8px 4px;
    padding: 4px 8px;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg);
    color: var(--fg-2);
  }
  .box:focus-within {
    border-color: var(--accent);
  }
  .box input {
    flex: 1;
    min-width: 0;
    border: none;
    outline: none;
    background: transparent;
    color: var(--fg);
    font: inherit;
    padding: 2px 0;
  }
  .status {
    display: flex;
    align-items: center;
    gap: 6px;
    font-size: 0.75em;
    color: var(--fg-2);
    padding: 0 10px 4px;
  }
  .filters {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    padding: 2px 8px 6px;
    border-bottom: 1px solid var(--border);
  }
  .chip {
    font: inherit;
    font-size: 0.75em;
    padding: 1px 8px;
    border-radius: 999px;
    border: 1px solid var(--border);
    background: var(--bg);
    color: var(--fg-2);
    cursor: pointer;
  }
  .chip.on {
    background: var(--accent);
    border-color: var(--accent);
    color: var(--accent-fg);
  }
  select {
    font: inherit;
    font-size: 0.75em;
    border: 1px solid var(--border);
    border-radius: var(--radius);
    background: var(--bg);
    color: var(--fg);
    padding: 1px 4px;
    max-width: 100%;
  }
  .results {
    flex: 1;
    min-height: 0;
    overflow-y: auto;
    padding: 4px 0;
  }
  ul {
    list-style: none;
    margin: 0;
    padding: 0;
  }
  .hit {
    display: flex;
    gap: 8px;
    width: 100%;
    text-align: left;
    background: none;
    border: none;
    color: inherit;
    font: inherit;
    padding: 6px 10px;
    cursor: pointer;
  }
  .hit:hover,
  .hit.sel {
    background: var(--bg-2);
  }
  .badge {
    flex: none;
    font-size: 0.62em;
    font-weight: 700;
    letter-spacing: 0.02em;
    width: 30px;
    height: 18px;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    border-radius: 3px;
    background: var(--bg-3);
    color: var(--fg-2);
    margin-top: 2px;
  }
  .badge.doc {
    background: color-mix(in srgb, var(--accent) 22%, transparent);
    color: var(--fg);
  }
  .badge.sheet {
    background: color-mix(in srgb, var(--ok) 25%, transparent);
    color: var(--fg);
  }
  .badge.pdf {
    background: color-mix(in srgb, var(--danger) 22%, transparent);
    color: var(--fg);
  }
  .badge.slides {
    background: color-mix(in srgb, var(--warn) 30%, transparent);
    color: var(--fg);
  }
  .thumb {
    flex: none;
    position: relative;
    width: 56px;
    height: 56px;
    border-radius: 4px;
    background: var(--bg-3);
    overflow: hidden;
    display: inline-flex;
    align-items: center;
    justify-content: center;
    margin-top: 2px;
  }
  .thumb-label {
    font-size: 0.62em;
    font-weight: 700;
    color: var(--fg-2);
  }
  .thumb img {
    position: absolute;
    inset: 0;
    width: 100%;
    height: 100%;
    object-fit: cover;
    opacity: 0;
    transition: opacity 0.15s ease;
  }
  .thumb img:global(.loaded) {
    opacity: 1;
  }
  .thumb img:global(.failed) {
    display: none;
  }
  .main {
    flex: 1;
    min-width: 0;
    display: flex;
    flex-direction: column;
    gap: 1px;
  }
  .name {
    font-size: 0.88em;
    font-weight: 600;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .loc {
    font-weight: 400;
    color: var(--fg-2);
  }
  .folder {
    font-size: 0.72em;
    color: var(--fg-2);
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .snippet {
    font-size: 0.78em;
    color: var(--fg-2);
    display: -webkit-box;
    -webkit-line-clamp: 3;
    line-clamp: 3;
    -webkit-box-orient: vertical;
    overflow: hidden;
  }
  .snippet :global(mark) {
    background: color-mix(in srgb, var(--warn) 40%, transparent);
    color: var(--fg);
    border-radius: 2px;
  }
  .weak .hit {
    opacity: 0.85;
  }
  .more {
    display: flex;
    align-items: center;
    gap: 4px;
    width: 100%;
    background: none;
    border: none;
    border-top: 1px solid var(--border);
    color: var(--fg-2);
    font: inherit;
    font-size: 0.8em;
    padding: 6px 10px;
    cursor: pointer;
    margin-top: 4px;
  }
  .empty {
    display: flex;
    flex-direction: column;
    align-items: center;
    text-align: center;
    padding: 24px 14px;
    color: var(--fg-2);
    gap: 4px;
  }
  .empty p {
    margin: 0;
    font-size: 0.88em;
  }
  .empty strong {
    color: var(--fg);
  }
  .muted {
    color: var(--fg-2);
  }
  .small {
    font-size: 0.8em;
  }
  .quick {
    padding: 0 10px 4px;
  }
  .primary {
    margin-top: 10px;
    font: inherit;
    font-size: 0.88em;
    padding: 6px 12px;
    border-radius: var(--radius);
    border: none;
    background: var(--accent);
    color: var(--accent-fg);
    cursor: pointer;
  }
  .spinner {
    width: 12px;
    height: 12px;
    border: 2px solid var(--border);
    border-top-color: var(--accent);
    border-radius: 50%;
    animation: spin 0.8s linear infinite;
    flex: none;
  }
  .spinner.small {
    width: 9px;
    height: 9px;
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
</style>
