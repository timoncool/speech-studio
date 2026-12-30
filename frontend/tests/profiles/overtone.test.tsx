import "../support/initialLanguage";
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "../support/mounted";
import ProcessPreview from "../../src/components/listening/ProcessPreview";
import ProfileSlot from "../../src/components/ProfileSlot";
import { modelRoutes, resolveProfile, type Fields } from "../../src/lib/modelRoutes";
import { listenApi } from "../../src/lib/listen";
import i18n from "../../src/lib/i18n";
import { api, resetProjectRevisions, SELECTION_CHANGED } from "../../src/lib/api";

const routeId = "r1-" + "b".repeat(64);
const file = "processed-" + "c".repeat(64) + ".wav";
const previewId = "a".repeat(32);
const copyPath = "/listen/p/process/" + previewId + "/copy";
const savePath = "/projects/new1/exports/" + file + "/save-as";
function fixture() {
  return {
    engine: "audio.cpp", family: "overtone", task: "ops", mode: "offline", model: "overtone_base_f16",
    route_id: routeId, profile_slug: "overtone", profile_stage: "ops", profile_params: { session: {}, request: {} },
    backend: "cpu", planned_backend: "cpu", running: true, usable: true, selectable: true,
    release_id: "fixture", runningReleaseId: "fixture", generation: "g1",
    packages: [{ route_id: routeId, unitId: "overtone_base_f16", variant: "base_f16",
      release_id: "fixture", installed: true, selected: true, busy: false, generation: "g1" }],
  };
}

let route = fixture();
let copyFails = false;
const streams: Events[] = [];
class Events {
  constructor() { streams.push(this); }
  close = vi.fn();
  onmessage?: (event: MessageEvent) => void;
  done(rev: number) {
    const result = { project_id: "p", rev, preview_id: previewId, start: 1, end: 3,
      rate: 48000, tracks: [{ index: 0, frames: 96000 }], expires_at_ms: Date.now() + 60000 };
    this.onmessage?.(new MessageEvent("message", { data: JSON.stringify({ type: "done", result }) }));
  }
}
const transport = vi.fn(async (url: string, init: RequestInit) => {
  const path = new URL(url, location.href).pathname;
  if (path === "/listen/p") return Response.json({ kind: "listening", duration: 5, lines: [], speakers: {} },
    { headers: { "x-project-rev": "7" } });
  if (path === "/setup/status") return Response.json({ engine_capabilities: { schema: 1, routes: [route] } });
  if (path === "/listen/p/process" && init.method === "POST") return Response.json({ job_id: "job" });
  if (path === "/jobs/job/cancel") return Response.json({ id: "job", status: "cancelled" });
  if (path === "/listen/p/process/" + previewId + "/0") return new Response(new Blob([], { type: "audio/wav" }));
  if (path === copyPath) return Response.json({ project_id: copyFails ? "p" : "new1", export_file: file });
  if (path === savePath) return Response.json({ path: null });
  throw new Error(path);
});
const calls = (path: string) => transport.mock.calls.filter(([url]) => url.endsWith(path));

beforeEach(() => {
  resetProjectRevisions();
  streams.length = 0;
  route = fixture();
  copyFails = false;
  transport.mockClear();
  vi.stubGlobal("fetch", transport);
  vi.stubGlobal("EventSource", Events);
  if (!HTMLDialogElement.prototype.showModal) {
    HTMLDialogElement.prototype.showModal = function () { this.open = true; };
    HTMLDialogElement.prototype.close = function () { this.open = false; };
  }
});
afterEach(() => { vi.unstubAllGlobals(); });

async function open() {
  const project = await listenApi.get("p");
  return mount(<ProcessPreview pid="p" project={project} rev={7} initial={{ start: 1, end: 3 }}
    limit={5} time={0} onClose={vi.fn()} />);
}

async function selectProfile() {
  const select = document.querySelector("select")!;
  await act(async () => {
    select.value = routeId;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(document.body.textContent).toContain(i18n.t("overtone.format"));
}

async function click(label: string) {
  const button = [...document.querySelectorAll("button")].find(node => node.textContent?.trim() === label);
  expect(button).toBeDefined();
  await act(async () => button!.click());
}

const run = () => click(i18n.t("idea10.preview"));
const done = (rev: number) => act(async () => streams.at(-1)!.done(rev));

it("checks request scope and the overlap against the active window through ProfileSlot", async () => {
  const routes = modelRoutes(await api.setupStatus())!;
  const binding = resolveProfile(routes, routes[0], routes[0].packages[0], "ops");
  expect(binding).not.toBeNull();
  const slot = (request: Fields, session: Fields = {}) => <ProfileSlot binding={binding}
    values={{ route_id: routeId, session, request }} allowed={false} onChange={null} />;
  const { container, rerender } = await mount(slot({
    steps: 16, solver: "midpoint", seed: 0, audio_chunk_duration_sec: 0.5, audio_chunk_overlap_sec: 0.125,
  }));
  expect(container.textContent).toContain(i18n.t("overtone.format"));
  const invalid: Fields[] = [{ steps: 0 }, { seed: -1 }, { solver: "other" }, { audio_chunk_duration_sec: 31 },
    { audio_chunk_duration_sec: 0.5, audio_chunk_overlap_sec: 0.5 }, { audio: "file" }];
  for (const request of invalid) {
    await rerender(slot(request));
    expect(container.querySelector("[role=alert]")?.textContent).toBe(i18n.t("speech.engineUnavailable"));
  }
  await rerender(slot({}, { steps: 2 }));
  expect(container.querySelector("[role=alert]")).not.toBeNull();
  await rerender(slot({}));
  expect(container.querySelector("[role=alert]")).toBeNull();
});

it("previews an untranscribed range, cancels and retries, then saves only the new project's WAV", async () => {
  const { container } = await open();
  await selectProfile();
  await run();
  expect(JSON.parse(String(calls("/listen/p/process")[0][1].body))).toEqual({
    operation: "overtone", model: routeId, rev: 7, start: 1, end: 3,
  });
  await click(i18n.t("listenProcess.cancel"));
  expect(calls("/jobs/job/cancel")).toHaveLength(1);
  expect(container.querySelector("select")?.value).toBe(routeId);
  await run();
  await done(8);
  expect(container.textContent).toContain(i18n.t("speech.changedElsewhere"));
  await run();
  await done(7);
  expect(container.textContent).toContain(i18n.t("listenProcess.original"));
  expect(calls(copyPath)).toHaveLength(0);
  copyFails = true;
  await click(i18n.t("listenCopy.create"));
  expect(container.textContent).toContain(i18n.t("listenProcess.invalidResult"));
  expect(calls(savePath)).toHaveLength(0);
  copyFails = false;
  await click(i18n.t("listenCopy.create"));
  expect(JSON.parse(String(calls(copyPath)[1][1].body))).toEqual({ rev: 7 });
  expect(container.textContent).toContain(i18n.t("listenCopy.created"));
  await click(i18n.t("listenCopy.save"));
  expect(calls(savePath)).toHaveLength(1);
});

it("switches from the original to track zero at the same offset with one player", async () => {
  const players: Player[] = [];
  class Player extends EventTarget {
    constructor() { super(); players.push(this); }
    currentTime = 0;
    play = vi.fn(async () => {});
    pause = vi.fn();
    removeAttribute = vi.fn();
  }
  class MediaURL extends URL {
    static createObjectURL = vi.fn(() => "blob:preview");
    static revokeObjectURL = vi.fn();
  }
  vi.stubGlobal("Audio", Player);
  vi.stubGlobal("URL", MediaURL);
  vi.stubGlobal("requestAnimationFrame", vi.fn(() => 1));
  vi.stubGlobal("cancelAnimationFrame", vi.fn());
  const { container, unmount } = await open();
  await selectProfile();
  await run();
  await done(7);
  const buttons = container.querySelectorAll<HTMLButtonElement>("button[aria-pressed]");
  await act(async () => buttons[0].click());
  expect(players[0].currentTime).toBe(1);
  players[0].currentTime = 1.75;
  await act(async () => buttons[1].click());
  expect(players[0].pause).toHaveBeenCalledOnce();
  expect(players[1].play).toHaveBeenCalledOnce();
  expect(players[1].currentTime).toBe(0.75);
  expect(calls("/listen/p/process/" + previewId + "/0")).toHaveLength(1);
  await unmount();
  expect(players[1].pause).toHaveBeenCalledOnce();
  expect(MediaURL.revokeObjectURL).toHaveBeenCalledWith("blob:preview");
});

it("rejects absent targets, foreign releases and stages", async () => {
  route.profile_stage = "asr";
  const { container } = await open();
  expect(container.querySelector("select")).toBeNull();
  for (const problem of [{ runningReleaseId: "foreign" }, { targets: [], requestedTargetId: "gone" },
    { selectable: false, selection_reason: "missing_release" }]) {
    route = Object.assign(fixture(), problem);
    await act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); });
    expect(container.querySelector("select")).toBeNull();
  }
  expect(calls("/listen/p/process")).toHaveLength(0);
});

it("discards an in-flight preview when the selected target disappears", async () => {
  const targets = ["one", "two"].map(targetId => ({ targetId, kind: "cpu", backend: "cpu", state: "ready" }));
  Object.assign(route, { targets, requestedTargetId: "one", plannedTargetId: "one", runningTargetId: "one", revision: "v1" });
  const { container } = await open();
  await selectProfile();
  await run();
  Object.assign(route, { requestedTargetId: "two", plannedTargetId: "two", revision: "v2" });
  await act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); });
  expect(calls("/jobs/job/cancel")).toHaveLength(1);
  await done(7);
  expect(container.textContent).not.toContain(i18n.t("listenCopy.create"));
});
