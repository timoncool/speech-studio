import { act, createElement, type ComponentType, type ReactNode } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api, BASE, type VoiceEntry } from "../src/lib/api";
import { recentVoices } from "../src/lib/voices";
import { refreshEngines } from "../src/lib/engines";
import { MAT3, MAT_CAM } from "../src/lib/speech";

type Mounted = { container: HTMLElement; rerender: (ui: ReactNode) => Promise<void>; unmount: () => Promise<void> };
const { mount } = await vi.importActual<{ mount: (ui: ReactNode) => Promise<Mounted> }>("./support/mounted.tsx");

vi.mock("../src/lib/i18n", () => ({ default: {}, DUB_LANGS: [] }));
vi.mock("../src/lib/mcpBridge", () => ({ VOICES_CHANGED: "voices", useChanged: vi.fn() }));
vi.mock("../src/lib/engines", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/engines")>(),
  useEngines: () => [{
    id: MAT3, unavailable: null, languages: ["ru"], clone: "timbre",
    streaming: true, presets: [], seed_modes: ["fixed"],
  }],
}));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock("../src/components/voices/VoiceRecorder", () => ({ default: () => { throw Error("record"); } }));
vi.mock("../src/components/speech/VoiceVariants", () => ({ default: vi.fn() }));

type Picker = ComponentType<{ engine?: string; value: string | null; label: string; onChange: (name: string | null) => void }>;
const { default: VoicePicker } = await vi.importActual<{ default: Picker }>("../src/components/speech/VoicePicker.tsx");
const { default: Preview } = await vi.importActual<{ default: ComponentType<{ voice: VoiceEntry }> }>("../src/components/voices/VoicePreview.tsx");

const first: VoiceEntry = {
  name: "A +&#?Я", audio: "a.wav", size: 20, audio_revision: "9".repeat(64),
  transcript: null, photo: null, original: false,
  card: {
    gender: "", age: "", lang: "", tags: [], source: "file", consent: "",
    favorite: false, kind: "clone", transcript_auto: false, cleaned: false,
    variant_of: "", variant: "", license: "", rotate: false,
  },
};
const second = { ...first, name: "B", audio_revision: "b".repeat(64) };
const players: Player[] = [];
class Player {
  url: string;
  constructor(url: string) { this.url = url; players.push(this); }
  pause = vi.fn();
  load = vi.fn();
  removeAttribute = vi.fn();
  onended: (() => void) | null = null;
  onerror: (() => void) | null = null;
  reject!: (error: Error) => void;
  play = () => new Promise<void>((_, reject) => { this.reject = reject; });
}

beforeEach(() => {
  players.length = 0;
  vi.stubGlobal("Audio", Player);
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", vi.fn());
  vi.spyOn(api, "voices").mockResolvedValue({ voices: [first, second], broken: [] });
});
afterEach(() => {
  localStorage.removeItem("speech.recentVoices");
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("previews with F2 and click, ignores stale playback, then commits only on Enter", async () => {
  const onChange = vi.fn();
  const { container } = await mount(createElement(VoicePicker, { value: null, label: "voice", onChange }));
  const field = container.querySelector("input")!;
  const key = (key: string) => act(() => { field.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true })); });
  act(() => field.focus());
  key("ArrowDown");
  expect(players).toHaveLength(0);
  expect(fetch).not.toHaveBeenCalled();
  key("F2");
  expect(document.activeElement).toBe(field);
  expect(players[0].url).toBe(BASE + "/voices/sample?name=A%20%2B%26%23%3F%D0%AF&rev=" + first.audio_revision);
  const ended = players[0].onended!;
  key("ArrowDown");
  const button = document.querySelector<HTMLButtonElement>('button[aria-label="voice.preview: B"]')!;
  expect(button.closest('[role="option"]')).toBeNull();
  act(() => button.click());
  expect(players[0].pause).toHaveBeenCalled();
  expect(players[0].onended).toBeNull();
  await act(async () => { ended(); players[0].reject(Error("late")); });
  expect(button.getAttribute("aria-pressed")).toBe("true");
  expect(document.querySelector('[role="alert"]')).toBeNull();
  expect(recentVoices()).toEqual([]);
  expect(onChange).not.toHaveBeenCalled();
  key("Enter");
  expect(players[1].load).toHaveBeenCalled();
  expect(onChange).toHaveBeenCalledExactlyOnceWith("B");
  expect(recentVoices()).toEqual(["B"]);
});

it("keeps the selected WAV and its preview when a stale Mat-CAM check finishes last", async () => {
  const digest = "a".repeat(64);
  const release = {
    unitId: MAT_CAM, variant: "campplus", releaseId: "r1", kind: "model", digest,
    family: MAT3, version: "1", backend: "cpu", label: { en: "CAM" },
    selectedReleaseId: "r1", installedReleaseId: "r1", runningReleaseId: null,
    previousReleaseId: null, reason: null, held: false, busy: false, restartRequired: false,
    downloadBytes: 0, dependencies: [], actions: [],
  };
  let finish!: (response: Response) => void;
  const pending = new Promise<Response>(resolve => { finish = resolve; });
  let reads = 0;
  vi.mocked(fetch).mockImplementation(async url => {
    if (url === BASE + "/setup/catalogue") return Response.json({ digest, status: "current" });
    if (url === BASE + "/setup/status") return ++reads === 1 ? pending : Response.json({ packages: [release] });
    throw Error(String(url));
  });
  const wav = { ...second, audio: "wav", card: { ...second.card, duration_s: 5 } };
  vi.mocked(api.voices).mockResolvedValue({ voices: [wav, { ...wav, name: "short", card: { ...wav.card, duration_s: 2 } }], broken: [] });
  const onChange = vi.fn();
  const picker = (value: string | null) => createElement(VoicePicker, { engine: MAT3, value, label: "voice", onChange });
  const ui = await mount(picker(null));
  const field = ui.container.querySelector("input")!;
  act(() => field.focus());
  const options = () => Array.from(document.querySelectorAll('[role="option"]'), option => option.textContent);
  expect(options()).toEqual(["mat3.generated"]);
  await act(async () => refreshEngines());
  expect(reads).toBe(2);
  expect(options()).toEqual(["mat3.generated", "B"]);
  act(() => document.querySelectorAll<HTMLElement>('[role="option"]')[1].click());
  expect(onChange).toHaveBeenCalledExactlyOnceWith("B");
  await ui.rerender(picker("B"));
  expect(field.value).toBe("B");
  act(() => field.click());
  act(() => document.querySelector<HTMLButtonElement>('button[aria-label="voice.preview: B"]')!.click());
  await act(async () => finish(Response.json({ packages: [{ ...release, installedReleaseId: null }] })));
  expect(options()).toEqual(["mat3.generated", "B"]);
  expect(document.querySelector('[role="option"][aria-selected="true"]')?.textContent).toBe("B");
  expect(ui.container.textContent).not.toContain("mat3.noCam");
  expect(players).toHaveLength(1);
  expect(players[0].pause).not.toHaveBeenCalled();
  expect(onChange).toHaveBeenCalledExactlyOnceWith("B");
  expect(recentVoices()).toEqual(["B"]);
});

it("stops on Escape without selection", async () => {
  const onChange = vi.fn();
  const { container } = await mount(createElement(VoicePicker, { value: null, label: "role", onChange }));
  act(() => container.querySelector("input")!.focus());
  act(() => document.querySelector<HTMLButtonElement>('[role="listbox"] button')!.click());
  act(() => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
  expect(players[0].pause).toHaveBeenCalled();
  expect(onChange).not.toHaveBeenCalled();
});

it("releases equal-size replacements and unmounts, reports unavailable samples", async () => {
  const ui = await mount(createElement(Preview, { voice: first }));
  const click = () => act(() => ui.container.querySelector("button")!.click());
  click();
  await ui.rerender(createElement(Preview, { voice: { ...first, audio_revision: second.audio_revision } }));
  expect(players[0].removeAttribute).toHaveBeenCalledWith("src");
  click();
  expect(players[1].url).toContain("&rev=" + second.audio_revision);
  act(() => players[1].onerror!());
  expect(ui.container.textContent).toContain("audition.unavailable");
  click();
  await ui.unmount();
  expect(players[2].pause).toHaveBeenCalled();
  expect(players[2].onerror).toBeNull();
});
