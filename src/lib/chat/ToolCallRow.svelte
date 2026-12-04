<script lang="ts" module>
  import type { ToolCallInfo } from "$lib/api";
  import { t, basename } from "$lib/i18n";

  function str(v: unknown): string {
    return typeof v === "string" ? v : v === undefined || v === null ? "" : String(v);
  }

  /** Plain-language one-liner for a tool call. */
  export function toolLabel(call: ToolCallInfo, running: boolean): string {
    const a = call.args ?? {};
    const name = basename(str(a.path ?? a.path_or_open ?? a.file ?? ""));
    const suffix = running ? ".running" : "";
    switch (call.name) {
      case "search_files":
        return t("tool.search" + suffix, { q: str(a.query) });
      case "read_file":
        return t("tool.read" + suffix, { name: name || t("tool.aFile") });
      case "list_folder":
        return t("tool.list" + suffix, { name: name || t("tool.aFolder") });
      case "open_files":
        return t("tool.openFiles" + suffix);
      case "edit_file":
      case "set_cells":
        return t("tool.edit" + suffix, { name: name || t("tool.aFile") });
      case "write_text":
      case "insert_text":
      case "create_file":
      case "write_file":
        return t("tool.write" + suffix, { name: name || t("tool.aFile") });
      case "replace_in_files":
      case "replace_all":
        return t("tool.replace" + suffix, { find: str(a.find), replace: str(a.replace) });
      case "calculate":
        return t("tool.calculate" + suffix);
      case "date_calc":
        return t("tool.dateCalc" + suffix);
      case "remember":
        return t("tool.remember" + suffix);
      case "define_term":
      case "add_glossary":
        return t("tool.defineTerm" + suffix, { term: str(a.term) });
      case "glossary_lookup":
        return t("tool.glossary" + suffix, { term: str(a.term) });
      case "recall":
        return t("tool.recall" + suffix);
      default:
        return t("tool.other" + suffix, { name: call.name });
    }
  }
</script>

<script lang="ts">
  import Icon from "./Icon.svelte";

  let { call, streaming = false }: { call: ToolCallInfo; streaming?: boolean } = $props();
  let open = $state(false);
  const running = $derived(streaming && (call.result === undefined || call.result === null) && !call.isError);
  const label = $derived(toolLabel(call, running));
</script>

<div class="tool" class:error={call.isError}>
  <button class="row" onclick={() => (open = !open)} aria-expanded={open} disabled={!call.result}>
    {#if running}
      <span class="spinner" aria-hidden="true"></span>
    {:else}
      <Icon name={open ? "chevronDown" : "chevronRight"} size={12} />
    {/if}
    <span class="label">{label}</span>
    {#if call.isError}<span class="err">{t("tool.failed")}</span>{/if}
  </button>
  {#if open && call.result}
    <pre class="result">{call.result.length > 4000 ? call.result.slice(0, 4000) + "\n…" : call.result}</pre>
  {/if}
</div>

<style>
  .tool {
    font-size: 0.85em;
    color: var(--fg-2);
  }
  .row {
    display: flex;
    align-items: center;
    gap: 6px;
    width: 100%;
    background: none;
    border: none;
    color: inherit;
    font: inherit;
    padding: 2px 0;
    cursor: pointer;
    text-align: left;
  }
  .row:disabled {
    cursor: default;
  }
  .row:hover:not(:disabled) .label {
    color: var(--fg);
  }
  .label {
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .err {
    color: var(--danger);
  }
  .result {
    margin: 2px 0 6px 18px;
    padding: 6px 8px;
    background: var(--bg-3);
    border-radius: var(--radius);
    font-family: var(--font-mono);
    font-size: 0.95em;
    max-height: 220px;
    overflow: auto;
    white-space: pre-wrap;
  }
  .spinner {
    width: 10px;
    height: 10px;
    border: 2px solid var(--border);
    border-top-color: var(--accent);
    border-radius: 50%;
    animation: spin 0.8s linear infinite;
    flex: none;
  }
  @keyframes spin {
    to {
      transform: rotate(360deg);
    }
  }
</style>
