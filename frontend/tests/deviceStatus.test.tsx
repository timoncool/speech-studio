import "./support/initialLanguage";
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import ResourceMonitor from "../src/components/ResourceMonitor";
import EngineTable from "../src/components/shell/EngineTable";
import ModelRouteSettings from "../src/components/setup/ModelRouteSettings";
import { api, SELECTION_CHANGED, type HwSnapshot, type SetupStatus } from "../src/lib/api";
import { speechApi } from "../src/lib/speech";
import { OPEN_SETTINGS_EVENT } from "../src/lib/settingsNav";
import { fmtBytes } from "../src/lib/format";
import i18n from "../src/lib/i18n";
import { useAssignments, validBytes } from "../src/lib/deviceStatus";

const legacy: HwSnapshot = {
  gpuName: "GPU-private-UUID", totalVram: 8000000000, usedVram: 7000000000, freeVram: 1000000000,
  gpuUtilization: 10, temperature: 45, powerDraw: 10, powerLimit: 100,
  processRam: 100000000, totalRam: 16000000000, usedRam: 5000000000, message: "",
};
const route = "r1-" + "a".repeat(64);
const cpu = { kind: "cpu", memory: "system", totalBytes: legacy.totalRam, usedBytes: legacy.usedRam,
  freeBytes: legacy.totalRam - legacy.usedRam, processBytes: legacy.processRam };
const card = { kind: "gpu", memory: "dedicated", totalBytes: legacy.totalVram,
  usedBytes: 6000000000, freeBytes: 2000000000, processBytes: null };
const shared = { kind: "gpu", memory: "shared", totalBytes: null, freeBytes: null, usedBytes: null, processBytes: null };
const assignment = { model: "audio8", task: "tts", route, running: 2, planned: 1, pending: 1 };
const current = { ...legacy, devices: [cpu, card, shared], assignments: [assignment] };
const tick = async () => { await act(async () => { await vi.advanceTimersByTimeAsync(1000); }); };

beforeEach(() => {
  vi.useFakeTimers();
  vi.spyOn(globalThis, "fetch").mockImplementation(async url => {
    if (url !== "/settings/ui-lang") throw new Error("Unexpected request");
    return new Response(null, { status: 204 });
  });
  localStorage.setItem("fl:monitor:on", "1");
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.useRealTimers();
  localStorage.removeItem("fl:monitor:on");
});

it("shares one poll and stable route mappings, opens the matching DeviceTargets selector", async () => {
  const poll = vi.spyOn(api, "hwSnapshot").mockResolvedValue(current);
  vi.spyOn(speechApi, "engines").mockResolvedValue({ engines: [
    { id: "audio8", name: "Audio", tags: [], languages: [], presets: [], reads: {} },
  ] } as unknown as Awaited<ReturnType<typeof speechApi.engines>>);
  const rendered = vi.fn();
  function Subscriber() {
    rendered(useAssignments());
    return null;
  }
  const view = await mount(<><ResourceMonitor /><EngineTable /><Subscriber /></>);
  const table = view.container.querySelector("table")!;
  expect(table.textContent).toContain(i18n.t("up08.running") + ": GPU 2");
  expect(table.textContent).toContain(i18n.t("modelSettings.planned") + ": GPU 1");
  expect(table.textContent).toContain(i18n.t("deviceTargets.pending"));
  expect(view.container.textContent).toContain(i18n.t("deviceStatus.shared"));
  expect(view.container.textContent).toContain(fmtBytes(card.freeBytes));
  expect(view.container.textContent).not.toContain(legacy.gpuName);
  expect(view.container.textContent).not.toContain(fmtBytes(legacy.usedVram));
  expect(view.container.textContent).not.toContain(route);
  const initial = rendered.mock.calls.length;
  const changed = { ...current, gpuUtilization: 90, devices: [cpu, { ...card, freeBytes: 0, usedBytes: card.totalBytes }, shared] };
  poll.mockResolvedValue(changed);
  await tick();
  expect(poll).toHaveBeenCalledTimes(2);
  expect(rendered).toHaveBeenCalledTimes(initial);
  expect(view.container.textContent).not.toContain(fmtBytes(card.freeBytes));

  const settings = vi.fn();
  window.addEventListener(OPEN_SETTINGS_EVENT, settings, { once: true });
  await act(async () => table.querySelector("button")!.click());
  expect(settings.mock.calls[0][0].detail).toBe("models");
  const status = { engine_capabilities: { schema: 1, routes: [
    { route_id: route, engine: "audio.cpp", model: "audio8", task: "tts", mode: "streaming", packages: [],
      targets: [{ targetId: "t1-" + "b".repeat(64), kind: "cpu", backend: "cpu", state: "ready" }] },
  ] } } as unknown as SetupStatus;
  const panel = await mount(<ModelRouteSettings status={status} disabled={false} setup={{} as never} queuePanel={{ current: null }} />);
  expect(panel.container.querySelector("legend")?.textContent).toContain(i18n.t("deviceTargets.title"));
  expect((document.activeElement as HTMLSelectElement).value).toBe(route);
});

it("discards late replies, clears on disconnect and pauses while hidden", async () => {
  let finish!: (value: HwSnapshot) => void;
  const old = new Promise<HwSnapshot>(resolve => { finish = resolve; });
  const next = { ...legacy, gpuName: "", devices: [cpu], assignments: [{ ...assignment, running: 0 }] };
  const poll = vi.spyOn(api, "hwSnapshot").mockReturnValueOnce(old).mockResolvedValue(next);
  const view = await mount(<ResourceMonitor />);
  await act(async () => { window.dispatchEvent(new Event(SELECTION_CHANGED)); });
  await act(async () => { finish(current); });
  expect(view.container.textContent).toContain("CPU");
  expect(view.container.textContent).not.toContain("GPU 2");
  poll.mockRejectedValueOnce(new Error("offline"));
  await tick();
  expect(view.container.textContent).toBe("");
  const hidden = vi.spyOn(document, "hidden", "get").mockReturnValue(true);
  await act(async () => { document.dispatchEvent(new Event("visibilitychange")); });
  await tick();
  expect(poll).toHaveBeenCalledTimes(3);
  hidden.mockReturnValue(false);
  await act(async () => { document.dispatchEvent(new Event("visibilitychange")); });
  expect(view.container.textContent).toContain("CPU");
  expect(poll).toHaveBeenCalledTimes(4);
});

it("reads legacy metrics without inferring execution and distinguishes mixed from unknown", async () => {
  const poll = vi.spyOn(api, "hwSnapshot").mockResolvedValue(legacy);
  const view = await mount(<ResourceMonitor />);
  expect(view.container.textContent).toContain(fmtBytes(legacy.usedVram));
  expect(view.container.textContent).toContain(i18n.t("queue84.unknown"));
  const mixed = { ...legacy, devices: [{ ...cpu, kind: "mixed", memory: "shared" }],
    assignments: [{ ...assignment, running: 0, planned: null, pending: null }] };
  poll.mockResolvedValue(mixed);
  await tick();
  const original = i18n.language;
  for (const lang of ["en", "ru", "zh", "es", "pt", "fr"]) {
    await act(async () => { await i18n.changeLanguage(lang); });
    expect(view.container.textContent).toContain(i18n.t("deviceStatus.mixed"));
    expect(view.container.textContent).toContain(i18n.t("queue84.unknown"));
    expect(view.container.textContent).not.toContain("deviceStatus.");
  }
  await act(async () => { await i18n.changeLanguage(original); });
  for (const n of [NaN, Infinity, 0, -1, Number.MAX_SAFE_INTEGER + 1]) expect(validBytes(0, n)).toBe(false);
  expect(validBytes(11, 10)).toBe(false);
});

it("counts simultaneous leases in the dock without selecting the first GPU", async () => {
  localStorage.setItem("fl:monitor:on", "0");
  const slot = document.body.appendChild(document.createElement("div"));
  slot.id = "dock-slot";
  const multi = { ...current, assignments: [assignment, { task: "asr", running: 0 }] };
  vi.spyOn(api, "hwSnapshot").mockResolvedValue(multi);
  const view = await mount(<ResourceMonitor />);
  expect(slot.textContent).toContain(i18n.t("deviceStatus.active", { number: "2" }));
  expect(slot.textContent).not.toContain("GPU 1");
  await view.unmount();
  slot.remove();
});
