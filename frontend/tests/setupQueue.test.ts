import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { api, ApiError, SetupError, type QueueJob } from "../src/lib/api";
import { cachedStatus, useSetupStatus } from "../src/lib/useSetupStatus";
import { useAfterDownload } from "../src/lib/useAfterDownload";
import { useStore } from "../src/store";
import { queueItems, queueSupported } from "../src/lib/setupQueue";
import type { SetupStatus } from "../src/lib/api";

vi.hoisted(() => {
  vi.stubGlobal("fetch", vi.fn(async () => new Response("{}", { status: 200 })));
});

describe("setup queue", () => {
  it("keeps the latest attempt in server order without inventing a legacy queue", () => {
    const legacy = { active: null } as unknown as SetupStatus;
    expect(queueSupported(legacy)).toBe(false);
    expect(queueItems(legacy)).toEqual([]);
    const status = { queue: { revision: 3, items: [
      { id: "a", attempt: 1 }, { id: "b", attempt: 1 }, { id: "a", attempt: 2 },
    ] } } as unknown as unknown as SetupStatus;
    expect(queueItems(status).map(job => `${job.id}:${job.attempt}`)).toEqual(["b:1", "a:2"]);
  });
});

const job = (id: string, status: QueueJob["status"], attempt = 1, ids = [id]): QueueJob => ({
  id, ids, status, attempt, position: status === "queued" ? 1 : null, phase: "download",
  downloaded: 1, total: 10, speedBps: 0, waitingS: 0, parts: [], startedAt: 1, updatedAt: 2,
});
const snapshot = (revision: number, items: QueueJob[], active: QueueJob | null): SetupStatus =>
  ({ active, queue: { revision, items } }) as unknown as SetupStatus;
const response = (value: unknown, status = 200) => new Response(JSON.stringify(value), { status });
let root: Root;
let container: HTMLDivElement;
let current: SetupStatus;
let statusRead: () => Promise<Response>;
let requests: { url: string; init?: RequestInit }[];
let hook: ReturnType<typeof useSetupStatus>;
const settled = vi.fn();

beforeEach(async () => {
  vi.useFakeTimers();
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  requests = [];
  current = snapshot(1, [], null);
  statusRead = async () => response(current);
  vi.stubGlobal("fetch", vi.fn((url: string, init?: RequestInit) => {
    requests.push({ url, init });
    if (url.includes("/setup/status")) return statusRead();
    if (url.includes("/setup/catalogue")) return Promise.resolve(response({ revision: 1 }));
    return Promise.resolve(response({ download: job("a", "queued"), paused: true }));
  }));
  useStore.getState().setProgress("", "", null);
  settled.mockReset();
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  const initial = current;
  current = { active: null } as unknown as SetupStatus;
  function Reset() { useSetupStatus(); return null; }
  await act(async () => root.render(createElement(Reset)));
  await act(async () => root.unmount());
  root = createRoot(container);
  current = initial;
  requests.length = 0;
});

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  vi.useRealTimers();
  vi.unstubAllGlobals();
});

async function mount() {
  function Component() { hook = useSetupStatus(settled, null); return null; }
  await act(async () => root.render(createElement(Component)));
}
async function read() { await act(async () => { await hook.refresh(); }); }

describe("setup API", () => {
  it("sends only the requested selectors and target actions", async () => {
    await api.setupDownload(["one"]);
    await api.setupRequirement("qwen-base:Q4_K_M");
    await api.setupCancel();
    for (const action of ["pause", "cancel", "resume", "retry"] as const) await api.setupQueueAction(job("opaque", "paused", 2), action);
    expect(requests.map(r => [new URL(r.url, "http://localhost").pathname, JSON.parse(String(r.init?.body))])).toEqual([
      ["/setup/download", { ids: ["one"] }], ["/setup/download", { requirement: "qwen-base:Q4_K_M" }],
      ["/setup/cancel", {}], ...["pause", "cancel", "resume", "retry"].map(action => [
        action === "pause" || action === "cancel" ? "/setup/cancel" : "/setup/download", { id: "opaque", attempt: 2, action },
      ]),
    ]);
  });

  it.each([400, 409, 507])("preserves setup error code and detail for HTTP %s", async code => {
    vi.stubGlobal("fetch", vi.fn(async () => response({ code: "refused", detail: "reason" }, code)));
    await expect(api.setupDownload(["a"])).rejects.toMatchObject({ code: "refused", detail: "reason" } satisfies Partial<SetupError>);
  });
});

describe("setup polling", () => {
  it("observes the new active attempt before a settlement callback adopts another snapshot", async () => {
    const a = job("a", "downloading"), b = job("b", "downloading"), c = job("c", "downloading");
    const doneA = job("a", "completed"), doneB = job("b", "completed");
    current = snapshot(1, [a], a);
    const received: string[] = [];
    function Component() {
      hook = useSetupStatus(value => {
        received.push(value.id);
        if (value.id === "a") hook.adopt(snapshot(3, [doneA, doneB, c], c));
      }, null);
      return null;
    }
    await act(async () => root.render(createElement(Component)));
    current = snapshot(2, [doneA, b], b);
    await read();
    expect(received).toEqual(["a", "b"]);
    expect(hook.status?.queue?.revision).toBe(3);
  });

  it("does not overwrite another job whose stage is also download", async () => {
    const active = job("setup", "downloading");
    current = snapshot(1, [active], active);
    useStore.getState().setProgress("download", "project", 20, { id: "project", phase: "running" });
    await mount();
    expect(useStore.getState().progress.job?.id).toBe("project");
    const done = job("setup", "completed");
    current = snapshot(2, [done], done);
    await read();
    expect(useStore.getState().progress.job?.id).toBe("project");
  });

  it("does not overlap periodic reads while a status response is pending", async () => {
    const active = job("slow", "downloading");
    const seed = snapshot(1, [active], active);
    let resolve!: (value: Response) => void;
    statusRead = () => new Promise(r => { resolve = r; });
    function Component() { hook = useSetupStatus(settled, seed); return null; }
    await act(async () => root.render(createElement(Component)));
    await act(async () => { await vi.advanceTimersByTimeAsync(3000); });
    expect(requests.filter(r => r.url.includes("/setup/status"))).toHaveLength(1);
    statusRead = async () => response(seed);
    await act(async () => { resolve(response(seed)); });
    await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
    expect(requests.filter(r => r.url.includes("/setup/status"))).toHaveLength(2);
  });

  it("delivers a completed attempt when a different route supplies the next snapshot", async () => {
    const active = job("adopted", "downloading");
    current = snapshot(1, [active], active);
    await mount();
    const done = job("adopted", "completed"), next = job("next", "downloading");
    await act(async () => hook.adopt(snapshot(2, [done, next], next)));
    expect(settled.mock.calls.map(([value]) => value.id)).toEqual(["adopted"]);
  });

  it("does not let a second subscriber overwrite the window cache with an older revision", async () => {
    let first!: ReturnType<typeof useSetupStatus>, second!: ReturnType<typeof useSetupStatus>;
    function First() { first = useSetupStatus(); return null; }
    function Second() { second = useSetupStatus(); return null; }
    await act(async () => root.render(createElement("div", null, createElement(First), createElement(Second))));
    let resolve!: (value: Response) => void;
    statusRead = () => new Promise(r => { resolve = r; });
    let old!: Promise<SetupStatus>;
    await act(async () => { old = first.refresh(); old.catch(() => undefined); });
    current = snapshot(3, [], null);
    statusRead = async () => response(current);
    await act(async () => { await second.refresh(); });
    await act(async () => { resolve(response(snapshot(2, [], null))); await expect(old).rejects.toThrow("obsolete setup status"); });
    expect(cachedStatus()?.queue?.revision).toBe(3);
    await act(async () => first.adopt(snapshot(2, [], null)));
    expect(cachedStatus()?.queue?.revision).toBe(3);
  });

  it("rejects a delayed legacy response after another subscriber has newer queue data", async () => {
    let first!: ReturnType<typeof useSetupStatus>, second!: ReturnType<typeof useSetupStatus>;
    function First() { first = useSetupStatus(); return null; }
    function Second() { second = useSetupStatus(); return null; }
    await act(async () => root.render(createElement("div", null, createElement(First), createElement(Second))));
    let resolve!: (value: Response) => void;
    statusRead = () => new Promise(r => { resolve = r; });
    let old!: Promise<SetupStatus>;
    await act(async () => { old = first.refresh(); old.catch(() => undefined); });
    current = snapshot(3, [], null);
    statusRead = async () => response(current);
    await act(async () => { await second.refresh(); });
    await act(async () => { resolve(response({ active: null })); await expect(old).rejects.toThrow("obsolete setup status"); });
    expect(cachedStatus()?.queue?.revision).toBe(3);
  });

  it("settles a running seeded attempt when the first refresh already has its result", async () => {
    const active = job("seeded", "downloading");
    const seed = snapshot(10, [active], active);
    const done = job("seeded", "completed");
    current = snapshot(11, [done], done);
    function Component() { hook = useSetupStatus(settled, seed); return null; }
    await act(async () => root.render(createElement(Component)));
    expect(settled.mock.calls.map(([value]) => value.id)).toEqual(["seeded"]);
  });

  it("delivers A and B exactly once when C is already active and handles a new attempt", async () => {
    const a = job("a", "downloading"), b = job("b", "queued");
    current = snapshot(1, [a, b], a);
    await mount();
    const doneA = job("a", "completed"), doneB = job("b", "completed"), c = job("c", "downloading");
    current = snapshot(2, [doneA, doneB, c], c);
    await read();
    expect(settled.mock.calls.map(([value]) => value.id)).toEqual(["a", "b"]);
    await read();
    expect(settled).toHaveBeenCalledTimes(2);
    const retry = job("a", "downloading", 2);
    current = snapshot(3, [doneA, doneB, c, retry], retry);
    await read();
    const paused = job("a", "paused", 2);
    current = snapshot(4, [doneA, doneB, c, paused], c);
    await read();
    expect(settled.mock.calls.map(([value]) => [value.id, value.status])).toEqual([["a", "completed"], ["b", "completed"], ["a", "paused"]]);
  });

  it("polls queued work without an active slot and stops at a pause", async () => {
    const queued = job("q", "queued");
    current = snapshot(1, [queued], null);
    await mount();
    const before = requests.filter(r => r.url.includes("/setup/status")).length;
    await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
    expect(requests.filter(r => r.url.includes("/setup/status")).length).toBeGreaterThan(before);
    const paused = job("q", "paused");
    current = snapshot(2, [paused], paused);
    await read();
    const stopped = requests.filter(r => r.url.includes("/setup/status")).length;
    await act(async () => { await vi.advanceTimersByTimeAsync(3000); });
    expect(requests.filter(r => r.url.includes("/setup/status"))).toHaveLength(stopped);
    expect(settled).toHaveBeenCalledTimes(1);
  });

  it("ignores old answers and old errors after a newer snapshot", async () => {
    await mount();
    let resolve!: (response: Response) => void;
    statusRead = () => new Promise(r => { resolve = r; });
    let old!: Promise<SetupStatus>;
    await act(async () => { old = hook.refresh(); old.catch(() => undefined); });
    const oldResolve = resolve;
    current = snapshot(3, [], null);
    statusRead = async () => response(current);
    await read();
    await act(async () => { oldResolve(response(snapshot(2, [], null))); await expect(old).rejects.toThrow("obsolete setup status"); });
    expect(hook.status?.queue?.revision).toBe(3);
    expect(hook.error).toBeNull();
    let reject!: (error: Error) => void;
    statusRead = () => new Promise((_, fail) => { reject = fail; });
    let stale!: Promise<SetupStatus>;
    await act(async () => { stale = hook.refresh(); stale.catch(() => undefined); });
    statusRead = async () => response(current);
    await read();
    await act(async () => { reject(new Error("late failure")); await expect(stale).rejects.toThrow("late failure"); });
    expect(hook.error).toBeNull();
  });

  it("does not replace a newer revision with a later request's older snapshot", async () => {
    current = snapshot(5, [], null);
    await mount();
    statusRead = async () => response(snapshot(4, [], null));
    await act(async () => { await expect(hook.refresh()).rejects.toThrow("obsolete setup status"); });
    expect(hook.status?.queue?.revision).toBe(5);
    expect(hook.error).toBeNull();
  });

  it("does not apply a read after unmount or leave a polling timer", async () => {
    const a = job("a", "downloading");
    current = snapshot(1, [a], a);
    await mount();
    let resolve!: (response: Response) => void;
    statusRead = () => new Promise(r => { resolve = r; });
    let pending!: Promise<SetupStatus>;
    await act(async () => { pending = hook.refresh(); pending.catch(() => undefined); });
    await act(async () => root.unmount());
    const calls = requests.length;
    await act(async () => { resolve(response(snapshot(2, [job("a", "completed")], job("a", "completed"))));
      await expect(pending).rejects.toThrow("obsolete setup status");
      await vi.advanceTimersByTimeAsync(3000);
    });
    expect(requests).toHaveLength(calls);
    expect(settled).not.toHaveBeenCalled();
  });

  it("notifies again when a paused attempt is resumed and completes", async () => {
    const a = job("resume", "downloading");
    current = snapshot(1, [a], a);
    await mount();
    const paused = job("resume", "paused");
    current = snapshot(2, [paused], paused);
    await read();
    const resumed = job("resume", "downloading", 2);
    current = snapshot(3, [paused, resumed], resumed);
    await read();
    const completed = job("resume", "completed", 2);
    current = snapshot(4, [paused, completed], completed);
    await read();
    expect(settled.mock.calls.map(([value]) => [value.attempt, value.status])).toEqual([[1, "paused"], [2, "completed"]]);
  });

  it("shows polling errors without settling, rejects malformed snapshots and leaves other progress intact", async () => {
    const a = job("a", "downloading");
    current = snapshot(1, [a], a);
    useStore.getState().setProgress("render", "work", 20);
    await mount();
    expect(useStore.getState().progress.stage).toBe("render");
    statusRead = async () => response("failure", 500);
    await act(async () => { await expect(hook.refresh()).rejects.toThrow(); });
    expect(hook.error).toBeTruthy();
    expect(settled).not.toHaveBeenCalled();
    statusRead = async () => response({ active: null, queue: { revision: 2, items: [{ id: "broken" }] } });
    await act(async () => { await expect(hook.refresh()).rejects.toBeInstanceOf(ApiError); });
    expect(hook.status?.queue?.revision).toBe(1);
  });

  it("rejects a queue snapshot that omits the active slot", async () => {
    await mount();
    statusRead = async () => response({ queue: { revision: 2, items: [] } });
    await act(async () => { await expect(hook.refresh()).rejects.toBeInstanceOf(ApiError); });
    expect(hook.status?.queue?.revision).toBe(1);
    expect(hook.error).toContain("invalid_response");
  });

  it("does not replay initial history and retains old-server active-only behavior", async () => {
    const done = job("old", "completed");
    current = snapshot(1, [done], done);
    await mount();
    expect(settled).not.toHaveBeenCalled();
    const active = job("legacy", "downloading");
    current = { active } as unknown as SetupStatus;
    await read();
    current = { active: { ...active, status: "completed" } } as unknown as SetupStatus;
    await read();
    expect(settled.mock.calls.map(([value]) => value.id)).toEqual(["legacy"]);
  });
});

describe("retry after download", () => {
  it("does not treat an unobserved completed attempt as the refused request", async () => {
    const old = job("old-asr", "completed", 1, ["asr"]);
    current = snapshot(1, [old], old);
    const error = vi.fn(), retry = vi.fn();
    let after!: ReturnType<typeof useAfterDownload>;
    function Component() { after = useAfterDownload(error); return null; }
    await act(async () => root.render(createElement(Component)));
    await act(async () => { after.caught(new ApiError("asr_downloading", "waiting", { ids: ["asr"] }), retry); });
    expect(retry).not.toHaveBeenCalled();
    expect(error).toHaveBeenCalledWith("waiting");
  });

  it("does not retry ASR after an unrelated download", async () => {
    const other = job("other", "completed", 1, ["other-model"]);
    current = snapshot(1, [other], other);
    const error = vi.fn(), retry = vi.fn();
    let after!: ReturnType<typeof useAfterDownload>;
    function Component() { after = useAfterDownload(error); return null; }
    await act(async () => root.render(createElement(Component)));
    await act(async () => { after.caught(new ApiError("asr_downloading", "still waiting", { ids: ["asr"] }), retry); });
    expect(retry).not.toHaveBeenCalled();
    expect(error).toHaveBeenCalledWith("still waiting");
  });

  it("does not retry a legacy request when active completed unrelated ids", async () => {
    current = { active: job("other", "completed", 1, ["other-model"]) } as unknown as SetupStatus;
    const error = vi.fn(), retry = vi.fn();
    let after!: ReturnType<typeof useAfterDownload>;
    function Component() { after = useAfterDownload(error); return null; }
    await act(async () => root.render(createElement(Component)));
    await act(async () => { after.caught(new ApiError("asr_downloading", "still waiting", { ids: ["asr"] }), retry); });
    expect(retry).not.toHaveBeenCalled();
    expect(error).toHaveBeenCalledWith("still waiting");
  });

  it("retries the matching observed attempt when another job becomes active", async () => {
    const asr = job("asr-job", "downloading", 1, ["asr"]);
    current = snapshot(1, [asr], asr);
    const error = vi.fn(), retry = vi.fn();
    let after!: ReturnType<typeof useAfterDownload>;
    function Component() { after = useAfterDownload(error); return null; }
    await act(async () => root.render(createElement(Component)));
    await act(async () => { after.caught(new ApiError("asr_downloading", "waiting", { ids: ["asr"] }), retry); });
    const done = job("asr-job", "completed", 1, ["asr"]), next = job("other", "downloading");
    current = snapshot(2, [done, next], next);
    await act(async () => { await vi.advanceTimersByTimeAsync(1000); });
    expect(retry).toHaveBeenCalledTimes(1);
    expect(error).not.toHaveBeenCalled();
  });

  it("uses the observed live identity when the attempt finishes before the refresh", async () => {
    const active = job("fast", "downloading", 1, ["asr"]);
    current = snapshot(1, [active], active);
    const error = vi.fn(), retry = vi.fn();
    let after!: ReturnType<typeof useAfterDownload>;
    function Component() { after = useAfterDownload(error); return null; }
    await act(async () => root.render(createElement(Component)));
    const done = job("fast", "completed", 1, ["asr"]), next = job("next", "downloading");
    current = snapshot(2, [done, next], next);
    await act(async () => { after.caught(new ApiError("asr_downloading", "waiting", { ids: ["asr"] }), retry); });
    expect(retry).toHaveBeenCalledTimes(1);
    expect(error).not.toHaveBeenCalled();
  });
});
