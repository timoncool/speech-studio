import "./support/initialLanguage";
import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { useTalk } from "../src/components/talk/useTalk";
import * as playback from "../src/lib/livePlayback";
import { AMPHION, AmphionSupport, HARU, setTalkPrefs } from "../src/lib/talkPrefs";
import { mount } from "./support/mounted";
import { bindDuplex, type DuplexInvoke } from "../src/lib/nativeDuplex";

const invoke = vi.fn<DuplexInvoke>();
bindDuplex(invoke, () => true, vi.fn());

vi.mock("../src/lib/duplexPlayback", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/duplexPlayback")>(),
  haruSupport: async () => ({ binding: {} }),
}));

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
});

let epoch = 0;
it.each([HARU, AMPHION] as const)("%s keeps one turn per reply and reports the audible tail", async profile => {
  vi.useFakeTimers();
  const rate = profile === HARU ? 24000 : 48000;
  let clock = 0;
  const nodes: { onended?: () => void; stop: ReturnType<typeof vi.fn> }[] = [];
  const graph = { connect: () => graph, gain: { value: 1 } };
  const player = new playback.LivePlayer(null, () => ({
    sampleRate: 48000, currentTime: 0, state: "running",
    getOutputTimestamp: () => ({ contextTime: clock }),
    createAnalyser: () => graph, createGain: () => graph,
    createBuffer: () => ({ copyToChannel: vi.fn() }),
    createBufferSource: () => {
      const node = { connect: vi.fn(), start: vi.fn(), stop: vi.fn() };
      nodes.push(node);
      return node;
    },
    close: vi.fn(),
  }) as unknown as AudioContext);
  vi.spyOn(playback, "aloudPlayback").mockReturnValue(player);
  let deliver!: (event: unknown) => void;
  vi.stubGlobal("EventSource", class {
    constructor(url: string) { if (url.includes("profile=")) throw new Error(url); }
    close = vi.fn();
  });
  const receipts: unknown[] = [];
  invoke.mockImplementation(async (op, body) => {
    if (op === "start")
      return { session_id: "s", epoch: ++epoch, profile, starting: true,
        input: "pcm16", output: "pcm16", input_rate: profile === HARU ? rate : 16000, output_rate: rate };
    if (op === "open") return { ok: true };
    if (op === "next") return new Promise(resolve => { deliver = resolve; });
    if (op === "stop") return { ...body, stopped: true };
    if (op === "playback") {
      receipts.push(body);
      return { played_frames: body.played_frames };
    }
    throw new Error(op);
  });
  vi.stubGlobal("fetch", async (url: string) => {
    if (url.includes("/speech/listen")) throw new Error(url);
    return Response.json({ running: false, lines: [] });
  });
  setTalkPrefs({ profile });
  let talk!: ReturnType<typeof useTalk>;
  function View() {
    talk = useTalk({ fed: false });
    return null;
  }
  const ui = await mount(<AmphionSupport.Provider value={{ compatible: true, installed: true, memory: true, language: true }}>
    <View />
  </AmphionSupport.Provider>);
  await act(async () => { await talk.toggleMic(); });
  const emit = async (seq: number, kind: string, data = {}, reply_id = "a") => {
    deliver({ session_id: "s", epoch, seq, kind, reply_id, ...data });
    await vi.advanceTimersByTimeAsync(0);
  };
  const pcm = { sample_rate: rate, frame_index: 0, samples: Array(rate / 10).fill(123) };
  await act(async () => {
    await emit(1, "reply_start");
    await emit(2, "text", { text: "one" });
    await emit(2, "text", { text: "duplicate" });
    await emit(3, "text", { text: "wrong", epoch: epoch - 1 });
    await emit(3, "text", { text: " turn" });
    await emit(4, "pcm", pcm);
    await emit(5, "reply_end", { frames: rate / 10 });
    await emit(6, "text", { text: "late" });
    nodes[0].onended!();
    clock = 0.1;
    await vi.advanceTimersByTimeAsync(50);
  });
  expect(talk.turns).toEqual([{ who: "agent", text: "one turn", at: expect.any(Number) }]);
  expect(talk.evidence).toEqual([undefined]);
  expect(receipts).toEqual([{ session_id: "s", epoch, reply_id: "a", played_frames: rate / 20, interrupted: false }]);
  await act(async () => {
    clock = 0.16;
    await vi.advanceTimersByTimeAsync(100);
    await emit(7, "reply_start", {}, "b");
    await emit(8, "text", { text: "wrong" });
    await emit(9, "text", { text: "two" }, "b");
    await emit(10, "yield", { receipt_required: profile === HARU }, "b");
    await emit(11, "reply_end", {}, "b");
    await emit(12, "reply_start", {}, "empty");
    await emit(13, "reply_end", { frames: 0 }, "empty");
  });
  expect(receipts.slice(1)).toEqual([
    { session_id: "s", epoch, reply_id: "a", played_frames: rate / 10, interrupted: false },
    ...(profile === HARU ? [{ session_id: "s", epoch, reply_id: "b", played_frames: 0, interrupted: true }] : []),
  ]);
  expect(talk.turns.map(turn => turn.text)).toEqual(["one turn", "two"]);
  expect(talk.saying).toBeNull();
  const old = deliver;
  await act(async () => { await talk.toggleMic(); });
  await act(async () => { await talk.toggleMic(); });
  await act(async () => {
    await emit(1, "reply_start");
    old({ session_id: "s", epoch: epoch - 1, seq: 14, kind: "text", reply_id: "a", text: "old" });
    await emit(2, "text", { text: "fresh" });
    await emit(3, "reply_end", { frames: 0 });
    await emit(4, "session_end");
  });
  expect(talk.turns.map(turn => turn.text)).toEqual(["fresh"]);
  expect(talk.running).toBe(false);
  const before = receipts.length;
  await act(async () => { await talk.toggleMic(); });
  await act(async () => {
    clock = 0;
    await emit(1, "reply_start");
    await emit(2, "pcm", { ...pcm, samples: Array(3200).fill(17) });
    await emit(3, "reply_end", { frames: 3200 });
    await emit(4, "reply_start", {}, "b");
    await emit(5, "pcm", pcm, "b");
    await emit(6, "reply_end", { frames: rate / 10 }, "b");
    await emit(7, "session_end");
    nodes[1].onended!();
    nodes[2].onended!();
    clock = 0.05 + 800 / rate;
    await vi.advanceTimersByTimeAsync(50);
  });
  expect(nodes[1].stop).not.toHaveBeenCalled();
  expect(talk.running).toBe(true);
  expect(receipts.slice(before)).toEqual([expect.objectContaining({ reply_id: "a", played_frames: 800 })]);
  await act(async () => {
    clock = 0.05 + 3200 / rate + 0.1 / rate;
    await vi.advanceTimersByTimeAsync(100);
    clock = 0.5;
    await vi.advanceTimersByTimeAsync(100);
  });
  expect(receipts.slice(before + 1)).toEqual([
    { session_id: "s", epoch, reply_id: "a", played_frames: 3200, interrupted: false },
    { session_id: "s", epoch, reply_id: "b", played_frames: rate / 10, interrupted: false },
  ]);
  expect(talk.running).toBe(false);
  await act(async () => { await talk.toggleMic(); });
  await act(async () => {
    clock = 0;
    await emit(1, "reply_start");
    await emit(2, "pcm", pcm);
    await emit(3, "reply_end", { frames: rate / 10 });
    await talk.toggleMic();
    clock = 1;
    await vi.advanceTimersByTimeAsync(100);
  });
  expect(nodes[3].stop).toHaveBeenCalledOnce();
  expect(receipts).toHaveLength(before + 3);
  await ui.unmount();
  player.close();
});
