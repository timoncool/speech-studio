import { act } from "react";
import { beforeEach, expect, it, onTestFinished, vi } from "vitest";
import { mount } from "./support/mounted";
import type { ChatModels } from "../src/lib/chat";

const agent: ChatModels = {
  assistant: "agent", models: [], default: null, has_key: false, agent_connected: true, agent_polling: true,
};
let catalog: ChatModels;
const chat = vi.fn<() => Promise<Response>>();
const saves = vi.fn();
const unexpected: string[] = [];
const transport = vi.fn<typeof fetch>(async (input, init) => {
  const path = new URL(String(input), location.href).pathname;
  switch (path) {
    case "/settings/ui-lang": return Response.json({});
    case "/setup/status": return Response.json({ engine_capabilities: { schema: 1, routes: [] } });
    case "/speech/say/voice": return Response.json({ engine: "", voice: null, params: null });
    case "/engines": return Response.json({ engines: [] });
    case "/chat/models": return Response.json(catalog);
    case "/engine/select":
      saves(JSON.parse(String(init?.body)));
      catalog = agent;
      return Response.json({ assistant: "agent" });
    case "/chat": return chat();
    default:
      unexpected.push(path);
      throw new Error(path);
  }
});
vi.stubGlobal("fetch", transport);
const { default: AssistantPanel } = await import("../src/components/AssistantPanel");
const { default: i18n } = await import("../src/lib/i18n");
const { stopChat, useChatStore } = await import("../src/lib/chat");

beforeEach(() => {
  vi.stubGlobal("fetch", transport);
  vi.stubGlobal("EventSource", class { close = vi.fn(); });
  catalog = agent;
  onTestFinished(() => {
    stopChat();
    useChatStore.setState(useChatStore.getInitialState());
    localStorage.removeItem("speech-studio:chat");
    vi.unstubAllGlobals();
    vi.clearAllMocks();
    expect(unexpected.splice(0)).toEqual([]);
  });
});

const type = (area: HTMLTextAreaElement, text: string) => act(async () => {
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(area, text);
  area.dispatchEvent(new Event("input", { bubbles: true }));
});

it("selects the actual agent without a cloud key and stops a long stream without losing the next draft", async () => {
  catalog = { assistant: "openrouter", has_key: false, models: [], default: null };
  const { container } = await mount(<AssistantPanel onClose={vi.fn()} />);
  expect(container.textContent).toContain(i18n.t("uxassist.noKey"));
  expect(container.querySelector("textarea")).toBeNull();
  const provider = container.querySelector<HTMLSelectElement>('select[name="assistant"]')!;
  expect(provider.value).toBe("openrouter");
  await act(async () => {
    provider.value = "agent";
    provider.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(saves.mock.calls).toEqual([[{ key: "assistant", value: "agent" }]]);
  expect(container.textContent).toContain(i18n.t("assistantProvider.polling"));
  expect(chat).not.toHaveBeenCalled();
  let stream!: ReadableStreamDefaultController<Uint8Array>;
  chat.mockResolvedValueOnce(new Response(new ReadableStream({ start(controller) { stream = controller; } })));
  const area = container.querySelector("textarea")!;
  await type(area, "Question");
  await act(async () => container.querySelector<HTMLButtonElement>('button[type="submit"]')!.click());
  expect(provider.disabled).toBe(true);
  expect(container.querySelector(`[aria-label="${i18n.t("chat.thinking")}"]`)).not.toBeNull();
  const long = "answer ".repeat(1500) + "end";
  await act(async () => stream.enqueue(new TextEncoder().encode(`data: ${JSON.stringify({ type: "text", text: long })}\n\n`)));
  expect(container.textContent).toContain(long);
  await type(area, "Next draft");
  const stop = container.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("chat.stop")}"]`)!;
  expect(stop.textContent).toBe(i18n.t("chat.stop"));
  await act(async () => stop.click());
  await act(async () => stream.close());
  expect(container.textContent).toContain(i18n.t("uxassist.stopped"));
  expect(container.textContent).toContain(long);
  expect(area.value).toBe("Next draft");
  expect(document.activeElement).toBe(area);
  expect(provider.disabled).toBe(false);
  expect(chat).toHaveBeenCalledOnce();
});

it("shows the proposed note and its target before review; dismissing does not dispatch a review", async () => {
  const review = vi.fn();
  window.addEventListener("speech:review-source-note", review);
  onTestFinished(() => window.removeEventListener("speech:review-source-note", review));
  const text = JSON.stringify({ title: "Suggested title", sourceNote: { pid: "p1", id: "line7", from: 2, to: 8, quote: "sample" } });
  useChatStore.setState({ entries: [{ role: "assistant", id: "note", text, tools: [], error: null }] });
  const { container } = await mount(<AssistantPanel onClose={vi.fn()} />);
  const preview = container.querySelector("section[data-mcp-secret]")!;
  expect(preview.textContent).toContain("Suggested title");
  expect(preview.textContent).toContain("line7");
  expect(preview.querySelector("blockquote")!.textContent).toBe("sample");
  expect(preview.textContent).toContain(i18n.t("idea12.review"));
  const cancel = [...preview.querySelectorAll("button")].find(button => button.textContent === i18n.t("common.cancel"))!;
  await act(async () => cancel.click());
  expect(review).not.toHaveBeenCalled();
  expect(container.textContent).toContain(i18n.t("uxassist.dismissed"));
  expect(container.textContent).not.toContain("Suggested title");
  expect(chat).not.toHaveBeenCalled();
});
