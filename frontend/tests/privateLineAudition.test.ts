import { act, createElement } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import SampleCapture from "../src/components/performance/SampleCapture";
import { ActingContext, type ActingScope } from "../src/lib/performance/editor";
import { connectPerformance, currentWindow, ownerFor, textDigest, type PerformanceIPC } from "../src/lib/performance/transport";
import type { PerformanceSample } from "../src/lib/performance/types";
import { mount } from "./support/mounted";
import { block, take } from "./support/factories";

vi.mock("../src/lib/api", () => ({}));
vi.mock("react-i18next", async original => ({
  ...await original<typeof import("react-i18next")>(),
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: "ru" } }),
}));
vi.mock("../src/lib/person", () => ({ PERSON_ONLY: { "data-person-only": "" }, byPerson: () => true }));

const line = vi.fn<NonNullable<PerformanceIPC["line"]>>();
const open = vi.fn<PerformanceIPC["open"]>();
const ticket = crypto.randomUUID();
const savedId = crypto.randomUUID();
const row = block("b", "да", [take(1)]);
const units = [0, 1].map(i => ({ source: [0, 2], transcript: [i, i + 1], frames: [0, 800], speechLang: "ru" }));
const plan = { plan_id: crypto.randomUUID(), variant: "line", budget: 1, losses: ["focus"] };
const result_id = crypto.randomUUID();
connectPerformance({
  open, line, close: vi.fn(), unlink: vi.fn(),
  async capture(_pid, _editor, _revision, action) {
    if (action === "start") return { ticket };
    if (action === "stop") return { frames: 800, sample_rate: 16000 };
    if (action === "confirm") return { sample_id: ticket, storage: "session" };
    throw Error(action);
  },
}, () => true);

beforeEach(() => {
  line.mockReset();
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:private");
  vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => {});
  vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue();
  vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {});
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function editor(project = false, enabled = true) {
  const revision = project ? 4 : 3;
  const owner = ownerFor("p", currentWindow()!);
  open.mockResolvedValueOnce({ pid: "p", rev: revision, capture: true, lineEnabled: true,
    linePrivateAuditionEnabled: enabled, blocks: [{ id: "b", role_id: null }] });
  await owner.open(revision);
  const digest = await textDigest(row.text);
  const selected = { id: "b", rev: 1, digest };
  const reading = { original: selected, selected, approved: true, requiresTranslation: false, preparedDigest: digest };
  const audio = { hash: digest, format: "pcm_s16le_mono", from: 0, to: 800, sampleRate: 16000 };
  const saved: PerformanceSample = { id: savedId, rev: 1, purpose: "line", audio, sampleLang: "ru",
    segments: [], quality: [], storage: "project", consent: true, availability: "available", reading: selected,
    transcript: { text: row.text, rev: 1, confirmed: true } };
  const refresh = vi.fn();
  const capture = owner.capture("b", null, revision, row.text, reading, () => true, row.text, refresh, project ? saved : undefined)!;
  if (!project) {
    const recording = await capture.start({ purpose: "line", storage: "session", lang: "ru" }, new AbortController().signal);
    await recording.stop();
    await recording.saveSample(0, 800, true);
  }
  const scope: ActingScope = { capture, line: capture.line, role: null, source: "inherit", linkedTakes: [], actions: [] };
  const review_id = crypto.randomUUID();
  line.mockResolvedValueOnce({ review_id, transcript: row.text, canEditTranscript: !project, anchors: [], units,
    groups: [{ ...units[0], transcript: [0, 2] }],
    context: { projectId: "p", blockId: "b", sampleId: project ? savedId : ticket, sampleRev: 1, audio,
      transcriptRev: 1, transcriptDigest: digest, original: selected, selected, preparedDigest: digest,
      languagePlanDigest: digest, languagePlanRev: revision } });
  const ui = await mount(createElement(ActingContext.Provider, { value: { pid: "p", revision, scopes: new Map([["b", scope]]) } },
    createElement(SampleCapture, { pid: "p", block: row, lang: "ru", locked: false })));
  const find = (name: string) => ui.container.querySelector<HTMLInputElement>('[data-line="' + name + '"]');
  const click = async (name: string) => act(async () => find(name)!.click());
  await vi.waitFor(() => expect(find("open")).toBeTruthy());
  await click("open");
  expect(find("reading")!.checked).toBe(false);
  expect(find("language")!.checked).toBe(false);
  await click("reading");
  await click("language");
  await click("check");
  await vi.waitFor(() => expect(find("group")).toBeTruthy());
  return { ...ui, click, find, refresh, owner, review_id, selected, driver: scope.line! };
}

const operations = () => line.mock.calls.map(call => call[4]);

it.each(["expiry", "edit", "close", "context", "replacement", "lease"])("releases manual rehearsal playback on %s", async reason => {
  const ui = await editor();
  vi.useFakeTimers();
  line.mockResolvedValueOnce(plan).mockResolvedValueOnce({ result_id }).mockResolvedValueOnce(new Blob(["sound"], { type: "audio/wav" }));
  await ui.click("plan");
  expect(operations()).toEqual(["analyze", "audition/plan"]);
  expect(URL.createObjectURL).not.toHaveBeenCalled();
  await ui.click("start");
  expect(operations()).toEqual(["analyze", "audition/plan", "audition/start", "audition/listen"]);
  expect(line.mock.calls[2][5]).toEqual({ ...plan, review_id: ui.review_id, request_id: expect.any(String) });
  expect(line.mock.calls[3][5]).toEqual({ result_id, review_id: ui.review_id, request_id: expect.any(String) });
  expect(HTMLMediaElement.prototype.play).not.toHaveBeenCalled();
  expect(ui.container.textContent).not.toMatch(/keep/i);
  await ui.click("play");
  expect(HTMLMediaElement.prototype.play).toHaveBeenCalledTimes(1);
  await act(async () => { vi.advanceTimersByTime(119999); });
  expect(URL.revokeObjectURL).not.toHaveBeenCalled();
  if (reason === "expiry") await act(async () => { vi.advanceTimersByTime(1); });
  if (reason === "edit") { await ui.click("group"); await ui.click("focus"); }
  if (reason === "context") await ui.rerender(null);
  if (reason === "lease") await act(async () => ui.owner.close());
  if (reason === "replacement") await act(async () => {
    const replacement = await ui.driver.capture.start({ purpose: "line", storage: "session", lang: "ru" }, new AbortController().signal);
    await replacement.stop();
    await replacement.saveSample(0, 700, true);
  });
  if (reason === "close") await act(async () => ui.container.querySelector<HTMLButtonElement>("section > button")!.click());
  expect(URL.revokeObjectURL).toHaveBeenCalledWith("blob:private");
  expect(ui.find("play")).toBeNull();
  expect(ui.refresh).not.toHaveBeenCalled();
  await act(async () => ui.owner.close());
  await expect(ui.driver.request("audition/listen", {})).rejects.toThrow("stale_source");
});

it("retains only the reviewed source and requires fresh analysis after restart before a non-rendering preview", async () => {
  const ui = await editor();
  expect(ui.find("retain")!.disabled).toBe(true);
  await ui.click("consent");
  expect(ui.find("plan")).toBeNull();
  line.mockResolvedValueOnce({ sample_id: savedId, rev: 1, revision: 4, storage: "project", reopen_required: true });
  await ui.click("retain");
  expect(line.mock.calls[1][5]).toEqual({ review_id: ui.review_id, sample_id: ticket, reading: ui.selected, units,
    pronunciation_confirmed: true, storage: "project", consent: true, transcript: row.text, request_id: expect.any(String) });
  expect(ui.refresh).toHaveBeenCalledWith(4);
  expect(ui.driver.current()).toBe(false);
  await ui.unmount();
  ui.owner.close();
  const next = await editor(true);
  expect(line.mock.calls[2][2]).toBe(4);
  expect(line.mock.calls[2][5]).toMatchObject({ sample_id: savedId, language: "ru", pronunciation_confirmed: true });
  expect(next.find("retain")).toBeNull();
  expect(next.find("plan")).toBeNull();
  line.mockImplementationOnce(async (_pid, _editor, _rev, _block, _op, body) => ({
    ...(body as { candidate: { performance: object } }).candidate.performance,
    review_id: next.review_id, saved: false, candidate: null, reason_code: "missing_contract",
  }));
  await next.click("preview");
  expect(next.container.textContent).toContain("fk046.noRender");
  expect(operations()).toEqual(["analyze", "retain", "reopen", "preview"]);
  expect(URL.createObjectURL).not.toHaveBeenCalled();
  expect(row.active).toBe(1);
});

it("keeps ordinary review without the server grant", async () => {
  const ui = await editor(false, false);
  expect(ui.find("plan")).toBeNull();
  expect(ui.find("retain")).toBeNull();
  await expect(ui.driver.request("audition/plan", {})).rejects.toThrow("acting_forbidden");
  expect(operations()).toEqual(["analyze"]);
});
