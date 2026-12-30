import "./support/initialLanguage";
import { act, createElement } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api, ApiError, dictionarySnapshotRev, getCoded, JobCancelledError, JobStreamError, jobProgressVersion, journalApi, projectRev, putDictionary, WINDOW_ID, type JobSnapshot } from "../src/lib/api";
import { followJob } from "../src/lib/followJob";
import { useStore } from "../src/store";
import { JOBS_CHANGED } from "../src/lib/mcpBridge";
import { playSfx } from "../src/lib/sfx";
import i18n from "../src/lib/i18n";
import BridgeHost from "../src/components/BridgeHost";
import { mount } from "./support/mounted";

vi.mock("../src/lib/sfx", () => ({ playSfx: vi.fn() }));

const streams: Stream[] = [];
class Stream {
  onopen: (() => void) | null = null;
  onmessage: ((m: { data: string }) => void) | null = null;
  onerror: (() => void) | null = null;
  close = vi.fn();
  readonly url: string;
  constructor(url: string) { this.url = url; streams.push(this); }
  send(data: unknown) { this.onmessage!({ data: JSON.stringify(data) }); }
}
const request = vi.fn<typeof fetch>();
const jobListener = () => vi.fn<Parameters<typeof api.watchJob>[1]>();
const snap: JobSnapshot = { id: "a", pid: "p", kind: "synth", status: "running", stage: "voice", msg: "half", pct: 50, started_at: 90000 };
const progress = () => useStore.getState().progress;
const tick = () => vi.advanceTimersByTimeAsync(0);

beforeEach(() => {
  vi.useFakeTimers();
  vi.setSystemTime(100000);
  streams.length = 0;
  request.mockReset();
  vi.clearAllMocks();
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("EventSource", Stream);
  vi.stubGlobal("fetch", request);
  vi.spyOn(journalApi, "write").mockResolvedValue({ id: 1, at: 0, source: "studio", tone: "work", verb: "", kind: "", target: "", text: "" });
  useStore.setState(useStore.getInitialState());
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it.each(["voice", undefined, "speech_qc"])("merges percentage-only replay for stage %s", async stage => {
  const first = api.watchJob("a", jobListener());
  streams[0].send({ type: "progress", stage: "voice", pct: 40, msg: "block" });
  streams[0].send({ type: "progress", stage, pct: 60 });
  const joined = jobListener();
  const second = api.watchJob("a", joined);
  streams[0].send({ type: "done" });
  await Promise.all([first, second]);
  expect(joined.mock.calls[0][0]).toMatchObject({ stage: stage ?? "voice", pct: 60 });
  expect(joined.mock.calls[0][0].msg).toBe(stage === "speech_qc" ? undefined : "block");
});

it.each([{ msg: {} }, { stage: 5 }, { pct: "50" }, { position: -1 }, { error: [] }, { parts: [{}] }])(
  "rejects malformed live fields before shared replay: %j", async fields => {
    const controller = new AbortController();
    const received = jobListener();
    const watch = api.watchJob("a", received, controller.signal).catch(error => error);
    const local = followJob("a", "synth", { signal: controller.signal, recoverStream: true }).catch(error => error);
    streams[0].send({ type: "progress", stage: "voice", msg: "good", pct: 30 });
    streams[0].send({ type: "progress", ...fields });
    await tick();
    controller.abort();
    const outcomes = await Promise.all([watch, local]);
    expect(received).toHaveBeenCalledOnce();
    for (const error of outcomes) expect(error).toBeInstanceOf(JobStreamError);
    expect(useStore.getState().terminalJobs.has("a")).toBe(false);
    expect(playSfx).not.toHaveBeenCalled();
    expect(vi.getTimerCount()).toBe(0);
  });

it.each(["done", "cancelled", "error"])("isolates mutable %s deliveries", async type => {
  const first = api.watchJob("a", event => {
    event.type = "progress";
    (event.result as { value: number }).value++;
    throw new Error("listener");
  });
  const seen = jobListener();
  const other = api.watchJob("a", seen);
  const terminal = { type, result: { value: 1 }, error: "failed" };
  streams[0].send(terminal);
  await expect(first).rejects.toThrow("listener");
  expect(seen).toHaveBeenCalledWith(terminal);
  if (type === "done") expect(await other).toEqual(terminal.result);
  else if (type === "cancelled") await expect(other).rejects.toBeInstanceOf(JobCancelledError);
  else await expect(other).rejects.toThrow("failed");
  expect(streams[0].close).toHaveBeenCalledOnce();
  expect(vi.getTimerCount()).toBe(0);
});

it("replays changing telemetry without sharing mutable parts or journaling again", async () => {
  const seen = jobListener();
  const raw = api.watchJob("a", seen);
  const local = followJob("a", "synth");
  const mutateLive = api.watchJob("a", e => { if (e.ignored) e.ignored.stress = false; });
  const event = { type: "progress", stage: "voice", msg: "half", pct: 50, waiting_s: 1,
    speed_bps: 0, ignored: { stress: true }, parts: [{ component: "test", pct: 50 }] };
  streams[0].send(event);
  const clock = progress().since;
  const writes = vi.mocked(journalApi.write).mock.calls.length;
  const next = { ...event, waiting_s: 2 };
  streams[0].send(next);
  streams[0].send(next);
  const mutate = api.watchJob("a", e => { if (e.parts) e.parts[0].pct = 0; });
  const replay = jobListener();
  const late = api.watchJob("a", replay);
  expect(seen.mock.calls).toEqual([[event], [next]]);
  expect(replay.mock.calls).toEqual([[next]]);
  expect(progress().since).toBe(clock);
  expect(journalApi.write).toHaveBeenCalledTimes(writes);
  streams[0].send({ type: "done" });
  await Promise.all([raw, local, mutate, late, mutateLive]);
});

it("isolates an unprintable listener failure", async () => {
  const failure = Object.create(null);
  const bad = api.watchJob("unprintable", () => { throw failure; }).catch(error => error);
  const seen = jobListener();
  const other = api.watchJob("unprintable", seen).catch(error => error);
  streams[0].send({ type: "progress", pct: 25 });
  expect(seen).toHaveBeenCalledOnce();
  streams[0].send({ type: "done", result: 1 });
  expect(await bad).toBe(failure);
  expect(await other).toBe(1);
  expect(streams[0].close).toHaveBeenCalledOnce();
});

it("restores display eligibility when a retired job is reacquired", async () => {
  let current = true;
  const retired = followJob("a", "synth", { isCurrent: () => current });
  streams[0].send({ type: "progress", stage: "voice", pct: 20, started_at: 90000 });
  const since = progress().since;
  current = false;
  const foreground = followJob("b", "synth");
  streams[1].send({ type: "progress", stage: "voice", pct: 30 });
  streams[0].send({ type: "progress", stage: "voice", pct: 40 });
  expect(progress().job?.id).toBe("b");
  const active = followJob("a", "synth", { isCurrent: () => true });
  streams[0].send({ type: "progress", stage: "voice", pct: 50 });
  const restored = progress();
  streams[0].send({ type: "done" });
  streams[1].send({ type: "cancelled" });
  await expect(foreground).rejects.toBeInstanceOf(JobCancelledError);
  await Promise.all([retired, active]);
  expect(restored).toMatchObject({ job: { id: "a" }, pct: 50, since, eta: 10 });
  expect(streams).toHaveLength(2);
  expect(playSfx).toHaveBeenCalledExactlyOnceWith("success");
});

it("shares replay and isolates listeners", async () => {
  const events = jobListener();
  const first = api.watchJob("a", events);
  const bad = api.watchJob("a", () => { throw new Error("listener"); });
  const stream = streams[0];
  stream.send({ type: "progress", stage: "voice", pct: 40 });
  stream.send({ type: "progress", stage: "speech_block_done", block: "b", ignored: { stress: true } });
  const replay = jobListener();
  const controller = new AbortController();
  const second = api.watchJob("a", replay, controller.signal);
  controller.abort();
  stream.send({ type: "done", result: 7 });
  await expect(bad).rejects.toThrow("listener");
  await expect(second).rejects.toMatchObject({ name: "AbortError" });
  expect(await first).toBe(7);
  expect(events).toHaveBeenCalledTimes(3);
  expect(replay.mock.calls).toEqual([[{ type: "progress", stage: "voice", pct: 40 }]]);
  expect(streams).toHaveLength(1);
  expect(stream.close).toHaveBeenCalledTimes(1);
  expect(vi.getTimerCount()).toBe(0);
});

it("ignores late poll and old generation", async () => {
  let answer!: (r: Response) => void;
  request.mockReturnValueOnce(new Promise(resolve => { answer = resolve; }));
  const controller = new AbortController();
  const old = followJob("a", "synth", { signal: controller.signal });
  const stream = streams[0];
  const stale = stream.onmessage!;
  stream.onerror!();
  stream.onerror!();
  stream.send({ type: "progress", stage: "voice", pct: 33 });
  answer(new Response(null, { status: 404 }));
  await tick();
  expect(request).toHaveBeenCalledTimes(1);
  expect(stream.close).not.toHaveBeenCalled();
  request.mockReturnValueOnce(new Promise(() => {}));
  stream.onerror!();
  controller.abort();
  await expect(old).rejects.toMatchObject({ name: "AbortError" });
  expect(request.mock.calls[1][1]?.signal?.aborted).toBe(true);
  expect(progress()).toMatchObject({ stage: "", pct: null, eta: null });
  expect(playSfx).not.toHaveBeenCalled();
  const next = followJob("a", "synth", { snapshot: snap });
  stale({ data: '{"type":"error"}' });
  expect(progress().pct).toBe(50);
  streams[1].send({ type: "cancelled" });
  await expect(next).rejects.toBeInstanceOf(JobCancelledError);
  expect(vi.getTimerCount()).toBe(0);
});

it("keeps newer foreground progress through another job's late poll and terminal", async () => {
  const host = await mount(createElement(BridgeHost));
  window.dispatchEvent(new CustomEvent(JOBS_CHANGED, { detail: { changed: "jobs", kind: "synth", job_id: "a" } }));
  streams[0].send({ type: "progress", stage: "voice", pct: 15 });
  let reply!: (response: Response) => void;
  request.mockReturnValueOnce(new Promise(resolve => { reply = resolve; }));
  streams[0].onerror!();
  const raw = jobListener();
  const other = api.watchJob("a", raw);
  const active = followJob("b", "synth");
  streams[1].send({ type: "progress", stage: "speech_qc", pct: 50, started_at: 90000 });
  const foreground = progress();
  expect(foreground).toMatchObject({ job: { id: "b" }, eta: 10 });
  reply(Response.json(snap));
  await tick();
  const afterPoll = progress();
  expect(raw).toHaveBeenLastCalledWith(expect.objectContaining({ type: "progress", pct: 50 }));
  streams[0].send({ type: "done" });
  await other;
  const afterTerminal = progress();
  streams[1].send({ type: "done" });
  await active;
  await host.unmount();
  expect(afterPoll).toBe(foreground);
  expect(afterTerminal).toBe(foreground);
});

it("does not repeat unchanged poll events after SSE or another poll", async () => {
  const events = jobListener();
  const result = api.watchJob("a", events);
  streams[0].send({ type: "progress", stage: "voice", msg: "half", pct: 50 });
  request.mockResolvedValueOnce(Response.json(snap))
    .mockResolvedValueOnce(Response.json({ ...snap, pct: 60 }))
    .mockResolvedValueOnce(Response.json({ ...snap, pct: 60 }))
    .mockResolvedValueOnce(Response.json({ ...snap, status: "done" }));
  await vi.advanceTimersByTimeAsync(20000);
  await result;
  expect(events.mock.calls.filter(([e]) => e.type === "progress").map(([e]) => e.pct)).toEqual([50, 60]);
  expect(events.mock.calls.filter(([e]) => e.type === "running").length).toBeLessThanOrEqual(1);
});

it.each(["poll", "stream"])("restores initially hidden discovery from identical %s", async source => {
  const discoveryVersion = jobProgressVersion();
  const { setProgress } = useStore.getState();
  setProgress("transfer", "download", 25);
  const foreground = progress();
  const local = followJob("a", "synth", { snapshot: snap, discoveryVersion });
  const events = jobListener();
  const raw = api.watchJob("a", events);
  expect(progress()).toBe(foreground);
  setProgress("", "", null);
  const writes = vi.mocked(journalApi.write).mock.calls.length;
  vi.setSystemTime(105000);
  if (source === "poll") {
    request.mockResolvedValueOnce(Response.json(snap));
    streams[0].onerror!();
    await tick();
  } else streams[0].send({ type: "progress", stage: "voice", pct: 50, msg: "half" });
  expect(progress()).toMatchObject({ job: { id: "a" }, pct: 50, since: 90000, eta: 10 });
  expect(events).toHaveBeenCalledOnce();
  expect(journalApi.write).toHaveBeenCalledTimes(writes);
  streams[0].send({ type: "done" });
  await Promise.all([raw, local]);
});

it.each(["queued", "new"])("projects bare discovery as a running transition for a %s listener", async phase => {
  const events = jobListener();
  const raw = api.watchJob("a", events);
  if (phase === "queued") streams[0].send({ type: "queued", position: 1 });
  events.mockClear();
  const snapshot = { ...snap, stage: null, msg: null, pct: null };
  const local = followJob("a", "synth", { snapshot, discoveryVersion: jobProgressVersion() });
  expect(events).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ type: "running" }));
  request.mockResolvedValueOnce(Response.json(snapshot));
  streams[0].onerror!();
  await tick();
  streams[0].send({ type: "running" });
  expect(events).toHaveBeenCalledOnce();
  streams[0].send({ type: "progress", stage: "voice", pct: 50 });
  expect(progress()).toMatchObject({ pct: 50, since: 90000, eta: 10 });
  streams[0].send({ type: "done" });
  await Promise.all([raw, local]);
});

it.each(["poll", "stream"])("restores unchanged queued work after the foreground clears via %s", async source => {
  const { setProgress } = useStore.getState();
  setProgress("transfer", "busy", 25);
  const queued = { ...snap, status: "queued" as const, position: 2, stage: null, msg: "waiting",
    pct: null, started_at: null, created_at: 90000 };
  const local = followJob("a", "synth", { snapshot: queued });
  const events = jobListener();
  const raw = api.watchJob("a", events);
  const repeat = async () => {
    if (source === "poll") {
      request.mockResolvedValueOnce(Response.json(queued));
      streams[0].onerror!();
      await tick();
    } else streams[0].send({ type: "queued", position: 2, msg: "waiting" });
  };
  await repeat();
  expect(progress().stage).toBe("transfer");
  setProgress(source === "poll" ? "done" : "", "", null);
  const count = vi.mocked(journalApi.write).mock.calls.length;
  await repeat();
  expect(progress()).toMatchObject({ job: { id: "a", phase: "queued" }, msg: "waiting", since: 90000 });
  await repeat();
  expect(events).toHaveBeenCalledOnce();
  expect(journalApi.write).toHaveBeenCalledTimes(count);
  streams[0].send({ type: "done" });
  await Promise.all([local, raw]);
});

it("keeps a queued foreground when a different queued job is cancelled", async () => {
  const first = expect(followJob("a", "synth")).rejects.toBeInstanceOf(JobCancelledError);
  streams[0].send({ type: "queued", position: 2 });
  const second = followJob("b", "synth");
  streams[1].send({ type: "queued", position: 1 });
  const foreground = progress();
  expect(foreground.job?.id).toBe("b");
  streams[0].send({ type: "cancelled" });
  await first;
  expect(progress()).toBe(foreground);
  expect(journalApi.write).toHaveBeenCalledOnce();
  expect(playSfx).not.toHaveBeenCalled();
  streams[1].send({ type: "done" });
  await second;
});

it.each([true, false])("orders delayed queued polls behind a newer queue position: initial=%s", async initial => {
  const first = followJob("a", "synth");
  if (!initial) streams[0].send({ type: "queued", position: 3 });
  let release!: (response: Response) => void;
  request.mockReturnValueOnce(new Promise(resolve => { release = resolve; }));
  streams[0].onerror!();
  const second = followJob("b", "synth");
  streams[1].send({ type: "queued", position: 1 });
  const foreground = progress();
  release(Response.json({ ...snap, status: "queued", position: 2, stage: null, msg: null, pct: null }));
  await tick();
  streams[1].send({ type: "queued", position: 1 });
  expect(progress()).toBe(foreground);
  streams[0].send({ type: "done" });
  streams[1].send({ type: "done" });
  await Promise.all([first, second]);
});

it("does not rotate the foreground between unchanged queued jobs", async () => {
  const first = followJob("a", "synth");
  streams[0].send({ type: "queued", position: 2 });
  const second = followJob("b", "synth");
  streams[1].send({ type: "queued", position: 1 });
  streams[0].send({ type: "queued", position: 2 });
  expect(progress().job?.id).toBe("b");
  streams[1].send({ type: "done" });
  await second;
  streams[0].send({ type: "queued", position: 2 });
  expect(progress().job?.id).toBe("a");
  streams[0].send({ type: "done" });
  await first;
});

it("polls queued running done", async () => {
  const events = jobListener();
  request.mockResolvedValueOnce(Response.json({ ...snap, status: "queued", position: 3, pct: null }))
    .mockResolvedValueOnce(Response.json(snap))
    .mockResolvedValueOnce(Response.json({ ...snap, status: "done", result: 42 }));
  const result = api.watchJob("a", events);
  await vi.advanceTimersByTimeAsync(15000);
  expect(events.mock.calls.map(([e]) => e)).toMatchObject([
    { type: "queued", position: 3 }, { type: "running", pct: 50 },
    { type: "progress", stage: "voice", msg: "half", pct: 50 }, { type: "done" },
  ]);
  expect(await result).toBe(42);
  expect(vi.getTimerCount()).toBe(0);
});

it("restores without repeating a journal line", async () => {
  const controller = new AbortController();
  const first = followJob("a", "synth", { snapshot: snap, signal: controller.signal });
  controller.abort();
  await expect(first).rejects.toMatchObject({ name: "AbortError" });
  useStore.getState().pushActivity("unrelated");
  const resumed = followJob("a", "synth", { snapshot: snap });
  streams[1].send({ type: "done" });
  await resumed;
  expect(useStore.getState().activities.map(a => a.kind)).toEqual(["work", "work", "done"]);
  expect(journalApi.write).toHaveBeenCalledTimes(3);
});

it.each([-1, 150])("rejects out-of-range progress %s across discovery, fallback and SSE", async pct => {
  const invalid = { ...snap, pct, msg: "bad" };
  const options = { signal: new AbortController().signal, recoverStream: true };
  const local = followJob("a", "synth", { ...options, snapshot: snap }).catch(error => error);
  const discoveryVersion = jobProgressVersion();
  const before = progress();
  const raw = jobListener();
  const watch = api.watchJob("a", raw).catch(error => error);
  const discovery = followJob("a", "synth", { snapshot: invalid }).catch(error => error);
  request.mockResolvedValueOnce(Response.json(invalid));
  streams[0].onerror!();
  await tick();
  streams[0].send({ type: "progress", stage: "voice", pct, msg: "bad" });
  const closed = streams[0].close.mock.calls.length;
  if (!closed) streams[0].send({ type: "done" });
  const outcomes = await Promise.all([local, watch, discovery]);
  expect(outcomes[2]).toMatchObject({ code: "invalid_response" });
  expect(outcomes[0]).toBeInstanceOf(JobStreamError);
  expect(outcomes[1]).toBeInstanceOf(JobStreamError);
  expect(raw).toHaveBeenCalledOnce();
  const resumed = followJob("a", "synth", { ...options, snapshot: snap, discoveryVersion });
  const restored = progress();
  streams[1].send({ type: "done" });
  await resumed;
  expect(restored).toEqual(before);
});

it.each([0, 100, null])("accepts discovery percentage %s and fails three invalid reads", async pct => {
  const controller = new AbortController();
  const options = { signal: controller.signal, recoverStream: true };
  const local = followJob("a", "synth", { ...options, snapshot: { ...snap, pct } });
  const failed = expect(local).rejects.toBeInstanceOf(JobStreamError);
  const listener = jobListener();
  const raw = expect(api.watchJob("a", listener)).rejects.toBeInstanceOf(JobStreamError);
  const initial = progress();
  for (const invalid of [-1, 150, -1]) {
    request.mockResolvedValueOnce(Response.json({ ...snap, pct: invalid }));
    streams[0].onerror!();
    await tick();
  }
  await Promise.all([failed, raw]);
  controller.abort();
  expect(initial.pct).toBe(pct);
  expect(listener).toHaveBeenCalledOnce();
  expect(playSfx).not.toHaveBeenCalled();
});

it.each(["live", "poll"])("keeps inherited text out of the journal via %s", async source => {
  const local = followJob("a", "synth");
  const raw = jobListener();
  const listener = api.watchJob("a", raw);
  const send = async (pct: number | null, msg: string | null) => {
    if (source === "live") streams[0].send({ type: "progress", stage: "voice", pct, msg });
    else {
      request.mockResolvedValueOnce(Response.json({ ...snap, pct, msg }));
      streams[0].onerror!();
      await tick();
    }
  };
  await send(50, "first");
  useStore.getState().pushActivity("unrelated");
  await send(100, null);
  const projected = progress();
  const event = raw.mock.calls.at(-1)![0];
  await send(0, "restart");
  await send(null, "checking");
  streams[0].send({ type: "done" });
  await Promise.all([local, listener]);
  expect(projected).toMatchObject({ msg: "first", pct: 100 });
  if (source === "poll") expect(event).toMatchObject({ msg: "first", pct: 100 });
  expect(vi.mocked(journalApi.write).mock.calls.filter(([kind]) => kind === "work").map(([, text]) => text))
    .toEqual(["first", "unrelated", "restart", "checking"]);
});

it("recovers the last valid percentage and message after malformed SSE", async () => {
  const options = { signal: new AbortController().signal, recoverStream: true };
  const first = followJob("a", "synth", { ...options, snapshot: snap });
  const discoveryVersion = jobProgressVersion();
  streams[0].send({ type: "progress", stage: "voice", pct: 70 });
  streams[0].send({ type: "progress", pct: 80, msg: { invalid: true } });
  await expect(first).rejects.toBeInstanceOf(JobStreamError);
  const resumed = followJob("a", "synth", { ...options, snapshot: snap, discoveryVersion });
  const listener = jobListener();
  const raw = api.watchJob("a", listener);
  streams[1].send({ type: "done" });
  await Promise.all([resumed, raw]);
  expect(listener.mock.calls[0][0]).toMatchObject({ stage: "voice", pct: 70, msg: "half" });
  expect(playSfx).toHaveBeenCalledExactlyOnceWith("success");
});

it("keeps the accepted replay and clock across recovery ahead of delayed discovery", async () => {
  const controller = new AbortController();
  const options = { signal: controller.signal, recoverStream: true };
  const first = followJob("a", "synth", { ...options, snapshot: snap });
  const discoveryVersion = jobProgressVersion();
  streams[0].send({ type: "progress", stage: "voice", pct: 70, msg: "newer" });
  const latest = progress();
  request.mockResolvedValueOnce(new Response(null, { status: 404 }));
  streams[0].onerror!();
  await expect(first).rejects.toThrow();
  vi.setSystemTime(110000);
  const resumed = followJob("a", "synth", { ...options, snapshot: snap, discoveryVersion });
  expect(progress()).toEqual(latest);
  const listener = jobListener();
  const raw = api.watchJob("a", listener);
  expect(listener.mock.calls[0][0]).toMatchObject({ pct: 70, msg: "newer" });
  streams[1].send({ type: "progress", stage: "voice", pct: 0 });
  expect(progress()).toMatchObject({ pct: 0, since: 110000, eta: null });
  streams[1].send({ type: "done" });
  await Promise.all([resumed, raw]);
});

it.each(["poll", "stream"])("restores idle progress silently on identical %s", async source => {
  const local = followJob("a", "synth", { snapshot: snap });
  const listener = jobListener();
  const raw = api.watchJob("a", listener);
  const repeat = async () => {
    if (source === "poll") {
      request.mockResolvedValueOnce(Response.json(snap));
      streams[0].onerror!();
      await tick();
    } else streams[0].send({ type: "progress", stage: "voice", pct: 50, msg: "half" });
  };
  const { setProgress } = useStore.getState();
  setProgress("", "download", 30);
  await repeat();
  expect(progress()).toMatchObject({ pct: 30, msg: "download" });
  setProgress("", "", null);
  const count = vi.mocked(journalApi.write).mock.calls.length;
  vi.setSystemTime(102000);
  await repeat();
  expect(progress()).toMatchObject({ stage: "voice", pct: 50, since: 90000, eta: 10 });
  expect(listener).toHaveBeenCalledOnce();
  expect(journalApi.write).toHaveBeenCalledTimes(count);
  expect(playSfx).not.toHaveBeenCalled();
  streams[0].send({ type: "done" });
  await Promise.all([local, raw]);
});

it.each(["running", "done"] as const)("rejects invalid %s before acquiring any subscription", async status => {
  const invalid = () => followJob("a", "synth", { snapshot: { ...snap, status, pct: NaN } });
  const timers = vi.getTimerCount();
  await expect(invalid()).rejects.toMatchObject({ code: "invalid_response" });
  expect(streams).toHaveLength(0);
  expect(vi.getTimerCount()).toBe(timers);
  const healthy = followJob("a", "synth", { snapshot: snap });
  await expect(invalid()).rejects.toMatchObject({ code: "invalid_response" });
  expect(streams).toHaveLength(1);
  expect(playSfx).not.toHaveBeenCalled();
  streams[0].send({ type: "progress", stage: "voice", pct: 75 });
  expect(progress().pct).toBe(75);
  streams[0].send({ type: "done" });
  await healthy;
  expect(playSfx).toHaveBeenCalledOnce();
  expect(vi.getTimerCount()).toBe(timers);
});

it("keeps a newer foreground through a detached bridge job's terminal replay", async () => {
  const controller = new AbortController();
  const original = followJob("a", "synth", { signal: controller.signal, snapshot: snap });
  controller.abort();
  await expect(original).rejects.toMatchObject({ name: "AbortError" });
  const current = followJob("b", "synth", { snapshot: { ...snap, id: "b", pct: 25 } });
  const foreground = progress();
  const late = followJob("a", "synth", { agentLabel: "bridge" });
  expect(progress()).toBe(foreground);
  streams[2].send({ type: "done" });
  await late;
  expect(progress()).toBe(foreground);
  streams[1].send({ type: "done" });
  await current;
});

it("keeps detached stage timing per job", async () => {
  const first = new AbortController();
  const run = followJob("a", "synth", { signal: first.signal, snapshot: snap });
  streams[0].send({ type: "progress", stage: "speech_qc", pct: 0 });
  vi.setSystemTime(110000);
  streams[0].send({ type: "progress", stage: "speech_qc", pct: 50 });
  first.abort();
  await expect(run).rejects.toMatchObject({ name: "AbortError" });
  for (const id of ["b", "c"]) {
    const controller = new AbortController();
    const other = followJob(id, "synth", { signal: controller.signal,
      snapshot: { ...snap, id, pid: id, status: id === "b" ? "running" : "queued" } });
    controller.abort();
    await expect(other).rejects.toMatchObject({ name: "AbortError" });
  }
  const resumed = followJob("a", "synth", { snapshot: { ...snap, stage: "speech_qc", pct: null } });
  const restored = progress();
  streams.at(-1)!.send({ type: "done" });
  await resumed;
  expect(restored).toMatchObject({ stage: "speech_qc", since: 100000, pct: 50, eta: 10 });
});

it("corrects timing without republishing progress", async () => {
  const result = followJob("a", "synth");
  streams[0].send({ type: "progress", stage: "voice", pct: 50, msg: "half" });
  useStore.getState().pushActivity("unrelated");
  request.mockResolvedValueOnce(Response.json(snap));
  streams[0].onerror!();
  await tick();
  expect(progress()).toMatchObject({ since: 90000, eta: 10 });
  streams[0].send({ type: "done" });
  await result;
  expect(useStore.getState().activities.filter(a => a.text === "half")).toHaveLength(1);
  expect(journalApi.write).toHaveBeenCalledTimes(3);
});

it.each(["local", "bridge"])("reports one shared stream failure with %s first", async first => {
  const host = await mount(createElement(BridgeHost));
  const notice = () => window.dispatchEvent(new CustomEvent(JOBS_CHANGED,
    { detail: { changed: "jobs", kind: "synth", job_id: "a", by: "agent" } }));
  if (first === "bridge") notice();
  const result = followJob("a", "synth");
  if (first === "local") notice();
  streams[0].send({ type: "progress", stage: "voice", pct: 50 });
  request.mockResolvedValueOnce(new Response(null, { status: 404 }));
  streams[0].onerror!();
  await expect(result).rejects.toThrow();
  await tick();
  await host.unmount();
  expect(vi.mocked(journalApi.write).mock.calls.filter(([kind]) => kind === "error")).toHaveLength(1);
  expect(playSfx).toHaveBeenCalledExactlyOnceWith("error");
  expect(vi.getTimerCount()).toBe(0);
});

it("reports stream loss to non-recovering callers", async () => {
  request.mockResolvedValueOnce(new Response(null, { status: 404 }));
  const result = followJob("a", "synth");
  streams[0].onerror!();
  await expect(result).rejects.toThrow();
  expect(useStore.getState().activities.at(-1)?.kind).toBe("error");
  expect(playSfx).toHaveBeenCalledExactlyOnceWith("error");
});

it("keeps failed poll bodies out of stream errors and the journal", async () => {
  request.mockImplementation(async () => new Response("private proxy diagnostic", { status: 502 }));
  const failed = expect(followJob("a", "synth")).rejects.toThrow(i18n.t("common.streamLost"));
  await vi.advanceTimersByTimeAsync(15000);
  await failed;
  expect(JSON.stringify([progress(), vi.mocked(journalApi.write).mock.calls])).not.toContain("private proxy diagnostic");
});

it.each([404, 503])("retains queued bridge ownership after HTTP %s", async status => {
  const host = await mount(createElement(BridgeHost));
  const notice = () => window.dispatchEvent(new CustomEvent(JOBS_CHANGED,
    { detail: { changed: "jobs", kind: "synth", job_id: "a", by: "agent" } }));
  request.mockImplementation(async () => new Response(null, { status }));
  notice();
  streams[0].send({ type: "queued", position: 2 });
  await act(async () => { await vi.advanceTimersByTimeAsync(status === 404 ? 5000 : 15000); });
  expect(streams[0].close).toHaveBeenCalledOnce();
  expect(progress().job?.phase).toBe("queued");
  useStore.getState().pushActivity("unrelated");
  if (status === 404) await vi.advanceTimersByTimeAsync(5000);
  notice();
  notice();
  expect(streams).toHaveLength(2);
  const controller = new AbortController();
  const editor = followJob("a", "synth", { signal: controller.signal });
  controller.abort();
  await expect(editor).rejects.toMatchObject({ name: "AbortError" });
  expect(streams[1].close).not.toHaveBeenCalled();
  await act(async () => {
    streams[1].send({ type: "running" });
    streams[1].send({ type: "done" });
  });
  notice();
  expect(streams).toHaveLength(2);
  const kinds = useStore.getState().activities.map(a => a.kind);
  expect(kinds.filter(k => k === "agent")).toHaveLength(1);
  expect(kinds.filter(k => k === "done")).toHaveLength(1);
  expect(playSfx).not.toHaveBeenCalled();
  await host.unmount();
  expect(vi.getTimerCount()).toBe(0);
});

it("displays queue positions from snapshots and SSE until running", async () => {
  const snapshot = { ...snap, status: "queued" as const, stage: null, msg: null, pct: null, position: 2, started_at: null };
  const local = followJob("a", "synth", { snapshot });
  expect(progress().msg).toBe(i18n.t("jobs.queuedAhead", { n: 2 }));
  request.mockResolvedValueOnce(Response.json({ ...snapshot, position: 1 }));
  streams[0].onerror!();
  await tick();
  expect(progress().msg).toBe(i18n.t("jobs.queuedAhead", { n: 1 }));
  streams[0].send({ type: "queued", position: 0 });
  const ahead = i18n.t("jobs.queuedAhead", { n: 0 });
  expect(progress().msg).toBe(ahead);
  useStore.getState().setProgress("transfer", "", 30);
  streams[0].send({ type: "queued", position: 0 });
  expect(progress().stage).toBe("transfer");
  useStore.getState().setProgress("", "", null);
  streams[0].send({ type: "queued", position: 0 });
  expect(progress().msg).toBe(ahead);
  expect(journalApi.write).not.toHaveBeenCalled();
  streams[0].send({ type: "queued", position: 0, msg: "explicit" });
  expect(progress().msg).toBe("explicit");
  streams[0].send({ type: "running" });
  expect(progress().msg).toBe("");
  streams[0].send({ type: "done" });
  await local;
});

it.each([404, 503])("reports one bridge outage across two failed attempts with HTTP %s", async status => {
  const host = await mount(createElement(BridgeHost));
  request.mockImplementation(async () => new Response(null, { status }));
  window.dispatchEvent(new CustomEvent(JOBS_CHANGED, { detail: { changed: "jobs", kind: "synth", job_id: "a" } }));
  streams[0].send(status === 404 ? { type: "queued", position: 1 } : { type: "progress", stage: "voice", pct: 50 });
  await act(async () => { await vi.advanceTimersByTimeAsync(status === 404 ? 10000 : 20000); });
  expect(streams).toHaveLength(2);
  useStore.getState().pushActivity("unrelated");
  await act(async () => { await vi.advanceTimersByTimeAsync(20000); });
  expect(streams[1].close).toHaveBeenCalledOnce();
  expect(useStore.getState().activities.filter(a => a.kind === "error")).toHaveLength(1);
  expect(vi.mocked(journalApi.write).mock.calls.filter(([kind]) => kind === "error")).toHaveLength(1);
  expect(playSfx).not.toHaveBeenCalled();
  await host.unmount();
  expect(vi.getTimerCount()).toBe(0);
});

it.each(["http", "network"])("counts delayed %s failures through silent automatic reconnects", async mode => {
  request.mockImplementation(async () => {
    await new Promise(resolve => setTimeout(resolve, 4000));
    if (mode === "network") throw new Error("offline");
    return new Response(null, { status: 503 });
  });
  const result = expect(api.watchJob("a", jobListener())).rejects.toThrow(i18n.t("common.streamLost"));
  const stream = streams[0];
  stream.onerror!();
  for (let i = 0; i < 5; i++) {
    await vi.advanceTimersByTimeAsync(3000);
    stream.onopen!();
    stream.onerror!();
  }
  await vi.advanceTimersByTimeAsync(1000);
  expect(stream.close).toHaveBeenCalledOnce();
  await result;
  expect(vi.getTimerCount()).toBe(0);
});

it("accepts a terminal poll despite automatic silent reopens every three seconds", async () => {
  request.mockImplementation(async () => {
    await new Promise(resolve => setTimeout(resolve, 4000));
    return Response.json({ ...snap, status: "done", result: 42 });
  });
  const events = jobListener();
  const result = api.watchJob("a", events);
  const stream = streams[0];
  stream.onerror!();
  for (let i = 0; i < 2; i++) {
    await vi.advanceTimersByTimeAsync(3000);
    stream.onopen!();
    stream.onerror!();
  }
  await vi.advanceTimersByTimeAsync(2000);
  expect(stream.close).toHaveBeenCalledOnce();
  expect(await result).toBe(42);
  expect(events).toHaveBeenCalledOnce();
  expect(request).toHaveBeenCalledTimes(2);
  expect(vi.getTimerCount()).toBe(0);
});

it("checks a second outage immediately after an obsolete read settles", async () => {
  let release!: (response: Response) => void;
  request.mockReturnValueOnce(new Promise(resolve => { release = resolve; }))
    .mockResolvedValueOnce(Response.json({ ...snap, status: "done", result: 17 }));
  const result = api.watchJob("a", jobListener());
  streams[0].onerror!();
  streams[0].send({ type: "progress", stage: "voice", pct: 60 });
  streams[0].onerror!();
  expect(request).toHaveBeenCalledOnce();
  release(new Response(null, { status: 404 }));
  await tick();
  expect(request).toHaveBeenCalledTimes(2);
  expect(await result).toBe(17);
});

it("keeps the bridge clock and work line after retry exhaustion", async () => {
  const host = await mount(createElement(BridgeHost));
  const notice = () => window.dispatchEvent(new CustomEvent(JOBS_CHANGED, { detail: { changed: "jobs", kind: "synth", job_id: "a" } }));
  request.mockImplementation(async () => new Response(null, { status: 404 }));
  notice();
  const event = { type: "progress", stage: "voice", msg: "half", pct: 50 };
  streams[0].send({ ...event, started_at: 90000 });
  await act(async () => { await vi.advanceTimersByTimeAsync(15000); });
  expect(streams[1].close).toHaveBeenCalledOnce();
  expect(useStore.getState().detachedProgress.get("a")).toMatchObject({ since: 90000, eta: 10 });
  notice();
  streams[2].send(event);
  expect(progress()).toMatchObject({ since: 90000, eta: 10, pct: 50 });
  expect(vi.mocked(journalApi.write).mock.calls.filter(([, msg]) => msg === "half")).toHaveLength(1);
  await act(async () => { streams[2].send({ type: "done" }); });
  expect(useStore.getState().bridgeOutages.size).toBe(0);
  await host.unmount();
});

it.each(["progress", "failure"])("discards replacement poll %s across another physical reconnect", async mode => {
  let release!: (response: Response) => void;
  const delayed = new Promise<Response>(resolve => { release = resolve; });
  request.mockResolvedValueOnce(new Response(null, { status: 503 }))
    .mockResolvedValueOnce(new Response(null, { status: 503 }))
    .mockImplementationOnce(async () => {
      await new Promise(resolve => setTimeout(resolve, 2000));
      return Response.json(snap);
    }).mockReturnValueOnce(delayed).mockReturnValueOnce(new Promise<Response>(() => {}));
  const events = jobListener();
  const result = api.watchJob("a", events);
  streams[0].onerror!();
  await tick();
  streams[0].onerror!();
  await tick();
  await vi.advanceTimersByTimeAsync(4000);
  Object.assign(streams[0], { readyState: 2 });
  streams[0].onerror!();
  await vi.advanceTimersByTimeAsync(2000);
  expect(request).toHaveBeenCalledTimes(4);
  Object.assign(streams[1], { readyState: 2 });
  streams[1].onerror!();
  await vi.advanceTimersByTimeAsync(4000);
  release(mode === "progress" ? Response.json(snap) : new Response(null, { status: 503 }));
  await tick();
  expect(events).not.toHaveBeenCalled();
  expect(streams[2].close).not.toHaveBeenCalled();
  expect(request).toHaveBeenCalledTimes(5);
  streams[2].send({ type: "done", result: 42 });
  expect(await result).toBe(42);
  expect(vi.getTimerCount()).toBe(0);
});

it("counts consecutive status timeouts across immediate CLOSED replacements", async () => {
  request.mockImplementation(() => new Promise<Response>((_, reject) => {
    setTimeout(() => reject(new DOMException("timeout", "TimeoutError")), 5000);
  }));
  const result = expect(api.watchJob("a", jobListener())).rejects.toThrow(i18n.t("common.streamLost"));
  for (let i = 0; i < 3; i++) {
    Object.assign(streams[i], { readyState: 2 });
    streams[i].onerror!();
    await vi.advanceTimersByTimeAsync(5000);
  }
  expect(request).toHaveBeenCalledTimes(3);
  await result;
  expect(vi.getTimerCount()).toBe(0);
});

it("coalesces a fresh poll after CLOSED reconnects invalidate delayed reads", async () => {
  let busy = 0;
  let peak = 0;
  request.mockImplementation(async () => {
    peak = Math.max(peak, ++busy);
    await new Promise(resolve => setTimeout(resolve, 2000));
    busy--;
    return Response.json({ ...snap, status: "done", result: 42 });
  });
  const events = jobListener();
  const result = api.watchJob("a", events);
  await vi.advanceTimersByTimeAsync(4000);
  Object.assign(streams[0], { readyState: 2 });
  streams[0].onerror!();
  await vi.advanceTimersByTimeAsync(4000);
  expect(request).toHaveBeenCalledTimes(2);
  expect(await result).toBe(42);
  expect(events).toHaveBeenCalledOnce();
  expect(peak).toBe(1);
  expect(vi.getTimerCount()).toBe(0);
});

it.each([404, 503])("deduplicates HTTP %s across exhausted bridge subscriptions", async status => {
  const host = await mount(createElement(BridgeHost));
  request.mockImplementation(async () => new Response(null, { status }));
  const notice = () => window.dispatchEvent(new CustomEvent(JOBS_CHANGED, { detail: { changed: "jobs", kind: "synth", job_id: "a" } }));
  const count = (kind: string) => useStore.getState().activities.filter(a => a.kind === kind).length;
  notice();
  streams[0].send({ type: "running" });
  await act(async () => { await vi.advanceTimersByTimeAsync(40000); });
  useStore.getState().pushActivity("unrelated");
  notice();
  notice();
  await act(async () => { await vi.advanceTimersByTimeAsync(40000); });
  expect(count("agent")).toBe(1);
  expect(count("error")).toBe(1);
  notice();
  streams.at(-1)!.send({ type: "progress", stage: "voice", pct: 60 });
  await act(async () => { await vi.advanceTimersByTimeAsync(40000); });
  expect(count("error")).toBe(2);
  notice();
  await act(async () => { streams.at(-1)!.send({ type: "done" }); });
  expect(count("agent")).toBe(1);
  expect(count("done")).toBe(1);
  expect(useStore.getState().bridgeOutages.size).toBe(0);
  await host.unmount();
  expect(vi.getTimerCount()).toBe(0);
});

it("corrects a detached clock without replacing the transfer or resetting the next stage", async () => {
  const local = followJob("a", "synth");
  streams[0].send({ type: "progress", stage: "voice", msg: "half", pct: 50 });
  const { setProgress } = useStore.getState();
  setProgress("download", "downloading", 25);
  const foreground = progress();
  request.mockResolvedValueOnce(Response.json(snap));
  streams[0].onerror!();
  await tick();
  expect(progress()).toBe(foreground);
  expect(useStore.getState().detachedProgress.get("a")?.since).toBe(90000);
  setProgress("", "", null);
  streams[0].send({ type: "progress", stage: "voice", pct: 60 });
  expect(progress()).toMatchObject({ since: 90000, eta: 7 });
  streams[0].send({ type: "progress", stage: "speech_qc", pct: 30 });
  expect(progress()).toMatchObject({ since: 100000, eta: null });
  streams[0].send({ type: "done" });
  await local;
});

it("reports a distinct outage after real progress resumes", async () => {
  const host = await mount(createElement(BridgeHost));
  request.mockImplementation(async () => new Response(null, { status: 404 }));
  window.dispatchEvent(new CustomEvent(JOBS_CHANGED, { detail: { changed: "jobs", kind: "synth", job_id: "a" } }));
  streams[0].send({ type: "progress", stage: "voice", pct: 50 });
  await act(async () => { await vi.advanceTimersByTimeAsync(10000); });
  streams[1].send({ type: "progress", stage: "voice", pct: 60 });
  await act(async () => { await vi.advanceTimersByTimeAsync(5000); });
  expect(useStore.getState().activities.filter(a => a.kind === "error")).toHaveLength(2);
  await host.unmount();
});

it.each([404, 503])("restores bridge progress after HTTP %s without a new start", async status => {
  const host = await mount(createElement(BridgeHost));
  const notice = () => window.dispatchEvent(new CustomEvent(JOBS_CHANGED,
    { detail: { changed: "jobs", kind: "synth", job_id: "a", by: "agent" } }));
  request.mockImplementation(async () => new Response(null, { status }));
  notice();
  streams[0].send({ type: "progress", stage: "voice", msg: "half", pct: 50, started_at: 90000 });
  await act(async () => { await vi.advanceTimersByTimeAsync(status === 404 ? 5000 : 15000); });
  expect(progress()).toMatchObject({ pct: 50, since: 90000, eta: 10 });
  useStore.getState().pushActivity("unrelated");
  notice();
  expect(streams).toHaveLength(2);
  streams[1].send({ type: "progress", stage: "voice", msg: "half", pct: 50 });
  expect(progress()).toMatchObject({ pct: 50, since: 90000, eta: 10 });
  await act(async () => { streams[1].send({ type: "done" }); });
  const kinds = useStore.getState().activities.map(a => a.kind);
  expect(kinds.filter(k => k === "agent")).toHaveLength(1);
  expect(kinds.filter(k => k === "error")).toHaveLength(1);
  expect(kinds.filter(k => k === "done")).toHaveLength(1);
  expect(playSfx).not.toHaveBeenCalled();
  await host.unmount();
  expect(vi.getTimerCount()).toBe(0);
});

it.each(["timer", "editor", "snapshot", "unmount"])("releases a bridge retry on %s", async reason => {
  const intervals = vi.spyOn(window, "setInterval");
  const cleared = vi.spyOn(window, "clearInterval");
  const host = await mount(createElement(BridgeHost));
  expect(intervals).toHaveBeenCalledExactlyOnceWith(expect.any(Function), 2000);
  const pronunciationPoll = intervals.mock.results[0].value;
  expect(vi.getTimerCount()).toBe(1);
  request.mockResolvedValueOnce(new Response(null, { status: 404 }));
  window.dispatchEvent(new CustomEvent(JOBS_CHANGED,
    { detail: { changed: "jobs", kind: "synth", job_id: "a", by: "agent" } }));
  streams[0].send({ type: "progress", stage: "voice", pct: 50, started_at: 90000 });
  streams[0].onerror!();
  await tick();
  expect(streams[0].close).toHaveBeenCalledOnce();
  expect(vi.getTimerCount()).toBe(2);
  if (reason === "timer") await vi.advanceTimersByTimeAsync(5000);
  const expectedStreams = reason === "timer" || reason === "editor" ? 2 : 1;
  if (reason !== "unmount") {
    if (reason === "snapshot") {
      await followJob("a", "synth", { snapshot: { ...snap, status: "done" } });
    } else {
      const other = reason === "editor" ? followJob("a", "synth", { snapshot: snap }) : undefined;
      expect(streams).toHaveLength(2);
      streams[1].send({ type: "done" });
      await other;
      expect(streams[1].close).toHaveBeenCalledOnce();
    }
    expect(useStore.getState().terminalJobs.get("a")?.status).toBe("done");
    expect(vi.getTimerCount()).toBe(1);
    expect(cleared).not.toHaveBeenCalledWith(pronunciationPoll);
    expect(playSfx).toHaveBeenCalledTimes(reason === "timer" ? 0 : 1);
    await vi.advanceTimersByTimeAsync(5000);
    expect(streams).toHaveLength(expectedStreams);
    expect(request).toHaveBeenCalledOnce();
  }
  await host.unmount();
  expect(cleared).toHaveBeenCalledWith(pronunciationPoll);
  intervals.mockRestore();
  cleared.mockRestore();
  expect(vi.getTimerCount()).toBe(0);
  await vi.advanceTimersByTimeAsync(5000);
  expect(streams).toHaveLength(expectedStreams);
});

it("rejects invalid job snapshots without leaking diagnostics or settling a foreign result", async () => {
  const bad = [
    { msg: "private diagnostic" }, { ...snap, status: "invalid", msg: "private diagnostic" },
    { ...snap, id: "foreign" }, { ...snap, id: "foreign", status: "done", result: 17 },
    { ...snap, id: "foreign", status: "error", error: "private diagnostic" },
  ];
  for (const body of bad) request.mockResolvedValueOnce(Response.json(body));
  const events = jobListener();
  const raw = api.watchJob("a", events).catch((error: unknown) => error);
  const result = followJob("a", "synth").catch((error: unknown) => error);
  await vi.advanceTimersByTimeAsync(10000);
  streams[0].send({ type: "progress", stage: "voice", pct: 20 });
  await vi.advanceTimersByTimeAsync(10000);
  const early = streams[0].close.mock.calls.length;
  await vi.advanceTimersByTimeAsync(5000);
  if (!streams[0].close.mock.calls.length) streams[0].send({ type: "done" });
  const outcome = await result;
  expect(await raw).toBeInstanceOf(Error);
  expect(early).toBe(0);
  expect(outcome).toMatchObject({ message: i18n.t("common.streamLost") });
  expect(events).toHaveBeenCalledOnce();
  expect(JSON.stringify([progress(), vi.mocked(journalApi.write).mock.calls])).not.toContain("private diagnostic");
  expect(useStore.getState().terminalJobs.has("a")).toBe(false);
  expect(vi.getTimerCount()).toBe(0);
});

it("orders legacy foreground updates between a delayed poll and newer SSE", async () => {
  let reply!: (response: Response) => void;
  request.mockReturnValueOnce(new Promise(resolve => { reply = resolve; }));
  const result = followJob("a", "synth");
  streams[0].onerror!();
  useStore.getState().setProgress("tts", "", 30);
  const legacy = progress();
  reply(Response.json(snap));
  await tick();
  expect(progress()).toBe(legacy);
  streams[0].send({ type: "progress", stage: "voice", pct: 70 });
  expect(progress()).toMatchObject({ stage: "voice", pct: 70 });
  streams[0].send({ type: "done" });
  await result;
});

it("resets failures and rejects 404", async () => {
  request.mockRejectedValue(new Error("offline"));
  const failed = expect(api.watchJob("a", jobListener())).rejects.toThrow("offline");
  await vi.advanceTimersByTimeAsync(10000);
  streams[0].send({ type: "running" });
  await vi.advanceTimersByTimeAsync(10000);
  expect(streams[0].close).not.toHaveBeenCalled();
  await vi.advanceTimersByTimeAsync(5000);
  await failed;
  request.mockResolvedValueOnce(new Response(null, { status: 404 }));
  const gone = api.watchJob("b", jobListener());
  streams[1].onerror!();
  await expect(gone).rejects.toThrow();
  expect(vi.getTimerCount()).toBe(0);
});

it.each(["poll", "live"])("limits inherited progress text to the same stage via %s", async source => {
  const result = followJob("a", "synth", { snapshot: snap });
  streams[0].send({ type: "progress", stage: "voice", pct: 60 });
  expect(progress().msg).toBe("half");
  if (source === "poll") {
    request.mockResolvedValueOnce(Response.json({ ...snap, stage: "speech_qc", msg: null, pct: 10 }));
    streams[0].onerror!();
    await tick();
  } else streams[0].send({ type: "progress", stage: "speech_qc", pct: 10 });
  const quality = progress();
  streams[0].send({ type: "done" });
  await result;
  expect(quality).toMatchObject({ stage: "speech_qc", msg: "", pct: 10 });
});

it("keeps ETA through QC and queue", async () => {
  const first = followJob("a", "synth", { snapshot: snap, pid: "p" });
  const stream = streams[0];
  stream.send({ type: "progress", stage: "voice", pct: 50, msg: "half" });
  stream.send({ type: "progress", stage: "speech_block_done", block: "b" });
  const reopened = followJob("a", "synth");
  const queued = followJob("b", "synth", { pid: "other" });
  const other = streams.at(-1)!;
  other.send({ type: "queued", position: 2 });
  other.send({ type: "done" });
  await queued;
  expect(progress()).toMatchObject({ stage: "voice", since: 90000, eta: 10, pct: 50 });
  stream.send({ type: "progress", stage: "voice", msg: "QC" });
  expect(progress()).toMatchObject({ since: 90000, eta: 10, pct: 50 });
  stream.send({ type: "progress", stage: "quality", pct: 10 });
  expect(progress()).toMatchObject({ since: 100000, eta: null });
  stream.send({ type: "done" });
  await Promise.all([first, reopened]);
  expect(playSfx).toHaveBeenCalledTimes(1);
  expect(journalApi.write).toHaveBeenCalledTimes(3);
});

it("seeds the first actual stage after bare running", async () => {
  const controller = new AbortController();
  const first = followJob("a", "synth", { signal: controller.signal });
  streams[0].send({ type: "running" });
  controller.abort();
  await expect(first).rejects.toMatchObject({ name: "AbortError" });
  const resumed = followJob("a", "synth", { snapshot: snap });
  const restored = progress();
  streams[1].send({ type: "running" });
  const connected = progress();
  vi.setSystemTime(110000);
  streams[1].send({ type: "progress", stage: "speech_qc", pct: 25 });
  const qc = progress();
  streams[1].send({ type: "done" });
  await resumed;
  expect(restored).toMatchObject({ stage: "voice", since: 90000, eta: 10 });
  expect(connected).toMatchObject({ stage: "voice", since: 90000, eta: 10 });
  expect(qc).toMatchObject({ since: 110000, eta: null });
});

it("protects a legacy transfer from queued bridge work", async () => {
  const host = await mount(createElement(BridgeHost));
  useStore.getState().setProgress("transfer", "start", 0);
  vi.setSystemTime(110000);
  useStore.getState().setProgress("transfer", "half", 50);
  const transfer = progress();
  window.dispatchEvent(new CustomEvent(JOBS_CHANGED, { detail: { changed: "jobs", kind: "synth", job_id: "queued" } }));
  streams[0].send({ type: "queued", position: 1 });
  const queued = progress();
  await act(async () => { streams[0].send({ type: "cancelled" }); });
  expect(queued).toEqual(transfer);
  expect(progress()).toEqual(transfer);
  await host.unmount();
});

it.each(["404", "offline", "shared", "editor-first"])("reports bridge loss by recovery ownership: %s", async mode => {
  const host = await mount(createElement(BridgeHost));
  const shared = mode === "shared" || mode === "editor-first";
  const recover = () => expect(followJob("a", "synth", { recoverStream: true })).rejects.toThrow();
  let editor = mode === "editor-first" ? recover() : undefined;
  window.dispatchEvent(new CustomEvent(JOBS_CHANGED, { detail: { changed: "jobs", kind: "synth", job_id: "a" } }));
  if (mode === "shared") editor = recover();
  if (mode === "404") request.mockResolvedValueOnce(new Response(null, { status: 404 }));
  else request.mockRejectedValue(new Error("offline"));
  await vi.advanceTimersByTimeAsync(15000);
  await editor;
  expect(useStore.getState().activities.filter(a => a.kind === "error")).toHaveLength(shared ? 0 : 1);
  expect(progress().stage).toBe(shared ? "" : "error");
  expect(playSfx).not.toHaveBeenCalled();
  await host.unmount();
});

it.each(["poll", "stream"])("deduplicates SSE replay after %s without losing live blocks", async source => {
  const listener = jobListener();
  const raw = api.watchJob("a", listener);
  const event = { type: "progress", stage: "voice", pct: 50, msg: "half" };
  if (source === "stream") streams[0].send(event);
  request.mockResolvedValueOnce(Response.json(snap));
  streams[0].onerror!();
  await tick();
  const before = listener.mock.calls.length;
  expect(before).toBeGreaterThan(0);
  streams[0].send(event);
  expect(listener).toHaveBeenCalledTimes(before);
  for (let i = 0; i < 2; i++) streams[0].send({ type: "progress", stage: "speech_block_done", block: "b" });
  streams[0].send({ ...event, pct: 51 });
  streams[0].send({ type: "done" });
  await raw;
  expect(listener).toHaveBeenCalledTimes(before + 4);
});

it("does not rebroadcast identical discovery progress", async () => {
  const listener = jobListener();
  const raw = api.watchJob("a", listener);
  streams[0].send({ type: "progress", stage: "voice", pct: 50, msg: "half" });
  const joined = followJob("a", "synth", { snapshot: snap, discoveryVersion: jobProgressVersion() });
  const restored = progress();
  const newer = followJob("a", "synth", { snapshot: { ...snap, pct: 60 }, discoveryVersion: jobProgressVersion() });
  streams[0].send({ type: "done" });
  await Promise.all([raw, joined, newer]);
  expect(listener.mock.calls.map(([event]) => event.pct)).toEqual([50, 60, undefined]);
  expect(restored).toMatchObject({ since: 90000, eta: 10 });
});

it("settles shared watchers from a terminal snapshot", async () => {
  let answer!: (response: Response) => void;
  request.mockReturnValueOnce(new Promise(resolve => { answer = resolve; }));
  const first = followJob("a", "synth");
  const raw = api.watchJob("a", jobListener());
  streams[0].onerror!();
  const recovered = followJob("a", "synth", { snapshot: { ...snap, status: "done", result: 17 } });
  expect(await recovered).toBe(17);
  answer(Response.json(snap));
  await tick();
  expect(streams[0].close).toHaveBeenCalledOnce();
  expect(await Promise.all([first, raw])).toEqual([17, 17]);
  expect(progress().stage).toBe("done");
  expect(playSfx).toHaveBeenCalledOnce();
  expect(vi.getTimerCount()).toBe(0);
});

it.each(["done", "cancelled"] as const)("reports recovered %s behind a running job", async status => {
  const first = followJob("a", "synth", { recoverStream: true, snapshot: snap });
  request.mockResolvedValueOnce(new Response(null, { status: 404 }));
  streams[0].onerror!();
  await expect(first).rejects.toThrow();
  const next = followJob("b", "synth", { snapshot: { ...snap, id: "b" } });
  const foreground = progress();
  const recovered = followJob("a", "synth", { snapshot: { ...snap, status } });
  if (status === "cancelled") await expect(recovered).rejects.toBeInstanceOf(JobCancelledError);
  else await recovered;
  expect(progress()).toBe(foreground);
  const reported = useStore.getState().activities.filter(a => a.kind === "done");
  streams[1].send({ type: "cancelled" });
  await expect(next).rejects.toBeInstanceOf(JobCancelledError);
  expect(reported).toHaveLength(1);
  expect(playSfx).toHaveBeenCalledTimes(status === "done" ? 1 : 0);
});

it.each(["transfer", ""])("reports first-event done behind legacy stage '%s'", async stage => {
  useStore.getState().setProgress(stage, "busy", 42);
  const foreground = progress();
  const result = followJob("fast", "synth");
  streams[0].send({ type: "done" });
  await result;
  expect(progress()).toBe(foreground);
  expect(useStore.getState().activities.at(-1)?.kind).toBe("done");
  expect(playSfx).toHaveBeenCalledExactlyOnceWith("success");
});

it("reports a first SSE completion after a queued poll behind a transfer", async () => {
  useStore.getState().setProgress("transfer", "busy", 50);
  const foreground = progress();
  request.mockResolvedValueOnce(Response.json({ ...snap, status: "queued", position: 1,
    stage: null, msg: null, pct: null, started_at: null }));
  const result = followJob("a", "synth");
  await vi.advanceTimersByTimeAsync(5000);
  expect(request).toHaveBeenCalledOnce();
  streams[0].send({ type: "done" });
  await result;
  await followJob("a", "synth");
  expect(progress()).toBe(foreground);
  expect(vi.mocked(journalApi.write).mock.calls.filter(([kind]) => kind === "done")).toHaveLength(1);
  expect(playSfx).toHaveBeenCalledExactlyOnceWith("success");
});

it.each(["sse", "poll"])("reports %s completion after interruption without a running event or timestamp", async source => {
  useStore.getState().setProgress("transfer", "busy", 10);
  vi.setSystemTime(110000);
  useStore.getState().setProgress("transfer", "busy", 50);
  const foreground = progress();
  const result = followJob("a", "synth");
  streams[0].send({ type: "queued", position: 1 });
  request.mockResolvedValueOnce(Response.json({ ...snap, status: source === "poll" ? "done" : "queued", started_at: null }));
  streams[0].onerror!();
  await tick();
  if (source === "sse") streams[0].send({ type: "done" });
  await result;
  await followJob("a", "synth");
  expect(progress()).toBe(foreground);
  expect(foreground.eta).toBe(10);
  expect(vi.mocked(journalApi.write).mock.calls.filter(([kind]) => kind === "done")).toHaveLength(1);
  expect(playSfx).toHaveBeenCalledExactlyOnceWith("success");
});

it.each(["resume", "unrecognized"])("shows queued bridge positions for %s", async kind => {
  const host = await mount(createElement(BridgeHost));
  window.dispatchEvent(new CustomEvent(JOBS_CHANGED, { detail: { changed: "jobs", kind, job_id: "a" } }));
  streams[0].send({ type: "queued", position: 0 });
  expect(progress().stage).toBeTruthy();
  expect(progress().msg).toBe(i18n.t("jobs.queuedAhead", { n: 0 }));
  await act(async () => { streams[0].send({ type: "cancelled" }); });
  await host.unmount();
});

it("does not mix synthesis text with legacy download percentages", async () => {
  const result = followJob("a", "synth", { snapshot: snap });
  expect(progress().msg).toBe("half");
  const { setProgress } = useStore.getState();
  setProgress("download", "", 25);
  expect(progress()).toMatchObject({ stage: "download", msg: "", pct: 25 });
  setProgress("download", "part", 30);
  setProgress("download", "", 35);
  expect(progress().msg).toBe("part");
  streams[0].send({ type: "done" });
  await result;
});

it("reports queued work that ran between polls without replacing foreground ETA", async () => {
  useStore.getState().setProgress("transfer", "busy", 10);
  await vi.advanceTimersByTimeAsync(10000);
  useStore.getState().setProgress("transfer", "busy", 50);
  const foreground = progress();
  expect(foreground.eta).toBe(10);
  request.mockResolvedValueOnce(Response.json({ ...snap, status: "done", started_at: 109000 }));
  const result = followJob("a", "synth");
  streams[0].send({ type: "queued", position: 1 });
  streams[0].onerror!();
  await result;
  expect(progress()).toBe(foreground);
  expect(vi.mocked(journalApi.write).mock.calls.filter(([kind]) => kind === "done")).toHaveLength(1);
  expect(playSfx).toHaveBeenCalledExactlyOnceWith("success");
});

it("protects URL progress with an empty stage", async () => {
  const host = await mount(createElement(BridgeHost));
  useStore.getState().setProgress("", "download", 40);
  const download = progress();
  window.dispatchEvent(new CustomEvent(JOBS_CHANGED, { detail: { changed: "jobs", kind: "synth", job_id: "queued" } }));
  const queued = progress();
  await act(async () => { streams[0].send({ type: "done" }); });
  expect(queued).toBe(download);
  expect(progress()).toBe(download);
  await host.unmount();
});

it.each(["done", "cancelled", "error"])("reuses bridge terminal %s for a delayed submission", async type => {
  const host = await mount(createElement(BridgeHost));
  await act(async () => {
    window.dispatchEvent(new CustomEvent(JOBS_CHANGED, { detail: { changed: "jobs", kind: "synth", job_id: "fast", by: "agent" } }));
    streams[0].send({ type, result: 17, error: "failed run" });
  });
  const writes = vi.mocked(journalApi.write).mock.calls.length;
  const late = followJob("fast", "synth");
  if (streams.length > 1) streams[1].send({ type, result: 17, error: "failed run" });
  if (type === "done") await expect(late).resolves.toBe(17);
  else if (type === "cancelled") await expect(late).rejects.toBeInstanceOf(JobCancelledError);
  else await expect(late).rejects.toThrow("failed run");
  await host.unmount();
  expect(streams).toHaveLength(1);
  expect(journalApi.write).toHaveBeenCalledTimes(writes);
  expect(playSfx).not.toHaveBeenCalled();
});

it.each(["replacement", "automatic"])("keeps a %s connection alive after the previous connection's delayed 404", async mode => {
  let answer!: (response: Response) => void;
  request.mockReturnValueOnce(new Promise(resolve => { answer = resolve; }));
  const events = jobListener();
  const result = api.watchJob("a", events);
  streams[0].send({ type: "progress", stage: "voice", pct: 50 });
  await vi.advanceTimersByTimeAsync(4900);
  Object.assign(streams[0], { readyState: mode === "replacement" ? 2 : 0 });
  streams[0].onerror!();
  await vi.advanceTimersByTimeAsync(100);
  if (mode === "automatic") streams[0].onopen!();
  expect(streams).toHaveLength(mode === "replacement" ? 2 : 1);
  const active = streams.at(-1)!;
  answer(new Response(null, { status: 404 }));
  await tick();
  expect(active.close).not.toHaveBeenCalled();
  active.send({ type: "done", result: 42 });
  expect(await result).toBe(42);
  expect(vi.getTimerCount()).toBe(0);
});

it("merges message-only fallback progress within a stage but not across stages or live blocks", async () => {
  const events = jobListener();
  const result = api.watchJob("a", events);
  streams[0].send({ type: "progress", stage: "voice", pct: 60 });
  request.mockResolvedValueOnce(Response.json({ ...snap, msg: "retry", pct: null }))
    .mockResolvedValueOnce(Response.json({ ...snap, stage: "speech_qc", msg: "checking", pct: null }));
  await vi.advanceTimersByTimeAsync(5000);
  expect(events).toHaveBeenLastCalledWith(expect.objectContaining({ type: "progress", msg: "retry", pct: 60 }));
  const block = { type: "progress", stage: "speech_block_done", block: "b" };
  streams[0].send(block);
  expect(events).toHaveBeenLastCalledWith(block);
  await vi.advanceTimersByTimeAsync(5000);
  expect(events.mock.calls.at(-1)![0].stage).toBe("speech_qc");
  expect(events.mock.calls.at(-1)![0].pct).toBeUndefined();
  streams[0].send({ type: "done" });
  await result;
});

it("reopens a closed source and ignores its late callbacks", async () => {
  request.mockImplementation(async () => Response.json(snap));
  const receive = jobListener();
  const result = api.watchJob("a", receive);
  const old = streams[0];
  const delayed = old.onmessage!;
  Object.assign(old, { readyState: 2 });
  old.onerror!();
  await vi.advanceTimersByTimeAsync(5000);
  expect(streams).toHaveLength(2);
  delayed({ data: JSON.stringify({ type: "done" }) });
  streams[1].send({ type: "progress", stage: "speech_block_done", block: "b" });
  expect(receive).toHaveBeenLastCalledWith(expect.objectContaining({ block: "b" }));
  streams[1].send({ type: "done", result: 17 });
  expect(await result).toBe(17);
  expect(old.close).toHaveBeenCalledOnce();
  expect(vi.getTimerCount()).toBe(0);
});

it("polls to completion without EventSource", async () => {
  vi.stubGlobal("EventSource", class { constructor() { throw new Error("offline"); } });
  request.mockResolvedValueOnce(Response.json({ ...snap, pct: 60 }))
    .mockResolvedValueOnce(Response.json({ ...snap, status: "done", result: 17 }));
  const result = followJob("a", "synth", { snapshot: snap }).catch((error: unknown) => error);
  expect(progress()).toMatchObject({ pct: 50, since: 90000, eta: 10 });
  await vi.advanceTimersByTimeAsync(5000);
  expect(progress()).toMatchObject({ pct: 60, since: 90000 });
  await vi.advanceTimersByTimeAsync(5000);
  expect(await result).toBe(17);
  expect(vi.getTimerCount()).toBe(0);
});

it("shares bridge and detaches", async () => {
  const host = await mount(createElement(BridgeHost));
  const notice = (job_id: string, by = "agent") => window.dispatchEvent(new CustomEvent(JOBS_CHANGED,
    { detail: { changed: "jobs", kind: "synth", pid: "p", by, job_id } }));
  await act(async () => {
    notice("mine", "window:" + WINDOW_ID);
    notice("");
    notice("a");
    notice("a");
  });
  const local = followJob("a", "synth", { snapshot: snap });
  expect(streams.map(s => new URL(s.url, location.href).pathname)).toEqual(["/jobs/a/events"]);
  await host.unmount();
  notice("b");
  expect(streams).toHaveLength(1);
  expect(streams[0].close).not.toHaveBeenCalled();
  streams[0].send({ type: "done" });
  await local;
  expect(playSfx).toHaveBeenCalledTimes(1);
  expect(useStore.getState().activities.map(a => a.kind)).toEqual(["agent", "work", "done"]);
});

it("keeps bridge across language changes", async () => {
  request.mockImplementation(async () => new Response(null, { status: 204 }));
  const host = await mount(createElement(BridgeHost));
  const language = i18n.language;
  const notify = () => window.dispatchEvent(new CustomEvent(JOBS_CHANGED, {
    detail: { changed: "jobs", kind: "resume", job_id: "external" },
  }));
  await act(async () => { notify(); await i18n.changeLanguage(language === "ru" ? "en" : "ru"); });
  expect(streams[0].close).not.toHaveBeenCalled();
  streams[0].send({ type: "progress", stage: "speech_qc", pct: 60 });
  expect(progress()).toMatchObject({ stage: "speech_qc", pct: 60 });
  await act(async () => { streams[0].send({ type: "done" }); });
  await act(async () => { notify(); await i18n.changeLanguage(language); });
  expect(streams).toHaveLength(1);
  expect(progress().stage).toBe("done");
  await host.unmount();
});

it("keeps live QC and restarts a pass", async () => {
  const watch = vi.spyOn(api, "watchJob");
  const first = followJob("a", "synth");
  expect(watch).toHaveBeenCalledWith("a", expect.any(Function));
  streams[0].send({ type: "progress", stage: "speech_qc", msg: "checking" });
  const second = followJob("a", "synth", { snapshot: snap });
  expect(progress()).toMatchObject({ stage: "speech_qc", pct: null, msg: "checking" });
  streams[0].send({ type: "progress", stage: "speech_qc", pct: 90 });
  vi.setSystemTime(110000);
  streams[0].send({ type: "progress", stage: "speech_qc", pct: 0 });
  expect(progress()).toMatchObject({ pct: 0, since: 110000, eta: null });
  streams[0].send({ type: "done" });
  await Promise.all([first, second]);
});

it("logs overlapping completions", async () => {
  const first = followJob("a", "synth", { snapshot: snap });
  const second = followJob("b", "synth");
  streams[1].send({ type: "running", stage: "voice", pct: 25 });
  streams[0].send({ type: "done" });
  await first;
  expect(progress()).toMatchObject({ job: { id: "b" }, pct: 25 });
  expect(useStore.getState().activities.at(-1)?.kind).toBe("done");
  expect(playSfx).toHaveBeenCalledOnce();
  streams[1].send({ type: "done" });
  await second;
  expect(useStore.getState().activities.filter(a => a.kind === "done")).toHaveLength(2);
  expect(playSfx).toHaveBeenCalledTimes(2);
});

it.each(["stream", "poll"])("preserves voice source conflict through shared %s", async source => {
  const error = "voice_source_changed";
  const result = expect(api.watchJob("a", jobListener())).rejects.toMatchObject({
    code: error, message: i18n.t("voices.piecesChanged"),
  });
  if (source === "stream") streams[0].send({ type: "error", kind: "analyze", error });
  else {
    request.mockResolvedValueOnce(Response.json({ ...snap, kind: "analyze", status: "error", error }));
    streams[0].onerror!();
  }
  await result;
  expect(streams[0].close).toHaveBeenCalledOnce();
});

it.each(["analyze", "voice_transcript", "voice_clean"] as const)("replays localized %s failures exactly once", async kind => {
  const error = "voice_source_changed";
  const message = i18n.t(kind === "analyze" ? "voices.piecesChanged" : "voices.editConflict");
  for (const id of ["stream", "poll", "snapshot"]) {
    const snapshot = { ...snap, id, kind, status: "error" as const, error };
    const watched = followJob(id, kind, id === "snapshot" ? { snapshot } : {});
    if (id === "stream") streams[0].send({ type: "error", kind, error });
    if (id === "poll") {
      request.mockResolvedValueOnce(Response.json({ status: "error", kind, error }));
      streams[1].onerror!();
    }
    await expect(watched).rejects.toBeInstanceOf(ApiError);
    await expect(watched).rejects.toMatchObject({ code: error, message });
    const replay = followJob(id, undefined);
    await expect(replay).rejects.toBeInstanceOf(ApiError);
    await expect(replay).rejects.toMatchObject({ code: error, message });
  }
  expect(streams).toHaveLength(2);
  const errors = useStore.getState().activities.filter(a => a.kind === "error");
  expect(errors).toHaveLength(3);
  for (const entry of errors) expect(entry.text).toContain(message);
  expect(playSfx).toHaveBeenCalledTimes(3);
});

it.each(["analyze", "voice_transcript", "voice_clean"] as const)("supports a progress-only %s sink", async kind => {
  const setProgress = vi.fn();
  vi.spyOn(useStore, "getState").mockReturnValue({ setProgress } as unknown as ReturnType<typeof useStore.getState>);
  const error = "voice_source_changed";
  const message = i18n.t(kind === "analyze" ? "voices.piecesChanged" : "voices.editConflict");
  for (const source of ["stream", "poll"]) {
    const watched = followJob("voice", kind);
    if (source === "stream") streams[0].send({ type: "error", kind, error });
    else {
      request.mockResolvedValueOnce(Response.json({ status: "error", kind, error }));
      streams[1].onerror!();
    }
    await expect(watched).rejects.toMatchObject({ code: error, message });
    expect(setProgress).toHaveBeenLastCalledWith("error", expect.stringContaining(message), null);
  }
});

it.each(["transfer_model_missing", "future_mode: unsupported cadence"])("keeps transfer diagnostics on replay: %s", async error => {
  const result = followJob("a", "voice_transfer");
  streams[0].send({ type: "error", error });
  const message = error === "transfer_model_missing" ? i18n.t("voices.transferMissingModel") : error;
  await expect(result).rejects.toMatchObject({ code: error, message });
  await expect(followJob("a", undefined)).rejects.toMatchObject({ code: error, message });
  expect(useStore.getState().activities.filter(a => a.kind === "error").map(a => a.text))
    .toEqual([expect.stringContaining(message)]);
  expect(streams).toHaveLength(1);
});

it("detaches transfer before a late error and receives cancellation only on reconnect", async () => {
  const controller = new AbortController();
  const first = followJob("a", "voice_transfer", { signal: controller.signal });
  const late = streams[0].onmessage!;
  controller.abort();
  await expect(first).rejects.toMatchObject({ name: "AbortError" });
  expect(streams[0].close).toHaveBeenCalledOnce();
  const next = followJob("a", "voice_transfer");
  late({ data: JSON.stringify({ type: "error", error: "transfer_model_missing" }) });
  streams[1].send({ type: "cancelled" });
  await expect(next).rejects.toBeInstanceOf(JobCancelledError);
  expect(useStore.getState().terminalJobs.get("a")?.status).toBe("cancelled");
  expect(playSfx).not.toHaveBeenCalled();
});

it("preserves revision bases", async () => {
  const reply = (rev: number, body: unknown, token = "a") => Response.json(body, { headers: {
    "x-project-rev": String(rev), "x-dictionary-rev": token.repeat(64),
  } });
  request.mockResolvedValueOnce(reply(3, { kind: "speech" })).mockResolvedValueOnce(reply(5, { entries: [] }))
    .mockResolvedValueOnce(reply(0, { entries: [] }, "b")).mockResolvedValueOnce(reply(99, snap))
    .mockResolvedValueOnce(reply(6, { entries: [] })).mockResolvedValueOnce(reply(4, { kind: "speech" }))
    .mockResolvedValueOnce(reply(0, { entries: [] }, "c"));
  const project = await api.getProject("A");
  const dict = await getCoded<{ entries: string[] }>("/projects/A/dictionary");
  const global = await getCoded<{ entries: string[] }>("/dictionary");
  const done = api.watchJob("a", jobListener());
  streams[0].onerror!();
  await tick();
  streams[0].onopen!();
  expect(streams).toHaveLength(1);
  streams[0].send({ type: "running" });
  streams[0].send({ type: "done" });
  await done;
  const headers = new Headers(request.mock.calls[3][1]?.headers);
  expect(headers.get("x-speech-window")).toBe(WINDOW_ID);
  expect(headers.has("x-project-rev")).toBe(false);
  expect(headers.has("x-dictionary-rev")).toBe(false);
  expect(projectRev("A")).toBe(3);
  expect(dictionarySnapshotRev(dict)).toBe(5);
  expect(dictionarySnapshotRev(global)).toBe("b".repeat(64));
  await putDictionary("A", dict.entries);
  await api.putProject("A", project);
  await putDictionary(null, global.entries);
  expect(new Headers(request.mock.calls[4][1]?.headers).get("x-project-rev")).toBe("5");
  expect(new Headers(request.mock.calls[5][1]?.headers).get("x-project-rev")).toBe("3");
  expect(new Headers(request.mock.calls[6][1]?.headers).get("x-dictionary-rev")).toBe("b".repeat(64));
});
