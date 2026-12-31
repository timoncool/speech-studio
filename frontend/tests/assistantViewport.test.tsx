import { act } from "react";
import { beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import AssistantPanel from "../src/components/AssistantPanel";
import TopBar from "../src/components/shell/TopBar";
import { stopChat, useChatStore, type ChatModels } from "../src/lib/chat";
import i18n from "../src/lib/i18n";
import { OPEN_SETTINGS_EVENT } from "../src/lib/settingsNav";
import { setUiScale } from "../src/lib/uiScale";
import { AMPHION, AmphionSupport, pendingProfile, proposeProfile } from "../src/lib/talkPrefs";
import { useStore } from "../src/store";
import { mount } from "./support/mounted";

const { transport, models, chat, unexpected } = vi.hoisted(() => {
  const unexpected: string[] = [];
  const models = vi.fn<() => Promise<Response>>();
  const chat = vi.fn<typeof fetch>();
  const transport = vi.fn<typeof fetch>(async (url, init) => {
    const path = new URL(String(url), location.href).pathname;
    if (path === "/settings/ui-lang") return Response.json({});
    if (path === "/setup/status" && !new URL(String(url), location.href).search) {
      return Response.json({ engine_capabilities: { schema: 1, routes: [{
        route_id: "r1-" + "a".repeat(64), model: "haru_4b_q8_0", task: "duplex", mode: "streaming",
        engine: "audio.cpp", packages: [{ unitId: "haru", release_id: "579922bb7e8135b6343edf9c66fc33747d59e7da",
          variant: "q8_0", selected: true, installed: false }],
      }] } });
    }
    if (path === "/journal") return Response.json([]);
    if (path === "/mic/state") return Response.json({ on: false });
    if (path === "/v1/hub/state") return Response.json({ items: [] });
    if (path === "/engine/capabilities") return Response.json({ selection: {} });
    if (path === "/speech/say/voice") return Response.json({ engine: "", voice: null, params: null });
    if (path === "/engines") return Response.json({ engines: [] });
    if (path === "/chat/models") return models();
    if (path === "/chat") return chat(url, init);
    unexpected.push(path);
    throw new Error(`Unexpected request: ${path}`);
  });
  vi.stubGlobal("fetch", transport);
  return { transport, models, chat, unexpected };
});

const root = document.documentElement;
const space = () => root.style.getPropertyValue("--assistant-space");
const agent: ChatModels = { assistant: "agent", models: [], default: null, has_key: false, agent_connected: true, agent_polling: false };

const liveSources: LocalEventSource[] = [];
class LocalEventSource {
  onmessage: ((event: MessageEvent<string>) => void) | null = null;
  close = vi.fn();

  constructor(url: string) {
    const path = new URL(url, location.href).pathname;
    if (path !== "/speech/live") throw new Error(`Unexpected SSE: ${path}`);
    liveSources.push(this);
  }
}

function resize(width: number, height: number) {
  vi.stubGlobal("innerWidth", width);
  vi.stubGlobal("innerHeight", height);
  window.dispatchEvent(new Event("resize"));
}

function escape() {
  window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
}

beforeEach(async () => {
  const language = i18n.language;
  const zoom = root.style.zoom;
  vi.stubGlobal("fetch", transport);
  vi.stubGlobal("EventSource", LocalEventSource);
  vi.stubGlobal("visualViewport", null);
  await i18n.changeLanguage("ru");
  resize(375, 812);
  setUiScale(150);
  onTestFinished(async () => {
    stopChat();
    for (const source of liveSources.splice(0)) {
      if (!source.close.mock.calls.length) source.close();
    }
    useChatStore.setState(useChatStore.getInitialState());
    useStore.setState(useStore.getInitialState());
    localStorage.removeItem("speech-studio:chat");
    localStorage.removeItem("speech-studio:uiScale");
    root.style.zoom = zoom;
    await i18n.changeLanguage(language);
    models.mockReset();
    chat.mockReset();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    vi.useRealTimers();
    expect(unexpected.splice(0)).toEqual([]);
  });
});

describe("Assistant viewport", () => {
  it("fits the loading error at 375x812 / 150% and returns focus to More", async () => {
    vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
    vi.stubGlobal("__APP_VERSION__", "1.0.0");
    const offsetWidth = Object.getOwnPropertyDescriptor(HTMLElement.prototype, "offsetWidth")!.get!;
    vi.spyOn(HTMLElement.prototype, "offsetWidth", "get").mockImplementation(function (this: HTMLElement) {
      return this.hasAttribute("data-fit") ? 800 : offsetWidth.call(this);
    });
    useStore.setState({ stage: "ready" });
    let reject!: (reason: Error) => void;
    models.mockReturnValueOnce(new Promise<Response>((_, fail) => { reject = fail; }));
    const { container } = await mount(<TopBar />);
    const more = container.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("nav.more")}"]`)!;
    await act(async () => more.click());
    const assistant = container.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("chat.title")}"]`)!;
    await act(async () => assistant.click());
    const panel = container.querySelector<HTMLElement>("header > [data-fit] ~ aside")!;
    const close = panel.querySelector<HTMLButtonElement>("button[aria-label]")!;
    expect(close.getAttribute("aria-label")).toBe(i18n.t("a11y.close"));
    await vi.waitFor(() => expect(document.activeElement).toBe(close));
    expect(panel.querySelector('[aria-busy="true"]')).not.toBeNull();
    const message = "Нет соединения: " + "нет_ответа".repeat(60);
    await act(async () => reject(new Error(message)));
    expect(panel.querySelector("form")).toBeNull();
    expect(panel.querySelector("h2")!.textContent).toBe("Ассистент");
    expect(panel.querySelector('[role="alert"]')!.textContent).toBe(i18n.t("assistantProvider.unknownFailed"));
    const retry = Array.from(panel.querySelectorAll("button")).find(button => button.textContent === i18n.t("assistantProvider.retry"));
    expect(retry?.disabled).toBe(false);
    expect(retry?.tabIndex).toBe(0);
    expect(panel.outerHTML).not.toContain(message);
    expect(panel.outerHTML).not.toContain("нет_ответа");
    expect(panel.style.left).toBe("0px");
    expect(panel.style.width).toBe("250px");
    expect(panel.style.top).toBe("56px");
    expect(parseFloat(panel.style.height) * 1.5).toBeCloseTo(728);
    expect(space()).toBe("0px");
    await act(async () => {
      close.dispatchEvent(new PointerEvent("click", { bubbles: true, pointerType: "touch" }));
    });
    expect(panel.isConnected).toBe(false);
    await vi.waitFor(() => expect(document.activeElement).toBe(more));
    expect(root.hasAttribute("data-assistant")).toBe(false);
    expect(space()).toBe("");
  });

  it("opens key and agent settings without a configured key", async () => {
    models.mockResolvedValueOnce(Response.json({ assistant: "openrouter", models: [], default: null, has_key: false }));
    const targets: string[] = [];
    const opened = (event: Event) => targets.push((event as CustomEvent<string>).detail);
    window.addEventListener(OPEN_SETTINGS_EVENT, opened);
    onTestFinished(() => window.removeEventListener(OPEN_SETTINGS_EVENT, opened));
    const { container } = await mount(<AssistantPanel onClose={vi.fn()} />);
    expect(container.querySelector("p.leading-relaxed")!.textContent).toBe(i18n.t("uxassist.noKey"));
    expect(container.textContent).toContain(i18n.t("haru.install"));
    expect(container.querySelector("textarea")).toBeNull();
    for (const label of [i18n.t("chat.openKeys"), i18n.t("chat.useAgent")]) {
      const button = Array.from(container.querySelectorAll("button")).find((item) => item.textContent === label)!;
      await act(async () => button.click());
    }
    expect(targets).toEqual(["cloud:key", "agent"]);
    expect(chat).not.toHaveBeenCalled();
  });

  it("keeps model controls and dismisses the top layer first", async () => {
    models.mockResolvedValueOnce(Response.json({
      assistant: "openrouter", has_key: true, default: "one",
      models: [{ id: "one", name: "Model".repeat(80) }, { id: "two", name: "Second" }],
    }));
    useChatStore.setState({
      cost: 0.25,
      entries: [{ id: "1", role: "assistant", text: "", tools: [], error: "Ошибка".repeat(100) }],
    });
    const close = vi.fn();
    const previous = pendingProfile();
    onTestFinished(() => proposeProfile(previous));
    const { container } = await mount(
      <AmphionSupport.Provider value={{ compatible: true, installed: true, memory: true, language: true }}>
        <AssistantPanel onClose={close} />
      </AmphionSupport.Provider>
    );
    const select = container.querySelector<HTMLSelectElement>(`select[aria-label="${i18n.t("chat.model")}"]`)!;
    const live = container.querySelector<HTMLSelectElement>('select[name="liveProfile"]')!;
    const details = live.closest("details")!;
    expect(details.open).toBe(false);
    await act(async () => details.querySelector("summary")!.click());
    expect(details.open).toBe(true);
    expect(live.labels![0]!.firstChild!.textContent).toBe(i18n.t("amphion.profile"));
    expect(container.querySelector("aside")!.style.width).toBe("250px");
    expect(container.textContent).toContain(i18n.t("haru.install"));
    await act(async () => {
      live.value = AMPHION;
      live.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(pendingProfile()).toEqual({ profile: AMPHION });
    expect(select.value).toBe("one");
    expect(select.disabled).toBe(false);
    select.focus();
    expect(document.activeElement).toBe(select);
    await act(async () => {
      select.value = "two";
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(useChatStore.getState().model).toBe("two");
    expect(live.value).toBe(AMPHION);
    await act(async () => {
      live.value = "";
      live.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(pendingProfile()).toEqual({});
    expect(select.value).toBe("two");
    expect(models).toHaveBeenCalledOnce();
    expect(chat).not.toHaveBeenCalled();
    expect(container.querySelector('[role="alert"]')!.textContent).toBe("Ошибка".repeat(100));
    const cost = Array.from(container.querySelectorAll("span")).find((item) => item.textContent === "$0.25")!;
    await act(async () => { cost.dispatchEvent(new MouseEvent("mouseover", { bubbles: true })); });
    expect(document.querySelector('[role="tooltip"]')!.textContent).toBe(i18n.t("chat.costHint"));
    await act(async () => escape());
    expect(document.querySelector('[role="tooltip"]')).toBeNull();
    expect(close).not.toHaveBeenCalled();
    const clear = container.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("chat.clear")}"]`)!;
    await act(async () => clear.click());
    expect(useChatStore.getState()).toMatchObject({ entries: [], cost: 0 });
    expect(container.querySelectorAll('[aria-live="polite"] button')).toHaveLength(4);
    await act(async () => escape());
    expect(close).toHaveBeenCalledOnce();
  });

  it("preserves the draft, selection and stream across docking and zoom", async () => {
    resize(1440, 900);
    setUiScale(100);
    models.mockResolvedValueOnce(Response.json(agent));
    const long = "слово".repeat(200);
    useChatStore.setState({ entries: [
      ...Array.from({ length: 50 }, (_, index) => ({
        id: String(index), role: "user" as const, text: long, tools: [], error: null,
      })),
      { id: "answer", role: "assistant", text: `1. ${long}\n2. конец`, error: null,
        tools: [{ id: "step", name: "studio_batch", state: "error", args: {}, summary: "" }] },
    ] });
    let stream!: ReadableStreamDefaultController<Uint8Array>;
    chat.mockImplementationOnce(async (_, init) => new Response(new ReadableStream<Uint8Array>({
      start(controller) {
        stream = controller;
        controller.enqueue(new TextEncoder().encode('data: {"type":"text","text":"Started"}\n\n'));
        init!.signal!.addEventListener("abort", () => controller.error(new DOMException("Stopped", "AbortError")));
      },
    })));
    const close = vi.fn();
    const { container, unmount } = await mount(<AssistantPanel onClose={close} />);
    const panel = container.querySelector("aside")!;
    expect(root.hasAttribute("data-assistant")).toBe(true);
    expect(panel.style.left).toBe("1020px");
    expect(panel.style.width).toBe("420px");
    expect(space()).toBe("420px");
    expect(panel.textContent).toContain(i18n.t("chat.byAgent"));
    expect(liveSources).toHaveLength(1);
    expect(panel.querySelector("ol li")!.textContent).toBe(long);
    expect(panel.querySelector(`[aria-label="${i18n.t("chat.toolFailed")}"]`)).not.toBeNull();
    const input = panel.querySelector("textarea")!;
    const draft = "Черновик\nвторая строка";
    await act(async () => {
      input.focus();
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(input, draft);
      input.dispatchEvent(new Event("input", { bubbles: true }));
      input.setSelectionRange(2, 10, "backward");
    });
    const checkDraft = () => {
      expect(panel.querySelector("textarea")).toBe(input);
      expect(document.activeElement).toBe(input);
      expect(input.value).toBe(draft);
      expect([input.selectionStart, input.selectionEnd, input.selectionDirection]).toEqual([2, 10, "backward"]);
      expect(chat).not.toHaveBeenCalled();
    };
    await act(async () => { setUiScale(150); });
    expect(panel.style.left).toBe("540px");
    expect(space()).toBe("0px");
    checkDraft();
    await act(async () => resize(375, 812));
    expect(panel.style.width).toBe("250px");
    expect(panel.style.left).toBe("0px");
    checkDraft();
    await act(async () => { await i18n.changeLanguage("fr"); });
    expect(panel.querySelector("h2")!.textContent).toBe(i18n.t("chat.title"));
    checkDraft();
    await act(async () => { setUiScale(100); });
    expect(panel.style.width).toBe("375px");
    checkDraft();
    await act(async () => resize(1440, 900));
    expect(space()).toBe("420px");
    checkDraft();
    await act(async () => { setUiScale(90); });
    expect(panel.style.left).toBe("1180px");
    expect(panel.style.width).toBe(space());
    checkDraft();
    const send = panel.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("chat.send")}"]`)!;
    expect(send.disabled).toBe(false);
    await act(async () => send.click());
    expect(chat).toHaveBeenCalledOnce();
    const request = chat.mock.calls[0]![1]!;
    expect(request.method).toBe("POST");
    expect(JSON.parse(String(request.body)).messages.at(-1).content).toBe(draft);
    expect(input.value).toBe("");
    await act(async () => { resize(375, 812); setUiScale(150); });
    expect(panel.textContent).toContain("Started");
    await act(async () => {
      resize(1440, 900);
      setUiScale(100);
      stream.enqueue(new TextEncoder().encode('data: {"type":"text","text":" again"}\n\n'));
    });
    expect(space()).toBe("420px");
    expect(panel.querySelector("ol li")!.textContent).toBe(long);
    expect(panel.querySelector('[aria-live="polite"]')!.textContent).toContain("Started again");
    expect(useChatStore.getState().entries.slice(51)).toMatchObject([
      { role: "user", text: draft },
      { role: "assistant", text: "Started again", error: null },
    ]);
    expect(request.signal!.aborted).toBe(false);
    expect(useChatStore.getState().busy).toBe(true);
    const stop = panel.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("chat.stop")}"]`)!;
    expect(stop.disabled).toBe(false);
    await act(async () => stop.click());
    expect(request.signal!.aborted).toBe(true);
    expect(useChatStore.getState().busy).toBe(false);
    expect(chat).toHaveBeenCalledOnce();
    expect(models).toHaveBeenCalledOnce();
    expect(liveSources).toHaveLength(1);
    expect(liveSources[0]!.close).not.toHaveBeenCalled();
    await act(async () => panel.querySelector<HTMLButtonElement>("button[aria-label]")!.click());
    expect(close).toHaveBeenCalledOnce();
    await unmount();
    expect(liveSources[0]!.close).toHaveBeenCalledOnce();
    resize(1440, 900);
    setUiScale(90);
    expect(root.hasAttribute("data-assistant")).toBe(false);
    expect(space()).toBe("");
  });

  it("tracks a short visual viewport without moving focus", async () => {
    const viewport = Object.assign(new EventTarget(), { width: 375, height: 812, offsetTop: 0, offsetLeft: 0 });
    vi.stubGlobal("visualViewport", viewport);
    models.mockResolvedValueOnce(Response.json(agent));
    const { container } = await mount(<AssistantPanel onClose={vi.fn()} />);
    const panel = container.querySelector("aside")!;
    const input = panel.querySelector("textarea")!;
    input.focus();
    viewport.height = 375;
    viewport.dispatchEvent(new Event("resize"));
    expect(panel.style.height).toBe("250px");
    expect(panel.style.top).toBe("0px");
    viewport.offsetTop = 120;
    viewport.dispatchEvent(new Event("scroll"));
    expect(panel.style.top).toBe("80px");
    expect(document.activeElement).toBe(input);
  });
});
