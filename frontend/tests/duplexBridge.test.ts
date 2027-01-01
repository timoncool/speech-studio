vi.mock("../src/lib/duplexPlayback", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/duplexPlayback")>(),
  duplexSupport: async () => ({ binding: { model: TEST_PROFILE } }),
}));
import "./support/initialLanguage";
import { act, createElement, useLayoutEffect } from "react";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { connectDuplex } from "../src/acting-editor";
import { useStore } from "../src/store";
import { useTalk } from "../src/components/talk/useTalk";
import { useAloudPlayback } from "../src/lib/livePlayback";
import type { DuplexInvoke } from "../src/lib/nativeDuplex";
import { pendingProfile, proposeProfile, talkPrefs } from "../src/lib/talkPrefs";
const TEST_PROFILE = "fixture-voice";
import { mount } from "./support/mounted";

const invoke = vi.fn<DuplexInvoke>();
let epoch = 0;
let talk: ReturnType<typeof useTalk>;
function Probe() {
  useAloudPlayback();
  const current = useTalk({ fed: false });
  useLayoutEffect(() => { talk = current; });
  return null;
}

const show = () => mount(createElement(Probe));
const identity = () => ({ session_id: "native", epoch });
const session = () => ({ ...identity(), profile: TEST_PROFILE, starting: true, live: false, muted: false,
  input: "pcm16", output: "pcm16", input_rate: 24000, output_rate: 24000 });
const http = vi.fn(async () => Response.json({ running: false, lines: [] }));

beforeEach(() => {
  useStore.setState({ stage: "ready", mode: "talk" });
  epoch++;
  http.mockClear();
  vi.stubGlobal("fetch", http);
  vi.stubGlobal("EventSource", class {
    constructor(url: string) { if (url.includes("profile=")) throw new Error(url); }
    close = vi.fn();
  });
  invoke.mockReset().mockImplementation(async (op, body) => {
    if (op === "start") return session();
    if (op === "open") return { ok: true };
    if (op === "next") return new Promise(() => {});
    if (op === "stop") return { ...body, stopped: true };
    throw new Error(op);
  });
  proposeProfile({ profile: TEST_PROFILE });
});

afterEach(() => {
  expect(http.mock.calls.flat().map(String).some(url => url.includes("/speech/listen"))).toBe(false);
  vi.unstubAllGlobals();
  localStorage.clear();
  proposeProfile(null);
});

it("refuses missing IPC without opening classic Live", async () => {
  const ui = await show();
  await act(async () => { await talk.toggleMic(); });
  expect(talk.error).toBeTruthy();
  expect(talk.running).toBe(false);
  expect(talkPrefs().profile).toBeUndefined();
  await ui.unmount();
});

describe("connected main document", () => {
beforeAll(() => {
  connectDuplex(invoke);
  expect(() => connectDuplex(invoke)).toThrow();
});

it.each(["speech", "listening"] as const)("does not let the %s route use the Live grant", async mode => {
  useStore.setState({ mode });
  const ui = await show();
  await act(async () => { await talk.toggleMic(); });
  expect(invoke).not.toHaveBeenCalled();
  expect(talk.running).toBe(false);
  expect(talk.error).toBeTruthy();
  await ui.unmount();
});

it.each(["start", "open", "next"] as const)("fails closed on owner rejection at %s", async failure => {
  const ui = await show();
  if (failure !== "start") invoke.mockResolvedValueOnce(session());
  if (failure === "next") invoke.mockResolvedValueOnce({ ok: true });
  invoke.mockRejectedValueOnce("player_required");
  await act(async () => { await talk.toggleMic(); });
  expect(talk.error).toBeTruthy();
  expect(talk.running).toBe(false);
  expect(talkPrefs().profile).toBe(failure === "next" ? TEST_PROFILE : undefined);
  if (failure === "start") expect(invoke).toHaveBeenCalledOnce();
  else expect(invoke).toHaveBeenLastCalledWith("stop", identity());
  await ui.unmount();
});

it.each(["change", "cancel", "unmount", "departure"])("revokes delayed start on %s", async reason => {
  const ui = await show();
  let resolve!: (value: unknown) => void;
  invoke.mockImplementationOnce(() => new Promise(done => { resolve = done; }));
  const next = {};
  let pending!: Promise<void>;
  await act(async () => { pending = talk.toggleMic(); });
  if (reason === "unmount") await ui.unmount();
  else await act(async () => {
    if (reason === "change") proposeProfile(next);
    if (reason === "cancel") await talk.toggleMic();
    if (reason === "departure") window.dispatchEvent(new Event("pagehide"));
  });
  await act(async () => { resolve(session()); await pending; });
  expect(invoke.mock.calls).toEqual([["start", { profile: TEST_PROFILE }], ["stop", identity()]]);
  expect(talkPrefs().profile).toBeUndefined();
  if (reason === "change") expect(pendingProfile()).toBe(next);
  if (reason === "departure") window.dispatchEvent(new Event("pageshow"));
  if (reason !== "unmount") await ui.unmount();
});

it("ignores a late open and stops the exact session before confirmation", async () => {
  const ui = await show();
  let resolve!: (value: unknown) => void;
  invoke.mockResolvedValueOnce(session()).mockImplementationOnce(() => new Promise(done => { resolve = done; }));
  await act(async () => { await talk.toggleMic(); });
  expect(talkPrefs().profile).toBeUndefined();
  await act(async () => { proposeProfile({}); });
  expect(invoke).toHaveBeenLastCalledWith("stop", identity());
  await act(async () => { resolve({ ok: true }); });
  expect(invoke).toHaveBeenCalledTimes(3);
  expect(talkPrefs().profile).toBeUndefined();
  expect(talk.running).toBe(false);
  await ui.unmount();
});
});
