import { api, type VoiceEntry } from "./api";
import { audioEvents, type Decision } from "./audioTools";

const rate = 16000;
const median = (xs: number[]) => xs.sort((a, b) => a - b)[Math.floor(xs.length / 2)];
export type Profile = { hz: number; color: number[]; clip: Float32Array };

// On voiced frames measure pitch and normalized spectral shape (autocorrelation
// at several short lags). Medians reduce the influence of pauses and sibilants.
export function profile(input: Float32Array): Profile | null {
  const pitch: number[] = [];
  const bands = [1, 2, 4, 8, 16].map(() => [] as number[]);
  let first = -1;
  const x = new Float32Array(480);
  for (let start = 0; start + 960 <= input.length && start < 12 * rate; start += 640) {
    let mean = 0;
    for (let i = 0; i < x.length; i++) {
      const j = start + 2 * i;
      x[i] = (input[j] + input[j + 1]) / 2;
      mean += x[i] / x.length;
    }
    let energy = 0;
    for (let i = 0; i < x.length; i++) {
      x[i] -= mean;
      energy += x[i] ** 2;
    }
    if (energy < 0.00001 * x.length) continue;
    const corr = (lag: number) => {
      let sum = 0, a = energy, b = energy;
      for (let j = lag; j < x.length; j++) sum += x[j] * x[j - lag];
      for (let j = 0; j < lag; j++) { a -= x[j] ** 2; b -= x[x.length - 1 - j] ** 2; }
      return sum / Math.sqrt(Math.max(a * b, 1e-12));
    };
    const peaks: { lag: number; value: number }[] = [];
    let prev = corr(18), value = corr(19);
    for (let lag = 19; lag <= 133; lag++) {
      const next = corr(lag + 1);
      if (value > 0.6 && value > prev && value >= next) peaks.push({ lag, value });
      prev = value;
      value = next;
    }
    const best = Math.max(...peaks.map(p => p.value));
    const peak = peaks.find(p => p.value >= best * 0.94);
    if (!peak) continue;
    if (first < 0) first = start;
    pitch.push(8000 / peak.lag);
    bands.forEach((band, i) => band.push(corr(2 ** i)));
  }
  if (pitch.length < 5) return null;
  const clip = input.slice(first, first + 4 * rate);
  let max = 0;
  for (const v of clip) max = Math.max(max, Math.abs(v));
  return { hz: median(pitch), color: bands.map(median), clip: clip.map(v => v / max * 0.85) };
}

export async function loadProfile(voice: VoiceEntry, signal: AbortSignal) {
  const url = api.voiceSampleUrl(voice.name, false, voice.audio_revision ?? voice.size);
  const response = await fetch(`${url}&profile=1`, { signal });
  if (!response.ok) throw new Error(String(response.status));
  const decoder = new OfflineAudioContext(1, 1, rate);
  const audio = await decoder.decodeAudioData(await response.arrayBuffer());
  signal.throwIfAborted();
  const mono = new Float32Array(Math.min(audio.length, 12 * rate));
  for (let c = 0; c < audio.numberOfChannels; c++) {
    const data = audio.getChannelData(c);
    for (let i = 0; i < mono.length; i++) mono[i] += data[i] / audio.numberOfChannels;
  }
  return profile(mono);
}

export function acoustic(a: Profile, b: Profile) {
  const gap = 12 * Math.abs(Math.log2(a.hz / b.hz));
  const distance = Math.sqrt(a.color.reduce((s, x, i) => s + (x - b.color[i]) ** 2, 0) / a.color.length);
  const color = Math.exp(-3 * distance);
  // Prefer a modest pitch contrast (~3 semitones) for dialogue.
  return { similar: color * Math.exp(-gap / 6), complementary: color * (0.25 + 0.75 * Math.exp(-(((gap - 3) / 2.5) ** 2))) };
}

// Jev takes one file. Send equal excerpts separated by half a second of silence.
export function pairWav(a: Float32Array, b: Float32Array) {
  const length = Math.min(a.length, b.length);
  const bytes = new ArrayBuffer(44 + 2 * (2 * length + rate / 2));
  const view = new DataView(bytes);
  const tag = (offset: number, text: string) => new Uint8Array(bytes, offset, 4).set(new TextEncoder().encode(text));
  const u32 = (offset: number, n: number) => view.setUint32(offset, n, true);
  tag(0, "RIFF"); u32(4, bytes.byteLength - 8); tag(8, "WAVE"); tag(12, "fmt ");
  u32(16, 16); u32(20, 0x00010001); u32(24, rate); u32(28, rate * 2);
  u32(32, 0x00100002); tag(36, "data"); u32(40, bytes.byteLength - 44);
  for (let i = 0; i < length; i++) {
    view.setInt16(44 + 2 * i, a[i] * 32767, true);
    view.setInt16(44 + 2 * (i + length + rate / 2), b[i] * 32767, true);
  }
  return new Blob([bytes], { type: "audio/wav" });
}

const criteria = ["almost identical", "similar but distinct", "very different", "unclear"];
export function jevScores(answer?: Decision) {
  const p = criteria.map(key => answer?.probabilities?.[key] ?? NaN);
  if (!criteria.includes(answer?.choice ?? "") || p.some(n => !Number.isFinite(n) || n < 0 || n > 1)
      || Math.abs(p.reduce((a, b) => a + b) - 1) > 0.02) return null;
  return { similar: p[0] + 0.75 * p[1], complementary: p[1] };
}

export async function compareJev(a: Profile, b: Profile, signal: AbortSignal, incomplete: string) {
  const body = new FormData();
  body.set("audio", pairWav(a.clip, b.clip), "pair.wav");
  body.set("request", JSON.stringify({
    question: "Compare the vocal timbre of the first speaker before the pause and the second after it. Ignore words and volume. How similar do the two voices sound?",
    criteria, stream: false, decision_type: "choice",
  }));
  for await (const event of audioEvents("/audio-tools/jev", { signal, body }, incomplete)) {
    if (event.type !== "task.stream.done") continue;
    const data = event.result?.custom_schema_output?.data;
    const scores = data && "answers" in data && jevScores(data.answers.q1);
    if (scores) return scores;
  }
  throw new Error(incomplete);
}
