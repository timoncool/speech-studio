import "../support/initialLanguage";
import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { mount } from "../support/mounted";
import ProfileSlot from "../../src/components/ProfileSlot";
import ProcessPreview from "../../src/components/listening/ProcessPreview";
import { listenApi } from "../../src/lib/listen";
import { api, resetProjectRevisions, type SetupStatus } from "../../src/lib/api";
import i18n from "../../src/lib/i18n";
import { resolveProfile, selectProfile, type ModelRoute, type ProfileSelection } from "../../src/lib/modelRoutes";

function profile(variant = "q8_0"): ModelRoute {
  const route_id = "r1-" + "a".repeat(64);
  const release_id = "b0cc520b36ebcf0434a97184224a670677379895";
  const model = "dialogue_sidon2_" + variant;
  return {
    route_id, release_id, model, engine: "audio.cpp", family: "dialogue_sidon2", task: "ops", mode: "offline",
    profile_slug: "sidon", profile_stage: "ops", profile_params: { session: {}, request: {
      audio_chunk_duration_sec: { type: "number", minimum: 0.02, maximum: 120 },
      audio_chunk_overlap_sec: { type: "number", minimum: 0, maximum: 120 },
    } },
    running: true, usable: true, selectable: true, generation: "g1", runningReleaseId: release_id,
    requested_backend: "cpu", planned_backend: "cpu", backend: "cpu", requested_device: null, actual_device: null,
    reason: null, identity_reason: null, selection_reason: null,
    packages: [{ route_id, release_id, variant, generation: "g1", installed: true, selected: true,
      unitId: model, busy: false, restartRequired: false, downloadBytes: 0, package: null,
      files: [{ fileId: "weights", bytes: variant === "q8_0" ? 625021280 : 799487328, missing: false }] }],
  };
}

afterEach(() => { vi.restoreAllMocks(); vi.unstubAllGlobals(); });

it("edits the registered request, rejects an invalid overlap and submits only this package", async () => {
  const route = profile();
  const pkg = route.packages[0];
  const binding = resolveProfile([route], route, pkg, "ops");
  let values: ProfileSelection = { route_id: route.route_id, session: {}, request: {} };
  const ui = () => <ProfileSlot binding={binding} allowed values={values} onChange={next => { values = next; }} />;
  const view = await mount(ui());
  const input = view.container.querySelectorAll("input")[1];
  const change = async (value: string) => {
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await view.rerender(ui());
  };
  const send = vi.fn(async (_url: string, init: RequestInit) => {
    const body = JSON.parse(String(init.body));
    return Response.json({ ...pkg, ...body });
  });
  vi.stubGlobal("fetch", send);
  expect(input.value).toBe("5");
  await change("30");
  expect(view.container.textContent).toContain(i18n.t("sidon.invalid"));
  await expect(selectProfile(route, pkg, values)).rejects.toThrow();
  expect(send).not.toHaveBeenCalled();
  await change("1.25");
  await selectProfile(route, pkg, values);
  expect(JSON.parse(String(send.mock.calls[0][1].body))).toEqual({ route_id: route.route_id,
    release_id: pkg.release_id, session: {}, request: { audio_chunk_overlap_sec: 1.25 } });
});

it("requires a ready matching physical target and release", () => {
  const route = profile("f16");
  const pkg = route.packages[0];
  const resolve = () => resolveProfile([route], route, pkg, "ops");
  expect(resolve()).not.toBeNull();
  route.targets = ["one", "two"].map(targetId => ({ targetId, kind: "cpu", backend: "cpu",
    state: "ready", reason: null, capability: "cpu", requiredBytes: 1, availableBytes: 2 }));
  expect(resolve()).toBeNull();
  route.requestedTargetId = route.plannedTargetId = route.runningTargetId = pkg.targetId = "one";
  route.revision = pkg.revision = "v1";
  expect(resolve()).not.toBeNull();
  route.requestedTargetId = route.plannedTargetId = route.runningTargetId = "two";
  expect(resolve()).toBeNull();
  pkg.targetId = "two";
  pkg.busy = true;
  expect(resolve()).toBeNull();
  pkg.busy = false;
  pkg.release_id = "other";
  expect(resolve()).toBeNull();
  expect(resolveProfile([route], route, pkg, "asr")).toBeNull();
});

it("runs Listening with the selected route, cancels and retries with two tracks", async () => {
  resetProjectRevisions();
  const route = { ...profile(), task: "sep" };
  vi.spyOn(api, "setupStatus").mockResolvedValue({
    engine_capabilities: { schema: 1, routes: [route] },
  } as unknown as SetupStatus);
  const streams: Events[] = [];
  class Events {
    constructor() { streams.push(this); }
    close = vi.fn();
    onmessage?: (event: MessageEvent) => void;
  }
  vi.stubGlobal("EventSource", Events);
  const requests: unknown[] = [];
  const cancel = vi.fn();
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    const path = new URL(url, location.href).pathname;
    if (path === "/listen/p") return Response.json({ kind: "listening", duration: 10, source: "source.wav",
      settings: {}, speakers: {}, lines: [] }, { headers: { "x-project-rev": "7" } });
    if (path === "/listen/p/process") {
      requests.push(JSON.parse(String(init.body)));
      return Response.json({ job_id: "job" });
    }
    if (path === "/jobs/job/cancel") {
      cancel();
      return Response.json({ id: "job", status: "cancelled" });
    }
    throw new Error(path);
  });
  const project = await listenApi.get("p");
  const { container } = await mount(<ProcessPreview project={project} rev={7} pid="p" time={0}
    limit={10} initial={{ start: 2, end: 4 }} onClose={vi.fn()} />);
  const select = container.querySelector("select")!;
  await act(async () => {
    select.value = route.route_id;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  const click = async (text: string) => act(async () => {
    [...container.querySelectorAll("button")].find(el => el.textContent === text)!.click();
  });
  await click(i18n.t("idea10.preview"));
  await click(i18n.t("listenProcess.cancel"));
  expect(cancel).toHaveBeenCalledOnce();
  expect(select.value).toBe(route.route_id);
  expect(container.textContent).toContain(i18n.t("listenProcess.cancelled"));
  await click(i18n.t("idea10.preview"));
  const body = { operation: "separate_dialogue", model: route.route_id, rev: 7, start: 2, end: 4 };
  expect(requests).toEqual([body, body]);
  const result = { ...body, project_id: "p", preview_id: "a".repeat(32), rate: 24000,
    tracks: [0, 1].map(index => ({ index, frames: 48000 })), expires_at_ms: Date.now() + 10000 };
  await act(async () => {
    streams.at(-1)!.onmessage?.(new MessageEvent("message", { data: JSON.stringify({ type: "done", result }) }));
  });
  expect(container.querySelectorAll("progress")).toHaveLength(2);
});
