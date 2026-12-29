import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

vi.mock("../src/lib/i18n", () => ({ default: {} }));

const key = "speech-studio:chat";
const question = "Проверьте строку «ключ=пример» 🎙️";
const answer = "字幕 готово.\nCafé";
const marker = "synthetic-private-value";
const batch = { calls: [{ name: "ui_type", arguments: { text: marker } }] };
const model = "test/model";

beforeEach(() => {
  vi.resetModules();
  vi.stubGlobal("fetch", vi.fn<typeof fetch>());
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.removeItem(key);
});

function watchWrites() {
  const setItem = vi.fn(localStorage.setItem.bind(localStorage));
  vi.stubGlobal("localStorage", {
    getItem: localStorage.getItem.bind(localStorage),
    removeItem: localStorage.removeItem.bind(localStorage),
    setItem,
  });
  return () => {
    const writes = setItem.mock.calls.filter(([name]) => name === key).map(([, value]) => value);
    expect(writes.length).toBeGreaterThan(0);
    for (const value of writes) {
      expect(value).not.toContain(marker);
      expect(value).not.toContain("studio://guide/");
    }
    return writes;
  };
}

function sse(...events: unknown[]) {
  return events.map((event) => `data: ${JSON.stringify(event)}\n\n`).join("");
}

describe("Assistant history", () => {
  it.each([false, true])("rewrites version 0 before any input and reloads it unchanged (empty: %s)", async (empty) => {
    const tools = [
      { id: "a", name: "studio_batch", state: "ok", args: batch, summary: marker },
      { id: "b", name: "settings_set", state: "error", args: { password: marker }, summary: marker },
      { id: "c", name: "studio_guide", state: "ok", args: { topic: "tags" }, summary: marker },
      { id: "d", name: "unknown", state: "running", args: [marker], summary: marker },
    ];
    const user = { id: "1", role: "user", text: question, tools: [], error: null };
    const reply = { id: "2", role: "assistant", text: answer, tools, error: "Ошибка" };
    const old = { entries: empty ? [] : [user, reply], model, cost: 0.125 };
    localStorage.setItem(key, JSON.stringify({ version: 0, state: old }));
    const writes = watchWrites();
    const cleanTools = tools.map(({ id, name, state }) => ({ id, name, state, args: {}, summary: "" }));
    const expected = { ...old, entries: empty ? [] : [user, { ...reply, tools: cleanTools }] };

    const first = await import("../src/lib/chat");
    expect(first.useChatStore.getState().entries).toEqual(expected.entries);
    expect(first.useChatStore.getState()).toMatchObject({ model, cost: old.cost, busy: false });
    const saved = localStorage.getItem(key)!;
    expect(JSON.parse(saved)).toEqual({ version: 1, state: expected });
    expect(writes()).toEqual([saved]);

    vi.resetModules();
    const second = await import("../src/lib/chat");
    expect(second.useChatStore).not.toBe(first.useChatStore);
    expect(second.useChatStore.getState().entries).toEqual(expected.entries);
    expect(second.useChatStore.getState()).toMatchObject({ model, cost: old.cost, busy: false });
    expect(localStorage.getItem(key)).toBe(saved);
    expect(writes()).toEqual([saved]);
    expect(fetch).not.toHaveBeenCalled();
  });

  it("keeps only safe live hints, writes no payload at any step and posts only conversation text", async () => {
    const writes = watchWrites();
    const { useChatStore, sendChat } = await import("../src/lib/chat");
    const snapshots: string[] = [];
    useChatStore.subscribe(({ entries }) => snapshots.push(JSON.stringify(entries)));
    useChatStore.getState().setModel(model);
    const names = [
      "openrouter_verify", "proxy", "ui_type", "settings_set", "openai_api_key_create",
      "url_probe_cookies_text", "url_probe", "project_create_from_url", "unknown", "studio_batch",
    ];
    const calls = [
      ...names.map((name) => ({ name, args: name === "studio_batch" ? batch : { value: marker }, ok: true })),
      { name: "studio_guide", args: { topic: marker }, ok: true },
      { name: "studio_guide", args: { topic: "tags", input: marker }, ok: true },
      { name: "studio_guide", args: { topic: "podcast" }, ok: false },
      { name: "studio_guide", args: { topic: "tags" }, ok: true },
    ];
    const events = calls.flatMap(({ name, args, ok }, index) => [
      { type: "tool", id: String(index), name, args },
      { type: "tool_done", id: String(index), ok, summary: marker },
    ]);
    vi.mocked(fetch).mockResolvedValueOnce(new Response(sse(
      { type: "cost", cost: 0.125 }, ...events, { type: "text", text: answer }, { type: "done", cost: 0.25 },
    )));
    await sendChat(question, "p1", "ru");
    expect(snapshots.join("")).not.toContain(marker);
    const { entries, busy, cost } = useChatStore.getState();
    expect(busy).toBe(false);
    expect(cost).toBe(0.25);
    expect(entries.map(({ text }) => text)).toEqual([question, answer]);
    expect(entries[1]!.tools).toEqual(calls.map(({ name, ok }, index) => ({
      id: String(index), name, args: {}, state: ok ? "ok" : "error",
      summary: index === calls.length - 1 ? "studio://guide/tags" : "",
    })));
    expect(writes().some((value) => value.includes('"state":"running"'))).toBe(true);
    const saved = JSON.parse(localStorage.getItem(key)!);
    expect(saved.state).toEqual({
      entries: [entries[0], { ...entries[1], tools: entries[1]!.tools.map((tool) => ({ ...tool, summary: "" })) }],
      model, cost,
    });

    vi.mocked(fetch).mockResolvedValueOnce(new Response(sse({ type: "done", cost: 0.125 })));
    await sendChat("Ещё", "p1", "ru");
    const [url, request] = vi.mocked(fetch).mock.calls[1]!;
    expect(url).toMatch(/\/chat$/);
    expect(request?.method).toBe("POST");
    expect(JSON.parse(String(request?.body))).toEqual({
      model, project_id: "p1", language: "ru",
      messages: [{ role: "user", content: question }, { role: "assistant", content: answer }, { role: "user", content: "Ещё" }],
    });
    expect(useChatStore.getState().cost).toBe(0.375);
    useChatStore.getState().clear();
    expect(useChatStore.getState()).toMatchObject({ entries: [], model, cost: 0, busy: false });
    expect(JSON.parse(localStorage.getItem(key)!).state).toEqual({ entries: [], model, cost: 0 });
    writes();
  });

  it.each(["error", "stop"])("finishes pending steps on %s without persisting their inputs", async (end) => {
    const writes = watchWrites();
    const { useChatStore, sendChat, stopChat } = await import("../src/lib/chat");
    const partial = sse(
      { type: "text", text: answer }, { type: "cost", cost: 0.125 },
      { type: "tool", name: "studio_batch", id: "1", args: batch },
      { type: "tool", name: "studio_guide", id: "2", args: { topic: "audiobook" } },
    );
    vi.mocked(fetch).mockImplementationOnce(async (_, init) => {
      if (end === "error") return new Response(partial + sse({ type: "error", message: "Ошибка", cost: 0.25 }));
      return new Response(new ReadableStream({
        start(controller) {
          controller.enqueue(new TextEncoder().encode(partial));
          init!.signal!.addEventListener("abort", () => controller.error(new DOMException("Stopped", "AbortError")));
        },
      }));
    });
    const pending = sendChat(question, null, "ru");
    expect(useChatStore.getState().busy).toBe(true);
    if (end === "stop") {
      await vi.waitFor(() => expect(useChatStore.getState().entries[1]?.tools).toHaveLength(2));
      await sendChat("Ignored", null, "ru");
      expect(fetch).toHaveBeenCalledOnce();
      stopChat();
    }
    await pending;
    const state = useChatStore.getState();
    expect(state.busy).toBe(false);
    expect(state.cost).toBe(end === "stop" ? 0.125 : 0.25);
    expect(state.entries[1]).toMatchObject({
      text: answer, error: end === "stop" ? null : "Ошибка",
      tools: [
        { id: "1", name: "studio_batch", state: "error", args: {}, summary: "" },
        { id: "2", name: "studio_guide", state: "error", args: {}, summary: "" },
      ],
    });
    expect(JSON.parse(localStorage.getItem(key)!).state).toEqual({ entries: state.entries, model: "", cost: state.cost });
    writes();
  });
});
