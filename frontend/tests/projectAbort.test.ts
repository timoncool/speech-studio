import { act, createElement, StrictMode, type ComponentType } from "react";
import { createRoot } from "react-dom/client";
import { afterEach, expect, it, vi } from "vitest";
import { BASE, WINDOW_ID } from "../src/lib/api";

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key }, DUB_LANGS: [] }));
vi.mock("../src/lib/engines", () => ({ useEngines: () => [], isCloudEngine: () => false }));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, values?: { detail?: string }) => values?.detail ? key + ": " + values.detail : key,
    i18n: { language: "ru" },
  }),
}));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/components/speech/QuickSpeak", () => ({ default: () => null, SpeechEngineSelect: () => null }));
vi.mock("../src/components/speech/BookImport", async original => ({
  ...await original<typeof import("../src/components/speech/BookImport")>(),
  default: () => null,
}));
vi.mock("../src/components/speech/PodcastWriter", () => ({ default: () => null }));
vi.mock("../src/components/speech/RenderLibrary", () => ({ default: () => null }));
vi.mock("../src/components/listening/QuickListen", () => ({ default: () => null }));
vi.mock("../src/components/listening/WatchFolder", () => ({ default: () => null, StartProfile: () => null }));
vi.mock("../src/components/UrlImport", () => ({ default: () => null }));

type HomeModule = { default: ComponentType<{ onOpen: (pid: string) => void }> };
const { default: ProjectsHome } = await vi.importActual<HomeModule>("../src/components/speech/ProjectsHome");
const { default: ListeningHome } = await vi.importActual<HomeModule>("../src/components/listening/ListeningHome");
const { default: TalkArchive } = await vi.importActual<HomeModule>("../src/components/talk/TalkArchive");

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

it.each([
  { Home: ProjectsHome, path: "/projects", empty: "speech.noProjects" },
  { Home: ListeningHome, path: "/projects", empty: "listen.noProjects" },
  { Home: TalkArchive, path: "/projects?scope=live", empty: "talkArchive.empty" },
])("aborts replaced, timed out and unmounted fetches and retries: $empty", async ({ Home, path, empty }) => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
  const requests: RequestInit[] = [];
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    if (url === BASE + "/engine/capabilities") return Response.json({ selection: {}, asr_engines: [] });
    if (url === BASE + "/engine/presets") return Response.json({ presets: [], hardware: {}, current: "" });
    if (url === BASE + "/speech/live/archive/policy") return Response.json({ revision: "1", retention: "keep" });
    if (url !== BASE + path) throw new Error(url);
    requests.push(init);
    if (requests.length === 3) return Response.json({ projects: [] });
    return new Promise<Response>((_, reject) => {
      init.signal?.addEventListener("abort", () => reject(init.signal!.reason), { once: true });
    });
  });
  const container = document.createElement("div");
  const root = createRoot(container);
  const refresh = () => act(async () => {
    window.dispatchEvent(new CustomEvent("speech:projects-changed", { detail: {} }));
  });
  try {
    await act(async () => { root.render(createElement(StrictMode, null, createElement(Home, { onOpen: vi.fn() }))); });
    expect(requests).toHaveLength(1);
    expect(new Headers(requests[0].headers).get("x-speech-window")).toBe(WINDOW_ID);
    expect(requests[0].signal?.aborted).toBe(false);
    await refresh();
    expect(requests[0].signal?.aborted).toBe(true);
    expect(requests[1].signal?.aborted).toBe(false);
    await act(async () => { await vi.advanceTimersByTimeAsync(45_000); });
    expect(requests[1].signal?.reason.name).toBe("TimeoutError");
    expect(container.querySelector('[role="alert"]')?.textContent).toMatch(/timed out/i);
    const retry = Array.from(container.querySelectorAll("button")).find(button =>
      button.textContent === (Home === TalkArchive ? "talkArchive.reload" : "url.retry"));
    await act(async () => { retry!.click(); });
    expect(requests[2].signal?.aborted).toBe(false);
    expect(container.querySelector('[role="alert"]')).toBeNull();
    expect(container.textContent).toContain(empty);
    await refresh();
    expect(requests[3].signal?.aborted).toBe(false);
  } finally {
    await act(async () => { root.unmount(); });
  }
  expect(requests[3].signal?.aborted).toBe(true);
});
