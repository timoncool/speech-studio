import type { Block, Chapter, DictEntry, SpeechProject, Take, Track, TrackClip } from "./speech";
import { engineOf, sameRecording } from "./speech";

type Conflicts = Set<string>;
type Identified = { id: string };

const segment = (id: string) => id.replace(/[^\w-]/g, (char) => "%" + char.charCodeAt(0).toString(16) + ";");

function same(a: unknown, b: unknown): boolean {
  if (a === b) return true;
  if (!a || !b || typeof a !== "object" || typeof b !== "object") return false;
  if (Array.isArray(a)) return Array.isArray(b) && a.length === b.length && a.every((value, i) => same(value, b[i]));
  if (Array.isArray(b)) return false;
  const left = a as Record<string, unknown>;
  const right = b as Record<string, unknown>;
  return Object.keys(left).every((key) => same(left[key], right[key]))
    && Object.keys(right).every((key) => Object.hasOwn(left, key) || right[key] === undefined);
}

const sameIds = (a: readonly string[], b: readonly string[]) => a.length === b.length && a.every((id, i) => id === b[i]);

/** Only the listed records have independently editable fields. Arrays and other values are atomic. */
function mergeFields<T extends object>(
  base: T, local: T, server: T, path: string, conflicts: Conflicts,
  skip: readonly string[] = [], records: readonly string[] | "all" = [],
): T {
  const out = { ...server } as Record<string, unknown>;
  for (const key of new Set([...Object.keys(base), ...Object.keys(local)])) {
    if (skip.includes(key)) continue;
    const before = Object.hasOwn(base, key) ? base[key as keyof T] : undefined;
    const mine = Object.hasOwn(local, key) ? local[key as keyof T] : undefined;
    if (same(mine, before)) continue;
    const theirs = Object.hasOwn(server, key) ? server[key as keyof T] : undefined;
    const field = path + "." + segment(key);
    if ((records === "all" || records.includes(key)) && mine && theirs && typeof mine === "object" && typeof theirs === "object") {
      const original = before && typeof before === "object" ? before : {};
      out[key] = mergeFields<object>(original, mine, theirs, field, conflicts);
      continue;
    }
    if (!same(theirs, before) && !same(mine, theirs)) conflicts.add(field);
    if (mine === undefined) delete out[key];
    else Object.defineProperty(out, key, { value: mine, enumerable: true, writable: true, configurable: true });
  }
  return out as T;
}

function indexBy<T, K extends string | number>(items: T[], key: (item: T) => K, path: string, conflicts: Conflicts) {
  const byId = new Map<K, T>();
  for (const item of items) {
    const id = key(item);
    if (byId.has(id)) conflicts.add("invalid:" + path + "." + segment(String(id)) + ".duplicate");
    else byId.set(id, item);
  }
  return byId;
}

/** A deletion competes with edits and moves, not with an untouched copy. */
function keepItem<T>(
  base: T | undefined, local: T | undefined, server: T | undefined, path: string, conflicts: Conflicts,
  localMoved = false, serverMoved = false,
): boolean {
  if (!base) {
    if (local && server && !same(local, server)) conflicts.add(path + ".added");
    return true;
  }
  if (local && server) return true;
  if (local && (localMoved || !same(local, base))) {
    conflicts.add(path + ".deleted");
    return true;
  }
  if (server && (serverMoved || !same(server, base))) conflicts.add(path + ".deleted");
  return false;
}

/** Insert consecutive runs as a unit. Looking up a neighbour for each insertion would rescan a book per block. */
function insertRuns(primary: string[], secondary: string[]): string[] {
  const anchors = new Set(primary);
  const after = new Map<string, string[]>();
  const leading: string[] = [];
  let run = leading;
  let first: string | undefined;
  for (const id of secondary) {
    if (!anchors.has(id)) run.push(id);
    else {
      first ??= id;
      run = [];
      after.set(id, run);
    }
  }
  const out: string[] = [];
  if (first === undefined) return leading.concat(primary);
  for (const id of primary) {
    if (id === first) for (const key of leading) out.push(key);
    out.push(id);
    const following = after.get(id);
    if (following) for (const key of following) out.push(key);
  }
  return out;
}

function mergeOrder(base: string[], local: string[], server: string[], path: string, conflicts: Conflicts): string[] {
  if (!local.length || sameIds(local, server)) return server;
  if (!server.length) return local;
  const localIds = new Set(local);
  const serverIds = new Set(server);
  const mine = local.filter((id) => serverIds.has(id));
  const theirs = server.filter((id) => localIds.has(id));
  if (sameIds(mine, theirs)) return insertRuns(local, server);
  const shared = base.filter((id) => localIds.has(id) && serverIds.has(id));
  if (shared.length !== mine.length) {
    // Both sides placed a new arrival in this group, but disagree on its neighbours.
    conflicts.add(path + ".order");
    return insertRuns(local, server);
  }
  if (sameIds(shared, mine)) return insertRuns(server, local);
  if (sameIds(shared, theirs)) return insertRuns(local, server);

  // A common prefix set closes a range: reorders outside it are independent.
  const positions = new Map(shared.map((id, i) => [id, i]));
  const order: string[] = [];
  let start = 0;
  let end = 0;
  for (let i = 0; i < shared.length; i++) {
    end = Math.max(end, positions.get(mine[i])!, positions.get(theirs[i])!);
    if (end !== i) continue;
    const original = shared.slice(start, i + 1);
    const left = mine.slice(start, i + 1);
    const right = theirs.slice(start, i + 1);
    const changed = !sameIds(left, original);
    if (changed && !sameIds(right, original) && !sameIds(left, right)) conflicts.add(path + ".order");
    for (const id of changed ? left : right) order.push(id);
    start = i + 1;
  }
  return insertRuns(insertRuns(order, local), server);
}

function mergeDictionary(base: DictEntry[], local: DictEntry[], server: DictEntry[], conflicts: Conflicts): DictEntry[] {
  const index = (entries: DictEntry[]) => indexBy(entries, (entry) => entry.id, "rule", conflicts);
  const before = index(base);
  const mine = index(local);
  const theirs = index(server);
  const merged = new Map<string, DictEntry>();
  for (const id of new Set([...mine.keys(), ...theirs.keys()])) {
    const be = before.get(id);
    const le = mine.get(id);
    const se = theirs.get(id);
    const path = "rule." + segment(id);
    if (!keepItem(be, le, se, path, conflicts)) continue;
    merged.set(id, be && le && se ? mergeFields(be, le, se, path, conflicts) : (le ?? se!));
  }
  const kept = (id: string) => merged.has(id);
  return mergeOrder([...before.keys()], [...mine.keys()].filter(kept), [...theirs.keys()].filter(kept), "dictionary", conflicts)
    .map((id) => merged.get(id)!);
}

/** Mark both ends of an inversion, ignoring shifts caused by inserts and deletions. */
function reorderedIds(base: string[], order: string[]): Set<string> {
  const positions = new Map(base.map((id, i) => [id, i]));
  const moved = new Set<string>();
  let highest = -1;
  let lowest = base.length;
  for (let i = 0; i < order.length; i++) {
    const left = order[i];
    const right = order[order.length - i - 1];
    const from = positions.get(left);
    const to = positions.get(right);
    if (from !== undefined) {
      if (from < highest) moved.add(left);
      highest = Math.max(highest, from);
    }
    if (to !== undefined) {
      if (to > lowest) moved.add(right);
      lowest = Math.min(lowest, to);
    }
  }
  return moved;
}

/** Chapter membership and track membership are edits to project-wide identities, not delete/add pairs. */
function mergeGroups<Parent extends Identified, Item extends Identified>(
  base: Parent[], local: Parent[], server: Parent[], group: string, item: string, children: keyof Parent & string,
  read: (parent: Parent) => Item[], write: (parent: Parent, items: Item[]) => Parent,
  merge: (base: Item | undefined, local: Item | undefined, server: Item | undefined, path: string) => Item,
  conflicts: Conflicts,
): Parent[] {
  function index(groups: Parent[]) {
    const parents = indexBy(groups, (parent) => parent.id, group, conflicts);
    const items = new Map<string, Item>();
    const owner = new Map<string, string>();
    const order = new Map<string, string[]>();
    for (const parent of parents.values()) {
      const ids: string[] = [];
      for (const child of read(parent)) {
        if (items.has(child.id)) {
          conflicts.add("invalid:" + item + "." + segment(child.id) + ".duplicate");
          continue;
        }
        items.set(child.id, child);
        owner.set(child.id, parent.id);
        ids.push(child.id);
      }
      order.set(parent.id, ids);
    }
    return { parents, items, owner, order };
  }
  const before = index(base);
  const mine = index(local);
  const theirs = index(server);
  const parents = new Map<string, Parent>();
  const baseOrder = [...before.parents.keys()];
  const localOrder = [...mine.parents.keys()];
  const serverOrder = [...theirs.parents.keys()];
  const localMoves = reorderedIds(baseOrder, localOrder);
  const serverMoves = reorderedIds(baseOrder, serverOrder);
  const localReordered = new Set<string>();
  const serverReordered = new Set<string>();
  const omitIfEmpty = new Set<string>();
  for (const id of new Set([...localOrder, ...serverOrder])) {
    const bp = before.parents.get(id);
    const lp = mine.parents.get(id);
    const sp = theirs.parents.get(id);
    const path = group + "." + segment(id);
    if (!keepItem(bp, lp, sp, path, conflicts, localMoves.has(id), serverMoves.has(id))) continue;
    const original = before.order.get(id);
    const localIds = mine.order.get(id);
    const serverIds = theirs.order.get(id);
    if (original && localIds) for (const key of reorderedIds(original, localIds)) localReordered.add(key);
    if (original && serverIds) for (const key of reorderedIds(original, serverIds)) serverReordered.add(key);
    // A source removed on the server need not be resurrected just because its children moved.
    if (bp && lp && !sp && !localMoves.has(id) && same({ ...lp, [children]: [] }, { ...bp, [children]: [] })) {
      omitIfEmpty.add(id);
    }
    if (!bp && !lp && serverIds?.length) omitIfEmpty.add(id);
    parents.set(id, bp && lp && sp ? mergeFields(bp, lp, sp, path, conflicts, [children]) : (lp ?? sp!));
  }
  const destination = new Map<string, string>();
  const merged = new Map<string, Item>();
  for (const id of new Set([...mine.items.keys(), ...theirs.items.keys()])) {
    const bi = before.items.get(id);
    const li = mine.items.get(id);
    const si = theirs.items.get(id);
    const from = before.owner.get(id);
    const here = mine.owner.get(id);
    const there = theirs.owner.get(id);
    const path = item + "." + segment(id);
    const localMoved = here !== from || localReordered.has(id);
    const serverMoved = there !== from || serverReordered.has(id);
    if (!keepItem(bi, li, si, path, conflicts, localMoved, serverMoved)) continue;
    if (li && si && here !== there && localMoved && serverMoved) conflicts.add(path + "." + group);
    let target = li && (!si || localMoved) ? here : there;
    if (target === undefined || !parents.has(target)) {
      conflicts.add(path + "." + group);
      if (here === undefined) continue;
      if (!parents.has(here)) parents.set(here, mine.parents.get(here)!);
      target = here;
    }
    omitIfEmpty.delete(target);
    destination.set(id, target);
    merged.set(id, merge(bi, li, si, path));
  }
  for (const id of omitIfEmpty) conflicts.delete(group + "." + segment(id) + ".deleted");
  const kept = (id: string) => parents.has(id) && !omitIfEmpty.has(id);
  return mergeOrder(baseOrder, localOrder.filter(kept), serverOrder.filter(kept), group, conflicts).map((id) => {
    const belongs = (key: string) => destination.get(key) === id;
    const original = before.order.get(id);
    const localIds = mine.order.get(id);
    const serverIds = theirs.order.get(id);
    const order = mergeOrder(original === undefined ? [] : original, localIds ? localIds.filter(belongs) : [], serverIds ? serverIds.filter(belongs) : [],
      group + "." + segment(id) + "." + children, conflicts);
    return write(parents.get(id)!, order.map((key) => merged.get(key)!));
  });
}

type TakeIndex = Map<number, Take>;

function mergeTakes(base: TakeIndex, local: TakeIndex, server: TakeIndex, path: string, conflicts: Conflicts): TakeIndex {
  const merged: TakeIndex = new Map();
  for (const n of new Set([...local.keys(), ...server.keys()])) {
    const bt = base.get(n);
    const lt = local.get(n);
    const st = server.get(n);
    const key = path + ".take." + n;
    if (!keepItem(bt, lt, st, key, conflicts)) continue;
    if (!bt || !lt || !st) {
      merged.set(n, lt ?? st!);
    } else if (lt.file !== st.file || bt.file !== lt.file) {
      if (!same(lt, bt) && !same(st, bt) && !same(lt, st)) conflicts.add(key + ".file");
      merged.set(n, same(lt, bt) ? st : lt);
    } else {
      merged.set(n, mergeFields(bt, lt, st, key, conflicts, [], ["qc"]));
    }
  }
  return merged;
}

function decision(block: Block, base?: Block): Pick<Block, "review" | "approved_take" | "approved_take_inferred"> {
  if (block.review !== "approved") return { review: block.review };
  // An old writer can repeat the review after ranking another take. Only a numbered decision can change its target.
  const source = (block.approved_take == null || block.approved_take_inferred) && base?.review === "approved" ? base : block;
  return {
    review: block.review,
    approved_take: source.approved_take ?? source.active,
    approved_take_inferred: source.approved_take == null || source.approved_take_inferred === true,
  };
}

function mergeBlock(
  base: Block | undefined, local: Block | undefined, server: Block | undefined, path: string, conflicts: Conflicts,
  indices: Map<Block, TakeIndex>,
): Block {
  const index = (block: Block | undefined) => block ? indices.get(block)! : new Map<number, Take>();
  const before = index(base);
  const mine = index(local);
  const theirs = index(server);
  const both = base !== undefined && local !== undefined && server !== undefined;
  const out = both ? mergeFields(base, local, server, path, conflicts,
    ["takes", "review", "approved_take", "approved_take_inferred"], ["params", "mix"]) : { ...(local ?? server!) };
  // Disabling sampling and editing its seed cannot be combined independently.
  if (both && base.params && !!local.params !== !!server.params && local.seed_override !== server.seed_override
    && (local.params ? local : server).seed_override !== base.seed_override) {
    conflicts.add(path + ".seed_override");
    out.params = local.params;
    if (local.seed_override === undefined) delete out.seed_override;
    else out.seed_override = local.seed_override;
  }
  if (!out.params) delete out.seed_override;
  const takes = both ? mergeTakes(before, mine, theirs, path, conflicts) : local ? mine : theirs;
  out.takes = [...takes.values()].sort((a, b) => a.n - b.n);

  // A number alone does not prove that a choice or review refers to the same recording.
  function valid(n: number | null, source: TakeIndex) {
    return n !== null && !conflicts.has("invalid:" + path + ".take." + n + ".duplicate")
      && sameRecording(takes.get(n), source.get(n));
  }
  const localChoice = (field: "active" | "pinned" | "ab") =>
    local && (!base || !server || !same(local[field], base[field]));
  for (const field of ["active", "pinned"] as const) {
    const value = out[field];
    const fromLocal = localChoice(field);
    const source = base && value === base[field] ? before : fromLocal ? mine : theirs;
    if (value == null || valid(value, source)) continue;
    conflicts.add(path + "." + field);
    out[field] = !fromLocal && local && local[field] !== value && valid(local[field], mine) ? local[field] : null;
  }
  if (out.ab) {
    const source = base && same(out.ab, base.ab) ? before : localChoice("ab") ? mine : theirs;
    out.ab = out.ab.filter((vote) => {
      if (vote.sides.every((side) => valid(side.take, source))) return true;
      conflicts.add(path + ".ab");
      return false;
    });
  }
  const original = base && decision(base);
  const left = local && decision(local, base);
  const right = server && decision(server, base);
  const changedHere = left && !same(left, original);
  const changedThere = right && !same(right, original);
  let source = changedHere ? local! : changedThere ? server! : base!;
  if (changedHere && changedThere && !same(left, right)) {
    if (!!left.approved_take_inferred === !!right.approved_take_inferred) conflicts.add(path + ".review");
    else if (left.approved_take_inferred) source = server!;
  }
  const review = decision(source, base);
  if (local && localChoice("pinned") && valid(local.pinned, mine)) out.active = local.pinned;
  if (review.review !== "approved") {
    if (review.review === undefined) delete out.review;
    else out.review = review.review;
    if (source.approved_take !== undefined || source.approved_take_inferred !== undefined || base?.review === "approved") {
      out.approved_take = null;
      out.approved_take_inferred = false;
    } else {
      delete out.approved_take;
      delete out.approved_take_inferred;
    }
    return out;
  }
  const n = review.approved_take;
  const consistent = n != null && source.active === n && valid(n, index(source))
    && (source.pinned == null || source.pinned === n)
    && (out.pinned == null || out.pinned === n);
  if (consistent && (source === local || source === base && !localChoice("active"))) out.active = n;
  if (!consistent || out.active !== n) {
    conflicts.add(path + ".review");
    out.review = "";
    out.approved_take = null;
    out.approved_take_inferred = false;
  } else if (source.approved_take == null && conflicts.has(path + ".take." + n + ".added")) {
    // Keep the local legacy proposal verbatim until the recording collision is resolved.
    out.review = "approved";
    delete out.approved_take;
    delete out.approved_take_inferred;
  } else {
    Object.assign(out, review);
  }
  return out;
}

/** A voice can only come from a snapshot with the final effective engine. */
function mergeVoice(
  base: string | null | undefined, local: string | null | undefined, server: string | null | undefined,
  baseEngine: string | undefined, localEngine: string | undefined, serverEngine: string | undefined,
  engine: string, path: string, conflicts: Conflicts,
): string | null {
  const changed = localEngine !== undefined && local !== base;
  if (changed && localEngine === engine) return local ?? null;
  if (changed && local != null) conflicts.add(path);
  if (serverEngine === engine && server !== base) return server ?? null;
  if (serverEngine !== undefined && server !== base && server != null) conflicts.add(path);
  if (baseEngine === engine && (serverEngine === engine || localEngine === engine)) return base ?? null;
  return null;
}

const speakerEngine = (project: SpeechProject, speaker: string) => project.settings.one_voice
  ? project.settings.engine : project.cast_engines?.[speaker] || project.settings.engine;

function mergeVoices(
  base: SpeechProject, local: SpeechProject, server: SpeechProject, out: SpeechProject,
  path: "cast" | "settings.lang_voices", conflicts: Conflicts,
): Record<string, string> {
  const voices = (p: SpeechProject): Record<string, string> => path === "cast" ? p.cast : p.settings.lang_voices ?? {};
  const engine = (p: SpeechProject, id: string) => path === "cast" ? speakerEngine(p, id) : p.settings.engine;
  const before = voices(base);
  const mine = voices(local);
  const theirs = voices(server);
  const merged: [string, string][] = [];
  for (const id of new Set([...Object.keys(mine), ...Object.keys(theirs)])) {
    const field = path + "." + segment(id);
    const original = Object.hasOwn(before, id) ? before[id] : undefined;
    const left = Object.hasOwn(mine, id) ? mine[id] : undefined;
    const right = Object.hasOwn(theirs, id) ? theirs[id] : undefined;
    if (left !== original && right !== original && left !== right) conflicts.add(field);
    const voice = mergeVoice(original, left, right, engine(base, id), engine(local, id), engine(server, id), engine(out, id), field, conflicts);
    if (voice !== null) merged.push([id, voice]);
  }
  return Object.fromEntries(merged);
}

const keyedBySpeaker = ["cast", "cast_engines", "cast_params", "characters", "cast_fx"] as const;

// The persisted links and their UI projection belong to the same server revision, even on undo.
export function withServerTakes(draft: SpeechProject, server: SpeechProject): SpeechProject {
  const out = { ...draft };
  if (server._managed_takes === undefined) delete out._managed_takes;
  else out._managed_takes = server._managed_takes.map(entry => ({ ...entry }));
  if (server.performance === undefined) delete out.performance;
  else out.performance = server.performance;
  return out;
}

/** The local proposal is not an automatic save when conflicts exist. An invalid: id marks ambiguous input,
 * for which even the local proposal is only a preview. */
export function planProjectMerge(base: SpeechProject, local: SpeechProject, server: SpeechProject): {
  project: SpeechProject; conflicts: string[];
} {
  const conflicts: Conflicts = new Set();
  const out = mergeFields(base, local, server, "project", conflicts,
    ["chapters", "tracks", "settings", "status", "performance", "_managed_takes", "dictionary", ...keyedBySpeaker], ["book"]);
  out.settings = mergeFields(base.settings, local.settings, server.settings, "settings", conflicts, ["lang_voices"],
    ["params", "qc", "cloud_values"]);
  out.settings.voice = mergeVoice(base.settings.voice, local.settings.voice, server.settings.voice,
    base.settings.engine, local.settings.engine, server.settings.engine, out.settings.engine, "settings.voice", conflicts);
  if (base.settings.lang_voices || local.settings.lang_voices || server.settings.lang_voices) {
    const voices = mergeVoices(base, local, server, out, "settings.lang_voices", conflicts);
    if (Object.keys(voices).length || server.settings.lang_voices && (local.settings.lang_voices || !base.settings.lang_voices)) {
      out.settings.lang_voices = voices;
    } else delete out.settings.lang_voices;
  }

  for (const key of keyedBySpeaker) {
    if (key === "cast") continue;
    const before = base[key] ?? {};
    const mine = local[key] ?? {};
    const theirs = server[key] ?? {};
    const records: "all" | string[] = key === "cast_params" || key === "characters" ? "all" : [];
    const merged = mergeFields<object>(before, mine, theirs, key, conflicts, [], records);
    if (Object.keys(merged).length) Object.assign(out, { [key]: merged });
    else delete out[key];
  }
  out.cast = mergeVoices(base, local, server, out, "cast", conflicts);

  const indices = new Map<Block, TakeIndex>();
  for (const snapshot of [base, local, server]) {
    for (const chapter of snapshot.chapters) for (const block of chapter.blocks) {
      if (!indices.has(block)) indices.set(block, indexBy(block.takes, (take) => take.n, "block." + segment(block.id) + ".take", conflicts));
    }
  }
  out.chapters = mergeGroups<Chapter, Block>(base.chapters, local.chapters, server.chapters,
    "chapter", "block", "blocks", (chapter) => chapter.blocks, (chapter, blocks) => ({ ...chapter, blocks }),
    (bb, lb, sb, path) => {
      const block = mergeBlock(bb, lb, sb, path, conflicts, indices);
      block.voice = mergeVoice(bb?.voice, lb?.voice, sb?.voice, bb && engineOf(base, bb), lb && engineOf(local, lb),
        sb && engineOf(server, sb), engineOf(out, block), path + ".voice", conflicts);
      return block;
    }, conflicts);

  const tracks = (project: SpeechProject) => project.tracks === undefined ? [] : project.tracks;
  out.tracks = mergeGroups<Track, TrackClip>(tracks(base), tracks(local), tracks(server),
    "track", "clip", "clips", (track) => track.clips, (track, clips) => ({ ...track, clips }),
    (bc, lc, sc, path) => bc && lc && sc ? mergeFields(bc, lc, sc, path, conflicts, [], ["mix"]) : (lc ?? sc!), conflicts);
  if (!out.tracks.length) delete out.tracks;
  // Thin projects do not own the separately saved dictionary.
  if (base.dictionary && local.dictionary && server.dictionary) {
    out.dictionary = mergeDictionary(base.dictionary, local.dictionary, server.dictionary, conflicts);
  }
  return { project: withServerTakes(out, server), conflicts: [...conflicts].sort() };
}

export function rebaseProject(base: SpeechProject, local: SpeechProject, server: SpeechProject): SpeechProject {
  return planProjectMerge(base, local, server).project;
}
