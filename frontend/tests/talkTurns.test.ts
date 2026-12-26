import { act, createElement, useEffect } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { useTalk } from "../src/components/talk/useTalk";
import { onLiveEvents, type LiveEvent } from "../src/lib/livePlayback";
import { talkApi, type LiveHeard } from "../src/lib/talk";
import { receiveTalkFeed } from "../src/lib/talkFeed";
import { setTalkPrefs } from "../src/lib/talkPrefs";

const player = vi.hoisted(() => ({ speaking: false, level: () => 0.7, bands: (n: number) => Array<number>(n).fill(0.6) }));
vi.mock("../src/lib/livePlayback", () => ({ onLiveEvents: vi.fn(), aloudPlayback: () => player }));
vi.mock("../src/lib/talkFeed", () => ({ receiveTalkFeed: vi.fn() }));
vi.mock("../src/lib/talkPrefs", () => ({ setTalkPrefs: vi.fn() }));
vi.mock("../src/lib/api", () => ({ api: { mcpStatus: async () => ({ agent_connected: true }) } }));
vi.mock("../src/lib/talk", () => ({
  talkApi: { session: vi.fn(), heard: vi.fn(), level: async () => ({ level: 0.3 }) },
}));
vi.mock("../src/lib/useAfterDownload", () => ({ useAfterDownload: () => ({ waiting: null }) }));
vi.mock("../src/lib/voices", () => ({ errorText: (error: Error) => error.message }));

type Session = Awaited<ReturnType<typeof talkApi.session>>;
function session(project: string, ...phrases: [string, string][]): Session {
  return {
    session: project, open: true,
    phrases: phrases.map(([id, text]) => ({ id, text, state: "said", first_ms: null, seconds: null })),
  };
}

function deferredSession() {
  let resolve!: (value: Session) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<Session>((res, rej) => { resolve = res; reject = rej; });
  vi.mocked(talkApi.session).mockReturnValueOnce(promise);
  return { resolve, reject };
}

let root: Root;
let talk: ReturnType<typeof useTalk>;
let emit: Parameters<typeof onLiveEvents>[0];
let feed: Parameters<typeof receiveTalkFeed>[0];
const unsubscribe = vi.fn();
const disconnect = vi.fn();
const listening: LiveHeard = { running: true, muted: false, lines: [], partial: null, error: null };

function Probe({ fed }: { fed: boolean }) {
  const value = useTalk({ fed });
  useEffect(() => { talk = value; });
  return null;
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.clearAllMocks();
  player.speaking = false;
  vi.mocked(talkApi.session).mockReset();
  vi.mocked(talkApi.heard).mockResolvedValue(listening);
  vi.mocked(onLiveEvents).mockImplementation((listener) => { emit = listener; return unsubscribe; });
  vi.mocked(receiveTalkFeed).mockImplementation((listener) => { feed = listener; return disconnect; });
});

afterEach(async () => {
  await act(async () => { root.unmount(); });
  vi.useRealTimers();
});

async function mount(fed = false) {
  root = createRoot(document.createElement("div"));
  await act(async () => { root.render(createElement(Probe, { fed })); });
}

const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const start = (project: string, block: string): LiveEvent => ({ kind: "start", project, block, aloud: true });
const stop = (project: string): LiveEvent => ({ kind: "stop", project, aloud: true });
const send = (...events: LiveEvent[]) => act(async () => { for (const event of events) emit(event); });

describe("Live conversation turns", () => {
  it("keeps equal words from distinct blocks and projects, not replays even a minute later", async () => {
    await mount();
    vi.mocked(talkApi.session)
      .mockResolvedValueOnce(session("a", ["1", "Да"], ["2", "Да"]))
      .mockResolvedValueOnce(session("b", ["1", "Да"]));
    const first = start("a", "1");
    const restart: LiveEvent = { kind: "restart", project: "a", block: "1", aloud: true };
    const at = Date.now();
    await send(first, first, restart);
    expect(talk.turns).toHaveLength(1);
    await advance(10);
    await send(start("a", "2"));
    await advance(10);
    await send(start("b", "1"));
    const expected = [at, at + 10, at + 20].map((time) => ({ who: "agent", text: "Да", at: time }));
    expect(talk.turns).toEqual(expected);
    vi.setSystemTime(at + 61_000);
    await send({ kind: "hello", id: 2 }, first, restart, start("a", "2"), start("b", "1"));
    expect(talk.turns).toEqual(expected);
    expect(talk.lastAgent).toEqual(expected[2]);
    expect(vi.mocked(talkApi.session).mock.calls).toEqual([["a"], ["b"]]);
  });

  it("inserts a slow answer before the person and the already visible newer answer", async () => {
    await mount();
    await advance(250);
    const slow = deferredSession();
    const fast = deferredSession();
    const at = Date.now();
    await send(start("a", "1"), start("a", "1"));
    const line = { start: 1, end: 2, text: "Ещё?" };
    vi.mocked(talkApi.heard).mockResolvedValue({ ...listening, lines: [line] });
    await advance(250);
    expect(talk.heard).toEqual([line]);
    expect(talk.state).toBe("thinking");
    expect(talk.loudness()).toBe(0.3);
    await advance(1);
    await send(start("b", "1"));
    expect(talkApi.session).toHaveBeenCalledTimes(2);
    await act(async () => { fast.resolve(session("b", ["1", "Да"])); });
    const person = { who: "person", text: "Ещё?", at: at + 250 };
    const latest = { who: "agent", text: "Да", at: at + 251 };
    expect(talk.turns).toEqual([person, latest]);
    expect(talk.saying).toBe("Да");
    await advance(10);
    await act(async () => { slow.resolve(session("a", ["1", "Начнём."])); });
    expect(talk.turns).toEqual([{ who: "agent", text: "Начнём.", at }, person, latest]);
    expect(talk.lastPerson).toEqual(person);
    expect(talk.lastAgent).toEqual(latest);
    expect(talk.state).toBe("listening");
    await send(stop("a"), start("a", "1"));
    expect(talk.saying).toBe("Да");
    await send(stop("b"));
    expect(talk.saying).toBeNull();
    expect(talk.lastAgent).toEqual(latest);
  });

  it("does not resume a stopped phrase on late success or replay", async () => {
    await mount();
    const slow = deferredSession();
    await send(start("a", "1"), stop("a"));
    await act(async () => { slow.resolve(session("a", ["1", "Поздно"])); });
    expect(talk.saying).toBeNull();
    expect(talk.lastAgent?.text).toBe("Поздно");
    await send(start("a", "1"));
    expect(talk.saying).toBeNull();
    expect(talk.turns).toHaveLength(1);
  });

  it("ignores late errors after a newer start or stop and allows a retry", async () => {
    await mount();
    const old = deferredSession();
    const stopped = deferredSession();
    await send(start("a", "1"), start("b", "1"));
    await act(async () => { old.reject(new Error("old")); });
    expect(talk.error).toBeNull();
    await send(stop("b"));
    await act(async () => { stopped.reject(new Error("stopped")); });
    expect(talk.error).toBeNull();
    expect(talk.saying).toBeNull();
    vi.mocked(talkApi.session)
      .mockRejectedValueOnce(new Error("unavailable"))
      .mockResolvedValueOnce(session("b", ["1", "Снова"]));
    await send(start("b", "1"));
    expect(talk.error).toBe("unavailable");
    expect(talk.turns).toHaveLength(0);
    await send(start("b", "1"));
    expect(talk.error).toBeNull();
    expect(talk.saying).toBe("Снова");
    expect(talk.turns).toHaveLength(1);
  });

  it("refetches missing blocks without inventing a turn or waiting for another block", async () => {
    await mount();
    const first = deferredSession();
    const second = deferredSession();
    await send(start("a", "1"), start("a", "2"));
    await act(async () => { second.resolve(session("a", ["2", "Вторая"])); });
    await act(async () => { first.resolve(session("a", ["1", "Первая"])); });
    expect(talk.saying).toBe("Вторая");
    expect(talk.turns.map((turn) => turn.text)).toEqual(["Первая", "Вторая"]);
    vi.mocked(talkApi.session)
      .mockResolvedValueOnce(session("a", ["2", "Вторая"]))
      .mockResolvedValueOnce(session("a", ["3", "Третья"]));
    await send(start("a", "3"));
    expect(talk.saying).toBeNull();
    expect(talk.turns).toHaveLength(2);
    await send(start("a", "3"));
    expect(talk.saying).toBe("Третья");
    expect(talk.turns.map((turn) => turn.text)).toEqual(["Первая", "Вторая", "Третья"]);
  });

  it("keeps playback and control events separate from aloud starts", async () => {
    await mount();
    await send(
      { kind: "lagged", missed: 2 }, { kind: "chosen", aloud: true },
      { kind: "start", project: "editor", block: "1" },
      { kind: "voice", loading: "voice", aloud: true },
      { kind: "asr", engine: "test", label: "test", aloud: true },
    );
    expect(talkApi.session).not.toHaveBeenCalled();
    expect(talk.turns).toHaveLength(0);
    expect(talk.voiceLoading).toBe(true);
    expect(setTalkPrefs).toHaveBeenCalledWith({ asr: "test" });
    player.speaking = true;
    await send({ kind: "voice", loading: null, aloud: true });
    await advance(100);
    expect(talk.voiceLoading).toBe(false);
    expect(talk.state).toBe("speaking");
    expect(talk.loudness()).toBe(0.7);
    expect(talk.bands(2)).toEqual([0.6, 0.6]);
    expect(receiveTalkFeed).not.toHaveBeenCalled();
  });

  it("uses fed levels and releases subscriptions and polling on unmount", async () => {
    await mount(true);
    await act(async () => { feed(true, 0.8, [0.1, 0.2]); });
    await advance(250);
    expect(talk.speaking).toBe(true);
    expect(talk.loudness()).toBe(0.8);
    expect(talk.bands(2)).toEqual([0.1, 0.2]);
    const pending = deferredSession();
    await send(start("a", "1"));
    await act(async () => { root.unmount(); });
    expect(unsubscribe).toHaveBeenCalledOnce();
    expect(disconnect).toHaveBeenCalledOnce();
    await advance(500);
    expect(talkApi.heard).toHaveBeenCalledOnce();
    await mount();
    vi.mocked(talkApi.session).mockResolvedValueOnce(session("a", ["1", "Новая"]));
    await send(start("a", "1"));
    await act(async () => { pending.resolve(session("a", ["1", "Старая"])); });
    expect(talk.saying).toBe("Новая");
    expect(talk.turns.map((turn) => turn.text)).toEqual(["Новая"]);
  });
});
