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
