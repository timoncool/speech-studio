import { createElement } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import { act_ } from "./support/mount";
import { acoustic, jevScores, pairWav, profile } from "../src/lib/voicePair";
import VoicePairs from "../src/components/voices/VoicePairs";
import * as pairing from "../src/lib/voicePair";
import { api, type VoiceEntry, type SetupStatus } from "../src/lib/api";
import VoicePicker from "../src/components/speech/VoicePicker";

vi.mock("../src/lib/voices", () => ({
  useVoices: () => ({ listing: { voices: ["A", "B"].map(name => ({ name, card: {}, audio_revision: "v2" })) } }),
  voiceLabel: (v: { name: string }) => v.name, errorText: String, prettyVoice: String, recentVoices: () => [],
}));
vi.mock("../src/lib/engines", () => ({ useEngines: () => [] }));
vi.mock("../src/components/voices/VoiceRecorder", () => ({ default: () => null }));
vi.mock("react-i18next", async (original) => ({
  ...await original<typeof import("react-i18next")>(),
  useTranslation: () => ({ t: (key: string) => key }),
}));

function tone(hz: number) {
  return Float32Array.from({ length: 16000 }, (_, i) => 0.6 * Math.sin(2 * Math.PI * i * hz / 16000));
}

it("ignores silence and distinguishes unison from a dialogue interval", () => {
  expect(profile(tone(0))).toBeNull();
  const a = profile(tone(100))!;
  const b = profile(tone(120))!;
  expect(a.hz).toBeCloseTo(100);
  expect(acoustic(a, a).similar).toBeGreaterThan(acoustic(a, b).similar);
  expect(acoustic(a, a).complementary).toBeLessThan(acoustic(a, b).complementary);
});

it("requests the bounded analysis clip with its source revision", async () => {
  const signal = new AbortController().signal;
  const wave = new ArrayBuffer(44);
  const fetchSample = vi.fn().mockResolvedValue({ ok: true, arrayBuffer: async () => wave });
  const decode = vi.fn().mockResolvedValue({ length: 16000, numberOfChannels: 1, getChannelData: () => tone(100) });
  vi.stubGlobal("fetch", fetchSample);
  vi.stubGlobal("OfflineAudioContext", class { decodeAudioData = decode; });
  try {
    const voice = { name: "Reference", audio_revision: "rev 1" } as VoiceEntry;
    expect((await pairing.loadProfile(voice, signal))?.hz).toBeCloseTo(100);
    expect(fetchSample).toHaveBeenCalledWith(expect.stringContaining("/voices/sample?name=Reference&rev=rev%201&profile=1"), { signal });
    expect(decode).toHaveBeenCalledWith(wave);
  } finally {
    vi.unstubAllGlobals();
  }
});

it("provides equal 16 kHz excerpts with a half-second pause", async () => {
  const wav = pairWav(new Float32Array([0.5, 0.3]), new Float32Array([-0.5]));
  const view = new DataView(await wav.arrayBuffer());
  expect(view.getUint32(24, true)).toBe(16000);
  expect(view.byteLength).toBe(44 + 8002 * 2);
  expect(view.getInt16(44, true)).toBeGreaterThan(0);
  expect(view.getInt16(46, true)).toBe(0);
  expect(view.getInt16(view.byteLength - 2, true)).toBeLessThan(0);
});

it("rejects invalid decisions and rewards distinct, compatible voices", () => {
  const choice = "similar but distinct";
  expect(jevScores({ choice, probabilities: {} })).toBeNull();
  const probabilities = { "almost identical": 0.1, [choice]: 0.8, "very different": 0.1, unclear: 0 };
  expect(jevScores({ choice, probabilities })?.complementary).toBe(0.8);
  expect(jevScores({ choice, probabilities: { ...probabilities, unclear: 1 } })).toBeNull();
});

it("previews the current sample without selecting or synthesizing, stops on switch and unmount", async () => {
  const host = document.createElement("div");
  const root = createRoot(host);
  const change = vi.fn();
  const audios: AudioStub[] = [];
  class AudioStub {
    pause = vi.fn();
    play = vi.fn().mockResolvedValue(undefined);
    url: string;
    constructor(url: string) { this.url = url; audios.push(this); }
  }
  vi.stubGlobal("Audio", AudioStub);
  const render = (value: string | null) => act_(() => root.render(createElement(VoicePicker, { value, label: "role", onChange: change })));
  const preview = () => host.querySelector<HTMLButtonElement>("button[aria-pressed]");
  try {
    await render(null);
    expect(preview()).toBeNull();
    await render("A");
    await act_(() => preview()!.click());
    expect(audios[0].url).toContain("/voices/sample?name=A&rev=v2");
    await render("B");
    expect(audios[0].pause).toHaveBeenCalledOnce();
    await act_(() => preview()!.click());
    expect(change).not.toHaveBeenCalled();
  } finally {
    await act_(() => root.unmount());
    vi.unstubAllGlobals();
  }
  expect(audios[1].pause).toHaveBeenCalledOnce();
});

it("uses filtered candidates, skips duplicates, ranks results and only offers installed Jev", async () => {
  const host = document.createElement("div");
  const root = createRoot(host);
  const voice = (name: string) => ({ name, card: {} } as VoiceEntry);
  const source = voice("A");
  const candidates = ["B", "C", "duplicate"].map(voice);
  const settings = vi.spyOn(api, "setupStatus").mockResolvedValue({ components: [] } as unknown as SetupStatus);
  const analyze = vi.spyOn(pairing, "loadProfile").mockImplementation(async v =>
    profile(tone(v.name === "B" ? 120 : v.name === "C" ? 105 : 100)));
  const jev = vi.spyOn(pairing, "compareJev").mockResolvedValue({ similar: 0.2, complementary: 0.9 });
  const render = (key: string) => act_(() => root.render(createElement(VoicePairs, { key, source, candidates, close: vi.fn() })));
  const find = (label: string) => [...host.querySelectorAll("button")].find(b => b.textContent === label)!;
  try {
    await render("one");
    expect(host.querySelector("input")).toBeNull();
    await act_(() => find("voices.similar").click());
    expect(host.querySelector("[role=alert]")?.textContent).toBeUndefined();
    expect(analyze).toHaveBeenCalledTimes(4);
    expect(jev).not.toHaveBeenCalled();
    expect(host.textContent).not.toContain("duplicate");
    expect(host.querySelectorAll("span.truncate")[0].textContent).toBe("C");
    settings.mockResolvedValue({ components: [{ id: "qwen-audio-jev", installed: true }] } as SetupStatus);
    await render("two");
    expect(host.querySelector("input")?.checked).toBe(true);
    await act_(() => find("voices.complementary").click());
    expect(jev).toHaveBeenCalledTimes(2);
    expect(host.querySelectorAll("span.truncate")[0].textContent).toBe("B");
  } finally {
    await act_(() => root.unmount());
    settings.mockRestore();
    analyze.mockRestore();
    jev.mockRestore();
  }
});
