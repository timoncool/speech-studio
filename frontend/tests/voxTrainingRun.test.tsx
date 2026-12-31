// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, beforeAll, expect, it, vi } from "vitest";
import VoiceLibrary from "../src/components/voices/VoiceLibrary";
import i18n from "../src/lib/i18n";
import { WINDOW_ID } from "../src/lib/api";
import type { Adapter, Run } from "../src/lib/voxTrainingRuns";
import { mount } from "./support/mounted";

vi.hoisted(() => vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
  if (url === "/settings/ui-lang" && init.method === "PUT") return new Response();
  throw new Error(url);
}));
beforeAll(async () => { await i18n.changeLanguage("en"); });
afterEach(() => { vi.unstubAllGlobals(); });

const recipe = { epochs: 3, rank: 16, alpha: 32, lr: 0.0001, seed: 0, max_patches: 38, activation_checkpointing: false };
const identity = { dataset_id: "A", revision: 1, profile_id: "base", device_id: "cuda-b" };
const run: Run = { ...identity, run_id: "r", job_id: "job", attempt: 2, recipe, status: "running", metrics: {},
  adapter_ids: [], can_resume: false, can_warm_start: false };
const adapter: Adapter = { adapter_id: "weights", run_id: "r", kind: "last", profile_id: "base", rank: 16, alpha: 32,
  can_warm_start: true, can_compare: false, can_scale: false, can_render: false };
const saved: Run = { ...run, status: "completed", can_warm_start: true, adapter_ids: ["weights"] };
const button = (name: string) => [...document.querySelectorAll("button")].find(b => b.textContent === name)!;
const click = (name: string) => act(async () => button(name).click());
const twice = (name: string) => act(async () => { const b = button(name); b.click(); b.click(); });
const version = () => i18n.t("voxdata.version", { id: "A", n: "1" });
const open = async () => {
  const view = await mount(<VoiceLibrary onClose={vi.fn()} />);
  const tab = document.getElementById("tab-training");
  await act(async () => { tab!.click(); });
  return view;
};
const select = (index: number, value: string) => act(async () => {
  const node = document.querySelectorAll<HTMLSelectElement>("fieldset select")[index];
  node.value = value;
  node.dispatchEvent(new Event("change", { bubbles: true }));
});
async function prepare() {
  await open();
  await click(version());
  await click("Parameters");
  await select(0, "base");
  await select(1, "cuda-b");
}
const review = "Review parameters";
const start = "Confirm and start training";
const warm = "New run from saved weights";
const results = "Progress and results";
function deferred() {
  let resolve!: (response: Response) => void;
  const promise = new Promise<Response>(done => { resolve = done; });
  return { resolve, promise };
}
function server() {
  const streams: Stream[] = [];
  class Stream {
    onmessage?: (event: { data: string }) => void;
    close = vi.fn();
    url: string;
    constructor(url: string) { this.url = url; streams.push(this); }
  }
  vi.stubGlobal("EventSource", Stream);
  const devices = ["cuda-a", "cuda-b"].map(device_id => ({ device_id, label: "Twin", kind: "cuda", available: true }));
  const profile = { profile_id: "base", label: "Base", ready: true, can_train: true, component_ids: ["tool"],
    device_ids: devices.map(d => d.device_id), can_warm_start: true, can_compare: false, can_render: false, can_resume: false, can_scale: false };
  const dataset = { dataset_id: "A", revision: 1, train_count: 2, holdout_count: 0, consent: true,
    clips: ["a", "b"].map(clip_id => ({ clip_id, text: clip_id, enabled: true, split: "train", frames: 97280,
      sample_rate: 16000, patches: 38, warnings: [], ref_clip_id: clip_id === "a" ? "b" : undefined })) };
  const posts: { path: string; body: Record<string, unknown> }[] = [];
  const calls: string[] = [];
  const headers: Headers[] = [];
  const state = { devices, dataset, profile, streams, posts, headers, calls, runs: [] as Run[], adapters: [] as Adapter[],
    override: undefined as undefined | ((path: string, init: RequestInit) => Promise<Response> | undefined) };
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    const route = new URL(url, location.href).pathname;
    if (route === "/voices") return Response.json({ voices: [], broken: [] });
    if (route === "/engine/capabilities") return Response.json({ selection: {} });
    if (route === "/setup/status") return Response.json({ components: [{ id: "tool", name: "Tool", installed: true }], updates: [], gpu: {} });
    const path = route.split("/voices/voxcpm")[1];
    headers.push(new Headers(init.headers));
    calls.push(path);
    if (init.method === "POST") posts.push({ path, body: JSON.parse(String(init.body)) });
    const override = state.override?.(path, init);
    if (override) return override;
    if (path === "/status") return Response.json({ profiles: [profile], devices, datasets: [dataset] });
    if (path === "/datasets/A") return Response.json(dataset);
    if (path === "/adapters") return Response.json({ adapters: state.adapters });
    if (path === "/runs" && init.method === "POST") {
      const next = { ...run, recipe: { ...recipe, warm_start_adapter_id: posts.at(-1)?.body.warm_start_adapter_id as string },
        run_id: "new", job_id: "newjob" };
      state.runs.unshift(next);
      return Response.json(next);
    }
    if (path === "/runs") return Response.json({ runs: state.runs });
    const target = state.runs.find(r => path === "/runs/" + r.run_id);
    if (target) return Response.json(target);
    throw new Error(route);
  });
  return state;
}

it("starts once, reattaches and reconciles late cancellation", async () => {
  const s = server();
  await prepare();
  expect(document.body.textContent).toContain("Twin · cuda · cuda-a");
  expect(document.body.textContent).toContain("Twin · cuda · cuda-b");
  await click(review);
  await twice(start);
  expect(s.posts).toEqual([{ path: "/runs", body: { request_id: expect.any(String), ...recipe, ...identity } }]);
  const first = s.streams.at(-1)!;
  expect(first.url).toContain("/jobs/newjob/events");
  const stale = first.onmessage!;
  await act(async () => window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })));
  await open();
  expect(document.activeElement?.id).toBe("tab-training");
  expect(s.streams.at(-1)).toBe(first);
  const pending = deferred();
  s.override = path => path.endsWith("/cancel") ? pending.promise : undefined;
  await twice("Stop training");
  expect(s.posts).toHaveLength(2);
  expect(s.posts[1]).toEqual({ path: "/runs/new/cancel", body: { request_id: expect.any(String), attempt: 2 } });
  s.runs[0] = { ...saved, run_id: "new", job_id: "newjob" };
  s.adapters = [{ ...adapter, run_id: "new" }];
  await act(async () => s.streams.at(-1)!.onmessage!({ data: '{"type":"done"}' }));
  await act(async () => {
    stale({ data: '{"type":"error"}' });
    pending.resolve(Response.json({ ...s.runs[0], status: "cancelling" }));
  });
  expect(document.querySelector("article")?.textContent).toContain("Last weights");
  expect(s.headers.every(h => h.get("x-speech-window") === WINDOW_ID && !h.has("origin"))).toBe(true);
});

it("keeps incomplete input and checks the frame boundary", async () => {
  const s = server();
  await prepare();
  expect(button(review).disabled).toBe(false);
  const input = document.querySelector<HTMLInputElement>('[name="epochs"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await click(i18n.t("voxdata.sets"));
  await click("Parameters");
  expect(document.querySelector<HTMLInputElement>('[name="epochs"]')!.value).toBe("");
  expect(button(review).disabled).toBe(true);
  s.dataset.clips[1].frames++;
  s.dataset.clips[1].patches++;
  await click(i18n.t("voxdata.sets"));
  await click(version());
  await click("Parameters");
  expect(document.body.textContent).toContain("97,280 frames (6.08 s): a, b");
  expect(s.posts).toHaveLength(0);
});

it("rejects device loss and revision drift", async () => {
  const s = server();
  await prepare();
  await click(review);
  s.devices[1].available = false;
  await twice(start);
  expect(button(review).disabled).toBe(true);
  s.devices[0].available = false;
  await click(i18n.t("voxdata.refresh"));
  expect(document.querySelectorAll("fieldset select")[1].children).toHaveLength(1);
  s.devices[1].available = true;
  await click(i18n.t("voxdata.refresh"));
  await click(review);
  s.dataset.revision++;
  await twice(start);
  expect(s.posts).toHaveLength(0);
});

it("rereads before retry, preserves request id and reports busy", async () => {
  const s = server();
  await prepare();
  s.override = (_, init) => init.method !== "POST" ? undefined : s.posts.length === 1 ? Promise.reject(new Error("offline"))
    : Promise.resolve(Response.json({ error: "busy" }, { status: 409 }));
  await click(review);
  await twice(start);
  expect(s.calls.filter(p => p === "/runs")).toHaveLength(4);
  await click(review);
  await twice(start);
  expect(s.posts).toHaveLength(2);
  expect(s.posts[0]).toEqual(s.posts[1]);
  expect(document.body.textContent).toContain(i18n.t("voxsetup.busy"));
});

it("refuses foreign and stale weights; starts a new job", async () => {
  const s = server();
  s.runs = [saved, { ...run, run_id: "old", status: "interrupted" }];
  s.adapters = [{ ...adapter, run_id: "old" }];
  await open();
  await click(version());
  await click(results);
  expect(button(warm)).toBeUndefined();
  s.adapters = [adapter];
  await click(i18n.t("voxdata.refresh"));
  await click(warm);
  expect(document.body.textContent).toContain("Steps and optimizer start over");
  await click(review);
  s.adapters = [];
  await twice(start);
  expect(s.posts).toHaveLength(0);
  s.adapters = [adapter];
  await click(review);
  await twice(start);
  expect(s.posts).toEqual([{ path: "/runs", body: { ...identity, ...recipe, request_id: expect.any(String), warm_start_adapter_id: "weights" } }]);
  expect(s.runs).toHaveLength(3);
});

it("restores interrupted history without trainer or automatic retry", async () => {
  const s = server();
  s.profile.ready = false;
  s.runs = [{ ...run, status: "interrupted", reason: "oom" }];
  await open();
  await click(results);
  expect(document.querySelector("article")?.textContent).toContain("Out of memory");
  expect(button("Set up a fresh run").disabled).toBe(true);
  expect(s.posts).toHaveLength(0);
});

it("ignores a stale read and does not trust a terminal stream", async () => {
  const s = server();
  s.runs = [run];
  const pending = deferred();
  s.override = path => path === "/runs/r" ? pending.promise : undefined;
  await open();
  s.override = () => undefined;
  s.runs = [{ ...run, metrics: { loss_total: 0, row: 1 } }];
  await act(async () => s.streams.at(-1)!.onmessage!({ data: '{"type":"done"}' }));
  await act(async () => pending.resolve(Response.json(saved)));
  expect(document.querySelector("article")?.textContent).toContain("Total loss0");
  expect(document.querySelector("article")?.textContent).not.toContain("Completed");
  expect(s.posts).toHaveLength(0);
});

it("surfaces forbidden history without bypass", async () => {
  const s = server();
  s.override = path => path === "/runs" ? Promise.resolve(Response.json({ error: "forbidden" }, { status: 403 })) : undefined;
  await open();
  expect(document.body.textContent).toContain("forbidden");
  expect(s.calls.filter(p => p === "/runs")).toHaveLength(1);
  expect(s.posts).toHaveLength(0);
});

it("restarts only after confirmation", async () => {
  const s = server();
  s.runs = [{ ...run, status: "interrupted" }];
  await open();
  await click(version());
  await click(results);
  await click("Set up a fresh run");
  await click(review);
  expect(s.posts).toHaveLength(0);
  await twice(start);
  expect(s.posts).toEqual([{ path: "/runs", body: { ...identity, ...recipe, request_id: expect.any(String) } }]);
});
