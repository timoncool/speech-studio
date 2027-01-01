import "../support/initialLanguage";
import { act } from "react";
import { expect, it, vi } from "vitest";
import TalkControls from "../../src/components/talk/TalkControls";
import { Renderer } from "../../src/components/profiles/tcpp_sava";
import { useTalk } from "../../src/components/talk/useTalk";
import i18n from "../../src/lib/i18n";
import { liveAvailable } from "../../src/lib/liveModel";
import type { ModelRoute } from "../../src/lib/modelRoutes";
import { mount } from "../support/mounted";

function Controls() {
  const talk = useTalk({ fed: false });
  return <TalkControls talk={talk}>
    <output data-running={talk.running} data-turn={talk.profile.turn} />
  </TalkControls>;
}

const release_id = "14148ff23a26fb049b8491388b9b23c3ddd05834";
const route_id = "turn-sava";
const route: ModelRoute = {
  route_id, release_id, generation: "one", task: "turn", mode: "streaming",
  engine: "audio.cpp", family: "sava", model: "sava", planned_backend: "cpu",
  requested_backend: "cpu", backend: "cpu", requested_device: null, actual_device: "cpu",
  profile_stage: "live", profile_slug: "tcpp_sava", profile_params: { session: {}, request: {} },
  running: true, usable: true, selectable: true, selection_reason: null, identity_reason: null, reason: null,
  packages: [{ route_id, release_id, unitId: "tcpp_sava", variant: "f16", generation: "one",
    installed: true, selected: true, busy: false, downloadBytes: 0, files: [], package: null }],
};

it("explains turn detection without editable settings and rejects unexpected bindings", async () => {
  const onChange = vi.fn();
  const props = { stage: "live" as const, route_id, selectedReleaseId: release_id, release_id, rules: route.profile_params,
    session: {}, request: {}, allowed: false, onChange };
  const { container, rerender } = await mount(<Renderer {...props} />);
  expect(container.textContent).toContain(i18n.t("sava.threshold"));
  expect(container.querySelector("select, input, button, textarea")).toBeNull();
  await act(async () => container.querySelector<HTMLElement>('[role="button"]')!.focus());
  expect(document.querySelector('[role="tooltip"]')?.textContent).toBe(i18n.t("sava.hint", {
    khz: (16).toLocaleString(i18n.language), frames: (3).toLocaleString(i18n.language),
  }));
  await rerender(<Renderer {...props} allowed />);
  expect(container.querySelector("select, input, button, textarea")).toBeNull();
  const extra = { seed: { type: "integer" as const } };
  for (const invalid of [
    { release_id: "other" }, { stage: "asr" as const }, { session: { seed: 1 } }, { request: { seed: 1 } },
    { rules: { session: extra, request: {} } }, { rules: { session: {}, request: extra } },
  ]) {
    await rerender(<Renderer {...props} {...invalid} allowed />);
    expect(container.querySelector('[role="alert"]')?.textContent).toBe(i18n.t("speech.engineUnavailable"));
    expect(container.querySelector('[role="button"]')).toBeNull();
  }
  expect(onChange).not.toHaveBeenCalled();
});

it("rejects stale release, stage, revision and another target on the same backend", () => {
  expect(liveAvailable(route)).toBe(true);
  expect(liveAvailable({ ...route, release_id: "other" })).toBe(false);
  expect(liveAvailable({ ...route, profile_stage: "asr" })).toBe(false);
  expect(liveAvailable({ ...route, requestedTargetId: "missing" })).toBe(false);
  const targets = ["first", "second"].map(targetId => ({
    targetId, kind: "cpu", backend: "cpu", state: "ready", capability: "turn",
    reason: null, requiredBytes: 20, availableBytes: 30,
  }));
  const selected = { ...route, targets, requestedTargetId: "first", plannedTargetId: "first",
    revision: "map", packages: [{ ...route.packages[0], targetId: "first", revision: "map" }] };
  expect(liveAvailable(selected)).toBe(true);
  expect(liveAvailable({ ...selected, requestedTargetId: "second", plannedTargetId: "second" })).toBe(false);
  expect(liveAvailable({ ...selected, revision: "new" })).toBe(false);
});

it("applies the turn through Talk, retries a refusal and discards a reply after hang-up", async () => {
  vi.useFakeTimers();
  vi.stubGlobal("EventSource", class { close() {} });
  vi.stubGlobal("AudioContext", class {});
  vi.spyOn(HTMLCanvasElement.prototype, "getContext").mockReturnValue(null);
  const prior = Object.getOwnPropertyDescriptor(navigator, "mediaDevices");
  Object.defineProperty(navigator, "mediaDevices", { configurable: true,
    value: Object.assign(new EventTarget(), { enumerateDevices: async () => [] }) });
  const before = { generation: 3, input: "half_duplex", input_id: "half_duplex",
    asr: { route_id: null, engine: "parakeet", model: "parakeet-v3" },
    label: "Parakeet", lang: "ru", turn: "timer", turn_selection: "timer" };
  const after = { ...before, generation: 4, turn: "smart_turn", turn_route: route };
  const requests: unknown[] = [];
  let resolveLate!: (response: Response) => void;
  const late = new Promise<Response>(resolve => { resolveLate = resolve; });
  vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
    if (url.includes("/setup/status")) return Response.json({ engine_capabilities: { schema: 1, routes: [route] } });
    if (init?.method === "DELETE") return Response.json({});
    if (url.endsWith("/listen/record/live")) return Response.json({
      running: true, muted: true, lines: [], live_profile: requests.length >= 2 ? after : before,
    });
    if (url.endsWith("/speech/listen")) {
      requests.push(JSON.parse(String(init?.body)));
      if (requests.length === 1) return Response.json({ error: "asr_switch_failed", detail: "busy" }, { status: 409 });
      if (requests.length === 2) return Response.json({ live_profile: after });
      return late;
    }
    if (url.endsWith("/engine/capabilities")) return Response.json({ asr_label: "Parakeet" });
    if (url.endsWith("/record/devices")) return Response.json({ devices: [] });
    if (url.endsWith("/record/level")) return Response.json({ level: 0 });
    if (url.endsWith("/mcp/status")) return Response.json({ agent_connected: false });
    throw new Error(url);
  });
  try {
    const view = await mount(<Controls />);
    await act(async () => { await vi.advanceTimersByTimeAsync(260); });
    const trigger = view.container.querySelector<HTMLButtonElement>('button[aria-haspopup="dialog"]')!;
    const close = () => act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
    await act(async () => trigger.click());
    const turn = () => document.querySelector<HTMLOptionElement>('[role="dialog"] option[value="turn-sava"]')!.closest("select")!;
    const choose = (value: string) => act(async () => {
      turn().value = value;
      turn().dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(turn().value).toBe("timer");
    await choose(route_id);
    expect(document.querySelector('[role="alert"]')?.textContent).toBeTruthy();
    expect(turn().value).toBe("timer");
    await choose(route_id);
    const request = { generation: 3, live_profile: { turn: route_id } };
    expect(requests).toEqual([request, request]);
    expect(turn().value).toBe(route_id);
    const frames = i18n.t("sava.frames", { ms: (40).toLocaleString(i18n.language) });
    expect(document.querySelector('[role="dialog"] fieldset')?.textContent).toContain(frames);
    await close();
    expect(document.activeElement).toBe(trigger);
    await act(async () => trigger.click());
    expect(turn().value).toBe(route_id);
    await choose("timer");
    expect(turn().disabled).toBe(true);
    expect(requests[2]).toEqual({ generation: 4, live_profile: { turn: "timer" } });
    await close();
    await act(async () => view.container.querySelector<HTMLButtonElement>("button:has(.lucide-x)")!.click());
    await act(async () => resolveLate(Response.json({ live_profile: { ...before, generation: 5 } })));
    const state = view.container.querySelector("output")!.dataset;
    expect(state.running).toBe("false");
    expect(state.turn).toBe(route_id);
    await view.unmount();
  } finally {
    if (prior) Object.defineProperty(navigator, "mediaDevices", prior);
    else Reflect.deleteProperty(navigator, "mediaDevices");
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
  }
});
