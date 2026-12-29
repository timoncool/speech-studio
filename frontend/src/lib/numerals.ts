import { ApiError } from "./api";
import { isCloudEngine } from "./engines";
import { engineOf, voiceOf, type Block, type SpeechProject } from "./speech";

export function numeralBlocks(project: SpeechProject, ids: readonly string[]) {
  const selected = new Set(ids);
  const seen = new Set<string>();
  const blocks = new Map<string, Block>();
  for (const chapter of project.chapters) {
    for (const block of chapter.blocks) {
      if (!selected.has(block.id)) continue;
      if (seen.has(block.id)) blocks.delete(block.id);
      else if (!block.hidden && block.text.trim()) blocks.set(block.id, block);
      seen.add(block.id);
    }
  }
  return blocks;
}

function source(project: SpeechProject, block: Block) {
  const { id, text, speaker, lang } = block;
  const { settings } = project;
  const engine = engineOf(project, block);
  const cloud = isCloudEngine(engine) ? [settings.cloud_model, settings.cloud_voice] : null;
  return {
    id, text, lang: lang || settings.lang || "auto", engine,
    voice: voiceOf(project, block),
    context: JSON.stringify([speaker, block.own_ref, cloud]),
  };
}

export function numeralSnapshot(pid: string, generation: number, project: SpeechProject, ids: readonly string[]) {
  const sources = Array.from(numeralBlocks(project, ids).values(), block => source(project, block));
  return { pid, generation, sources };
}

export function numeralPlan(snapshot: ReturnType<typeof numeralSnapshot>, current: SpeechProject, response: unknown) {
  const blocks = response && typeof response === "object" && "blocks" in response ? response.blocks : null;
  if (!Array.isArray(blocks) || blocks.length !== snapshot.sources.length) {
    throw new ApiError("invalid_response", "spellNumerals.blocks");
  }
  const live = numeralBlocks(current, snapshot.sources.map(item => item.id));
  const changes = new Map<string, string>();
  for (const [index, before] of snapshot.sources.entries()) {
    const text: unknown = blocks[index];
    if (text === null) continue;
    if (typeof text !== "string" || !text.trim()) throw new ApiError("invalid_response", "spellNumerals.text");
    const block = live.get(before.id);
    if (!block || text === before.text) continue;
    const now = source(current, block);
    if (now.text === before.text && now.lang === before.lang && now.engine === before.engine
      && now.voice === before.voice && now.context === before.context) changes.set(before.id, text);
  }
  return changes;
}
