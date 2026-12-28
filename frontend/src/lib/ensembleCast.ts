import { ApiError, postCoded } from "./api";
import type { SpeechProject } from "./speech";

export type Scene = { chapter_id: string; block_ids: string[] };
export type Audition = { scenes: Scene[]; cast: Record<string, string>; preview_text?: Record<string, string> };
type Item = { block_id: string; voice: string | null; hit: boolean; reason?: string; file?: string };
type Result = {
  plan_id: string; paid: false; missing: number; estimate_seconds?: number;
  scenes: { chapter_id: string; items: Item[] }[];
};
export type Planned = { input: Audition; result: Result };

export function scenesOf(project: SpeechProject, selected: Set<string>) {
  const scenes: Scene[] = [];
  for (const chapter of project.chapters) {
    let scene: Scene | undefined;
    for (const block of chapter.blocks) {
      if (block.hidden || !selected.has(block.id)) {
        scene = undefined;
        continue;
      }
      if (!scene) {
        scene = { chapter_id: chapter.id, block_ids: [] };
        scenes.push(scene);
      }
      scene.block_ids.push(block.id);
    }
  }
  return scenes;
}

export function validateResult(input: Audition, value: unknown, planId?: string) {
  const result = value as Result;
  const invalid = new ApiError("invalid_response", "audition");
  if (result?.paid !== false || typeof result.plan_id !== "string" || !result.plan_id.trim()
    || (planId && planId !== result.plan_id) || !Array.isArray(result.scenes)
    || result.scenes.length !== input.scenes.length
    || (result.estimate_seconds !== undefined && !(Number.isFinite(result.estimate_seconds) && result.estimate_seconds >= 0))) throw invalid;
  let missing = 0;
  const items = result.scenes.flatMap((scene, index) => {
    const expected = input.scenes[index];
    if (scene?.chapter_id !== expected.chapter_id || !Array.isArray(scene.items)
      || scene.items.length !== expected.block_ids.length) throw invalid;
    scene.items.forEach((item, i) => {
      if (item?.block_id !== expected.block_ids[i] || typeof item.hit !== "boolean"
        || !(item.voice === null || typeof item.voice === "string")
        || (item.reason !== undefined && (!item.reason || typeof item.reason !== "string"))
        || (planId && (item.reason || typeof item.file !== "string" || !/^[\w-]+\.flac$/.test(item.file)))) throw invalid;
      if (!item.hit) missing++;
    });
    return scene.items;
  });
  if (missing !== result.missing) throw invalid;
  return items;
}

// directorReview.candidate is for a single block and always expects a job.
export async function planAudition(pid: string, snapshot: string, input: Audition): Promise<Planned> {
  const ids = new Set(input.scenes.flatMap(scene => scene.block_ids));
  if (!ids.size || (input.preview_text && Object.keys(input.preview_text).some(id => !ids.has(id)))) {
    throw new ApiError("bad_request", "audition");
  }
  const result = await postCoded<Result>(`/projects/${pid}/director/candidates`, {
    snapshot, audition: { ...input, stage: "plan" },
  });
  validateResult(input, result);
  return { input, result };
}

export function renderAudition(pid: string, snapshot: string, { input, result }: Planned) {
  if (validateResult(input, result).some(item => item.reason)) throw new ApiError("bad_request", "unavailable");
  return postCoded<{ job_id: string }>(`/projects/${pid}/director/candidates`, {
    snapshot, audition: { ...input, stage: "render", plan_id: result.plan_id },
  });
}
