import { textDigest, type CaptureDriver, type ConfirmedLine } from "./transport";
import type { LineAnchor, LineLexicalUnit, LineReviewContext, Reading, TextRevision } from "./types";
import { toSelection } from "./ranges";

export type LineOperation = "analyze" | "listen" | "recheck" | "preview" | "retain" | "reopen"
  | "audition/plan" | "audition/start" | "audition/listen" | "rhythm";
export type LineDriver = {
  readonly linePrivateAuditionEnabled?: boolean;
  onInvalidate?(listener: () => void): () => void;
  key: string;
  capture: CaptureDriver;
  text: string;
  sampleLang: string;
  sampleRate: number;
  reading?: Reading;
  current(): boolean;
  request(operation: LineOperation, body: unknown): Promise<unknown>;
};
export type Review = {
  review_id: string;
  context: LineReviewContext;
  transcript: string;
  canEditTranscript: boolean;
  units: LineLexicalUnit[];
  groups: LineLexicalUnit[];
  anchors: LineAnchor[];
};

type Span = [number, number];
const same = (a: Span, b: Span) => a[0] === b[0] && a[1] === b[1];
const matches = (a: TextRevision, b: TextRevision) => a.id === b.id && a.rev === b.rev && a.digest === b.digest;
const digest = (value: string) => /^[a-f0-9]{64}$/.test(value);

export type RhythmClass = "short" | "medium" | "long";

export async function proposeRhythm(driver: LineDriver, review: Review, target: CaptureDriver,
  targetAfter: number): Promise<RhythmClass> {
  const reading = target.approvedReading && { ...target.approvedReading };
  const text = target.lineText;
  const revision = target.revision;
  const blockId = target.bid;
  const current = () => driver.current() && target.bid === blockId && target.lineText === text
    && target.revision === revision && driver.capture.revision === revision && target.lineAllowed
    && !!reading && !!target.approvedReading && matches(target.approvedReading, reading);
  const source = review.anchors[0];
  const context = review.context;
  if (!source || review.anchors.length !== 1) throw Error("source_pause_unverified");
  if (!reading || !text || !target.lineAllowed || target.pid !== driver.capture.pid
    || target.revision !== driver.capture.revision || target.bid === driver.capture.bid
    || context.projectId !== target.pid || context.blockId !== driver.capture.bid
    || context.languagePlanRev !== target.revision || reading.digest === context.selected.digest
    || !Number.isSafeInteger(targetAfter) || targetAfter <= 0 || targetAfter >= Array.from(text).length
    || !current() || await textDigest(text) !== reading.digest || !current()) throw Error("stale_source");
  const result = await driver.request("rhythm", {
    request_id: crypto.randomUUID(), review_id: review.review_id, source_after: source.after,
    operation: { kind: "propose", block_id: target.bid, reading: { ...reading }, target_after: targetAfter },
  }) as { block_id: string; reading: TextRevision; target_after: number; class: RhythmClass; saved: boolean };
  if (!current() || result?.saved !== false || result.block_id !== blockId
    || !result.reading || !matches(result.reading, reading) || result.target_after !== targetAfter
    || !["short", "medium", "long"].includes(result.class)) throw Error("stale_source");
  return result.class;
}

export function excerpt(text: string, [from, to]: Span) {
  return Array.from(text).slice(from, to).join("");
}

function checkSpan(span: Span, start: number, end: number) {
  if (!Array.isArray(span) || span.length !== 2 || !span.every(Number.isSafeInteger)
    || span[0] < start || span[0] >= span[1] || span[1] > end) throw Error("invalid_frames");
}

export async function checkedReview(driver: LineDriver, sample: ConfirmedLine, lang: string, raw: unknown,
  anchors: LineAnchor[], previous?: Review, edit?: string): Promise<Review> {
  const review = structuredClone(raw) as Review;
  const { context, units, groups, transcript } = review;
  const { audio } = context;
  const old = previous?.context;
  if (!/^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/.test(review.review_id)
    || review.review_id === previous?.review_id || context.projectId !== driver.capture.pid
    || context.blockId !== driver.capture.bid || context.languagePlanRev !== driver.capture.revision
    || context.sampleId !== sample.sample_id || context.sampleRev !== sample.rev
    || audio.from !== sample.from || audio.to !== sample.to || audio.format !== "pcm_s16le_mono"
    || audio.sampleRate !== driver.sampleRate || !digest(audio.hash)
    || !matches(context.selected, sample.reading) || !matches(context.original, driver.reading?.original ?? sample.reading)
    || !digest(context.preparedDigest) || !digest(context.languagePlanDigest)
    || (driver.reading && context.preparedDigest !== driver.reading.preparedDigest)
    || !Number.isSafeInteger(context.transcriptRev) || context.transcriptRev < 1
    || (old && (old.audio.hash !== audio.hash || old.audio.sampleRate !== audio.sampleRate
      || context.preparedDigest !== old.preparedDigest || context.languagePlanDigest !== old.languagePlanDigest
      || context.transcriptRev !== old.transcriptRev + Number(edit !== undefined)))
    || typeof transcript !== "string" || !transcript.trim() || context.transcriptDigest !== await textDigest(transcript)
    || (previous && (transcript !== (edit ?? previous.transcript) || units.length !== previous.units.length))
    || typeof review.canEditTranscript !== "boolean" || (review.canEditTranscript && sample.storage !== "session")
    || !Array.isArray(review.anchors) || review.anchors.length !== anchors.length
    || anchors.some((a, i) => a.after !== review.anchors[i].after || a.frame !== review.anchors[i].frame)
    || !Array.isArray(units) || !units.length || !Array.isArray(groups) || !driver.current()) throw Error("stale_source");

  const expected: LineLexicalUnit[] = [];
  const sourceLength = Array.from(driver.text).length;
  const heardLength = Array.from(transcript).length;
  for (const [i, unit] of units.entries()) {
    const prior = units[i - 1];
    const sharedSource = prior && same(prior.source, unit.source);
    const sharedFrames = prior && same(prior.frames, unit.frames);
    checkSpan(unit.source, prior && !sharedSource ? prior.source[1] : 0, sourceLength);
    checkSpan(unit.transcript, prior ? prior.transcript[1] : 0, heardLength);
    checkSpan(unit.frames, prior && !sharedFrames ? prior.frames[1] : audio.from, audio.to);
    if (unit.speechLang !== lang || (previous && (!same(previous.units[i].frames, unit.frames)
      || !same(previous.units[i].source, unit.source)))) throw Error("line_mismatch");
    if (sharedSource || sharedFrames) {
      const group = expected[expected.length - 1];
      group.source[1] = unit.source[1];
      group.transcript[1] = unit.transcript[1];
      group.frames[1] = unit.frames[1];
    } else expected.push(structuredClone(unit));
  }
  if (groups.length !== expected.length || expected.some((unit, i) => groups[i].speechLang !== lang
    || !same(unit.frames, groups[i].frames) || !same(unit.source, groups[i].source)
    || !same(unit.transcript, groups[i].transcript))) throw Error("invalid_frames");
  return review;
}

export function recheckBody(text: string, review: Review, focus: number | null, pause: number | null, draft: string) {
  const body = { request_id: crypto.randomUUID(), review_id: review.review_id,
    pronunciation_confirmed: true, units: review.units, anchors: [] as LineAnchor[] };
  if (draft !== review.transcript) {
    const normalized = (s: string) => s.trim().toLowerCase().replace(/\s+/gu, "").replaceAll("，", ",");
    if (!review.canEditTranscript || normalized(draft) !== normalized(review.transcript)) throw Error("line_mismatch");
    return { ...body, transcript: draft };
  }
  if (pause !== null) {
    const left = review.groups[pause], right = review.groups[pause + 1];
    if (!left || !right || left.frames[1] >= right.frames[0]) throw Error("invalid_frames");
    body.anchors.push({ after: left.source[1], frame: Math.floor((left.frames[1] + right.frames[0]) / 2) });
  }
  if (focus === null) return body;
  const group = review.groups[focus];
  if (!group) throw Error("invalid_frames");
  const range = { from: group.source[0], to: group.source[1], expected: excerpt(text, group.source) };
  toSelection(text, range);
  return { ...body, focus: { focus: range, frame: group.frames[0] } };
}
