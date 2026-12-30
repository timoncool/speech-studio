import "../support/initialLanguage";
import { act } from "react";
import { expect, it, vi } from "vitest";
import ProfileSlot from "../../src/components/ProfileSlot";
import { liveAvailable, liveBinding } from "../../src/lib/liveModel";
import type { ModelRoute } from "../../src/lib/modelRoutes";
import TalkControls from "../../src/components/talk/TalkControls";
import { useTalk } from "../../src/components/talk/useTalk";
import { mount } from "../support/mounted";

function Conversation() {
  const talk = useTalk({ fed: false });
  return <TalkControls talk={talk} />;
}

it("does not bind stale Fish settings to another release or card on the same backend", async () => {
  const card = { kind: "gpu", backend: "cuda", capability: "compute", state: "ready",
    reason: null, requiredBytes: null, availableBytes: null };
  const route: ModelRoute = {
    route_id: "candidate", engine: "audio.cpp", model: "fish_atd_q8_0", family: "fish_atd",
    task: "turn", mode: "streaming", profile_stage: "live", profile_slug: "fish_atd",
    profile_params: { session: {}, request: {} }, requested_device: null, actual_device: null,
    requested_backend: "cuda", planned_backend: "cuda", backend: "cuda", running: true, usable: true,
    reason: null, selection_reason: null, selectable: true, identity_reason: null,
    requestedTargetId: "b", plannedTargetId: "b", runningTargetId: "b", revision: "r2",
    targets: [{ ...card, targetId: "a" }, { ...card, targetId: "b" }],
    release_id: "current", generation: "g2",
    packages: [{ route_id: "candidate", unitId: "fish_atd_q8_0", release_id: "current", variant: "q8_0",
      generation: "g2", installed: true, selected: true, busy: false, targetId: "a", revision: "r2",
      downloadBytes: 0, files: [], package: null }],
  };
  const values = { route_id: route.route_id, session: {}, request: {} };
  const change = vi.fn();
  const moved = { ...route, packages: [{ ...route.packages[0], targetId: "b" }] };
  for (const row of [route, { ...moved, targets: [] }, { ...moved, release_id: "foreign" },
    { ...moved, revision: "r3" }, { ...moved, profile_stage: "duplex" as const }]) {
    expect(liveAvailable(row)).toBe(false);
    const binding = liveBinding([row], row);
    const view = await mount(<ProfileSlot binding={binding} values={values} allowed onChange={change} />);
    expect(view.container.querySelector('[role="status"]')?.textContent).toBeTruthy();
    expect(view.container.querySelector("fieldset")).toBeNull();
    await view.unmount();
  }
  expect(change).not.toHaveBeenCalled();
});

it("keeps the timer and microphone state when Fish lacks a transport, including after reopening", async () => {
  vi.useFakeTimers();
  vi.stubGlobal("EventSource", class { close() {} });
  vi.stubGlobal("AudioContext", class {});
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  const prior = Object.getOwnPropertyDescriptor(navigator, "mediaDevices");
  const devices = Object.assign(new EventTarget(), { enumerateDevices: async () => [] });
  Object.defineProperty(navigator, "mediaDevices", { configurable: true, value: devices });
  const asr = { route_id: "recognizer", task: "asr", model: "gigaam-v4-live", engine: "audio.cpp",
    mode: "streaming", planned_backend: "cpu", packages: [], reason: "not_running" };
  const fish = { ...asr, route_id: "candidate", family: "fish_atd", model: "fish_atd_q8_0", task: "turn",
    live_stage: null, live_reason: "missing_contract", selectable: false, reason: null };
  const active = { generation: 3, input: "half_duplex", input_id: "half_duplex", asr,
    label: "GigaAM", lang: "ru", turn: "timer", turn_selection: "timer", turn_route: null };
  const requests: unknown[] = [];
  let inventory = 0;
  let finish!: (response: Response) => void;
  const pending = new Promise<Response>(resolve => { finish = resolve; });
  const status = (routes: unknown[]) => Response.json({ engine_capabilities: { schema: 1, routes } });
  vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
    if (url.includes("/setup/status")) {
      inventory++;
      return inventory === 1 ? pending : status([asr, fish]);
    }
    if (url.endsWith("/listen/record/live")) return Response.json({
      running: true, muted: true, lines: [], live_profile: active,
    });
    if (url.endsWith("/speech/listen")) {
      requests.push(JSON.parse(String(init?.body)));
      if (requests.length === 1) return Response.json({ error: "asr_switch_failed", detail: "busy" }, { status: 409 });
      return Response.json({ live_profile: { ...active, generation: 4, turn_selection: "default" } });
    }
    if (url.endsWith("/engine/capabilities")) return Response.json({ asr_label: "GigaAM" });
    if (url.endsWith("/record/devices")) return Response.json({ devices: [] });
    if (url.endsWith("/record/level")) return Response.json({ level: 0 });
    if (url.endsWith("/mcp/status")) return Response.json({ agent_connected: false });
    throw new Error(url);
  });
  try {
    const view = await mount(<Conversation />);
    await act(async () => { await vi.advanceTimersByTimeAsync(260); });
    const trigger = view.container.querySelector<HTMLButtonElement>('button[aria-haspopup="dialog"]')!;
    await act(async () => trigger.click());
    await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
    expect(document.activeElement).toBe(trigger);
    await act(async () => trigger.click());
    await act(async () => finish(status([asr, { ...fish, route_id: "old" }])));
    const option = document.querySelector<HTMLOptionElement>('[role="dialog"] option[value="candidate"]')!;
    expect(option.disabled).toBe(true);
    expect(document.querySelector('[role="dialog"] option[value="old"]')).toBeNull();
    const turn = option.closest("select")!;
    expect(turn.value).toBe("timer");
    expect(requests).toEqual([]);
    const chooseDefault = () => act(async () => {
      turn.value = "default";
      turn.dispatchEvent(new Event("change", { bubbles: true }));
    });
    await chooseDefault();
    expect(document.querySelector('[role="alert"]')?.textContent).toBeTruthy();
    expect(turn.value).toBe("timer");
    await chooseDefault();
    expect(turn.value).toBe("default");
    expect(requests).toEqual([
      { generation: 3, live_profile: { turn: "default" } },
      { generation: 3, live_profile: { turn: "default" } },
    ]);
    expect(view.container.querySelector('button[aria-pressed="true"]')).not.toBeNull();
    await view.unmount();
  } finally {
    if (prior) Object.defineProperty(navigator, "mediaDevices", prior);
    else Reflect.deleteProperty(navigator, "mediaDevices");
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});
