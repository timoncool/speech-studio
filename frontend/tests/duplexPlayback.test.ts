let hasModel = true;
vi.mock("../src/lib/duplexPlayback", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/duplexPlayback")>(),
  duplexSupport: async () => (hasModel ? { binding: { model: TEST_PROFILE, route_id: "test", Renderer: () => null, rules: { session: {}, request: {} } } } : { problem: "haru.install" }),
}));
import { act, createElement as h, Fragment } from "react";
import { afterEach, expect, it, vi } from "vitest";
import AssistantPanel from "../src/components/AssistantPanel";
import TalkControls from "../src/components/talk/TalkControls";
import { useTalk } from "../src/components/talk/useTalk";
import { LivePlayer, useAloudPlayback } from "../src/lib/livePlayback";
import { bindDuplex, type DuplexInvoke } from "../src/lib/nativeDuplex";
import { setTalkPrefs } from "../src/lib/talkPrefs";
const TEST_PROFILE = "fixture-voice";
import { mount } from "./support/mounted";

function Controls() {
  useAloudPlayback();
  return h(TalkControls, { talk: useTalk({ fed: false }) });
}

const invoke = vi.fn<DuplexInvoke>();
bindDuplex(invoke, () => true, vi.fn());

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
});

it.each(["duplex", "classic", "absent"])("explicit Live: %s", async mode => {
  const requests: RequestInit[] = [];
  const calls: string[] = [];
  invoke.mockReset().mockImplementation(async (op, body) => {
    if (op === "start") return { ...body, session_id: "a", epoch: 1, input: "pcm16", output: "pcm16",
      input_rate: 24000, output_rate: 24000, starting: true };
    if (op === "open") return { ok: true };
    if (op === "next") return new Promise(() => {});
    if (op === "mute") return { session_id: "a", epoch: 1, muted: true };
    if (op === "stop") return { ...body, stopped: true };
    throw new Error(op);
  });
  const sources = new Set<object>();
  let subscriptions = 0;
  vi.stubGlobal("EventSource", class {
    constructor(url: string) {
      if (new URL(url, location.href).pathname !== "/speech/live") return;
      subscriptions++;
      sources.add(this);
    }
    close() { sources.delete(this); }
  });
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    const path = new URL(url, location.href).pathname;
    calls.push(path);
    if (path === "/speech/listen") requests.push(init);
    if (path === "/chat/models") return Response.json({ assistant: "openrouter", models: [], default: null, has_key: false });
    if (path === "/speech/listen/mute") return Response.json({ muted: true });
    return Response.json({ pid: "local", lines: [], running: requests.length === 1 });
  });
  const mic = vi.fn(() => { throw new Error("unexpected microphone access"); });
  vi.stubGlobal("navigator", Object.create(navigator, { mediaDevices: { value: { getUserMedia: mic } } }));
  setTalkPrefs({ asr: "whisper", profile: undefined });
  hasModel = mode !== "absent";
  const view = (key: number) => h(Fragment, null, h(AssistantPanel, { key, onClose: vi.fn() }), h(Controls));
  const ui = await mount(view(0));
  const choice = () => ui.container.querySelector<HTMLSelectElement>("select[name=liveProfile]")!;
  expect(choice().labels?.[0]?.textContent).toBeTruthy();
  const select = async (value: string) => {
    const field = choice();
    field.focus();
    expect(document.activeElement).toBe(field);
    await act(async () => {
      field.dispatchEvent(new KeyboardEvent("keydown", { key: value ? "ArrowDown" : "ArrowUp", bubbles: true }));
      field.value = value;
      field.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(choice().value).toBe(value);
  };
  const profile = TEST_PROFILE;
  if (mode === "absent") expect(choice().options.length).toBe(1);
  else {
    await select(profile);
    if (mode === "classic") await select("");
  }
  await ui.rerender(view(1));
  expect(choice().value).toBe(mode === "duplex" ? profile : "");
  expect(requests).toHaveLength(0);
  expect(invoke).not.toHaveBeenCalled();
  expect(mic).not.toHaveBeenCalled();
  const live = ui.container.querySelector<HTMLButtonElement>("button[data-person-only]")!;
  expect(live.getAttribute("aria-label")).toBeTruthy();
  const click = async (button: Element) => {
    const event = new MouseEvent("click", { bubbles: true });
    Object.defineProperty(event, "isTrusted", { value: true });
    await act(async () => { button.dispatchEvent(event); });
  };
  await click(live);
  if (mode === "duplex") {
    expect(requests).toHaveLength(0);
    expect(invoke.mock.calls[0]).toEqual(["start", { profile }]);
  } else {
    expect(requests.map(r => r.method)).toEqual(["POST"]);
    const body = JSON.parse(String(requests[0].body));
    expect(body.engine).toBe("whisper");
    expect(body).not.toHaveProperty("profile");
  }
  await click(ui.container.querySelector('button[aria-pressed="false"]')!);
  expect(ui.container.querySelector('button[aria-pressed="true"]')).toBeTruthy();
  expect(calls.filter(path => path === "/speech/listen/mute")).toHaveLength(mode === "duplex" ? 0 : 1);
  await click(live);
  expect(sources.size).toBe(1);
  expect(subscriptions).toBe(1);
  const count = calls.length;
  await ui.unmount();
  expect(calls).toHaveLength(count);
  expect(sources.size).toBe(0);
  expect(requests.map(r => r.method)).toEqual(mode === "duplex" ? [] : ["POST", "DELETE"]);
  const session = { session_id: "a", epoch: 1 };
  expect(invoke.mock.calls).toEqual(mode === "duplex" ? [
    ["start", { profile }], ["open", { ...session, profile }], ["next", session],
    ["mute", { ...session, toggle: true }], ["stop", session],
  ] : []);
  expect(mic).not.toHaveBeenCalled();
});

it.each([44100, 96000])("yield at output clock %i Hz", async sampleRate => {
  let time = 0;
  const graph = { connect: () => graph, gain: { setTargetAtTime: vi.fn(), value: 1 } };
  const stop = vi.fn();
  const ctx = {
    sampleRate, currentTime: 0, state: "running",
    getOutputTimestamp: () => ({ contextTime: time }),
    createAnalyser: () => graph, createGain: () => graph,
    createBuffer: (_: number, size: number) => ({ duration: size / 48000, copyToChannel: vi.fn() }),
    createBufferSource: () => ({ connect: vi.fn(), start: vi.fn(), stop }),
    close: vi.fn(),
  };
  const player = new LivePlayer(null, () => ctx as unknown as AudioContext);
  player.handle({ kind: "hello", id: 2 });
  const feedback = vi.fn(async () => {});
  expect(() => player.openDuplex(1, "s", 1, feedback)).toThrow();
  const stream = player.openDuplex(2, "s", 1, feedback);
  const reply = { session_id: "s", epoch: 1, reply_id: "one", attempt: 1 };
  const pcm = new Int16Array(48000);
  stream.start(reply);
  stream.pcm(reply, 0, pcm);
  stream.pcm(reply, 48000, pcm);
  time = 0.55;
  stream.yield(reply);
  expect(stop).toHaveBeenCalledTimes(2);
  await Promise.resolve();
  expect(feedback).toHaveBeenCalledWith(reply, 24000, true);
  const next = { ...reply, reply_id: "two", attempt: 2 };
  stream.start(next);
  stream.pcm(next, 0, pcm);
  stream.start(reply);
  stream.yield(reply);
  stream.yield({ ...next, epoch: 0 });
  expect(player.speaking).toBe(true);
  stream.stop();
  stream.start({ ...next, attempt: 3 });
  stream.pcm({ ...next, attempt: 3 }, 0, pcm);
  expect(player.speaking).toBe(false);
  const retry = player.openDuplex(2, "s", 2, feedback);
  const fresh = { ...reply, epoch: 2 };
  retry.start(fresh);
  retry.end(fresh);
  const last = { ...next, epoch: 2 };
  retry.start(last);
  retry.pcm(last, 0, pcm);
  stream.stop();
  expect(player.speaking).toBe(true);
  ctx.state = "suspended";
  player.setVolume(0);
  ctx.state = "running";
  retry.stop();
  await Promise.resolve();
  expect(feedback).toHaveBeenLastCalledWith(last, 0, true);
  player.close();
});
