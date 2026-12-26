import { act, createElement, type ComponentType } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type {} from "../src/i18next";
import type {} from "../src/locales/additions/pr015";
import type { SpeechProject } from "../src/lib/speech";
import type { ConflictChoice, ProjectConflict } from "../src/lib/saveRecovery";
import i18n from "../src/lib/i18n";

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

const fetchMock = vi.hoisted(() => {
  const fetcher = vi.fn<(path: string, init?: RequestInit) => Promise<Response>>(async () => Response.json({}));
  vi.stubGlobal("fetch", fetcher);
  return fetcher;
});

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


type Resolve = (choice: ConflictChoice) => Promise<void>;
type ConflictProps = { conflict: ProjectConflict; onResolve: Resolve };
const { default: VersionConflict } = await vi.importActual<{ default: ComponentType<ConflictProps> }>("../src/components/VersionConflict");
const { default: ProjectEditor } = await vi.importActual<EditorModule>("../src/components/speech/ProjectEditor");
let container: HTMLDivElement;
let root: Root;
const resolve = vi.fn<Resolve>();
const t = i18n.getFixedT("en");

beforeEach(async () => {
  vi.stubGlobal("__APP_VERSION__", "0.3.5");
  vi.stubGlobal("fetch", fetchMock);
  await i18n.changeLanguage("en");
  fetchMock.mockClear();
  resolve.mockReset().mockResolvedValue(undefined);
  container = document.createElement("div");
  document.body.append(container);
  root = createRoot(container);
});

afterEach(async () => {
  await act(async () => { root.unmount(); });
  container.remove();
  vi.unstubAllGlobals();
});

const panel = () => container.querySelector<HTMLElement>('[role="alertdialog"]')!;
function button(label: string, parent: HTMLElement = panel()) {
  const found = Array.from(parent.querySelectorAll("button")).find(b => b.textContent?.trim() === label);
  if (!found) throw new Error(label);
  return found;
}
const press = (label: string, parent?: HTMLElement) => act(async () => { button(label, parent).click(); });
const escape = () => act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
const show = (kind: ProjectConflict["kind"], allowed = true) => act(async () => {
  root.render(createElement(VersionConflict, {
    conflict: { kind, canKeepLocal: allowed, canUseServer: allowed, busy: false }, onResolve: resolve,
  }));
});

it.each([
  ["merge", "speech.conflictMerge"],
  ["unknownWrite", "speech.conflictUnknownWrite"],
  ["recognitionChanged", "speech.conflictRecognitionChanged"],
] as const)("explains %s, keeps focus and requires confirmation", async (kind, message) => {
  await show(kind);
  expect(panel().textContent).toContain(t(message));
  expect(document.activeElement).toBe(button(t("speech.conflictRetry")));
  const server = button(t("speech.conflictServer"));
  server.focus();
  server.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, cancelable: true, key: "Tab" }));
  expect(document.activeElement).toBe(button(t("speech.conflictRetry")));
  await press(t("speech.conflictServer"));
  expect(panel().textContent).toContain(t("speech.conflictConfirmDiscard"));
  expect(document.activeElement).toBe(button(t("common.cancel")));
  expect(button(t("speech.conflictServer")).disabled).toBe(false);
  await escape();
  expect(panel().textContent).toContain(t(message));
  await escape();
  await act(async () => { panel().parentElement!.click(); });
  await press(t("speech.conflictLocal"));
  expect(panel().textContent).toContain(t("speech.conflictConfirmOverwrite"));
  expect(document.activeElement).toBe(button(t("common.cancel")));
  await press(t("common.cancel"));
  expect(resolve).not.toHaveBeenCalled();
  await press(t("speech.conflictLocal"));
  const confirm = button(t("speech.conflictLocal"));
  const wait = deferred<void>();
  resolve.mockReturnValueOnce(wait.promise);
  await act(async () => { confirm.click(); confirm.click(); });
  await escape();
  expect(resolve).toHaveBeenCalledExactlyOnceWith("local");
  expect(confirm.disabled).toBe(true);
  await act(async () => { wait.reject(new Error("new revision")); });
  expect(panel().querySelector('[role="alert"]')?.textContent).toBe("new revision");
  await press(t("speech.conflictServer"));
  await press(t("speech.conflictServer"));
  expect(resolve.mock.calls).toEqual([["local"], ["server"]]);
});

it("offers only a safe read until a retry succeeds", async () => {
  await show("unknownWrite", false);
  const retry = button(t("speech.conflictRetry"));
  expect(panel().querySelectorAll("button")).toHaveLength(1);
  resolve.mockRejectedValueOnce(new Error("offline"));
  await act(async () => { retry.click(); retry.click(); });
  expect(panel().querySelector('[role="alert"]')?.textContent).toBe("offline");
  await press(t("speech.conflictRetry"));
  expect(resolve.mock.calls).toEqual([["retry"], ["retry"]]);
  await show("unknownWrite");
  expect(button(t("speech.conflictServer")).disabled).toBe(false);
});

it("keeps the editor and pasted text under a lost POST, retries just GET and accepts the server once", async () => {
  const post = deferred<Response>();
  const read = deferred<Response>();
  const reply = (rev: number, name: string) => Response.json(project(name), { headers: { "x-project-rev": String(rev) } });
  let gets = 0;
  fetchMock.mockImplementation(async path => {
    const route = new URL(path, location.href).pathname;
    if (route === "/jobs") return Response.json({ jobs: [] });
    if (route === "/projects/p/text") return post.promise;
    if (route === "/projects/p") {
      gets++;
      if (gets === 1) return reply(1, "before");
      if (gets === 2) return read.promise;
      return reply(2, "after");
    }
    throw new Error(path);
  });
  await act(async () => { root.render(createElement(ProjectEditor, { pid: "p", onBack: vi.fn() })); });
  const editorName = container.querySelector("input")!;
  expect(editorName.value).toBe("before");
  await act(async () => { container.querySelector<HTMLButtonElement>('[aria-haspopup="menu"]')!.click(); });
  await press(t("speech.textReplace"), container);
  const field = container.querySelector("textarea")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(field, "pasted draft");
    field.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await press(t("speech.textReplaceDo"), container.querySelector<HTMLElement>('[role="dialog"]')!);
  await press(t("speech.textReplaceDo"));
  await act(async () => { post.reject(new Error("timeout")); });
  expect(panel().textContent).toContain(t("speech.conflictUnknownWrite"));
  expect(button(t("speech.conflictRetry")).disabled).toBe(true);
  await act(async () => { read.reject(new Error("unavailable")); });
  expect(panel().contains(document.activeElement)).toBe(true);
  await escape();
  expect(field.value).toBe("pasted draft");
  expect(editorName.value).toBe("before");
  await press(t("speech.conflictRetry"));
  await press(t("speech.conflictServer"));
  await escape();
  expect(field.isConnected).toBe(true);
  await press(t("speech.conflictServer"));
  await press(t("speech.conflictServer"));
  expect(panel()).toBeNull();
  expect(editorName.value).toBe("after");
  expect(field.value).toBe("pasted draft");
  expect(field.isConnected).toBe(true);
  expect(fetchMock.mock.calls.filter(([url]) => url.includes("/projects/")).map(([, init]) => init?.method ?? "GET"))
    .toEqual(["GET", "POST", "GET", "GET"]);
});
