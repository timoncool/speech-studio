import "../support/initialLanguage";
import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { mount } from "../support/mounted";
import ProfileSlot from "../../src/components/ProfileSlot";
import ListeningProfile from "../../src/components/listening/ListeningProfile";
import { BASE } from "../../src/lib/api";
import { VAD_DEFAULTS, type ListenProject } from "../../src/lib/listen";
import { resolveProfile, type ModelRoute } from "../../src/lib/modelRoutes";
import i18n from "../../src/lib/i18n";

afterEach(() => { vi.unstubAllGlobals(); });

const route_id = "r1-" + "a".repeat(64);
const row = {
  route_id, engine: "fixture", family: "redimnet", model: "redimnet_f32", task: "paired", mode: "offline",
  profile_slug: "spk", profile_stage: "asr", running: true, usable: true, selectable: true,
  backend: "cpu", planned_backend: "cpu", requested_backend: null, requested_device: null, actual_device: null,
  release_id: "fixture", generation: "g1", selection_reason: null, identity_reason: null, reason: null,
  profile_params: { request: {}, session: {} },
  packages: [{ route_id, installed: true, selected: true, unitId: "fixture", release_id: "fixture", generation: "g1",
    variant: "f32", busy: false, downloadBytes: 0, files: [], package: null }],
} satisfies ModelRoute;

it("mounts the discovered slot without claiming a verified release or exposing parameters", async () => {
  const binding = resolveProfile([row], row, row.packages[0], "asr");
  expect(binding).not.toBeNull();
  const { container, rerender } = await mount(<ProfileSlot binding={binding} values={{ route_id, request: {}, session: {} }}
    allowed onChange={vi.fn()} />);
  expect(container.textContent).toContain(i18n.t("modelSpk.missingRelease"));
  expect(container.querySelector("input")).toBeNull();
  await rerender(<ProfileSlot binding={binding} values={{ route_id, request: { seed: 42 }, session: {} }}
    allowed onChange={vi.fn()} />);
  expect(container.querySelector('[role="alert"]')?.textContent).toBe(i18n.t("speech.engineUnavailable"));
  expect(resolveProfile([row], row, row.packages[0], "live")).toBeNull();
  for (const change of [{ release_id: "other" }, { plannedTargetId: "missing" }, { running: false }]) {
    const altered = { ...row, ...change };
    expect(resolveProfile([altered], altered, altered.packages[0], "asr")).toBeNull();
  }
});

const project: ListenProject = {
  kind: "listening", version: 1, name: "Test", created: 1, source: "source.wav", origin: "", duration: 3,
  speakers: { s: "Lee" }, recognition_generation: 3, fixes: [], reference: "", made: null,
  lines: [{ id: "l", speaker: "s", start: 0, end: 3, text: "test", words: [], flag: null,
    evidence: null, hidden: false, approx: false }],
  settings: { engine: "", cloud_model: "", lang: "auto", speakers: 0, separate: false,
    filter: true, prompt: "", denoise: false, denoise_db: 18, vad: VAD_DEFAULTS },
};

function targeted(targetId: string) {
  const revision = "rev-" + targetId;
  return {
    ...row, requestedTargetId: targetId, plannedTargetId: targetId, runningTargetId: targetId, revision,
    targets: ["card-a", "card-b"].map(id => ({
      targetId: id, kind: "cuda", backend: "cuda", capability: "fixture", state: "ready",
      reason: null, requiredBytes: 100, availableBytes: 200,
    })),
    backend: "cuda", planned_backend: "cuda",
    packages: [{ ...row.packages[0], revision, targetId }],
  } satisfies ModelRoute;
}

function windowFor(pid: string, route: typeof row | ReturnType<typeof targeted> = row) {
  return <ListeningProfile project={project} value={project.settings} onChange={vi.fn()}
    routes={{ rows: [{ ...route, selection_reason: undefined }], legacy: [""], unsupportedLanguage: false, invalid: false,
      local: true, whisper: false, error: undefined, refresh: vi.fn() }}
    actions={{ pid, rev: 7, current: () => true, flushStrict: () => Promise.resolve(), trackJob: () => vi.fn(),
      reload: vi.fn(), play: vi.fn(), pause: vi.fn() }} />;
}

async function recording() {
  const requests: { url: string; body: unknown; finish: (response: Response) => void }[] = [];
  vi.stubGlobal("fetch", (url: string, init: RequestInit) => {
    if (url === BASE + "/voices") return Promise.resolve(Response.json({
      voices: ["A", "B", "C"].map(name => ({ name, audio: name, card: { consent: name === "C" ? "" : "own" } })),
      broken: [],
    }));
    return new Promise<Response>(finish => requests.push({ url, body: JSON.parse(String(init.body)), finish }));
  });
  const view = await mount(windowFor("one"));
  const choose = async (label: string, value: string) => {
    const select = view.container.querySelector<HTMLSelectElement>(`select[aria-label="${label}"]`)!;
    await act(async () => {
      select.value = value;
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
  };
  const click = async (label: string) => {
    const button = Array.from(view.container.querySelectorAll("button")).find(b => b.textContent === label)!;
    await act(async () => button.click());
  };
  const compare = async (voice: string) => {
    await choose(i18n.t("listen.speakerName"), "s");
    await choose(i18n.t("modelAsr.voice"), voice);
    await click(i18n.t("modelAsr.pair"));
  };
  const reply = async (index: number, reference_voice: string, calibration: string) => {
    await act(async () => requests[index].finish(Response.json({
      route_id, speaker: "s", reference_voice, score: reference_voice === "A" ? 0.9 : 0.4, threshold: 0.6, calibration,
    })));
  };
  return { ...view, compare, requests, reply, click };
}

it("keeps only the current pair when the earlier recording returns late", async () => {
  const { container, compare, requests, rerender, reply } = await recording();
  expect(container.querySelector('option[value="C"]')).toBeNull();
  await compare("A");
  const base = { speaker: "s", rev: 7, recognition_generation: 3, route_id };
  expect(requests[0].url).toBe(BASE + "/listen/one/speakers/match");
  expect(requests[0].body).toEqual({ ...base, reference_voice: "A" });
  await rerender(windowFor("two"));
  await compare("B");
  expect(requests[1].body).toEqual({ ...base, reference_voice: "B" });
  await reply(1, "B", "second-calibration");
  await reply(0, "A", "first-calibration");
  expect(container.querySelector('[role="status"]')?.textContent).toContain("second-calibration");
  expect(container.textContent).not.toContain("first-calibration");
});

it("cancels without losing the selection and rejects a mismatched reply before retry", async () => {
  const { container, compare, click, reply, requests } = await recording();
  await compare("A");
  await click(i18n.t("jobs.cancel"));
  await reply(0, "A", "cancelled-calibration");
  expect(container.textContent).not.toContain("cancelled-calibration");
  await click(i18n.t("modelAsr.pair"));
  expect(requests[1].body).toEqual(requests[0].body);
  await reply(1, "B", "wrong-calibration");
  expect(container.querySelector('[role="alert"]')).not.toBeNull();
  expect(container.textContent).not.toContain("wrong-calibration");
  await compare("B");
  await reply(2, "B", "retry-calibration");
  expect(container.textContent).toContain("retry-calibration");
});

it("discards a pending comparison after a same-backend device change in the same project", async () => {
  const { container, compare, rerender, reply } = await recording();
  const first = targeted("card-a");
  const second = targeted("card-b");
  const stale = { ...second, packages: first.packages };
  expect(resolveProfile([stale], stale, first.packages[0], "asr")).toBeNull();
  for (const route of [first, second]) {
    expect(resolveProfile([route], route, route.packages[0], "asr")).not.toBeNull();
    await rerender(windowFor("one", route));
    await compare(route === first ? "A" : "B");
  }
  await reply(1, "B", "current-card");
  await reply(0, "A", "old-card");
  expect(container.textContent).toContain("current-card");
  expect(container.textContent).not.toContain("old-card");
});
