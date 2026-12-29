import "./support/initialLanguage";
import { act, createElement } from "react";
import { expect, it, vi, onTestFinished } from "vitest";
import { mount } from "./support/mounted";
import ModelsSection from "../src/components/setup/ModelsSection";
import { BASE, type QueueJob } from "../src/lib/api";
import i18n from "../src/lib/i18n";
import { SETTINGS_CHANGED } from "../src/lib/mcpBridge";
import { fmtBytes } from "../src/lib/format";

it("repairs only the outdated Drama library through the queue and checks the server after rollback", async () => {
  const repairId = "runtime-only";
  const runtime = {
    state: "outdated", currentVersion: "1.2", expectedVersion: "1.3", reason: null,
    canRepair: true, repairId, ruIpa: false, zhPinyin: false,
  };
  const drama = { id: "drama3", name: "Drama", installed: true, fitsVram: false, delivery: "download",
    missing: [], size: 9000000000, bytesOnDisk: 9000000000, dramaRuntime: runtime };
  const job: QueueJob = {
    id: "work", attempt: 1, ids: [repairId], status: "queued", position: 1, phase: "",
    total: 3000000, downloaded: 0, speedBps: 0, waitingS: 0, startedAt: 1, updatedAt: 1, parts: [],
  };
  const queue = { revision: 20, items: [] as QueueJob[] };
  const status = { components: [drama, { id: repairId, size: job.total, name: "Library" }],
    gpu: { cards: [] }, active: null, queue };
  const posts: unknown[] = [];
  const fetchMock = vi.spyOn(globalThis, "fetch").mockImplementation(async (url, init) => {
    const path = String(url).slice(BASE.length);
    if (init?.method === "POST") {
      posts.push([path, JSON.parse(String(init.body))]);
      if (path === "/setup/browse") return Response.json({ picked: true, errors: ["bad digest"], status });
      if (path === "/setup/cancel") job.status = "cancelled";
      else if (job.status === "failed") {
        job.attempt++;
        job.status = "downloading";
        job.phase = "verify";
      }
      job.position = job.status === "queued" ? 1 : null;
      queue.items = [job];
      queue.revision++;
      return Response.json({ download: job });
    }
    if (path === "/setup/status") return Response.json(status);
    return Response.json({ selection: { drama_vram_gb: "8" } });
  });
  onTestFinished(() => { fetchMock.mockRestore(); });
  const refresh = () => act(async () => { window.dispatchEvent(new Event(SETTINGS_CHANGED)); });
  const open = () => mount(createElement(ModelsSection, { focus: "drama3" }));
  let view = await open();
  const card = () => view.container.querySelector<HTMLElement>('[data-model="drama3"]')!;
  const button = (label: string) => {
    const found = Array.from(view.container.querySelectorAll("button")).find(b => b.textContent === label);
    expect(found, label).toBeDefined();
    return found!;
  };
  const repair = () => button(i18n.t("dramaDll.repair"));
  expect(card().textContent).toContain("1.2");
  expect(card().textContent).toContain("1.3");
  expect(repair().parentElement!.textContent).toContain(fmtBytes(job.total));
  await act(async () => { button(i18n.t("dramaDll.import")).click(); });
  expect(view.container.textContent).toContain("bad digest");
  expect(posts).toEqual([["/setup/browse", { id: repairId }]]);
  await act(async () => { repair().click(); repair().click(); });
  expect(posts.slice(1)).toEqual([["/setup/download", { ids: [repairId] }]]);
  await view.unmount();
  view = await open();
  expect(document.activeElement).toBe(card());
  expect(view.container.querySelector<HTMLSelectElement>("#drama-vram")!.value).toBe("8");
  await act(async () => { button(i18n.t("queue84.remove")).click(); });
  expect(posts[2]).toEqual(["/setup/cancel", { id: job.id, attempt: 1, action: "cancel" }]);
  expect(card().textContent).toContain(i18n.t("url.cancelled"));
  runtime.state = "busy";
  await refresh();
  expect(card().textContent).toContain(i18n.t("dramaDll.busy"));
  expect(card().textContent).not.toContain(i18n.t("dramaDll.repair"));
  runtime.state = "outdated";
  job.status = "failed";
  job.error = "rollback";
  queue.items.push({ ...job, id: "other", ids: ["other"], attempt: 8, status: "completed" });
  await refresh();
  expect(card().textContent).toContain("rollback");
  expect(card().textContent).toContain("1.2");
  await act(async () => { button(i18n.t("url.retry")).click(); });
  expect(posts.slice(3)).toEqual([["/setup/download", { id: job.id, attempt: 1, action: "retry" }]]);
  expect(view.container.textContent).toContain(i18n.t("downloads.phaseVerify"));
  queue.revision--;
  runtime.state = "confirmed";
  job.status = "completed";
  await refresh();
  expect(card().textContent).not.toContain(i18n.t("dramaDll.confirmed"));
  queue.revision += 2;
  runtime.state = "outdated";
  await refresh();
  expect(card().textContent).not.toContain(i18n.t("dramaDll.confirmed"));
  runtime.state = "confirmed";
  runtime.currentVersion = "1.3";
  await refresh();
  expect(card().textContent).toContain(i18n.t("dramaDll.confirmed"));
  expect(posts).toHaveLength(4);
});
