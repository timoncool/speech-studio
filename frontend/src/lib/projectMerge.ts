import type { Block, Chapter, SpeechProject } from "./speech";

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

/** Whether two id lists hold the same ids in the same order. */
const sameIds = (a: readonly string[], b: readonly string[]) => a.length === b.length && a.every((id, i) => id === b[i]);

/** A block of the answer: what this window changed since `base` wins, the rest — the job's takes among it — comes from
 * the server. Takes are one value: the window kept them, or the job made a new set. */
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

/** `server`'s order of the kept blocks, with a block the server no longer has put back where the window kept it. */
function inServerOrder(server: Block[], local: Block[], kept: Map<string, Block>): Block[] {
  const out = server.map((b) => kept.get(b.id)).filter((b): b is Block => b !== undefined);
  let at = 0;
  for (const lb of local) {
    const block = kept.get(lb.id);
    if (!block) continue;
    const found = out.findIndex((b) => b.id === lb.id);
    if (found < 0) out.splice(at, 0, block);
    else at = found + 1;
  }
  return out;
}

/** The blocks of a chapter after a merge: the server's deletions and — unless the window reordered or its set of blocks,
 * not their fields, changed — the server's order win. A block the server deleted stays only when the window changed it
 * meanwhile; a block the server added is kept. */
function mergeBlocks(base: Block[], local: Block[], server: Block[]): Block[] {
  const baseById = new Map(base.map((b) => [b.id, b]));
  const serverById = new Map(server.map((b) => [b.id, b]));
  const kept = new Map<string, Block>();
  for (const lb of local) {
    const bb = baseById.get(lb.id);
    const sb = serverById.get(lb.id);
    if (sb) kept.set(lb.id, bb ? mergeBlock(bb, lb, sb) : lb);
    else if (!bb || !same(lb, bb)) kept.set(lb.id, lb);
  }
  const localOrder = local.map((b) => b.id).filter((id) => kept.has(id));
  const baseOrder = base.map((b) => b.id).filter((id) => kept.has(id));
  const order = sameIds(localOrder, baseOrder) ? inServerOrder(server, local, kept) : localOrder.map((id) => kept.get(id)!);
  const added = server.filter((b) => !baseById.has(b.id) && !kept.has(b.id));
  return [...order, ...added];
}

/** `server`'s order of the kept chapters, with a chapter the server no longer has put back where the window kept it. */
function inServerChapterOrder(server: Chapter[], local: Chapter[], kept: Map<string, Chapter>): string[] {
  const order = server.map((c) => c.id).filter((id) => kept.has(id));
  let at = 0;
  for (const lc of local) {
    if (!kept.has(lc.id)) continue;
    const found = order.indexOf(lc.id);
    if (found < 0) order.splice(at, 0, lc.id);
    else at = found + 1;
  }
  return order;
}

/** One chapter of the answer: the window's title and block changes win, the server's deletions, additions and — unless
 * the window reordered the chapter — order come from the server. */
function mergeChapter(base: Chapter | undefined, local: Chapter, server: Chapter): Chapter {
  const blocks = mergeBlocks(base?.blocks ?? [], local.blocks, server.blocks);
  const title = base && !same(local.title, base.title) ? local.title : server.title;
  return { ...server, title, blocks };
}

/** The chapters of the answer: a chapter the window did not change follows the server's, block for block; a window's
 * change of a chapter wins, and a chapter the server deleted stays only when the window changed it meanwhile. */
function mergeChapters(base: Chapter[], local: Chapter[], server: Chapter[]): Chapter[] {
  const baseById = new Map(base.map((c) => [c.id, c]));
  const serverById = new Map(server.map((c) => [c.id, c]));
  const kept = new Map<string, Chapter>();
  for (const lc of local) {
    const bc = baseById.get(lc.id);
    const sc = serverById.get(lc.id);
    if (sc) kept.set(lc.id, mergeChapter(bc, lc, sc));
    else if (!bc || !same(lc, bc)) kept.set(lc.id, lc);
  }
  const localIds = local.map((c) => c.id).filter((id) => kept.has(id));
  const baseIds = base.map((c) => c.id).filter((id) => kept.has(id));
  const order = sameIds(localIds, baseIds) ? inServerChapterOrder(server, local, kept) : localIds;
  for (const sc of server) {
    if (baseById.has(sc.id) || local.some((c) => c.id === sc.id)) continue;
    kept.set(sc.id, sc);
    order.push(sc.id);
  }
  return order.map((id) => kept.get(id)!);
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
 * job above changed what is ready; a chapter or block the server deleted is not brought back unless the window changed
 * it, and the server's order is kept where the window did not make its own.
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
