import "./support/initialLanguage";
import { act, createRef } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import ListeningHome from "../src/components/listening/ListeningHome";
import BlockDictation, { DictateButton } from "../src/components/speech/BlockDictation";
import TalkControls from "../src/components/talk/TalkControls";
import { useTalk } from "../src/components/talk/useTalk";
import { api, type Capabilities } from "../src/lib/api";
import { speechApi, type Block } from "../src/lib/speech";
import { listenApi } from "../src/lib/listen";
import * as person from "../src/lib/person";
import { talkPrefs } from "../src/lib/talkPrefs";
import i18n from "../src/lib/i18n";

// useMatCam reads these two independent component-catalogue resources.
beforeEach(() => {
  const safetyFetch = globalThis.fetch;
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const url = new URL(typeof input === "string" || input instanceof URL ? String(input) : input.url, location.href);
    const method = init?.method ?? (input instanceof Request ? input.method : "GET");
    if (["localhost", "127.0.0.1"].includes(url.hostname) && method === "GET" && url.pathname === "/setup/status")
      return Response.json({ components: [], packages: [], ready: true });
    if (["localhost", "127.0.0.1"].includes(url.hostname) && method === "GET" && url.pathname === "/setup/catalogue")
      return Response.json({ revision: 1, digest: "a".repeat(64), status: "current", can_rollback: false });
    return safetyFetch(input, init);
  });
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.removeItem("listen.start");
  localStorage.removeItem("speech.listen.source");
  localStorage.removeItem("speech.talk.chosen");
});

async function choose(select: HTMLSelectElement, code: string) {
  await act(async () => {
    select.value = code;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(select.value).toBe(code);
}

function available(select: HTMLSelectElement) {
  return Array.from(select.options).filter(option => !option.disabled).map(option => option.value);
}

async function home(lang: unknown, route?: string) {
  localStorage.setItem("listen.start", JSON.stringify({
    engine: "", lang, profiles: route ? { asr: { route_id: route } } : undefined,
  }));
  const tiny = { task: "asr", mode: "offline", route_id: "tiny", family: "tinyasr", model: "tinyasr-en-ru-uk",
    selectable: true, packages: [{ selected: true, installed: true }], languages: ["en", "ru", "uk"] };
  const routes = [tiny, { ...tiny, route_id: "other", model: "other", family: "other", languages: ["be", "kk"] }];
  vi.spyOn(api, "capabilities").mockResolvedValue({
    asr_engines: ["parakeet"], engine_capabilities: { schema: 1, routes },
  } as unknown as Capabilities);
  vi.spyOn(speechApi, "list").mockResolvedValue({ projects: [] });
  const { container } = await mount(<ListeningHome onOpen={vi.fn()} />);
  const select = (label: string) => container.querySelector<HTMLSelectElement>('select[aria-label="' + label + '"]')!;
  return { container, language: select(i18n.t("speech.lang")), engine: select(i18n.t("listen.engine")) };
}

it.each([["be", "be"], ["uk", "uk"], ["zz", "auto"], [["be"], "auto"]] as const)(
  "restores only valid legacy ASR choices: %j", async (saved, expected) => {
    const { language } = await home(saved);
    expect(language.value).toBe(expected);
  });

it("keeps the previous language visible but unavailable until explicitly changed", async () => {
  const { language, engine } = await home("kk", "other");
  expect(language.value).toBe("kk");
  expect(available(language)).toEqual(["be", "kk"]);
  await choose(language, "be");
  await choose(engine, "tiny");
  expect(available(language)).toEqual(["en", "ru", "uk"]);
  expect(language.getAttribute("aria-invalid")).toBe("true");
  expect(JSON.parse(localStorage.getItem("listen.start")!).lang).toBe("be");
  await choose(language, "uk");
  expect(engine.value).toBe("tiny");
  await choose(engine, "parakeet");
  expect(available(language)).toEqual(expect.arrayContaining(["auto", "be", "uk"]));
});

it.each(["quick", "folder"])("blocks %s until the restored language matches the TinyASR pack", async mode => {
  const { container } = await home("be", "tiny");
  const status = {
    config: { engine: "", lang: "be", profiles: { asr: { route_id: "tiny" } }, folder: "recordings",
      out: "", formats: ["txt"], keep: false, rules: "", digits: false },
    on: false, running: false, items: [], done: 0, errors: 0, queued: 0,
  } satisfies Awaited<ReturnType<typeof listenApi.watchStatus>>;
  vi.spyOn(listenApi, "watchStatus").mockResolvedValue(status);
  vi.spyOn(listenApi, "subtitleRules").mockResolvedValue({ rules: [] });
  const watch = vi.spyOn(listenApi, "watchStart").mockResolvedValue(status);
  const button = (label: string) => Array.from(container.querySelectorAll("button")).find(b => b.textContent === label)!;
  await act(async () => {
    if (mode === "quick") button(i18n.t("listen.quickTitle")).click();
    else container.querySelector<HTMLButtonElement>("#listen-source-folder")!.click();
  });
  const submit = button(i18n.t(mode === "quick" ? "listen.quickPick" : "listen.watchStart"));
  expect(submit.disabled).toBe(true);
  const scope = container.querySelector(mode === "quick" ? '[role="dialog"]' : '[role="tabpanel"][aria-labelledby="listen-source-folder"] > div:not([hidden])')!;
  const language = scope.querySelector<HTMLSelectElement>('select[aria-label="' + i18n.t("speech.lang") + '"]')!;
  await choose(language, "ru");
  expect(submit.disabled).toBe(false);
  await choose(language, "uk");
  expect(submit.disabled).toBe(false);
  if (mode === "folder") {
    await act(async () => submit.click());
    expect(watch).toHaveBeenCalledWith({ ...status.config, lang: "uk" });
  }
});

it("passes the restored language to live microphone capture", async () => {
  vi.spyOn(api, "recordDevices").mockResolvedValue({ devices: ["mic"] });
  vi.spyOn(person, "byPerson").mockReturnValue(true);
  const start = vi.spyOn(listenApi, "recordStart").mockResolvedValue({ pid: "p" });
  const { container } = await home("be");
  await act(async () => container.querySelector<HTMLButtonElement>("#listen-source-mic")!.click());
  const button = Array.from(container.querySelectorAll("button")).find(b => b.textContent === i18n.t("listen.micStart"))!;
  await act(async () => button.click());
  expect(start).toHaveBeenCalledWith("mic", true, "be");
});

it("offers both languages in the dictation dialog without editing the block", async () => {
  const area = createRef<HTMLTextAreaElement>();
  const block = { id: "a", text: "abc" } as Block;
  const edit = vi.fn();
  const { container } = await mount(<BlockDictation pid="p" blocks={[block]} selected={["a"]} edit={edit}
    locate={() => null} flushStrict={vi.fn()} isCurrent={() => true} undo={vi.fn()} canUndo={false}
    subscribe={vi.fn()} editorBack={createRef()}>
    <li><textarea ref={area} defaultValue={block.text} />
      <DictateButton pid="p" block={block} area={area} panel={createRef()} /></li>
  </BlockDictation>);
  await act(async () => container.querySelector("button")!.click());
  const language = container.querySelector("select")!;
  await choose(language, "be");
  await choose(language, "uk");
  expect(edit).not.toHaveBeenCalled();
});

function Conversation() {
  const talk = useTalk({ fed: false });
  return <TalkControls talk={talk} />;
}

it("uses the active Live recognizer rather than the draft or the legacy preferences", async () => {
  vi.useFakeTimers();
  vi.stubGlobal("AudioContext", class {});
  vi.stubGlobal("EventSource", class { close() {} });
  vi.stubGlobal("navigator", Object.create(navigator, {
    mediaDevices: { value: Object.assign(new EventTarget(), { enumerateDevices: async () => [] }) },
  }));
  const draft = { engine: "audio.cpp", mode: "streaming", model: "gigaam-v4-live", task: "asr",
    route_id: "draft", reason: "not_running", packages: [], planned_backend: "cpu", languages: ["be", "ru"] };
  const active = { ...draft, route_id: "current", model: "gigaam-multilingual-live", languages: ["uk", "en"] };
  let running = false;
  const safetyFetch = globalThis.fetch;
  vi.stubGlobal("fetch", async (input: string, init?: RequestInit) => {
    const url = new URL(input, location.href);
    const method = init?.method ?? "GET";
    if (!["localhost", "127.0.0.1"].includes(url.hostname) || method !== "GET") return safetyFetch(input, init);
    if (url.pathname === "/setup/catalogue") return Response.json({ revision: 1, digest: "a".repeat(64), status: "current", can_rollback: false });
    if (url.pathname === "/setup/status") return Response.json({ engine_capabilities: { schema: 1, routes: [draft, active] } });
    if (url.pathname === "/listen/record/live") return Response.json({
      running, lines: [], muted: false, live_profile: running ? {
        generation: 7, input: "default", asr: active, turn: "timer", lang: "uk", label: "GigaAM",
      } : null,
    });
    if (url.pathname === "/engine/capabilities") return Response.json({ asr_label: "Parakeet" });
    if (url.pathname === "/record/devices") return Response.json({ devices: [] });
    if (url.pathname === "/record/level") return Response.json({ level: 0 });
    if (url.pathname === "/mcp/status") return Response.json({ agent_connected: false });
    return safetyFetch(input, init);
  });
  const view = await mount(<Conversation />);
  try {
    await act(async () => view.container.querySelector<HTMLButtonElement>('button[aria-haspopup="dialog"]')!.click());
    const select = (code: string) => document.querySelector('[role="dialog"] option[value="' + code + '"]')!.closest("select")!;
    const language = select("be");
    await choose(language, "be");
    await choose(select("draft"), "draft");
    expect(available(language)).toEqual(["be", "ru"]);
    running = true;
    await act(async () => { await vi.advanceTimersByTimeAsync(260); });
    expect(available(language)).toEqual(["uk", "en"]);
    expect(language.value).toBe("uk");
    expect(talkPrefs().lang).toBe("be");
  } finally {
    await view.unmount();
  }
});
