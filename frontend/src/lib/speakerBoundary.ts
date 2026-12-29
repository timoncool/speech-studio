import { recognitionGeneration } from "./api";
import {
  mergeNext, splitLine, transcriptParts,
  type FullSpeakerMark, type ListenLine, type ListenProject, type ListenWord,
  type SpeakerMark, type SpeakerMarkKind, type SpeakerMatch,
} from "./listen";

export type SpeakerBoundaryReason =
  | "one_word" | "short" | "tight_gap" | "overlap" | "approx" | "similar_profile";
export type SpeakerBoundaryEdge = "left" | "right";

export type SpeakerBoundaryWord = {
  edge: SpeakerBoundaryEdge;
  lineIndex: number;
  lineId: string;
  wordIndex: number;
  text: string;
  start: number;
  end: number;
  cut: boolean;
  speaker: string;
  speakerName: string;
};

export type SpeakerBoundaryLine = {
  id: string;
  speaker: string;
  speakerName: string;
  text: string;
  start: number;
  end: number;
  wordCount: number;
};

export type SpeakerBoundaryProfile = {
  name: string;
  kind: "profile" | "voice";
  leftScore: number;
  rightScore: number;
  threshold?: number;
};

export type SpeakerBoundaryItem = {
  id: string;
  generation: number;
  leftIndex: number;
  rightIndex: number;
  left: SpeakerBoundaryLine;
  right: SpeakerBoundaryLine;
  leftWord: SpeakerBoundaryWord;
  rightWord: SpeakerBoundaryWord;
  gap: number;
  overlap: number;
  reasons: SpeakerBoundaryReason[];
  profile?: SpeakerBoundaryProfile;
};

export type SpeakerBoundaryOptions = {
  hiddenSpeakers?: ReadonlySet<string>;
  matches?: Record<string, SpeakerMatch> | null;
  threshold?: number;
};

export type BoundaryWordRef = {
  line: ListenLine;
  lineIndex: number;
  word: ListenWord;
  wordIndex: number;
};

export type LiveSpeakerBoundary = {
  leftIndex: number;
  rightIndex: number;
  left: ListenLine;
  right: ListenLine;
  leftWordIndex: number;
  rightWordIndex: number;
  leftWord: ListenWord;
  rightWord: ListenWord;
};

const OVERLAP_EPSILON = 0.02;
const TIGHT_GAP_SECONDS = 0.35;
const SHORT_LINE_SECONDS = 1.6;
const SHORT_LINE_WORDS = 2;
const PROFILE_MARGIN = 0.08;

function sameValue(left: unknown, right: unknown): boolean {
  if (left === right) return true;
  if (Array.isArray(left)) {
    return Array.isArray(right) && left.length === right.length && left.every((item, index) => sameValue(item, right[index]));
  }
  if (!left || !right || typeof left !== "object" || typeof right !== "object" || Array.isArray(right)) return false;
  const a = left as Record<string, unknown>;
  const b = right as Record<string, unknown>;
  const keys = Object.keys(a);
  return keys.length === Object.keys(b).length
    && keys.every((key) => Object.hasOwn(b, key) && sameValue(a[key], b[key]));
}

export function sameProjectState(left: ListenProject, right: ListenProject): boolean {
  return sameValue(left, right);
}

export function isFullSpeakerMark(mark: SpeakerMark): mark is FullSpeakerMark {
  return typeof mark.generation === "number" && typeof mark.start === "number" && typeof mark.end === "number"
    && (mark.kind === "together" || mark.kind === "uncertain");
}

function validWord(word: ListenWord): boolean {
  return typeof word?.text === "string" && word.text.trim() !== ""
    && Number.isFinite(word.start) && Number.isFinite(word.end) && word.start >= 0 && word.end > word.start;
}

function sameWord(left: ListenWord, right: ListenWord): boolean {
  return left.text === right.text && left.start === right.start && left.end === right.end;
}

function speakerName(project: ListenProject, key: string): string {
  return Object.hasOwn(project.speakers, key) ? project.speakers[key] : key;
}

function uniqueLineIndex(lines: ListenLine[], id: string): number | null {
  let found = -1;
  for (let index = 0; index < lines.length; index++) {
    if (lines[index].id !== id) continue;
    if (found >= 0) return null;
    found = index;
  }
  return found < 0 ? null : found;
}

function wordRef(project: ListenProject, lineId: string, wordIndex: number): BoundaryWordRef | null {
  const lineIndex = uniqueLineIndex(project.lines, lineId);
  if (lineIndex === null) return null;
  const line = project.lines[lineIndex];
  const word = line.words[wordIndex];
  if (!word) return null;
  return { line, lineIndex, word, wordIndex };
}

function exactTarget(project: ListenProject, text: string, start: number, end: number,
  preferredLineId?: string, preferredWordIndex?: number): BoundaryWordRef | null {
  if (preferredLineId !== undefined && preferredWordIndex !== undefined) {
    const lineIndex = uniqueLineIndex(project.lines, preferredLineId);
    if (lineIndex !== null) {
      const line = project.lines[lineIndex];
      const word = line.words[preferredWordIndex];
      if (word && word.text === text && word.start === start && word.end === end) {
        return { line, lineIndex, word, wordIndex: preferredWordIndex };
      }
    }
  }
  const matches: BoundaryWordRef[] = [];
  project.lines.forEach((line, lineIndex) => {
    line.words.forEach((word, wordIndex) => {
      if (word.text === text && word.start === start && word.end === end) {
        matches.push({ line, lineIndex, word, wordIndex });
      }
    });
  });
  return matches.length === 1 ? matches[0] : null;
}

function directTarget(project: ListenProject, mark: FullSpeakerMark): BoundaryWordRef | null {
  const ref = wordRef(project, mark.line_id, mark.word_index);
  if (!ref || !validWord(ref.word) || ref.word.start !== mark.start || ref.word.end !== mark.end) return null;
  return ref;
}

function lineDuration(line: ListenLine): number {
  if (!line.words.length) return line.end - line.start;
  return line.words[line.words.length - 1].end - line.words[0].start;
}

function profileHint(left: ListenLine, right: ListenLine, options: SpeakerBoundaryOptions): SpeakerBoundaryProfile | undefined {
  if (!options.matches) return undefined;
  const leftMatch = options.matches[left.speaker];
  const rightMatch = options.matches[right.speaker];
  const leftBest = leftMatch ? leftMatch.best : null;
  const rightBest = rightMatch ? rightMatch.best : null;
  if (!leftBest || !rightBest || leftBest.name !== rightBest.name || leftBest.kind !== rightBest.kind) return undefined;
  const near = options.threshold !== undefined
    && leftBest.score >= options.threshold - PROFILE_MARGIN
    && rightBest.score >= options.threshold - PROFILE_MARGIN;
  if (!near && !leftBest.same && !rightBest.same) return undefined;
  return {
    name: leftBest.name,
    kind: leftBest.kind,
    leftScore: leftBest.score,
    rightScore: rightBest.score,
    ...(options.threshold === undefined ? {} : { threshold: options.threshold }),
  };
}

function boundaryWord(line: ListenLine, lineIndex: number, wordIndex: number, edge: SpeakerBoundaryEdge,
  project: ListenProject): SpeakerBoundaryWord {
  const word = line.words[wordIndex];
  return {
    edge,
    lineIndex,
    lineId: line.id,
    wordIndex,
    text: word.text,
    start: word.start,
    end: word.end,
    cut: word.cut,
    speaker: line.speaker,
    speakerName: speakerName(project, line.speaker),
  };
}

export function speakerBoundaries(project: ListenProject, options: SpeakerBoundaryOptions = {}): SpeakerBoundaryItem[] {
  const generation = recognitionGeneration(project);
  const result: SpeakerBoundaryItem[] = [];
  for (let leftIndex = 0; leftIndex + 1 < project.lines.length; leftIndex++) {
    const rightIndex = leftIndex + 1;
    const left = project.lines[leftIndex];
    const right = project.lines[rightIndex];
    if (left.hidden || right.hidden || left.speaker === right.speaker) continue;
    if (options.hiddenSpeakers?.has(left.speaker) || options.hiddenSpeakers?.has(right.speaker)) continue;
    const leftWordIndex = left.words.length - 1;
    const rightWordIndex = 0;
    const leftWord = left.words[leftWordIndex];
    const rightWord = right.words[rightWordIndex];
    if (!leftWord || !rightWord || leftWord.cut || rightWord.cut) continue;
    if (!validWord(leftWord) || !validWord(rightWord)) continue;

    const gap = rightWord.start - leftWord.end;
    const overlap = Math.max(0, leftWord.end - rightWord.start, left.end - right.start);
    const reasons: SpeakerBoundaryReason[] = [];
    const add = (reason: SpeakerBoundaryReason) => {
      if (!reasons.includes(reason)) reasons.push(reason);
    };
    if (left.words.length === 1 || right.words.length === 1) add("one_word");
    if ((left.words.length > 1 && (left.words.length <= SHORT_LINE_WORDS || lineDuration(left) <= SHORT_LINE_SECONDS))
      || (right.words.length > 1 && (right.words.length <= SHORT_LINE_WORDS || lineDuration(right) <= SHORT_LINE_SECONDS))) {
      add("short");
    }
    if (gap < -OVERLAP_EPSILON || left.end > right.start + OVERLAP_EPSILON) add("overlap");
    else if (gap <= TIGHT_GAP_SECONDS) add("tight_gap");
    if (left.approx || right.approx) add("approx");
    const profile = profileHint(left, right, options);
    if (profile) add("similar_profile");
    if (!reasons.length) continue;

    const leftEdge = boundaryWord(left, leftIndex, leftWordIndex, "left", project);
    const rightEdge = boundaryWord(right, rightIndex, rightWordIndex, "right", project);
    const id = [
      generation, left.id, leftWordIndex, leftWord.start, leftWord.end,
      right.id, rightWordIndex, rightWord.start, rightWord.end,
    ].join("|");
    result.push({
      id,
      generation,
      leftIndex,
      rightIndex,
      left: {
        id: left.id,
        speaker: left.speaker,
        speakerName: speakerName(project, left.speaker),
        text: left.text,
        start: left.start,
        end: left.end,
        wordCount: left.words.length,
      },
      right: {
        id: right.id,
        speaker: right.speaker,
        speakerName: speakerName(project, right.speaker),
        text: right.text,
        start: right.start,
        end: right.end,
        wordCount: right.words.length,
      },
      leftWord: leftEdge,
      rightWord: rightEdge,
      gap,
      overlap,
      reasons,
      ...(profile ? { profile } : {}),
    });
  }
  return result;
}

export function liveBoundary(project: ListenProject, boundary: SpeakerBoundaryItem): LiveSpeakerBoundary | null {
  if (recognitionGeneration(project) !== boundary.generation) return null;
  const leftIndex = uniqueLineIndex(project.lines, boundary.left.id);
  const rightIndex = uniqueLineIndex(project.lines, boundary.right.id);
  if (leftIndex === null || rightIndex !== leftIndex + 1) return null;
  const left = project.lines[leftIndex];
  const right = project.lines[rightIndex];
  if (left.hidden || right.hidden || left.speaker === right.speaker) return null;
  if (left.speaker !== boundary.left.speaker || right.speaker !== boundary.right.speaker) return null;
  const leftWordIndex = left.words.length - 1;
  const rightWordIndex = 0;
  const leftWord = left.words[leftWordIndex];
  const rightWord = right.words[rightWordIndex];
  if (!leftWord || !rightWord || leftWord.cut || rightWord.cut) return null;
  if (!validWord(leftWord) || !validWord(rightWord)) return null;
  const leftMatches = leftWordIndex === boundary.leftWord.wordIndex && leftWord.text === boundary.leftWord.text
    && leftWord.start === boundary.leftWord.start && leftWord.end === boundary.leftWord.end;
  const rightMatches = rightWordIndex === boundary.rightWord.wordIndex && rightWord.text === boundary.rightWord.text
    && rightWord.start === boundary.rightWord.start && rightWord.end === boundary.rightWord.end;
  if (!leftMatches || !rightMatches) return null;
  return { leftIndex, rightIndex, left, right, leftWordIndex, rightWordIndex, leftWord, rightWord };
}

function moveLastToNext(lines: ListenLine[], leftIndex: number): ListenLine[] {
  const left = lines[leftIndex];
  const right = lines[leftIndex + 1];
  if (left.words.length === 1) {
    const joined = mergeNext(lines, leftIndex);
    const merged = joined[leftIndex];
    const replacement: ListenLine = {
      ...right,
      words: merged.words,
      text: merged.text,
      start: Math.min(merged.start, right.start),
      end: Math.max(merged.end, right.end),
      approx: merged.approx,
    };
    joined[leftIndex] = replacement;
    return joined;
  }
  const split = splitLine(lines, leftIndex, left.words.length - 1);
  const tailIndex = leftIndex + 1;
  const joined = mergeNext(split, tailIndex);
  const merged = joined[tailIndex];
  const originalRight = split[tailIndex + 1];
  const replacement: ListenLine = {
    ...originalRight,
    words: merged.words,
    text: merged.text,
    start: Math.min(merged.start, originalRight.start),
    end: Math.max(merged.end, originalRight.end),
    approx: merged.approx,
  };
  joined[tailIndex] = replacement;
  return joined;
}

function moveFirstToPrevious(lines: ListenLine[], leftIndex: number): ListenLine[] {
  const right = lines[leftIndex + 1];
  if (right.words.length === 1) return mergeNext(lines, leftIndex);
  const split = splitLine(lines, leftIndex + 1, 1);
  const joined = mergeNext(split, leftIndex);
  const merged = joined[leftIndex];
  const rightHead = split[leftIndex + 1];
  joined[leftIndex] = {
    ...merged,
    start: Math.min(merged.start, rightHead.start),
    end: Math.max(merged.end, rightHead.end),
  };
  return joined;
}

export function transferBoundaryWord(project: ListenProject, boundary: SpeakerBoundaryItem,
  edge: SpeakerBoundaryEdge): ListenProject | null {
  const live = liveBoundary(project, boundary);
  if (!live) return null;
  const lines = edge === "left"
    ? moveLastToNext(project.lines, live.leftIndex)
    : moveFirstToPrevious(project.lines, live.leftIndex);
  return reconcileSpeakerMarks(project, { ...project, lines });
}

export function setBoundaryMark(project: ListenProject, boundary: SpeakerBoundaryItem,
  edge: SpeakerBoundaryEdge, kind: SpeakerMarkKind): ListenProject | null {
  const live = liveBoundary(project, boundary);
  if (!live) return null;
  const targetLine = edge === "left" ? live.left : live.right;
  const targetWordIndex = edge === "left" ? live.leftWordIndex : live.rightWordIndex;
  const targetWord = edge === "left" ? live.leftWord : live.rightWord;
  const other = edge === "left" ? live.right.speaker : live.left.speaker;
  const otherSpeaker = other !== targetLine.speaker && Object.hasOwn(project.speakers, other) ? other : undefined;
  const mark: FullSpeakerMark = {
    generation: recognitionGeneration(project),
    line_id: targetLine.id,
    word_index: targetWordIndex,
    start: targetWord.start,
    end: targetWord.end,
    kind,
    ...(otherSpeaker === undefined ? {} : { other_speaker: otherSpeaker }),
  };
  const existing = project.speaker_marks ? project.speaker_marks.slice() : [];
  const nextMarks = existing.filter((item) => !(item.line_id === targetLine.id && item.word_index === targetWordIndex));
  nextMarks.push(mark);
  return reconcileSpeakerMarks(project, { ...project, speaker_marks: nextMarks });
}

export function boundaryMark(project: ListenProject, boundary: SpeakerBoundaryItem,
  edge: SpeakerBoundaryEdge): FullSpeakerMark | undefined {
  const word = edge === "left" ? boundary.leftWord : boundary.rightWord;
  const marks = project.speaker_marks;
  if (!marks) return undefined;
  return marks.find((mark): mark is FullSpeakerMark => isFullSpeakerMark(mark)
    && mark.generation === boundary.generation
    && mark.line_id === word.lineId
    && mark.word_index === word.wordIndex);
}

export function reconcileSpeakerMarks(before: ListenProject, after: ListenProject): ListenProject {
  const beforeMarks = before.speaker_marks;
  const afterMarks = after.speaker_marks;
  if ((!beforeMarks || !beforeMarks.length) && (!afterMarks || !afterMarks.length)) return after;
  const generation = recognitionGeneration(after);
  const generationChanged = recognitionGeneration(before) !== generation;
  const source = afterMarks ? afterMarks : [];
  const out: SpeakerMark[] = [];
  const used = new Set<string>();

  for (const mark of source) {
    if (!isFullSpeakerMark(mark)) {
      if (generationChanged) continue;
      const from = wordRef(before, mark.line_id, mark.word_index);
      const to = wordRef(after, mark.line_id, mark.word_index);
      if (from && to && sameWord(from.word, to.word)) out.push(mark);
      continue;
    }
    if (mark.generation !== generation) continue;
    if (generationChanged) {
      const target = directTarget(after, mark);
      if (target) {
        const key = target.line.id + "\u001f" + target.wordIndex;
        if (used.has(key)) continue;
        used.add(key);
        out.push({ ...mark, generation });
      }
      continue;
    }
    const from = wordRef(before, mark.line_id, mark.word_index);
    if (!from || from.word.start !== mark.start || from.word.end !== mark.end) continue;
    const target = exactTarget(after, from.word.text, mark.start, mark.end, mark.line_id, mark.word_index);
    if (!target || !validWord(target.word)) continue;
    if (mark.other_speaker !== undefined && (!mark.other_speaker.trim()
      || mark.other_speaker === target.line.speaker || !Object.hasOwn(after.speakers, mark.other_speaker))) {
      continue;
    }
    const key = target.line.id + "\u001f" + target.wordIndex;
    if (used.has(key)) continue;
    used.add(key);
    out.push({
      generation,
      line_id: target.line.id,
      word_index: target.wordIndex,
      start: target.word.start,
      end: target.word.end,
      kind: mark.kind,
      ...(mark.other_speaker === undefined ? {} : { other_speaker: mark.other_speaker }),
    });
  }
  return { ...after, speaker_marks: out };
}

export function boundaryAuditionRange(project: ListenProject, boundary: SpeakerBoundaryItem,
  edge: SpeakerBoundaryEdge): { start: number; end: number } | null {
  const live = liveBoundary(project, boundary);
  if (!live) return null;
  const cleanLeft: ListenWord[] = [];
  for (let index = live.left.words.length - 1; index >= 0; index--) {
    const word = live.left.words[index];
    if (word.cut) break;
    cleanLeft.unshift(word);
    if (cleanLeft.length === 3) break;
  }
  const cleanRight: ListenWord[] = [];
  for (const word of live.right.words) {
    if (word.cut) break;
    cleanRight.push(word);
    if (cleanRight.length === 3) break;
  }
  const words = edge === "left"
    ? [...cleanLeft.slice(-3), ...cleanRight.slice(0, 2)]
    : [...cleanLeft.slice(-2), ...cleanRight.slice(0, 3)];
  if (!words.length) return null;
  return {
    start: Math.min(...words.map((word) => word.start)),
    end: Math.max(...words.map((word) => word.end)),
  };
}

export function originalBoundaryRange(project: ListenProject,
  boundary: SpeakerBoundaryItem): { start: number; end: number } | null {
  const live = liveBoundary(project, boundary);
  if (!live) return null;
  return {
    start: Math.min(live.left.start, live.right.start),
    end: Math.max(live.left.end, live.right.end),
  };
}

export function boundaryContext(line: ListenLine, edge: SpeakerBoundaryEdge): string {
  const parts = transcriptParts(line);
  const indexes: number[] = [];
  if (edge === "left") {
    for (let index = line.words.length - 1; index >= 0 && indexes.length < 2; index--) {
      if (line.words[index].cut) break;
      indexes.unshift(index);
    }
  } else {
    for (let index = 0; index < line.words.length && indexes.length < 2; index++) {
      if (line.words[index].cut) break;
      indexes.push(index);
    }
  }
  return indexes.map((index) => parts[index].before + parts[index].text).join("").trim();
}
