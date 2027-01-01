import "../support/initialLanguage";
import { act } from "react";
import { expect, it, vi } from "vitest";
import TalkControls from "../../src/components/talk/TalkControls";
import { useTalk } from "../../src/components/talk/useTalk";
import { liveAvailable, liveBinding } from "../../src/lib/liveModel";
import type { ModelRoute } from "../../src/lib/modelRoutes";
import { mount } from "../support/mounted";

function route(): ModelRoute {
  const route_id = "r1-" + "a".repeat(64);
  const release_id = "2619b5cc7dcbc0235915104a293d7b94b3b8a1fc";
  return {
    route_id, selectedReleaseId: release_id, release_id, generation: "g1", family: "realtime_reuse", model: "realtime_reuse_f32",
    engine: "audio.cpp", task: "live", mode: "streaming", profile_slug: "reuse", profile_stage: "live",
    live_stage: "cleanup", live_reason: null,
    requested_backend: "cpu", planned_backend: "cpu", backend: "cpu", requested_device: null, actual_device: null,
    selectable: true, selection_reason: null, running: true, usable: true, reason: null, identity_reason: null,
    profile_params: { session: {
      exit_layer: { type: "integer", minimum: 3, maximum: 12 },
      lookahead_frames: { type: "integer", minimum: 0, maximum: 2 },
    }, request: {} },
    packages: [{ route_id, release_id, generation: "g1", unitId: "realtime_reuse_f32", variant: "f32",
      installed: true, selected: true, busy: false, package: null, downloadBytes: 0,
      files: [{ fileId: "weights", bytes: 54809024, missing: false }] }],
  };
}

it("rejects missing contracts, foreign releases, stages, bounds and changed device plans", () => {
  const row = route();
  const unavailable = { ...row, packages: [], selectable: false, selection_reason: "missing_contract" };
  expect(liveAvailable(unavailable)).toBe(false);
  expect(liveBinding([unavailable], unavailable)).toBeNull();
  expect(liveBinding([row], row)).not.toBeNull();
  expect(liveAvailable({ ...row, live_stage: null, live_reason: "missing_contract" })).toBe(false);
  expect(liveAvailable({ ...row, profile_stage: "asr" })).toBe(false);
  expect(liveAvailable({ ...row, packages: [{ ...row.packages[0], installed: false }] })).toBe(false);
  expect(liveAvailable({ ...row, selectedReleaseId: "catalog-next", release_id: "catalog-next", packages: [{ ...row.packages[0], release_id: "catalog-next" }] })).toBe(true);
  expect(liveAvailable({ ...row, release_id: "foreign", packages: [{ ...row.packages[0], release_id: "foreign" }] })).toBe(false);
  const invalid = route();
  invalid.profile_params.session.exit_layer = { type: "integer", minimum: 2, maximum: 12 };
  expect(liveAvailable(invalid)).toBe(false);
  row.targets = ["card-a", "card-b"].map(targetId => ({ targetId, kind: "gpu", backend: "cuda",
    capability: "test", state: "ready", reason: null, requiredBytes: 10, availableBytes: 20 }));
  row.requested_backend = row.planned_backend = row.backend = "cuda";
  expect(liveAvailable(row)).toBe(false);
  row.requestedTargetId = row.plannedTargetId = row.packages[0].targetId = "card-a";
  row.revision = row.packages[0].revision = "rev1";
  expect(liveAvailable(row)).toBe(true);
  row.requestedTargetId = row.plannedTargetId = "card-b";
  expect(liveAvailable(row)).toBe(false);
  row.packages[0].targetId = "card-b";
  row.revision = "rev2";
  expect(liveAvailable(row)).toBe(false);
  row.packages[0].revision = "rev2";
  expect(liveAvailable(row)).toBe(true);
  row.targets[1].availableBytes = 1;
  expect(liveAvailable(row)).toBe(false);
});

function Controls() {
  const talk = useTalk({ fed: false });
  return <TalkControls talk={talk}>
    <output data-running={talk.running} data-settings={JSON.stringify(talk.profile.settings)} />
  </TalkControls>;
}

it("sends Live session settings, retains the last accepted pair and ignores late changes after hang-up", async () => {
  vi.useFakeTimers();
  vi.stubGlobal("EventSource", class { close() {} });
  vi.stubGlobal("AudioContext", class {});
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  const prior = Object.getOwnPropertyDescriptor(navigator, "mediaDevices");
  Object.defineProperty(navigator, "mediaDevices", { configurable: true,
    value: Object.assign(new EventTarget(), { enumerateDevices: async () => [] }) });
  const cleanup = route();
  const id = cleanup.route_id;
  const asr = { route_id: "recognizer", task: "asr", model: "gigaam-v4-live", engine: "audio.cpp",
    mode: "streaming", planned_backend: "cpu", packages: [], reason: "not_running" };
  let active: Record<string, unknown> = { generation: 3, input: "default", input_id: "text", asr,
    label: "GigaAM", lang: "ru", turn: "timer", turn_selection: "default" };
  const requests: unknown[] = [];
  let resolveLate!: (response: Response) => void;
  const late = new Promise<Response>(resolve => { resolveLate = resolve; });
  vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
    if (url.includes("/setup/status")) return Response.json({ engine_capabilities: { schema: 1, routes: [asr, cleanup] } });
    if (url.endsWith("/listen/record/live")) return Response.json({ running: true, muted: true, lines: [], live_profile: active });
    if (init?.method === "DELETE") return Response.json({});
    if (url.endsWith("/speech/listen")) {
      const body = JSON.parse(String(init?.body));
      requests.push(body);
      if (requests.length === 2) return Response.json({ error: "bad_live_profile", detail: "missing_contract" }, { status: 409 });
      if (requests.length === 5) return late;
      active = { ...active, generation: body.generation + 1, cleanup, settings: body.live_profile.settings };
      return Response.json({ live_profile: active });
    }
    if (url.endsWith("/engine/capabilities")) return Response.json({ asr_label: "GigaAM" });
    if (url.endsWith("/record/devices")) return Response.json({ devices: [] });
    if (url.endsWith("/record/level")) return Response.json({ level: 0 });
    if (url.endsWith("/mcp/status")) return Response.json({ agent_connected: false });
    throw new Error(url);
  });
  try {
    const view = await mount(<Controls />);
    await act(async () => { await vi.advanceTimersByTimeAsync(260); });
    const trigger = view.container.querySelector<HTMLButtonElement>('button[aria-haspopup="dialog"]')!;
    await act(async () => trigger.click());
    const choose = async (select: HTMLSelectElement, value: string) => act(async () => {
      select.value = value;
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
    const option = document.querySelector<HTMLOptionElement>(`[role="dialog"] option[value="${id}"]`)!;
    expect(option.disabled).toBe(false);
    await choose(option.closest("select")!, id);
    expect(requests[0]).toEqual({ generation: 3, live_profile: { cleanup: id } });
    const fields = () => document.querySelectorAll<HTMLSelectElement>('[role="dialog"] fieldset select');
    expect(fields()[0].value).toBe("8");
    expect(fields()[1].value).toBe("0");
    await choose(fields()[0], "12");
    expect(document.querySelector('[role="alert"]')?.textContent).toBeTruthy();
    expect(fields()[0].value).toBe("8");
    await choose(fields()[0], "12");
    expect(requests[1]).toEqual(requests[2]);
    await choose(fields()[1], "2");
    const settings = { live: { route_id: id, session: { exit_layer: 12, lookahead_frames: 2 }, request: {} } };
    expect(requests[3]).toEqual({ generation: 5, live_profile: { cleanup: id, settings } });
    const close = () => act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
    await close();
    expect(document.activeElement).toBe(trigger);
    await act(async () => trigger.click());
    expect(fields()[0].value).toBe("12");
    expect(fields()[1].value).toBe("2");
    await choose(fields()[1], "1");
    await close();
    await act(async () => view.container.querySelector<HTMLButtonElement>("button:has(.lucide-x)")!.click());
    await act(async () => resolveLate(Response.json({ live_profile: { ...active, generation: 7 } })));
    const state = view.container.querySelector("output")!.dataset;
    expect(state.running).toBe("false");
    expect(JSON.parse(state.settings!)).toEqual(settings);
    await view.unmount();
  } finally {
    if (prior) Object.defineProperty(navigator, "mediaDevices", prior);
    else Reflect.deleteProperty(navigator, "mediaDevices");
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});
