// @vitest-environment happy-dom
import "./support/initialLanguage";
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import { api } from "../src/lib/api";
import { listenApi, VAD_DEFAULTS, type ListenProject } from "../src/lib/listen";
import i18n from "../src/lib/i18n";
import ListenSettings from "../src/components/listening/ListenSettings";

const project: ListenProject = {
  kind: "listening", version: 1, name: "test", source: "source.wav", origin: "file", created: 1,
  recognition_generation: 2, duration: 1, speakers: { a: "Lee", b: "Kim" }, reference: "", fixes: [], lines: [], made: null,
  settings: { engine: "", lang: "fr", cloud_model: "", speakers: 0, vad: VAD_DEFAULTS, denoise: false,
    filter: true, separate: false, prompt: "", denoise_db: 18,
    profiles: { vad: { route_id: "vad" }, asr: { route_id: "first", request: { return_timestamps: false } } } },
};
const base = { rev: 4, recognition_generation: 2 };
const preview = { ...base, route_id: "vad", project_id: "p", source_version: "v1", rate: 8000, frames: 8000,
  segments: [{ start_sample: 0, end_sample: 8000 }] };
const calls: { path: string; body: Record<string, unknown> }[] = [];
const actions = { pid: "p", rev: 4, current: () => true, flushStrict: async () => {}, reload: vi.fn(),
  trackJob: () => vi.fn(), play: vi.fn(async () => {}), pause: vi.fn() };
const change = vi.fn();
let pair: (body: Record<string, unknown>) => Promise<Response>;
const settings = (rev = 4) => <ListenSettings project={project} actions={{ ...actions, rev }} onChange={change} onClose={vi.fn()} />;

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  calls.length = 0;
  pair = async body => Response.json({ ...body, score: 0.2, threshold: 0.6, calibration: "calibrated" });
  vi.stubGlobal("fetch", async (url: string, init: RequestInit = {}) => {
    const path = new URL(url, "http://localhost").pathname;
    const body = typeof init.body === "string" ? JSON.parse(init.body) : {};
    if (path === "/journal") return Response.json(body);
    if (path === "/engine/capabilities") {
      const routes = ["first", "second", "vad", "paired", "unknown"].map(route_id => ({
        task: ["first", "second", "unknown"].includes(route_id) ? "asr" : route_id, route_id,
        engine: route_id, family: "shared", model: "shared", mode: "offline", planned_backend: "cpu",
        selectable: true, schema: route_id === "unknown" ? 2 : 1, packages: [{ selected: true, installed: true }],
      }));
      return Response.json({ asr_engines: ["parakeet"], engine_capabilities: { schema: 1, routes } });
    }
    if (path === "/voices") return Response.json({ voices: ["A", "B"].map(name => ({ name, audio: name, card: { consent: "own" } })) });
    if (path === "/listen/subtitle-rules") return Response.json({ rules: [] });
    calls.push({ path, body });
    if (path.endsWith("/transcribe")) return Response.json({ job_id: "job" });
    if (path.endsWith("/match")) return pair(body);
    if (path.endsWith("/cancel")) return Response.json({ id: "job", status: "cancelled" });
    throw new Error(path);
  });
});

afterEach(() => { vi.clearAllMocks(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

async function choose(root: Element, label: string, value: string) {
  const select = root.querySelector<HTMLSelectElement>(`select[aria-label="${label}"]`)!;
  await act(async () => {
    select.value = value;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

async function click(root: Element, label: string) {
  const button = [...root.querySelectorAll("button")].find(b => b.textContent === label)!;
  expect(button).toBeTruthy();
  await act(async () => button.click());
}

it("changes only the recogniser and refuses a foreign schema with the same display name", async () => {
  const { container } = await mount(settings());
  await choose(container, i18n.t("listen.engine"), "unknown");
  expect(change).not.toHaveBeenCalled();
  await choose(container, i18n.t("listen.engine"), "second");
  expect(change).toHaveBeenCalledWith({ ...project, settings: { ...project.settings,
    profiles: { vad: { route_id: "vad" }, asr: { route_id: "second" } } } });
  expect(calls).toHaveLength(0);
});

it("plays and explicitly submits only the edited half-open sample window", async () => {
  vi.spyOn(api, "watchJob").mockResolvedValueOnce(preview).mockResolvedValueOnce({ pid: "p", recognition_generation: 3 });
  const { container } = await mount(settings());
  await click(container, i18n.t("modelAsr.preview"));
  expect(calls).toEqual([{ path: "/listen/p/transcribe", body: { ...base, operation: "vad_preview", route_id: "vad" } }]);
  expect(change).not.toHaveBeenCalled();
  const inputs = container.querySelectorAll<HTMLInputElement>('input[type="number"][aria-invalid]');
  expect(inputs).toHaveLength(2);
  for (const [index, value] of [5001, 6999].entries()) {
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(inputs[index], String(value));
      inputs[index].dispatchEvent(new Event("input", { bubbles: true }));
    });
  }
  const play = [...container.querySelectorAll("button")].find(b => b.textContent?.startsWith(i18n.t("listen.play") + " "))!;
  await act(async () => play.click());
  expect(actions.play).toHaveBeenCalledWith(5001 / 8000, 6999 / 8000);
  await click(container, i18n.t("modelAsr.apply"));
  expect(actions.pause).toHaveBeenCalledOnce();
  expect(calls[1].body).toEqual({ ...base, operation: "transcribe_ranges", route_id: "vad",
    source_version: "v1", rate: 8000, frames: 8000, segments: [{ start_sample: 5001, end_sample: 6999 }] });
  expect(actions.reload).toHaveBeenCalledOnce();
});

it("cancels a pending preview and ignores late results", async () => {
  let finish!: (result: unknown) => void;
  vi.spyOn(api, "watchJob").mockReturnValue(new Promise(resolve => { finish = resolve; }));
  const { container } = await mount(settings());
  await click(container, i18n.t("modelAsr.preview"));
  await click(container, i18n.t("jobs.cancel"));
  await act(async () => finish(preview));
  expect(calls.map(c => c.path)).toEqual(["/listen/p/transcribe", "/jobs/job/cancel"]);
  expect(container.textContent).not.toContain(i18n.t("modelAsr.apply"));
  expect(change).not.toHaveBeenCalled();
});

it("keeps the selected pair separate from legacy matches and rejects swapped or late results", async () => {
  const { container, rerender } = await mount(settings());
  await choose(container, i18n.t("listen.speakerName"), "b");
  await choose(container, i18n.t("modelAsr.voice"), "A");
  await click(container, i18n.t("modelAsr.pair"));
  expect(calls[0].body).toEqual({ ...base, speaker: "b", reference_voice: "A", route_id: "paired" });
  expect(container.textContent).toContain("calibrated");
  pair = async body => Response.json({ ...body, speaker: "a", score: 1, threshold: 0.6, calibration: "foreign" });
  await click(container, i18n.t("modelAsr.pair"));
  expect(container.querySelector('[role="alert"]')).toBeTruthy();
  expect(container.textContent).not.toContain("foreign");
  let finish!: (response: Response) => void;
  pair = () => new Promise(resolve => { finish = resolve; });
  await click(container, i18n.t("modelAsr.pair"));
  await rerender(settings(5));
  await act(async () => finish(Response.json({ ...calls[0].body, score: 1, threshold: 0.6, calibration: "late-score" })));
  expect(container.textContent).not.toContain("late-score");
  expect(change).not.toHaveBeenCalled();
  pair = async () => Response.json({ speakers: [], threshold: 0.6 });
  await listenApi.speakersMatch("p");
  expect(calls[3].body).toEqual({});
});
