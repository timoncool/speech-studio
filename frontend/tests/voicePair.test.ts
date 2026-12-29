import { act, createElement, type ComponentType, type ReactNode } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { distance, profile, rank } from "../src/lib/voicePair";
import { BASE, type VoiceEntry } from "../src/lib/api";

type Mounted = { container: HTMLElement; rerender: (ui: ReactNode) => Promise<void>; unmount: () => Promise<void> };
const { mount } = await vi.importActual<{ mount: (ui: ReactNode) => Promise<Mounted> }>("./support/mounted.tsx");

vi.mock("../src/lib/i18n", () => ({ default: {}, DUB_LANGS: [] }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
type Pairs = ComponentType<{ shown: VoiceEntry[]; source: string; filterKey: string; onClose: () => void }>;
const { default: VoicePairs } = await vi.importActual<{ default: Pairs }>("../src/components/voices/VoicePairs.tsx");

function tone(hz: number, harmonic = 0, volume = 8000, length = 6400) {
  const bytes = new ArrayBuffer(44 + length * 2);
  const view = new DataView(bytes);
  view.setUint32(0, 0x52494646);
  view.setUint32(4, bytes.byteLength - 8, true);
  view.setUint32(8, 0x57415645);
  view.setUint32(12, 0x666d7420);
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);
  view.setUint16(22, 1, true);
  view.setUint32(24, 16000, true);
  view.setUint32(28, 32000, true);
  view.setUint16(32, 2, true);
  view.setUint16(34, 16, true);
  view.setUint32(36, 0x64617461);
  view.setUint32(40, length * 2, true);
  const samples = new Int16Array(bytes, 44);
  for (let i = 0; i < length; i++) {
    const phase = i * hz * Math.PI / 8000;
    samples[i] = volume * (Math.sin(phase) + harmonic * Math.sin(phase * 7));
  }
  return bytes;
}

it("ranks voiced pitch and timbre independently of gain, excluding duplicates", () => {
  const base = profile(tone(200))!;
  const bright = profile(tone(200, 0.85))!;
  const near = profile(tone(205, 0.03, 1000))!;
  const high = profile(tone(400))!;
  expect(bright.pitch).toBeCloseTo(200);
  expect(distance(base, profile(tone(200, 0, 500))!)).toBeLessThan(0.01);
  expect(distance(base, bright)).toBeGreaterThan(distance(base, near));
  expect(rank(base, new Map([["origin", base], ["copy", profile(tone(200))!], ["high", high], ["near", near], ["other", high]]))
    .map(v => v.name)).toEqual(["near", "high"]);
});

it("rejects silence and profiles beyond twelve seconds", () => {
  expect(profile(tone(0))).toBeNull();
  expect(profile(tone(180, 0, 500, 192000))).not.toBeNull();
  expect(profile(tone(180, 0, 500, 192001))).toBeNull();
});

const start = { name: "A &+", size: 100, audio_revision: "8".repeat(64), card: {} } as VoiceEntry;
const other = { ...start, name: "B", audio_revision: "a".repeat(64) };
const extra = { ...start, name: "C", audio_revision: "c".repeat(64) };
function render(shown: VoiceEntry[]) {
  return createElement(VoicePairs, { source: start.name, shown, filterKey: "", onClose: vi.fn() });
}
const run = (index = 0) => act(async () => {
  Array.from(document.querySelectorAll("button")).filter(b => b.textContent?.startsWith("audition."))[index].click();
});
afterEach(() => { vi.unstubAllGlobals(); });

it("only reads bounded profiles on demand, reuses revisions and handles partial errors and conflicts", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const read = vi.fn().mockResolvedValueOnce(new Response(tone(200)))
    .mockResolvedValueOnce(new Response(null, { status: 404 }))
    .mockResolvedValueOnce(new Response(tone(300)))
    .mockResolvedValueOnce(new Response(tone(205)))
    .mockResolvedValueOnce(new Response(null, { status: 409 }));
  vi.stubGlobal("fetch", read);
  const ui = await mount(render([start, other, extra]));
  expect(read).not.toHaveBeenCalled();
  await run();
  expect(read.mock.calls[0][0]).toBe(BASE + "/voices/sample?name=A%20%26%2B&rev=" + start.audio_revision + "&profile=1");
  expect(ui.container.querySelector('[role="alert"]')?.textContent).toContain("B");
  const names = () => Array.from(ui.container.querySelectorAll("li"), row => row.textContent?.trim());
  expect(names()).toEqual(["C"]);
  await run(1);
  expect(read).toHaveBeenCalledTimes(4);
  expect(names()).toEqual(["C", "B"]);
  await ui.rerender(render([start, { ...other, audio_revision: "d".repeat(64) }, extra]));
  expect(ui.container.querySelector("li")).toBeNull();
  await run();
  expect(read).toHaveBeenCalledTimes(5);
  expect(ui.container.textContent).toContain("audition.changed");
  expect(ui.container.querySelector("li")).toBeNull();
});

it("aborts a changed set and discards late profiles", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  let finish!: (r: Response) => void;
  const read = vi.fn().mockReturnValueOnce(new Promise<Response>(resolve => { finish = resolve; }));
  vi.stubGlobal("fetch", read);
  const ui = await mount(render([start, other]));
  await run();
  await ui.rerender(render([start, extra]));
  expect(read.mock.calls[0][1].signal.aborted).toBe(true);
  await act(async () => finish(new Response(tone(200))));
  expect(read).toHaveBeenCalledTimes(1);
  expect(ui.container.querySelector("li")).toBeNull();
});
