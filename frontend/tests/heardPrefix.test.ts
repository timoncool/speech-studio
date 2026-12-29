import "./support/initialLanguage";
import { act, createElement, useEffect } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useTalk } from "../src/components/talk/useTalk";
import { api, BASE } from "../src/lib/api";
import { LivePlayer, type LiveEvent } from "../src/lib/livePlayback";
import { talkApi } from "../src/lib/talk";
import { mount } from "./support/mounted";

class Events {
  static source: Events;
  onmessage: ((event: MessageEvent<string>) => void) | null = null;
  constructor() { Events.source = this; }
  close() {}
  send(event: LiveEvent) { this.onmessage?.({ data: JSON.stringify(event) } as MessageEvent<string>); }
}

class Node {
  onended: (() => void) | null = null;
  buffer: unknown;
  connect() {}
  start() {}
  stop() {}
}

function audio() {
  const nodes: Node[] = [];
  const context = {
    currentTime: 10, output: 10, state: "running", destination: {},
    getOutputTimestamp() { return { contextTime: this.output, performanceTime: 1 }; },
    createAnalyser: () => ({ connect: (gain: unknown) => gain }),
    createGain: () => ({ gain: { value: 1, setTargetAtTime() {} }, connect() {} }),
    createBuffer: (_channels: number, length: number, rate: number) => ({ duration: length / rate, copyToChannel() {} }),
    createBufferSource: () => { const node = new Node(); nodes.push(node); return node; },
    close: async () => {},
  };
  return { context, nodes, player: new LivePlayer(null, () => context as unknown as AudioContext) };
}

type Call = { op?: string; kind?: string; block?: string; attempt?: number; from?: number; to?: number; end?: string };
let calls: Call[];
let talk: ReturnType<typeof useTalk>;
function Probe() {
  const value = useTalk({ fed: false });
  useEffect(() => { talk = value; });
  return null;
}

const base = { project: "session", block: "one", attempt: 1, aloud: true as const, player: 7 };
const data = btoa(String.fromCharCode(...new Uint8Array(new Float32Array([1, 1, 1, 1]).buffer)));
const send = (player: LivePlayer, event: LiveEvent) => { player.handle(event); Events.source.send(event); };
const tick = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });

beforeEach(() => {
  calls = [];
  vi.useFakeTimers();
  vi.stubGlobal("EventSource", Events);
  vi.spyOn(api, "mcpStatus").mockResolvedValue({ agent_connected: true } as Awaited<ReturnType<typeof api.mcpStatus>>);
  vi.spyOn(talkApi, "heard").mockResolvedValue({ running: false, lines: [], partial: null, error: null, muted: false });
  vi.stubGlobal("fetch", async (input: string, init: RequestInit = {}) => {
    const path = input.slice(BASE.length);
    const call = JSON.parse(String(init.body ?? "{}")) as Call;
    calls.push(call);
    if (path.endsWith("/lease")) {
      if (call.op === "acquire") return Response.json({ lease: "synthetic" });
      if (call.op === "played") return Response.json({ ok: true, played: {
        attempt: call.attempt, frames: call.to, status: call.end === "finished" ? "complete" : call.end === "interrupted" ? "interrupted" : "partial",
        prefix: call.end === "finished" ? "twenty one" : "",
      } });
      return Response.json({ ok: true });
    }
    if (path === "/speech/say/session") return Response.json({ session: "session", open: true, phrases: [
      { id: "one", text: "twenty one", state: "said", first_ms: null, seconds: null },
      { id: "two", text: "twenty one", state: "said", first_ms: null, seconds: null },
    ] });
    throw new Error(`Unexpected synthetic request ${path}`);
  });
});

afterEach(() => { vi.useRealTimers(); vi.restoreAllMocks(); vi.unstubAllGlobals(); });

describe("confirmed live playback", () => {
  it("reports only output time, then interrupts before releasing; written text is not a confirmed prefix", async () => {
    const mounted = await mount(createElement(Probe));
    const { player, context, nodes } = audio();
    await act(async () => {
      send(player, { kind: "hello", id: 7 });
      send(player, { kind: "start", ...base });
      send(player, { kind: "chunk", ...base, from: 0, sr: 4, data });
    });
    await tick(250);
    expect(calls.filter((call) => call.op === "played")).toHaveLength(0);
    expect(talk.turns[0].text).toBe("twenty one");
    expect(talk.evidence[0]).toBeUndefined();
    context.currentTime = 10.8;
    context.output = 10.56;
    await tick(250);
    expect(calls.filter((call) => call.op === "played")).toMatchObject([{ from: 0, to: 2, end: "progress" }]);
    expect(talk.evidence[0]).toMatchObject({ status: "partial", prefix: "" });
    await act(async () => { send(player, { kind: "stop", project: "session", aloud: true }); nodes[0].onended?.(); });
    await tick(1);
    const operations = calls.filter((call) => call.op === "played" || (call.op === "release" && call.kind !== "reader"));
    expect(operations.at(-2)).toMatchObject({ from: 2, to: 2, end: "interrupted" });
    expect(operations.at(-1)?.op).toBe("release");
    expect(talk.evidence[0]).toMatchObject({ status: "interrupted", prefix: "" });
    player.close();
    await mounted.unmount();
  });

  it("confirms a completed second block without merging identical written phrases", async () => {
    const mounted = await mount(createElement(Probe));
    const { player, context, nodes } = audio();
    await act(async () => {
      send(player, { kind: "hello", id: 7 });
      send(player, { kind: "start", ...base });
      send(player, { kind: "start", ...base, block: "two" });
      send(player, { kind: "chunk", ...base, block: "two", from: 0, sr: 4, data });
      send(player, { kind: "end", ...base, block: "two", ok: true, first_ms: 0 });
    });
    context.currentTime = 11.2;
    context.output = 11.2;
    await act(async () => { nodes[0].onended?.(); });
    await tick(1);
    expect(talk.turns.map((turn) => turn.text)).toEqual(["twenty one", "twenty one"]);
    expect(talk.evidence[0]).toBeUndefined();
    expect(talk.evidence[1]).toMatchObject({ status: "complete", prefix: "twenty one" });
    expect(calls.filter((call) => call.op === "played")).toMatchObject([{ block: "two", from: 0, to: 4, end: "finished" }]);
    player.close();
    await mounted.unmount();
  });
});
