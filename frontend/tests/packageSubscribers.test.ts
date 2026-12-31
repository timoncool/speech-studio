import "./support/initialLanguage";
import { afterEach, expect, it, vi } from "vitest";
import { api, BASE, WINDOW_ID, type QueueJob, type SetupStatus } from "../src/lib/api";
import { submitPackage, type Release } from "../src/lib/componentUpdates";
import { validateQueue } from "../src/lib/setupQueue";

const job: QueueJob = {
  id: "transfer", ids: ["unit"], status: "downloading", phase: "download", position: null,
  attempt: 3, downloaded: 20, total: 100, parts: [], speedBps: 1, waitingS: 0,
  startedAt: 1, updatedAt: 2, subscribers: 2, subscription: "joined",
};
const snapshot = { active: job, queue: { revision: 7, items: [job] }, components: [], packages: [] };

afterEach(() => { vi.unstubAllGlobals(); });

it("uses the readiness-only check on startup without fetching installation plans", async () => {
  const call = vi.fn().mockResolvedValueOnce(Response.json({ ready: false }));
  vi.stubGlobal("fetch", call);
  expect(await api.setupReadiness()).toEqual({ ready: false });
  expect(call.mock.calls.map(([url]) => url)).toEqual([BASE + "/setup/status?startup=1"]);
});

it("polls progress without a disk inventory but reloads installed files at completion", async () => {
  const seed = snapshot as unknown as SetupStatus;
  const advanced = { ...job, downloaded: 72 };
  const done = { ...job, status: "completed", downloaded: 100 };
  const call = vi.fn()
    .mockResolvedValueOnce(Response.json({ active: advanced, queue: { revision: 8, items: [advanced] } }))
    .mockResolvedValueOnce(Response.json({ active: done, queue: { revision: 9, items: [done] } }))
    .mockResolvedValueOnce(Response.json({ ...snapshot, ready: true, active: done, queue: { revision: 9, items: [done] } }));
  vi.stubGlobal("fetch", call);
  const progress = await api.setupStatus(seed);
  expect(progress.components).toBe(seed.components);
  expect(progress.active?.downloaded).toBe(72);
  expect((await api.setupStatus(progress)).ready).toBe(true);
  expect(call.mock.calls.map(([url]) => url)).toEqual([
    BASE + "/setup/status?progress=1", BASE + "/setup/status?progress=1", BASE + "/setup/status?summary=1",
  ]);
});

it("keeps pause and resume responsive when the full inventory cannot be loaded", async () => {
  const seed = snapshot as unknown as SetupStatus;
  const paused = { ...job, status: "paused" };
  const resumed = { ...job, attempt: 4 };
  const call = vi.fn()
    .mockResolvedValueOnce(Response.json({ active: paused, queue: { revision: 8, items: [paused] } }))
    .mockResolvedValueOnce(Response.json({ active: resumed, queue: { revision: 9, items: [paused, resumed] } }));
  vi.stubGlobal("fetch", call);
  const stopped = await api.setupStatus(seed);
  expect(stopped.active?.status).toBe("paused");
  const running = await api.setupStatus(stopped);
  expect(running.active?.status).toBe("downloading");
  expect(running.queue?.items.at(-1)?.attempt).toBe(4);
  expect(call.mock.calls.map(([url]) => url)).toEqual(Array(2).fill(BASE + "/setup/status?progress=1"));
});

it("checks window participation as a pair and requires active to agree", () => {
  validateQueue(snapshot as unknown as SetupStatus);
  for (const fields of [
    { subscribers: -1 }, { subscribers: 0 }, { subscribers: 1.5 }, { subscribers: undefined },
    { subscription: undefined }, { subscription: "viewer" }, { subscription: ["joined"] },
  ]) {
    expect(() => validateQueue({ active: null, queue: { revision: 8, items: [{ ...job, ...fields }] } } as unknown as SetupStatus))
      .toThrow("queue.items.subscription");
  }
  expect(() => validateQueue({ ...snapshot, active: { ...job, subscription: "paused" } } as unknown as SetupStatus))
    .toThrow("active");
});

it("marks status, addressed actions and both package paths once, outside selectors", async () => {
  const requests: unknown[] = [];
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    requests.push([url, new Headers(init.headers).get("x-speech-window"), init.body && JSON.parse(String(init.body))]);
    if (!init.body) return Response.json(snapshot);
    if (url.endsWith("/pick-folder")) return Response.json({ dir: "local" });
    if (url.endsWith("/setup/import")) return Response.json({ status: snapshot });
    return Response.json({ download: job });
  });
  const target = { unitId: "unit", releaseId: "release", variant: "cpu", digest: "a".repeat(64) };
  await api.setupStatus();
  await api.setupQueueAction(job, "pause");
  await api.setupQueueAction(job, "resume");
  for (const local of [false, true]) {
    await submitPackage({ row: target as Release, action: "install", local }, false, () => true);
  }
  expect(requests).toEqual([
    [BASE + "/setup/status?summary=1", WINDOW_ID, undefined],
    [BASE + "/setup/cancel", WINDOW_ID, { id: "transfer", attempt: 3, action: "pause" }],
    [BASE + "/setup/download", WINDOW_ID, { id: "transfer", attempt: 3, action: "resume" }],
    [BASE + "/setup/download", WINDOW_ID, { package: { ...target, action: "install", offline: false } }],
    [BASE + "/pick-folder", WINDOW_ID, {}],
    [BASE + "/setup/import", WINDOW_ID, { path: "local", package: { ...target, action: "install", offline: true } }],
  ]);
});
