import { ApiError } from "./api";
import { engineOf, voiceOf, type Block, type SpeechProject } from "./speech";

function uniqueBlocks(project: SpeechProject, ids: Set<string>) {
  const blocks = new Map<string, Block | null>();
  for (const chapter of project.chapters) {
    for (const block of chapter.blocks) {
      if (ids.has(block.id)) blocks.set(block.id, blocks.has(block.id) ? null : block);
    }
  }
  return blocks;
}

function source(project: SpeechProject, block: Block) {
  const { id, text, speaker, lang, engine, voice } = block;
  const { settings } = project;
  return {
    id, text, lang: lang || settings.lang || "auto", engine: engineOf(project, block),
    voice: voiceOf(project, block),
    context: JSON.stringify([speaker, lang, engine, voice, block.own_ref, settings.one_voice,
      settings.lang, settings.cloud_model, settings.cloud_voice]),
  };
}

export function numeralSnapshot(pid: string, generation: number, project: SpeechProject, ids: readonly string[]) {
  const sources = [];
  for (const block of uniqueBlocks(project, new Set(ids)).values()) {
    if (block && !block.hidden && block.text.trim()) sources.push(source(project, block));
  }
  return { pid, generation, sources };
}

export function numeralPlan(snapshot: ReturnType<typeof numeralSnapshot>, current: SpeechProject, response: unknown) {
  const blocks = response && typeof response === "object" && "blocks" in response ? response.blocks : null;
  if (!Array.isArray(blocks) || blocks.length !== snapshot.sources.length) {
    throw new ApiError("invalid_response", "spellNumerals.blocks");
  }
  const live = uniqueBlocks(current, new Set(snapshot.sources.map(item => item.id)));
  const changes = new Map<string, string>();
  for (const [index, before] of snapshot.sources.entries()) {
    const text: unknown = blocks[index];
    if (text === null) continue;
    if (typeof text !== "string" || !text.trim()) throw new ApiError("invalid_response", "spellNumerals.text");
    const block = live.get(before.id);
    if (!block || block.hidden || text === before.text) continue;
    const now = source(current, block);
    if (now.text === before.text && now.lang === before.lang && now.engine === before.engine
      && now.voice === before.voice && now.context === before.context) changes.set(before.id, text);
  }
  return changes;
}
