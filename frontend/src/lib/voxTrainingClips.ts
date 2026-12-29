export interface VoxTrainingPair {
  id: string;
  file: File;
  text: string;
}

export interface VoxTrainingBatch {
  pairs: VoxTrainingPair[];
  consent: true;
}

export interface VoxClip {
  readonly id: string;
  readonly file: File;
  kind: "wav" | "txt" | "unsupported";
  audio?: "checking" | "invalid" | "checked";
  seconds?: number;
  transcript?: File;
  original?: string;
  edit?: string;
  textError?: boolean;
  ambiguous?: boolean;
  excluded: boolean;
}

export function newVoxClip(file: File): VoxClip {
  const kind = /\.wav$/i.test(file.name) ? "wav" : /\.txt$/i.test(file.name) ? "txt" : "unsupported";
  return { id: crypto.randomUUID(), file, kind, audio: kind === "wav" ? "checking" : undefined, excluded: false };
}

export function pairVoxClips(rows: VoxClip[]): VoxClip[] {
  // A resolved pair stays together even if a later selection repeats the same basename.
  const groups = new Map<string, { wav: VoxClip[]; txt: VoxClip[] }>();
  for (const row of rows) {
    if (row.kind === "unsupported" || row.excluded || row.transcript) continue;
    const stem = row.file.name.slice(0, -4).normalize("NFC").toLowerCase();
    const group = groups.get(stem) ?? { wav: [], txt: [] };
    group[row.kind].push(row);
    groups.set(stem, group);
  }
  const paired = new Map<string, File>();
  const consumed = new Set<string>();
  const ambiguous = new Set<string>();
  for (const { wav, txt } of groups.values()) {
    if (wav.length === 1 && txt.length === 1) {
      paired.set(wav[0].id, txt[0].file);
      consumed.add(txt[0].id);
    } else if (wav.length > 1 || txt.length > 1) {
      for (const row of txt) ambiguous.add(row.id);
    }
  }
  return rows.filter(row => !consumed.has(row.id)).map(row => {
    if (paired.has(row.id)) return { ...row, transcript: paired.get(row.id) };
    if (row.kind === "txt" && !row.excluded) return { ...row, ambiguous: ambiguous.has(row.id) };
    return row;
  });
}

export async function hasWaveHeader(file: File) {
  if (file.size <= 12) return false;
  const bytes = new Uint8Array(await file.slice(0, 12).arrayBuffer());
  const signature = String.fromCharCode(...bytes);
  return /^(RIFF|RIFX|RF64|BW64)/.test(signature) && signature.slice(8) === "WAVE";
}

function submissionText(row: VoxClip) {
  return (row.edit ?? row.original ?? "").trim();
}

export function voxClipIssue(row: VoxClip) {
  if (row.kind === "unsupported") return "unsupported";
  if (row.kind === "txt") return row.ambiguous ? "ambiguous" : "orphan";
  if (row.audio === "invalid") return "badAudio";
  if (row.audio !== "checked") return "reading";
  if (row.transcript && row.original === undefined && !row.textError) return "reading";
  const text = submissionText(row);
  if (!/\P{White_Space}/u.test(text)) return row.textError ? "badText" : "missing";
  if (/[\t\r\n]/.test(text) || text.includes("\0")) return "invalidText";
  return null;
}

export function checkVoxClips(rows: readonly VoxClip[], consent: boolean) {
  const active = rows.filter(row => !row.excluded);
  const included = active.filter(row => row.kind === "wav");
  const incomplete = active.filter(voxClipIssue);
  const reason: "empty" | "allExcluded" | "incomplete" | "rights" | null = !rows.length ? "empty" : !active.length ? "allExcluded" :
    incomplete.length ? "incomplete" : !consent ? "rights" : null;
  const batch: VoxTrainingBatch | null = reason ? null : {
    consent: true,
    pairs: included.map(row => ({ id: row.id, file: row.file, text: submissionText(row) })),
  };
  return { included, incomplete, excluded: rows.length - active.length, reason, batch };
}
