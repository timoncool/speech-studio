import "../support/initialLanguage";
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "../support/mounted";
import { BeatLayer } from "../../src/components/listening/ListenEditor";
import { listenApi } from "../../src/lib/listen";
import i18n from "../../src/lib/i18n";
import { resetProjectRevisions, SELECTION_CHANGED } from "../../src/lib/api";

const release = "554dc10a5ddb4a3ae335687d659fb0b79fe6eca3";
function profile(variant: "small0" | "final0") {
  const route_id = "r1-" + (variant === "small0" ? "a" : "b").repeat(64);
  const model = "beat_this_" + variant;
  return {
    route_id, model, family: "beat_this", engine: "audio.cpp", task: "midi", mode: "offline",
    profile_slug: "beat", profile_stage: "ops", profile_params: { session: {}, request: {} },
    running: true, usable: true, selectable: true, release_id: release, generation: "g1",
    runningReleaseId: release, backend: "cpu", planned_backend: "cpu", requested_backend: "cpu",
    actual_device: 0, requested_device: null,
    packages: [{ variant, route_id, unitId: model, generation: "g1", release_id: release,
      installed: true, busy: false, selected: true }],
  };
}
let route = profile("small0");
const streams: Events[] = [];
class Events {
  constructor() { streams.push(this); }
  close = vi.fn();
  onmessage?: (event: MessageEvent) => void;
  send(result: unknown) {
    this.onmessage?.(new MessageEvent("message", { data: JSON.stringify({ type: "done", result }) }));
  }
}
const transport = vi.fn(async (url: string, init: RequestInit) => {
  const path = new URL(url, location.href).pathname;
  if (path === "/listen/p") return Response.json({ kind: "listening", duration: 10, lines: [] },
    { headers: { "x-project-rev": "7" } });
  if (path === "/setup/status") return Response.json({ engine_capabilities: { schema: 1, routes: [route] } });
  if (path === "/listen/p/process" && init.method === "POST") return Response.json({ job_id: "job" });
  if (path === "/jobs/job/cancel") return Response.json({ id: "job", status: "cancelled" });
  throw new Error(path);
});

beforeEach(() => {
  resetProjectRevisions();
  streams.length = 0;
  route = profile("small0");
  transport.mockClear();
  vi.stubGlobal("fetch", transport);
  vi.stubGlobal("EventSource", Events);
});
afterEach(() => { vi.unstubAllGlobals(); vi.useRealTimers(); });

const result = () => ({
  operation: "beat_markers", project_id: "p", rev: 7, preview_id: "a".repeat(32), start: 2, end: 4,
  rate: 8000, tracks: [], expires_at_ms: Date.now() + 10000,
  markers: [{ time: 2, downbeat: true }, { time: 2.5, downbeat: false }],
  route_id: route.route_id, release_id: release, model: route.model, generation: "g1",
  requestedTargetId: null, plannedTargetId: null, revision: null, requested_device: null,
  backend: "cpu", requested_backend: "cpu", actual_device: 0,
});
async function open() {
  const project = await listenApi.get("p");
  const seek = vi.fn();
  const view = await mount(<BeatLayer project={project} pid="p" rev={7} start={2} end={4} seek={seek} />);
  return { ...view, seek };
}
async function click(text: string) {
  const button = [...document.querySelectorAll("button")].find(node => node.textContent === text);
  expect(button).toBeDefined();
  await act(async () => button!.click());
}
const run = () => click(i18n.t("beat.run"));
const done = (data: unknown) => act(async () => streams.at(-1)!.send(data));

it("uses the selected profile and only seeks in original seconds across hide and show", async () => {
  const { container, seek } = await open();
  expect(container.textContent).toContain(i18n.t("beat.format"));
  await run();
  const request = transport.mock.calls.find(([url]) => url.endsWith("/listen/p/process"))!;
  expect(JSON.parse(String(request[1].body))).toEqual({
    operation: "beat_markers", model: route.route_id, rev: 7, start: 2, end: 4,
  });
  await done(result());
  const downbeat = () => container.querySelector<HTMLButtonElement>(`button[aria-label^="${i18n.t("beat.downbeat")} "]`);
  await act(async () => downbeat()!.click());
  expect(seek).toHaveBeenCalledWith(2);
  await click(i18n.t("beat.show"));
  expect(downbeat()).toBeNull();
  await click(i18n.t("beat.show"));
  expect(downbeat()).not.toBeNull();
  await click(i18n.t("beat.clear"));
  expect(downbeat()).toBeNull();
  expect(transport.mock.calls.filter(([url]) => url.includes("/process"))).toHaveLength(1);
});

it("cancels, rejects a switched variant and retries with the new selection", async () => {
  const { container } = await open();
  await run();
  await click(i18n.t("listenProcess.cancel"));
  expect(transport.mock.calls.some(([url]) => url.endsWith("/jobs/job/cancel"))).toBe(true);
  const old = result();
  route = profile("final0");
  await act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); });
  await run();
  await done(old);
  expect(container.textContent).toContain(i18n.t("listenProcess.invalidResult"));
  await run();
  await done(result());
  expect(container.querySelector("[aria-pressed=true]")).not.toBeNull();
});

it("cancels an in-flight request on a switch between two targets on the same backend", async () => {
  const targets = ["one", "two"].map(targetId => ({ targetId, kind: "cpu", backend: "cpu", state: "ready" }));
  const select = (targetId: string) => {
    Object.assign(route, { targets, requestedTargetId: targetId, plannedTargetId: targetId,
      runningTargetId: targetId, revision: "v1" });
    Object.assign(route.packages[0], { targetId, revision: "v1" });
  };
  select("one");
  const { container } = await open();
  await run();
  select("two");
  await act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); });
  expect(transport.mock.calls.some(([url]) => url.endsWith("/jobs/job/cancel"))).toBe(true);
  await run();
  await done({ ...result(), requestedTargetId: "one", plannedTargetId: "one", revision: "v1" });
  expect(container.textContent).toContain(i18n.t("listenProcess.invalidResult"));
  await run();
  await done({ ...result(), requestedTargetId: "two", plannedTargetId: "two", revision: "v1" });
  expect(container.querySelector("[aria-pressed=true]")).not.toBeNull();
});

it("does not advertise another stage or a missing device", async () => {
  route.profile_stage = "asr";
  const { container } = await open();
  expect(container.textContent).toBe("");
  route = profile("small0");
  Object.assign(route, { targets: [], requestedTargetId: "missing" });
  await act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); });
  expect(container.textContent).toBe("");
});

it("rejects stale revisions, empty grids, invalid coordinates and expired previews", async () => {
  const { container } = await open();
  for (const change of [{ rev: 8 }, { markers: [] }, { markers: [{ time: 4, downbeat: true }] },
    { markers: [0] }, { expires_at_ms: Date.now() - 1 }, { tracks: [{ index: 0 }] }]) {
    await run();
    await done({ ...result(), ...change });
    expect(container.querySelector("[role=alert]")).not.toBeNull();
    expect(container.querySelector("[aria-pressed]")).toBeNull();
  }
});
