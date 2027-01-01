// @vitest-environment happy-dom
import "./support/initialLanguage";
import { act, useState } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import { api, resetProjectRevisions } from "../src/lib/api";
import { listenApi, prepare, VAD_DEFAULTS, type ListenProject } from "../src/lib/listen";
import ListenSettings from "../src/components/listening/ListenSettings";
import ListenEditor from "../src/components/listening/ListenEditor";
import WatchFolder from "../src/components/listening/WatchFolder";
import QuickListen from "../src/components/listening/QuickListen";
import i18n from "../src/lib/i18n";

const row = (task: string, mode = "offline") => ({
  task, mode, route_id: task + mode, model: task, selectable: true, family: task,
  packages: [{ installed: true, selected: true }],
});
const recording = {
  kind: "listening", source: "a", created: 1, recognition_generation: 3, speakers: { "0": "A" },
  name: "sample", duration: 8, lines: [], fixes: [], made: null, reference: "",
  settings: { engine: "", lang: "auto", cloud_model: "", speakers: 0, vad: VAD_DEFAULTS,
    denoise: false, filter: true, separate: false, profiles: { vad: { route_id: "vadoffline" } } },
} as unknown as ListenProject;
const base = { rev: 7, recognition_generation: 3 };
const ranges = { source_version: "abc", frames: 64000, rate: 16000, segments: [{ start_sample: 8000, end_sample: 32000 }] };
const calls: { path: string; body: unknown; rev: string | null }[] = [];
let conflict = false;
let rows = ["asr", "align", "vad", "diar", "paired"].map(task => row(task));
const watch = { config: { folder: "dir", out: "", formats: ["txt"], rules: "", digits: false, keep: true, ...recording.settings }, items: [], on: false };

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  resetProjectRevisions();
  calls.length = 0;
  conflict = false;
  rows = ["asr", "align", "vad", "diar", "paired"].map(task => row(task));
  rows.push(row("asr", "streaming"), row("tts"));
  vi.stubGlobal("fetch", async (url: string, init: RequestInit = {}) => {
    const path = new URL(url, "http://localhost").pathname;
    const body = typeof init.body === "string" ? JSON.parse(init.body) : undefined;
    if (path === "/journal") return Response.json({ ...body, at: 1 });
    if (init.method && init.method !== "GET") calls.push({ path, body, rev: new Headers(init.headers).get("x-project-rev") });
    if (path === "/engine/capabilities") return Response.json({ asr_engines: ["parakeet", "whisper"], engine_capabilities: { schema: 1, routes: rows } });
    if (path === "/voices") return Response.json({ voices: ["own", ""].map(consent => ({ name: consent || "private", audio: "a", card: { consent } })) });
    if (path === "/listen/watch") return Response.json(watch);
    if (path === "/listen/quick/text") {
      const data = init.body as FormData;
      expect(data.get("file")).toMatchObject({ name: "a.wav" });
      expect(JSON.parse(String(data.get("settings")))).toMatchObject({
        lang: "auto", profiles: { asr: { route_id: "asroffline" } },
      });
      return Response.json({ job_id: "quick-job" });
    }
    if (path === "/listen/upload") return Response.json({ pid: "p", project: recording });
    if (path === "/listen/p/export") return Response.json({ file: "a.txt", text: "Привет world" });
    if (path === "/listen/subtitle-rules") return Response.json({ rules: [] });
    if (conflict) return Response.json({ error: "project_changed", detail: "changed" }, { status: 409 });
    if (path.endsWith("/transcribe")) return Response.json({ job_id: "job" });
    if (path.endsWith("/match")) return Response.json({ ...body, score: 0.8, threshold: 0.6, calibration: "test" });
    if (path === "/listen/p") return Response.json(body || recording, { headers: { "x-project-rev": body ? "8" : "7" } });
    throw new Error(path);
  });
});
afterEach(() => { vi.restoreAllMocks(); vi.unstubAllGlobals(); });

function Settings() {
  const [project, change] = useState(recording);
  return <ListenSettings project={project} onChange={change} onClose={vi.fn()} />;
}
function select(root: Element, label: string) {
  return root.querySelector<HTMLSelectElement>(`select[aria-label="${label}"]`)!;
}
async function choose(input: HTMLSelectElement, value: string) {
  await act(async () => {
    input.value = value;
    input.dispatchEvent(new Event("change", { bubbles: true }));
  });
}
async function click(root: Element, label: string) {
  const button = [...root.querySelectorAll("button")].find(b => b.textContent === label)!;
  expect(button).toBeTruthy();
  await act(async () => button.click());
}

it("keeps offline stages independent through Auto and language changes", async () => {
  const { container } = await mount(<Settings />);
  const engine = select(container, i18n.t("listen.engine"));
  const diar = select(container, i18n.t("modelAsr.diar"));
  expect([...engine.options].map(o => o.value)).toEqual(["", "parakeet", "whisper", "openrouter", "fal", "asroffline"]);
  await choose(diar, "diaroffline");
  await choose(engine, "asroffline");
  await choose(select(container, i18n.t("speech.lang")), "zh");
  expect(engine.value).toBe("asroffline");
  expect(select(container, i18n.t("speech.lang")).value).toBe("zh");
  await choose(engine, "");
  expect(engine.value).toBe("");
  expect(diar.value).toBe("diaroffline");
  expect(calls).toHaveLength(0);
});

it("sends watch selections without editor-only controls", async () => {
  const { container } = await mount(<WatchFolder start={{ engine: "", lang: "auto" }} onOpen={vi.fn()} />);
  const modes = container.querySelectorAll<HTMLInputElement>('input[type="radio"]');
  expect([...modes].map(mode => mode.checked)).toEqual([false, true]);
  await act(async () => modes[0].click());
  expect([...modes].map(mode => mode.checked)).toEqual([true, false]);
  await act(async () => modes[1].click());
  expect(calls).toHaveLength(0);
  await choose(select(container, i18n.t("listen.engine")), "asroffline");
  await choose(select(container, i18n.t("speech.lang")), "fr");
  expect(container.textContent).not.toContain(i18n.t("modelAsr.preview"));
  await click(container, i18n.t("listen.watchStart"));
  expect(calls).toEqual([{ path: "/listen/watch", rev: null, body: { folder: "dir", out: "", formats: ["txt"], rules: "", digits: false,
    keep: true, engine: "", lang: "fr", profiles: { ...recording.settings.profiles, asr: { route_id: "asroffline" } } } }]);
});

it("retains a missing choice, refreshes it, and cancels quick mode without writes", async () => {
  const onClose = vi.fn();
  rows = rows.filter(r => r.task !== "vad");
  const { container } = await mount(<QuickListen start={recording.settings} onOpen={vi.fn()} onClose={onClose} />);
  expect(container.querySelector('[role="alert"]')).toBeTruthy();
  rows.push(row("vad"));
  await click(container, i18n.t("url.retry"));
  expect(container.querySelector('[role="alert"]')).toBeNull();
  const engine = select(container, i18n.t("listen.engine"));
  await choose(engine, "asroffline");
  await choose(engine, "fal");
  expect(engine.value).toBe("fal");
  await choose(engine, "openrouter");
  expect(engine.value).toBe("openrouter");
  expect(select(container, i18n.t("modelAsr.vad")).value).toBe("vadoffline");
  await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
  expect(onClose).toHaveBeenCalledOnce();
  expect(calls).toHaveLength(0);
});

it("sends the selected quick profile with the file without creating a project", async () => {
  vi.spyOn(api, "watchJob").mockResolvedValue({ text: "Привет world" });
  const { container } = await mount(<QuickListen start={{ engine: "", lang: "auto" }} onOpen={vi.fn()} onClose={vi.fn()} />);
  await choose(select(container, i18n.t("listen.engine")), "asroffline");
  const input = container.querySelector<HTMLInputElement>('input[type="file"]')!;
  Object.defineProperty(input, "files", { value: [new File(["a"], "a.wav")] });
  await act(async () => { input.dispatchEvent(new Event("change", { bubbles: true })); });
  expect(calls.map(c => c.path)).toEqual(["/listen/quick/text"]);
  expect(container.textContent).toContain("Привет world");
});

it("saves profile-only changes with exact revision and keeps the empty calls", async () => {
  const profiles = { align: { route_id: "alignoffline" } };
  await prepare("p", recording, { engine: "", lang: "auto", profiles });
  await listenApi.transcribe("p");
  await listenApi.speakersMatch("p");
  expect(calls).toEqual([
    { path: "/listen/p", rev: "7", body: { ...recording, settings: { ...recording.settings, profiles } } },
    { path: "/listen/p/transcribe", rev: null, body: {} },
    { path: "/listen/p/speakers/match", rev: null, body: {} },
  ]);
});

it("opens the editor on an empty recording, previews once and applies exact sample intervals", async () => {
  const jobs = vi.spyOn(api, "watchJob").mockResolvedValueOnce({ ...base, ...ranges, project_id: "p", route_id: "vadoffline" })
    .mockResolvedValueOnce({ pid: "p", recognition_generation: 4 });
  const { container } = await mount(<ListenEditor pid="p" onBack={vi.fn()} onOpen={vi.fn()} />);
  await click(container, i18n.t("listen.settings"));
  await click(container, i18n.t("modelAsr.preview"));
  expect(calls).toHaveLength(1);
  expect(container.textContent).toContain(i18n.t("modelAsr.apply"));
  await click(container, i18n.t("modelAsr.apply"));
  expect(jobs).toHaveBeenCalledTimes(2);
  expect(calls.map(c => c.body)).toEqual([{ ...base, operation: "vad_preview", route_id: "vadoffline" },
    { ...base, operation: "transcribe_ranges", route_id: "vadoffline", ...ranges }]);
  expect(calls.every(c => c.rev === null)).toBe(true);
});

it("drops late segments after a model change and ignores a duplicate preview", async () => {
  let finish!: (result: unknown) => void;
  const pending = new Promise<unknown>(resolve => { finish = resolve; });
  vi.spyOn(api, "watchJob").mockReturnValue(pending);
  const actions = { pid: "p", rev: 7, current: () => true, flushStrict: async () => {}, reload: vi.fn(),
    trackJob: () => vi.fn(), play: vi.fn(), pause: vi.fn() };
  const ui = (project: ListenProject) => <ListenSettings actions={actions} project={project} onChange={vi.fn()} onClose={vi.fn()} />;
  const { container, rerender } = await mount(ui(recording));
  await click(container, i18n.t("modelAsr.preview"));
  await click(container, i18n.t("modelAsr.preview"));
  await rerender(ui({ ...recording, settings: { ...recording.settings, engine: "parakeet" } }));
  await act(async () => finish({ ...base, ...ranges, project_id: "p", route_id: "vadoffline" }));
  expect(calls).toHaveLength(1);
  expect(container.textContent).not.toContain(i18n.t("modelAsr.apply"));
});

it("retries a rejected pair with a permitted audio voice and resets on pid change", async () => {
  const actions = { pid: "p", rev: 7, current: () => true, flushStrict: async () => {}, reload: vi.fn(),
    trackJob: () => vi.fn(), play: vi.fn(), pause: vi.fn() };
  const ui = (pid: string) => <ListenSettings actions={{ ...actions, pid }} project={recording} onChange={vi.fn()} onClose={vi.fn()} />;
  const { container, rerender } = await mount(ui("p"));
  const voice = select(container, i18n.t("modelAsr.voice"));
  expect([...voice.options].map(o => o.value)).toEqual(["", "own"]);
  await choose(voice, "own");
  await choose(select(container, i18n.t("listen.speakerName")), "0");
  conflict = true;
  await click(container, i18n.t("modelAsr.pair"));
  expect(actions.reload).toHaveBeenCalledOnce();
  conflict = false;
  await click(container, i18n.t("modelAsr.pair"));
  expect(calls[1]).toEqual({ path: "/listen/p/speakers/match", rev: null,
    body: { ...base, speaker: "0", reference_voice: "own", route_id: "pairedoffline" } });
  expect(container.textContent).toContain("test");
  await rerender(ui("q"));
  expect(select(container, i18n.t("modelAsr.voice")).value).toBe("");
});
