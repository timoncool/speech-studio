import { act, createElement, StrictMode, useEffect, type ComponentType } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { ListenCard } from "../src/lib/listen";
import { speechApi, type ProjectCard } from "../src/lib/speech";
import { useRecentProjects } from "../src/lib/useRecentProjects";
import { BASE } from "../src/lib/api";
import { project, settings } from "./support/factories";

vi.mock("../src/lib/api", async (importOriginal) => ({
  ...await importOriginal<typeof import("../src/lib/api")>(),
  api: { setupStatus: (await importOriginal<typeof import("../src/lib/api")>()).api.setupStatus,
    capabilities: async () => ({ selection: {}, asr_engines: [] }) },
  ApiError: class extends Error {},
  useSpeechChoice: () => ({ engine: "higgs", blocked: false, mac: false, error: null }),
}));
vi.mock("../src/lib/i18n", () => ({ DUB_LANGS: [] }));
vi.mock("../src/lib/engines", () => ({ useEngines: () => [], isCloudEngine: () => false }));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({
    t: (key: string, params?: object) => params ? key + JSON.stringify(params) : key,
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

const speech: ProjectCard = { kind: "speech", pid: "s", name: "Book", mtime: 1, ready: 7, blocks: 19 };
const listening: ListenCard = {
  kind: "listening", pid: "l", name: "Interview", created: 1, mtime: 2,
  duration: 135, transcribed: true, lines: 51, speakers: 3,
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((accept, decline) => { resolve = accept; reject = decline; });
  return { promise, resolve, reject };
}

async function changed() {
  await act(async () => { window.dispatchEvent(new CustomEvent("speech:projects-changed", { detail: {} })); });
}

let root: Root;
let container: HTMLElement;
beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(async () => {
  await act(async () => { root.unmount(); });
  container.remove();
  vi.restoreAllMocks();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

describe("recent project reads", () => {
  let state: ReturnType<typeof useRecentProjects<ProjectCard>>;
  function Probe({ read }: { read: (signal: AbortSignal) => Promise<ProjectCard[]> }) {
    const result = useRecentProjects(read);
    useEffect(() => { state = result; });
    return null;
  }

  async function mount(read: (signal: AbortSignal) => Promise<ProjectCard[]>) {
    await act(async () => { root.render(createElement(StrictMode, null, createElement(Probe, { read }))); });
  }

  it("reads once in StrictMode and ignores late success and failure after newer notices", async () => {
    const first = deferred<ProjectCard[]>();
    const second = deferred<ProjectCard[]>();
    const third = deferred<ProjectCard[]>();
    const read = vi.fn<(signal: AbortSignal) => Promise<ProjectCard[]>>()
      .mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise)
      .mockReturnValueOnce(third.promise).mockResolvedValueOnce([listening]);
    await mount(read);
    expect(read).toHaveBeenCalledTimes(1);
    await changed();
    expect(read).toHaveBeenCalledTimes(2);
    expect(read.mock.calls[0][0].aborted).toBe(true);
    expect(read.mock.calls[1][0].aborted).toBe(false);
    await act(async () => { second.resolve([speech]); });
    await act(async () => { first.resolve([]); });
    expect(state.projects).toEqual([speech]);
    await changed();
    await changed();
    await act(async () => { third.reject(new Error("stale")); });
    expect(state.projects).toEqual([listening]);
    expect(state.loadError).toBeNull();
  });

  it("does not replace a newer error or the last good list with a stale response", async () => {
    const stale = deferred<ProjectCard[]>();
    const read = vi.fn().mockResolvedValueOnce([speech]).mockReturnValueOnce(stale.promise)
      .mockRejectedValueOnce(new Error("refresh failed"));
    await mount(read);
    await changed();
    await changed();
    await act(async () => { stale.resolve([]); });
    expect(state.projects).toEqual([speech]);
    expect(state.loadError).toBe("refresh failed");
  });

  it("times out only the current wait after 45 seconds and can retry without waiting for transport", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const slow = deferred<ProjectCard[]>();
    const read = vi.fn<(signal: AbortSignal) => Promise<ProjectCard[]>>()
      .mockReturnValueOnce(slow.promise).mockReturnValueOnce(slow.promise).mockResolvedValueOnce([speech]);
    await mount(read);
    await act(async () => { await vi.advanceTimersByTimeAsync(44_000); });
    await changed();
    expect(vi.getTimerCount()).toBe(1);
    await act(async () => { await vi.advanceTimersByTimeAsync(44_999); });
    expect(state.loadError).toBeNull();
    await act(async () => { await vi.advanceTimersByTimeAsync(1); });
    expect(read.mock.calls[1][0].aborted).toBe(true);
    expect(state.loadError).toMatch(/timed out/i);
    expect(state.projects).toBeNull();
    await act(async () => { await state.load(); });
    await act(async () => { slow.resolve([]); });
    expect(state.projects).toEqual([speech]);
    expect(state.loadError).toBeNull();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("cancels pending work and stops responding to events and callbacks after unmount", async () => {
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const pending = deferred<ProjectCard[]>();
    const read = vi.fn<(signal: AbortSignal) => Promise<ProjectCard[]>>().mockReturnValue(pending.promise);
    await mount(read);
    await act(async () => { root.render(null); });
    expect(read.mock.calls[0][0].aborted).toBe(true);
    expect(vi.getTimerCount()).toBe(0);
    await changed();
    await state.load();
    state.removed(speech.pid);
    pending.reject(new Error("late"));
    expect(read).toHaveBeenCalledTimes(1);
  });
});

describe("Russian Drama corpus", () => {
  const runtime = { state: "confirmed", currentVersion: "2", expectedVersion: "2", ruIpa: true };
  async function picker(dramaRuntime: unknown, refuseFirst = false) {
    vi.spyOn(speechApi, "list").mockResolvedValue({ projects: [] });
    const open = vi.fn();
    const requests: Record<string, unknown>[] = [];
    const fetch = vi.spyOn(globalThis, "fetch").mockImplementation(async (url, init) => {
      if (String(url).startsWith(BASE + "/setup/status"))
        return Response.json({ components: [{ id: "drama3", installed: true, dramaRuntime }] });
      if (url !== BASE + "/projects" || init?.method !== "POST") throw new Error(String(url));
      const body = JSON.parse(String(init.body));
      requests.push(body);
      if (refuseFirst && requests.length === 1) throw new Error("offline");
      return Response.json({ project_id: "test", project: project([], {
        settings: settings({ drama_ipa_mode: body.drama_ipa_mode }),
      }) });
    });
    await act(async () => { root.render(createElement(ProjectsHome, { onOpen: open })); });
    await act(async () => { container.querySelector<HTMLButtonElement>("#speech-way-more")!.click(); });
    const corpus = container.querySelector<HTMLSelectElement>("#speech-way-panel select")!;
    const select = async (field: HTMLSelectElement, value: string) => act(async () => {
      field.value = value;
      field.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await select(corpus, "ru_drama_ipa");
    const mode = container.querySelector<HTMLOptionElement>('option[value="plain"]')!.parentElement as HTMLSelectElement;
    const submit = () => [...container.querySelectorAll("button")].find(button => button.textContent === "speech.corpus")!;
    return { fetch, requests, open, select, corpus, mode, submit };
  }

  it.each(["plain", "ipa", "compat"])("sends only the chosen trial and clears %s on exit", async mode => {
    const ui = await picker(runtime);
    expect(ui.mode.value).toBe("plain");
    await ui.select(ui.mode, mode);
    expect(ui.requests).toHaveLength(0);
    await act(async () => { ui.submit().click(); });
    expect(ui.requests).toEqual([{ corpus: "ru_drama_ipa", drama_ipa_mode: mode,
      name: "speech.corpusSets.ru_drama_ipa", key: expect.any(String) }]);
    expect(ui.open).toHaveBeenCalledWith("test");
    await ui.select(ui.corpus, "ru_hard");
    await act(async () => { ui.submit().click(); });
    expect(ui.requests[1]).toEqual({ text: "", corpus: "ru_hard", voice: null, engine: "higgs" });
    expect(ui.fetch.mock.calls.filter(([, init]) => init?.method === "POST")).toHaveLength(2);
  });

  it.each([undefined, null, { ...runtime, state: "outdated" }, { ...runtime, currentVersion: "1" }])(
    "does not trust installation without a confirmed Windows runtime: %j", async status => {
      const ui = await picker(status);
      expect(ui.submit().disabled).toBe(true);
      expect(container.textContent).toContain("fk054.platform");
      expect(ui.requests).toHaveLength(0);
    });

  it("retains the creation key and restores focus after failure", async () => {
    const ui = await picker(runtime, true);
    await act(async () => { ui.submit().click(); });
    expect(ui.open).not.toHaveBeenCalled();
    expect(document.activeElement).toBe(ui.submit());
    expect(container.querySelector('[role="alert"]')?.textContent).toContain("offline");
    await act(async () => { ui.submit().click(); });
    expect(ui.requests).toHaveLength(2);
    expect(ui.requests[1].key).toBe(ui.requests[0].key);
    expect(ui.open).toHaveBeenCalledTimes(1);
  });

  it("allows only explicit plain control without the optional export", async () => {
    const ui = await picker({ ...runtime, ruIpa: false });
    expect(ui.submit().disabled).toBe(false);
    for (const mode of ["ipa", "compat"]) {
      await ui.select(ui.mode, mode);
      expect(ui.submit().disabled).toBe(true);
      expect(ui.mode.value).toBe(mode);
    }
    expect(ui.requests).toHaveLength(0);
  });
});

describe("home screens", () => {
  it.each([true, false])("keeps card statistics and open actions with lines (transcribed=%s)", async (transcribed) => {
    const pending = deferred<{ projects: ProjectCard[] }>();
    const both = { projects: [speech, { ...listening, transcribed }] };
    const list = vi.spyOn(speechApi, "list").mockReturnValueOnce(pending.promise).mockResolvedValueOnce(both);
    const openSpeech = vi.fn();
    const openListening = vi.fn();
    await act(async () => {
      root.render(createElement(StrictMode, null,
        createElement(ProjectsHome, { onOpen: openSpeech }),
        createElement(ListeningHome, { onOpen: openListening })));
    });
    expect(list).toHaveBeenCalledTimes(2);
    expect(list.mock.calls).toEqual([[expect.any(AbortSignal)], [expect.any(AbortSignal)]]);
    expect(list.mock.calls[0][0]).not.toBe(list.mock.calls[1][0]);
    expect(container.querySelectorAll("li")).toHaveLength(1);
    await act(async () => { pending.resolve(both); });
    const cards = container.querySelectorAll("li");
    expect(cards).toHaveLength(2);
    expect(cards[0].textContent).toContain(speech.name);
    expect(cards[0].textContent).toContain('speech.readyOf{"ready":7,"total":19}');
    expect(cards[1].textContent).toContain(listening.name);
    expect(cards[1].textContent).toContain("2:15");
    expect(cards[1].textContent).toContain('listen.cardLines{"n":51,"speakers":3}');
    cards[0].querySelector("button")!.click();
    cards[1].querySelector("button")!.click();
    expect(openSpeech).toHaveBeenCalledWith(speech.pid);
    expect(openListening).toHaveBeenCalledWith(listening.pid);
    expect(list).toHaveBeenCalledTimes(2);
  });

  describe.each([
    { Home: ProjectsHome, card: speech, empty: "speech.noProjects" },
    { Home: ListeningHome, card: listening, empty: "listen.noProjects" },
  ])("$card.kind", ({ Home, card, empty }) => {
    it("replaces the first spinner with an alert and retries to a genuine empty result", async () => {
      const list = vi.spyOn(speechApi, "list").mockRejectedValueOnce(new Error("offline"))
        .mockResolvedValueOnce({ projects: [] });
      await act(async () => { root.render(createElement(Home, { onOpen: vi.fn() })); });
      const alert = container.querySelector('[role="alert"]')!;
      expect(alert.textContent).toContain("offline");
      expect(container.querySelector(".animate-spin")).toBeNull();
      expect(container.textContent).not.toContain(empty);
      const retry = alert.querySelector("button")!;
      expect(retry.textContent).toBe("url.retry");
      await act(async () => { retry.click(); });
      expect(list).toHaveBeenCalledTimes(2);
      expect(container.querySelector('[role="alert"]')).toBeNull();
      expect(container.textContent).toContain(empty);
    });

    it("removes only after success, keeps other cards on refresh failure and reloads on undo", async () => {
      const both = { projects: [card, { ...card, pid: "other", name: "Other" }] };
      const stale = deferred<typeof both>();
      const refresh = deferred<typeof both>();
      const list = vi.spyOn(speechApi, "list").mockResolvedValueOnce(both)
        .mockReturnValueOnce(stale.promise).mockReturnValueOnce(refresh.promise).mockResolvedValueOnce(both);
      const remove = vi.spyOn(speechApi, "remove").mockRejectedValueOnce(new Error("locked"))
        .mockResolvedValueOnce({ deleted: card.pid });
      const restore = vi.spyOn(speechApi, "restore").mockResolvedValue({ restored: card.pid });
      await act(async () => { root.render(createElement(Home, { onOpen: vi.fn() })); });
      const trash = container.querySelector<HTMLButtonElement>("li button:last-child")!;
      await act(async () => { trash.click(); });
      expect(container.querySelector('[role="alert"]')!.textContent).toContain("locked");
      expect(container.querySelectorAll("li")).toHaveLength(2);
      expect(list).toHaveBeenCalledTimes(1);
      await changed();
      await act(async () => { trash.click(); });
      expect(remove).toHaveBeenCalledWith(card.pid);
      expect(list).toHaveBeenCalledTimes(3);
      expect(container.querySelectorAll("li")).toHaveLength(1);
      await act(async () => { stale.resolve(both); });
      await act(async () => { refresh.reject(new Error("refresh failed")); });
      expect(container.querySelectorAll("li")).toHaveLength(1);
      expect(container.querySelector("li")!.textContent).toContain("Other");
      expect(container.textContent).toContain("refresh failed");
      const undo = Array.from(document.querySelectorAll("button")).find((button) => !button.closest("section") && button.textContent);
      await act(async () => { undo!.click(); });
      expect(restore).toHaveBeenCalledWith(card.pid);
      expect(list).toHaveBeenCalledTimes(4);
      expect(container.querySelectorAll("li")).toHaveLength(2);
      expect(container.textContent).not.toContain("refresh failed");
    });
  });
});
