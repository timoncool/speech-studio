import "../support/initialLanguage";
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ProcessPreview from "../../src/components/listening/ProcessPreview";
import { listenApi } from "../../src/lib/listen";
import { resetProjectRevisions, SELECTION_CHANGED } from "../../src/lib/api";
import i18n from "../../src/lib/i18n";
import { mount, unmountAll } from "../support/mounted";

const route_id = "r1-" + "d".repeat(64);
const model = "deformer_s_f16";
const stems = ["drums", "bass", "vocals", "piano", "acoustic_guitar", "electric_guitar",
  "wind", "pitched_percussion", "keys", "sitar", "sound_effects", "strings"];

function fixture() {
  return {
    route_id, model, family: "deformer", task: "sep", engine: "audio.cpp", mode: "offline",
    profile_slug: "deformer", profile_stage: "ops", running: true, usable: true, selectable: true,
    release_id: "fixture", runningReleaseId: "fixture", generation: "g1", backend: "cpu", planned_backend: "cpu",
    profile_params: { session: {}, request: { audio_chunk_overlap_sec: { type: "number", minimum: 0, maximum: 3.9 } } },
    packages: [{ route_id, unitId: model, installed: true, selected: true, busy: false,
      release_id: "fixture", generation: "g1", variant: "s_f16" }],
  };
}

let route = fixture();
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
  route = fixture();
  streams.length = 0;
  transport.mockClear();
  vi.stubGlobal("fetch", transport);
  vi.stubGlobal("EventSource", Events);
  if (!HTMLDialogElement.prototype.showModal) {
    HTMLDialogElement.prototype.showModal = function () { this.open = true; };
    HTMLDialogElement.prototype.close = function () { this.open = false; };
  }
});
afterEach(async () => { await unmountAll(); vi.unstubAllGlobals(); });

async function open() {
  const project = await listenApi.get("p");
  const render = () => mount(<ProcessPreview project={project} pid="p" rev={7} initial={{ start: 2, end: 4 }}
    time={2} limit={10} onClose={vi.fn()} />);
  return { ...await render(), render };
}

async function select() {
  const picker = document.querySelector("select")!;
  await act(async () => {
    picker.value = route_id;
    picker.dispatchEvent(new Event("change", { bubbles: true }));
  });
}
async function click(label: string) {
  const button = [...document.querySelectorAll("button")].find(node => node.textContent === label);
  expect(button).toBeDefined();
  await act(async () => button!.click());
}
const run = () => click(i18n.t("idea10.preview"));
const change = () => act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); });
const done = (result: unknown) => act(async () => streams.at(-1)!.send(result));
const result = () => ({
  project_id: "p", rev: 7, start: 2, end: 4, preview_id: "a".repeat(32), rate: 44100,
  expires_at_ms: Date.now() + 60000, operation: "separate_instruments", route_id,
  release_id: "fixture", generation: "g1", tracks: stems.map((id, index) => ({ index, id, frames: 88200 })),
});
const posted = () => JSON.parse(String(transport.mock.calls.filter(([url]) => url.endsWith("/listen/p/process")).at(-1)![1].body));

it("mounts the ops slot, remembers the overlap, cancels and retries without changing speech isolation", async () => {
  const view = await open();
  await select();
  const input = view.container.querySelector<HTMLInputElement>("fieldset input")!;
  expect(input.value).toBe("2");
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "1.5");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await run();
  expect(posted()).toEqual({ operation: "separate_instruments", model: route_id, rev: 7, start: 2, end: 4,
    profile: { release_id: "fixture", generation: "g1",
      selection: { route_id, session: {}, request: { audio_chunk_overlap_sec: 1.5 } } } });
  await click(i18n.t("listenProcess.cancel"));
  expect(transport.mock.calls.some(([url]) => url.endsWith("/jobs/job/cancel"))).toBe(true);
  await view.unmount();
  const reopened = await view.render();
  expect(reopened.container.querySelector<HTMLInputElement>("fieldset input")!.value).toBe("1.5");
  await run();
  await done(result());
  expect(reopened.container.querySelectorAll("[aria-pressed]")).toHaveLength(13);
  expect(reopened.container.textContent).toContain(i18n.t("deformer.strings"));
  await act(async () => {
    const picker = document.querySelector("select")!;
    picker.value = "";
    picker.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await click(i18n.t("listenProcess.run"));
  expect(posted()).toEqual({ operation: "isolate_speech", model: "roformer", rev: 7, start: 2, end: 4 });
});

it("rejects incomplete, swapped, duplicated and truncated previews and stale releases", async () => {
  const { container } = await open();
  await select();
  const { tracks } = result();
  for (const invalid of [{ tracks: tracks.slice(0, 11) }, { tracks: [tracks[1], tracks[0], ...tracks.slice(2)] },
    { tracks: tracks.map(track => track.index === 1 ? { ...track, id: "drums" } : track) },
    { tracks: tracks.map(track => track.index === 11 ? { ...track, frames: 88199 } : track) },
    { release_id: "foreign" }, { generation: "old" }]) {
    await run();
    await done({ ...result(), ...invalid });
    expect(container.textContent).toContain(i18n.t("listenProcess.invalidResult"));
    expect(container.querySelectorAll("[aria-pressed]")).toHaveLength(1);
  }
});

it("cancels on a card switch and rejects a late result from the previous card", async () => {
  function card(targetId: string) {
    Object.assign(route, { targets: ["one", "two"].map(id => ({ targetId: id, backend: "cpu", kind: "cpu", state: "ready" })),
      requestedTargetId: targetId, plannedTargetId: targetId, runningTargetId: targetId, revision: "v1" });
    Object.assign(route.packages[0], { targetId, revision: "v1" });
  }
  card("one");
  const { container } = await open();
  await select();
  await run();
  expect(posted().profile.selection.targetId).toBe("one");
  card("two");
  await change();
  expect(transport.mock.calls.some(([url]) => url.endsWith("/jobs/job/cancel"))).toBe(true);
  await run();
  expect(posted().profile.selection.targetId).toBe("two");
  await done({ ...result(), requestedTargetId: "one", plannedTargetId: "one", runningTargetId: "one", revision: "v1" });
  expect(container.textContent).toContain(i18n.t("listenProcess.invalidResult"));
  await run();
  await done({ ...result(), requestedTargetId: "two", plannedTargetId: "two", runningTargetId: "two", revision: "v1" });
  expect(container.textContent).toContain(i18n.t("deformer.bass"));
});

it("does not offer a missing release, a foreign stage, a busy package or an absent card", async () => {
  Object.assign(route, { selection_reason: "missing_release", release_id: null, packages: [] });
  const { container } = await open();
  expect(container.textContent).toContain(i18n.t("deformer.missing"));
  expect(container.querySelector("select")).toBeNull();
  for (const invalid of [{ profile_stage: "asr" }, { targets: [], requestedTargetId: "gone" },
    { runningReleaseId: "other" }, { packages: [{ ...fixture().packages[0], busy: true }] }]) {
    route = Object.assign(fixture(), invalid);
    await change();
    expect(container.querySelector("select")).toBeNull();
  }
});
