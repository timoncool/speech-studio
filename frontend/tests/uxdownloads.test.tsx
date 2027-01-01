import "./support/initialLanguage";
import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import DownloadQueuePanel from "../src/components/setup/DownloadQueuePanel";
import { api, type QueueJob, type SetupStatus } from "../src/lib/api";
import i18n from "../src/lib/i18n";
import { fmtBytes } from "../src/lib/format";

const ids = Array.from({ length: 8 }, (_, index) => String(index));
const components = ids.map(id => ({ id, name: id + "component".repeat(40) }));
const active: QueueJob = {
  id: "file", attempt: 1, position: null, status: "downloading", ids,
  downloaded: 32, total: 0, phase: "waiting", speedBps: 0, waitingS: 5,
  parts: [{ id: "0", done: 20, total: 20 }, { id: "1", done: 12, total: 80 }],
  startedAt: 1, updatedAt: 2,
};

function snapshot(...items: QueueJob[]) {
  return { components, active: items[0], queue: { revision: 1, items } } as unknown as SetupStatus;
}

afterEach(() => { vi.restoreAllMocks(); });

const failure: QueueJob = {
  ...active, ids: ["1"], status: "failed", attempt: 3,
  errorCode: "network", error: "private server detail",
};

it("shows one reason outside diagnostics, retries once and moves focus past the completed row", async () => {
  const running: QueueJob = { ...active, ids: ["1"], attempt: 4, phase: "download" };
  const send = vi.spyOn(api, "setupQueueAction").mockResolvedValue({ download: running });
  const refresh = vi.fn(async () => snapshot(running));
  const panel = (job: QueueJob) => <main>
    <DownloadQueuePanel status={snapshot(job)} refresh={refresh} onResume={vi.fn()} />
    <button type="button">After</button>
  </main>;
  const { container, rerender } = await mount(panel(failure));
  const row = container.querySelector("li")!;
  const diagnostics = row.querySelector("details")!;
  expect(diagnostics.open).toBe(false);
  expect(diagnostics.textContent).toContain(i18n.t("queue84.attempt", { n: "3" }));
  const visible = row.cloneNode(true) as HTMLElement;
  visible.querySelector("details")!.remove();
  const reason = i18n.t("downloads.errNetwork");
  expect(visible.textContent!.split(reason)).toHaveLength(2);
  for (const raw of [failure.errorCode!, failure.error!]) {
    expect(diagnostics.textContent).toContain(raw);
    expect(visible.textContent!.replace(reason, "")).not.toContain(raw);
  }
  expect(visible.textContent).toContain(i18n.t("r34download.retry"));
  const retry = row.querySelector("button")!;
  expect(retry.getAttribute("aria-label")).toBe(i18n.t("url.retry") + ": " + components[1].name);
  await act(async () => { retry.focus(); retry.click(); retry.click(); });
  expect(send.mock.calls).toEqual([[failure, "retry"]]);
  expect(refresh).toHaveBeenCalledExactlyOnceWith(true);
  await rerender(panel(running));
  expect(container.textContent).not.toContain(reason);
  expect(container.textContent).not.toContain(i18n.t("r34download.retry"));
  expect(container.querySelector("details")).toBeNull();
  expect(container.textContent).toContain(i18n.t("downloads.phaseDownload"));
  const pause = container.querySelector("li button") as HTMLButtonElement;
  expect(pause.getAttribute("aria-label")).toBe(i18n.t("downloads.pause") + ": " + components[1].name);
  await act(async () => pause.focus());
  await rerender(panel({ ...running, status: "completed" }));
  expect(container.querySelector("li")).toBeNull();
  expect(document.activeElement).toBe(container.querySelector("main > button"));
  expect(send).toHaveBeenCalledOnce();
});

it("uses the same neutral reason for unknown and absent codes without exposing raw text", async () => {
  const panel = (errorCode: string | null) => <DownloadQueuePanel
    status={snapshot({ ...failure, errorCode })} refresh={vi.fn()} onResume={vi.fn()} />;
  const { container, rerender } = await mount(panel(null));
  const title = () => container.querySelector('[aria-live="polite"] span')!.textContent;
  const neutral = title();
  expect(neutral).toBeTruthy();
  expect(neutral).not.toBe(i18n.t("downloads.errNetwork"));
  await rerender(panel("unknown_local_code"));
  expect(title()).toBe(neutral);
  const diagnostics = container.querySelector("details")!;
  expect(diagnostics.open).toBe(false);
  expect(diagnostics.textContent).toContain("unknown_local_code");
  expect(container.querySelector('[aria-live="polite"]')!.textContent).not.toContain(failure.error);
});

it("does not offer a physical retry to viewers, former subscribers or shared participants", async () => {
  const send = vi.spyOn(api, "setupQueueAction");
  const resume = vi.fn();
  const jobs = (["other", "cancelled", "joined"] as const).map(subscription => ({
    ...failure, id: subscription, subscribers: 2, subscription,
  }));
  const { container } = await mount(<DownloadQueuePanel status={snapshot(...jobs)} refresh={vi.fn()} onResume={resume} />);
  expect(container.querySelectorAll("li")).toHaveLength(3);
  for (const row of container.querySelectorAll("li")) {
    expect(row.textContent).toContain(i18n.t("r34download.noRetry"));
    expect(row.textContent).not.toContain(i18n.t("r34download.retry"));
    expect(row.querySelector("button")).toBeNull();
  }
  expect(send).not.toHaveBeenCalled();
  expect(resume).not.toHaveBeenCalled();
});

it("offers only subscription resume while another window keeps downloading", async () => {
  const job: QueueJob = { ...active, ids: ["1"], subscribers: 1, subscription: "paused", total: 100 };
  const send = vi.spyOn(api, "setupQueueAction").mockResolvedValue({ download: job });
  const { container } = await mount(<DownloadQueuePanel status={snapshot(job)} refresh={vi.fn()} onResume={vi.fn()} />);
  expect(container.textContent).toContain(i18n.t("packageSubscribers.paused"));
  expect(container.textContent).toContain(i18n.t("packageSubscribers.other"));
  expect(container.textContent).not.toContain(i18n.t("r34download.retry"));
  expect(container.querySelector("details")).toBeNull();
  expect(container.querySelector('[role="progressbar"]')?.getAttribute("aria-valuenow")).toBe("32");
  const buttons = container.querySelectorAll("button");
  expect(buttons).toHaveLength(1);
  expect(buttons[0].getAttribute("aria-label")).toBe(i18n.t("packageSubscribers.resume") + ": " + components[1].name);
  await act(async () => buttons[0].click());
  expect(send.mock.calls).toEqual([[job, "resume"]]);
});

it("never retries a legacy requirement by component ID", async () => {
  const status = snapshot();
  delete status.queue;
  status.active = { ...failure, requirement: "voice", errorCode: "requirement_changed" };
  const resume = vi.fn();
  const requirement = vi.fn();
  const panel = (handler?: (key: string) => void) => <DownloadQueuePanel status={status}
    refresh={vi.fn()} onResume={resume} onResumeRequirement={handler} />;
  const { container, rerender } = await mount(panel());
  expect(container.textContent).toContain(i18n.t("synthesisSetup.changed"));
  expect(container.textContent).toContain(i18n.t("synthesisSetup.resume"));
  expect(container.textContent).not.toContain(i18n.t("r34download.retry"));
  expect(container.querySelector("button")).toBeNull();
  await rerender(panel(requirement));
  await act(async () => container.querySelector("button")!.click());
  expect(requirement.mock.calls).toEqual([["voice"]]);
  expect(resume).not.toHaveBeenCalled();
});

it("shows the partial component, discloses seven long names and waits for a real total", async () => {
  const panel = (job: QueueJob) =>
    <DownloadQueuePanel status={snapshot(job)} refresh={vi.fn()} onResume={vi.fn()} />;
  const { container, rerender } = await mount(panel(active));
  const details = container.querySelector("details")!;
  expect(details.open).toBe(false);
  expect(details.previousElementSibling?.textContent).toBe(components[1].name);
  expect(details.querySelector("summary")?.textContent).toBe(i18n.t("uxdownloads.more", { n: "7" }));
  expect(details.textContent).toContain(components[7].name);
  expect(container.textContent).toContain(fmtBytes(32));
  expect(container.textContent).toContain(i18n.t("queue84.unknown"));
  expect(container.textContent).toContain(i18n.t("downloads.phaseWaiting"));
  expect(container.querySelector('[role="progressbar"]')).toBeNull();
  details.open = true;
  await rerender(panel({ ...active, phase: "download", total: 100 }));
  expect(container.querySelector("details")?.open).toBe(true);
  expect(container.querySelector('[role="progressbar"]')?.getAttribute("aria-valuenow")).toBe("32");
});

it("expands a long queue and retries only the failed attempt once, with diagnostics closed", async () => {
  const failed: QueueJob = { ...active, id: "broken", ids: ["2"], status: "failed", attempt: 3,
    errorCode: "hash_mismatch", error: "SHA-256: mismatch" };
  const waiting: QueueJob[] = ids.slice(2).map((id, index) => ({
    ...active, id, ids: [id], status: "queued", position: index + 1,
  }));
  const status = snapshot({ ...active, ids: ["1"] }, failed, ...waiting);
  const send = vi.spyOn(api, "setupQueueAction").mockResolvedValue({ download: active });
  const refresh = vi.fn(async () => status);
  const { container } = await mount(<DownloadQueuePanel status={status} refresh={refresh} onResume={vi.fn()} />);
  expect(container.querySelectorAll("li")).toHaveLength(1);
  const more = container.querySelector<HTMLButtonElement>('[aria-expanded="false"]')!;
  await act(async () => more.click());
  expect(container.querySelectorAll("li")).toHaveLength(8);
  const row = container.querySelector('[data-job-id="broken"]')!;
  expect(row.textContent).toContain(i18n.t("downloads.errHash"));
  expect(row.querySelector("details")?.open).toBe(false);
  expect(row.querySelector("details")?.textContent).toContain(failed.error);
  const retry = row.querySelector("button")!;
  expect(retry.textContent).toBe(i18n.t("url.retry"));
  await act(async () => { retry.click(); retry.click(); });
  expect(send.mock.calls).toEqual([[failed, "retry"]]);
  expect(refresh.mock.calls).toHaveLength(1);
});

it("refreshes an unavailable status without replaying pause and resumes the paused job", async () => {
  const paused: QueueJob = { ...active, status: "paused" };
  const refresh = vi.fn(async () => snapshot(paused)).mockRejectedValueOnce(new Error("offline"));
  const send = vi.spyOn(api, "setupQueueAction").mockResolvedValue({ download: paused });
  const panel = (job: QueueJob) =>
    <DownloadQueuePanel status={snapshot(job)} refresh={refresh} onResume={vi.fn()} />;
  const { container, rerender } = await mount(panel(active));
  const pause = container.querySelector("button")!;
  await act(async () => { pause.click(); pause.click(); });
  expect(pause.disabled).toBe(true);
  expect(container.querySelector('[role="alert"]')?.textContent).toContain(i18n.t("uxdownloads.offline"));
  expect(container.textContent).not.toContain(i18n.t("downloads.errNetwork"));
  const read = container.querySelector<HTMLButtonElement>('[role="alert"] button')!;
  await act(async () => { read.click(); read.click(); });
  expect(refresh.mock.calls).toHaveLength(2);
  expect(send.mock.calls).toEqual([[active, "pause"]]);
  await rerender(panel(paused));
  expect(container.querySelector('[role="alert"]')).toBeNull();
  const resume = container.querySelector("button")!;
  expect(resume.textContent).toBe(i18n.t("downloads.resume"));
  await act(async () => resume.click());
  expect(send.mock.calls).toEqual([[active, "pause"], [paused, "resume"]]);
});

it("resumes a legacy requirement once without starting an ID download", async () => {
  const status = snapshot();
  delete status.queue;
  status.active = { ...active, status: "interrupted", requirement: "voice" };
  const resume = vi.fn();
  const requirement = vi.fn();
  const { container } = await mount(<DownloadQueuePanel status={status} refresh={vi.fn()}
    onResume={resume} onResumeRequirement={requirement} />);
  const button = container.querySelector("button")!;
  await act(async () => { button.click(); button.click(); });
  expect(requirement.mock.calls).toEqual([["voice"]]);
  expect(resume).not.toHaveBeenCalled();
});
