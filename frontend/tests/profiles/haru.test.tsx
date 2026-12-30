import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import AssistantPanel from "../../src/components/AssistantPanel";
import TalkControls from "../../src/components/talk/TalkControls";
import { useTalk } from "../../src/components/talk/useTalk";
import { useAloudPlayback } from "../../src/lib/livePlayback";
import { AMPHION, AmphionSupport, HARU, proposeProfile, setTalkPrefs, talkPrefs } from "../../src/lib/talkPrefs";
import { mount } from "../support/mounted";
import { bindDuplex, type DuplexInvoke } from "../../src/lib/nativeDuplex";

const invoke = vi.fn<DuplexInvoke>();
bindDuplex(invoke, () => true, vi.fn());

function Live() {
  useAloudPlayback();
  return <TalkControls talk={useTalk({ fed: false })} />;
}

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
  proposeProfile(null);
});

let epoch = 0;
async function fixture(sampleRate: number, failure = "") {
  const release_id = "579922bb7e8135b6343edf9c66fc33747d59e7da";
  const route_id = "r1-" + "a".repeat(64);
  const targetId = "cpu";
  const route = {
    route_id, model: HARU, family: "haru", engine: "audio.cpp", task: "duplex", mode: "streaming",
    profile_slug: "haru", profile_stage: "duplex", profile_params: { session: {}, request: {} },
    planned_backend: "cpu", backend: failure === "backend" ? null : "cpu", running: true, usable: true,
    selectable: true, release_id, generation: "g", revision: "r",
    requestedTargetId: targetId, plannedTargetId: targetId, runningTargetId: targetId,
    targets: [{ targetId, kind: "cpu", backend: "cpu", state: "ready", requiredBytes: 1, availableBytes: 2 }],
    packages: [{ route_id, unitId: "haru", variant: "q8_0", release_id, generation: "g", revision: "r",
      installed: true, selected: true, busy: false, targetId, files: [{ missing: false }] }],
    duplex: failure === "module" ? undefined : { protocol: "studio.duplex.v1", input_rate: 24000, output_rate: 24000,
      actions: ["played_frames", "interrupt_output", "resume_output"] },
  };
  const session = { session_id: "s", epoch: ++epoch };
  const calls: string[] = [];
  const starts: unknown[] = [];
  const receipts: unknown[] = [];
  const acknowledge = vi.fn(async (frames: number) => ({ played_frames: frames }));
  let deliver!: (event: unknown) => void;
  const streams: { close: () => void }[] = [];
  invoke.mockImplementation(async (operation, body) => {
    if (operation === "start") {
      calls.push("start");
      starts.push(body);
      if (failure === "denied") throw "player_required";
      return { ...session, profile: HARU, starting: true, input: "pcm16", output: "pcm16",
        input_rate: 24000, output_rate: 24000, epoch: failure === "stale" ? -1 : epoch };
    }
    if (operation === "open") {
      streams.push({ close: vi.fn() });
      return { ok: true };
    }
    if (operation === "next") return new Promise(resolve => { deliver = resolve; });
    if (operation === "playback") {
      calls.push("playback");
      receipts.push(body);
      return acknowledge(body.played_frames as number);
    }
    if (operation === "stop") {
      calls.push("stop");
      streams[0].close();
      return { ...session, stopped: true };
    }
    throw new Error(operation);
  });
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    const path = new URL(url, location.href).pathname;
    if (path === "/setup/status") return Response.json({ engine_capabilities: { schema: 1, routes: [route] } });
    if (path === "/chat/models") return Response.json({ assistant: "openrouter", models: [], default: null, has_key: false });
    if (path.startsWith("/speech/listen")) calls.push(init.method + " " + path);
    return Response.json({ running: false, lines: [] });
  });
  vi.stubGlobal("EventSource", class {
    close = vi.fn();
    constructor(url: string) {
      if (url.includes("profile=")) throw new Error(url);
    }
  });
  const mic = vi.fn();
  vi.stubGlobal("navigator", Object.create(navigator, { mediaDevices: { value: { getUserMedia: mic } } }));
  const nodes: { at: number; stop: ReturnType<typeof vi.fn>; data: Float32Array; rate: number }[] = [];
  const graph = { connect: () => graph, gain: { setTargetAtTime: vi.fn(), value: 1 } };
  const clock = {
    currentTime: 0, sampleRate, state: "running", close: vi.fn(),
    getOutputTimestamp: () => ({ contextTime: clock.currentTime }),
    createAnalyser: () => graph, createGain: () => graph,
    createBuffer: (_: number, length: number, rate: number) => {
      const data = new Float32Array(length);
      return { data, rate, copyToChannel: (pcm: Float32Array) => data.set(pcm) };
    },
    createBufferSource: () => ({
      buffer: { data: new Float32Array(), rate: 0 }, connect: vi.fn(), stop: vi.fn(),
      start(at: number) { nodes.push({ at, stop: this.stop, ...this.buffer }); },
    }),
  };
  vi.stubGlobal("AudioContext", class { constructor() { return clock; } });
  setTalkPrefs({ profile: AMPHION, asr: "whisper", device: "original" });
  const view = <AmphionSupport.Provider value={{ installed: true, compatible: true, memory: true, language: true }}>
    <AssistantPanel onClose={vi.fn()} /><Live />
  </AmphionSupport.Provider>;
  const ui = await mount(view);
  const select = ui.container.querySelector<HTMLSelectElement>("select[name=liveProfile]")!;
  async function choose(value: string) {
    select.focus();
    expect(document.activeElement).toBe(select);
    await act(async () => {
      select.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
      select.value = value;
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(select.value).toBe(value);
  }
  const button = ui.container.querySelector("button[data-person-only]")!;
  async function click() {
    const event = new MouseEvent("click", { bubbles: true });
    Object.defineProperty(event, "isTrusted", { value: true });
    await act(async () => { button.dispatchEvent(event); });
  }
  let seq = 0;
  async function emit(kind: string, reply_id: string, extra = {}) {
    await act(async () => { deliver({ ...session, seq: ++seq, kind, reply_id, ...extra }); });
  }
  async function play(id: string, sample: number) {
    await emit("reply_start", id);
    await emit("pcm", id, { sample_rate: 24000, frame_index: 0, samples: Array(3200).fill(sample) });
  }
  return { ui, view, select, choose, click, emit, play, session, nodes, clock, starts, calls, streams, mic, receipts, acknowledge };
}

it.each([44100, 48000])("reports 12 seconds and the final audible second after Haru ends production at %i Hz", async rate => {
  const f = await fixture(rate);
  await f.choose(HARU);
  await f.click();
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
  let output = 0;
  f.clock.getOutputTimestamp = () => ({ contextTime: output });
  await f.emit("reply_start", "long");
  const samples = Array(24000).fill(100);
  for (let second = 0; second < 13; second++) {
    await f.emit("pcm", "long", { sample_rate: 24000, frame_index: second * 24000, samples });
  }
  f.clock.currentTime = 0.5;
  await vi.advanceTimersByTimeAsync(100);
  expect(f.receipts).toEqual([]);
  for (let tick = 1; tick <= 48; tick++) {
    output = f.nodes[0].at + tick / 4 + 0.1 / rate;
    f.clock.currentTime = output + 0.1;
    await vi.advanceTimersByTimeAsync(250);
    expect(f.receipts).toHaveLength(tick);
    expect(f.receipts.at(-1)).toEqual({ ...f.session, reply_id: "long", played_frames: tick * 6000, interrupted: false });
  }
  await f.emit("reply_end", "long", { frames: 13 * 24000 });
  // Producer completion is not a receipt. With a stationary clock none of the
  // remaining second can be credited; then report precisely the heard tail.
  await vi.advanceTimersByTimeAsync(250);
  expect(f.receipts).toHaveLength(48);
  for (let tick = 49; tick <= 52; tick++) {
    output = f.nodes[0].at + tick / 4 + 0.1 / rate;
    f.clock.currentTime = output + 0.1;
    await vi.advanceTimersByTimeAsync(250);
    expect(f.receipts).toHaveLength(tick);
    expect(f.receipts.at(-1)).toEqual({ ...f.session, reply_id: "long", played_frames: tick * 6000, interrupted: false });
  }
  output += 1;
  await vi.advanceTimersByTimeAsync(1000);
  expect(f.receipts).toHaveLength(52);
  await f.click();
  await f.ui.unmount();
});

it.each([200, 409])("serializes a single cut behind late progress (%i) and drops queued progress", async status => {
  const f = await fixture(48000);
  await f.choose(HARU);
  await f.click();
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
  const warning = vi.spyOn(console, "warn").mockImplementation(() => {});
  let settle!: () => void;
  f.acknowledge.mockImplementationOnce(() => new Promise((resolve, reject) => {
    settle = () => status === 200 ? resolve({ played_frames: 1200 }) : reject("stale_reply");
  }));
  await f.play("old", 10);
  f.clock.currentTime = 0.1;
  await vi.advanceTimersByTimeAsync(50);
  f.clock.currentTime = 0.125;
  await vi.advanceTimersByTimeAsync(50);
  f.clock.currentTime = 0.15;
  await f.emit("yield", "old", { receipt_required: true });
  await f.emit("yield", "old", { receipt_required: true });
  await f.play("new", 20);
  expect(f.receipts).toEqual([{ ...f.session, reply_id: "old", played_frames: 1200, interrupted: false }]);
  settle();
  await act(async () => {});
  expect(warning).toHaveBeenCalledTimes(status === 200 ? 0 : 1);
  expect(f.receipts[1]).toEqual({ ...f.session, reply_id: "old", played_frames: 2400, interrupted: true });
  f.clock.currentTime = 0.25;
  await vi.advanceTimersByTimeAsync(100);
  expect(f.receipts).toHaveLength(3);
  expect(f.receipts[2]).toEqual({ ...f.session, reply_id: "new", played_frames: 1200, interrupted: false });
  await f.click();
  await f.ui.unmount();
});

it("stops playback and surfaces rejection of active progress", async () => {
  const f = await fixture(48000);
  await f.choose(HARU);
  await f.click();
  vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] });
  vi.spyOn(console, "error").mockImplementation(() => {});
  const failed = vi.fn();
  window.addEventListener("speech:aloud-error", failed, { once: true });
  f.acknowledge.mockRejectedValueOnce("invalid_frames");
  await f.play("bad", 10);
  f.clock.currentTime = 0.1;
  await act(async () => { await vi.advanceTimersByTimeAsync(150); });
  expect(failed).toHaveBeenCalledTimes(1);
  expect(f.nodes[0].stop).toHaveBeenCalledTimes(1);
  expect(f.receipts).toHaveLength(1);
  await f.ui.unmount();
});

it.each([48000, 44100])("two corrections at %i Hz", async rate => {
  const f = await fixture(rate);
  await f.choose(HARU);
  expect(f.ui.container.querySelector("fieldset [role=status]")).toBeTruthy();
  expect(f.calls).toEqual([]);
  expect(f.mic).not.toHaveBeenCalled();
  expect(talkPrefs().profile).toBe(AMPHION);
  await f.click();
  expect(f.starts).toEqual([{ profile: HARU }]);
  expect(talkPrefs().profile).toBe(HARU);
  for (const [index, frames] of [2100, 470].entries()) {
    const id = String(index);
    await f.play(id, index ? -8192 : 16384);
    const node = f.nodes[index];
    expect(node.rate).toBe(24000);
    expect(node.data).toEqual(new Float32Array(3200).fill(index ? -0.25 : 0.5));
    expect(node.at).toBeGreaterThan(f.clock.currentTime);
    await f.emit("yield", id, { epoch: epoch - 1 });
    if (index) await f.emit("yield", "0");
    expect(node.stop).not.toHaveBeenCalled();
    f.clock.currentTime = (Math.ceil((node.at + frames / 24000) * rate) + 0.1) / rate;
    await f.emit("yield", id, { receipt_required: true });
    expect(node.stop).toHaveBeenCalledTimes(1);
    await f.play(id, 32767);
    expect(f.nodes).toHaveLength(index + 1);
    await act(async () => {});
    expect(f.receipts[index]).toEqual({ ...f.session, reply_id: id, played_frames: frames, interrupted: true });
  }
  await f.play("third", 4096);
  expect(f.nodes[2].data[0]).toBe(0.125);
  expect(f.streams).toHaveLength(1);
  expect(f.streams[0].close).not.toHaveBeenCalled();
  expect(f.calls).toEqual(["start", "playback", "playback"]);
  await f.click();
  await f.ui.unmount();
  expect(f.calls).toEqual(["start", "playback", "playback", "stop"]);
  expect(f.receipts).toHaveLength(2);
});

it.each(["backend", "module"])("reject missing %s", async failure => {
  const f = await fixture(48000, failure);
  expect([...f.select.options].some(option => option.value === HARU)).toBe(false);
  expect(f.calls).toEqual([]);
  await f.ui.unmount();
});

it.each(["denied", "stale"])("keep confirmed choice on %s", async failure => {
  const f = await fixture(48000, failure);
  await f.choose(HARU);
  await f.click();
  expect(f.select.value).toBe(AMPHION);
  expect(talkPrefs()).toMatchObject({ profile: AMPHION, device: "original" });
  await f.ui.unmount();
  const restored = await mount(f.view);
  expect(restored.container.querySelector<HTMLSelectElement>("select[name=liveProfile]")!.value).toBe(AMPHION);
  expect(f.calls).toEqual(["start"]);
  await restored.unmount();
});

it("does not count muted or suspended output", async () => {
  const f = await fixture(48000);
  await f.choose(HARU);
  await f.click();
  await f.play("quiet", 1);
  f.clock.currentTime = 0.1;
  await act(async () => setTalkPrefs({ muted: true }));
  f.clock.currentTime = 0.14;
  await act(async () => setTalkPrefs({ muted: false }));
  f.clock.state = "suspended";
  await f.emit("yield", "quiet", { receipt_required: true });
  await act(async () => {});
  expect(f.receipts).toEqual([expect.objectContaining({ played_frames: 1200 })]);
  await f.click();
  await f.choose("");
  expect(f.starts).toHaveLength(1);
  await f.ui.unmount();
});
