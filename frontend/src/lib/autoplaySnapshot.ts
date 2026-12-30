import { currentPlaybackTake } from "./continuousPlayback";
import { runCovers } from "./playbackQueue";
import { activeTake, engineOf, sameRecording, voiceOf, type Block, type SpeechProject, type Take } from "./speech";

type Scope = { ids?: string[]; from?: string; force?: boolean };

export function autoplayRun(pid: string, generation: number, jobId: string, baseline: SpeechProject, scope: Scope) {
  const order = baseline.chapters.flatMap(c => c.blocks.map(b => b.id));
  const boundary = scope.from === undefined ? 0 : order.indexOf(scope.from);
  const ids = scope.ids ? [...scope.ids] : null;
  const suffix = scope.from === undefined ? null : order.slice(boundary < 0 ? order.length : boundary);
  const selected = ids && new Set(ids);
  const tail = suffix && new Set(suffix);
  const forced = !!scope.force;
  const candidates = new Set<string>();
  const included = new Map<string, Block>();
  for (const chapter of baseline.chapters) {
    for (const block of chapter.blocks) {
      const state = baseline.status?.[block.id]?.state ?? "pending";
      if (block.hidden || state === "skipped" || (selected && !selected.has(block.id))) continue;
      if (tail && !tail.has(block.id)) continue;
      const covered = runCovers({ ids: ids && [block.id], forced }, block, state, engineOf(baseline, block));
      if (covered) candidates.add(block.id);
      if (covered || !forced) included.set(block.id, block);
    }
  }
  return { pid, generation, jobId, baseline, ids, suffix, forced, boundary, order, included, candidates };
}

export type AutoplaySnapshot = ReturnType<typeof autoplayRun> & { fresh: SpeechProject };

export function hasResult(run: AutoplaySnapshot, model: SpeechProject): boolean {
  const results = new Map<string, Take>();
  for (const chapter of run.fresh.chapters) {
    for (const b of chapter.blocks) {
      if (!run.candidates.has(b.id)) continue;
      const before = run.included.get(b.id)!;
      const take = currentPlaybackTake(run.fresh, b);
      if (!take) continue;
      // A stale recording can become current again without a change of active take.
      const refreshed = run.baseline.status?.[b.id]?.state === "stale" &&
        run.fresh.status?.[b.id]?.state === "ready" && sameRecording(activeTake(before), take);
      if (refreshed || !before.takes.some(old => sameRecording(old, take))) results.set(b.id, take);
    }
  }
  return model.chapters.some(c => c.blocks.some(b => {
    const result = results.get(b.id);
    const take = result && currentPlaybackTake(model, b);
    return take && sameRecording(result, take);
  }));
}

export function autoplayProject(run: AutoplaySnapshot, live: SpeechProject): SpeechProject {
  const { baseline, fresh, included } = run;
  const mine = new Map(live.chapters.flatMap(c => c.blocks.map(b => [b.id, b] as const)));
  const server = new Map(fresh.chapters.flatMap(c => c.blocks.map(b => [b.id, b] as const)));
  const originalChapter = new Map(baseline.chapters.flatMap(c => c.blocks.map(b => [b.id, c.id] as const)));
  const originalOrder = run.order.filter(id => mine.has(id) && included.has(id));
  let position = 0;
  const moved = live.chapters.some(chapter => chapter.blocks.some(b => included.has(b.id) &&
    (originalChapter.get(b.id) !== chapter.id || originalOrder[position++] !== b.id)));
  const status: NonNullable<SpeechProject["status"]> = {};
  const chapters = (moved ? live : fresh).chapters.map(chapter => ({
    ...chapter,
    blocks: chapter.blocks.flatMap(({ id }) => {
      const before = included.get(id);
      const local = mine.get(id);
      const saved = server.get(id);
      if (!before || !local || !saved) return [];
      const initial = baseline.status?.[id];
      const now = live.status?.[id];
      const inputChanged = local.text !== before.text || local.direction !== before.direction ||
        voiceOf(live, local) !== voiceOf(baseline, before) || engineOf(live, local) !== engineOf(baseline, before);
      const old = activeTake(before);
      const choice = activeTake(local);
      const chosen = local.active !== before.active || local.pinned !== before.pinned ||
        (!!old && !!choice && (!sameRecording(old, choice) || old.cut?.[0] !== choice.cut?.[0] || old.cut?.[1] !== choice.cut?.[1]));
      const result = fresh.status?.[id];
      const changedStatus = (now?.key !== initial?.key || now?.state !== initial?.state) &&
        (now?.key !== result?.key || now?.state !== result?.state);
      const useLocal = chosen || inputChanged || changedStatus;
      const entry = useLocal ? now : result;
      // Until a save supplies a new key the previous ready status still describes the old text/voice.
      if (entry && !(inputChanged && now?.key === initial?.key)) status[id] = entry;
      if (useLocal) return [local];
      return [{
        ...saved,
        hidden: local.hidden !== before.hidden ? local.hidden : saved.hidden,
        pause_ms: local.pause_ms !== before.pause_ms ? local.pause_ms : saved.pause_ms,
        speaker: local.speaker !== before.speaker ? local.speaker : saved.speaker,
        mix: local.mix,
        fx: local.fx,
      }];
    }),
  }));
  return { ...fresh, chapters, status, settings: live.settings };
}
