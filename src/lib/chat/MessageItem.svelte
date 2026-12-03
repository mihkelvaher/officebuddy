<script lang="ts">
  import type { UiMessage } from "./chat.svelte";
  import Markdown from "./Markdown.svelte";
  import ToolCallRow from "./ToolCallRow.svelte";
  import ProposalCard from "./ProposalCard.svelte";
  import Icon from "./Icon.svelte";
  import { t } from "$lib/i18n";

  let { message }: { message: UiMessage } = $props();
  let showReasoning = $state(false);
  const thinking = $derived(!!message.streaming && !message.content && !(message.toolCalls?.length));
</script>

{#if message.role === "user"}
  <div class="msg user">
    {#if message.context?.length}
      <div class="ctx">
        {#each message.context as c, i (i)}
          <span class="chip" title={c.path}><Icon name={c.kind === "file" ? "file" : "text"} size={11} />{c.label}</span>
        {/each}
      </div>
    {/if}
    <div class="bubble">{message.content}</div>
  </div>
{:else}
  <div class="msg assistant">
    {#if message.reasoning}
      <button class="reasoning-toggle" onclick={() => (showReasoning = !showReasoning)} aria-expanded={showReasoning}>
        <Icon name={showReasoning ? "chevronDown" : "chevronRight"} size={12} />
        {message.streaming && !message.content ? t("chat.thinking") : t("chat.reasoning")}
      </button>
      {#if showReasoning}
        <div class="reasoning">{message.reasoning}</div>
      {/if}
    {/if}
    {#if message.toolCalls?.length}
      <div class="tools">
        {#each message.toolCalls as call (call.id)}
          <ToolCallRow {call} streaming={message.streaming} />
        {/each}
      </div>
    {/if}
    {#if message.content}
      <Markdown text={message.content} streaming={message.streaming} />
    {:else if thinking && !message.reasoning}
      <div class="dots" aria-label={t("chat.thinking")}><span></span><span></span><span></span></div>
    {/if}
    {#each message.proposalIds ?? [] as pid (pid)}
      <ProposalCard proposalId={pid} />
    {/each}
  </div>
{/if}

<style>
  .msg {
    margin: 10px 0;
    display: flex;
    flex-direction: column;
  }
  .user {
    align-items: flex-end;
  }
  .bubble {
    background: var(--accent);
    color: var(--accent-fg);
    border-radius: calc(var(--radius) * 2);
    padding: 6px 12px;
    max-width: 85%;
    white-space: pre-wrap;
    overflow-wrap: anywhere;
  }
  .ctx {
    display: flex;
    flex-wrap: wrap;
    gap: 4px;
    justify-content: flex-end;
    margin-bottom: 4px;
    max-width: 85%;
  }
  .chip {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    font-size: 0.75em;
    color: var(--fg-2);
    background: var(--bg-2);
    border: 1px solid var(--border);
    border-radius: 999px;
    padding: 1px 8px;
    max-width: 220px;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .assistant {
    align-items: stretch;
  }
  .tools {
    margin-bottom: 4px;
  }
  .reasoning-toggle {
    display: inline-flex;
    align-items: center;
    gap: 4px;
    background: none;
    border: none;
    color: var(--fg-2);
    font: inherit;
    font-size: 0.85em;
    padding: 2px 0;
    cursor: pointer;
    align-self: flex-start;
  }
  .reasoning {
    font-size: 0.85em;
    color: var(--fg-2);
    border-left: 2px solid var(--border);
    padding: 2px 0 2px 10px;
    margin: 2px 0 6px;
    white-space: pre-wrap;
    max-height: 240px;
    overflow: auto;
  }
  .dots {
    display: flex;
    gap: 4px;
    padding: 6px 0;
  }
  .dots span {
    width: 6px;
    height: 6px;
    border-radius: 50%;
    background: var(--fg-2);
    animation: blink 1.2s infinite ease-in-out;
  }
  .dots span:nth-child(2) {
    animation-delay: 0.2s;
  }
  .dots span:nth-child(3) {
    animation-delay: 0.4s;
  }
  @keyframes blink {
    0%,
    80%,
    100% {
      opacity: 0.25;
    }
    40% {
      opacity: 1;
    }
  }
</style>
