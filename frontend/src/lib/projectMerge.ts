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
  const out = mergeFields(base, local, server, new Set(["takes", "ab", "word_notes", "active", "pinned"]));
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
  // An approval names the take that was active when the reader gave it: a job that selected its new take meanwhile must
  // not move the approval onto that take, and an approval whose take is gone is no approval of what is left.
  if (local.review === "approved" && base.review !== "approved") {
    const reviewed = local.active ?? null;
    if (reviewed !== null && nums.has(reviewed)) out.active = reviewed;
    else out.review = "";
  }
  // A pin the window just added is a choice of its take the same way an approval is: the job's newer selection must not
  // be what playback and export use while the pin names another take.
  if (!same(local.pinned ?? null, base.pinned ?? null) && local.pinned != null && nums.has(local.pinned)) out.active = local.pinned;
  // A voice belongs to the engine it was chosen for: when the engine the merge keeps is not the one this window chose the
  // voice under (another author set the engine meanwhile), the window's voice cannot go with it, so the server's does.
  if (!same(local.voice ?? null, base.voice ?? null) && !same(out.engine ?? null, local.engine ?? null)) out.voice = server.voice ?? null;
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
  placed: ReadonlySet<string>,
): Block[] {
  const here = new Set(server.map((b) => b.id));
  const kept = new Map<string, Block>();
  for (const lb of local) {
    const bb = baseById.get(lb.id);
    const sb = serverById.get(lb.id);
    if (sb && here.has(lb.id)) kept.set(lb.id, bb ? mergeBlock(bb, lb, sb) : lb);
    else if (sb && baseChapterOf.get(lb.id) !== undefined && baseChapterOf.get(lb.id) !== chapterId) {
      // The window moved the block into this chapter: its move wins, and the server's take changes ride along.
      kept.set(lb.id, bb ? mergeBlock(bb, lb, sb) : lb);
    } else if (!sb && (!bb || !same(lb, bb))) kept.set(lb.id, lb);
  }
  // A block the server added here, or moved here from another chapter: a window edit of it rides along, a block already
  // placed in its old chapter keeps it there and is not added twice.
  const added: Block[] = [];
  for (const sb of server) {
    if (kept.has(sb.id) || placed.has(sb.id)) continue;
    const bb = baseById.get(sb.id);
    const lb = localById.get(sb.id);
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
  const out: Block[] = [];
  for (const sb of server) {
    const merged = kept.get(sb.id);
    if (merged) out.push(merged);
    else if (keep.has(sb.id)) out.push(sb);
  }
  // A block the window added, or kept although the server dropped it, goes back where the window has it.
  let at = 0;
  for (const lb of local) {
    const block = kept.get(lb.id);
    if (!block) continue;
    const found = out.findIndex((b) => b.id === lb.id);
    if (found < 0) { out.splice(at, 0, block); at += 1; }
    else at = found + 1;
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
  placed: ReadonlySet<string>,
): Chapter {
  const blocks = mergeBlocks(base?.blocks ?? [], local.blocks, server.blocks, baseById, localById, serverById, server.id, baseChapterOf, localChapterOf, placed);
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
  const placed = new Set<string>();
  const markPlaced = (chapter: Chapter) => { for (const b of chapter.blocks) placed.add(b.id); };
  // A chapter the server added: its blocks, minus one this window moved somewhere else — kept there, it would be a
  // duplicate here.
  const serverChapter = (c: Chapter): Chapter => {
    const blocks = c.blocks.filter((b) => !placed.has(b.id) && !(localChapterOf.get(b.id) !== undefined && localChapterOf.get(b.id) !== baseChapterOf.get(b.id)));
    return blocks.length === c.blocks.length ? c : { ...c, blocks };
  };
  const kept = new Map<string, Chapter>();
  for (const lc of local) {
    const bc = baseChapters.get(lc.id);
    const sc = serverChapters.get(lc.id);
    if (sc) {
      const merged = mergeChapter(bc, lc, sc, baseById, localById, serverById, baseChapterOf, localChapterOf, placed);
      kept.set(lc.id, merged);
      markPlaced(merged);
    } else if (!bc || !same(lc, bc)) {
      kept.set(lc.id, lc);
      markPlaced(lc);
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
    return order.map((id) => kept.get(id)!);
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

/** The project dictionary after a merge: the window's edited rule wins, the server's new rules keep their places, and a
 * rule the server deleted stays only when the window changed it meanwhile. */
function mergeDictionary(base: DictEntry[], local: DictEntry[], server: DictEntry[]): DictEntry[] {
  const baseById = new Map(base.map((e) => [e.id, e]));
  const kept = new Map<string, DictEntry>();
  for (const le of local) {
    const be = baseById.get(le.id);
    const se = server.find((e) => e.id === le.id);
    if (se) kept.set(le.id, be ? mergeFields(be, le, se, new Set()) : le);
    else if (!be || !same(le, be)) kept.set(le.id, le);
  }
  const out: DictEntry[] = [];
  for (const se of server) {
    const merged = kept.get(se.id);
    if (merged) out.push(merged);
    else if (!baseById.has(se.id)) out.push(se);
  }
  for (const le of local) {
    const merged = kept.get(le.id);
    if (merged && !out.some((e) => e.id === merged.id)) out.push(merged);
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
  // A voice belongs to the engine it was chosen for: when another author changed the speaker's engine and this window
  // changed only its voice, the old engine's voice cannot go with the new engine, so the speaker takes the server's
  // voice with the server's engine.
  for (const speaker of new Set([...Object.keys(local.cast), ...Object.keys(out.cast)])) {
    const engineUnchangedHere = same(local.cast_engines?.[speaker] ?? null, base.cast_engines?.[speaker] ?? null);
    const voiceChangedHere = !same(local.cast[speaker] ?? null, base.cast[speaker] ?? null);
    const engineChangedElsewhere = !same(out.cast_engines?.[speaker] ?? null, base.cast_engines?.[speaker] ?? null);
    if (engineUnchangedHere && voiceChangedHere && engineChangedElsewhere) {
      const serverVoice = server.cast[speaker];
      if (serverVoice === undefined) delete out.cast[speaker];
      else out.cast[speaker] = serverVoice;
    }
  }
  // Sound tracks and their clips merge by identity too: another author's uploaded track or clip survives a window that
  // moved or trimmed one clip instead of being replaced by the window's whole array.
  out.tracks = mergeTracks(base.tracks ?? [], local.tracks ?? [], server.tracks ?? []);
  if (!out.tracks.length) delete out.tracks;
  // Block identities are project-wide: a block dragged into another chapter is still the same block to the job's take.
  const baseBlocks = new Map(base.chapters.flatMap((c) => c.blocks).map((b) => [b.id, b]));
  const serverBlocks = new Map(server.chapters.flatMap((c) => c.blocks).map((b) => [b.id, b]));
  out.chapters = mergeChapters(base.chapters, local.chapters, server.chapters, baseBlocks, serverBlocks);
  out.settings = mergeRecord(base.settings, local.settings, server.settings);
  // The project's own engine and voice are one choice, like a block's: a voice this window changed cannot be saved under
  // an engine another author chose meanwhile.
  if (!same(local.settings.voice ?? null, base.settings.voice ?? null) && !same(out.settings.engine, local.settings.engine)) {
    out.settings.voice = server.settings.voice ?? null;
  }
  // A block voice belongs to the engine it is voiced with: when the merged project carries the block onto another effective
  // engine than the one the window chose its voice under, that voice cannot go with it. A deliberate local engine-and-voice
  // change stays, since the merged engine is then still the local one.
  const localBlocks = new Map(local.chapters.flatMap((c) => c.blocks).map((b) => [b.id, b]));
  for (const block of out.chapters.flatMap((c) => c.blocks)) {
    const baseBlock = baseBlocks.get(block.id);
    const serverBlock = serverBlocks.get(block.id);
    const localBlock = localBlocks.get(block.id);
    if (!baseBlock || !serverBlock || !localBlock) continue;
    if (!same(localBlock.voice ?? null, baseBlock.voice ?? null) && engineOf(out, block) !== engineOf(local, localBlock)) {
      block.voice = serverBlock.voice ?? null;
    }
  }
  out.status = server.status;
  out.dictionary = mergeDictionary(base.dictionary, local.dictionary, server.dictionary);
  return out;
}
