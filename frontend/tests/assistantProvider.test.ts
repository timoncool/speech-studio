import { act, createElement } from "react";
import { beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import type {} from "../src/i18next";
import type {} from "../src/locales/additions/assistantProvider";
import type {} from "../src/locales/additions/mcpProfiles";
import type { Selection } from "../src/lib/api";
import type { ChatModels, Provider } from "../src/lib/chat";
import type { Profiles } from "../src/lib/mcpProfiles";
import translations from "../src/locales/additions/assistantProvider.json";
import { mount } from "./support/mounted";

const origin = "http://127.0.0.1:49327";
const liveSources = new Set<LiveSource>();
class LiveSource {
  onmessage: ((event: MessageEvent<string>) => void) | null = null;

  constructor(url: string) {
    expect(url).toBe(`${origin}/speech/live`);
    liveSources.add(this);
  }

  close() {
    liveSources.delete(this);
  }
}
vi.stubEnv("VITE_API", origin);
vi.stubGlobal("EventSource", LiveSource);
vi.stubGlobal("fetch", vi.fn(async () => Response.json({})));
const { default: AgentPanel } = await import("../src/components/AgentPanel");
const { default: AssistantPanel } = await import("../src/components/AssistantPanel");
const { default: i18n } = await import("../src/lib/i18n");
const { ASSISTANT_CHANGED, useChatStore } = await import("../src/lib/chat");
const { useCloudConsent } = await import("../src/lib/cloudConsent");
const { OPEN_SETTINGS_EVENT } = await import("../src/lib/settingsNav");
vi.unstubAllEnvs();
vi.unstubAllGlobals();

const ui = translations.ru.assistantProvider;
const addressA = "http://127.0.0.1:11434";
const addressB = "https://second.invalid/v1";
const marker = "synthetic-secret-value";
const detail = `error sending request for url https://proxy.invalid/?key=${marker}: tunnel error`;
const chatKey = "speech-studio:chat";
const profiles: Profiles = {
  revision: "r1", default: "live", available: ["studio_read", "studio_write", "studio_batch"],
  profiles: [
    { id: "live", base: null, tools: ["studio_read"], instructions: "Read", instruction_bytes: 4, schema_bytes: 458 },
    { id: "mine", base: "live", tools: ["studio_read"], instructions: "Notes", instruction_bytes: 5, schema_bytes: 458 },
  ],
};
const cloud: ChatModels = { assistant: "openrouter", models: [{ id: "cloud", name: "Paid" }], default: "cloud", has_key: true };
const agent: ChatModels = { assistant: "agent", models: [], default: null, has_key: false, agent_connected: true, agent_polling: false };
const server: ChatModels = {
  assistant: "server", server_id: "opaque-A", has_key: false, default: "first",
  models: [{ id: "first", name: "One" }, { id: "second", name: "Two" }],
};

const models = vi.fn<() => Promise<Response>>();
const capabilities = vi.fn<() => Promise<Response>>();
const post = vi.fn<() => Promise<Response>>();
let selection: Selection;
let catalog: ChatModels;
let failSave: boolean;
let missingProfiles: boolean;
let statusFailed: boolean;
let listFailed: boolean;
let keyFailed: boolean;
let consents: number;
let targets: string[];
const warning = () => vi.spyOn(console, "warn").mockImplementation(() => {});
const unexpected: string[] = [];

function failure(error: string, status = 502) {
  return Response.json({ error, detail }, { status });
}

function sse(text: string) {
  return new Response([
    { type: "tool", name: "studio_batch", id: "one", args: { text: marker } },
    { type: "tool_done", id: "one", ok: true, summary: marker },
    { type: "text", text }, { type: "done", cost: 0.25 },
  ].map(event => `data: ${JSON.stringify(event)}\n\n`).join(""));
}

const transport = vi.fn<typeof fetch>(async (input, init) => {
  const url = new URL(String(input), origin);
  if (url.origin !== origin) throw new Error("Unexpected origin");
  switch (url.pathname) {
    case "/settings/ui-lang": return Response.json({});
    case "/setup/status":
      expect(url.search).toBe("");
      return Response.json({ engine_capabilities: { schema: 1, routes: [] } });
    case "/speech/say/voice": return Response.json({ engine: "", voice: null, params: null });
    case "/engines": return Response.json({ engines: [] });
    case "/engine/capabilities": return capabilities();
    case "/mcp/status": return statusFailed ? failure(marker) : Response.json({ agent_connected: true, window_open: true });
    case "/mcp/profiles": return missingProfiles ? new Response("missing", { status: 404 }) : Response.json(profiles);
    case "/engine/select": {
      if (failSave) return failure(marker);
      const { key, value } = JSON.parse(String(init?.body));
      selection[key] = value;
      if (key === "assistant") catalog = value === "agent" ? agent : value === "server" ? server : cloud;
      return Response.json(selection);
    }
    case "/engine/server/key": return keyFailed ? failure(marker) : Response.json({ configured: init?.method === "PUT" });
    case "/engine/server/models": return listFailed ? failure("server_unreachable") : Response.json({ models: ["first", "second"] });
    case "/chat/models": return models();
    case "/chat": return post();
    default:
      unexpected.push(url.pathname);
      throw new Error(`Unexpected request: ${url.pathname}`);
  }
});

function calls(path: string, method = "GET") {
  return transport.mock.calls.filter(([input, init]) =>
    new URL(String(input), origin).pathname === path && (init?.method ?? "GET") === method);
}

function bodies(path = "/chat", method = "POST") {
  return calls(path, method).map(([, init]) => JSON.parse(String(init?.body)));
}

beforeEach(async () => {
  const previousLanguage = i18n.language;
  vi.stubGlobal("EventSource", LiveSource);
  vi.stubGlobal("fetch", transport);
  await i18n.changeLanguage("ru");
  transport.mockClear();
  unexpected.length = 0;
  selection = { assistant: "server", srv_url: addressA, llm_provider: "local", srv_llm: "director", assistant_model: "cloud" };
  catalog = server;
  failSave = missingProfiles = statusFailed = listFailed = keyFailed = false;
  capabilities.mockReset().mockImplementation(async () => Response.json({ selection }));
  models.mockReset().mockImplementation(async () => Response.json(catalog));
  post.mockReset().mockImplementation(async () => sse("Reply"));
  consents = 0;
  const unsubscribe = useCloudConsent.subscribe(({ asking }) => { if (asking) consents++; });
  targets = [];
  const settings = (event: Event) => targets.push((event as CustomEvent<string>).detail);
  window.addEventListener(OPEN_SETTINGS_EVENT, settings);
  onTestFinished(async () => {
    unsubscribe();
    window.removeEventListener(OPEN_SETTINGS_EVENT, settings);
    useCloudConsent.setState({ asking: null });
    useChatStore.setState(useChatStore.getInitialState());
    localStorage.removeItem(chatKey);
    vi.useRealTimers();
    vi.restoreAllMocks();
    await i18n.changeLanguage(previousLanguage);
    try {
      expect(liveSources.size).toBe(0);
      expect(globalThis.fetch).toBe(transport);
      expect(unexpected).toEqual([]);
      expect(transport.mock.calls.every(([url]) => new URL(String(url), origin).origin === origin)).toBe(true);
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

const panel = () => mount(createElement(AssistantPanel, { onClose: vi.fn() }));
const chatModel = (root: Element) => root.querySelector<HTMLSelectElement>(`select[aria-label="${i18n.t("chat.model")}"]`)!;
function button(root: Element, label: string) {
  return [...root.querySelectorAll("button")].find(b => (b.getAttribute("aria-label") || b.textContent) === label)!;
}
const click = (element: HTMLElement) => act(async () => element.click());
const radio = (root: Element, value: Provider) => root.querySelector<HTMLInputElement>(`input[name="assistant"][value="${value}"]`)!;
const select = (control: HTMLSelectElement, value: string) => act(async () => {
  control.value = value;
  control.dispatchEvent(new Event("change", { bubbles: true }));
});
const type = (input: HTMLTextAreaElement | HTMLInputElement, value: string) => act(async () => {
  const prototype = input instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
  Object.getOwnPropertyDescriptor(prototype, "value")!.set!.call(input, value);
  input.dispatchEvent(new Event("input", { bubbles: true }));
});
async function enter(root: Element, text: string) {
  const input = root.querySelector("textarea")!;
  await type(input, text);
  await act(async () => {
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }));
  });
}
function switchTo(next: ChatModels) {
  return act(async () => {
    catalog = next;
    selection.assistant = next.assistant;
    window.dispatchEvent(new Event(ASSISTANT_CHANGED));
  });
}

function checkPrivate(root: Element, diagnostics: unknown) {
  for (const output of [root.outerHTML, JSON.stringify(diagnostics), JSON.stringify(localStorage), localStorage.getItem(chatKey) || ""]) {
    expect(output).not.toMatch(/proxy\.invalid|tunnel error|error sending request|key=|synthetic-secret-value/);
  }
  expect(calls("/journal", "POST")).toHaveLength(0);
}

describe("Assistant settings", () => {
  it("clears the key read error only after the retry succeeds", async () => {
    const warn = warning();
    keyFailed = true;
    const { container } = await mount(createElement(AgentPanel));
    const secret = container.querySelector<HTMLInputElement>("[data-mcp-secret]")!;
    expect(secret.disabled).toBe(true);
    expect(container.textContent).toContain(ui.keyFailed);
    expect(warn.mock.calls).toEqual([["server.key", "server", "unknown"]]);
    keyFailed = false;
    await click(button(container, ui.retry));
    expect(calls("/engine/server/key")).toHaveLength(2);
    expect(secret.disabled).toBe(false);
    expect(container.textContent).not.toContain(ui.keyFailed);
    expect(button(container, ui.retry)).toBeUndefined();
    checkPrivate(container, warn.mock.calls);
  });

  it("dismisses a failed URL save when blur restores the saved address without another write", async () => {
    const { container } = await mount(createElement(AgentPanel));
    const address = container.querySelector<HTMLInputElement>(`input[aria-label="${i18n.t("providers.serverUrl")}"]`)!;
    failSave = true;
    address.focus();
    await type(address, addressB);
    await act(async () => address.blur());
    expect(container.textContent).toContain(ui.saveFailed);
    expect(selection.srv_url).toBe(addressA);
    address.focus();
    await type(address, addressA);
    await act(async () => address.blur());
    expect(container.textContent).not.toContain(ui.saveFailed);
    expect(address.value).toBe(addressA);
    expect(bodies("/engine/select")).toEqual([{ key: "srv_url", value: addressB }]);
    expect(new URL(String(calls("/engine/server/key").at(-1)![0])).searchParams.get("url")).toBe(addressA);
    expect(post).not.toHaveBeenCalled();
  });

  it("keeps the real profile editor independent of confirmed and rejected recipient changes", async () => {
    selection.assistant = "agent";
    const changed = vi.fn();
    window.addEventListener(ASSISTANT_CHANGED, changed);
    onTestFinished(() => window.removeEventListener(ASSISTANT_CHANGED, changed));
    const { container } = await mount(createElement(AgentPanel));
    const field = (label: string) => [...container.querySelectorAll("label")]
      .find(item => item.firstChild?.textContent === label)!.querySelector("select")!;
    const view = field(i18n.t("mcpProfiles.view"));
    const client = field(i18n.t("mcpProfiles.client"));
    await select(view, "mine");
    await select(client, "cursor");
    await select(field(i18n.t("mcpProfiles.target")), "mine");
    expect(radio(container, "agent").checked).toBe(true);
    expect(bodies("/engine/select")).toEqual([]);
    await click(button(container, i18n.t("mcpProfiles.edit")));
    const editor = container.querySelector("textarea")!;
    await type(editor, "Незаконченный текст");
    const unchanged = () => {
      expect(container.querySelector("textarea")).toBe(editor);
      expect(editor.value).toBe("Незаконченный текст");
      expect(view.value).toBe("mine");
      expect(client.value).toBe("cursor");
      expect(calls("/mcp/profiles", "PUT")).toHaveLength(0);
      expect(calls("/mcp/profiles")).toHaveLength(1);
      expect(models).not.toHaveBeenCalled();
      expect(post).not.toHaveBeenCalled();
    };
    await click(radio(container, "server"));
    expect(changed).toHaveBeenCalledOnce();
    expect(radio(container, "server").checked).toBe(true);
    unchanged();
    failSave = true;
    await click(radio(container, "openrouter"));
    expect(changed).toHaveBeenCalledOnce();
    expect(radio(container, "server").checked).toBe(true);
    expect(container.textContent).toContain(ui.saveFailed);
    expect(container.outerHTML).not.toContain(marker);
    unchanged();
    expect(bodies("/engine/select")).toEqual([{ key: "assistant", value: "server" }, { key: "assistant", value: "openrouter" }]);
  });

  it("works without the profile route, retries MCP status and scopes the optional key to the saved URL", async () => {
    const warn = warning();
    missingProfiles = statusFailed = true;
    selection = { assistant: "agent", llm_provider: "local", srv_llm: "director" };
    const { container } = await mount(createElement(AgentPanel));
    expect(container.textContent).toContain(ui.agentFailed);
    expect(warn.mock.calls).toEqual([["mcp.status", "agent", "unknown"]]);
    statusFailed = false;
    await click(button(container, ui.retry));
    expect(container.textContent).not.toContain(ui.agentFailed);
    listFailed = true;
    await click(radio(container, "server"));
    expect(container.textContent).toContain(ui.serverFailed);
    expect(warn.mock.calls[1]).toEqual(["server.models", "server", "server_unreachable"]);
    listFailed = false;
    await click(button(container, i18n.t("providers.refreshModels")));
    expect(container.textContent).not.toContain(ui.serverFailed);
    const address = container.querySelector<HTMLInputElement>(`input[aria-label="${i18n.t("providers.serverUrl")}"]`)!;
    expect(address.value).toBe(addressA);
    address.focus();
    await type(address, addressB);
    await act(async () => address.blur());
    const secret = container.querySelector<HTMLInputElement>("[data-mcp-secret]")!;
    expect(secret.type).toBe("password");
    await type(secret, marker);
    await click(button(container, i18n.t("providers.save")));
    expect(secret.value).toBe("");
    expect(bodies("/engine/server/key", "PUT")).toEqual([{ api_key: marker, url: addressB }]);
    expect(bodies("/engine/select")).toEqual([{ key: "assistant", value: "server" }, { key: "srv_url", value: addressB }]);
    expect(new URL(String(calls("/engine/server/models").at(-1)![0])).searchParams.get("url")).toBe(addressB);
    expect(transport.mock.calls.every(([url]) => !String(url).includes(marker))).toBe(true);
    expect(selection).toMatchObject({ llm_provider: "local", srv_llm: "director" });
    checkPrivate(container, warn.mock.calls);
  });
});

describe("Assistant catalog", () => {
  it.each([
    [cloud, "catalog", ui.openrouterFailed, "cloud:key"],
    [server, "server_unreachable", ui.serverFailed, "agent"],
  ] as const)("retries only the failed $assistant catalog", async (next, code, message, destination) => {
    const warn = warning();
    catalog = next;
    selection.assistant = next.assistant;
    useChatStore.setState({ entries: [{ role: "user", id: "private", text: "private-history", tools: [], error: null }] });
    models.mockResolvedValueOnce(failure(code));
    const { container } = await panel();
    expect(container.querySelector('[role="alert"]')!.textContent).toBe(message);
    expect(container.querySelector("form")).toBeNull();
    if (next.assistant === "server") expect(container.textContent).toContain(addressA);
    expect(warn.mock.calls).toEqual([["chat.models", next.assistant, code]]);
    expect(JSON.stringify(warn.mock.calls)).not.toContain("private-history");
    checkPrivate(container, warn.mock.calls);
    await click(button(container, ui.settings));
    expect(targets).toEqual([destination]);
    const retry = button(container, ui.retry);
    retry.focus();
    expect(document.activeElement).toBe(retry);
    expect(retry.type).toBe("button");
    await click(retry);
    expect(container.querySelector('[role="alert"]')).toBeNull();
    expect(chatModel(container).value).toBe(next.default);
    expect(warn).toHaveBeenCalledOnce();
    expect(calls("/chat/models")).toHaveLength(next.assistant === "server" ? 3 : 2);
    expect(transport.mock.calls.every(([, init]) => !init?.method || init.method === "GET")).toBe(true);
    expect(consents).toBe(0);
    checkPrivate(container, warn.mock.calls);
  });

  it("reports an unstructured failure without treating the response body as a provider or message", async () => {
    const warn = warning();
    models.mockResolvedValueOnce(new Response(detail, { status: 502 }));
    const { container } = await panel();
    expect(container.querySelector('[role="alert"]')!.textContent).toBe(ui.serverFailed);
    expect(warn.mock.calls).toEqual([["chat.models", "server", "unknown"]]);
    checkPrivate(container, warn.mock.calls);
    await click(button(container, ui.retry));
    expect(chatModel(container).value).toBe("first");
    expect(post).not.toHaveBeenCalled();
    expect(consents).toBe(0);
  });

  it("ignores a late failure and a late success after a recipient change", async () => {
    const warn = warning();
    let reject!: (error: Error) => void;
    let resolve!: (value: Response) => void;
    models.mockReturnValueOnce(new Promise((_, fail) => { reject = fail; }))
      .mockReturnValueOnce(new Promise(done => { resolve = done; }));
    const { container } = await panel();
    await switchTo(agent);
    await switchTo(cloud);
    await act(async () => { reject(new Error(detail)); resolve(Response.json(agent)); });
    expect(warn).not.toHaveBeenCalled();
    expect(calls("/chat/models").slice(0, 2).every(([, init]) => init?.signal?.aborted)).toBe(true);
    expect(chatModel(container).value).toBe("cloud");
    expect(container.querySelector('[role="alert"]')).toBeNull();
    expect(post).not.toHaveBeenCalled();
  });

  it.each([undefined, "", "  "])("rejects a catalog with server_id %s and never borrows the prior ID", async server_id => {
    const warn = warning();
    const { container } = await panel();
    await enter(container, "Old history");
    models.mockResolvedValueOnce(Response.json({ ...server, server_id }));
    await switchTo(server);
    expect(container.textContent).not.toContain("Old history");
    expect(container.querySelector("form")).toBeNull();
    expect(warn.mock.calls).toEqual([["chat.models", "server", "invalid_response"]]);
    await click(button(container, ui.retry));
    expect(models).toHaveBeenCalledTimes(5);
    expect(post).toHaveBeenCalledOnce();
  });

  it("distinguishes a failed status, no contact, recent contact and actual waiting without remounting", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const warn = warning();
    selection.assistant = "agent";
    catalog = { ...agent, agent_connected: false };
    models.mockRejectedValueOnce(new Error(detail));
    const { container, unmount } = await panel();
    expect(container.textContent).toContain(ui.agentFailed);
    expect(container.textContent).not.toContain(ui.disconnected);
    checkPrivate(container, warn.mock.calls);
    expect(warn.mock.calls).toEqual([["chat.models", "agent", "unknown"]]);
    await click(button(container, ui.retry));
    expect(container.textContent).toContain(ui.disconnected);
    expect(container.textContent).toContain(ui.idle);
    expect(container.textContent).toContain("assistant_requests_wait");
    expect(container.textContent).toContain("assistant_request_answer");
    const input = container.querySelector("textarea")!;
    await type(input, "Черновик");
    input.focus();
    input.setSelectionRange(1, 5, "backward");
    const tick = () => act(async () => { await vi.advanceTimersByTimeAsync(3000); });
    catalog = agent;
    await tick();
    expect(container.textContent).toContain(ui.connected);
    expect(container.textContent).toContain(ui.idle);
    expect(button(container, i18n.t("chat.send")).disabled).toBe(false);
    catalog = { ...agent, agent_polling: true };
    await tick();
    expect(container.textContent).toContain(ui.polling);
    expect(container.querySelector("textarea")).toBe(input);
    expect(document.activeElement).toBe(input);
    expect([input.value, input.selectionStart, input.selectionEnd, input.selectionDirection]).toEqual(["Черновик", 1, 5, "backward"]);
    models.mockRejectedValueOnce(new TypeError(detail));
    await tick();
    expect(container.textContent).toContain(ui.agentFailed);
    expect(container.textContent).not.toContain(ui.polling);
    expect(warn.mock.calls[1]).toEqual(["chat.models", "agent", "network"]);
    catalog = agent;
    await click(button(container, ui.retry));
    const beforeSend = calls("/engine/capabilities").length;
    await enter(container, "Agent request");
    expect(calls("/engine/capabilities")).toHaveLength(beforeSend);
    expect(bodies()).toEqual([{ assistant: "agent", model: "", language: "ru", project_id: null,
      messages: [{ role: "user", content: "Agent request" }] }]);
    expect(consents).toBe(0);
    expect(useChatStore.getState().cost).toBe(0);
    await unmount();
    await tick();
    expect(models).toHaveBeenCalledTimes(6);
  });
});

describe("Assistant recipient boundaries", () => {
  it("closes the Live subscription on unmount and reconnects for the next panel", async () => {
    for (const recipient of [server, agent]) {
      catalog = recipient;
      selection.assistant = recipient.assistant;
      const { container, unmount } = await panel();
      expect(liveSources.size).toBe(0);
      await enter(container, recipient.assistant);
      expect(container.textContent).toContain("Reply");
      expect(liveSources.size).toBe(1);
      await unmount();
      expect(liveSources.size).toBe(0);
    }
    expect(calls("/speech/say/voice")).toHaveLength(2);
    expect(calls("/engines")).toHaveLength(2);
    expect(bodies().map(body => body.messages)).toEqual([
      [{ role: "user", content: "server" }],
      [{ role: "user", content: "agent" }],
    ]);
  });

  it.each([false, true])("requires a listed and saved server model, independent of key: %s", async has_key => {
    catalog = { ...server, has_key, models: [], default: null };
    useChatStore.setState({ model: "cloud" });
    const { container } = await panel();
    expect(container.textContent).toContain(addressA);
    expect(container.textContent).not.toContain(i18n.t("chat.needsKey"));
    expect(container.textContent).toContain(i18n.t("providers.serverNoModels"));
    await enter(container, "Do not send");
    expect(button(container, i18n.t("chat.send")).disabled).toBe(true);
    const suggestion = container.querySelector<HTMLButtonElement>('[aria-live="polite"] button')!;
    expect(suggestion.disabled).toBe(true);
    await click(suggestion);
    selection.assistant_server_model = "removed";
    catalog = { ...server, has_key };
    await click(button(container, ui.retry));
    expect(container.textContent).toContain(ui.choose);
    expect(chatModel(container).value).toBe("");
    await enter(container, "Still blocked");
    failSave = true;
    await select(chatModel(container), "second");
    expect(container.textContent).toContain(ui.saveFailed);
    expect(container.outerHTML).not.toContain(marker);
    expect(button(container, i18n.t("chat.send")).disabled).toBe(true);
    expect(post).not.toHaveBeenCalled();
    failSave = false;
    await select(chatModel(container), "second");
    expect(selection).toMatchObject({ assistant_server_model: "second", assistant_model: "cloud", srv_llm: "director", llm_provider: "local" });
    expect(bodies("/engine/select")).toEqual(Array(2).fill({ key: "assistant_server_model", value: "second" }));
    const beforeSend = calls("/engine/capabilities").length;
    await click(container.querySelector<HTMLButtonElement>('[aria-live="polite"] button')!);
    expect(calls("/engine/capabilities")).toHaveLength(beforeSend);
    expect(bodies()).toEqual([{ assistant: "server", server_id: "opaque-A", model: "second", language: "ru", project_id: null,
      messages: [{ role: "user", content: i18n.t("chat.suggestions.what") }] }]);
    expect(consents).toBe(0);
    expect(useChatStore.getState().cost).toBe(0);
    expect(container.textContent).not.toContain("$");
    expect(localStorage.getItem(chatKey)).not.toContain(marker);
    expect(localStorage.getItem(chatKey)).not.toContain(addressA);
    for (const [url, init] of [...calls("/chat/models"), ...calls("/chat", "POST")]) {
      expect(new URL(String(url)).search).toBe("");
      const headers = new Headers(init?.headers);
      expect(headers.has("x-speech-window")).toBe(true);
      expect(headers.has("x-project-rev")).toBe(false);
      expect(headers.has("x-dictionary-rev")).toBe(false);
    }
  });

  it("keeps unbound messages local, isolates paid chat and restores server history after rehydration", async () => {
    useChatStore.setState({ entries: [{ role: "user", id: "old", text: "Unbound", error: null, tools: [] }] });
    const { container, unmount } = await panel();
    expect(container.textContent).toContain("Unbound");
    expect(container.textContent).toContain(ui.localHistory);
    await enter(container, "Private");
    expect(bodies()[0].messages).toEqual([{ role: "user", content: "Private" }]);
    await switchTo(cloud);
    expect(container.textContent).not.toContain("Private");
    expect(container.textContent).not.toContain("Unbound");
    await enter(container, "Paid question");
    expect(useCloudConsent.getState().asking).toMatchObject({ stage: "assistant", provider: "OpenRouter" });
    await act(async () => useCloudConsent.getState().asking!.answer(false));
    expect(post).toHaveBeenCalledOnce();
    expect(container.querySelector("textarea")!.value).toBe("Paid question");
    await click(button(container, i18n.t("chat.send")));
    await act(async () => useCloudConsent.getState().asking!.answer(true));
    expect(consents).toBe(2);
    expect(bodies("/engine/select")).toEqual([{ key: "cloud_ok_assistant", value: "1" }]);
    expect(bodies()[1]).toEqual({ assistant: "openrouter", model: "cloud", language: "ru", project_id: null,
      messages: [{ role: "user", content: "Paid question" }] });
    expect(useChatStore.getState().cost).toBe(0.25);
    await unmount();
    const saved = localStorage.getItem(chatKey)!;
    expect(saved).not.toContain(marker);
    useChatStore.setState(useChatStore.getInitialState());
    localStorage.setItem(chatKey, saved);
    await useChatStore.persist.rehydrate();
    selection.assistant = "server";
    catalog = server;
    const restored = await panel();
    expect(restored.container.textContent).toContain("Private");
    expect(restored.container.textContent).not.toContain("Paid question");
    await enter(restored.container, "Continue");
    expect(bodies()[2].messages).toEqual([
      { role: "user", content: "Private" }, { role: "assistant", content: "Reply" }, { role: "user", content: "Continue" },
    ]);
    expect(localStorage.getItem(chatKey)).not.toContain(marker);
    expect(consents).toBe(2);
  });

  it.each([false, true])("rechecks the recipient after cloud consent (local change: %s)", async local => {
    selection.assistant = "openrouter";
    catalog = cloud;
    const { container } = await panel();
    await enter(container, "Not for server");
    expect(consents).toBe(1);
    if (local) await switchTo(server);
    else { selection.assistant = "server"; catalog = server; }
    await act(async () => useCloudConsent.getState().asking!.answer(true));
    expect(container.textContent).toContain(addressA);
    expect(container.querySelector("textarea")!.value).toBe("");
    expect(post).not.toHaveBeenCalled();
    expect(models).toHaveBeenCalledTimes(3);
  });

  it.each([false, true])("rejects a delayed A catalog paired with B settings (return to A before confirmation: %s)", async earlyReturn => {
    const warn = warning();
    const first = await panel();
    await enter(first.container, "Private A");
    await first.unmount();
    let deliverCatalog!: (value: Response) => void;
    let deliverAddress!: (value: Response) => void;
    models.mockReturnValueOnce(new Promise(resolve => { deliverCatalog = resolve; }));
    capabilities.mockReturnValueOnce(new Promise(resolve => { deliverAddress = resolve; }));
    const { container } = await panel();
    const responseA = Response.json(server);
    selection.srv_url = addressB;
    catalog = { ...server, server_id: "opaque-B" };
    await act(async () => deliverCatalog(responseA));
    expect(container.querySelector("form")).toBeNull();
    const responseB = Response.json({ selection });
    if (earlyReturn) {
      selection.srv_url = addressA;
      catalog = server;
    }
    await act(async () => deliverAddress(responseB));
    selection.srv_url = addressA;
    catalog = server;
    expect(container.textContent).not.toContain("Private A");
    expect(container.querySelector("form")).toBeNull();
    expect(container.querySelector('[role="alert"]')!.textContent).toBe(ui.serverFailed);
    expect(container.outerHTML).not.toMatch(/opaque-A|opaque-B/);
    expect(warn.mock.calls).toEqual([["chat.models", "server", "invalid_response"]]);
    expect(models).toHaveBeenCalledTimes(4);
    expect(capabilities).toHaveBeenCalledTimes(earlyReturn ? 4 : 3);
    expect(post).toHaveBeenCalledOnce();
    await click(button(container, ui.retry));
    expect(container.textContent).toContain(addressA);
    expect(container.textContent).toContain("Private A");
    expect(container.textContent).not.toContain(addressB);
    expect(models).toHaveBeenCalledTimes(6);
    expect(post).toHaveBeenCalledOnce();
    await enter(container, "For A");
    expect(bodies()[1]).toMatchObject({ assistant: "server", server_id: "opaque-A", messages: [
      { role: "user", content: "Private A" }, { role: "assistant", content: "Reply" }, { role: "user", content: "For A" },
    ] });
  });

  it("discards a superseded server confirmation before opening its conversation", async () => {
    const warn = warning();
    let deliver!: (value: Response) => void;
    models.mockResolvedValueOnce(Response.json(server))
      .mockReturnValueOnce(new Promise(resolve => { deliver = resolve; }));
    const { container } = await panel();
    expect(container.querySelector("form")).toBeNull();
    expect(models).toHaveBeenCalledTimes(2);
    await switchTo(cloud);
    expect(calls("/chat/models")[1]![1]!.signal?.aborted).toBe(true);
    await act(async () => deliver(Response.json(server)));
    expect(chatModel(container).value).toBe("cloud");
    expect(container.textContent).not.toContain(addressA);
    expect(useChatStore.getState().recipient).toBe("openrouter");
    expect(warn).not.toHaveBeenCalled();
    expect(post).not.toHaveBeenCalled();
  });

  it("sends only the confirmed ID and reloads on 409 without replaying A to B", async () => {
    const { container } = await panel();
    await enter(container, "Private A");
    selection.srv_url = addressB;
    catalog = { ...server, server_id: "opaque-B" };
    post.mockResolvedValueOnce(failure("assistant_changed", 409));
    await enter(container, "Rejected");
    expect(bodies()[1]).toMatchObject({ assistant: "server", server_id: "opaque-A", model: "first" });
    expect(models).toHaveBeenCalledTimes(4);
    expect(post).toHaveBeenCalledTimes(2);
    expect(container.textContent).toContain(ui.changed);
    expect(container.textContent).toContain(addressB);
    expect(container.textContent).not.toContain("Private A");
    expect(container.textContent).not.toContain("Rejected");
    await enter(container, "Only B");
    expect(bodies()[2]).toMatchObject({ server_id: "opaque-B", messages: [{ role: "user", content: "Only B" }] });
    selection.srv_url = addressA;
    await switchTo(server);
    expect(container.textContent).toContain("Private A");
    expect(container.textContent).not.toMatch(/Rejected|Only B/);
    expect(post).toHaveBeenCalledTimes(3);
    expect(consents).toBe(0);
  });

  it("keeps an active agent stream across polling and ignores late events after switching", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    selection.assistant = "agent";
    catalog = agent;
    let stream!: ReadableStreamDefaultController<Uint8Array>;
    post.mockResolvedValueOnce(new Response(new ReadableStream({ start(controller) { stream = controller; } })));
    const { container } = await panel();
    await enter(container, "Agent stream");
    const signal = calls("/chat", "POST")[0]![1]!.signal!;
    catalog = { ...agent, agent_polling: true };
    await act(async () => { await vi.advanceTimersByTimeAsync(3000); });
    expect(signal.aborted).toBe(false);
    expect(useChatStore.getState().busy).toBe(true);
    await switchTo(cloud);
    expect(signal.aborted).toBe(true);
    await act(async () => {
      stream.enqueue(new TextEncoder().encode('data: {"type":"text","text":"Late"}\n\ndata: {"type":"cost","cost":10}\n\n'));
      stream.close();
    });
    expect(useChatStore.getState()).toMatchObject({ entries: [], cost: 0, busy: false });
    expect(localStorage.getItem(chatKey)).not.toContain("Late");
    expect(container.textContent).not.toContain("Agent stream");
  });
});
