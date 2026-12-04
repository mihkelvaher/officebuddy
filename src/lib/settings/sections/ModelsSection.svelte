<script lang="ts">
  import { fitText, hardwareText } from "$lib/settings/ui";
  import { onMount } from "svelte";
  import { addModelFromDisk, deleteModel, type CatalogModel, type LocalModel, type ModelRole } from "$lib/api";
  import { models } from "$lib/setup/models.svelte";
  import { settingsStore } from "../settings.svelte";
  import { t, formatBytes, formatNumber, modelName, modelDescription } from "$lib/i18n";
  import { askConfirm, friendlyError, pickFile } from "../ui";
  import RuntimeCard from "$lib/setup/RuntimeCard.svelte";
  import DownloadBar from "$lib/setup/DownloadBar.svelte";
  import ImageSearchToggle from "$lib/setup/ImageSearchToggle.svelte";

  let error = $state<string | null>(null);
  let diskRole = $state<ModelRole>("chat");
  let copy = $state(true);
  let adding = $state(false);

  onMount(() => {
    models.refreshAll();
  });

  const roles: ModelRole[] = ["chat", "embed"];
  const s = $derived(settingsStore.value);
  const contextOptions = [4096, 8192, 16384, 32768];

  function roleName(r: ModelRole | null) {
    return r === "chat" ? t("models.role.chat") : r === "embed" ? t("models.role.embed") : t("models.role.unknown");
  }

  function fitTone(m: CatalogModel) {
    return m.fit === "great" || m.fit === "ok" ? "ok" : m.fit === "slow" ? "warn" : "err";
  }

  async function run(fn: () => Promise<unknown>) {
    error = null;
    try {
      await fn();
    } catch (e) {
      error = friendlyError(e);
    }
  }

  async function remove(m: LocalModel) {
    if (!(await askConfirm(t("models.deleteConfirm", { name: m.fileName, size: formatBytes(m.sizeBytes) }), t("common.delete")))) return;
    await run(async () => {
      if (models.isMmprojFile(m) && models.mmprojLocal?.path === m.path) return models.removeMmproj();
      for (const r of roles) if (models.isActive(m, r)) await models.activate(r, null);
      await deleteModel(m.path);
      await Promise.all([models.refreshLocal(), models.refreshCatalog()]);
    });
  }

  async function fromDisk() {
    const path = await pickFile(t("models.ggufFilter"), ["gguf"]);
    if (!path) return;
    adding = true;
    await run(async () => {
      const m = await addModelFromDisk(path, diskRole, copy);
      if (!models.activePath(diskRole)) await models.activate(diskRole, m.path);
      else await models.refreshLocal();
    });
    adding = false;
  }

  function contextLabel(n: number) {
    const key = n <= 4096 ? "short" : n <= 8192 ? "normal" : n <= 16384 ? "long" : "veryLong";
    return t("models.context." + key, { n: formatNumber(n) });
  }

  function creativityLabel(v: number) {
    return v <= 0.3 ? t("models.creativity.precise") : v <= 0.8 ? t("models.creativity.balanced") : t("models.creativity.creative");
  }
</script>

{#if error}<p class="err">{error}</p>{/if}

<div class="group">
  <h3>{t("models.thisComputer")}</h3>
  {#if models.hardware}
    <p>{hardwareText(models.hardware)}</p>
    <p class="muted small">{t("models.freeDisk", { gb: Math.round(models.hardware.freeDiskGb) })}</p>
  {:else}
    <p class="muted">{models.hardwareError ?? t("onb.computer.looking")}</p>
  {/if}
</div>

<div class="group">
  <h3>{t("runtime.name")}</h3>
  <RuntimeCard advanced />
</div>

{#each roles as role (role)}
  <div class="group">
    <h3>{roleName(role)}</h3>
    <p class="intro">{role === "chat" ? t("models.role.chatWhy") : t("models.role.embedWhy")}</p>
    {#if models.catalog.filter((m) => m.role === role).length}
      <ul class="list">
        {#each models.catalog.filter((m) => m.role === role) as m (m.id)}
          {@const local = models.localFor(m.id)}
          {@const dl = models.download(m.id)}
          {@const active = !!local && models.isActive(local, role)}
          <li>
            <div class="grow">
              <div><strong>{modelName(m)}</strong>{#if m.recommended} <span class="muted small">· {t("models.recommended")}</span>{/if}{#if active} <span class="ok small">· {t("models.active")}</span>{/if}</div>
              <div class="muted small">{modelDescription(m)}</div>
              <div class="small"><span class="muted">{formatBytes(m.sizeBytes)}</span> · <span class={fitTone(m)}>{fitText(m)}</span></div>
              {#if dl && dl.state !== "done"}<DownloadBar entry={dl} oncancel={() => models.cancel(m.id)} />{/if}
            </div>
            <div class="actions">
              {#if local}
                {#if !active}<button class="btn primary" onclick={() => run(() => models.activate(role, local.path))}>{t("models.use")}</button>{/if}
                <button class="btn danger" onclick={() => remove(local)}>{t("common.delete")}</button>
              {:else if !models.isDownloading(m.id)}
                <button class="btn" onclick={() => run(() => models.startDownload(m))}>{t("models.download")}</button>
              {/if}
            </div>
          </li>
        {/each}
      </ul>
    {:else}
      <p class="muted small">{models.catalogError ?? t("models.noCatalog")}</p>
    {/if}
    {#if role === "embed"}
      <div style="margin-top: 12px"><ImageSearchToggle advanced /></div>
    {/if}
  </div>
{/each}

<div class="group">
  <h3>{t("models.onDisk")}</h3>
  {#if models.local.length}
    <ul class="list">
      {#each models.local as m (m.path)}
        <li>
          <div class="grow">
            <div class="ellipsis" title={m.path}><strong>{m.fileName}</strong></div>
            <div class="muted small">
              {formatBytes(m.sizeBytes)} · {models.isMmprojFile(m) ? t("models.imageProjector") : roleName(m.role)} · {m.inDataDir ? t("models.inDataDir") : t("models.external")}
              {#each roles as r (r)}{#if models.isActive(m, r)} · <span class="ok">{t("models.activeFor", { role: roleName(r) })}</span>{/if}{/each}
            </div>
          </div>
          <div class="actions">
            {#each roles as r (r)}
              {#if (m.role === r || m.role === null) && !models.isActive(m, r) && !models.isMmprojFile(m)}
                <button class="btn" onclick={() => run(() => models.activate(r, m.path))}>{r === "chat" ? t("models.useForChat") : t("models.useForSearch")}</button>
              {/if}
            {/each}
            <button class="btn danger" onclick={() => remove(m)}>{t("common.delete")}</button>
          </div>
        </li>
      {/each}
    </ul>
  {:else}
    <p class="muted small">{t("models.noneOnDisk")}</p>
  {/if}
  <div class="actions" style="margin-top: 10px">
    <select bind:value={diskRole} aria-label={t("models.roleFor")}>
      <option value="chat">{t("models.role.chat")}</option>
      <option value="embed">{t("models.role.embed")}</option>
    </select>
    <button class="btn" onclick={fromDisk} disabled={adding}>{adding ? t("models.copying") : t("models.haveFile")}</button>
    <label class="small muted"><input type="checkbox" bind:checked={copy} /> {t("models.copyInto")}</label>
  </div>
</div>

<div class="group">
  <h3>{t("models.behaviour")}</h3>
  <div class="field">
    <div class="label"><span>{t("models.context")}</span><span class="hint">{t("models.contextHint")}</span></div>
    <select value={String(s.chatContext)} onchange={(e) => settingsStore.update({ chatContext: Number(e.currentTarget.value) })}>
      {#each contextOptions.includes(s.chatContext) ? contextOptions : [...contextOptions, s.chatContext] as n (n)}
        <option value={String(n)}>{contextLabel(n)}</option>
      {/each}
    </select>
  </div>
  <div class="field">
    <div class="label"><span>{t("models.creativity")}</span><span class="hint">{creativityLabel(s.chatTemperature)} ({formatNumber(s.chatTemperature, 1)})</span></div>
    <input
      type="range"
      min="0"
      max="1.5"
      step="0.1"
      value={s.chatTemperature}
      onchange={(e) => settingsStore.update({ chatTemperature: Number(e.currentTarget.value) })}
      aria-label={t("models.creativity")}
    />
  </div>
</div>
