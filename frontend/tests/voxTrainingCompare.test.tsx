// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import VoiceLibrary from "../src/components/voices/VoiceLibrary";
import { WINDOW_ID } from "../src/lib/api";
import i18n from "../src/lib/i18n";
import type { Trial } from "../src/lib/voxTrainingCompare";
import { mount } from "./support/mounted";

vi.hoisted(() => vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
  if (url === "/settings/ui-lang" && init.method === "PUT") return new Response();
  throw new Error(url);
}));
beforeAll(async () => { await i18n.changeLanguage("en"); });
afterEach(() => { vi.restoreAllMocks(); vi.unstubAllGlobals(); });

const inputs = { dataset_id: "set", revision: 2, adapter_id: "v2", device_id: "card2", profile_id: "vox", seed: 0, ref_clip_id: "ref" };
const phrase = "  A private line.  ";
function trial(comparison_id: string, status: Trial["status"] = "completed", count = 3): Trial {
  const available_sides = (["a", "b", "a2"] as const).slice(0, count);
  return { ...inputs, comparison_id, job_id: "job-" + comparison_id, status, available_sides,
    measurements: available_sides.map(side => ({ duration_ms: 250, frames: 12000, pcm_sha256: side, wav_sha256: side })),
    ...(count === 3 && { base_pcm_equal: false }) };
}
const wav = () => new Response(new Blob(["wav"]), { headers: { "Content-Type": "audio/wav" } });
function server(...rows: Trial[]) {
  const streams: Stream[] = [];
  class Stream {
    url: string;
    constructor(url: string) { this.url = url; streams.push(this); }
    close = vi.fn();
    onmessage?: (event: { data: string }) => void;
  }
  vi.stubGlobal("EventSource", Stream);
  const play = vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue();
  vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {});
  vi.spyOn(HTMLMediaElement.prototype, "load").mockImplementation(() => {});
  let serial = 0;
  const create = vi.spyOn(URL, "createObjectURL").mockImplementation(() => "blob:" + location.origin + "/" + ++serial);
  const revoke = vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => {});
  const profile = { profile_id: "vox", label: "Voice", ready: true, can_train: false, can_compare: true, can_render: false,
    device_ids: ["card1", "card2"], component_ids: ["kit"] };
  const dataset = { dataset_id: "set", revision: 2, consent: true, train_count: 1, holdout_count: 0,
    clips: ["ref", "disabled"].map(clip_id => ({ clip_id, enabled: clip_id === "ref", text: "source", split: "train",
      frames: 16000, patches: 7, warnings: [], sample_rate: 16000 })) };
  const run = { run_id: "run", job_id: "training", dataset_id: "set", revision: 2, profile_id: "vox", device_id: "card1",
    adapter_ids: ["v1","v2"], status: "completed", recipe: { rank: 16, alpha: 32 }, metrics: {}, attempt: 1 };
  const calls: string[] = [];
  const posts: Record<string, unknown>[] = [];
  const invalid: string[] = [];
  const state = { rows, calls, posts, streams, play, create, revoke, profile, dataset, invalid,
    override: undefined as ((call: string) => Promise<Response> | undefined) | undefined };
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    const { pathname, search } = new URL(url, location.href);
    const method = init.method ?? "GET";
    const path = pathname.replace("/voices/voxcpm", "") + search;
    const call = method + " " + path;
    const headers = new Headers(init.headers);
    if (pathname.startsWith("/voices/voxcpm") && (headers.get("x-speech-window") !== WINDOW_ID || headers.has("origin"))) invalid.push(call);
    if (method !== "GET" && call !== "POST /comparisons" && !call.startsWith("POST /jobs/")) invalid.push(call);
    if (path === "/voices") return Response.json({ voices: [], broken: [] });
    if (path === "/engine/capabilities") return Response.json({ selection: {} });
    if (path === "/setup/status") return Response.json({ components: [{ id: "kit", installed: true }], updates: [], gpu: {} });
    calls.push(call);
    if (call === "POST /comparisons") posts.push(JSON.parse(String(init.body)));
    const override = state.override?.(call);
    if (override) return override;
    if (path === "/status") return Response.json({ profiles: [profile], datasets: [dataset],
      devices: profile.device_ids.map(device_id => ({ device_id, label: "Twin", kind: "cuda", available: true })) });
    if (path === "/runs") return Response.json({ runs: [run] });
    if (path === "/runs/run") return Response.json(run);
    if (path === "/adapters") return Response.json({ adapters: profile.ready ? run.adapter_ids.map(adapter_id => ({
      adapter_id, kind: "epoch", epoch: 2, rank: 16, alpha: 32, run_id: "run", profile_id: "vox", can_compare: true, can_render: false,
    })) : [] });
    if (path === "/datasets/set?revision=2") return Response.json({ ...dataset, revision: 2 });
    if (call === "POST /comparisons") {
      const next = trial("new" + posts.length, "queued", 0);
      rows.push(next);
      return Response.json(next);
    }
    if (path === "/comparisons") return Response.json({ comparisons: rows });
    const row = rows.find(r => path === "/comparisons/" + r.comparison_id);
    if (row) return Response.json(row);
    if (path.includes("/audio/")) return wav();
    invalid.push(call);
    throw new Error(call);
  });
  return state;
}
const button = (name: string) => [...document.querySelectorAll("button")].find(b => b.textContent === name || b.getAttribute("aria-label") === name)!;
async function click(name: string) {
  expect(button(name)?.disabled).toBe(false);
  await act(async () => button(name).click());
}
async function open() {
  const view = await mount(<VoiceLibrary onClose={vi.fn()} />);
  await click(i18n.t("voxdata.title"));
  await click("Progress and results");
  return view;
}
const start = "Confirm and generate trials";
const repeat = "Repeat with the same inputs";
async function fill() {
  await open();
  await act(async () => [...document.querySelectorAll("article button")].filter(b => b.textContent === "Compare")[1].dispatchEvent(new MouseEvent("click", { bubbles: true })));
  const form = document.querySelector('section[aria-label="Saved voice trials"]')!;
  const text = form.querySelector("textarea")!;
  const [device, ref] = form.querySelectorAll("select");
  expect(ref.options.length).toBe(2);
  expect(button(start).disabled).toBe(true);
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(text, phrase);
    text.dispatchEvent(new Event("input", { bubbles: true }));
    device.value = "card2";
    device.dispatchEvent(new Event("change", { bubbles: true }));
    ref.value = "ref";
    ref.dispatchEvent(new Event("change", { bubbles: true }));
  });
}
async function playFirst() {
  const audio = document.querySelector("audio")!;
  Object.defineProperty(audio, "duration", { value: 1 });
  await act(async () => audio.dispatchEvent(new Event("loadedmetadata")));
  await click("Play");
  return audio;
}

it("creates once and checks A/B/A2", async () => {
  const s = server();
  await fill();
  expect(s.posts).toHaveLength(0);
  expect(s.calls).toContain("GET /datasets/set?revision=2");
  await act(async () => { const b = button(start); b.click(); b.click(); });
  expect(s.posts).toEqual([{ ...inputs, request_id: expect.any(String), text: phrase }]);
  expect(s.streams[0].url).toContain("/jobs/job-new1/events");
  s.rows[0] = trial("new1");
  await act(async () => s.streams[0].onmessage!({ data: '{"type":"done"}' }));
  expect(s.calls.filter(c => c.includes("/comparisons"))).toEqual(["GET /comparisons", "POST /comparisons",
    "GET /comparisons/new1", "GET /comparisons/new1", "GET /comparisons/new1/audio/a", "GET /comparisons/new1/audio/b"]);
  expect(s.play).not.toHaveBeenCalled();
  const a = await playFirst();
  const src = a.src;
  expect(src).toBe("blob:" + location.origin + "/1");
  await click("A · Base model / A2 · Base control");
  expect(a.hasAttribute("src")).toBe(false);
  expect(s.revoke).toHaveBeenCalledWith(src);
  expect(s.calls.slice(-2)).toEqual(["GET /comparisons/new1/audio/a", "GET /comparisons/new1/audio/a2"]);
  expect(button("A2 · Base control")).toBeDefined();
  await click("B · Version v2 / A2 · Base control");
  expect((await playFirst()).src).toBe("blob:" + location.origin + "/5");
  expect(s.invalid).toEqual([]);
});

it("reopens offline and ignores late reads", async () => {
  const s = server(trial("old"), trial("fresh"));
  const view = await open();
  await click("v2 · old");
  const audio = await playFirst();
  await view.unmount();
  expect(audio.hasAttribute("src")).toBe(false);
  expect(s.revoke).toHaveBeenCalledTimes(2);
  s.profile.ready = false;
  await open();
  let resolve!: (response: Response) => void;
  s.override = c => c === "GET /comparisons/old" ? new Promise(done => { resolve = done; }) : undefined;
  await click("v2 · old");
  await click("v2 · fresh");
  await act(async () => resolve(Response.json(trial("old"))));
  expect(s.calls.at(-1)).toBe("GET /comparisons/fresh/audio/b");
  expect(s.play).toHaveBeenCalledOnce();
  expect((await playFirst()).src).toBe("blob:" + location.origin + "/3");
  expect(s.posts).toHaveLength(0);
  expect(s.invalid).toEqual([]);
});

it("reuses a lost request and repeats explicitly", async () => {
  const s = server(trial("old"));
  await open();
  await click("v2 · old");
  s.override = c => c !== "POST /comparisons" ? undefined : s.posts.length === 1 ? Promise.reject(new Error("lost"))
    : Promise.resolve(Response.json({ error: "snapshot_changed" }, { status: 409 }));
  await click(repeat);
  expect(document.body.textContent).toContain("Connection lost");
  await click(repeat);
  expect(document.body.textContent).toContain("saved inputs have changed");
  s.override = undefined;
  await click(repeat);
  expect(s.posts[0]).toEqual({ request_id: expect.any(String), repeat_of: "old" });
  expect(s.posts[1]).toEqual(s.posts[0]);
  expect(s.posts[2].request_id).not.toBe(s.posts[0].request_id);
  expect(s.invalid).toEqual([]);
});

it("cancels only this job and keeps one side", async () => {
  const s = server(trial("part", "running", 1));
  await open();
  await click("v2 · part");
  s.override = c => {
    if (c !== "POST /jobs/job-part/cancel") return;
    s.rows[0].status = "cancelled";
    return Promise.resolve(Response.json({ id: "job-part", status: "cancelled" }));
  };
  await click("Cancel trial");
  expect(s.calls.filter(c => c.startsWith("POST"))).toEqual(["POST /jobs/job-part/cancel"]);
  expect(document.body.textContent).toContain(i18n.t("voxrun.cancelled"));
  expect(document.body.textContent).toContain("Not published");
  expect(document.querySelectorAll("audio[controls]")).toHaveLength(1);
  expect(s.calls.some(c => c.includes("/audio/b"))).toBe(false);
  expect(s.invalid).toEqual([]);
});

it.each([404, 200])("rejects bad WAV %i", async status => {
  const s = server(trial("old"));
  s.override = c => c.endsWith("/audio/b") ? Promise.resolve(Response.json({ error: "not_found" }, { status })) : undefined;
  await open();
  await click("v2 · old");
  expect(document.body.textContent).toContain(status === 404 ? i18n.t("voxcompare.missing") : i18n.t("voxPlayer.loadError"));
  expect(s.create).not.toHaveBeenCalled();
  expect(s.play).not.toHaveBeenCalled();
  expect(s.invalid).toEqual([]);
});

it("leaves pending audio", async () => {
  const s = server(trial("old", "interrupted", 1));
  let resolve!: (r: Response) => void;
  s.override = c => c.endsWith("/audio/a") ? new Promise(done => { resolve = done; }) : undefined;
  const view = await open();
  await click("v2 · old");
  await view.unmount();
  await act(async () => resolve(wav()));
  expect(s.create).not.toHaveBeenCalled();
  expect(s.play).not.toHaveBeenCalled();
  expect(s.invalid).toEqual([]);
});

it("blocks stale inputs", async () => {
  const s = server();
  s.dataset.revision = 3;
  await fill();
  expect(button(start).disabled).toBe(true);
  expect(document.body.textContent).toContain(i18n.t("voxdata.stale"));
  expect(s.posts).toHaveLength(0);
  expect(s.invalid).toEqual([]);
});

it("rechecks after stream loss", async () => {
  const s = server(trial("active", "running", 0));
  await open();
  await click("v2 · active");
  await act(async () => s.streams[0].onmessage!({ data: '{"type":"progress","pct":33}' }));
  expect(document.querySelector("section progress")?.getAttribute("value")).toBe("33");
  s.rows[0] = trial("active", "interrupted", 1);
  await act(async () => s.streams[0].onmessage!({ data: "invalid" }));
  expect(document.body.textContent).toContain(i18n.t("voxrun.interrupted"));
  expect(s.calls.filter(c => c === "GET /comparisons/active")).toHaveLength(3);
  expect(s.play).not.toHaveBeenCalled();
  expect(s.posts).toHaveLength(0);
  expect(s.invalid).toEqual([]);
});
