import { ApiError, getCoded, postCoded, sendCoded } from "./api";
import type { SpeechProject } from "./speech";

const U32_MAX = 4_294_967_295;

export type PlanKind = "tempo" | "pause" | "note" | "reference";
export type AnnotationPlan =
  | { kind: "tempo"; target_wpm: number }
  | { kind: "pause"; pause_ms: number }
  | { kind: "note"; text: string }
  | { kind: "reference"; block_id: string; take: number | null };

export type DirectorAnnotation = {
  id: string;
  chapter: string;
  start_id: string;
  end_id: string;
  plan: AnnotationPlan;
};

export type AnnotationList = {
  revision: number;
  annotations: DirectorAnnotation[];
  invalid_ids: string[];
};

export type SaveAnnotationInput = {
  revision: number;
  id?: string;
  chapter: string;
  start_id: string;
  end_id: string;
  plan: AnnotationPlan;
};

export type SavedAnnotation = {
  annotation: DirectorAnnotation;
  revision: number;
};

export type DeletedAnnotation = {
  id: string;
  revision: number;
};

export type ListenerDecision = "accept" | "fix" | "dismiss";

export type SignalDecision = {
  decision: ListenerDecision;
  remark: string | null;
};

export type DecisionSignal = {
  id: string;
  kind: "previous" | "next" | "approved";
  delta_pct: number;
  fingerprint: string;
  decision: SignalDecision | null;
};

export type ReviewDecisionSignal = {
  id: string;
  kind: "previous" | "next" | "approved";
  delta_pct: number;
  fingerprint: string | null;
  decision: SignalDecision | null;
};

export type ValidatedReview = {
  snapshot: string;
  revision: number;
  signals: ReviewDecisionSignal[];
};

export type SaveDecisionInput = {
  revision: number;
  snapshot: string;
  fingerprint: string;
  decision: ListenerDecision;
  remark: string | null;
};

export type SavedDecision = SaveDecisionInput & {
  revision: number;
};

export type RangeProblem = "invalidOrder" | "differentChapters" | "adjacentOnly" | "rangeChanged";

function invalidResponse(field: string): never {
  throw new ApiError("invalid_response", field);
}

function recordAt(value: unknown, field: string): Record<string, unknown> {
  if (value === null || typeof value !== "object" || Array.isArray(value)) invalidResponse(field);
  return value as Record<string, unknown>;
}

function arrayAt(value: unknown, field: string): readonly unknown[] {
  if (!Array.isArray(value)) invalidResponse(field);
  return value as readonly unknown[];
}

function stringAt(value: unknown, field: string): string {
  if (typeof value !== "string" || value.trim() === "") invalidResponse(field);
  return value;
}

function numberAt(value: unknown, field: string): number {
  if (typeof value !== "number" || !Number.isFinite(value)) invalidResponse(field);
  return value;
}

function integerAt(value: unknown, field: string, min: number, max: number): number {
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < min || value > max) invalidResponse(field);
  return value;
}

function revisionAt(value: unknown, field: string): number {
  return integerAt(value, field, 0, Number.MAX_SAFE_INTEGER);
}

function parseDecisionValue(value: unknown, field: string): ListenerDecision {
  if (value === "accept" || value === "fix" || value === "dismiss") return value;
  return invalidResponse(field);
}

function parseSignalDecision(value: unknown, field: string): SignalDecision {
  const record = recordAt(value, field);
  const decision = parseDecisionValue(record.decision, `${field}.decision`);
  if (!Object.hasOwn(record, "remark") || (record.remark !== null && typeof record.remark !== "string")) {
    return invalidResponse(`${field}.remark`);
  }
  return { decision, remark: record.remark };
}

function parsePlan(value: unknown): AnnotationPlan {
  const plan = recordAt(value, "plan");
  const kind = stringAt(plan.kind, "plan.kind");
  if (kind === "tempo") {
    return { kind, target_wpm: integerAt(plan.target_wpm, "plan.target_wpm", 1, U32_MAX) };
  }
  if (kind === "pause") {
    return { kind, pause_ms: integerAt(plan.pause_ms, "plan.pause_ms", 0, 10_000) };
  }
  if (kind === "note") {
    return { kind, text: stringAt(plan.text, "plan.text") };
  }
  if (kind === "reference") {
    const block_id = stringAt(plan.block_id, "plan.block_id");
    const take = plan.take === undefined || plan.take === null
      ? null : integerAt(plan.take, "plan.take", 0, U32_MAX);
    return { kind, block_id, take };
  }
  return invalidResponse("plan.kind");
}

function parseAnnotation(value: unknown, field: string): DirectorAnnotation {
  const annotation = recordAt(value, field);
  return {
    id: stringAt(annotation.id, `${field}.id`),
    chapter: stringAt(annotation.chapter, `${field}.chapter`),
    start_id: stringAt(annotation.start_id, `${field}.start_id`),
    end_id: stringAt(annotation.end_id, `${field}.end_id`),
    plan: parsePlan(annotation.plan),
  };
}

function samePlan(a: AnnotationPlan, b: AnnotationPlan): boolean {
  if (a.kind !== b.kind) return false;
  if (a.kind === "tempo" && b.kind === "tempo") return a.target_wpm === b.target_wpm;
  if (a.kind === "pause" && b.kind === "pause") return a.pause_ms === b.pause_ms;
  if (a.kind === "note" && b.kind === "note") return a.text === b.text;
  if (a.kind === "reference" && b.kind === "reference") {
    return a.block_id === b.block_id && a.take === b.take;
  }
  return false;
}

function wirePlan(plan: AnnotationPlan): Record<string, unknown> {
  if (plan.kind === "tempo") return { kind: plan.kind, target_wpm: plan.target_wpm };
  if (plan.kind === "pause") return { kind: plan.kind, pause_ms: plan.pause_ms };
  if (plan.kind === "note") return { kind: plan.kind, text: plan.text };
  return plan.take === null
    ? { kind: plan.kind, block_id: plan.block_id }
    : { kind: plan.kind, block_id: plan.block_id, take: plan.take };
}

export function isRevisionConflict(error: unknown): boolean {
  return error instanceof ApiError
    && (error.code === "project_changed" || error.code === "snapshot_changed" || error.code === "http_409");
}

export async function listAnnotations(pid: string): Promise<AnnotationList> {
  const raw: unknown = await getCoded<unknown>(
    `/projects/${encodeURIComponent(pid)}/director/annotations`,
  );
  const record = recordAt(raw, "annotations");
  const annotations = arrayAt(record.annotations, "annotations.annotations")
    .map(annotation => parseAnnotation(annotation, "annotation"));
  const invalid_ids = arrayAt(record.invalid_ids, "annotations.invalid_ids")
    .map(id => stringAt(id, "annotations.invalid_ids"));
  return {
    revision: revisionAt(record.revision, "annotations.revision"),
    annotations,
    invalid_ids,
  };
}

export async function saveAnnotation(pid: string, input: SaveAnnotationInput): Promise<SavedAnnotation> {
  const body: Record<string, unknown> = {
    revision: input.revision,
    chapter: input.chapter,
    start_id: input.start_id,
    end_id: input.end_id,
    plan: wirePlan(input.plan),
  };
  if (input.id !== undefined) body.id = input.id;
  const raw: unknown = await postCoded<unknown>(
    `/projects/${encodeURIComponent(pid)}/director/annotations`,
    body,
  );
  const record = recordAt(raw, "saved_annotation");
  const annotation = parseAnnotation(record.annotation, "saved_annotation.annotation");
  const revision = revisionAt(record.revision, "saved_annotation.revision");
  if (input.id !== undefined && annotation.id !== input.id) invalidResponse("annotation.id");
  if (annotation.chapter !== input.chapter || annotation.start_id !== input.start_id
      || annotation.end_id !== input.end_id || !samePlan(annotation.plan, input.plan)) {
    invalidResponse("annotation");
  }
  return { annotation, revision };
}

export async function deleteAnnotation(pid: string, id: string, revision: number): Promise<DeletedAnnotation> {
  if (id.trim() === "" || !Number.isSafeInteger(revision) || revision < 0) {
    throw new ApiError("invalid_request", "annotation");
  }
  const raw: unknown = await sendCoded<unknown>(
    "DELETE",
    `/projects/${encodeURIComponent(pid)}/director/annotations/${encodeURIComponent(id)}?revision=${revision}`,
  );
  const record = recordAt(raw, "deleted_annotation");
  const deletedId = stringAt(record.id, "deleted_annotation.id");
  if (deletedId !== id) invalidResponse("deleted_annotation.id");
  return {
    id: deletedId,
    revision: revisionAt(record.revision, "deleted_annotation.revision"),
  };
}

export async function saveDecision(pid: string, input: SaveDecisionInput): Promise<SavedDecision> {
  if (input.fingerprint.trim() === "" || input.snapshot.trim() === ""
      || !Number.isSafeInteger(input.revision) || input.revision < 0) {
    throw new ApiError("invalid_request", "decision");
  }
  const remark = input.remark !== null && input.remark.trim() !== "" ? input.remark : null;
  const raw: unknown = await postCoded<unknown>(
    `/projects/${encodeURIComponent(pid)}/director/decisions`,
    {
      revision: input.revision,
      snapshot: input.snapshot,
      fingerprint: input.fingerprint,
      decision: input.decision,
      remark,
    },
  );
  const record = recordAt(raw, "saved_decision");
  const fingerprint = stringAt(record.fingerprint, "saved_decision.fingerprint");
  const decision = parseDecisionValue(record.decision, "saved_decision.decision");
  if (!Object.hasOwn(record, "remark") || (record.remark !== null && typeof record.remark !== "string")) {
    return invalidResponse("saved_decision.remark");
  }
  const revision = revisionAt(record.revision, "saved_decision.revision");
  if (fingerprint !== input.fingerprint || decision !== input.decision || record.remark !== remark) {
    invalidResponse("saved_decision");
  }
  return { fingerprint, decision, remark, snapshot: input.snapshot, revision };
}

export function validateReviewReport(value: unknown): ValidatedReview {
  const report = recordAt(value, "report");
  const snapshot = stringAt(report.snapshot, "report.snapshot");
  const revision = revisionAt(report.revision, "report.revision");
  const seen = new Set<string>();
  const signals = arrayAt(report.signals, "report.signals").map((raw): ReviewDecisionSignal => {
    const signal = recordAt(raw, "report.signal");
    const id = stringAt(signal.id, "report.signal.id");
    const kind = stringAt(signal.kind, "report.signal.kind");
    if (kind !== "previous" && kind !== "next" && kind !== "approved") {
      return invalidResponse("report.signal.kind");
    }
    const delta_pct = numberAt(signal.delta_pct, "report.signal.delta_pct");
    let fingerprint: string | null = null;
    if (Object.hasOwn(signal, "fingerprint")) {
      fingerprint = stringAt(signal.fingerprint, "report.signal.fingerprint");
      if (seen.has(fingerprint)) invalidResponse("report.signal.fingerprint");
      seen.add(fingerprint);
    }
    let decision: SignalDecision | null = null;
    if (Object.hasOwn(signal, "decision")) {
      if (fingerprint === null) invalidResponse("report.signal.fingerprint");
      decision = parseSignalDecision(signal.decision, "report.signal.decision");
    }
    return { id, kind, delta_pct, fingerprint, decision };
  });
  return { snapshot, revision, signals };
}

export function annotationRangeProblem(
  project: SpeechProject,
  chapterId: string,
  startId: string,
  endId: string,
  kind: PlanKind,
): RangeProblem | null {
  if (!chapterId || !startId || !endId) return "rangeChanged";
  const chapter = project.chapters.find(item => item.id === chapterId);
  if (!chapter) return "rangeChanged";
  const startIndex = chapter.blocks.findIndex(block => block.id === startId);
  const endIndex = chapter.blocks.findIndex(block => block.id === endId);
  if (startIndex < 0 || endIndex < 0) {
    const startChapter = project.chapters.find(item => item.blocks.some(block => block.id === startId));
    const endChapter = project.chapters.find(item => item.blocks.some(block => block.id === endId));
    if (startChapter && endChapter && startChapter.id !== endChapter.id) return "differentChapters";
    if (!startChapter && !endChapter) return "rangeChanged";
    if ((startChapter && startChapter.id !== chapterId)
        || (endChapter && endChapter.id !== chapterId)) return "differentChapters";
    return "rangeChanged";
  }
  if (startIndex > endIndex) return "invalidOrder";
  if (kind === "pause" && endIndex !== startIndex + 1) return "adjacentOnly";
  return null;
}
