import { act } from "react";
import { createInstance } from "i18next";
import { I18nextProvider } from "react-i18next";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { talkPrefs } from "../src/lib/talkPrefs";
import { applyUiScale, UI_SCALE_EVENT } from "../src/lib/uiScale";
import { bundles } from "../src/locales/additions";
import type {} from "../src/locales/additions/turnLevel";
import levels from "../src/locales/additions/turnLevel.json";
import { talk, a11y } from "../src/locales/ru.json";
import type {} from "../src/locales/additions/voicelivepanel";
import messages from "../src/locales/additions/voicelivepanel.json";
import { mount } from "./support/mounted";

const { startMicTest, testBusy } = messages.ru.talk;
const device = "USB-" + "Микрофон".repeat(20);
const output = "HDMI-" + "Динамик".repeat(20);
const start = vi.fn<() => Promise<Response>>();
const stop = vi.fn<() => Promise<Response>>();
const capabilities = vi.fn<() => Promise<Response>>();
const writeSelection = vi.fn<(body: { key: string; value: string }) => Promise<Response>>();
const play = vi.fn();
const sink = vi.fn();
const tone = vi.fn();
const stopTrack = vi.fn();
const getUserMedia = vi.fn(async () => ({ getTracks: () => [{ stop: stopTrack }] }));
const requests: { method: string; path: string; body: unknown }[] = [];
const calls = (path: string) => requests.filter((r) => r.path === path);
const json = (data: unknown, status = 200) => new Response(JSON.stringify(data), { status });
const started = () => json({ testing: true });
const stopped = () => json({ seconds: 1, peak: 0.5, path: ".mic-test.wav" });
let running: boolean;
let unmount: (() => Promise<void>) | undefined;
const originalMedia = Object.getOwnPropertyDescriptor(navigator, "mediaDevices");

function pendingResponse() {
  let resolve!: (response: Response) => void;
  const promise = new Promise<Response>((done) => { resolve = done; });
  return { promise, resolve };
}

function viewport(width: number, height: number, percent: number) {
  vi.stubGlobal("innerWidth", width);
  vi.stubGlobal("innerHeight", height);
  act(() => {
    window.dispatchEvent(new Event("resize"));
    applyUiScale(percent);
    window.dispatchEvent(new CustomEvent(UI_SCALE_EVENT, { detail: percent }));
  });
}

beforeEach(() => {
  vi.useFakeTimers();
  vi.clearAllMocks();
  viewport(375, 812, 150);
  running = false;
  requests.length = 0;
  start.mockReset().mockImplementation(async () => started());
  stop.mockReset().mockImplementation(async () => stopped());
  const selection = { live_interrupt: "agent", live_interrupt_ms: "800", live_turn: "timer", live_echo_guard: "duplex" };
  capabilities.mockReset().mockImplementation(async () => json({ asr_label: "Parakeet", selection }));
  writeSelection.mockReset().mockImplementation(async ({ key, value }) => {
    Object.assign(selection, { [key]: value });
    return json(selection);
  });
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    const path = new URL(url, window.location.href).pathname;
    const method = init.method || "GET";
    const body = init.body ? JSON.parse(String(init.body)) : null;
    requests.push({ path, method, body });
    switch (path) {
      case "/settings/ui-lang": return json({});
      case "/setup/status": return json({ active: null });
      case "/setup/catalogue": return json({});
      case "/mcp/status": return json({ agent_connected: false });
      case "/speech/roles": return json({ playing: null, roles: [] });
      case "/listen/record/live": return json({ running, muted: running, lines: [], partial: null, error: null });
      case "/record/level": return json({ level: 0 });
      case "/record/devices": return json({ devices: [device] });
      case "/record/test": return start();
      case "/record/test/stop": return stop();
      case "/speech/listen": return json({ pid: "live" });
      case "/engine/capabilities": return capabilities();
      case "/engine/select": return writeSelection(body);
      case "/speech/say/voice": return json(method === "POST" ? body : { engine: "qwen3-tts", voice: null, params: null });
      case "/voice-gate": return json({ enrolled: false });
      case "/voices": return json({ voices: [], broken: [] });
      case "/engines": return json({ engines: [{
        id: "qwen3-tts", name: "Qwen", seed_modes: ["random"], presets: [],
        params: ["temperature", "top_k", "top_p", "max_tokens", "speed"].map((key) =>
          ({ key, kind: "float", min: 0, max: 100, step: 0.1, default: 1 })),
      }] });
      default: throw new Error(`Unexpected request: ${method} ${path}`);
    }
  });
  vi.stubGlobal("EventSource", class { close() {} });
  const mediaDevices = Object.assign(new EventTarget(), {
    getUserMedia,
    enumerateDevices: async () => [{ kind: "audiooutput", deviceId: "hdmi", label: getUserMedia.mock.calls.length ? output : "" }],
  });
  Object.defineProperty(navigator, "mediaDevices", { configurable: true, value: mediaDevices });
  vi.stubGlobal("AudioContext", class {
    async setSinkId(id: string) { sink(id); }
    currentTime = 0;
    createOscillator = () => ({ frequency: { value: 0 }, connect: (node: AudioNode) => node, start: tone, stop: vi.fn() });
    createGain = () => ({
      gain: { value: 0, setValueAtTime: vi.fn(), linearRampToValueAtTime: vi.fn(), exponentialRampToValueAtTime: vi.fn() },
      connect: vi.fn(),
    });
    createAnalyser = () => ({ connect: (node: AudioNode) => node });
    createMediaElementSource = () => ({ connect: vi.fn() });
    close = vi.fn();
  });
  vi.stubGlobal("Audio", class {
    onended?: () => void;
    src: string;
    constructor(src: string) { this.src = src; }
    async play() { play(this.src); this.onended?.(); }
    pause = vi.fn();
  });
});

afterEach(async () => {
  await unmount?.();
  unmount = undefined;
  if (originalMedia) Object.defineProperty(navigator, "mediaDevices", originalMedia);
  else Reflect.deleteProperty(navigator, "mediaDevices");
  document.documentElement.style.zoom = "";
  localStorage.removeItem("speech.talk.chosen");
  vi.useRealTimers();
  vi.unstubAllGlobals();
  vi.restoreAllMocks();
});

async function page(active = false) {
  running = active;
  const { default: TalkPage } = await import("../src/components/talk/TalkPage");
  const i18n = createInstance();
  await i18n.init({ lng: "ru", resources: { ru: { translation: bundles.ru }, fr: { translation: bundles.fr } } });
  ({ unmount } = await mount(<I18nextProvider i18n={i18n}><TalkPage /></I18nextProvider>));
  await act(async () => { await vi.advanceTimersByTimeAsync(250); });
  return i18n;
}

function find<T extends HTMLElement = HTMLElement>(selector: string): T {
  const node = document.querySelector<T>(selector);
  if (!node) throw new Error(`Missing ${selector}`);
  return node;
}

function button(name: string) {
  const node = Array.from(document.querySelectorAll("button")).find((b) => b.getAttribute("aria-label") === name || b.textContent === name);
  if (!node) throw new Error(`Missing button: ${name}`);
  return node;
}

async function click(target: HTMLElement, trusted = false) {
  await act(async () => {
    const event = new MouseEvent("click", { bubbles: true, cancelable: true });
    if (trusted) Object.defineProperty(event, "isTrusted", { value: true });
    target.dispatchEvent(event);
  });
}

async function key(target: HTMLElement, key: string, shiftKey = false) {
  await act(async () => {
    const event = new KeyboardEvent("keydown", { bubbles: true, cancelable: true, key, shiftKey, code: key === "m" ? "KeyM" : key });
    Object.defineProperty(event, "isTrusted", { value: true });
    target.dispatchEvent(event);
  });
}

async function input(field: HTMLInputElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, value);
    field.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

async function select(field: HTMLSelectElement, value: string) {
  await act(async () => {
    field.value = value;
    field.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

function counts(starts: number, stops: number, plays: number, permissions = 0) {
  expect(calls("/record/test")).toHaveLength(starts);
  expect(calls("/record/test/stop")).toHaveLength(stops);
  expect(play).toHaveBeenCalledTimes(plays);
  expect(getUserMedia).toHaveBeenCalledTimes(permissions);
  expect(calls("/speech/listen")).toHaveLength(0);
  expect(calls("/speech/listen/mute")).toHaveLength(0);
  expect(calls("/speech/listen/text")).toHaveLength(0);
}

it("Live matrix, draft and viewport", async () => {
  const i18n = await page(true);
  const style = find<HTMLSelectElement>(`select[aria-label="${talk.style}"]`);
  expect(Array.from(style.options, (o) => o.value)).toEqual(["aura", "wave", "bars", "radial", "matrix"]);
  const draft = find<HTMLInputElement>("form input");
  await input(draft, "message");
  await key(draft, "m");
  await select(style, "matrix");
  expect(talkPrefs().style).toBe("matrix");
  expect(button(talk.style_matrix).getAttribute("aria-checked")).toBe("true");
  expect(calls("/listen/record/live").some((request) => request.method === "GET")).toBe(true);
  const current = button(i18n.t("talkArchive.current"));
  const archive = button(i18n.t("talkArchive.archive"));
  expect(current.getAttribute("aria-pressed")).toBe("false");
  await click(current);
  expect(current.getAttribute("aria-pressed")).toBe("true");
  expect(archive.getAttribute("aria-pressed")).toBe("false");
  expect(find(`aside[aria-label="${i18n.t("talkArchive.current")}"] ol`).textContent).toContain(talk.empty);
  const back = button(i18n.t("uxliveflow.back"));
  expect(document.activeElement).toBe(back);
  await key(back, "Escape");
  expect(document.querySelector("aside")).toBeNull();
  expect(document.activeElement).toBe(current);
  expect(current.getAttribute("aria-pressed")).toBe("false");
  expect(button(talk.widget).isConnected).toBe(true);
  expect(button(talk.micOff).isConnected).toBe(true);
  expect(button(talk.silence).disabled).toBe(true);
  const trigger = button(talk.settings);
  await click(trigger, true);
  const dialog = find('[role="dialog"]');
  expect(dialog.parentElement?.parentElement).toBe(document.body);
  expect(parseFloat(dialog.style.width) * 1.5).toBeCloseTo(351);
  expect(parseFloat(dialog.style.maxHeight) * 1.5).toBeCloseTo(788);
  expect(dialog.textContent).not.toContain(startMicTest);
  await click(button(talk.tab_voice));
  await click(find('input[type="checkbox"]'));
  expect(calls("/speech/say/voice").filter((r) => r.method === "POST")).toHaveLength(1);
  expect(dialog.querySelectorAll('input[type="number"]').length).toBeGreaterThan(5);
  const last = find<HTMLOptionElement>('[role="dialog"] option[value="smart_turn"]').closest("select")!;
  act(() => last.focus());
  viewport(1440, 900, 150);
  expect(parseFloat(dialog.style.width) * 1.5).toBeLessThanOrEqual(1440);
  expect(parseFloat(dialog.style.maxHeight) * 1.5).toBeCloseTo(876);
  viewport(1440, 900, 100);
  expect(parseFloat(dialog.style.width)).toBeGreaterThan(250);
  expect(parseFloat(dialog.style.maxHeight)).toBeCloseTo(884);
  await act(async () => { await i18n.changeLanguage("fr"); });
  viewport(375, 812, 150);
  await act(async () => { await i18n.changeLanguage("ru"); });
  expect(document.activeElement).toBe(last);
  await select(last, "smart_turn");
  expect(calls("/engine/select")[0].body).toEqual({ key: "live_turn", value: "smart_turn" });
  expect(last.value).toBe("smart_turn");
  await key(last, "Tab");
  expect(document.activeElement).toBe(button(a11y.close));
  await key(button(a11y.close), "Tab", true);
  expect(document.activeElement).toBe(last);
  await key(last, "Escape");
  expect(document.activeElement).toBe(trigger);
  expect(button(talk.unmute).getAttribute("aria-pressed")).toBe("true");
  expect(style.value).toBe("matrix");
  expect(draft.value).toBe("message");
  counts(0, 0, 0);
});

async function openThreshold() {
  await page();
  await click(button(talk.settings));
  await click(button(talk.tab_voice));
  return find<HTMLInputElement>('[role="dialog"] input[type="number"][max="100"][required]');
}

it("edits the threshold under timer, validates percentages and resets independently", async () => {
  const field = await openThreshold();
  const copy = levels.ru.turnLevel;
  expect(field.labels?.[0].textContent).toBe(copy.label);
  expect(document.getElementById(field.getAttribute("aria-describedby")!)?.textContent).toBe(copy.hint);
  expect(field.value).toBe("50");
  act(() => field.focus());
  for (const value of ["", "-1", "101", "2.5"]) {
    await input(field, value);
    await key(field, "Enter");
    expect(field.getAttribute("aria-invalid")).toBe("true");
    expect(find('[role="dialog"] [role="alert"]').textContent).toBe(copy.invalid);
  }
  await input(field, "1");
  await input(field, "100");
  expect(writeSelection).not.toHaveBeenCalled();
  await key(field, "Enter");
  await act(async () => field.blur());
  expect(writeSelection).toHaveBeenCalledTimes(1);
  expect(field.value).toBe("100");
  act(() => field.focus());
  await input(field, "0");
  await act(async () => field.blur());
  expect(field.value).toBe("0");
  await click(button(copy.reset.replace("{{value}}", (0.5).toLocaleString("ru", { style: "percent" }))));
  expect(field.value).toBe("50");
  expect(calls("/engine/select").map(r => r.body)).toEqual(
    ["100", "0", "50"].map(value => ({ key: "live_turn_threshold", value })));
  counts(0, 0, 0);
});

it("keeps failed choices through a neighboring save and retries only the failed key", async () => {
  const field = await openThreshold();
  writeSelection.mockResolvedValueOnce(json({ error: "write denied" }, 409));
  await input(field, "71");
  await key(field, "Enter");
  const turn = find<HTMLOptionElement>('option[value="smart_turn"]').closest("select")!;
  await select(turn, "smart_turn");
  expect(field.value).toBe("71");
  expect(find('[role="dialog"] [role="alert"]').textContent).toContain("write denied");
  await click(button(levels.ru.turnLevel.retry));
  expect(writeSelection).toHaveBeenLastCalledWith({ key: "live_turn_threshold", value: "71" });
  expect(turn.value).toBe("smart_turn");
  expect(find('[role="dialog"]').textContent).not.toContain("write denied");
  expect(find('[role="dialog"]').textContent).not.toContain(levels.ru.turnLevel.retry);
  expect(field.value).toBe("71");
});

it("ignores late snapshots and keeps newer threshold and interruption drafts", async () => {
  const field = await openThreshold();
  const ms = find<HTMLInputElement>('input[type="number"][max="10000"]');
  const old = pendingResponse();
  capabilities.mockReturnValueOnce(old.promise);
  await input(field, "62");
  await key(field, "Enter");
  await input(ms, "1200");
  const pending = pendingResponse();
  writeSelection.mockReturnValueOnce(pending.promise);
  await input(field, "75");
  await key(field, "Enter");
  await input(field, "85");
  await act(async () => pending.resolve(json({ live_turn_threshold: "75" })));
  expect(field.value).toBe("85");
  expect(ms.value).toBe("1200");
  await key(field, "Enter");
  await key(ms, "Enter");
  await act(async () => old.resolve(json({ selection: { live_turn_threshold: "62", live_interrupt_ms: "800", live_interrupt: "agent" } })));
  expect(field.value).toBe("85");
  expect(ms.value).toBe("1200");
  expect(writeSelection).toHaveBeenLastCalledWith({ key: "live_interrupt_ms", value: "1200" });
  expect(writeSelection).toHaveBeenCalledTimes(4);
});

it("tabs and layered Escape", async () => {
  await page();
  const trigger = button(talk.settings);
  await click(trigger);
  const mic = button(talk.tab_mic);
  const voice = button(talk.tab_voice);
  const speaker = button(talk.tab_speaker);
  expect(document.activeElement).toBe(mic);
  for (const [arrow, next] of [["ArrowLeft", speaker], ["Home", mic], ["End", speaker], ["ArrowRight", mic], ["ArrowRight", voice]] as const) {
    await key(document.activeElement as HTMLElement, arrow);
    expect(document.activeElement).toBe(next);
    expect(find('[role="tab"][aria-selected="true"]')).toBe(next);
    expect(document.querySelectorAll('[role="tab"][tabindex="0"]')).toHaveLength(1);
    const panel = find('[role="tabpanel"]:not([hidden])');
    expect(next.getAttribute("aria-controls")).toBe(panel.id);
    expect(panel.getAttribute("aria-labelledby")).toBe(next.id);
  }
  const combo = find<HTMLInputElement>('[role="combobox"]');
  act(() => combo.focus());
  await key(combo, "m");
  await input(combo, "m");
  expect(find('[role="listbox"]').isConnected).toBe(true);
  await key(combo, "Escape");
  expect(document.querySelector('[role="listbox"]')).toBeNull();
  const hint = find('[role="tabpanel"] [role="button"]');
  act(() => hint.focus());
  expect(find('[role="tooltip"]').isConnected).toBe(true);
  await key(hint, "Escape");
  expect(document.querySelector('[role="tooltip"]')).toBeNull();
  expect(trigger.getAttribute("aria-expanded")).toBe("true");
  await key(hint, "Escape");
  expect(document.activeElement).toBe(trigger);
  expect(trigger.getAttribute("aria-expanded")).toBe("false");
  counts(0, 0, 0);
});

it("touch, devices and trust", async () => {
  await page();
  const trigger = button(talk.settings);
  await click(trigger, true);
  const record = button(startMicTest);
  expect(record.hasAttribute("data-person-only")).toBe(true);
  act(() => record.focus());
  await click(record);
  await select(find(`select[aria-label="${talk.device}"]`), device);
  expect(talkPrefs().device).toBe(device);
  expect(find('[role="tabpanel"]:not([hidden]) span.block').textContent).toBe(device);
  await click(button(talk.tab_speaker));
  const names = button(talk.outputNames);
  expect(names.hasAttribute("data-person-only")).toBe(true);
  await click(names);
  counts(0, 0, 0);
  await click(names, true);
  expect(stopTrack).toHaveBeenCalledOnce();
  await select(find(`select[aria-label="${talk.output}"]`), "hdmi");
  expect(find('[role="tabpanel"]:not([hidden]) span.block').textContent).toBe(output);
  const volume = find<HTMLInputElement>('input[type="range"]');
  await input(volume, "0.35");
  expect(talkPrefs()).toMatchObject({ volume: 0.35, output: "hdmi" });
  await click(button(talk.agentMute));
  expect(volume.disabled).toBe(true);
  const test = button(talk.testSpeaker);
  await click(button(talk.agentUnmute));
  act(() => test.focus());
  expect(document.activeElement).toBe(test);
  await click(test);
  expect(sink).toHaveBeenCalledWith("hdmi");
  expect(tone).toHaveBeenCalled();
  const outside = find('[role="dialog"]').parentElement!;
  act(() => { outside.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, pointerType: "touch" })); });
  await click(outside);
  expect(document.querySelector('[role="dialog"]')).toBeNull();
  expect(document.activeElement).toBe(trigger);
  await click(trigger);
  await click(button(a11y.close));
  expect(document.activeElement).toBe(trigger);
  counts(0, 0, 0, 1);
});

it("explicit replay only once", async () => {
  await page();
  await click(button(talk.settings), true);
  await click(button(startMicTest), true);
  await click(button(talk.hearBack));
  viewport(1440, 900, 100);
  counts(1, 0, 0);
  await click(button(talk.hearBack), true);
  expect(play).toHaveBeenCalledWith(expect.stringContaining("/record/test/audio?at="));
  expect(button(startMicTest).isConnected).toBe(true);
  await click(button(a11y.close));
  counts(1, 1, 1);
});

it("late A blocks B", async () => {
  const a = pendingResponse();
  const ending = pendingResponse();
  start.mockReturnValueOnce(a.promise);
  stop.mockReturnValueOnce(ending.promise);
  await page();
  await click(button(talk.settings));
  await click(button(startMicTest), true);
  await unmount!();
  counts(1, 0, 0);
  await page();
  await click(button(talk.settings));
  await click(button(startMicTest), true);
  expect(find('[role="alert"]').textContent).toBe(testBusy);
  counts(1, 0, 0);
  await act(async () => { a.resolve(started()); });
  await click(button(startMicTest), true);
  counts(1, 1, 0);
  await act(async () => { ending.resolve(stopped()); });
  counts(1, 1, 0);
  await click(button(startMicTest), true);
  counts(2, 1, 0);
  await click(button(a11y.close));
  counts(2, 2, 0);
});

it("record_busy", async () => {
  start.mockResolvedValueOnce(json({ error: "record_busy" }, 409));
  await page();
  await click(button(talk.settings));
  await click(button(startMicTest), true);
  expect(find('[role="alert"]').textContent).toBe("record_busy");
  await click(button(a11y.close));
  counts(1, 0, 0);
});

it("not_a_test and retry", async () => {
  stop.mockResolvedValueOnce(json({ error: "not_a_test" }, 409));
  await page();
  await click(button(talk.settings));
  await click(button(startMicTest), true);
  await click(button(talk.hearBack), true);
  expect(find('[role="alert"]').textContent).toBe("not_a_test");
  await click(button(a11y.close));
  counts(1, 1, 0);
  await click(button(talk.settings));
  await click(button(startMicTest), true);
  await click(button(talk.hearBack), true);
  counts(2, 2, 1);
});

it("close during stop", async () => {
  const ending = pendingResponse();
  stop.mockReturnValueOnce(ending.promise);
  await page();
  await click(button(talk.settings));
  await click(button(startMicTest), true);
  await click(button(talk.hearBack), true);
  await click(button(a11y.close));
  counts(1, 1, 0);
  await act(async () => { ending.resolve(stopped()); });
  counts(1, 1, 0);
});

it("discard on device, tab and live", async () => {
  await page();
  await click(button(talk.settings));
  await click(button(startMicTest), true);
  await select(find(`select[aria-label="${talk.device}"]`), device);
  counts(1, 1, 0);
  await click(button(startMicTest), true);
  expect(calls("/record/test")[1].body).toEqual({ device });
  await click(button(talk.tab_voice));
  await click(button(talk.tab_mic));
  counts(2, 2, 0);
  await click(button(startMicTest), true);
  running = true;
  await act(async () => { await vi.advanceTimersByTimeAsync(250); });
  expect(find('[role="dialog"]').textContent).not.toContain(startMicTest);
  counts(3, 3, 0);
  await select(find(`select[aria-label="${talk.device}"]`), "");
  expect(calls("/speech/listen").map((r) => r.method)).toEqual(["DELETE", "POST"]);
});
