import type { Block, Chapter, SpeechProject } from "./speech";

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

/** A block of the answer: what this window changed since `base` wins, the rest — the job's takes among it — comes from
 * the server. Takes are one value: the window keept them, or the job made a new set. */
function mergeBlock(base: Block, local: Block, server: Block): Block {
  const out: Block = { ...server };
  for (const key of Object.keys(local) as (keyof Block)[]) {
    if (key === "takes" || key === "ab" || key === "word_notes") continue;
    if (!same(local[key], base[key])) (out as Record<string, unknown>)[key] = local[key];
  }
  out.takes = same(local.takes, base.takes) ? server.takes : local.takes;
  if (!same(local.ab, base.ab)) out.ab = local.ab;
  else if (server.ab) out.ab = server.ab;
  if (!same(local.word_notes, base.word_notes)) {
    if (local.word_notes) out.word_notes = local.word_notes;
    else delete out.word_notes;
  }
  return out;
}

/** The chapters of the answer: the window's order and blocks, the job's and the agent's additions kept, and the takes
 * of every block that the window did not voice anew merged in. */
function mergeChapters(base: Chapter[], local: Chapter[], server: Chapter[]): Chapter[] {
  const chapters: Chapter[] = local.map((lc) => {
    const bc = base.find((c) => c.id === lc.id);
    const sc = server.find((c) => c.id === lc.id) ?? lc;
    const blocks = lc.blocks.map((lb) => {
      const bb = bc?.blocks.find((b) => b.id === lb.id);
      const sb = sc.blocks.find((b) => b.id === lb.id);
      return bb && sb ? mergeBlock(bb, lb, sb) : lb;
    });
    for (const sb of sc.blocks) {
      if (!bc?.blocks.some((b) => b.id === sb.id) && !lc.blocks.some((b) => b.id === sb.id)) blocks.push(sb);
    }
    const title = bc && !same(lc.title, bc.title) ? lc.title : sc.title;
    return { ...sc, title, blocks };
  });
  for (const sc of server) {
    if (!base.some((c) => c.id === sc.id) && !local.some((c) => c.id === sc.id)) chapters.push(sc);
  }
  return chapters;
}

function mergeRecord<T extends object>(base: T, local: T, server: T): T {
  const out = { ...server } as Record<string, unknown>;
  for (const key of Object.keys(local) as (keyof T)[]) {
    if (!same(local[key], base[key])) out[key as string] = local[key];
  }
  return out as T;
}

/**
 * The window's edits put on top of a project another author saved meanwhile (a voicing job, an agent, another window):
 * the work goes on while the project is voiced, and the answer that comes back carries the job's takes.
 * A field this window did not touch comes from the server; one it changed wins. `status` is always the server's, as the
 * job above changed what is ready.
 */
export function rebaseProject(base: SpeechProject, local: SpeechProject, server: SpeechProject): SpeechProject {
  const out: SpeechProject = { ...server };
  for (const key of Object.keys(local) as (keyof SpeechProject)[]) {
    if (key === "chapters" || key === "settings" || key === "status" || key === "dictionary") continue;
    if (!same(local[key], base[key])) (out as Record<string, unknown>)[key] = local[key];
  }
  out.chapters = mergeChapters(base.chapters, local.chapters, server.chapters);
  out.settings = mergeRecord(base.settings, local.settings, server.settings);
  out.status = server.status;
  out.dictionary = same(local.dictionary, base.dictionary) ? server.dictionary : local.dictionary;
  return out;
}
