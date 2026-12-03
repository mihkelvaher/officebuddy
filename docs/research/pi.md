# Research: pi (minimal coding agent) as a reference for OfficeBuddy

Source: `/Users/mihkel/repos/OfficeBuddy/dev-assets/pi` (TypeScript monorepo, packages `ai`, `agent`, `coding-agent`, `tui`, ...).
Paths below are relative to `dev-assets/pi/packages/` unless absolute.

Goal context: Tauri desktop app, local chat with small Gemma model via llama.cpp, can SEARCH files, can EDIT ONLY files open in the editor, every edit needs user approval, NO bash.

TL;DR: pi's tool design (read/edit/write/ls/grep/find, exact-text multi-edit with fuzzy fallback), its tiny system prompt, its JSONL tree sessions, its `beforeToolCall` hook (blocks/approves tool calls) and its llama.cpp support are all directly reusable ideas. The harness itself is big and provider-heavy; for OfficeBuddy copy the *designs*, not the code.

---

## 1. Tool set

Defined in `coding-agent/src/core/tools/` (`index.ts` exports all). Schemas use TypeBox (`typebox`) = plain JSON Schema.

Built-in tools: `read`, `bash`, `edit`, `write`, `grep`, `find`, `ls` (plus `powershell` on Windows). Default ACTIVE set is only 4:

```ts
// coding-agent/src/core/settings-manager.ts:87
export const DEFAULT_TOOL_NAMES = ["read", "bash", "edit", "write"];
```

`grep`, `find`, `ls` exist but are opt-in (`--tools read,grep,find,ls`, `--no-tools`, `-t allowlist`). Philosophy: bash does the searching. For OfficeBuddy we want `read, grep, find, ls, edit` (and no bash/write, or write gated).

Every tool definition carries: `name`, `description`, `promptSnippet` (one line shown in system prompt), `promptGuidelines` (bullets), `parameters`, `execute`, and `constrainedSampling: { type: "json_schema", strict: "prefer" }` (read/edit/write/bash) -> asks the provider to grammar-constrain tool-call args to the schema when supported (relevant for llama.cpp, which supports JSON-schema / grammar constrained decoding).

### 1.1 read (`tools/read.ts`)
```json
{
  "type": "object",
  "properties": {
    "path":   {"type":"string", "description":"Path to the file to read (relative or absolute)"},
    "offset": {"type":"number", "description":"Line number to start reading from (1-indexed)"},
    "limit":  {"type":"number", "description":"Maximum number of lines to read"}
  },
  "required": ["path"]
}
```
Description (template, DEFAULT_MAX_LINES=2000, DEFAULT_MAX_BYTES=50KB):
> Read the contents of a file. Supports text files and images (jpg, png, gif, webp, bmp). Images are sent as attachments. For text files, output is truncated to 2000 lines or 50KB (whichever is hit first). Use offset/limit for large files. When you need the full file, continue with offset until complete.

promptSnippet: "Read file contents". Guideline: "Use read to examine files instead of cat or sed."
Truncation notices appended to the result (actionable continuation hints):
- `[Showing lines A-B of N. Use offset=B+1 to continue.]`
- byte-limit variant, and if line 1 alone exceeds 50KB: `[Line N is X, exceeds 50KB limit. Use bash: sed -n 'Np' path | head -c ...]` (would need rewording w/o bash)
- Out of range: `Offset N is beyond end of file (M lines total)`.

### 1.2 edit (`tools/edit.ts`, `tools/edit-diff.ts`)
```json
{
  "type": "object",
  "properties": {
    "path":  {"type":"string", "description":"Path to the file to edit (relative or absolute)"},
    "edits": {
      "type":"array",
      "description":"One or more targeted replacements. Each edit is matched against the original file, not incrementally. Do not include overlapping or nested edits. If two changes touch the same block or nearby lines, merge them into one edit instead.",
      "items": {
        "type":"object",
        "properties": {
          "oldText": {"type":"string", "description":"Exact text for one targeted replacement. It must be unique in the original file and must not overlap with any other edits[].oldText in the same call."},
          "newText": {"type":"string", "description":"Replacement text for this targeted edit."}
        },
        "required": ["oldText","newText"]
      }
    }
  },
  "required": ["path","edits"]
}
```
Prompt contribution:
- snippet: "Make precise file edits with exact text replacement, including multiple disjoint edits in one call"
- guidelines:
  - "Use edit for targeted changes. Batch changes to one file in a single call."
  - "Each edits[].oldText must exactly and uniquely match the original file. Keep matches short and non-overlapping; merge nearby changes without including large unchanged regions."

Semantics (`edit-diff.ts: applyEditsToNormalizedContent`):
1. Normalize CRLF->LF, strip BOM (restored on write, original line endings preserved for untouched lines).
2. Each `oldText` must be non-empty, found, and UNIQUE in the ORIGINAL file (all edits matched against the same original, not sequentially; applied in reverse offset order).
3. Exact match first; if any edit fails exact, falls back to FUZZY match: `normalizeForFuzzyMatch` = NFKC, strip trailing whitespace per line, smart quotes -> ASCII, Unicode dashes -> `-`, special spaces -> space. After a fuzzy match the replacement is widened to whole lines (`widenReplacementsToLines`) so untouched lines keep original bytes. No Levenshtein/similarity fuzziness - only whitespace/punctuation normalization.
4. Overlap check after sorting by match index.
5. Identical result -> error.
6. Writes under a per-file mutation queue (`file-mutation-queue.ts`) so concurrent edits to the same file serialize.
7. Success text: `Successfully replaced N block(s) in <path>.` and `details = { diff, patch, firstChangedLine }` (display diff + unified patch, computed BEFORE writing - perfect hook for an approval UI).

Exact error messages (these are what the model sees; good model for self-correction):
- not found (1 edit): `Could not find the exact text in {path}. The old text must match exactly including all whitespace and newlines.`
- not found (multi): `Could not find edits[{i}] in {path}. The oldText must match exactly including all whitespace and newlines.`
- duplicate (1): `Found {n} occurrences of the text in {path}. The text must be unique. Please provide more context to make it unique.`
- duplicate (multi): `Found {n} occurrences of edits[{i}] in {path}. Each oldText must be unique. Please provide more context to make it unique.`
- empty: `oldText must not be empty in {path}.` / `edits[{i}].oldText must not be empty in {path}.`
- overlap: `edits[{a}] and edits[{b}] overlap in {path}. Merge them into one edit or target disjoint regions.`
- no change: `No changes made to {path}. The replacement produced identical content. This might indicate an issue with special characters or the text not existing as expected.`
- empty edits: `Edit tool input is invalid. edits must contain at least one replacement.`
- file access: `Could not edit file: {path}. Error code: ENOENT.`

Small-model leniency (`prepareEditArguments`, runs before schema validation):
- `edits` given as a JSON *string* -> parsed.
- `edits` given as a single object -> wrapped into array.
- Legacy top-level `oldText`/`newText` (old single-edit schema) -> folded into `edits`.
This is exactly the kind of repair a Gemma-class model needs. Copy it.

Pluggable `EditOperations { readFile, writeFile, access }` - the edit tool is written against an interface, so we can swap in "edit the editor buffer" instead of disk.

### 1.3 write (`tools/write.ts`)
```json
{"type":"object","properties":{
  "path":{"type":"string","description":"Path to the file to write (relative or absolute)"},
  "content":{"type":"string","description":"Content to write to the file"}},
 "required":["path","content"]}
```
Description: "Write content to a file. Creates the file if it doesn't exist, overwrites if it does. Automatically creates parent directories."
snippet "Create or overwrite files"; guideline "Use write only for new files or complete rewrites."
OfficeBuddy: omit, or keep only as approval-gated "replace whole open document".

### 1.4 ls (`tools/ls.ts`)
```json
{"type":"object","properties":{
  "path":{"type":"string","description":"Directory to list (default: current directory)"},
  "limit":{"type":"number","description":"Maximum number of entries to return (default: 500)"}}}
```
Description: "List directory contents. Returns entries sorted alphabetically, with '/' suffix for directories. Includes dotfiles. Output is truncated to 500 entries or 50KB (whichever is hit first)."

### 1.5 grep (`tools/grep.ts`) - shells out to ripgrep
```json
{"type":"object","properties":{
  "pattern":{"type":"string","description":"Search pattern (regex or literal string)"},
  "path":{"type":"string","description":"Directory or file to search (default: current directory)"},
  "glob":{"type":"string","description":"Filter files by glob pattern relative to path, e.g. 'src/**/*.ts'. Without '/', e.g. '*.ts', it matches file names at any depth"},
  "ignoreCase":{"type":"boolean","description":"Case-insensitive search (default: false)"},
  "literal":{"type":"boolean","description":"Treat pattern as literal string instead of regex (default: false)"},
  "context":{"type":"number","description":"Number of lines to show before and after each match (default: 0)"},
  "limit":{"type":"number","description":"Maximum number of matches to return (default: 100)"}},
 "required":["pattern"]}
```
Description: "Search file contents for a pattern. Returns matching lines with file paths and line numbers. Respects .gitignore. Output is truncated to 100 matches or 50KB (whichever is hit first). Long lines are truncated to 500 chars."
snippet: "Search file contents for patterns (respects .gitignore)".

### 1.6 find (`tools/find.ts`)
```json
{"type":"object","properties":{
  "pattern":{"type":"string","description":"Glob pattern relative to the search directory, e.g. 'src/**/*.ts'. Without '/', e.g. '*.ts', it matches file names at any depth"},
  "path":{"type":"string","description":"Directory to search in (default: current directory)"},
  "limit":{"type":"number","description":"Maximum number of results (default: 1000)"}},
 "required":["pattern"]}
```
Description: "Search for files by glob pattern. Returns matching file paths relative to the search directory. Respects .gitignore. Output is truncated to 1000 results or 50KB (whichever is hit first)."

### 1.7 bash (`tools/bash.ts`) - NOT for us
```json
{"type":"object","properties":{
  "command":{"type":"string","description":"Shell command to execute"},
  "timeout":{"type":"number","description":"Timeout in seconds (optional, no default timeout)"}},
 "required":["command"]}
```
snippet "Execute bash commands (ls, grep, find, etc.)". Output truncated to last 2000 lines/50KB with full output saved to a temp file. Mentioned only so you know what to strip.

### 1.8 Common plumbing
- Path resolution `tools/path-utils.ts`: relative->cwd, plus macOS quirks (NFD filenames, narrow-NBSP in screenshot names, curly-apostrophe). For OfficeBuddy you will instead resolve against an allowlist.
- Argument validation `ai/src/utils/validation.ts`: `compile(schema, {coerce:true})` - COERCING validator ("42" -> 42 etc). Error fed back to model:
  `Validation failed for tool "{name}":\n{errors}\n\nReceived arguments:\n{json}` with paths formatted like `edits.0.oldText`. Unknown tool: `Tool "{name}" not found`.
- Streaming arg parsing `ai/src/utils/streaming-json.ts`: incremental tolerant JSON parser (never throws, repairs invalid escapes, missing commas, unterminated strings). Lets UI show a live diff as `edit` args stream in.
- Truncation `tools/truncate.ts`: DEFAULT_MAX_LINES 2000, DEFAULT_MAX_BYTES 50KB, GREP_MAX_LINE_LENGTH 500; `truncateHead` (read/ls/grep/find, keep start) and tail (bash). Always appends a human/LLM-readable continuation notice rather than silently cutting. For an 8k-32k local-model context these limits are far too large; use e.g. 200 lines / 8KB.

---

## 2. System prompt

`coding-agent/src/core/system-prompt.ts` (~230 lines, builds a sectioned prompt).

Default structure (each non-preamble section is wrapped in an XML tag of its name):
```
<preamble, untagged>
You are a coding assistant running inside pi, a coding agent harness. Help users inspect files, run commands, and modify code.

<tools>
- read: Read file contents
- bash: Execute bash commands (ls, grep, find, etc.)
- edit: Make precise file edits with exact text replacement, including multiple disjoint edits in one call
- write: Create or overwrite files

Additional tools may be available.
</tools>

<rules>
- Use bash for file operations like ls, rg, find     (only if bash present and no grep/find/ls)
- <tool-contributed guidelines, deduped>
- Be concise in your responses
- Show file paths clearly when working with files
</rules>

<docs> ...pi docs paths (only needed for pi itself; ~10 lines) </docs>
<addendum>   (APPEND_SYSTEM.md content)  </addendum>
<project_context>  (AGENTS.md / CLAUDE.md files, each in <project_instructions path="..."> ) </project_context>
<skills> <available_skills><skill><name/><description/><location/></skill>...</available_skills> </skills>
<cwd>/abs/path</cwd>
```
Key points:
- The prompt is ~1 short paragraph + one bullet per tool + 2-4 rules. Full JSON schemas are NOT duplicated in the prompt; they travel in the provider's native `tools` array. The prompt only gets a one-line `promptSnippet` per tool.
- `customPrompt` replaces the preamble AND drops tools/rules/docs sections (`if (customPrompt) promptSections.preamble = customPrompt; else {...}`), so a project can fully own the prompt (`.pi/SYSTEM.md` or `~/.pi/agent/SYSTEM.md`; `.pi/APPEND_SYSTEM.md` appends). See `core/resource-loader.ts:1254-1275`.
- Prompt is persisted as a *system message with named sections*; later changes are stored as section patches (`sections: {name: text|null}`, `toolsAdded/toolsRemoved`) so the prompt stays cache-friendly and replayable (`diffSystemPromptSections`).
- Tools can be "hidden" (declared to the harness but omitted from tool list) via `hiddenTools`.
- For OfficeBuddy: write a ~150-token custom preamble, keep per-tool one-liners, add rules such as "Only files currently open in the editor can be edited", "Search with grep/find before reading", "Quote oldText exactly from a fresh read".

---

## 3. Agent loop (`agent/src/agent-loop.ts`, 952 lines; `agent/src/types.ts`)

Structure (nested loops, lines ~188-330):
- Outer `while(true)`: re-enters when queued follow-up messages exist (`getFollowUpMessages`).
- Inner `while (hasMoreToolCalls || pendingMessages.length>0)`: one iteration = one TURN = one assistant response + its tool executions.
  1. `prepareNextTurn` hook (compaction happens here), poll steering messages, emit `turn_start`.
  2. inject queued/steering user messages into context.
  3. `prepareRequest` hook; `streamAssistantResponse(...)`.
  4. stopReason `error|aborted` -> emit `turn_end`, `agent_end`, return.
  5. Tool calls -> `executeToolCalls` (or, if stopReason is `length`, `failToolCallsFromTruncatedMessage`).
  6. push toolResult messages, `finishTurn` hook (can return `{action:"end"|"continue"}`), poll steering.
- Ends when the assistant message has no tool calls and no queued messages.
- NO max-turns limit anywhere in the loop (grep for maxTurns/maxIterations finds nothing). Termination = model stops calling tools, abort signal, or hook returns `end`. For a small model you MUST add a turn cap (e.g. 8-12) and a repeated-identical-call detector via `finishTurn`.

Events (`AgentEvent`): `agent_start/end`, `turn_start/end`, `message_start/update/end` (update only for streaming assistant), `tool_execution_start/update/end {toolCallId, toolName, args, result, isError, durationMs}`. UI renders from these.

Streaming: provider adapters in `ai/src/api/*.ts` (OpenAI-compatible: `openai-completions.ts`) emit `AssistantMessageEvent`s incl. `toolcall_start`, `toolcall_delta`, `toolcall_end`; partial args are parsed incrementally with the tolerant parser above.

Tool execution config:
- `toolExecution: "sequential" | "parallel"` (default parallel; per-tool override `executionMode`). Use sequential for edits.
- `beforeToolCall(ctx, signal) -> { block?: boolean, reason?: string, terminate?: boolean } | undefined` - THE APPROVAL HOOK. Blocking yields an error tool result containing `reason`, which the model sees and can react to. Example `coding-agent/examples/extensions/permission-gate.ts`: `ctx.ui.select("Allow?", ["Yes","No"])`, returns `{block:true, reason:"Blocked by user"}` on No.
- `afterToolCall(ctx) -> {content?, details?, isError?, terminate?}` override results (e.g. extra truncation).
- `transformContext(messages, signal)` - rewrite/prune messages before each LLM call.
- `getSteeringMessages` (user types mid-run), `getFollowUpMessages`, queue modes `"all" | "one-at-a-time"`.
- Errors never throw out of the loop: unknown tool, validation failure, blocked, aborted all become `isError` toolResult messages so the model can retry.

Truncated-output safeguard (lines ~482-505): if the model hit the output token limit (`stopReason:"length"`) and produced tool calls, ALL are failed with:
> Tool call "{name}" was not executed: the response hit the output token limit, so its arguments may be truncated. Re-issue the tool call with complete arguments.
Very relevant to small models that ramble/cut off mid-JSON.

Tool-result truncation: done inside each tool (see 1.8) - head truncation with continuation hints (offset=, limit). No generic middleware truncation other than `afterToolCall`.

### Compaction (`coding-agent/src/core/compaction/compaction.ts`, `docs/compaction.md`)
- Trigger: `contextTokens > contextWindow - reserveTokens` (defaults `reserveTokens: 16384`, `keepRecentTokens: 20000`; `settings-defaults.ts`). Checked before a new prompt, between turns after tool results, and on provider overflow/length error (compact then retry once; `ai/src/utils/overflow.ts` detects overflow errors).
- Algorithm: walk backwards accumulating estimated tokens (`ai/src/utils/estimate.ts`, heuristic, no tokenizer needed) until `keepRecentTokens`; cut at a valid boundary (never between a tool call and its result; may split a long user-message span -> two summaries merged); LLM summarizes everything before the cut; stores `CompactionEntry{summary, firstKeptEntryId, tokensBefore, details:{readFiles,modifiedFiles}}`; next context = system + summary + kept messages. Repeated compaction does iterative update with `<previous-summary>`.
- Summary prompt (exact format, use as-is with a small model but shorten):
```
The messages above are a conversation to summarize. Create a structured context checkpoint summary that another LLM will use to continue the work.
Use this EXACT format:
## Goal
## Constraints & Preferences
## Progress
### Done / ### In Progress / ### Blocked
## Key Decisions
## Next Steps
## Critical Context
Keep each section concise. Preserve exact file paths, function names, and error messages.
```
  Update variant: "Update the existing structured summary with new information. RULES: PRESERVE all existing information... ADD new progress... UPDATE the Progress section... PRESERVE exact file paths..."
- Failure guard: a summary with `stopReason:"length"` is rejected (never persisted as truncated).
- Branch summarization (`branch-summarization.ts`) when navigating `/tree`.
- For OfficeBuddy with e.g. 8k-16k ctx: set reserve ~2k, keepRecent ~3k, or simply drop old tool results (see section 6).

---

## 4. Session storage

Format: JSONL, one entry per line, TREE via `id`/`parentId` (version 3). Doc: `coding-agent/docs/session-format.md`; code `coding-agent/src/core/session-manager.ts` (~2000 lines).

Location: `~/.pi/agent/sessions/--<cwd-with-slashes-as-dashes>--/<timestamp>_<uuid>.jsonl`.

Entries (all except header have `{type,id(8-hex),parentId,timestamp(ISO)}`):
```jsonl
{"type":"session","version":3,"id":"uuid","timestamp":"...","cwd":"/path","parentSession":"/path/orig.jsonl"}
{"type":"message","id":"a0b1c2d3","parentId":null,"timestamp":"...","message":{"role":"system","content":"","sections":{"preamble":"...","tools":"<tools>..."},"toolsAdded":[{"name":"read","description":"...","parameters":{}}],"timestamp":1733234400000}}
{"type":"message","id":"a1b2c3d4","parentId":"a0b1c2d3","message":{"role":"user","content":"Hello","timestamp":...}}
{"type":"message","id":"b2c3d4e5","parentId":"a1b2c3d4","message":{"role":"assistant","content":[{"type":"text","text":"Hi!"}],"api":"...","provider":"...","model":"...","usage":{...},"stopReason":"stop","timestamp":...}}
{"type":"message","id":"c3d4e5f6","parentId":"b2c3d4e5","message":{"role":"toolResult","toolCallId":"call_123","toolName":"bash","content":[{"type":"text","text":"output"}],"isError":false,"timestamp":...}}
{"type":"model_change","provider":"openai","modelId":"gpt-4o", ...}
{"type":"thinking_level_change","thinkingLevel":"high", ...}
{"type":"compaction","summary":"...","firstKeptEntryId":"c3d4e5f6","tokensBefore":50000,"details":{"readFiles":[],"modifiedFiles":[]}, ...}
{"type":"usage", "kind":"cache_warm", ...}
{"type":"session_info", "name":"..."}          // user-defined display name
```
Plus `branch_summary`, `context_edit` (omit entries from projection without deleting raw history), `custom`/`custom_message` (extension data). Context is rebuilt by walking leaf -> root, applying latest compaction. Append-only; branching = moving the leaf pointer (no file copy); `/fork`/`/clone` creates a new file with `parentSession`.

Listing/resume API: `SessionManager.list(cwd)`, `SessionManager.listAll(onProgress, signal)`, `continueRecent()`, `open(path)`, `create(...)`, `inMemory()`. `SessionInfo = { path, id, cwd, name?, parentSessionPath?, created: Date, modified: Date, messageCount, firstMessage, allMessagesText }` built by parsing each file with bounded concurrency and progressive partial results (`buildSessionInfosWithConcurrency`) - firstMessage/allMessagesText power the resume picker + search. CLI: `/resume` (Ctrl+D deletes to trash), `--session-id`, `--continue`.

OfficeBuddy takeaways: JSONL append-only with id/parentId is cheap, crash-safe and diffable; store an `edit_proposal` custom entry with the approval outcome (accepted/rejected/modified) so rejected edits are visible to the model in history. Keep the first-message/preview denormalized for the history list.

---

## 5. Local / small model support

- First-class llama.cpp provider: `coding-agent/docs/llama-cpp.md`. Talks to the `llama serve` ROUTER (default `http://127.0.0.1:9931`, env `LLAMA_BASE_URL`, `LLAMA_API_KEY`), lists/loads/unloads models via `/llama` command, downloads from HF (`owner/repo[:quant]`), models like `google/gemma-4-E2B-it-qat-q4_0-gguf` appear in the doc examples. Flags recommended: `-ngl all`, `-c 32768`, `--models-dir`, `--models-max`. Health check `GET /health`, `GET /models`.
- Transport: OpenAI-compatible chat completions (`ai/src/api/openai-completions.ts`) using the model's NATIVE tool calling (`tools` array, `tool_calls` deltas, `tool_choice`). There is NO prompt-based/XML/ReAct tool-call fallback for models without native tool calling (grep found none). Quirk handling is via `compat` flags in `models.json` (`coding-agent/docs/models-configuration.md`):
  - `supportsDeveloperRole`, `supportsStore`, `supportsReasoningEffort`, `supportsUsageInStreaming` (default true), `supportsFinishReason` (when false pi infers stop/toolUse at stream end), `maxTokensField` (`max_tokens` vs `max_completion_tokens`), `requiresToolResultName`, `requiresAssistantAfterToolResult`, `requiresNonNullAssistantContent` (send "" not null), `requiresToolsWithToolHistory` (send `"tools": []`), `requiresThinkingAsText` (convert thinking blocks to `<thinking>`), `requiresReasoningContentOnAssistantMessages`, `thinkingFormat` (`openai|qwen|chat-template|qwen-chat-template|string-thinking|...`), `chatTemplateKwargs` (sent as `chat_template_kwargs`, with `$var` for thinking.enabled/effort/budget), `thinkingTokenBudgetField`, `supportsOpenAIGrammarTools`.
  - `samplingParams` per model merged into every request body (temperature, top_k, min_p, repeat_penalty, ... llama.cpp extras) and `samplingParamsByThinkingLevel`.
  - Model entry: `contextWindow` (default 128000!), `maxTokens` (default 16384), `reasoning`, `input: ["text","image"]`, `cost`, `headers`.
- Constrained sampling: tool defs set `constrainedSampling:{type:"json_schema",strict:"prefer"}` (`ai/src/api/constrained-sampling.ts`, `ai/src/api/strict-tool-limits.ts`). It rewrites the schema to strict form (rejects `$ref/oneOf/allOf/not/if...`, requires `type` on every node, makes optionals nullable `anyOf null`) and sends `strict:true` when the provider supports it, otherwise falls back silently ("prefer"). Also grammar mode (`{type:"grammar", variants:{openai_lark: ...}}`) used by the codemode tool. For llama.cpp this is the main lever to stop a 2-4B Gemma from emitting malformed args; note llama.cpp's own `--jinja` + tool grammar is what actually enforces it server-side.
- Tolerant arg handling in-harness: streaming JSON repair, coercing validator, `prepareArguments` shims (edits-as-string, single-edit object, legacy oldText/newText; comment cites "Opus 4.6, GLM-5.1" misbehavior), truncated-call guard.
- Retry/backoff: `retry: { maxRetries: 3 ...}` in `settings-defaults.ts`, `ai/src/utils/retry.ts`, `provider-retry.ts`.
- Classification with small models (`docs/llama-cpp.md` "Classification"): `llama-cpp-classify` reads answers from next-token PROBABILITIES of single-token labels (letters / Yes-No / digits) - no generation. Tricks: state repeated twice (before and after questions) to help small models, per-request temperature on logits, prompt cache reuse across questions, `--ctx-checkpoints 32 --checkpoint-min-step 0` for hybrid models. Code: `ai/src/api/llama-cpp-classify.ts`. Useful for cheap routing in OfficeBuddy ("is this an edit request or a question?", "which open file does the user mean?") without tool calling.
- Another local doc: `docs/nvidia-rtx-llama-cpp.md`; `docs/virtual-models.md` (route one logical model to several physical ones).

Gap for us: if Gemma's llama.cpp chat template tool-calling is unreliable, pi offers no fallback; we would need our own (e.g. single constrained-JSON "action" per turn via GBNF/json_schema `response_format`, which sidesteps template-specific tool syntax).

---

## 6. Other ideas that fit a low-resource office assistant

1. Approval gate = `beforeToolCall` + `details.diff`. Pi computes `generateEditDiff` (display diff + unified patch + `firstChangedLine`) BEFORE writing. Implement: `edit` tool execute() builds the diff against the open buffer, calls the UI approval (Tauri event -> modal/inline diff in editor), writes only on accept; on reject return `isError` text like `Edit rejected by user: <optional reason>` so the model adapts. The streaming JSON parser can render the pending diff live.
2. Pluggable operations (`EditOperations`, `ReadOperations`, `WriteOperations`, `LsOperations` etc.): tools are written against an interface so FS can be swapped (they use it for SSH). We implement ops over an `OpenDocuments` registry: `read`/`edit` resolve ONLY paths in the editor's open-tab set; anything else -> `File is not open in the editor: {path}. Open it first.` `grep/find/ls` can be scoped to a workspace root (read-only).
3. Per-file mutation queue (`file-mutation-queue.ts`, 61 lines) to serialize edits.
4. Project context files: `AGENTS.md` / `CLAUDE.md` (also `AGENTS.override.md`) discovered walking up from cwd and injected as `<project_instructions path="...">`; global `~/.pi/agent/` copy. Office analog: a per-folder `OFFICEBUDDY.md` with house style, glossary, tone, template names. (`resource-loader.ts:215`)
5. SYSTEM.md / APPEND_SYSTEM.md override files - user-tunable prompt without code.
6. Skills (`docs/skills.md`, `core/skills.ts`): Agent-Skills-spec directories with `SKILL.md` + frontmatter (`name` <=64 chars, `description` <=1024, `disable-model-invocation`). Only name+description+path go into the prompt (progressive disclosure); model `read`s the SKILL.md when relevant; `/skill:name args` forces it. Prompt text: "The following skills provide specialized instructions for specific tasks. Use the read tool to load a skill's file when the task matches its description. Resolve relative paths against the skill's directory..." Good for "meeting-minutes", "email-reply", "translate-to-Estonian" playbooks without bloating context. For a tiny model, consider auto-selecting a skill via the classifier trick (sec. 5) rather than trusting it to read.
7. Prompt templates (`docs/prompt-templates.md`): Markdown files -> `/commands`, frontmatter `description`, `argument-hint`, substitutions like `${1:-default}`, `$@`. Cheap way to ship "Summarize", "Fix grammar", "Make formal" buttons for the editor.
8. `/compact [instructions]`, `/tree` branch navigation, `/fork`, `/resume`, `/name`: all session-level, map to chat-history UI.
9. Extension hook surface (`core/extensions/types.ts`, `examples/extensions/`): `permission-gate.ts`, `protected-paths.ts`, `confirm-destructive.ts`, `dirty-repo-guard.ts`, `tool-override.ts`, `truncated-tool.ts`, `todo.ts`, `plan-mode/`, `custom-compaction.ts`, `trigger-compact.ts`, `prompt-customizer.ts`. `protected-paths.ts` and `tool-override.ts` are the closest to "restrict tools to open files".
10. Tool allowlist CLI semantic: `--tools read,grep,find,ls`, `--no-tools`, patterns with `*`. Our equivalent is a fixed list.
11. Security docs: `coding-agent/docs/security.md` and `project-trust.ts` (project-local config only loads after trust granted) - relevant since a malicious document could carry prompt injection; treat tool results as data, keep edits approval-gated.
12. Token estimation without tokenizer (`ai/src/utils/estimate.ts`): chars/4 style heuristic, adequate for compaction triggers; for llama.cpp could use server `/tokenize` for accuracy.
13. Output size discipline: every tool returns a *notice telling the model how to get the rest* (offset/limit, narrow glob). Retain this; tune limits down for small ctx.

---

## 7. Suggested OfficeBuddy tool surface (derived)

| tool | origin | change |
|---|---|---|
| `read` | pi read | limit to open docs (+ optionally workspace files read-only); max ~300 lines/12KB; hints use `offset=` |
| `edit` | pi edit | keep `{path, edits:[{oldText,newText}]}` schema verbatim + prepareArguments shims + fuzzy fallback + exact error strings; ops over editor buffer; approval before apply |
| `grep` | pi grep | scoped to workspace, ripgrep in-process or Rust `grep` crate; limit 30 matches, 200 char lines |
| `find` | pi find | same, glob |
| `ls` | pi ls | same, limit 100 |
| `write`/`bash` | - | omit |

Prompt sketch (adapted from pi's structure):
```
You are OfficeBuddy, a writing and document assistant running locally. Help the user find information in their files and edit the documents they currently have open.

<tools>
- read: Read file contents
- grep: Search file contents for patterns
- find: Find files by glob pattern
- ls: List directory contents
- edit: Make precise text replacements in an open document (each change is shown to the user for approval)
</tools>
<rules>
- You can only edit files that are open in the editor
- Each edits[].oldText must exactly and uniquely match the file; read the file first
- Be concise
- Show file paths clearly
</rules>
<open_files>...</open_files>
```

## 8. Key file index

- Tools: `coding-agent/src/core/tools/{read,edit,edit-diff,write,ls,grep,find,bash,truncate,path-utils,file-mutation-queue,tool-definition-wrapper}.ts`
- System prompt: `coding-agent/src/core/system-prompt.ts`, loader `coding-agent/src/core/resource-loader.ts`
- Agent loop: `agent/src/agent-loop.ts`, `agent/src/agent.ts`, `agent/src/types.ts`
- Compaction: `coding-agent/src/core/compaction/{compaction,branch-summarization,utils}.ts`, `coding-agent/docs/compaction.md`
- Sessions: `coding-agent/src/core/session-manager.ts`, `coding-agent/docs/session-format.md`, `coding-agent/docs/sessions.md`
- Providers / local: `ai/src/api/openai-completions.ts`, `ai/src/api/constrained-sampling.ts`, `ai/src/api/llama-cpp-classify.ts`, `ai/src/utils/{validation,streaming-json,overflow,estimate,retry}.ts`, `coding-agent/docs/{llama-cpp,models-configuration,models}.md`
- Skills/templates: `coding-agent/src/core/skills.ts`, `coding-agent/src/core/prompt-templates.ts`, `coding-agent/docs/{skills,prompt-templates}.md`
- Examples: `coding-agent/examples/extensions/{permission-gate,protected-paths,tool-override,truncated-tool}.ts`
