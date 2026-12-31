// @vitest-environment happy-dom
import { act, useLayoutEffect } from "react";
import { afterEach, expect, test, vi } from "vitest";
import { mount } from "../support/mounted";
import TalkControls from "../../src/components/talk/TalkControls";
import { useTalk } from "../../src/components/talk/useTalk";
import ProfileSlot from "../../src/components/ProfileSlot";
import * as io from "../../src/lib/api";
import i18n from "../../src/lib/i18n";
import { liveAvailable, liveBinding } from "../../src/lib/liveModel";
import { resolveProfile, type ModelRoute } from "../../src/lib/modelRoutes";
import { talkApi, type LiveHeard } from "../../src/lib/talk";
import { setTalkPrefs } from "../../src/lib/talkPrefs";
import { voiceGateApi, type VoiceGate } from "../../src/lib/voiceGate";

vi.mock("../../src/lib/livePlayback", () => ({
  onLiveEvents: () => () => {}, aloudPlayback: () => null,
}));

let unmountTalk: (() => Promise<void>) | undefined;

afterEach(async () => {
  try {
    // TalkSettings removes its device listener through navigator.mediaDevices on unmount.
    await unmountTalk?.();
  } finally {
    unmountTalk = undefined;
    vi.useRealTimers();
    vi.restoreAllMocks();
    vi.unstubAllGlobals();
    localStorage.removeItem("speech.talk.chosen");
  }
});

function route(live = true): ModelRoute {
  const route_id = "r1-" + (live ? "1" : "2").repeat(64);
  const model = "tinyasr-en-ru-uk";
  return {
    route_id, model, engine: "tinyasr", family: "tinyasr", task: "asr", mode: live ? "streaming" : "offline",
    profile_slug: "tinyasr", profile_stage: live ? "live" : "asr", profile_params: { session: {}, request: {} },
    requested_backend: "auto", planned_backend: "cpu", backend: "cpu", requested_device: null, actual_device: null,
    protocol: "tinyasr", abi: "gguf", acppOnDemand: true,
    running: false, usable: true, selectable: true, reason: null, selection_reason: null, identity_reason: null,
    release_id: "a".repeat(40), generation: "g1", languages: ["ru", "en", "uk"],
    packages: [{ route_id, unitId: model, release_id: "a".repeat(40), variant: "q4_0", generation: "g1",
      protocol: "tinyasr", abi: "gguf", session: {}, request: {},
      installed: true, selected: true, busy: false, downloadBytes: 0, package: null,
      files: [{ fileId: "weights", role: "weights", bytes: 32, missing: false }] }],
  };
}

test("Live binds a second pack independently and checks its language on cold startup", async () => {
  const row = route();
  row.route_id = row.packages[0].route_id = "r1-" + "3".repeat(64);
  row.model = row.packages[0].unitId = "tinyasr-fr-de";
  row.languages = ["fr", "de"];
  row.backend = row.planned_backend = "cuda";
  const routes = [route(), row];
  expect(liveAvailable(routes[0], routes)).toBe(true);
  const binding = liveBinding(routes, row);
  expect(binding?.model).toBe(row.model);
  setTalkPrefs({ lang: "ru" });
  const { container } = await mount(<ProfileSlot binding={binding} allowed onChange={vi.fn()}
    values={{ route_id: row.route_id, session: {}, request: {} }} />);
  expect(container.textContent).toContain(i18n.t("modelTinyAsrLive.language"));
  await act(async () => setTalkPrefs({ lang: "de" }));
  expect(container.textContent).toContain(i18n.t("modelTinyAsrLive.session", { lang: "DE" }));
  row.packages[0].generation = "stale";
  expect(liveAvailable(row, routes)).toBe(false);
});

test("the same profile keeps the file slot when Live cannot open", async () => {
  const file = route(false);
  const live = route();
  live.live_reason = "live_resolver_unverified";
  const routes = [file, live];
  expect(liveAvailable(live, routes)).toBe(false);
  const binding = resolveProfile(routes, file, file.packages[0], "asr");
  const { container } = await mount(<ProfileSlot binding={binding} allowed onChange={vi.fn()}
    values={{ route_id: file.route_id, session: {}, request: {} }} />);
  expect(container.textContent).toContain(i18n.t("modelTinyAsr.file"));
});

test("a route cannot move to a different CPU target or revision during preparation", () => {
  const row = route();
  expect(liveAvailable(row)).toBe(true);
  row.requestedTargetId = row.plannedTargetId = "cpu-b";
  expect(liveBinding([row], row)).toBeNull();
  row.targets = ["cpu-a", "cpu-b"].map(targetId => ({ targetId, kind: "cpu", backend: "cpu", capability: "cpu",
    state: "ready", reason: null, requiredBytes: 32, availableBytes: 64 }));
  row.revision = row.packages[0].revision = "before";
  row.packages[0].targetId = "cpu-b";
  expect(liveAvailable(row)).toBe(true);
  row.plannedTargetId = "cpu-a";
  expect(liveAvailable(row)).toBe(false);
  row.plannedTargetId = "cpu-b";
  row.revision = "after";
  expect(liveAvailable(row)).toBe(false);
  row.revision = "before";
  row.targets[1].availableBytes = 16;
  expect(liveAvailable(row)).toBe(false);
  expect(row.packages[0].targetId).toBe("cpu-b");
});

async function controls(row: ModelRoute) {
  vi.useFakeTimers();
  vi.stubGlobal("AudioContext", class {});
  vi.stubGlobal("fetch", vi.fn().mockRejectedValue(new Error("unexpected request")));
  vi.stubGlobal("navigator", Object.create(navigator, {
    mediaDevices: { value: Object.assign(new EventTarget(), { enumerateDevices: async () => [] }) },
  }));
  vi.spyOn(io.api, "setupStatus").mockResolvedValue({
    engine_capabilities: { schema: 1, routes: [row] }, download: null,
  } as unknown as io.SetupStatus);
  vi.spyOn(io.api, "recordDevices").mockResolvedValue({ devices: [] });
  vi.spyOn(io.api, "capabilities").mockResolvedValue({ asr_label: "Parakeet" } as io.Capabilities);
  vi.spyOn(io.api, "mcpStatus").mockResolvedValue({ agent_connected: true } as io.McpStatus);
  vi.spyOn(voiceGateApi, "get").mockResolvedValue({ enrolled: false } as VoiceGate);
  vi.spyOn(talkApi, "level").mockResolvedValue({ level: 0 });
  vi.spyOn(talkApi, "silence").mockResolvedValue(null);
  const stop = vi.spyOn(talkApi, "listenStop").mockResolvedValue(null);
  const heard: LiveHeard = { running: false, muted: false, partial: null, lines: [], error: null };
  const poll = vi.spyOn(talkApi, "heard").mockImplementation(async () => heard);
  const start = vi.spyOn(io, "postCoded").mockResolvedValue({});
  let current: ReturnType<typeof useTalk>;
  function Window() {
    const talk = useTalk({ fed: false });
    useLayoutEffect(() => { current = talk; });
    return <TalkControls talk={talk}><output>{talk.partial}</output></TalkControls>;
  }
  const { container, unmount } = await mount(<Window />);
  unmountTalk = unmount;
  const trigger = container.querySelector<HTMLButtonElement>('button[aria-haspopup="dialog"]')!;
  await act(async () => trigger.click());
  const option = document.querySelector<HTMLOptionElement>(`[role="dialog"] option[value="${row.route_id}"]`)!;
  return { container, option, trigger, start, stop, heard, poll, toggle: () => act(async () => current.toggleMic()) };
}

test("Talk disables a missing package without starting capture", async () => {
  const row = route();
  row.packages = [];
  const { option, start, trigger } = await controls(row);
  expect(option.disabled).toBe(true);
  await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
  expect(document.querySelector('[role="dialog"]')).toBeNull();
  expect(document.activeElement).toBe(trigger);
  expect(start).not.toHaveBeenCalled();
});

test("Talk uses the live route, reports refusal and never revives an old partial after stop", async () => {
  setTalkPrefs({ lang: "auto" });
  const row = route();
  const { container, option, start, stop, heard, poll, toggle } = await controls(row);
  expect(option.disabled).toBe(false);
  const select = option.closest("select")!;
  await act(async () => {
    select.value = row.route_id;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(document.body.textContent).toContain(i18n.t("modelTinyAsrLive.language"));
  expect(start).not.toHaveBeenCalled();
  start.mockRejectedValueOnce(new Error("unsupported_language"));
  await toggle();
  expect(document.body.textContent).toContain("unsupported_language");
  expect(select.value).toBe(row.route_id);
  await act(async () => setTalkPrefs({ lang: "uk" }));
  expect(document.body.textContent).toContain(i18n.t("modelTinyAsrLive.session", { lang: "UK" }));
  await toggle();
  expect(start).toHaveBeenLastCalledWith("/speech/listen", expect.objectContaining({
    lang: "uk", live_profile: expect.objectContaining({ asr: row.route_id }),
  }));
  heard.running = true;
  heard.partial = { start: 0, text: "old" };
  await act(async () => { await vi.advanceTimersByTimeAsync(250); });
  expect(container.querySelector("output")?.textContent).toBe("old");
  let release!: (value: LiveHeard) => void;
  poll.mockReturnValueOnce(new Promise(resolve => { release = resolve; }));
  await act(async () => { await vi.advanceTimersByTimeAsync(250); });
  await toggle();
  expect(stop).toHaveBeenCalledOnce();
  await toggle();
  await act(async () => release({ ...heard, partial: { start: 0, text: "late" } }));
  expect(container.querySelector("output")?.textContent).toBe("");
});
