import { act, createElement, useState, type ComponentType } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, expectTypeOf, it, vi } from "vitest";
import type { ParseKeys, TypeOptions } from "i18next";
import type {} from "../src/i18next";
import type { SpeechProject } from "../src/lib/speech";
import { bundles, LANGS, type Lang } from "../src/locales/additions";

vi.mock("../src/lib/livePlayback", () => ({ useLivePlayback: () => null }));
vi.mock("../src/lib/engines", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/engines")>(), useEngines: () => null,
}));
vi.mock("../src/lib/voices", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/voices")>(), useVoices: () => ({ listing: null }),
}));
vi.mock("../src/components/speech/QualityReport", () => ({ default: () => null, QualityButton: () => null }));
vi.mock("../src/components/speech/Transport", () => ({ default: () => null }));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/components/speech/BlockRow", () => ({ default: () => null }));

type EditorModule = { default: ComponentType<{ pid: string; onBack: () => void }> };
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((res, rej) => { resolve = res; reject = rej; });
  return { promise, resolve, reject };
}


function project(pid: string): SpeechProject {
  return {
    kind: "speech", version: 1, name: pid, created: 0, cast: {}, dictionary: [],
    chapters: [],
    settings: {
      lang: "en", engine: "higgs", voice: null, pause_same_ms: 300, pause_switch_ms: 500, loudness: "video",
      params: { temperature: 1, top_k: 50, top_p: 1, seed_mode: "random", seed: 1, max_tokens: 0, steps: 8, speed: 1 },
      qc: { asr_check: false, strictness: "normal", takes: 1, similarity: false },
      auto_stress: false, normalize: true, normalize_off: [], timeline: false, max_stretch: 1,
      lead_into_silence: true, room_tone: false, breaths: false, continuation: false, tidy_pauses: true,
      level_pieces: true, cloud_model: "", cloud_voice: "", cloud_values: {},
    },
  };
}


const keys = ["status.working", "speech.allProjects"] as const satisfies readonly ParseKeys[];

function label(packs: typeof bundles, lang: Lang, key: (typeof keys)[number]) {
  const [group, name] = key.split(".");
  const branch = packs[lang][group];
  const value: unknown = branch && typeof branch === "object" ? Reflect.get(branch, name) : undefined;
  if (!Object.hasOwn(packs[lang], group) || !branch || typeof branch !== "object" || !Object.hasOwn(branch, name)
      || typeof value !== "string" || !value.trim() || [key, name].includes(value.trim()) || /[{}]/.test(value)) {
    throw new Error(lang + ":" + key);
  }
  return value;
}

let container: HTMLDivElement;
let root: Root;
let first: ReturnType<typeof deferred<Response>>;
let ProjectEditor: EditorModule["default"];
let translator: typeof import("../src/lib/i18n").default;
const back = vi.fn();
const fetchMock = vi.fn<(path: string, init?: RequestInit) => Promise<Response>>();

function Page() {
  const [pid, select] = useState<string | null>("A");
  return pid ? createElement(ProjectEditor, { pid, onBack: () => { back(); select(null); } })
    : createElement("button", { onClick: () => select("B") }, "B");
}

beforeEach(async () => {
  first = deferred<Response>();
  back.mockClear();
  fetchMock.mockReset().mockImplementation(async (path, init) => {
    const url = new URL(path, location.href);
    if (url.pathname === "/settings/ui-lang") return Response.json({});
    if (url.pathname === "/projects/A" && init?.method !== "PUT") return first.promise;
    if (url.pathname === "/projects/B") return Response.json(project("B"), { headers: { "x-project-rev": "1" } });
    if (url.pathname === "/jobs") return Response.json({ jobs: [] });
    throw new Error(path);
  });
  vi.stubGlobal("fetch", fetchMock);
  vi.stubGlobal("__APP_VERSION__", "0.3.5");
  translator = (await import("../src/lib/i18n")).default;
  (await import("../src/lib/api")).resetProjectRevisions();
  ProjectEditor = (await vi.importActual<EditorModule>("../src/components/speech/ProjectEditor")).default;
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
  await act(async () => { root.render(createElement(Page)); });
});

afterEach(async () => {
  try {
    await act(async () => { root.unmount(); });
    container.remove();
    await translator.changeLanguage("en");
  } finally {
    vi.unstubAllGlobals();
  }
});

const button = () => container.querySelector("button")!;
const status = () => container.querySelector('[role="status"]');

it("renders the two exact local resources in each language, not an English fallback", async () => {
  expectTypeOf<TypeOptions["strictKeyChecks"]>().toEqualTypeOf<true>();
  expectTypeOf<(typeof keys)[number]>().toExtend<ParseKeys>();
  expect(LANGS).toEqual(["en", "ru", "zh", "es", "pt", "fr", "tr"]);
  for (const lang of LANGS) {
    await act(async () => { await translator.changeLanguage(lang); });
    expect(container.querySelectorAll("button")).toHaveLength(1);
    expect(status()?.querySelector("svg")?.getAttribute("aria-hidden")).toBe("true");
    for (const key of keys) {
      const value = label(bundles, lang, key);
      expect(translator.getResource(lang, "t", key)).toBe(value);
      const result = translator.getFixedT(lang)(key, { returnDetails: true });
      expect(result.usedLng).toBe(lang);
      expect(result.usedNS).toBe("t");
      expect(result.res).toBe(value);
      expect(key === "status.working" ? status()?.textContent : button().textContent).toBe(value);
    }
  }
  const copy = structuredClone(bundles);
  const speech = copy.fr.speech;
  if (!speech || typeof speech !== "object") throw new Error("fr:speech");
  Reflect.deleteProperty(speech, "allProjects");
  expect(label(copy, "en", "speech.allProjects")).toBeTruthy();
  expect(() => label(copy, "fr", "speech.allProjects")).toThrow("fr:speech.allProjects");
});

it.each(["resolved", "failed"])("leaves A by keyboard, reopens B and ignores A's late %s read", async result => {
  const exit = button();
  exit.focus();
  expect(document.activeElement).toBe(exit);
  expect(exit.disabled).toBe(false);
  await act(async () => {
    const enter = new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true });
    expect(exit.dispatchEvent(enter)).toBe(true);
    exit.click();
  });
  expect(back).toHaveBeenCalledOnce();
  expect(button().textContent).toBe("B");
  await act(async () => { button().click(); });
  const title = () => container.querySelector("input")?.value;
  expect(title()).toBe("B");
  expect(Array.from(container.querySelectorAll('[role="status"]'), node => node.textContent)).not.toContain(translator.t("status.working"));
  expect(Array.from(container.querySelectorAll("button")).filter(b => b.textContent === translator.t("speech.allProjects"))).toHaveLength(0);
  await act(async () => {
    if (result === "resolved") first.resolve(Response.json(project("A"), { headers: { "x-project-rev": "1" } }));
    else first.reject(new Error("late A"));
  });
  expect(title()).toBe("B");
  expect(container.textContent).not.toContain("late A");
  expect(fetchMock.mock.calls.filter(([path]) => path.endsWith("/projects/A"))).toHaveLength(1);
});

it("retains the opened editor through a failed final write and guards a double exit", async () => {
  await act(async () => { first.resolve(Response.json(project("A"), { headers: { "x-project-rev": "2" } })); });
  const input = container.querySelector("input")!;
  const exit = button();
  expect(exit.getAttribute("aria-label")).toBe(translator.t("speech.allProjects"));
  const write = deferred<Response>();
  fetchMock.mockReturnValueOnce(write.promise);
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "draft");
    input.dispatchEvent(new Event("input", { bubbles: true }));
    exit.click();
    exit.click();
  });
  expect(back).not.toHaveBeenCalled();
  await act(async () => { write.reject(new Error("write failed")); });
  expect(container.textContent).toContain("write failed");
  expect(input.value).toBe("draft");
  expect(back).not.toHaveBeenCalled();
  fetchMock.mockResolvedValueOnce(Response.json(project("draft"), { headers: { "x-project-rev": "3" } }));
  await act(async () => { exit.click(); exit.click(); });
  expect(back).toHaveBeenCalledOnce();
  expect(fetchMock.mock.calls.filter(([path, init]) => path.endsWith("/projects/A") && init?.method === "PUT")).toHaveLength(2);
});

it("keeps the focused return button and replaces the loading status with the error", async () => {
  const exit = button();
  exit.focus();
  await act(async () => { first.reject(new Error("unavailable")); });
  expect(container.querySelector('[role="alert"]')?.textContent).toBe("unavailable");
  expect(status()).toBeNull();
  expect(container.querySelectorAll("button")).toHaveLength(1);
  expect(document.activeElement).toBe(exit);
  expect(exit.textContent).toBe(translator.t("speech.allProjects"));
  await act(async () => { exit.click(); });
  expect(back).toHaveBeenCalledOnce();
});
