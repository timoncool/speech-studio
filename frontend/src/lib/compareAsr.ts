import { recognitionGeneration, separator, transcriptParts, type ListenLine, type ListenProject, type ListenWord, type Token } from "./listen";
import type { Revision } from "./subtitleBounds";

export const localEngines = ["parakeet", "nemotron", "gigaam", "whisper"] as const;
export type RangeRequest = Revision & { start: number; end: number; engine: typeof localEngines[number]; lang: string };
type Preview = RangeRequest & { project_id: string; lines: ListenLine[]; speakers: Record<string, string> };
type Conflict = { conflict: "project_changed"; current_rev: number; candidate: Preview };

export function sameRecording(base: ListenProject, current: ListenProject) {
  return current.kind === base.kind && current.version === base.version && current.source === base.source
    && current.created === base.created && current.origin === base.origin && current.duration === base.duration
    && current.key === base.key && recognitionGeneration(current) === recognitionGeneration(base)
    && JSON.stringify(current.settings) === JSON.stringify(base.settings)
    && JSON.stringify(current.made) === JSON.stringify(base.made);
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

type Term = ListenWord & { line: number; word: number; before: string; approx: boolean; hidden: boolean; speaker: string };
export type Difference = {
  original: Term[]; repeat: Term[]; blocked: boolean; changed: boolean; speakerChange: boolean;
  insertBefore?: Term;
};

export function phrase(terms: Term[]) {
  return terms.map((term, i) => (i && term.line !== terms[i - 1].line
    ? separator(terms[i - 1].text, term.text) : term.before) + term.text).join("").trim();
}

function terms(lines: ListenLine[], speakers: Record<string, string>, selected?: Token[], hidden?: Set<string>) {
  const result: Term[] = [];
  const indices = selected && new Set(selected.map(token => token.line + ":" + token.word));
  lines.forEach((line, index) => {
    const parts = transcriptParts(line);
    line.words.forEach((item, word) => {
      if (!indices || indices.has(index + ":" + word)) result.push({
        ...item, ...parts[word], line: index, word, speaker: speakers[line.speaker],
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
      && left[from - 1].end <= b.start && b.end <= a.start && !a.hidden && !a.cut && !left[from - 1].cut
      && !project.speaker_marks?.some(mark => mark.line_id === project.lines[a.line].id && mark.word_index >= a.word)
      ? a : undefined;
    const blocked = (!original.length && !insertBefore) || original.some(term => term.hidden || term.cut
      || project.lines[term.line].speaker !== project.lines[a.line].speaker
      || project.speaker_marks?.some(mark => mark.line_id === project.lines[term.line].id
        && (mark.word_index === term.word || (mark.word_index > term.word && original.length !== repeat.length))))
      || repeat.some(term => term.hidden || term.cut || excluded.some(line => term.start < line.end && term.end > line.start));
    rows.push({ original, repeat, blocked, speakerChange, insertBefore,
      changed: phrase(original) !== phrase(repeat) || original.length !== repeat.length });
  }
  return rows;
}

type Replacement = { terms: Term[]; end: number; insert: Term[] };

export function applyTerms(lines: ListenLine[], rows: Difference[], choices: Set<number>) {
  const changes = new Map<number, Map<number, Replacement>>();
  rows.forEach(({ original, repeat, blocked, changed, insertBefore }, index) => {
    if (!choices.has(index) || blocked || !changed) return;
    (insertBefore ? [insertBefore] : original).forEach((term, position) => {
      let replacements = changes.get(term.line);
      if (!replacements) changes.set(term.line, replacements = new Map());
      const change: Replacement = replacements.get(term.word) || { terms: [term], end: term.end, insert: [] };
      if (insertBefore) change.insert.push(...repeat);
      else if (original.length === repeat.length) change.terms = [repeat[position]];
      else {
        change.terms = position ? [] : repeat;
        const last = original[original.length - 1];
        if (last.line === term.line) change.end = last.end;
      }
      replacements.set(term.word, change);
    });
  });
  return lines.map((line, index) => {
    const replacements = changes.get(index);
    if (!replacements) return line;
    const parts = transcriptParts(line);
    const words: ListenWord[] = [];
    let text = "";
    let previous = "";
    let removed = false;
    let approx = line.approx;
    line.words.forEach((word, position) => {
      const change = replacements.get(position);
      const replacement = change?.terms;
      if (change) for (const inserted of change.insert) {
        text += separator(previous, inserted.text) + inserted.text;
        previous = inserted.text;
        words.push({ text: inserted.text, start: inserted.start, end: inserted.end, cut: false });
        approx ||= inserted.approx;
        removed = true;
      }
      if (replacement && replacement.length !== 1) approx = true;
      if (replacement?.length === 0) {
        removed = true;
        return;
      }
      const items = replacement || [parts[position]];
      items.forEach((item, offset) => {
        const before = removed ? separator(previous, item.text) : offset ? item.before
          : separator(previous, item.text, !!parts[position].before);
        text += before + item.text;
        previous = item.text;
        removed = false;
        if (!change) words.push(word);
        else {
          const end = change.end;
          const step = (end - word.start) / items.length;
          words.push({ ...word, text: item.text, start: word.start + offset * step,
            end: offset === items.length - 1 ? end : word.start + (offset + 1) * step });
        }
      });
    });
    return { ...line, words, text: text.trim(), approx };
  });
}
