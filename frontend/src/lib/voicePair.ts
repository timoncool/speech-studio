const frame = 640;
const bins = 32;
const cosine = Array.from({ length: bins }, (_, band) =>
  Float64Array.from({ length: bins }, (_, lag) =>
    Math.cos(Math.PI * (band + 0.5) * lag / bins) * (1 - lag / bins)));

export type Profile = { pitch: number; spectrum: number[]; fingerprint: number };

export function profile(buffer: ArrayBuffer): Profile | null {
  const wav = new DataView(buffer);
  if (buffer.byteLength < 44 || buffer.byteLength > 44 + 192000 * 2 ||
      wav.getUint32(0) !== 0x52494646 || wav.getUint32(8) !== 0x57415645 ||
      wav.getUint32(12) !== 0x666d7420 || wav.getUint32(16, true) !== 16 ||
      wav.getUint16(20, true) !== 1 || wav.getUint16(22, true) !== 1 ||
      wav.getUint32(24, true) !== 16000 || wav.getUint16(34, true) !== 16 ||
      wav.getUint32(36) !== 0x64617461 || wav.getUint32(40, true) !== buffer.byteLength - 44 ||
      buffer.byteLength % 2) return null;

  const samples = new Int16Array(buffer, 44);
  let fingerprint = 2166136261;
  for (const sample of samples) fingerprint = Math.imul(fingerprint ^ sample, 16777619);
  const pitches: number[] = [];
  const spectrum = Array<number>(bins).fill(0);
  const x = new Float64Array(frame);
  const correlation = new Float64Array(269);
  const power = new Float64Array(frame + 1);
  for (let offset = 0; offset + frame <= samples.length; offset += frame) {
    let sum = 0;
    for (let i = 0; i < frame; i++) sum += samples[offset + i];
    for (let i = 0; i < frame; i++) {
      x[i] = samples[offset + i] - sum / frame;
      power[i + 1] = power[i] + x[i] * x[i];
    }
    if (power[frame] < frame * 32 ** 2) continue;
    for (let lag = 1; lag < correlation.length; lag++) {
      let dot = 0;
      for (let i = lag; i < frame; i++) dot += x[i] * x[i - lag];
      const norm = Math.sqrt(power[frame - lag] * (power[frame] - power[lag]));
      correlation[lag] = norm ? dot / norm : 0;
    }
    // Prefer the first strong peak over its near-identical multiples (60–500 Hz).
    let best = 0;
    for (let lag = 32; lag <= 267; lag++) {
      if (correlation[lag] > correlation[lag - 1] && correlation[lag] >= correlation[lag + 1]
          && correlation[lag] > Math.max(0.65, correlation[best] + 0.05)) best = lag;
    }
    if (!best) continue;
    pitches.push(16000 / best);
    // A tapered cosine transform of the normalized autocorrelation estimates spectral power.
    for (let band = 0; band < bins; band++) {
      let energy = 1;
      for (let lag = 1; lag < bins; lag++) energy += 2 * cosine[band][lag] * correlation[lag];
      spectrum[band] += Math.sqrt(Math.max(0, energy) / bins);
    }
  }
  if (pitches.length < 2) return null;
  pitches.sort((a, b) => a - b);
  return { pitch: pitches[Math.floor(pitches.length / 2)], spectrum: spectrum.map(v => v / pitches.length), fingerprint };
}

export function distance(a: Profile, b: Profile) {
  return Math.hypot(Math.log2(a.pitch / b.pitch), ...a.spectrum.map((v, i) => v - b.spectrum[i]));
}

export function rank(source: Profile, candidates: Map<string, Profile>) {
  const seen = new Set([source.fingerprint]);
  const matches = [];
  for (const name of [...candidates.keys()].sort()) {
    const candidate = candidates.get(name)!;
    if (seen.has(candidate.fingerprint)) continue;
    seen.add(candidate.fingerprint);
    matches.push({ name, score: distance(source, candidate) });
  }
  return matches.sort((a, b) => a.score - b.score);
}
