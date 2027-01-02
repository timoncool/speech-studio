import { act, useRef } from "react";
import { afterEach, beforeEach, expect, it, onTestFinished, vi } from "vitest";
import { mount } from "./support/mounted";
import ModelsSection from "../src/components/setup/ModelsSection";
import FirstRun from "../src/components/setup/FirstRun";
import DownloadQueuePanel from "../src/components/setup/DownloadQueuePanel";
import { api, BASE, type DownloadJob, type QueueJob, type SetupStatus } from "../src/lib/api";
import { MAT3 } from "../src/lib/speech";
import i18n from "../src/lib/i18n";
import { fmtBytes } from "../src/lib/format";
import { setUiScale } from "../src/lib/uiScale";
import { useEscapeLayer } from "../src/lib/escape";
import { useStore } from "../src/store";

const previousLanguage = vi.hoisted(() => {
  const previous = localStorage.getItem("lang");
  vi.stubGlobal("fetch", vi.fn(async () => new Response("{}")));
  localStorage.setItem("lang", "fr");
  return previous;
});
vi.mock("motion/react", () => ({
  motion: { div: ({ children }: React.PropsWithChildren) => <div>{children}</div> },
}));
vi.mock("../src/components/setup/HiggsModel", () => ({ default: () => null }));
vi.mock("../src/components/LlmProviders", () => ({ default: () => null }));
vi.mock("../src/components/setup/PresetsSection", () => ({ default: () => null }));
vi.mock("../src/components/cloud/CloudKeyTabs", () => ({ default: () => null }));
vi.mock("../src/components/ModelsFolder", () => ({ default: () => null }));
vi.mock("../src/components/GpuNotice", () => ({ default: () => null }));
vi.mock("../src/components/settings/PrivacySection", () => ({ HubPrivacyChoices: () => null }));
vi.mock("../src/lib/useSetupStatus", () => ({
  cachedStatus: () => null,
  useSetupStatus: (callback: typeof settle) => {
    settle = callback;
    return { status, error: null, refresh, downloading: status.active?.status === "downloading" };
  },
}));

const q8 = "qwen3-tts-q8_0";
const a: QueueJob = { id: "A", attempt: 1, position: null, status: "downloading", ids: ["audio8"],
  downloaded: 20, total: 100, parts: [], phase: "verify", speedBps: 0, waitingS: 0, startedAt: 1, updatedAt: 2 };
const b: QueueJob = { ...a, id: "B", ids: [q8], status: "queued", position: 1 };
const c: QueueJob = { ...b, id: "C", ids: ["ruaccent"], position: 2 };
let status: SetupStatus;
let settle: (job: DownloadJob, snapshot: SetupStatus) => void;
const refresh = vi.fn(async () => status);
const zoom = document.documentElement.style.zoom;
const scale = localStorage.getItem("speech-studio:uiScale");

const unavailable = "MAT package missing";
function catalogueReads(engineCount: number, voxCount: number) {
  const engines = BASE + "/engines";
  const vox = BASE + "/voices/voxcpm/status";
  const requests: string[] = [];
  let reads = 0;
  vi.stubGlobal("fetch", async (input: string, init: RequestInit = {}) => {
    const method = init.method ?? "GET";
    if (method !== "GET" || init.body !== undefined || (input !== engines && input !== vox)) {
      requests.push(method + " " + input + " unexpected");
      throw new Error("Unexpected request: " + input);
    }
    requests.push(input);
    if (input === vox) return Response.json({ profiles: [], devices: [], datasets: [] });
    reads++;
    return Response.json({ engines: [{
      id: MAT3, unavailable: reads === 1 ? unavailable : null, languages: ["ru"],
      clone: "timbre", streaming: true, presets: [], seed_modes: ["fixed"],
    }] });
  });
  onTestFinished(() => {
    expect(requests.sort()).toEqual([...Array(engineCount).fill(engines), ...Array(voxCount).fill(vox)].sort());
  });
}

beforeEach(() => {
  refresh.mockClear();
  status = {
    active: a, ready: false, queue: { revision: 1, items: [a] }, freeBytes: 97000,
    gpu: { cards: [], cudaBuild: true },
    components: ["audio8", "qwen3-tts", q8, "ruaccent", "gemma", "gemma-q5_0", MAT3].map(id => ({
      id, name: id, delivery: "download", requirement: "optional", installed: id === "qwen3-tts",
      fitsVram: id !== "gemma-q5_0", size: id === q8 ? 16000 : 9000, bytesOnDisk: 3000, spaceNeeded: 18000, vram: 32000,
    })),
  } as unknown as SetupStatus;
  vi.spyOn(api, "capabilities").mockResolvedValue({ selection: { qwen_tts_quant: "Q4_K_M" } } as unknown as Awaited<ReturnType<typeof api.capabilities>>);
  vi.spyOn(api, "selectModel").mockResolvedValue({});
  vi.spyOn(api, "setupDownload").mockResolvedValue({ download: b });
  vi.spyOn(api, "setupRequirement").mockResolvedValue({ download: b });
  vi.spyOn(api, "setupQueueAction").mockResolvedValue({ download: a });
  vi.spyOn(api, "setupCancel").mockResolvedValue({ paused: true });
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  document.documentElement.style.zoom = zoom;
  if (previousLanguage === null) localStorage.removeItem("lang");
  else localStorage.setItem("lang", previousLanguage);
  if (scale === null) localStorage.removeItem("speech-studio:uiScale");
  else localStorage.setItem("speech-studio:uiScale", scale);
});

async function selectModelsTab(container: HTMLElement, label: string) {
  const target = Array.from(container.querySelectorAll<HTMLButtonElement>('[role="tab"]'))
    .find(button => button.textContent === label)!;
  await act(async () => target.click());
  expect(target.getAttribute("aria-selected")).toBe("true");
}

it("keeps Qwen selection and focus through zoom, resize, Escape and confirmation", async () => {
  catalogueReads(2, 1);
  const { container, rerender } = await mount(<ModelsSection />);
  const mat = Array.from(container.querySelectorAll("h4"))
    .find(heading => heading.textContent === i18n.t("mat3.title"))!.closest("section")!;
  expect(mat.querySelector('[role="status"]')?.textContent).toBe(unavailable);
  const select = container.querySelector<HTMLSelectElement>('[data-model="qwen3-tts"] select')!;
  expect(select.disabled).toBe(false);
  expect(select.getAttribute("aria-label")).toContain("Qwen");
  const choose = async (id: string) => act(async () => {
    select.value = id;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(select.previousElementSibling!.textContent).toContain(fmtBytes(9000));
  select.focus();
  await choose(q8);
  const sizes = [[1440,900,100],[375,812,100],[375,812,150],[1440,900,150],[1440,900,100]];
  for (const [width, height, percent] of sizes) {
    if (innerWidth !== width) {
      vi.stubGlobal("innerWidth", width);
      vi.stubGlobal("innerHeight", height);
      window.dispatchEvent(new Event("resize"));
    }
    setUiScale(percent);
    status = { ...status };
    await rerender(<ModelsSection />);
    expect(document.activeElement).toBe(select);
    expect(select.value).toBe(q8);
    expect(select.previousElementSibling!.textContent).toContain(fmtBytes(16000));
  }
  expect(api.selectModel).not.toHaveBeenCalled();
  expect(api.setupQueueAction).not.toHaveBeenCalled();
  const open = container.querySelector<HTMLButtonElement>(`[data-model="${q8}"] button[aria-label*="${q8}"]:last-child`)!;
  open.focus();
  await act(async () => open.click());
  const dialog = () => container.querySelector('[role="alertdialog"]')!;
  for (const value of [q8, ...[13000,18000,97000,32000].map(n => fmtBytes(n))]) expect(dialog().textContent).toContain(value);
  await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
  expect(document.activeElement).toBe(open);
  expect(api.setupDownload).not.toHaveBeenCalled();
  await act(async () => open.click());
  const confirm = dialog().querySelector<HTMLButtonElement>("button:last-child")!;
  await act(async () => { confirm.click(); confirm.click(); });
  expect(vi.mocked(api.setupDownload).mock.calls).toEqual([[[q8]]]);
  expect(api.setupRequirement).not.toHaveBeenCalled();
  await choose("qwen3-tts");
  expect(vi.mocked(api.selectModel).mock.calls).toEqual([["qwen3-tts"]]);
  expect(mat.isConnected).toBe(true);
  expect(mat.querySelector('[role="status"]')).toBeNull();
  await selectModelsTab(container, i18n.t("settings.roleMt"));
  expect(container.querySelector<HTMLOptionElement>('option[value="gemma-q5_0"]')!.disabled).toBe(true);
  for (const [width, height, percent] of sizes) {
    vi.stubGlobal("innerWidth", width);
    vi.stubGlobal("innerHeight", height);
    window.dispatchEvent(new Event("resize"));
    setUiScale(percent);
    await rerender(<ModelsSection />);
    expect(container.querySelector<HTMLSelectElement>('[data-model="gemma"] select')!.value).toBe("gemma");
  }
});

it("blocks confirmation when free space drops and restores focus on cancel", async () => {
  catalogueReads(1, 1);
  const { container, rerender } = await mount(<ModelsSection />);
  await selectModelsTab(container, i18n.t("settings.roleText"));
  const open = action(container, i18n.t("queue84.add"), "ruaccent");
  await act(async () => open.click());
  status = { ...status, freeBytes: 1 };
  await rerender(<ModelsSection />);
  const buttons = container.querySelectorAll<HTMLButtonElement>('[role="alertdialog"] button');
  expect(buttons[1].disabled).toBe(true);
  await act(async () => { buttons[1].click(); buttons[0].click(); });
  expect(api.setupDownload).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(open);
});

it("stops the current download without deleting files", async () => {
  catalogueReads(1, 1);
  const remove = vi.spyOn(api, "setupRemove");
  const { container } = await mount(<ModelsSection />);
  await act(async () => action(container, i18n.t("queue84.stop"), "audio8").click());
  expect(vi.mocked(api.setupQueueAction).mock.calls).toEqual([[a, "cancel"]]);
  expect(remove).not.toHaveBeenCalled();
});

function action(container: HTMLElement, label: string, id: string) {
  const button = container.querySelector<HTMLButtonElement>(`button[aria-label="${label}: ${id}"]`);
  if (!button) throw new Error(label + ": " + id);
  return button;
}

it("refreshes window participation without replacing the physical attempt or its progress", async () => {
  const joined: QueueJob = { ...a, subscribers: 2, subscription: "joined" };
  const paused: QueueJob = { ...joined, subscribers: 1, subscription: "paused", downloaded: 43 };
  const panel = (revision: number, job: QueueJob) => {
    status = { ...status, active: job, queue: { revision, items: [job] } };
    return <DownloadQueuePanel status={status} refresh={refresh} onResume={vi.fn()} />;
  };
  const { container, rerender } = await mount(panel(1, joined));
  expect(container.textContent).toContain(i18n.t("packageSubscribers.count", { n: "2" }));
  const pause = action(container, i18n.t("packageSubscribers.pause"), "audio8");
  await act(async () => { pause.click(); pause.click(); });
  await rerender(panel(2, paused));
  expect(container.textContent).toContain(i18n.t("packageSubscribers.paused"));
  expect(container.textContent).toContain(i18n.t("packageSubscribers.other"));
  expect(container.querySelector('[role="progressbar"]')?.getAttribute("aria-valuenow")).toBe("43");
  expect(container.querySelectorAll("button")).toHaveLength(1);
  await act(async () => action(container, i18n.t("packageSubscribers.resume"), "audio8").click());
  await rerender(panel(3, joined));
  await act(async () => action(container, i18n.t("packageSubscribers.cancel"), "audio8").click());
  await rerender(panel(4, { ...paused, subscription: "cancelled" }));
  expect(container.textContent).toContain(i18n.t("packageSubscribers.cancelled"));
  expect(container.querySelector("button")).toBeNull();
  expect(container.querySelector('[role="progressbar"]')).not.toBeNull();
  expect(refresh).toHaveBeenCalledTimes(3);
  expect(refresh).toHaveBeenCalledWith(true);
  expect(vi.mocked(api.setupQueueAction).mock.calls).toEqual([[joined, "pause"], [paused, "resume"], [joined, "cancel"]]);
});

it("protects other windows and only offers cancellation in the queue", async () => {
  const viewer: QueueJob = { ...a, subscribers: 2, subscription: "other" };
  const queued: QueueJob = { ...b, subscribers: 2, subscription: "joined" };
  status = { ...status, active: viewer, queue: { revision: 1, items: [viewer, queued] } };
  const { container, rerender } = await mount(<DownloadQueuePanel status={status} refresh={refresh} onResume={vi.fn()} />);
  expect(container.querySelectorAll("button")).toHaveLength(1);
  await act(async () => action(container, i18n.t("packageSubscribers.cancel"), q8).click());
  const single = { ...viewer, subscribers: 1 };
  status = { ...status, active: single, queue: { revision: 2, items: [single, { ...queued, subscription: "cancelled" }] } };
  await rerender(<DownloadQueuePanel status={status} refresh={refresh} onResume={vi.fn()} />);
  expect(container.querySelectorAll("li")[1].querySelector("button")).toBeNull();
  await act(async () => action(container, i18n.t("downloads.pause"), "audio8").click());
  expect(vi.mocked(api.setupQueueAction).mock.calls).toEqual([[queued, "cancel"], [single, "pause"]]);
});

it("orders A/B/C, removes only B and restores C without replay", async () => {
  catalogueReads(3, 3);
  status.queue!.items = [a, b, c];
  const { container, rerender, unmount } = await mount(<ModelsSection />);
  const panel = container.querySelector("section[tabindex]")!;
  const rows = panel.querySelectorAll("li");
  expect(rows).toHaveLength(3);
  [a,b,c].forEach((job, index) => expect(rows[index].textContent).toContain(job.ids[0]));
  expect(rows[2].textContent).toContain(i18n.t("queue84.position", { n: "2" }));
  expect(panel.querySelector('[role="progressbar"]')?.getAttribute("aria-valuenow")).toBe("20");
  await selectModelsTab(container, i18n.t("settings.roleText"));
  expect(action(container, i18n.t("queue84.add"), "ruaccent").disabled).toBe(true);
  const remove = action(container, i18n.t("queue84.remove"), q8);
  await act(async () => { remove.click(); remove.click(); });
  expect(vi.mocked(api.setupQueueAction).mock.calls).toEqual([[b, "cancel"]]);
  status.queue!.items = [a, { ...b, status: "cancelled", position: null }, { ...c, position: 1 }];
  await rerender(<ModelsSection />);
  expect(document.activeElement).toBe(panel);
  await selectModelsTab(container, i18n.t("settings.roleTts"));
  await unmount();
  const reopened = await mount(<ModelsSection />);
  expect(reopened.container.querySelectorAll("section[tabindex] li")).toHaveLength(2);
  expect(api.setupQueueAction).toHaveBeenCalledTimes(1);
  expect(api.setupDownload).not.toHaveBeenCalled();
});

it("queues independent downloads from settings while A runs and keeps C after cancelling B", async () => {
  catalogueReads(2, 4);
  status.queue!.items = [a];
  const { container, rerender, unmount } = await mount(<ModelsSection />);

  const variant = container.querySelector<HTMLSelectElement>('[data-model="qwen3-tts"] select')!;
  await act(async () => {
    variant.value = q8;
    variant.dispatchEvent(new Event("change", { bubbles: true }));
  });
  const installB = action(container, i18n.t("queue84.add"), q8);
  expect(installB.disabled).toBe(false);
  await act(async () => installB.click());
  const confirmB = container.querySelector<HTMLButtonElement>('[role="alertdialog"] button:last-child')!;
  vi.mocked(api.setupDownload).mockImplementationOnce(async () => {
    status = { ...status, queue: { revision: 2, items: [a, b] } };
    return { download: b };
  });
  await act(async () => confirmB.click());

  const queuedB = action(container, i18n.t("queue84.add"), q8);
  expect(queuedB.disabled).toBe(true);
  await selectModelsTab(container, i18n.t("settings.roleText"));
  const installC = action(container, i18n.t("queue84.add"), "ruaccent");
  expect(installC.disabled).toBe(false);
  await act(async () => installC.click());
  const confirmC = container.querySelector<HTMLButtonElement>('[role="alertdialog"] button:last-child')!;
  vi.mocked(api.setupDownload).mockImplementationOnce(async () => {
    status = { ...status, queue: { revision: 3, items: [a, b, c] } };
    return { download: c };
  });
  await act(async () => confirmC.click());
  expect(vi.mocked(api.setupDownload).mock.calls).toEqual([[[q8]], [["ruaccent"]]]);
  expect(status.queue?.items.map(job => job.id)).toEqual(["A", "B", "C"]);
  await selectModelsTab(container, i18n.t("settings.roleTts"));

  await act(async () => action(container, i18n.t("queue84.remove"), q8).click());
  expect(api.setupQueueAction).toHaveBeenCalledWith(b, "cancel");
  status = { ...status, queue: { revision: 4, items: [a, { ...b, status: "cancelled", position: null }, c] } };
  await rerender(<ModelsSection />);
  expect(container.querySelectorAll("section[tabindex] li")).toHaveLength(2);
  expect(container.textContent).toContain("audio8");
  expect(container.textContent).toContain("ruaccent");
  await unmount();
});

it("refreshes stale pause and targets resume and retry by attempt", async () => {
  catalogueReads(1, 3);
  const { container, rerender } = await mount(<ModelsSection />);
  vi.mocked(api.setupQueueAction).mockRejectedValueOnce(new Error("stale attempt"));
  await act(async () => action(container, i18n.t("downloads.pause"), "audio8").click());
  expect(refresh).toHaveBeenCalledOnce();
  expect(container.querySelector('[role="alert"]')?.textContent).toContain("stale attempt");
  const paused: QueueJob = { ...a, status: "paused" };
  const failed: QueueJob = { ...a, status: "failed", attempt: 2, total: 0, errorCode: "network", requirement: "supertonic" };
  status.active = paused;
  status.queue!.items = [paused];
  await rerender(<ModelsSection />);
  await act(async () => action(container, i18n.t("downloads.resume"), "audio8").click());
  status.active = failed;
  status.queue!.items = [paused, failed];
  await rerender(<ModelsSection />);
  expect(container.textContent).toContain(i18n.t("downloads.errNetwork"));
  expect(container.textContent).not.toContain("NaN");
  await act(async () => action(container, i18n.t("url.retry"), "supertonic · audio8").click());
  expect(vi.mocked(api.setupQueueAction).mock.calls).toEqual([[a,"pause"], [paused,"resume"], [failed,"retry"]]);
  expect(api.setupDownload).not.toHaveBeenCalled();
});

it("adds B then C on first run without declaring readiness", async () => {
  const fetch = vi.fn<typeof globalThis.fetch>(async () => Response.json({ ok: true }));
  vi.stubGlobal("fetch", fetch);
  const stage = vi.spyOn(useStore.getState(), "setStage");
  const { container, rerender } = await mount(<FirstRun />);
  const choice = Array.from(container.querySelectorAll<HTMLInputElement>('input[type="radio"]')).find(input => input.parentElement!.textContent!.includes(q8))!;
  expect(choice.disabled).toBe(false);
  await act(async () => choice.click());
  const submit = Array.from(container.querySelectorAll("button")).find(button => button.textContent.includes(i18n.t("queue84.add")) && !button.hasAttribute("aria-label"))!;
  await act(async () => { submit.click(); submit.click(); });
  status.queue!.items = [a,b];
  await rerender(<FirstRun />);
  expect(choice.disabled).toBe(true);
  await act(async () => action(container, i18n.t("queue84.add"), "ruaccent").click());
  expect(vi.mocked(api.setupDownload).mock.calls).toEqual([[[q8]], [["ruaccent"]]]);
  expect(fetch).not.toHaveBeenCalled();
  await act(async () => settle({ ...a, status: "completed" }, status));
  expect(fetch).toHaveBeenCalledExactlyOnceWith(BASE + "/journal", expect.objectContaining({
    method: "POST",
    body: JSON.stringify({ source: "studio", tone: "done", text: i18n.t("setup.owed", { list: "" }).trim() }),
  }));
  expect(stage).not.toHaveBeenCalled();
});

function SettingsDialog({ resume }: { resume: (ids: string[]) => void }) {
  const dialog = useRef<HTMLDivElement>(null);
  useEscapeLayer(vi.fn(), true, true, dialog);
  return <div role="dialog" ref={dialog}>
    <button type="button">Before</button>
    <DownloadQueuePanel status={status} refresh={refresh} onResume={resume} />
    <button type="button">After</button>
  </div>;
}

async function tab() {
  const event = new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true });
  await act(async () => { document.activeElement!.dispatchEvent(event); });
  expect(event.defaultPrevented).toBe(true);
}

it("follows a queued action through polling, completion and removal without stealing outside focus", async () => {
  const resume = vi.fn();
  status.queue!.items = [a, b];
  const { container, rerender } = await mount(<SettingsDialog resume={resume} />);
  const before = container.querySelector("button")!;
  const after = container.querySelector('[role="dialog"] > button:last-child')!;
  before.focus();
  await tab();
  await tab();
  await tab();
  await tab();
  expect(document.activeElement).toBe(action(container, i18n.t("queue84.remove"), q8));
  const paused: QueueJob = { ...a, status: "paused" };
  const running: QueueJob = { ...b, status: "downloading", position: null };
  status = { ...status, active: running, queue: { revision: 2, items: [paused, running] } };
  await rerender(<SettingsDialog resume={resume} />);
  expect(document.activeElement).toBe(action(container, i18n.t("downloads.pause"), q8));
  await tab();
  expect(document.activeElement).toBe(action(container, i18n.t("queue84.stop"), q8));
  status = { ...status, active: null, queue: { revision: 3, items: [paused] } };
  await rerender(<SettingsDialog resume={resume} />);
  expect(document.activeElement).toBe(action(container, i18n.t("downloads.resume"), "audio8"));
  status = { ...status, active: a, queue: { revision: 4, items: [a] } };
  await rerender(<SettingsDialog resume={resume} />);
  expect(document.activeElement).toBe(action(container, i18n.t("downloads.pause"), "audio8"));
  status = { ...status, active: null, queue: { revision: 5, items: [{ ...a, status: "completed" }] } };
  await rerender(<SettingsDialog resume={resume} />);
  expect(document.activeElement).toBe(after);
  expect(container.querySelector("section")).toBeNull();
  await tab();
  expect(document.activeElement).toBe(before);
  status = { ...status, active: a, queue: { revision: 6, items: [a] } };
  await rerender(<SettingsDialog resume={resume} />);
  expect(document.activeElement).toBe(before);
  await tab();
  await tab();
  expect(document.activeElement).toBe(action(container, i18n.t("downloads.pause"), "audio8"));
  await tab();
  await tab();
  expect(document.activeElement).toBe(after);
  status = { ...status, active: null, queue: { revision: 7, items: [] } };
  await rerender(<SettingsDialog resume={resume} />);
  expect(document.activeElement).toBe(after);
  expect(container.querySelector("section")).toBeNull();
  expect(api.setupQueueAction).not.toHaveBeenCalled();
  expect(resume).not.toHaveBeenCalled();
});

it("tabs to retry and replacement actions, then past the queue after final cancellation", async () => {
  const name = "audio8".repeat(100);
  const detail = "https://example.invalid/" + "segment".repeat(100);
  status.components[0].name = name;
  const failed: QueueJob = { ...a, status: "failed", errorCode: "network", error: detail };
  status.queue!.items = [failed];
  status.active = failed;
  const retryError = "retry:" + detail;
  vi.mocked(api.setupQueueAction).mockRejectedValueOnce(new Error(retryError));
  const resume = vi.fn();
  const { container, rerender } = await mount(<SettingsDialog resume={resume} />);
  const panel = container.querySelector("section")!;
  expect(panel.textContent).toContain(detail);
  const retry = action(panel, i18n.t("url.retry"), name);
  container.querySelector("button")!.focus();
  await tab();
  expect(document.activeElement).toBe(panel);
  await tab();
  expect(document.activeElement).toBe(retry);
  await act(async () => retry.click());
  expect(panel.querySelector('[role="alert"]')?.textContent).toContain(retryError);
  expect(document.activeElement).toBe(panel);
  expect(retry.disabled).toBe(false);
  await tab();
  expect(document.activeElement).toBe(retry);
  await act(async () => retry.click());
  const running = { ...a, attempt: 2, downloaded: 45 };
  status = { ...status, active: running, queue: { revision: 2, items: [running] } };
  await rerender(<SettingsDialog resume={resume} />);
  expect(retry.isConnected).toBe(false);
  expect(document.activeElement).toBe(panel);
  expect(panel.querySelector('[role="alert"]')).toBeNull();
  expect(panel.querySelector('[role="progressbar"]')?.getAttribute("aria-valuenow")).toBe("45");
  const pause = action(panel, i18n.t("downloads.pause"), name);
  await tab();
  expect(document.activeElement).toBe(pause);
  await act(async () => pause.click());
  expect(document.activeElement).toBe(panel);
  await tab();
  expect(document.activeElement).toBe(pause);
  await tab();
  const stop = action(panel, i18n.t("queue84.stop"), name);
  expect(document.activeElement).toBe(stop);
  await act(async () => stop.click());
  status = { ...status, active: null, queue: { revision: 3, items: [] } };
  await rerender(<SettingsDialog resume={resume} />);
  expect(panel.isConnected).toBe(false);
  expect(document.activeElement).toBe(container.querySelector('[role="dialog"] > button:last-child'));
  expect(vi.mocked(api.setupQueueAction).mock.calls).toEqual([
    [failed, "retry"], [failed, "retry"], [running, "pause"], [running, "cancel"],
  ]);
  expect(refresh).toHaveBeenCalledTimes(4);
  expect(resume).not.toHaveBeenCalled();
});

it("keeps legacy pause and blocks concurrent requests", async () => {
  catalogueReads(1, 1);
  delete status.queue;
  const { container } = await mount(<ModelsSection />);
  expect(container.querySelector<HTMLSelectElement>('[data-model="qwen3-tts"] select')!.disabled).toBe(true);
  const pause = Array.from(container.querySelectorAll("button")).find(button => button.textContent === i18n.t("downloads.pause"))!;
  await act(async () => pause.click());
  expect(api.setupCancel).toHaveBeenCalledOnce();
  expect(api.setupQueueAction).not.toHaveBeenCalled();
});
