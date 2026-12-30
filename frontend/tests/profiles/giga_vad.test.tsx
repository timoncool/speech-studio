// @vitest-environment happy-dom
import "../support/initialLanguage";
import { act, useState } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "../support/mounted";
import { api } from "../../src/lib/api";
import i18n from "../../src/lib/i18n";
import { listenApi, VAD_DEFAULTS, type ListenProject, type Start } from "../../src/lib/listen";
import ListeningProfile from "../../src/components/listening/ListeningProfile";
import { useListeningRoutes } from "../../src/components/listening/engines";

const route_id = "r1-" + "1".repeat(64);
const release_id = "02bb829817f9ae563a8ca8c6b91bb42f62e11524";
const targetId = "t1-" + "a".repeat(64);
const second = "t1-" + "b".repeat(64);
const route = {
  route_id, release_id, engine: "audio.cpp", model: "gigaam_vad_f32", family: "gigaam_vad",
  task: "vad", profile_slug: "giga_vad", profile_stage: "asr", mode: "offline",
  generation: "g1", running: true, usable: true, selectable: true, backend: "cpu", planned_backend: "cpu",
  profile_params: { session: {}, request: {} }, requestedTargetId: targetId, plannedTargetId: targetId,
  runningTargetId: targetId, revision: "1", targets: [targetId, second].map(id => ({
    targetId: id, backend: "cpu", kind: "cpu", state: "ready", reason: null, requiredBytes: null,
  })),
  packages: [{ route_id, release_id, generation: "g1", unitId: "giga_vad", variant: "f32",
    targetId, revision: "1", selected: true, installed: true }],
};
const base = { rev: 7, recognition_generation: 3, route_id };
const dimensions = { rate: 16000, frames: 168640, source_version: "version" };
const quiet = { start_sample: 97920, end_sample: 152320 };
const preview = { ...base, ...dimensions, project_id: "p",
  segments: [{ start_sample: 17280, end_sample: 72320 }, quiet] };
const changed = vi.fn();
const reload = vi.fn();
const play = vi.fn(async () => {});
const pause = vi.fn();
let job = 0;

function Recording({ rev = 7 }: { rev?: number }) {
  const [value, setValue] = useState<Start>({ engine: "parakeet", lang: "ru" });
  const project: ListenProject = {
    kind: "listening", version: 1, name: "sample", source: "source.wav", created: 1, origin: "local",
    duration: 10.54, recognition_generation: 3, speakers: {}, lines: [], fixes: [], made: null, reference: "",
    settings: { ...value, cloud_model: "", speakers: 0, vad: VAD_DEFAULTS, prompt: "",
      denoise: false, denoise_db: 18, filter: true, separate: false },
  };
  return <ListeningProfile project={project} value={value} routes={useListeningRoutes(value)}
    onChange={next => { changed(next); setValue(next); }}
    actions={{ pid: "p", rev, current: () => true, flushStrict: async () => {}, reload,
      trackJob: () => vi.fn(), play, pause }} />;
}

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", async (url: string) => {
    const path = new URL(url, "http://localhost").pathname;
    if (path === "/engine/capabilities") return Response.json({
      asr_engines: ["parakeet"], engine_capabilities: { schema: 1, routes: [route] },
    });
    if (path === "/journal") return Response.json({ at: 1 });
    throw new Error(path);
  });
  vi.spyOn(listenApi, "transcribe").mockImplementation(async () => ({ job_id: `vad-${++job}` }));
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.clearAllMocks();
  vi.unstubAllGlobals();
});

async function selectVad() {
  const mounted = await mount(<Recording />);
  const select = mounted.container.querySelector<HTMLSelectElement>(`select[aria-label="${i18n.t("modelAsr.vad")}"]`)!;
  await act(async () => {
    select.value = route_id;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(changed).toHaveBeenCalledWith({ engine: "parakeet", lang: "ru", profiles: { vad: { route_id, targetId } } });
  expect(mounted.container.textContent).toContain(i18n.t("gigaVad.title"));
  return mounted;
}

function button(root: Element, name: string) {
  return [...root.querySelectorAll("button")].find(b => b.textContent === name)!;
}

async function edit(input: HTMLInputElement, value: number) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, String(value));
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

it("rejects overlaps, plays the quiet repetition and cancels without applying", async () => {
  vi.spyOn(api, "watchJob").mockResolvedValueOnce(preview);
  const { container } = await selectVad();
  await act(async () => button(container, i18n.t("modelAsr.preview")).click());
  const fields = container.querySelectorAll<HTMLInputElement>('input[type="number"]');
  expect([...fields].map(input => input.valueAsNumber)).toEqual([17280, 72320, 97920, 152320]);
  await edit(fields[2], 72000);
  expect(button(container, i18n.t("modelAsr.apply")).disabled).toBe(true);
  await edit(fields[2], 99200);
  await act(async () => [...container.querySelectorAll("button")].filter(b => b.textContent?.startsWith(i18n.t("listen.play")))[1].click());
  expect(play).toHaveBeenCalledWith(6.2, 9.52);
  await act(async () => button(container, i18n.t("jobs.cancel")).click());
  expect(pause).toHaveBeenCalled();
  expect(listenApi.transcribe).toHaveBeenCalledTimes(1);
  expect(listenApi.transcribe).toHaveBeenCalledWith("p", { ...base, operation: "vad_preview" });
  expect(changed).toHaveBeenCalledTimes(1);
  expect(button(container, i18n.t("modelAsr.apply"))).toBeUndefined();
});

it("keeps silence empty and sends only the corrected range on explicit apply after retry", async () => {
  vi.spyOn(api, "watchJob").mockResolvedValueOnce({ ...preview, segments: [] })
    .mockResolvedValueOnce({ ...preview, segments: [quiet] })
    .mockResolvedValueOnce({ pid: "p", recognition_generation: 4 });
  const { container } = await selectVad();
  await act(async () => button(container, i18n.t("modelAsr.preview")).click());
  expect(container.textContent).toContain(i18n.t("modelAsr.empty"));
  expect(button(container, i18n.t("modelAsr.apply"))).toBeUndefined();
  await act(async () => button(container, i18n.t("modelAsr.preview")).click());
  const start = container.querySelector<HTMLInputElement>('input[type="number"]')!;
  await edit(start, 168641);
  expect(button(container, i18n.t("modelAsr.apply")).disabled).toBe(true);
  await edit(start, 99200);
  expect(listenApi.transcribe).toHaveBeenCalledTimes(2);
  await act(async () => button(container, i18n.t("modelAsr.apply")).click());
  expect(listenApi.transcribe).toHaveBeenLastCalledWith("p", {
    ...base, ...dimensions, operation: "transcribe_ranges", segments: [{ start_sample: 99200, end_sample: 152320 }],
  });
  expect(reload).toHaveBeenCalledOnce();
});

it("discards outstanding results on revision change and reports malformed intervals", async () => {
  let finish!: (value: unknown) => void;
  vi.spyOn(api, "watchJob").mockReturnValueOnce(new Promise(resolve => { finish = resolve; }))
    .mockResolvedValueOnce({ ...preview, rev: 8, segments: [quiet, quiet] });
  const { container, rerender } = await selectVad();
  await act(async () => button(container, i18n.t("modelAsr.preview")).click());
  await rerender(<Recording rev={8} />);
  await act(async () => finish(preview));
  expect(button(container, i18n.t("modelAsr.apply"))).toBeUndefined();
  await act(async () => button(container, i18n.t("modelAsr.preview")).click());
  expect(container.querySelector('[role="alert"]')).toBeTruthy();
  expect(reload).not.toHaveBeenCalled();
});

it("does not reuse a pending preview after switching away from the detector", async () => {
  let finish!: (value: unknown) => void;
  vi.spyOn(api, "watchJob").mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  const { container } = await selectVad();
  await act(async () => button(container, i18n.t("modelAsr.preview")).click());
  const select = container.querySelector<HTMLSelectElement>(`select[aria-label="${i18n.t("modelAsr.vad")}"]`)!;
  await act(async () => {
    select.value = "";
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await act(async () => finish(preview));
  expect(changed).toHaveBeenLastCalledWith({ engine: "parakeet", lang: "ru", profiles: undefined });
  expect(container.textContent).not.toContain(i18n.t("gigaVad.title"));
  expect(button(container, i18n.t("modelAsr.apply"))).toBeUndefined();
  expect(listenApi.transcribe).toHaveBeenCalledTimes(1);
});
