import { createContext } from "react";
import { review } from "./directorReview";
import { activeTake, engineOf, type Block, type SpeechProject } from "./speech";

export const TimelineDecisionReload = createContext<(() => void) | null>(null);

type Row = {
  id: string; status: string; speaker?: string; lang?: string; take?: number | null; chapter?: string;
  match_previous?: { block_id: string; take: number; correction: number | null } | { reason: string };
  linked_to?: string | null;
  comparisons?: { previous: { id: string | null } };
};

function refusal(reason: string, earlier: boolean) {
  switch (reason) {
    case "chapter_start": return earlier ? "differentChapter" : "noPrevious";
    case "previous_changed": return "changedSource";
    case "hidden": return "hiddenSource";
    case "chain": return "linkedSource";
    case "speaker": return "differentRole";
    case "silent":
    case "missing_speech": return "noAudio";
    case "unknown_language": return "unknownLanguage";
    case "language": return "differentLanguage";
    case "no_active": return "inactiveSource";
    case "cut": return "trimmedSource";
    case "failed_qc": return "failedCheck";
    default: return "unavailable";
  }
}

export function previousContext(project: SpeechProject, chapter: string, block: Block) {
  const index = project.chapters.findIndex(item => item.id === chapter);
  const lines = project.chapters[index]?.blocks;
  const at = lines?.findIndex(item => item.id === block.id);
  const previous = at === undefined ? undefined : lines?.[at - 1];
  return { index, at, previous };
}

export async function previousReview(pid: string, project: SpeechProject, chapter: string, block: Block) {
  const { index, at, previous } = previousContext(project, chapter, block);
  const ids = previous ? [previous.id, block.id] : [block.id];
  const report = await review(pid, { ids }, 20);
  const rows: Row[] = report.blocks.filter(row => ids.includes(row.id));
  const target = rows.find(row => row.id === block.id);
  const source = rows.find(row => row.id === previous?.id);
  const match = target?.match_previous;
  const linked = !!target?.linked_to;
  const verified = source && previous && source.chapter === chapter && source.speaker === previous.speaker
    && source.take === previous.active && (!linked || target?.linked_to === source.id)
    && (!target?.comparisons || target.comparisons.previous.id === source.id);
  const details = verified ? {
    block: source.id, role: source.speaker, language: source.lang === "auto" ? "" : source.lang,
    take: source.take != null && Number.isSafeInteger(source.take) && source.take >= 0 ? source.take : null,
  } : null;
  const result = { snapshot: report.snapshot, linked, block, targetStatus: target?.status, details };
  if (!target || !match || engineOf(project, block) !== "drama3" || !report.snapshot?.trim()) {
    return { ...result, linked: false, source: null, reason: "unavailable" } as const;
  }
  if (target.chapter !== chapter || target.take !== block.active || target.linked_to !== (block.match_previous?.source ?? null)
    || (block.match_previous && block.match_previous.target !== block.id)) {
    return { ...result, linked: false, source: null, reason: "changedSource" } as const;
  }
  if (target.status === "missing") {
    return { ...result, source: null, reason: "noAudio" } as const;
  }
  if ("reason" in match) {
    const earlier = at === 0 && project.chapters.slice(0, index).some(item => item.blocks.length);
    return { ...result, source: null, reason: refusal(match.reason, earlier) } as const;
  }
  if (source?.status === "missing" || source?.status === "modified") {
    return { ...result, source: null, reason: source.status === "missing" ? "noAudio" : "changedSource" } as const;
  }
  if (!verified || source.id !== match.block_id || source.speaker !== block.speaker
    || match.take !== previous.active || source.take !== match.take || !Number.isSafeInteger(match.take)
    || !activeTake(previous)?.file?.trim()) {
    return { ...result, source: null, reason: "changedSource" } as const;
  }
  if (!source.speaker?.trim() || typeof source.lang !== "string" || match.take < 0 ||
    !(match.correction === null || (Number.isFinite(match.correction) && match.correction >= 0.92 && match.correction <= 1.08))) {
    return { ...result, source: null, reason: "unavailable" } as const;
  }
  // Eligibility describes the next trial, not the provenance of a stale recording.
  const stale = linked && target.status === "stale";
  return { ...result, reason: stale ? "changedSource" : null, source: {
    ...match, correction: stale ? null : match.correction,
  } } as const;
}

export type PreviousReview = Awaited<ReturnType<typeof previousReview>>;
export type Trial = { snapshot: string; enable: boolean; source: string | null; block: Block };
