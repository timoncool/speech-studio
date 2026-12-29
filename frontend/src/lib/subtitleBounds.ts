import i18n from "./i18n";

type Pair = [number, number];
export type Cue = { id: string; text: string; start: number; end: number; actor?: string };
export type Revision = { rev: number; recognition_generation: number };
export type Analysis = Revision & { cues: { id: string; before: Pair; suggested?: Pair; state: string; reason: string }[] };
type Field = { offset: number; raw: string };
type Entry = { cue: Cue; fields: [Field, Field] };
export type SubtitleFile = { bytes: Uint8Array; entries: Entry[]; scale: number };
const review = ["cue_overlap", "repeated_phrase", "speaker_conflict", "speech_overlap", "uncertain_alignment"] as const;
const unsupported = ["outside_recording", "no_words", "no_exact_match", "unreliable_words", "silent_word", "no_clear_pause"] as const;
export type Decision = { reason: typeof review[number] | typeof unsupported[number] | "words_and_pause" | "invalid" | "unchanged"; suggested?: Pair };

function requireFormat(ok: unknown): asserts ok {
  if (!ok) throw new Error(i18n.t("idea08.format"));
}

const encoder = new TextEncoder();

export function parseSubtitles(name: string, bytes: Uint8Array): SubtitleFile {
  const ass = /\.ass$/i.test(name);
  requireFormat(ass || /\.srt$/i.test(name));
  let source: string;
  try {
    source = new TextDecoder("utf-8", { fatal: true, ignoreBOM: true }).decode(bytes);
  } catch (cause) {
    throw new Error(i18n.t("idea08.format"), { cause });
  }
  requireFormat(!source.includes("\0"));
  const entries: Entry[] = [];
  let offset = source.startsWith("\uFEFF") ? 3 : 0;
  const lines = Array.from(source.replace(/^\uFEFF/, "").matchAll(/([^\r\n]*)(?:\r\n?|\n|$)/g), match => {
    const line = { value: match[1], offset };
    offset += encoder.encode(match[0]).length;
    return line;
  });
  const scale = ass ? 100 : 1000;
  function add(line: typeof lines[number], startAt: number, endAt: number, text: string, actor?: string) {
    function field(at: number): Field {
      const match = (ass ? /^\d+:[0-5]\d:[0-5]\d\.\d{2}/ : /^\d{2,}:[0-5]\d:[0-5]\d,\d{3}/).exec(line.value.slice(at));
      requireFormat(match);
      return { offset: line.offset + encoder.encode(line.value.slice(0, at)).length, raw: match[0] };
    }
    function seconds({ raw }: Field) {
      const [hours, minutes, secs, fraction] = raw.split(/[:,.]/).map(Number);
      const units = ((hours * 60 + minutes) * 60 + secs) * scale + fraction;
      requireFormat(Number.isSafeInteger(units));
      return units / scale;
    }
    const fields: [Field, Field] = [field(startAt), field(endAt)];
    const start = seconds(fields[0]);
    const end = seconds(fields[1]);
    text = text.replace(/\{\\[^{}]*\}/g, "").replace(/\\[Nnh]/g, " ").replace(/\s+/g, " ").trim();
    requireFormat(text && start < end && (!entries.length || entries[entries.length - 1].cue.start <= start));
    entries.push({ fields, cue: { id: String(entries.length + 1), start, end, text, ...(actor ? { actor } : {}) } });
  }

  if (ass) {
    let events = false;
    let columns: string[] = [];
    for (const line of lines) {
      const value = line.value.trim();
      if (/^\[.*\]$/.test(value)) {
        events = /^\[events\]$/i.test(value);
        columns = [];
        continue;
      }
      if (!events || !value || /^(;|comment\s*:)/i.test(value)) continue;
      if (/^format\s*:/i.test(value)) {
        columns = value.slice(value.indexOf(":") + 1).toLowerCase().split(",").map(key => key.trim());
        requireFormat(columns.every(Boolean) && new Set(columns).size === columns.length && columns.at(-1) === "text"
          && columns.includes("start") && columns.includes("end") && !(columns.includes("name") && columns.includes("actor")));
        continue;
      }
      requireFormat(columns.length && /^dialogue\s*:/i.test(value));
      let pos = line.value.indexOf(":") + 1;
      const cells = columns.map(key => {
        const stop = key === "text" ? line.value.length : line.value.indexOf(",", pos);
        requireFormat(stop >= pos);
        const raw = line.value.slice(pos, stop);
        const at = pos + raw.length - raw.trimStart().length;
        pos = stop + 1;
        return { at, value: raw.trim() };
      });
      const start = cells[columns.indexOf("start")];
      const end = cells[columns.indexOf("end")];
      requireFormat([start, end].every(cell => /^\d+:\d\d:\d\d\.\d\d$/.test(cell.value)));
      add(line, start.at, end.at, cells[columns.length - 1].value, cells[columns.indexOf("name")]?.value || cells[columns.indexOf("actor")]?.value);
    }
  } else {
    for (let i = 0; i < lines.length;) {
      if (!lines[i].value.trim()) { i++; continue; }
      if (/^\s*\d+\s*$/.test(lines[i].value)) i++;
      const line = lines[i++];
      requireFormat(line);
      const match = /^(\s*)(\d{2,}:\d\d:\d\d,\d{3}\s*-->\s*)\d{2,}:\d\d:\d\d,\d{3}(?:\s+.*)?$/.exec(line.value);
      requireFormat(match && line.value.split("-->").length === 2);
      const parts: string[] = [];
      while (i < lines.length && lines[i].value.trim()) {
        requireFormat(!lines[i].value.includes("-->"));
        parts.push(lines[i++].value);
      }
      add(line, match[1].length, match[1].length + match[2].length, parts.join(" ").replace(/<[^>]+>/g, ""));
    }
  }
  requireFormat(entries.length);
  return { bytes, entries, scale };
}

function stamp(seconds: number, scale: number, raw: string) {
  const units = Math.round(seconds * scale);
  const whole = Math.floor(units / scale);
  const pad = (n: number, width = 2) => String(n).padStart(width, "0");
  const hours = pad(Math.floor(whole / 3600), raw.indexOf(":"));
  const fraction = scale === 100 ? "." + pad(units % scale) : "," + pad(units % scale, 3);
  const value = hours + ":" + pad(Math.floor(whole / 60) % 60) + ":" + pad(whole % 60) + fraction;
  requireFormat(Number.isSafeInteger(units) && units >= 0 && value.length === raw.length);
  return value;
}

export function decisions(file: SubtitleFile, revision: Revision, answer: Analysis, duration: number): Decision[] {
  const stale = new Error(i18n.t("idea08.stale"));
  if (answer.rev !== revision.rev || answer.recognition_generation !== revision.recognition_generation
    || !Array.isArray(answer.cues) || answer.cues.length !== file.entries.length) throw stale;
  const byId = new Map(answer.cues.map(row => [row.id, row]));
  let left = 0;
  return file.entries.map(({ cue, fields }, index): Decision => {
    const row = byId.get(cue.id);
    if (!row || !Array.isArray(row.before) || row.before.length !== 2 || row.before[0] !== cue.start || row.before[1] !== cue.end) throw stale;
    const lower = left;
    left = Math.max(left, cue.end);
    const reason = row.state === "review" ? review.find(r => r === row.reason)
      : row.state === "unsupported" ? unsupported.find(r => r === row.reason) : undefined;
    if (reason) return { reason };
    const pair = row.suggested;
    if (row.state !== "ready" || row.reason !== "words_and_pause" || !Array.isArray(pair)
      || pair.length !== 2 || !pair.every(Number.isFinite) || pair[0] < 0 || pair[0] >= pair[1] || pair[1] > duration) return { reason: "invalid" };
    const round = (n: number) => Math.round(n * file.scale) / file.scale;
    const start = round(pair[0]);
    const end = round(pair[1]);
    if (end <= start || end > duration) return { reason: "invalid" };
    const next = file.entries[index + 1]?.cue.start;
    if (start < lower || cue.start < lower || (next !== undefined && Math.max(end, cue.end) > next)) return { reason: "cue_overlap" };
    if (start === cue.start && end === cue.end) return { reason: "unchanged" };
    stamp(start, file.scale, fields[0].raw);
    stamp(end, file.scale, fields[1].raw);
    return { reason: "words_and_pause", suggested: [start, end] };
  });
}

export function exportSubtitles(file: SubtitleFile, rows: Decision[], accepted: Set<number>) {
  const copy = file.bytes.slice();
  let left = 0;
  let changed = 0;
  file.entries.forEach(({ fields, cue }, index) => {
    const pair = rows[index].suggested;
    if (accepted.has(index)) {
      requireFormat(pair && rows[index].reason === "words_and_pause" && pair[0] >= left && pair[0] < pair[1]
        && (index + 1 === rows.length || pair[1] <= file.entries[index + 1].cue.start));
      fields.forEach(({ offset, raw }, side) => {
        requireFormat(encoder.encode(raw).every((byte, i) => copy[offset + i] === byte));
        copy.set(encoder.encode(stamp(pair[side], file.scale, raw)), offset);
      });
      changed++;
      left = pair[1];
    } else left = Math.max(left, cue.end);
  });
  requireFormat(changed && changed === accepted.size);
  return new Blob([copy]);
}
