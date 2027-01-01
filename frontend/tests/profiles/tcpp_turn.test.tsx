import "../support/initialLanguage";
import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { mount } from "../support/mounted";
import TalkControls from "../../src/components/talk/TalkControls";
import { useTalk } from "../../src/components/talk/useTalk";
import i18n from "../../src/lib/i18n";
import { liveAvailable, liveBinding } from "../../src/lib/liveModel";
import type { ModelRoute } from "../../src/lib/modelRoutes";
import ProfileSlot from "../../src/components/ProfileSlot";

const release = "73ce4162f6cce370dd533c6782b772135c1b2a8e";
const id = "r1-" + "a".repeat(64);

function route(): ModelRoute {
  return {
    engine: "audio.cpp", family: "smart_turn", model: "smart-turn", abi: "gguf", mode: "offline",
    route_id: id, task: "turn", profile_stage: "live", profile_slug: "tcpp_turn",
    profile_params: { session: {}, request: {} }, selectedReleaseId: release, release_id: release, generation: "g1",
    planned_backend: "cpu", requested_backend: "cpu", backend: "cpu", requested_device: null,
    actual_device: "cpu", running: true, usable: true, selectable: true, reason: null,
    identity_reason: null, selection_reason: null,
    packages: [{
      route_id: id, unitId: "smart-turn", variant: "f32", release_id: release,
      generation: "g1", installed: true, selected: true, busy: false, downloadBytes: 0, files: [], package: null,
    }],
  };
}

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

function Conversation() {
  const talk = useTalk({ fed: false });
  return <TalkControls talk={talk} compact={false} />;
}

it("changes only the live turn route, restores it on reopening and allows a retry after rejection", async () => {
  vi.useFakeTimers();
  vi.stubGlobal("EventSource", class { close() {} });
  vi.stubGlobal("AudioContext", class {});
  const devices = Object.assign(new EventTarget(), { enumerateDevices: async () => [] });
  vi.stubGlobal("navigator", Object.create(navigator, { mediaDevices: { value: devices } }));
  const row = route();
  const active = {
    generation: 7, input: "default", input_id: "text", lang: "ru", label: "Parakeet",
    asr: { engine: "audio.cpp", model: "parakeet-v3", route_id: null },
    turn: "timer", turn_selection: "timer", turn_route: null,
  };
  const sent: unknown[] = [];
  vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
    if (url.endsWith("/setup/status")) return Response.json({ engine_capabilities: { schema: 1, routes: [row] } });
    if (url.endsWith("/listen/record/live")) return Response.json({ running: true, lines: [], muted: false, live_profile: active });
    if (url.endsWith("/speech/listen")) {
      sent.push(JSON.parse(String(init?.body)));
      if (sent.length === 1) return Response.json({ detail: "busy" }, { status: 409 });
      return Response.json({ live_profile: { ...active, generation: 8, turn: "smart_turn", turn_route: row } });
    }
    return Response.json({ devices: [], level: 0, asr_label: "Parakeet", agent_connected: false });
  });
  const view = await mount(<Conversation />);
  await act(async () => { await vi.advanceTimersByTimeAsync(260); });
  const settings = view.container.querySelector<HTMLButtonElement>('button[aria-haspopup="dialog"]')!;
  await act(async () => settings.click());
  const select = () => document.querySelector<HTMLOptionElement>(`option[value="${id}"]`)!.closest("select")!;
  const choose = () => act(async () => {
    const control = select();
    control.value = id;
    control.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(select().value).toBe("timer");
  await choose();
  expect(document.querySelector('[role="dialog"] [role="alert"]')).not.toBeNull();
  expect(select().value).toBe("timer");
  await choose();
  const payload = { generation: 7, live_profile: { turn: id } };
  expect(sent).toEqual([payload, payload]);
  expect(select().value).toBe(id);
  expect(document.querySelector('[role="dialog"] fieldset')?.textContent).toContain("audio.cpp");
  await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
  expect(document.querySelector('[role="dialog"]')).toBeNull();
  await act(async () => settings.click());
  expect(select().value).toBe(id);
  await view.unmount();
});

it("rejects stale targets, stages, releases and foreign request parameters", async () => {
  const row = route();
  const binding = () => liveBinding([row], row);
  const render = (request = {}) => <ProfileSlot binding={binding()} allowed
    values={{ route_id: id, session: {}, request }} onChange={vi.fn()} />;
  const view = await mount(render());
  expect(view.container.textContent).toContain("Smart Turn v3.2");
  expect(view.container.textContent).toContain("Live");
  expect(view.container.textContent).not.toMatch(/transcribe\.cpp|50|threshold\}\}/);
  await view.rerender(render({ seed: 1 }));
  expect(view.container.textContent).toContain(i18n.t("speech.engineUnavailable"));
  row.release_id = row.packages[0].release_id = "c298dfe77553dc2f15a2b2ffee6d256abf96e82a";
  expect(binding()).toBeNull();
  await view.rerender(render());
  expect(view.container.querySelector('[role="status"]')?.textContent).toBe(i18n.t("speech.engineUnavailable"));
  row.release_id = row.packages[0].release_id = release;
  for (const changed of [
    { ...row, model: "smart-turn-v3.2" }, { ...row, task: "asr" }, { ...row, mode: "streaming" },
    { ...row, abi: "other" }, { ...row, family: "other" },
    { ...row, packages: [{ ...row.packages[0], variant: "q8_0" }] },
    { ...row, packages: [{ ...row.packages[0], unitId: "smart-turn-v3.2" }] },
    { ...row, packages: [{ ...row.packages[0], session: { seed: 1 } }] },
  ]) expect(liveAvailable(changed)).toBe(false);
  row.profile_stage = "asr";
  expect(binding()).toBeNull();
  row.profile_stage = "live";
  row.targets = ["a", "b"].map(targetId => ({
    targetId, kind: "cpu", backend: "cpu", capability: "turn", state: "ready", reason: null,
    requiredBytes: 1, availableBytes: 2,
  }));
  expect(liveAvailable(row)).toBe(false);
  row.revision = row.packages[0].revision = "rev1";
  row.requestedTargetId = row.plannedTargetId = row.runningTargetId = row.packages[0].targetId = "a";
  expect(liveAvailable(row)).toBe(true);
  row.requestedTargetId = row.plannedTargetId = "b";
  expect(liveAvailable(row)).toBe(false);
  await view.rerender(render());
  expect(view.container.textContent).not.toContain("Smart Turn v3.2");
});
