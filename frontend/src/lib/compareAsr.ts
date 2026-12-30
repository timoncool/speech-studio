import { recognitionGeneration, separator, transcriptParts, type ListenLine, type ListenProject, type ListenWord, type Token } from "./listen";
import type { Revision } from "./subtitleBounds";

export const localEngines = ["parakeet", "nemotron", "gigaam", "whisper"] as const;
export type RangeRequest = Revision & { start: number; end: number; engine: typeof localEngines[number]; lang: string };
type Preview = RangeRequest & { project_id: string; lines: ListenLine[]; speakers: Record<string, string> };
type Conflict = { conflict: "project_changed"; current_rev: number; candidate: Preview };

export function recordingKey(project: ListenProject) {
  return JSON.stringify([project.kind, project.version, project.source, project.created, project.origin,
    project.duration, project.key, recognitionGeneration(project), project.settings, project.made]);
}

export function sameRecording(base: ListenProject, current: ListenProject) {
  return recordingKey(base) === recordingKey(current);
}

export function validConflict(value: unknown, pid: string, request: RangeRequest): value is Conflict {
  const result = value as Conflict;
  return result?.conflict === "project_changed" && Number.isSafeInteger(result.current_rev)
    && result.current_rev > request.rev && validPreview(result.candidate, pid, request);
}

export function validPreview(value: unknown, pid: string, request: RangeRequest): value is Preview {
  const result = value as Preview;
  const inside = (item: ListenWord | ListenLine) => Number.isFinite(item?.start) && Number.isFinite(item.end)
    && item.start >= request.start && item.start <= item.end && item.end <= request.end;
  return result?.project_id === pid && !("conflict" in result) && !("candidate" in result) && !("current_rev" in result)
    && Object.entries(request).every(([key, field]) => result[key as keyof RangeRequest] === field)
    && !!result.speakers && typeof result.speakers === "object" && Array.isArray(result.lines)
    && result.lines.every(line => inside(line) && typeof line.text === "string" && typeof result.speakers[line.speaker] === "string"
      && Array.isArray(line.words) && line.words.length > 0 && line.words.every(word => inside(word)
        && typeof word.text === "string" && !!word.text.trim() && word.cut === false));
}

type Term = ListenWord & { line: number; word: number; before: string; aligned: boolean; approx: boolean; hidden: boolean; speaker: string };
export type Difference = {
  original: Term[]; repeat: Term[]; blocked: boolean; changed: boolean; speakerChange: boolean;
  insertBefore?: Term;
};

export function phrase(terms: Term[]) {
  return terms.map((term, i) => (i && term.line !== terms[i - 1].line
    ? separator(terms[i - 1].text, term.text) : term.before) + term.text).join("").trim();
}

function exactParts(line: ListenLine) {
  const parts = transcriptParts(line);
  // transcriptParts normalizes whitespace-only seams for display, not for editing.
  let cursor = 0;
  return parts.map((part, index) => {
    const offset = index ? cursor : line.text.length - line.text.trimStart().length;
    const start = part.before.trim() ? offset + (index ? part.before : part.before.trimStart()).length
      : line.text.indexOf(part.text, offset);
    if (start < cursor || !line.text.startsWith(part.text, start)) throw new Error("invalid_alignment");
    const before = line.text.slice(cursor, start);
    cursor = start + part.text.length;
    const after = index === parts.length - 1 ? line.text.slice(cursor) : part.after;
    cursor += after.length;
    return { ...part, before, after };
  });
}

function terms(lines: ListenLine[], speakers: Record<string, string>, selected?: Token[], hidden?: Set<string>) {
  const result: Term[] = [];
  const indices = selected && new Set(selected.map(token => token.line + ":" + token.word));
  lines.forEach((line, index) => {
    const parts = exactParts(line);
    line.words.forEach((item, word) => {
      if (!indices || indices.has(index + ":" + word)) result.push({
        ...item, ...(parts[word] || { before: "", aligned: false }), line: index, word, speaker: speakers[line.speaker],
        approx: line.approx, hidden: line.hidden || !!hidden?.has(line.speaker),
      });
    });
  });
  return result;
}

const normalized = (text: string) => text.toLowerCase().replace(/[^\p{L}\p{N}]/gu, "");
const middle = (term: Term) => (term.start + term.end) / 2;

export function compareTerms(project: ListenProject, selected: Token[], hidden: Set<string>, preview: Preview) {
  const left = terms(project.lines, project.speakers, selected, hidden);
  const right = terms(preview.lines, preview.speakers);
  const excluded = project.lines.filter(line => line.hidden || hidden.has(line.speaker));
  const rows: Difference[] = [];
  let i = 0;
  let j = 0;
  while (i < left.length || j < right.length) {
    const a = left[i];
    const b = right[j];
    const from = i;
    const to = j;
    if (!b || (a && a.end <= b.start && a.start < b.start)) i++;
    else if (!a || (b.end <= a.start && b.start < a.start)) j++;
    else if (normalized(a.text) !== normalized(b.text) && right[j + 1] && normalized(a.text)
      && normalized(a.text) === normalized(right[j + 1].text) && right[j + 1].start < a.end) j++;
    else if (normalized(a.text) !== normalized(b.text) && left[i + 1] && normalized(b.text)
      && normalized(b.text) === normalized(left[i + 1].text) && left[i + 1].start < b.end) i++;
    else {
      i++;
      j++;
      // Match boundaries across line breaks, but never swallow the next matching word on a timing drift.
      if (normalized(a.text) !== normalized(b.text)) {
        while (left[i] && middle(left[i]) < b.end && normalized(left[i].text) !== normalized(right[j]?.text || "")) i++;
        while (right[j] && middle(right[j]) < a.end && normalized(right[j].text) !== normalized(left[i]?.text || "")) j++;
      }
    }
    const original = left.slice(from, i);
    const repeat = right.slice(to, j);
    const speakerChange = !!a && from > 0 && project.lines[left[from - 1].line].speaker !== project.lines[a.line].speaker;
    const insertBefore = !original.length && a && from > 0 && a.line === left[from - 1].line
      && left[from - 1].word + 1 === a.word && a.aligned && left[from - 1].aligned
      && left[from - 1].end <= b.start && b.end <= a.start && !a.hidden && !a.cut && !left[from - 1].cut
      && !project.speaker_marks?.some(mark => mark.line_id === project.lines[a.line].id && mark.word_index >= a.word)
      ? a : undefined;
    const blocked = (!original.length && !insertBefore) || original.some(term => !term.aligned || term.hidden || term.cut
      || (original.length !== repeat.length && term.line !== a.line)
      || project.lines[term.line].speaker !== project.lines[a.line].speaker
      || project.speaker_marks?.some(mark => mark.line_id === project.lines[term.line].id
        && (mark.word_index === term.word || (mark.word_index > term.word && original.length !== repeat.length))))
      || repeat.some(term => !term.aligned || term.hidden || term.cut || excluded.some(line => term.start < line.end && term.end > line.start));
    rows.push({ original, repeat, blocked, speakerChange, insertBefore,
      changed: phrase(original) !== phrase(repeat) || original.length !== repeat.length });
  }
  return rows;
}

type Replacement = { terms?: Term[]; end: number; last: number; joined?: boolean; insert: Term[] };

export function applyTerms(lines: ListenLine[], rows: Difference[], choices: Set<number>) {
  const changes = new Map<number, Map<number, Replacement>>();
  rows.forEach(({ original, repeat, blocked, changed, insertBefore }, index) => {
    if (!choices.has(index) || blocked || !changed) return;
    (insertBefore ? [insertBefore] : original).forEach((term, position) => {
      let replacements = changes.get(term.line);
      if (!replacements) changes.set(term.line, replacements = new Map());
      const change: Replacement = replacements.get(term.word) || { end: term.end, last: term.word, insert: [] };
      if (insertBefore) change.insert.push(...repeat);
      else if (original.length === repeat.length) change.terms = [repeat[position]];
      else {
        change.terms = position ? [] : repeat;
        change.joined = position > 0 && repeat.length > 0;
        const last = original[original.length - 1];
        change.end = last.end;
        change.last = last.word;
      }
      replacements.set(term.word, change);
    });
  });
  return lines.map((line, index) => {
    const replacements = changes.get(index);
    if (!replacements) return line;
    const parts = exactParts(line);
    const words: ListenWord[] = [];
    let text = "";
    let pending = "";
    let removed = false;
    let approx = line.approx;
    line.words.forEach((word, position) => {
      const change = replacements.get(position);
      const part = parts[position];
      let before = part.before;
      if (removed) {
        if (!before.trim() && !/[\r\n]/.test(before)) before = pending;
        else if (pending.trim() || /[\r\n]/.test(pending)) before = pending.replace(/[ \t]+$/, "") + before;
      }
      const replacement = change?.terms;
      if (change) for (const inserted of change.insert) {
        text += (before || separator(text, inserted.text)) + inserted.text;
        before = separator(inserted.text, part.text);
        words.push({ text: inserted.text, start: inserted.start, end: inserted.end, cut: false });
        approx ||= inserted.approx;
      }
      if (!change || !replacement) {
        text += before + part.text + part.after;
        words.push(word);
        removed = false;
        return;
      }
      if (replacement.length !== 1) approx = true;
      if (replacement.length === 0) {
        if (change.joined) {
          text += (before.trim() || /[\r\n]/.test(before) ? before : "") + part.after;
          removed = false;
          return;
        }
        if (position === parts.length - 1) {
          text += before.replace(/[ \t]+$/, "") + part.after;
          removed = false;
          return;
        }
        pending = before + part.after;
        removed = true;
        return;
      }
      removed = false;
      const step = (change.end - word.start) / replacement.length;
      replacement.forEach((item, offset) => {
        const previous = replacement[offset - 1];
        const gap = !previous ? before : item.line === previous.line ? item.before : separator(previous.text, item.text);
        const following = replacement[offset + 1]?.before ?? (parts[change.last].after || parts[change.last + 1]?.before || "");
        let value = item.text;
        const prefix = value.match(/^\p{P}+/u)?.[0];
        const suffix = value.match(/\p{P}+$/u)?.[0];
        if (prefix && gap.endsWith(prefix) && value !== prefix) value = value.slice(prefix.length);
        if (suffix && following.startsWith(suffix) && value !== suffix) value = value.slice(0, -suffix.length);
        text += gap + value;
        words.push({ ...word, text: value, start: word.start + offset * step,
          end: offset === replacement.length - 1 ? change.end : word.start + (offset + 1) * step });
      });
      text += part.after;
    });
    return { ...line, words, text, approx };
  });
}
