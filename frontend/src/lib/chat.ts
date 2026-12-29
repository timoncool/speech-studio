/**
 * The Assistant panel (VideoSOS chat): the conversation, the model it runs on and what it cost, kept in this window's
 * storage; a message goes to the server, which runs the model with the studio's tools (or hands it to the connected
 * agent) and streams back the text, each tool call and how it ended.
 */

import { create } from "zustand";
import { persist } from "zustand/middleware";
import { ApiError, BASE, apiFetch, coded } from "./api";
import i18n from "./i18n";

export type ChatTool = { id: string; name: string; args: unknown; state: "running" | "ok" | "error"; summary: string };
export type ChatEntry = { id: string; role: "user" | "assistant"; text: string; tools: ChatTool[]; error: string | null };
export type ChatModel = { id: string; name: string; pricing?: { prompt?: string; completion?: string } | null };
export type Recipient = { assistant: "agent" | "openrouter" } | { assistant: "server"; server_id: string };
export type ChatModels = { models: ChatModel[]; default: string | null; has_key: boolean } & (
  | { assistant: "agent"; agent_connected: boolean; agent_polling: boolean }
  | { assistant: "server"; server_id: string }
  | { assistant: "openrouter" }
);
export type Provider = Recipient["assistant"];
export const DEFAULT_SERVER_URL = "http://127.0.0.1:11434";

export function validServerUrl(value: string) {
  if (!URL.canParse(value)) return false;
  const url = new URL(value);
  return (url.protocol === "http:" || url.protocol === "https:") && !url.username && !url.password && !url.search && !url.hash;
}

type LoadStage = "chat.models" | "server.models" | "server.key" | "mcp.status" | "assistant.settings";

export function loadFailure(error: unknown, provider: Provider | "unknown", stage: LoadStage = "chat.models") {
  const code = error instanceof ApiError && ["catalog", "server_unreachable", "invalid_response"].includes(error.code)
    ? error.code : error instanceof TypeError ? "network" : "unknown";
  const source = stage !== "chat.models" ? provider : code === "catalog" ? "openrouter" : code === "server_unreachable" ? "server" : provider;
  console.warn(stage, source, code);
  return source;
}

type Conversation = {
  entries: ChatEntry[];
  model: string;
  cost: number;
  localCount?: number;
};

type StoredChat = Conversation & {
  recipient?: string;
  archived?: Record<string, Conversation>;
};

type ChatState = StoredChat & {
  busy: boolean;
  setModel: (model: string) => void;
  clear: () => void;
};

let stopper: AbortController | null = null;

function conversation({ entries, model, cost, localCount }: Conversation): Conversation {
  return {
    entries: entries.map((entry) => ({
      ...entry,
      tools: entry.tools.map(({ id, name, state }) => ({ id, name, state, args: {}, summary: "" })),
    })),
    model,
    cost,
    localCount,
  };
}

function storedChat(state: StoredChat): StoredChat {
  return { ...conversation(state), recipient: state.recipient, archived: state.archived };
}

export const useChatStore = create<ChatState>()(
  persist<ChatState, [], [], StoredChat>(
    (set) => ({
      entries: [],
      model: "",
      cost: 0,
      recipient: undefined,
      archived: undefined,
      localCount: undefined,
      busy: false,
      setModel: (model) => set({ model }),
      clear: () => set({ entries: [], cost: 0, localCount: undefined }),
    }),
    {
      name: "speech-studio:chat",
      version: 1,
      partialize: storedChat,
      migrate: (state, version) => {
        if (version !== 0) throw new Error(`chat_version_unsupported:${version}`);
        return storedChat(state as StoredChat);
      },
    },
  ),
);

const newId = () => crypto.randomUUID().slice(0, 8);

function update(entryId: string, change: (entry: ChatEntry) => ChatEntry): void {
  useChatStore.setState((state) => ({ entries: state.entries.map((entry) => (entry.id === entryId ? change(entry) : entry)) }));
}

export const chatModels = (signal: AbortSignal, polling: boolean): Promise<ChatModels> =>
  apiFetch(`${BASE}/chat/models`, { signal, headers: polling ? { "x-hub-skip": "1" } : undefined }).then(coded<ChatModels>);

export function recipientKey(target: Recipient): string {
  return target.assistant === "server" ? `server:${target.server_id}` : target.assistant;
}

export function openConversation(target: ChatModels, serverModel: string) {
  const recipient = recipientKey(target);
  if (useChatStore.getState().recipient !== recipient) stopChat();
  const state = useChatStore.getState();
  if (state.recipient === recipient && target.assistant === "agent") return;
  const archived = { ...state.archived };
  let next: Conversation = state;
  if (!state.recipient) {
    // Unattributed history stays readable, but never becomes context for a recipient.
    next = { ...state, localCount: state.entries.length };
  } else if (state.recipient !== recipient) {
    archived[state.recipient] = conversation(state);
    next = archived[recipient] ?? { entries: [], cost: 0, model: "" };
    delete archived[recipient];
  }
  const listed = (id: string | null) => id && target.models.some(m => m.id === id) ? id : "";
  const model = target.assistant === "agent" ? "" : target.assistant === "server"
    ? listed(serverModel) : listed(next.model) || listed(target.default);
  useChatStore.setState({ entries: next.entries, cost: next.cost, localCount: next.localCount, model, recipient, archived });
}

/** Sent when the person changes who answers, so an open panel reads it again. */
export const ASSISTANT_CHANGED = "speech:assistant-changed";

export function assistantChanged(conflict = false) {
  stopChat();
  window.dispatchEvent(new CustomEvent(ASSISTANT_CHANGED, { detail: { conflict } }));
}

/** Stops the answer being written; the server stops with it once the stream is gone. */
export function stopChat(): void {
  if (!stopper) return;
  stopper.abort();
  stopper = null;
  useChatStore.setState(state => ({
    busy: false,
    entries: state.entries.map(finishTools),
  }));
}

function finishTools(entry: ChatEntry): ChatEntry {
  return { ...entry, tools: entry.tools.map(tool => tool.state === "running" ? { ...tool, state: "error", summary: "" } : tool) };
}

type ChatEvent = { type: string; text?: string; id?: string; name?: string; args?: unknown; ok?: boolean; message?: string; cost?: number };

// Only fixed guide resources can identify a step without echoing tool input or output.
function guideHint({ name, args }: ChatEvent): string {
  if (name !== "studio_guide" || !args || typeof args !== "object" || !("topic" in args) || Object.keys(args).length !== 1) return "";
  const { topic } = args;
  return topic === "tags" || topic === "podcast" || topic === "audiobook" ? `studio://guide/${topic}` : "";
}

/** Sends the person's message and follows the answer as the server streams it. */
export async function sendChat(text: string, projectId: string | null, language: string, target?: Recipient): Promise<void> {
  const state = useChatStore.getState();
  if (state.busy || !text.trim()) return;
  if (target && (state.recipient !== recipientKey(target) || (target.assistant === "server" && !target.server_id?.trim())
    || (target.assistant !== "agent" && !state.model.trim()))) return;
  if (!target && state.recipient) return;
  const history = state.entries.slice(state.localCount).filter((entry) => entry.text.trim()).map((entry) => ({ role: entry.role, content: entry.text }));
  const asked: ChatEntry = { id: newId(), role: "user", text: text.trim(), tools: [], error: null };
  const answer: ChatEntry = { id: newId(), role: "assistant", text: "", tools: [], error: null };
  useChatStore.setState({ entries: [...state.entries, asked, answer], busy: true });
  const request = new AbortController();
  stopper = request;
  try {
    const response = await apiFetch(`${BASE}/chat`, {
      method: "POST",
      headers: { "Content-Type": "application/json" },
      body: JSON.stringify({
        assistant: target?.assistant, server_id: target?.assistant === "server" ? target.server_id : undefined,
        model: state.model, messages: [...history, { role: "user", content: asked.text }], project_id: projectId, language,
      }),
      signal: request.signal,
    });
    if (request.signal.aborted) return;
    if (response.status === 409 && target) {
      useChatStore.setState({ entries: state.entries });
      assistantChanged(true);
      return;
    }
    if (!response.ok || !response.body) throw new Error("chat_failed");
    const reader = response.body.getReader();
    const decoder = new TextDecoder();
    let buffer = "";
    // the server tells the answer's cost so far after every step; the total of the chat grows by what is new
    let counted = 0;
    const addCost = (sofar: number | undefined) => {
      if (target && target.assistant !== "openrouter") return;
      const now = sofar ?? counted;
      useChatStore.setState((current) => ({ cost: current.cost + (now - counted) }));
      counted = now;
    };
    for (;;) {
      const { done, value } = await reader.read();
      if (done || request.signal.aborted) break;
      buffer += decoder.decode(value, { stream: true });
      let end: number;
      while ((end = buffer.indexOf("\n\n")) !== -1) {
        const block = buffer.slice(0, end);
        buffer = buffer.slice(end + 2);
        const data = block.split("\n").filter((line) => line.startsWith("data:")).map((line) => line.slice(5).trimStart()).join("\n");
        if (!data) continue;
        const event = JSON.parse(data) as ChatEvent;
        if (event.type === "text") update(answer.id, (entry) => ({ ...entry, text: entry.text + (event.text ?? "") }));
        else if (event.type === "tool") {
          const tool: ChatTool = { id: event.id ?? newId(), name: event.name ?? "", args: {}, state: "running", summary: guideHint(event) };
          update(answer.id, (entry) => ({ ...entry, tools: [...entry.tools, tool] }));
        } else if (event.type === "tool_done")
          update(answer.id, (entry) => ({
            ...entry,
            tools: entry.tools.map((tool) => (tool.id === event.id
              ? { ...tool, state: event.ok ? "ok" : "error", summary: event.ok ? tool.summary : "" }
              : tool)),
          }));
        else if (event.type === "cost") addCost(event.cost);
        else if (event.type === "done" || event.type === "error") {
          addCost(event.cost);
          if (event.type === "error") update(answer.id, (entry) => ({ ...entry, error: target ? i18n.t("assistantProvider.sendFailed") : event.message ?? "" }));
        }
      }
    }
  } catch {
    if (!request.signal.aborted) update(answer.id, (entry) => ({ ...entry, error: i18n.t("assistantProvider.sendFailed") }));
  } finally {
    if (stopper === request) {
      stopper = null;
      update(answer.id, finishTools);
      useChatStore.setState({ busy: false });
    }
  }
}
