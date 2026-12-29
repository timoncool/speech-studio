import type { SpeechProject } from "../speech";
import type { Language, LanguagePlan, Reading, TextRevision } from "./types";
import { toSelection } from "./ranges";

export type ReadingTarget = {
  text: string;
  plan: LanguagePlan;
  reading?: Reading;
  undo?: { operation: string; reading: Reading; text: string; plan: LanguagePlan };
};

type Choice = {
  original: TextRevision;
  selected: TextRevision;
  text: string;
  approved: true;
  requires_translation: boolean;
  language_plan: LanguagePlan;
  language_confirmed: true;
};
export type Draft = {
  expected_revision: number;
  action: { select: Choice } | { clear: { selected: TextRevision } } | { undo: { operation: string } };
};
export type Commit = { draft: Draft; request_id: string; preview_id: string; confirmed: true };
export type ReadingSession = {
  targets: ReadonlyMap<string, ReadingTarget>;
  recipe: string;
  current(): boolean;
  preview(bid: string, draft: Draft): Promise<unknown>;
  commit(bid: string, body: Commit): Promise<unknown>;
};

export function readingTargets(project: SpeechProject, defaults: ReadonlyMap<string, LanguagePlan>) {
  const bindings = new Map(project.performance?.bindings?.map(binding => [binding.blockId, binding]));
  const targets = new Map<string, ReadingTarget>();
  for (const chapter of project.chapters) for (const block of chapter.blocks) {
    if (block.hidden || !block.text.trim()) continue;
    const binding = bindings.get(block.id);
    const reading = binding?.reading;
    const plan = binding?.languagePlan ?? defaults.get(block.id);
    if (!plan) continue;
    const selected = reading?.selected;
    const text = selected ? project.reading_revisions?.[`${selected.id}@${selected.rev}`] : block.text;
    if (text === undefined || (reading && (reading.original.id !== block.id
      || project.reading_revisions?.[`${block.id}@${reading.original.rev}`] !== block.text))) throw Error("stale_source");
    targets.set(block.id, structuredClone({ text, plan, reading }));
  }
  return targets;
}

async function digest(text: string) {
  const hash = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  return Array.from(new Uint8Array(hash), byte => byte.toString(16).padStart(2, "0")).join("");
}

export function unresolved(lang: Language) {
  return !lang.effective.trim() || /^(auto|und)(-|$)/i.test(lang.effective) || lang.source === "unknown";
}

export function validatePlan(text: string, plan: LanguagePlan) {
  if (!text.trim() || /\p{Surrogate}/u.test(text)) throw new RangeError("invalid_scalar");
  let end = 0;
  for (const segment of plan.segments) {
    toSelection(text, segment);
    if (segment.from < end) throw new RangeError("overlap");
    end = segment.to;
  }
  for (const lang of [plan.sourceLang, plan.textLang, plan.speechLang, ...plan.segments.flatMap(s => [s.textLang, s.speechLang])]) {
    if (unresolved(lang)) throw Error("ambiguous_language");
  }
}

export async function selectReading(id: string, source: string, target: ReadingTarget, text: string, plan: LanguagePlan): Promise<Draft["action"]> {
  validatePlan(text, plan);
  const hash = await digest(source);
  const original = target.reading?.original ?? { id, rev: 1, digest: hash };
  if (original.id !== id || original.digest !== hash) throw Error("stale_source");
  const previous = target.reading?.selected ?? original;
  if (previous.digest !== await digest(target.text)) throw Error("stale_source");
  const selected = text === target.text ? previous : text === source ? original
    : { id: crypto.randomUUID(), rev: previous.rev + 1, digest: await digest(text) };
  return { select: { original, selected, text, approved: true, language_confirmed: true,
    requires_translation: target.reading?.requiresTranslation === true, language_plan: plan } };
}

type Reply = {
  block_id: string; saved: boolean; rev: number; preview_id: string; annotation_only: boolean; m2: boolean;
  reading: Reading | null; language_plan: LanguagePlan | null; selected_text?: string;
  engine_text?: string; map_version: string | null; engine_range: null; undo_operation?: string;
};

function same(left: unknown, right: unknown): boolean {
  if (left === right) return true;
  if (!left || !right || typeof left !== "object" || typeof right !== "object") return false;
  return Object.keys(left).length === Object.keys(right).length && Object.entries(left).every(([key, value]) =>
    Object.hasOwn(right, key) && same(value, Reflect.get(right, key)));
}

export async function checkReply(raw: unknown, bid: string, draft: Draft, target: ReadingTarget, commit?: Commit) {
  const reply = raw as Reply;
  const invalid = Error("acting_response");
  if (!reply || reply.block_id !== bid || reply.saved !== !!commit || reply.rev !== draft.expected_revision + Number(!!commit)
    || reply.annotation_only !== true || reply.m2 !== false || reply.engine_range !== null
    || !/^[a-f0-9]{64}$/.test(reply.preview_id) || (commit && reply.preview_id !== commit.preview_id)) throw invalid;
  const { action } = draft;
  if ("clear" in action) {
    if (reply.reading !== null || reply.language_plan !== null || reply.map_version !== null
      || (commit && reply.undo_operation !== commit.request_id)) throw invalid;
  } else {
    const { reading } = reply;
    if (!reading || typeof reply.engine_text !== "string" || typeof reply.map_version !== "string"
      || !/^[a-f0-9]{64}$/.test(reply.map_version)
      || reading.preparedDigest !== await digest(reply.engine_text)) throw invalid;
    if ("select" in action) {
      const choice = action.select;
      if (choice.text !== reply.selected_text || !same(choice.language_plan, reply.language_plan)
        || !same(choice.original, reading.original) || !same(choice.selected, reading.selected)
        || reading.approved !== true || reading.requiresTranslation !== choice.requires_translation) throw invalid;
    } else if (!target.undo || !same(target.undo.reading, reading) || target.undo.text !== reply.selected_text
      || !same(target.undo.plan, reply.language_plan)) throw invalid;
  }
  return reply;
}
