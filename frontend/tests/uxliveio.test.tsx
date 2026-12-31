import { act, type ComponentProps } from "react";
import { createInstance } from "i18next";
import { I18nextProvider } from "react-i18next";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import TalkControls from "../src/components/talk/TalkControls";
import { setTalkPrefs, talkPrefs } from "../src/lib/talkPrefs";
import { bundles } from "../src/locales/additions";
import { talk as baseTalk, a11y } from "../src/locales/en.json";
import messages from "../src/locales/additions/uxliveio.json";
import panel from "../src/locales/additions/voicelivepanel.json";
import type {} from "../src/locales/additions/uxliveio";
import type {} from "../src/locales/additions/voicelivepanel";
import { mount, unmountAll } from "./support/mounted";

vi.mock("../src/lib/liveModel", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/liveModel")>(),
  liveRoutes: async () => [],
}));

const talk = { ...baseTalk, ...panel.en.talk };
const { uxliveio } = messages.en;
const original = Object.getOwnPropertyDescriptor(navigator, "mediaDevices");
const trackStop = vi.fn();
const permission = vi.fn(async () => ({ getTracks: () => [{ stop: trackStop }] }));
const tone = vi.fn();
const close = vi.fn();
const toggleMic = vi.fn();
const relisten = vi.fn();
const requests: string[] = [];
let connected: boolean;
let named: boolean;
let denied: boolean;

class Context {
  currentTime = 0;
  createAnalyser = () => ({ connect: (node: AudioNode) => node });
  createGain = () => ({
    gain: { value: 0, setValueAtTime: vi.fn(), linearRampToValueAtTime: vi.fn(), exponentialRampToValueAtTime: vi.fn() },
    connect: vi.fn(),
  });
  createOscillator = () => ({ frequency: { value: 0 }, connect: (node: AudioNode) => node, start: tone, stop: vi.fn() });
  close = close;
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.clearAllMocks();
  requests.length = 0;
  connected = true;
  named = true;
  denied = false;
  vi.stubGlobal("AudioContext", class extends Context { async setSinkId() {} });
  Object.defineProperty(navigator, "mediaDevices", { configurable: true, value: Object.assign(new EventTarget(), {
    getUserMedia: permission,
    enumerateDevices: async () => connected ? [{ kind: "audiooutput", deviceId: "usb", label: named ? "USB audio" : "" }] : [],
  }) });
  vi.stubGlobal("fetch", async (url: string) => {
    const path = new URL(url, location.href).pathname;
    requests.push(path);
    switch (path) {
      case "/engine/capabilities": return Response.json({ asr_label: "Parakeet" });
      case "/record/devices": return Response.json({ devices: connected ? ["USB mic"] : ["Other"] });
      case "/record/test": return denied ? Response.json({ error: "access denied" }, { status: 403 }) : Response.json({ testing: true });
      case "/record/test/stop": return Response.json({ seconds: 1, peak: 0.5 });
      case "/record/level": return Response.json({ level: 0.5 });
      default: throw new Error(path);
    }
  });
});

afterEach(async () => {
  await unmountAll();
  if (original) Object.defineProperty(navigator, "mediaDevices", original);
  else Reflect.deleteProperty(navigator, "mediaDevices");
  localStorage.removeItem("speech.talk.chosen");
  vi.useRealTimers();
  vi.unstubAllGlobals();
  expect(toggleMic).not.toHaveBeenCalled();
  expect(relisten).not.toHaveBeenCalled();
  expect(requests.some(path => path.startsWith("/speech/") || path.includes("/audio"))).toBe(false);
});

function button(name: string) {
  const button = Array.from(document.querySelectorAll("button")).find(b => b.textContent === name || b.getAttribute("aria-label") === name);
  if (!button) throw new Error("Missing button: " + name);
  return button;
}

async function click(name: string) {
  await act(async () => {
    const event = new MouseEvent("click", { bubbles: true });
    Object.defineProperty(event, "isTrusted", { value: true });
    button(name).dispatchEvent(event);
  });
}

async function open(running = false) {
  const i18n = createInstance();
  await i18n.init({ lng: "en", resources: { en: { translation: bundles.en } } });
  const state = { running, profile: {}, toggleMic, relisten } as unknown as ComponentProps<typeof TalkControls>["talk"];
  await mount(<I18nextProvider i18n={i18n}><TalkControls talk={state} /></I18nextProvider>);
  await click(talk.settings);
}

async function connect(value: boolean) {
  connected = value;
  await act(async () => { navigator.mediaDevices.dispatchEvent(new Event("devicechange")); });
}

it("retries denied input, meters only on request and stops without replay", async () => {
  denied = true;
  await open();
  expect(requests).not.toContain("/record/level");
  await click(talk.startMicTest);
  expect(document.body.textContent).toContain(uxliveio.access);
  expect(requests).not.toContain("/record/test/stop");
  denied = false;
  await click(talk.startMicTest);
  expect(document.body.textContent).not.toContain(uxliveio.access);
  expect(requests).toContain("/record/level");
  await click(uxliveio.stop);
  await act(async () => { await vi.advanceTimersByTimeAsync(200); });
  expect(requests.filter(path => path === "/record/level")).toHaveLength(1);
  expect(requests.at(-1)).toBe("/record/test/stop");
  expect(tone).not.toHaveBeenCalled();
});

it("keeps disconnected choices, stops capture and closes the test sink on tab change", async () => {
  setTalkPrefs({ device: "USB mic", output: "usb" });
  await open();
  await click(talk.startMicTest);
  await connect(false);
  expect(requests).toContain("/record/test/stop");
  expect(document.body.textContent).toContain(uxliveio.missing);
  await click(talk.tab_speaker);
  expect(button(talk.testSpeaker).disabled).toBe(true);
  expect(talkPrefs()).toMatchObject({ device: "USB mic", output: "usb" });
  await connect(true);
  expect(tone).not.toHaveBeenCalled();
  await click(talk.testSpeaker);
  expect(tone).toHaveBeenCalled();
  await click(talk.tab_mic);
  expect(close).toHaveBeenCalledOnce();
});

it("recovers from denied names and releases even a late permission grant", async () => {
  named = false;
  permission.mockRejectedValueOnce(new DOMException("Denied", "NotAllowedError"));
  await open();
  await click(talk.tab_speaker);
  expect(permission).not.toHaveBeenCalled();
  await click(talk.outputNames);
  expect(document.body.textContent).toContain(uxliveio.access);
  let grant!: () => void;
  permission.mockImplementationOnce(() => new Promise(resolve => {
    grant = () => resolve({ getTracks: () => [{ stop: trackStop }] });
  }));
  await click(talk.outputNames);
  await click(a11y.close);
  await act(async () => grant());
  expect(trackStop).toHaveBeenCalledOnce();
});

it("only offers system output without sink support", async () => {
  vi.stubGlobal("AudioContext", Context);
  setTalkPrefs({ output: "usb" });
  await open();
  await click(talk.tab_speaker);
  const select = document.querySelector<HTMLSelectElement>('select[aria-label="' + talk.output + '"]')!;
  expect(select.disabled).toBe(true);
  expect(select.value).toBe("");
  expect(document.body.textContent).toContain(talk.outputUnsupported);
  await click(talk.testSpeaker);
  await click(a11y.close);
  expect(close).toHaveBeenCalledOnce();
});

it("never starts a test or restarts an active call on unplug", async () => {
  setTalkPrefs({ device: "USB mic" });
  await open(true);
  await connect(false);
  expect(document.body.textContent).not.toContain(talk.startMicTest);
  await click(talk.tab_speaker);
  expect(document.body.textContent).not.toContain(talk.testSpeaker);
  expect(requests).not.toContain("/record/test/stop");
  expect(permission).not.toHaveBeenCalled();
});
