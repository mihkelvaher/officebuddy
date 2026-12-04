// Chat sessions, tabs and streaming state. OWNER: workstream E2.
import {
  cancelChat,
  createConversation,
  getMessages,
  listConversations,
  renameConversation,
  sendMessage,
  setConversationFlags,
  type ChatEvent,
  type ChatMessage,
  type ContextItem,
  type Conversation,
  type ToolCallInfo,
} from "$lib/api";
import { workspace } from "$lib/stores/workspace.svelte";
import { proposals } from "$lib/stores/proposals.svelte";
import { t } from "$lib/i18n";
import { errorText, friendlyError, isNoModelError } from "$lib/settings/ui";

export interface UiMessage extends ChatMessage {
  streaming?: boolean;
  /** proposal ids shown under this message */
  proposalIds?: string[];
}

export interface MemorySuggestion {
  id: number;
  kind: "memory" | "glossary";
  text: string;
  term?: string | null;
  state: "open" | "saving" | "saved" | "dismissed";
}

export interface ChatError {
  text: string;
  noModel: boolean;
}

export interface Session {
  /** conversation id, or "new-…" for a draft that has not been sent yet */
  id: string;
  title: string;
  messages: UiMessage[];
  loaded: boolean;
  loading: boolean;
  busy: boolean;
  error: ChatError | null;
  suggestions: MemorySuggestion[];
  draftText: string;
  /** files / pinned selections attached in the composer (per tab, so they never go to another conversation) */
  attachments: ContextItem[];
}

interface StoredTab {
  id: string;
  title: string;
}

const TABS_KEY = "officebuddy.chat.tabs";
const ACTIVE_KEY = "officebuddy.chat.active";
let seq = 1;

export function isDraftId(id: string) {
  return id.startsWith("new-");
}

function newDraftId() {
  return `new-${Date.now().toString(36)}-${seq++}`;
}

function nowIso() {
  return new Date().toISOString();
}

class ChatStore {
  conversations = $state<Conversation[]>([]);
  conversationsLoaded = $state(false);
  tabs = $state<string[]>([]);
  activeId = $state<string | null>(null);
  sessions = $state<Record<string, Session>>({});
  private initialized = false;
  private suggestionSeq = 1;

  get active(): Session | null {
    return this.activeId ? (this.sessions[this.activeId] ?? null) : null;
  }

  init() {
    if (this.initialized) return;
    this.initialized = true;
    let stored: StoredTab[] = [];
    let active: string | null = null;
    try {
      stored = JSON.parse(localStorage.getItem(TABS_KEY) ?? "[]");
      active = localStorage.getItem(ACTIVE_KEY);
    } catch {
      stored = [];
    }
    for (const tab of stored) {
      if (!tab?.id || isDraftId(tab.id)) continue;
      this.sessions[tab.id] = this.blankSession(tab.id, tab.title);
      this.tabs.push(tab.id);
    }
    if (!this.tabs.length) this.newChat();
    else this.activate(active && this.tabs.includes(active) ? active : this.tabs[0]);
    // include archived ones: an archived conversation can still be open in a tab and must not be closed as "deleted"
    this.refreshConversations(true).then((ok) => {
      if (!ok) return;
      // drop tabs whose conversation was deleted elsewhere; sync titles
      for (const id of [...this.tabs]) {
        if (isDraftId(id)) continue;
        const c = this.conversations.find((x) => x.id === id);
        if (!c) this.closeTab(id);
        else this.sessions[id].title = c.title;
      }
    });
  }

  private blankSession(id: string, title: string): Session {
    return { id, title, messages: [], loaded: isDraftId(id), loading: false, busy: false, error: null, suggestions: [], draftText: "", attachments: [] };
  }

  private persist() {
    try {
      const tabs: StoredTab[] = this.tabs.filter((id) => !isDraftId(id)).map((id) => ({ id, title: this.sessions[id]?.title ?? "" }));
      localStorage.setItem(TABS_KEY, JSON.stringify(tabs));
      if (this.activeId && !isDraftId(this.activeId)) localStorage.setItem(ACTIVE_KEY, this.activeId);
    } catch {
      /* ignore */
    }
  }

  async refreshConversations(includeArchived = false): Promise<boolean> {
    try {
      this.conversations = await listConversations(includeArchived);
      this.conversationsLoaded = true;
      return true;
    } catch {
      return false;
    }
  }

  newChat() {
    // reuse an empty draft tab if there is one
    const empty = this.tabs.find((id) => isDraftId(id) && !this.sessions[id]?.messages.length);
    if (empty) {
      this.activate(empty);
      return;
    }
    const id = newDraftId();
    this.sessions[id] = this.blankSession(id, ""); // empty: the tab shows t("chat.newChat") so it follows the UI language
    this.tabs.push(id);
    this.activate(id);
  }

  /** Open a conversation in a tab (or focus it). */
  open(id: string) {
    if (!this.tabs.includes(id)) {
      const c = this.conversations.find((x) => x.id === id);
      if (!this.sessions[id]) this.sessions[id] = this.blankSession(id, c?.title ?? t("chat.untitled"));
      // replace an empty draft tab instead of piling up tabs
      const emptyIdx = this.tabs.findIndex((x) => isDraftId(x) && !this.sessions[x]?.messages.length);
      if (emptyIdx >= 0) {
        delete this.sessions[this.tabs[emptyIdx]];
        this.tabs[emptyIdx] = id;
      } else this.tabs.push(id);
    }
    this.activate(id);
  }

  activate(id: string) {
    this.activeId = id;
    this.persist();
    const s = this.sessions[id];
    if (s && !s.loaded && !s.loading) this.loadMessages(id);
  }

  closeTab(id: string) {
    const idx = this.tabs.indexOf(id);
    if (idx < 0) return;
    this.tabs.splice(idx, 1);
    const s = this.sessions[id];
    if (s && !s.busy) delete this.sessions[id];
    if (this.activeId === id) {
      const next = this.tabs[Math.min(idx, this.tabs.length - 1)];
      if (next) this.activate(next);
      else this.newChat();
    }
    this.persist();
  }

  async loadMessages(id: string) {
    const s = this.sessions[id];
    if (!s) return;
    s.loading = true;
    try {
      const msgs = await getMessages(id);
      if (this.sessions[id] !== s) return;
      s.messages = msgs.filter((m) => m.role !== "tool").map((m) => this.fromStored(m));
      s.loaded = true;
      s.error = null;
    } catch (e) {
      s.error = { text: friendlyError(e), noModel: false };
    } finally {
      s.loading = false;
    }
  }

  private fromStored(m: ChatMessage): UiMessage {
    const ids: string[] = [];
    for (const p of m.proposals ?? []) {
      proposals.remember(p);
      ids.push(p.id);
    }
    return { ...m, proposalIds: ids };
  }

  // ───────────── conversation management (history) ─────────────

  async rename(id: string, title: string) {
    title = title.trim();
    if (!title) return;
    await renameConversation(id, title);
    const c = this.conversations.find((x) => x.id === id);
    if (c) c.title = title;
    if (this.sessions[id]) this.sessions[id].title = title;
    this.persist();
  }

  async setFlags(id: string, pinned: boolean, archived: boolean) {
    await setConversationFlags(id, pinned, archived);
    const c = this.conversations.find((x) => x.id === id);
    if (c) {
      c.pinned = pinned;
      c.archived = archived;
    }
  }

  async remove(id: string) {
    await proposals.deleteConversation(id);
    this.conversations = this.conversations.filter((c) => c.id !== id);
    if (this.tabs.includes(id)) this.closeTab(id);
    delete this.sessions[id];
  }

  // ───────────── sending ─────────────

  /** Tab double-click → rename (drafts have no conversation yet, so they only change locally). */
  async renameTab(id: string, title: string) {
    title = title.trim();
    if (!title) return;
    if (isDraftId(id)) {
      if (this.sessions[id]) this.sessions[id].title = title;
      return;
    }
    await this.rename(id, title);
  }

  async send(text: string, context: ContextItem[]) {
    const sid = this.activeId;
    if (!sid) return;
    let s = this.sessions[sid];
    if (!s || s.busy) return;
    text = text.trim();
    if (!text) return;
    s.error = null;
    s.busy = true;

    // Drafts become real conversations on first send.
    let convId = s.id;
    if (isDraftId(convId)) {
      try {
        const conv = await createConversation();
        convId = conv.id;
        // a draft the user already named keeps that name (otherwise the backend titles it after the reply)
        if (s.title && !conv.title) await renameConversation(conv.id, s.title).catch(() => {});
        const idx = this.tabs.indexOf(sid);
        // Provisional tab title (same rule as the backend's title_from) until "titleChanged" arrives.
        const moved: Session = { ...$state.snapshot(s), id: convId, title: conv.title || s.title || titleFrom(text), loaded: true };
        delete this.sessions[sid];
        this.sessions[convId] = moved;
        if (idx >= 0) this.tabs[idx] = convId;
        if (this.activeId === sid) this.activeId = convId;
        this.conversations = [conv, ...this.conversations.filter((c) => c.id !== conv.id)];
        this.persist();
        s = this.sessions[convId];
      } catch (e) {
        s.busy = false;
        if (!s.draftText) s.draftText = text;
        s.error = { text: isNoModelError(e) ? t("chat.err.noModel") : friendlyError(e), noModel: isNoModelError(e) };
        return;
      }
    }

    const tempId = `local-${seq++}`;
    s.messages.push({ id: tempId, conversationId: convId, role: "user", content: text, createdAt: nowIso(), context });

    let openDocs: Awaited<ReturnType<typeof workspace.getOpenDocs>> = [];
    try {
      openDocs = await workspace.getOpenDocs();
    } catch {
      openDocs = [];
    }

    try {
      await sendMessage(convId, text, context, openDocs, (e) => this.onEvent(convId, tempId, e));
    } catch (e) {
      const current = this.sessions[convId];
      if (current) {
        current.error = { text: isNoModelError(e) ? t("chat.err.noModel") : friendlyError(e), noModel: isNoModelError(e) };
        current.busy = false;
        current.messages = current.messages.filter((m) => m.id !== tempId);
        if (!current.draftText) current.draftText = text;
      }
    }
  }

  async stop() {
    const s = this.active;
    if (!s || !s.busy || isDraftId(s.id)) return;
    try {
      await cancelChat(s.id);
    } catch {
      /* ignore */
    }
  }

  private touchConversation(id: string) {
    const c = this.conversations.find((x) => x.id === id);
    if (c) c.updatedAt = nowIso();
  }

  private findMsg(s: Session, id: string): UiMessage | undefined {
    for (let i = s.messages.length - 1; i >= 0; i--) if (s.messages[i].id === id) return s.messages[i];
    return undefined;
  }

  private ensureAssistant(s: Session, convId: string, messageId: string): UiMessage {
    let m = this.findMsg(s, messageId);
    if (!m) {
      s.messages.push({ id: messageId, conversationId: convId, role: "assistant", content: "", createdAt: nowIso(), toolCalls: [], proposalIds: [], reasoning: null, streaming: true });
      m = s.messages[s.messages.length - 1];
    }
    return m;
  }

  private upsertCall(m: UiMessage, call: ToolCallInfo) {
    if (!m.toolCalls) m.toolCalls = [];
    const idx = m.toolCalls.findIndex((c) => c.id === call.id);
    if (idx >= 0) m.toolCalls[idx] = call;
    else m.toolCalls.push(call);
  }

  private onEvent(convId: string, tempId: string, e: ChatEvent) {
    const s = this.sessions[convId];
    if (!s) return;
    switch (e.type) {
      case "userMessage": {
        const idx = s.messages.findIndex((m) => m.id === tempId);
        const msg: UiMessage = { ...e.message, context: e.message.context ?? s.messages[idx]?.context };
        if (idx >= 0) s.messages[idx] = msg;
        else s.messages.push(msg);
        break;
      }
      case "assistantStart":
        this.ensureAssistant(s, convId, e.messageId).streaming = true;
        break;
      case "delta": {
        const m = this.ensureAssistant(s, convId, e.messageId);
        m.content += e.text;
        break;
      }
      case "contentReset": {
        // a tool call the model wrote as text was taken out of the answer
        this.ensureAssistant(s, convId, e.messageId).content = e.text;
        break;
      }
            case "reasoningDelta": {
        const m = this.ensureAssistant(s, convId, e.messageId);
        m.reasoning = (m.reasoning ?? "") + e.text;
        break;
      }
      case "toolStart":
      case "toolEnd":
        this.upsertCall(this.ensureAssistant(s, convId, e.messageId), e.call);
        break;
      case "proposal": {
        proposals.add(e.proposal);
        let m = this.findMsg(s, e.proposal.messageId);
        if (!m) m = [...s.messages].reverse().find((x) => x.role === "assistant");
        if (!m) m = this.ensureAssistant(s, convId, e.proposal.messageId);
        if (!m.proposalIds) m.proposalIds = [];
        if (!m.proposalIds.includes(e.proposal.id)) m.proposalIds.push(e.proposal.id);
        break;
      }
      case "memorySuggestion":
        s.suggestions.push({ id: this.suggestionSeq++, kind: e.kind, text: e.text, term: e.term ?? null, state: "open" });
        break;
      case "titleChanged": {
        const c = this.conversations.find((x) => x.id === e.conversationId);
        if (c) c.title = e.title;
        const ss = this.sessions[e.conversationId];
        if (ss) ss.title = e.title;
        this.persist();
        break;
      }
      case "done": {
        s.busy = false;
        this.touchConversation(convId);
        const m = this.findMsg(s, e.messageId);
        if (m) m.streaming = false;
        if (!this.tabs.includes(convId)) delete this.sessions[convId];
        break;
      }
      case "error":
        s.error = { text: isNoModelError(e.message) ? t("chat.err.noModel") : friendlyError(e.message), noModel: isNoModelError(e.message) };
        for (const m of s.messages) if (m.streaming) m.streaming = false;
        break;
    }
  }

  /** for debugging */
  describeError(e: unknown) {
    return errorText(e);
  }
}

export const chat = new ChatStore();

/** First words of the first message, like the backend's chat::agent::title_from. */
export function titleFrom(text: string): string {
  const words = text.split(/\s+/).filter(Boolean);
  let t = words.slice(0, 6).join(" ").replace(/[,;:.\-]+$/, "");
  if (t.length > 60) t = t.slice(0, 59) + "…";
  if (words.length > 6 && !t.endsWith("…")) t += "…";
  return t;
}
