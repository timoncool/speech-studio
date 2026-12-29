import type { ListenProject } from "./listen";
import type { Interval } from "./listenProcess";

export type Region = Interval & ({ effect: "level"; gain_db: number } | { effect: "denoise"; gain_db?: never });
export type RegionResult = {
  regions: Region[];
  warnings: { index: number; code: "speech" | "energy_without_words" }[];
};

export function validateRegions({ regions, warnings, rate }: RegionResult & { rate: number }, requested: Region[]): RegionResult {
  const rounded = (seconds: number) => Math.round(seconds * rate) / rate;
  if (!Array.isArray(regions) || regions.length !== requested.length || requested.some((item, index) => {
    const actual = regions[index];
    return actual?.effect !== item.effect || actual.gain_db !== item.gain_db ||
      actual.start !== rounded(item.start) || actual.end !== rounded(item.end) || actual.start >= actual.end;
  }) || !Array.isArray(warnings) || warnings.some(warning => !Number.isInteger(warning?.index) ||
    warning.index < 0 || warning.index >= regions.length || !["speech", "energy_without_words"].includes(warning.code))) {
    throw new Error("invalid_preview");
  }
  return { regions, warnings };
}

export function needsRefinement(project: ListenProject, range: Interval) {
  return project.lines.some(line => line.approx && line.words.some(word =>
    [range.start, range.end].some(edge => Math.abs(edge - word.start) < 1e-9 || Math.abs(edge - word.end) < 1e-9)));
}

export function pauses(project: ListenProject, range: Interval) {
  const gaps: Interval[] = [];
  let cursor = range.start;
  // Hidden lines and cut words are still present in the source audio.
  for (const word of project.lines.flatMap(line => line.words).sort((a, b) => a.start - b.start)) {
    if (word.start >= range.end) break;
    if (word.start > cursor) gaps.push({ start: cursor, end: word.start });
    cursor = Math.max(cursor, word.end);
  }
  if (cursor < range.end) gaps.push({ start: cursor, end: range.end });
  return gaps;
}

export function peak(audio: AudioBuffer, { start, end }: Interval) {
  if (end > audio.duration) return null;
  const first = Math.round(start * audio.sampleRate);
  const last = Math.round(end * audio.sampleRate);
  if (last <= first) return null;
  let value = 0;
  for (let channel = 0; channel < audio.numberOfChannels; channel++) {
    const samples = audio.getChannelData(channel);
    for (let i = first; i < last; i++) value = Math.max(value, Math.abs(samples[i]));
  }
  return value;
}
