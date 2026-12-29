import { apiFetch, BASE, coded, type VoiceEntry } from "./api";

const differences = ["transcript", "source", "consent", "license", "variant"] as const;
const reasons = ["unavailable", "unsupported", "invalid_audio", "read_failed"] as const;
export type CopyReport = {
  checked: number;
  skipped: { name: string; reason: typeof reasons[number] }[];
  groups: { names: string[]; different: (typeof differences[number])[] }[];
};

export class InvalidReport extends Error {}

export async function checkCopies(voices: VoiceEntry[], signal: AbortSignal) {
  const names = voices.map(v => v.name);
  const expected_audio = voices.map(v => v.audio_revision);
  const order = new Map(names.map((name, index) => [name, index]));
  if (order.size !== names.length || names.length < 2 || names.some(name => !name.trim() || /[/\\]/.test(name))
    || expected_audio.some(version => !version?.trim())) throw new InvalidReport();
  const response = await apiFetch(`${BASE}/voices/exact-copies`, {
    method: "POST", headers: { "Content-Type": "application/json" },
    body: JSON.stringify({ names, expected_audio }), signal,
  });
  const report = await coded<CopyReport>(response);
  if (!report || !Number.isInteger(report.checked) || !Array.isArray(report.skipped)
    || !Array.isArray(report.groups) || report.checked + report.skipped.length !== names.length) throw new InvalidReport();
  const used = new Set<string>();
  for (const item of report.skipped) {
    if (!item || !order.has(item.name) || used.has(item.name) || !reasons.includes(item.reason)) throw new InvalidReport();
    used.add(item.name);
  }
  let first = -1;
  for (const group of report.groups) {
    if (!group || !Array.isArray(group.names) || group.names.length < 2 || !Array.isArray(group.different)
      || new Set(group.different).size !== group.different.length
      || group.different.some(flag => !differences.includes(flag))) throw new InvalidReport();
    let previous = -1;
    for (const name of group.names) {
      const index = order.get(name);
      if (index === undefined || index <= previous || used.has(name)) throw new InvalidReport();
      if (previous === -1) {
        if (index <= first) throw new InvalidReport();
        first = index;
      }
      previous = index;
      used.add(name);
    }
  }
  return report;
}
