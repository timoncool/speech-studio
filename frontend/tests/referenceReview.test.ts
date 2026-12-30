import { act, createElement } from "react";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import ActingAudition from "../src/components/performance/ActingAudition";
import { ActingContext, type ActingEditor } from "../src/lib/performance/editor";
import { createAudition } from "../src/lib/performance/managedTake";
import { referenceTarget, reviewReference } from "../src/lib/performance/referenceReview";
import { connectPerformance, currentWindow, ownerFor, type PerformanceIPC } from "../src/lib/performance/transport";
import type { Block, SpeechProject } from "../src/lib/speech";
import { mount } from "./support/mounted";

vi.mock("react-i18next", async original => ({
  ...await original<typeof import("react-i18next")>(),
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }),
}));
vi.mock("../src/lib/i18n", () => ({ default: { language: "en" } }));
const voice = vi.hoisted(() => ({
  name: "voice", revision: "v1", audio_revision: "a1", size: 48044, transcript: "Exact.", card: { kind: "clone", consent: "own" },
}));
vi.mock("../src/lib/voices", () => ({
  useVoices: () => ({ listing: { broken: [], voices: [voice] } }),
}));

function wav() {
  const bytes = new ArrayBuffer(48044);
  const view = new DataView(bytes);
  view.setUint32(0, 0x52494646);
  view.setUint32(4, bytes.byteLength - 8, true);
  view.setUint32(8, 0x57415645);
  view.setUint32(12, 0x666d7420);
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);
  view.setUint16(22, 1, true);
  view.setUint32(24, 24000, true);
  view.setUint32(28, 48000, true);
  view.setUint16(32, 2, true);
  view.setUint16(34, 16, true);
  view.setUint32(36, 0x64617461);
  view.setUint32(40, 48000, true);
  view.setInt16(44, 512, true);
  return bytes;
}

const audition = vi.fn<NonNullable<PerformanceIPC["audition"]>>();
beforeAll(() => {
  connectPerformance({ audition, open: async () => ({ pid: "book", rev: 1 }), close: vi.fn(), unlink: vi.fn() }, () => true);
});

beforeEach(() => {
  voice.audio_revision = "a1";
  voice.transcript = "Exact.";
  voice.card.consent = "own";
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {});
  vi.spyOn(URL, "createObjectURL").mockImplementation(() => "blob:" + crypto.randomUUID());
  vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => {});
  audition.mockReset().mockResolvedValue(wav());
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function fixture() {
  const owner = ownerFor("book", currentWindow()!);
  await owner.open(1);
  const current = () => true;
  const block = Object.freeze({ id: "b", voice: "voice", text: "line", takes: [] }) as unknown as Block;
  const project = { settings: { engine: "qwen3-tts" }, chapters: [{ blocks: [block] }] } as SpeechProject;
  const driver = createAudition("book", 1, block, "line", "en", "reader", owner.audition(1, current, 1)!,
    current, vi.fn(), owner.remember);
  owner.reading(project, 1, new Map(), "", current, vi.fn());
  const editor: ActingEditor = { pid: "book", revision: 1, scopes: new Map([["b",
    { audition: driver, role: "reader", actions: [], linkedTakes: [], source: "explicit" }]]) };
  const props = { driver, writing: { current: false }, onClose: vi.fn() };
  const ui = () => createElement(ActingContext.Provider, { value: editor }, createElement(ActingAudition, props));
  const page = await mount(ui());
  const select = async (mode: string) => {
    const field = page.container.querySelector("select")!;
    await act(async () => {
      field.value = mode;
      field.dispatchEvent(new Event("change", { bubbles: true }));
    });
  };
  const button = (key = "fk044.confirm") => Array.from(page.container.querySelectorAll("button")).find(b => b.textContent === key)!;
  const audio = () => page.container.querySelector("audio")!;
  return { ...page, driver, editor, select, button, audio, ui };
}

async function media(audio: HTMLAudioElement, event: string, ranges: number[][]) {
  Object.defineProperties(audio, {
    currentSrc: { configurable: true, value: audio.src },
    duration: { configurable: true, value: 1 },
    played: { configurable: true, value: {
      length: ranges.length, start: (i: number) => ranges[i][0], end: (i: number) => ranges[i][1],
    } },
  });
  await act(async () => { audio.dispatchEvent(new Event(event)); });
}

it("requires continuous played frames, not the cursor or ended, and rejects MCP clicks", async () => {
  const { audio, button, select } = await fixture();
  await select("in_context");
  const player = audio();
  expect(player.autoplay).toBe(false);
  player.currentTime = 1;
  await media(player, "seeking", []);
  await media(player, "ended", [[0.9, 1]]);
  expect(button().disabled).toBe(true);
  await media(player, "ended", [[0, 0.4], [0.5, 1]]);
  expect(button().disabled).toBe(true);
  await media(player, "pause", [[0, 0.5]]);
  expect(button().disabled).toBe(true);
  await media(player, "timeupdate", [[0, 0.5], [0.5, 1]]);
  expect(button().disabled).toBe(false);
  await act(async () => button().click());
  expect(audition).toHaveBeenCalledTimes(1);
  await media(player, "error", []);
  expect(audio()).toBeNull();
});

it("drops old URLs, coverage and transcript on mode changes, remount, blur and lease expiry", async () => {
  vi.useFakeTimers();
  const { audio, button, select, rerender, ui, container } = await fixture();
  await select("in_context");
  const old = audio();
  const url = old.src;
  await media(old, "ended", [[0, 1]]);
  expect(container.textContent).toContain("Exact.");
  await select("x_vector_only");
  expect(container.textContent).not.toContain("Exact.");
  expect(URL.revokeObjectURL).toHaveBeenCalledWith(url);
  expect(audio().src).not.toBe(url);
  await media(old, "ended", [[0, 1]]);
  expect(button().disabled).toBe(true);
  await media(audio(), "ended", [[0, 1]]);
  await rerender(null);
  await rerender(ui());
  expect(audio()).toBeNull();
  await select("x_vector_only");
  expect(button().disabled).toBe(true);
  await act(async () => { window.dispatchEvent(new Event("blur")); });
  expect(audio()).toBeNull();
  await select("x_vector_only");
  await act(async () => { vi.advanceTimersByTime(600001); });
  expect(audio()).toBeNull();
});

it("sends only an ordinary plan in Auto", async () => {
  const { button, select } = await fixture();
  await select("in_context");
  await select("auto");
  await act(async () => button("fk040.plan").click());
  expect(audition.mock.calls.map(call => call[3])).toEqual(["audio", "plan"]);
  expect(audition.mock.calls[1][4]).not.toHaveProperty("decision");
});

it.each(["audio", "permission", "transcript"])("revokes playback on a change to %s without a size change", async field => {
  const { audio, button, select, rerender, ui } = await fixture();
  await select("in_context");
  await media(audio(), "ended", [[0, 1]]);
  expect(button().disabled).toBe(false);
  if (field === "audio") voice.audio_revision = "a2";
  if (field === "permission") voice.card.consent = "";
  if (field === "transcript") voice.transcript = "Other.";
  await rerender(ui());
  expect(audio()).toBeNull();
  expect(button()).toBeUndefined();
  expect(audition).toHaveBeenCalledTimes(1);
});

it.each(["in_context", "x_vector_only"] as const)("binds %s to the same trial and stops on server refusal", async mode => {
  const { driver, editor } = await fixture();
  const target = referenceTarget(editor, driver)!;
  const review = () => reviewReference(driver, target, mode, "Exact.", new AbortController().signal,
    async recording => [[0, recording.frames]]);
  audition.mockResolvedValueOnce(wav()).mockRejectedValueOnce(Error("reference_changed"));
  await expect(review()).rejects.toThrow("reference_changed");
  expect(audition.mock.calls.map(call => call[3])).toEqual(["audio", "reference"]);
  audition.mockResolvedValueOnce(wav()).mockResolvedValueOnce({ confirmed: true, plan_mode: mode })
    .mockImplementationOnce(async (_pid, _editor, _rev, _op, body) => ({
      ready: true, request_id: (body as { candidate: { request_id: string } }).candidate.request_id,
      losses: [], constraints: [], target_key: "target", render_key: "render",
    }));
  const { plan } = await review();
  const source = { block_id: "b", role_id: "reader", mode, request_id: plan.request_id };
  expect(audition.mock.calls[2][4]).toEqual({ ...source, action: "reference_audio" });
  expect(audition.mock.calls[3][4]).toEqual({ ...source, action: "confirm", decision: {
    consent: true, played: [[0, 24000]], ...(mode === "in_context" && { transcript: "Exact." }),
  } });
  expect(driver.block.voice).toBe("voice");
});
