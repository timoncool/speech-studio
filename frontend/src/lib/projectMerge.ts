import type { Block, Chapter, DictEntry, SpeechProject, Take, Track, TrackClip } from "./speech";
import { engineOf } from "./speech";

const same = (a: unknown, b: unknown) => JSON.stringify(a) === JSON.stringify(b);

/** Whether two id lists hold the same ids in the same order. */
const sameIds = (a: readonly string[], b: readonly string[]) => a.length === b.length && a.every((id, i) => id === b[i]);

/** What `local` changed against `base` wins, everything else comes from `server`; `skip` are the values merged apart. */
function mergeFields<T extends object>(base: T, local: T, server: T, skip: ReadonlySet<string>): T {
  const out = { ...server } as Record<string, unknown>;
  for (const key of Object.keys(local)) {
    if (skip.has(key)) continue;
    if (!same((local as Record<string, unknown>)[key], (base as Record<string, unknown>)[key])) out[key] = (local as Record<string, unknown>)[key];
  }
  return out as T;
}

/** A block's takes by their number: the trim the window made on an older take and the take a job appended meanwhile both
 * stay, and a take the job or the window changed keeps its changes field by field. */
function mergeTakes(base: Take[], local: Take[], server: Take[]): Take[] {
  const baseBy = new Map(base.map((t) => [t.n, t]));
  const localBy = new Map(local.map((t) => [t.n, t]));
  const out = server.map((st) => {
    const lt = localBy.get(st.n);
    const bt = baseBy.get(st.n);
    return lt && bt ? mergeFields(bt, lt, st, new Set()) : st;
  });
  const seen = new Set(server.map((t) => t.n));
  for (const lt of local) {
    if (seen.has(lt.n)) continue;
    const bt = baseBy.get(lt.n);
    // A take the server no longer has stays only when the window changed it meanwhile.
    if (!bt || !same(lt, bt)) out.push(lt);
  }
  return out.sort((a, b) => a.n - b.n);
}

/** A block of the answer: what this window changed since `base` wins, the rest — a job's newer fields among it — comes
 * from the server. Takes and the references into them are merged apart, together. */
function mergeBlock(base: Block, local: Block, server: Block): Block {
  const out = mergeFields(base, local, server, new Set(["takes", "ab", "word_notes", "active", "pinned", "approved_take"]));
  out.takes = mergeTakes(base.takes, local.takes, server.takes);
  // active and pinned point into the takes: the window's choice wins, the job's stands where the window did not choose,
  // and a reference the merged set does not hold falls back to a take that exists instead of being saved dangling.
  const nums = new Set(out.takes.map((t) => t.n));
  const pick = (which: "active" | "pinned"): number | null => {
    const mine = local[which] ?? null;
    const chosen = same(mine, base[which] ?? null) ? server[which] ?? null : mine;
    if (chosen === null || nums.has(chosen)) return chosen;
    return mine !== null && nums.has(mine) ? mine : null;
  };
  out.active = pick("active");
  out.pinned = pick("pinned");
  const changedApproval = !same(local.approved_take, base.approved_take);
  const approval = changedApproval ? local.approved_take : server.approved_take;
  if (approval !== undefined) out.approved_take = approval !== null && nums.has(approval) ? approval : null;
  // An approval names the take that was active when the reader gave it: a job that selected its new take meanwhile must
  // not move the approval onto that take, and an approval whose take is gone is no approval of what is left.
  if (local.review === "approved" && (base.review !== "approved" || changedApproval)) {
    const reviewed = local.approved_take ?? local.active ?? null;
    if (reviewed !== null && nums.has(reviewed)) out.active = reviewed;
    else out.review = "";
  }
  // An approval the job gave names the take it approved: the window's choice of another take meanwhile wins and the
  // approval goes, otherwise the approved take is the active one.
  if (out.review === "approved" && local.review !== "approved" && base.review !== "approved") {
    const approved = server.approved_take ?? server.active ?? null;
    if (!same(local.active ?? null, base.active ?? null)) out.review = "";
    else if (approved !== null && nums.has(approved)) out.active = approved;
  }
  // A pin the window just added is a choice of its take the same way an approval is: the job's newer selection must not
  // be what playback and export use while the pin names another take.
  if (!same(local.pinned ?? null, base.pinned ?? null) && local.pinned != null && nums.has(local.pinned)) out.active = local.pinned;
  // The approval names the take that was active when it was given: any later override — the job's newer selection or the
  // window's pin — must clear it when it selects another take, or recovery would save an approval of a take nobody
  // reviewed (and `status()` would treat it as ready).
  if (out.review === "approved") {
    const approved = out.approved_take ?? (local.review === "approved" ? local.active : server.active) ?? null;
    if (approved === null || !nums.has(approved) || approved !== out.active) out.review = "";
  }
  // A voice belongs to the engine it was chosen for, and the engine it is merged with is only known once the settings,
  // cast and chapter membership are merged: rebaseProject reconciles it there.
  if (!same(local.ab, base.ab)) out.ab = local.ab;
  else if (server.ab) out.ab = server.ab;
  if (!same(local.word_notes, base.word_notes)) {
    if (local.word_notes) out.word_notes = local.word_notes;
    else delete out.word_notes;
  }
  return out;
}

/** The blocks of a chapter after a merge: the server's deletions and — unless the window reordered or its set of blocks,
 * not their fields, changed — the server's order win, with the blocks the server added or moved into the chapter in their
 * server places. A block the server deleted stays only when the window changed it meanwhile; a block another author moved
 * between chapters follows the move, and the window's edits to it go with it. */
function mergeBlocks(
  base: Block[],
  local: Block[],
  server: Block[],
  baseById: ReadonlyMap<string, Block>,
  localById: ReadonlyMap<string, Block>,
  serverById: ReadonlyMap<string, Block>,
  chapterId: string,
  baseChapterOf: ReadonlyMap<string, string>,
  localChapterOf: ReadonlyMap<string, string>,
  serverChapterOf: ReadonlyMap<string, string>,
  droppedByWindow: ReadonlySet<string>,
  placed: ReadonlySet<string>,
): Block[] {
  const here = new Set(server.map((b) => b.id));
  const kept = new Map<string, Block>();
  for (const lb of local) {
    const bb = baseById.get(lb.id);
    const sb = serverById.get(lb.id);
    // The server moved the block into a chapter the window deleted: the window never deleted the block, so it stays
    // where the window has it — following the move would drop it with the chapter it moved into.
    const intoDeletedChapter = serverChapterOf.get(lb.id) !== undefined && serverChapterOf.get(lb.id) !== chapterId && droppedByWindow.has(serverChapterOf.get(lb.id)!);
    if (sb && here.has(lb.id)) kept.set(lb.id, bb ? mergeBlock(bb, lb, sb) : lb);
    else if (sb && (intoDeletedChapter || (baseChapterOf.get(lb.id) !== undefined && baseChapterOf.get(lb.id) !== chapterId))) {
      // The window moved the block into this chapter: its move wins, and the server's take changes ride along.
      kept.set(lb.id, bb ? mergeBlock(bb, lb, sb) : lb);
    } else if (!sb && (!bb || !same(lb, bb))) kept.set(lb.id, lb);
  }
  // A block the server added here, or moved here from another chapter: a window edit of it rides along, a block already
  // placed in its old chapter keeps it there and is not added twice, and a block the window deleted is not brought back.
  const added: Block[] = [];
  for (const sb of server) {
    if (kept.has(sb.id) || placed.has(sb.id)) continue;
    const bb = baseById.get(sb.id);
    const lb = localById.get(sb.id);
    if (!lb && bb) continue;
    // The window moved the block to another chapter itself: its move wins over the server's, and the block is not added
    // here as well (it is kept in the chapter the window put it in).
    const windowMoved = localChapterOf.get(sb.id) !== undefined && localChapterOf.get(sb.id) !== baseChapterOf.get(sb.id) && localChapterOf.get(sb.id) !== chapterId;
    if (windowMoved) continue;
    if (!bb) added.push(sb);
    else if (baseChapterOf.get(sb.id) !== chapterId) added.push(lb && !same(lb, bb) ? mergeBlock(bb, lb, sb) : sb);
  }
  const localOrder = local.map((b) => b.id).filter((id) => kept.has(id));
  const baseOrder = base.map((b) => b.id).filter((id) => kept.has(id));
  if (!sameIds(localOrder, baseOrder)) {
    // The window made its own order: it wins, and a block the server added goes after the block the server has before it.
    const out = localOrder.map((id) => kept.get(id)!);
    for (const b of added) {
      const at = server.findIndex((x) => x.id === b.id);
      // After the closest preceding server block the output holds; when the block leads the server order (no predecessor
      // there), before the closest following one, or at the start — never at the end because nothing precedes it.
      let place = -1;
      for (let i = at - 1; i >= 0; i--) {
        const found = out.findIndex((x) => x.id === server[i].id);
        if (found >= 0) { place = found + 1; break; }
      }
      if (place < 0) {
        for (let i = at + 1; i < server.length; i++) {
          const found = out.findIndex((x) => x.id === server[i].id);
          if (found >= 0) { place = found; break; }
        }
      }
      out.splice(place < 0 ? 0 : place, 0, b);
    }
    return out;
  }
  const keep = new Set(added.map((b) => b.id));
  const addedById = new Map(added.map((b) => [b.id, b]));
  const out: Block[] = [];
  for (const sb of server) {
    const merged = kept.get(sb.id);
    if (merged) out.push(merged);
    else if (keep.has(sb.id)) out.push(addedById.get(sb.id)!);
  }
  // A block the window added, or kept although the server dropped it, goes back where the window has it. When the server
  // order already holds every kept block (the usual case) there is nothing to walk: a large chapter must not scan `out`
  // once per block on every recovery.
  const present = new Set(out.map((b) => b.id));
  if (local.some((lb) => kept.has(lb.id) && !present.has(lb.id))) {
    let at = 0;
    for (const lb of local) {
      const block = kept.get(lb.id);
      if (!block) continue;
      const found = out.findIndex((b) => b.id === lb.id);
      if (found < 0) { out.splice(at, 0, block); at += 1; }
      else at = found + 1;
    }
  }
  return out;
}

/** One chapter of the answer: the window's title and block changes win, the server's deletions, additions, moves and —
 * unless the window reordered the chapter — order come from the server. */
function mergeChapter(
  base: Chapter | undefined,
  local: Chapter,
  server: Chapter,
  baseById: ReadonlyMap<string, Block>,
  localById: ReadonlyMap<string, Block>,
  serverById: ReadonlyMap<string, Block>,
  baseChapterOf: ReadonlyMap<string, string>,
  localChapterOf: ReadonlyMap<string, string>,
  serverChapterOf: ReadonlyMap<string, string>,
  droppedByWindow: ReadonlySet<string>,
  placed: ReadonlySet<string>,
): Chapter {
  const blocks = mergeBlocks(base?.blocks ?? [], local.blocks, server.blocks, baseById, localById, serverById, server.id, baseChapterOf, localChapterOf, serverChapterOf, droppedByWindow, placed);
  const title = base && !same(local.title, base.title) ? local.title : server.title;
  return { ...server, title, blocks };
}

/** The chapters of the answer: a chapter the window did not change follows the server's, block for block; a window's
 * change of a chapter wins, a chapter the server added keeps its place in the server's order, and a chapter the server
 * deleted stays only when the window changed it meanwhile. */
function mergeChapters(base: Chapter[], local: Chapter[], server: Chapter[], baseById: ReadonlyMap<string, Block>, serverById: ReadonlyMap<string, Block>): Chapter[] {
  const baseChapters = new Map(base.map((c) => [c.id, c]));
  const serverChapters = new Map(server.map((c) => [c.id, c]));
  const localById = new Map(local.flatMap((c) => c.blocks).map((b) => [b.id, b]));
  // Which chapter a block was in before the merge: another author's move between chapters is found by comparing it with the
  // chapter the block is being merged for, and `placed` keeps a moved block from appearing in both.
  const baseChapterOf = new Map<string, string>();
  for (const c of base) for (const b of c.blocks) baseChapterOf.set(b.id, c.id);
  const localChapterOf = new Map<string, string>();
  for (const c of local) for (const b of c.blocks) localChapterOf.set(b.id, c.id);
  const serverChapterOf = new Map<string, string>();
  for (const c of server) for (const b of c.blocks) serverChapterOf.set(b.id, c.id);
  // The chapters the window removed from its copy: a block the server moved into one of them must not follow the move
  // away from the chapter the window still has it in, or it would vanish with a chapter nobody keeps.
  const localChapterIds = new Set(local.map((c) => c.id));
  const droppedByWindow = new Set<string>();
  for (const c of base) if (!localChapterIds.has(c.id)) droppedByWindow.add(c.id);
  const placed = new Set<string>();
  const markPlaced = (chapter: Chapter) => { for (const b of chapter.blocks) placed.add(b.id); };
  // A block can be kept by a retained chapter and added by the server's destination for it; the first chapter in the
  // answer holds it once.
  const dedupe = (chapters: Chapter[]): Chapter[] => {
    const seen = new Set<string>();
    return chapters.map((chapter) => ({
      ...chapter,
      blocks: chapter.blocks.filter((b) => { if (seen.has(b.id)) return false; seen.add(b.id); return true; }),
    }));
  };
  // A chapter the server added: its blocks keep the job's takes and the window's edits, minus one this window moved
  // somewhere else or deleted — kept there it would be a duplicate here.
  const serverChapter = (c: Chapter): Chapter => {
    const blocks: Block[] = [];
    for (const sb of c.blocks) {
      if (placed.has(sb.id)) continue;
      const bb = baseById.get(sb.id);
      const lb = localById.get(sb.id);
      if (bb && !lb) continue;
      if (localChapterOf.get(sb.id) !== undefined && localChapterOf.get(sb.id) !== baseChapterOf.get(sb.id)) continue;
      blocks.push(bb && lb ? mergeBlock(bb, lb, sb) : lb ?? sb);
    }
    // The reconstructed chapter always replaces the server's copy: a merged block (the window's edit, a new take) is
    // discarded if its count happened to match the server's.
    return { ...c, blocks };
  };
  const kept = new Map<string, Chapter>();
  for (const lc of local) {
    const bc = baseChapters.get(lc.id);
    const sc = serverChapters.get(lc.id);
    if (sc) {
      const merged = mergeChapter(bc, lc, sc, baseById, localById, serverById, baseChapterOf, localChapterOf, serverChapterOf, droppedByWindow, placed);
      kept.set(lc.id, merged);
      markPlaced(merged);
    } else if (!bc || !same(lc, bc)) {
      // The server dropped this chapter but the window kept it: its blocks are rebased with the job's takes and deletions.
      // A block another author moved to another chapter follows that move — the destination installs it — and only the
      // blocks the server did not move stay here.
      const blocks: Block[] = [];
      for (const lb of lc.blocks) {
        const bb = baseById.get(lb.id);
        const sb = serverById.get(lb.id);
        // Only a move the window did not make itself follows the server: a block it moved here keeps its window chapter.
        const moved = serverChapterOf.get(lb.id) !== undefined && serverChapterOf.get(lb.id) !== lc.id
          && localChapterOf.get(lb.id) === baseChapterOf.get(lb.id);
        if (moved) continue;
        if (!sb && bb && same(lb, bb)) continue;
        blocks.push(bb ? mergeBlock(bb, lb, sb ?? lb) : lb);
      }
      const merged = { ...lc, blocks };
      // A chapter the server deleted, whose blocks all followed the server's moves away or were dropped with it, is
      // gone: there is nothing left to keep, and an empty chapter would only come back into the book's count.
      if (bc && !blocks.length && same(lc.title, bc.title)) continue;
      kept.set(lc.id, merged);
      markPlaced(merged);
    }
  }
  const added = server.filter((sc) => !baseChapters.has(sc.id) && !kept.has(sc.id));
  const localIds = local.map((c) => c.id).filter((id) => kept.has(id));
  const baseIds = base.map((c) => c.id).filter((id) => kept.has(id));
  if (!sameIds(localIds, baseIds)) {
    const order = [...localIds];
    for (const c of added) {
      const chapter = serverChapter(c);
      kept.set(c.id, chapter);
      markPlaced(chapter);
      const at = server.findIndex((x) => x.id === c.id);
      // The same placement as blocks: after the closest preceding server chapter in the order, else before the closest
      // following one, else at the start.
      let place = -1;
      for (let i = at - 1; i >= 0; i--) {
        const found = order.indexOf(server[i].id);
        if (found >= 0) { place = found + 1; break; }
      }
      if (place < 0) {
        for (let i = at + 1; i < server.length; i++) {
          const found = order.indexOf(server[i].id);
          if (found >= 0) { place = found; break; }
        }
      }
      order.splice(place < 0 ? 0 : place, 0, c.id);
    }
    return dedupe(order.map((id) => kept.get(id)!));
  }
  const addedIds = new Set(added.map((c) => c.id));
  const order: string[] = [];
  for (const sc of server) {
    if (kept.has(sc.id)) order.push(sc.id);
    else if (addedIds.has(sc.id)) { const chapter = serverChapter(sc); kept.set(sc.id, chapter); markPlaced(chapter); order.push(sc.id); }
  }
  let at = 0;
  for (const lc of local) {
    if (!kept.has(lc.id)) continue;
    const found = order.indexOf(lc.id);
    if (found < 0) { order.splice(at, 0, lc.id); at += 1; }
    else at = found + 1;
  }
  return dedupe(order.map((id) => kept.get(id)!));
}

/** A plain object (not an array): the records inside the settings — the QC options, the sampling — merge field by field,
 * so one changed option does not replace the options another author changed in the same record. */
const isRecord = (value: unknown): value is Record<string, unknown> => !!value && typeof value === "object" && !Array.isArray(value);

function mergeRecord<T extends object>(base: T, local: T, server: T): T {
  const out = { ...server } as Record<string, unknown>;
  for (const key of Object.keys(local) as (keyof T)[]) {
    const mine = local[key] as unknown;
    const was = base[key] as unknown;
    if (same(mine, was)) continue;
    const theirs = server[key] as unknown;
    (out as Record<keyof T, unknown>)[key] = isRecord(mine) && isRecord(was) && isRecord(theirs) ? mergeRecord(was, mine, theirs) : mine;
  }
  return out as T;
}

/**
 * A speaker-keyed record after a merge: a speaker the window changed since `base` wins, a speaker it dropped stays
 * dropped, and every speaker it did not touch keeps the server's answer — another author's casting survives.
 */
function mergeKeyed<T>(base: Record<string, T>, local: Record<string, T>, server: Record<string, T>): Record<string, T> {
  const out: Record<string, T> = { ...server };
  for (const key of new Set([...Object.keys(local), ...Object.keys(base)])) {
    const mine = local[key];
    if (same(mine ?? null, base[key] ?? null)) continue;
    if (mine === undefined) delete out[key];
    else out[key] = mine;
  }
  return out;
}

/** The project's records keyed by speaker: one speaker's change must not replace another speaker's assignment. */
const KEYED_BY_SPEAKER = ["cast", "cast_engines", "cast_params", "characters", "cast_fx"] as const;

/** A track's clips after a merge: the window's moved, trimmed or added clip wins, the server's new clip keeps its place,
 * and a clip the server dropped stays only when the window changed it meanwhile. */
function mergeClips(base: TrackClip[], local: TrackClip[], server: TrackClip[]): TrackClip[] {
  const baseById = new Map(base.map((c) => [c.id, c]));
  const kept = new Map<string, TrackClip>();
  for (const lc of local) {
    const bc = baseById.get(lc.id);
    const sc = server.find((c) => c.id === lc.id);
    if (sc) kept.set(lc.id, bc ? mergeFields(bc, lc, sc, new Set()) : lc);
    else if (!bc || !same(lc, bc)) kept.set(lc.id, lc);
  }
  const out: TrackClip[] = [];
  for (const sc of server) {
    const merged = kept.get(sc.id);
    if (merged) out.push(merged);
    else if (!baseById.has(sc.id)) out.push(sc);
  }
  for (const lc of local) {
    const merged = kept.get(lc.id);
    if (merged && !out.some((c) => c.id === merged.id)) out.push(merged);
  }
  return out;
}

/** A track after a merge: the window's name, gain and mute win over the base, and its clips merge by identity. */
function mergeTrack(base: Track, local: Track, server: Track): Track {
  const out = mergeFields(base, local, server, new Set(["clips"]));
  out.clips = mergeClips(base.clips ?? [], local.clips ?? [], server.clips ?? []);
  return out;
}

/** The project's sound tracks after a merge: the server's order and additions, the window's field and clip changes, and a
 * track the window changed although the server deleted it. */
function mergeTracks(base: Track[], local: Track[], server: Track[]): Track[] {
  const baseById = new Map(base.map((t) => [t.id, t]));
  const kept = new Map<string, Track>();
  for (const lt of local) {
    const bt = baseById.get(lt.id);
    const st = server.find((t) => t.id === lt.id);
    if (st) kept.set(lt.id, bt ? mergeTrack(bt, lt, st) : lt);
    else if (!bt || !same(lt, bt)) kept.set(lt.id, lt);
  }
  const out: Track[] = [];
  for (const st of server) {
    const merged = kept.get(st.id);
    if (merged) out.push(merged);
    else if (!baseById.has(st.id)) out.push(st);
  }
  for (const lt of local) {
    const merged = kept.get(lt.id);
    if (merged && !out.some((t) => t.id === merged.id)) out.push(merged);
  }
  return out;
}

/** The project dictionary after a merge: the window's edited rule wins and its order stays its own (the rules' priority is
 * their order), the server's new rules keep their server places, and a rule the server deleted stays only when the window
 * changed it meanwhile. */
function mergeDictionary(base: DictEntry[], local: DictEntry[], server: DictEntry[]): DictEntry[] {
  const baseById = new Map(base.map((e) => [e.id, e]));
  const serverById = new Map(server.map((e) => [e.id, e]));
  const merged = new Map<string, DictEntry>();
  for (const le of local) {
    const be = baseById.get(le.id);
    const se = serverById.get(le.id);
    if (se) merged.set(le.id, be ? mergeFields(be, le, se, new Set()) : le);
    else if (!be || !same(le, be)) merged.set(le.id, le);
  }
  // A rule the server added survives even though the window never listed it.
  for (const se of server) if (!merged.has(se.id) && !baseById.has(se.id)) merged.set(se.id, se);
  // The order is the rules' priority. The window's own order wins only when it really reordered: an unchanged local order
  // adopts the server's, so another writer's reordering is not silently reverted.
  const localCommon = local.map((e) => e.id).filter((id) => merged.has(id) && baseById.has(id));
  const baseCommon = base.map((e) => e.id).filter((id) => merged.has(id));
  const localOrder = sameIds(localCommon, baseCommon)
    ? server.filter((e) => merged.has(e.id)).map((e) => merged.get(e.id)!)
    : local.filter((e) => merged.has(e.id)).map((e) => merged.get(e.id)!);
  const out: DictEntry[] = localOrder;
  // A rule the server added goes after the closest preceding server rule the answer holds, else before the closest
  // following one, else at the start.
  for (const se of server) {
    const entry = merged.get(se.id);
    if (!entry || out.some((e) => e.id === entry.id)) continue;
    const at = server.findIndex((e) => e.id === se.id);
    let place = -1;
    for (let i = at - 1; i >= 0; i--) {
      const found = out.findIndex((e) => e.id === server[i].id);
      if (found >= 0) { place = found + 1; break; }
    }
    if (place < 0) {
      for (let i = at + 1; i < server.length; i++) {
        const found = out.findIndex((e) => e.id === server[i].id);
        if (found >= 0) { place = found; break; }
      }
    }
    out.splice(place < 0 ? 0 : place, 0, entry);
  }
  // A rule the window added stays after the rules it followed.
  for (const le of local) {
    const entry = merged.get(le.id);
    if (entry && !out.some((e) => e.id === entry.id)) out.push(entry);
  }
  return out;
}

/**
 * The window's edits put on top of a project another author saved meanwhile (a voicing job, an agent, another window):
 * the work goes on while the project is voiced, and the answer that comes back carries the job's takes.
 * A field this window did not touch comes from the server; one it changed wins. `status` is always the server's, as the
 * job above changed what is ready; a chapter or block the server deleted is not brought back unless the window changed
 * it, and the server's order and its additions keep the places the server gave them where the window did not reorder.
 * The casting records are merged speaker by speaker, so another author's assignment to some other speaker survives.
 */
export function rebaseProject(base: SpeechProject, local: SpeechProject, server: SpeechProject): SpeechProject {
  const out: SpeechProject = { ...server };
  for (const key of Object.keys(local) as (keyof SpeechProject)[]) {
    if (key === "chapters" || key === "settings" || key === "status" || key === "dictionary" || key === "tracks") continue;
    if ((KEYED_BY_SPEAKER as readonly string[]).includes(key)) continue;
    if (!same(local[key], base[key])) (out as Record<string, unknown>)[key] = local[key];
  }
  out.cast = mergeKeyed(base.cast, local.cast, server.cast);
  const keyed = out as Record<string, unknown>;
  for (const key of ["cast_engines", "cast_params", "characters", "cast_fx"] as const) {
    const merged = mergeKeyed(
      (base[key] ?? {}) as Record<string, unknown>,
      (local[key] ?? {}) as Record<string, unknown>,
      (server[key] ?? {}) as Record<string, unknown>,
    );
    if (Object.keys(merged).length) keyed[key] = merged;
    else delete keyed[key];
  }
  // The settings are merged before the voices are reconciled: the effective engine of a block or a speaker comes from the
  // project's, the speaker's or the block's own choice.
  out.settings = mergeRecord(base.settings, local.settings, server.settings);
  // The project's own engine and voice are one choice, like a block's: a voice this window changed cannot be saved under
  // an engine another author chose meanwhile.
  if (!same(local.settings.voice ?? null, base.settings.voice ?? null) && !same(out.settings.engine, local.settings.engine)) {
    out.settings.voice = server.settings.voice ?? null;
  }
  // A speaker's voice belongs to the speaker's effective engine (their own or the project's), in both directions: a voice
  // the window chose goes when the merged project voices that speaker elsewhere, and a voice another author supplied under
  // the server's engine goes when this window changed that engine.
  const speakerEngine = (p: SpeechProject, speaker: string): string => (p.settings.one_voice ? p.settings.engine : (p.cast_engines?.[speaker] || p.settings.engine));
  for (const speaker of new Set([...Object.keys(local.cast), ...Object.keys(server.cast), ...Object.keys(out.cast)])) {
    const localChanged = !same(local.cast[speaker] ?? null, base.cast[speaker] ?? null);
    const serverChanged = !same(server.cast[speaker] ?? null, base.cast[speaker] ?? null);
    if (localChanged) {
      if (speakerEngine(out, speaker) === speakerEngine(local, speaker)) continue;
      const serverVoice = server.cast[speaker];
      if (serverVoice === undefined) delete out.cast[speaker];
      else out.cast[speaker] = serverVoice;
      continue;
    }
    if (serverChanged && speakerEngine(out, speaker) !== speakerEngine(server, speaker)) {
      const localVoice = local.cast[speaker];
      if (localVoice === undefined) delete out.cast[speaker];
      else out.cast[speaker] = localVoice;
    }
  }
  // Sound tracks and their clips merge by identity too: another author's uploaded track or clip survives a window that
  // moved or trimmed one clip instead of being replaced by the window's whole array.
  out.tracks = mergeTracks(base.tracks ?? [], local.tracks ?? [], server.tracks ?? []);
  if (!out.tracks.length) delete out.tracks;
  // Block identities are project-wide: a block dragged into another chapter is still the same block to the job's take.
  const localBlocks = new Map(local.chapters.flatMap((c) => c.blocks).map((b) => [b.id, b]));
  const baseBlocks = new Map(base.chapters.flatMap((c) => c.blocks).map((b) => [b.id, b]));
  const serverBlocks = new Map(server.chapters.flatMap((c) => c.blocks).map((b) => [b.id, b]));
  out.chapters = mergeChapters(base.chapters, local.chapters, server.chapters, baseBlocks, serverBlocks);
  // A block voice belongs to the engine it was voiced with, in both directions: a voice chosen locally is given up when
  // the merged project carries the block onto another effective engine, a server-supplied voice is given up when this
  // window changed the engine under it, and a server block brought into the project inherits instead of keeping the old
  // engine's voice. Blocks are replaced, never mutated: a failed recovery must leave the working copy and the snapshots
  // the next retry compares untouched.
  const replace = new Map<string, Block>();
  for (const block of out.chapters.flatMap((c) => c.blocks)) {
    const bb = baseBlocks.get(block.id);
    const lb = localBlocks.get(block.id);
    const sb = serverBlocks.get(block.id);
    const outEngine = engineOf(out, block);
    let voice: string | null = block.voice ?? null;
    if (lb && !same(lb.voice ?? null, bb?.voice ?? null)) {
      if (outEngine !== engineOf(local, lb)) voice = sb?.voice ?? null;
    } else if (sb && !same(sb.voice ?? null, bb?.voice ?? null)) {
      if (outEngine !== engineOf(server, sb)) voice = lb?.voice ?? null;
    } else if (!lb && sb && voice != null && outEngine !== engineOf(server, sb)) {
      voice = null;
    }
    if (!same(voice, block.voice ?? null)) replace.set(block.id, { ...block, voice });
  }
  if (replace.size) out.chapters = out.chapters.map((chapter) => ({ ...chapter, blocks: chapter.blocks.map((block) => replace.get(block.id) ?? block) }));
  out.status = server.status;
  out.dictionary = mergeDictionary(base.dictionary, local.dictionary, server.dictionary);
  return out;
}
