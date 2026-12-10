/**
 * A three-way merge for a document the window edits locally while the studio (a job, an agent, another window) writes
 * it: `before` is the state a read started from, `cur` the state after the local edits, `read` the answer of that read.
 * A value left as `before` takes the server's newer `read`; a value changed locally is kept. Arrays of objects with an
 * `id` (or a take's `n`) merge element by element, and an object with an `id` is merged with its counterpart wherever it
 * sits in the document, so a block moved to another chapter still gets the server's takes. Each block goes to the one
 * chapter its resolved move names, so a block both sides dragged is never in two. An array the person reordered keeps the
 * local order; one they did not follows the server's order. Omitted optional containers count as empty, so a local map
 * entry and a server one are both kept. Primitives changed on both sides are local.
 */
export function mergeRead<T>(before: T, cur: T, read: T): T {
  const context: MergeContext = { before: byId(before), cur: byId(cur), read: byId(read), destination: blockDestination(before, cur, read) };
  return mergeValue(before, cur, read, context) as T;
}

const same = (a: unknown, b: unknown): boolean => JSON.stringify(a) === JSON.stringify(b);
const objectLike = (value: unknown): value is Record<string, unknown> => value !== null && typeof value === "object" && !Array.isArray(value);

function idOf(value: unknown): string | null {
  if (!objectLike(value)) return null;
  const id = value.id;
  return typeof id === "string" && id ? id : null;
}

function keyOf(value: unknown): string | null {
  const id = idOf(value);
  if (id) return `id:${id}`;
  if (objectLike(value)) {
    const n = value.n;
    if (typeof n === "number") return `n:${n}`;
  }
  return null;
}

function byId(document: unknown): Map<string, unknown> {
  const out = new Map<string, unknown>();
  const walk = (value: unknown) => {
    if (Array.isArray(value)) {
      for (const item of value) walk(item);
      return;
    }
    if (!objectLike(value)) return;
    const id = idOf(value);
    if (id && !out.has(id)) out.set(id, value);
    for (const child of Object.values(value)) walk(child);
  };
  walk(document);
  return out;
}

type Chaptered = { chapters?: { id?: string; blocks?: { id?: string }[] }[] };

/** The chapter of each block in one document, by block id. */
function chaptersOf(document: unknown): Map<string, string> {
  const out = new Map<string, string>();
  const chapters = (objectLike(document) ? (document as Chaptered).chapters : undefined) ?? [];
  for (const chapter of chapters) {
    for (const block of chapter.blocks ?? []) {
      if (chapter.id && block.id) out.set(block.id, chapter.id);
    }
  }
  return out;
}

/** The ids of the chapters a document has, empty ones included. */
function chapterIdsOf(document: unknown): Set<string> {
  const out = new Set<string>();
  const chapters = (objectLike(document) ? (document as Chaptered).chapters : undefined) ?? [];
  for (const chapter of chapters) if (chapter.id) out.add(chapter.id);
  return out;
}

/** Where each block belongs after resolving both moves: the server's move is the newer, then the person's. A block whose
 * chapter the server removed goes where the server still has it, or leaves the document with that chapter. */
function blockDestination(before: unknown, cur: unknown, read: unknown): Map<string, string> {
  const was = chaptersOf(before);
  const now = chaptersOf(cur);
  const served = chaptersOf(read);
  const present = chapterIdsOf(read);
  const out = new Map<string, string>();
  for (const block of new Set([...was.keys(), ...now.keys(), ...served.keys()])) {
    const here = was.get(block);
    const local = now.get(block);
    const server = served.get(block);
    const destination = server !== undefined && server !== here ? server : local !== undefined && local !== here ? local : server ?? local ?? here;
    if (destination !== undefined) out.set(block, destination);
  }
  for (const [block, destination] of out) {
    if (present.has(destination)) continue;
    const server = served.get(block);
    if (server === undefined) out.delete(block);
    else out.set(block, server);
  }
  return out;
}

function indexByIdentity(values: readonly unknown[]): Map<string, unknown> | null {
  const out = new Map<string, unknown>();
  for (const value of values) {
    const key = keyOf(value);
    if (!key) return null;
    out.set(key, value);
  }
  return out;
}

/** The order of the identities both lists share: equal means the person did not reorder the array. */
function sameOrder(before: readonly string[], cur: readonly string[]): boolean {
  const present = new Set(cur);
  const common = new Set(before.filter((key) => present.has(key)));
  const beforeCommon = before.filter((key) => common.has(key));
  const curCommon = cur.filter((key) => common.has(key));
  return beforeCommon.length === curCommon.length && beforeCommon.every((key, at) => key === curCommon[at]);
}

function mergeArray(before: readonly unknown[], cur: readonly unknown[], read: readonly unknown[], context: MergeContext, owner?: string): unknown[] {
  const old = indexByIdentity(before);
  const local = indexByIdentity(cur);
  const server = indexByIdentity(read);
  if (!old || !local || !server) return cur.slice();
  const belongsHere = (id: string | null): boolean => {
    if (!owner || !id) return true;
    const destination = context.destination.get(id);
    return destination === undefined || destination === owner;
  };
  const merged = (key: string) => {
    // a block the person moved to another chapter is gone from this array but still itself in the document: merge it with
    // its own before/read image wherever the server has it
    const localItem = local.get(key) ?? (key.startsWith("id:") ? context.cur.get(key.slice(3)) : undefined);
    if (localItem === undefined) return undefined;
    const id = idOf(localItem);
    if (!belongsHere(id)) return undefined;
    const beforeItem = old.get(key) ?? (id ? context.before.get(id) : undefined);
    const serverItem = server.get(key);
    if (serverItem === undefined) {
      const image = id ? context.read.get(id) : undefined;
      if (image !== undefined) return mergeValue(beforeItem, localItem, image, context);
      return beforeItem !== undefined && same(localItem, beforeItem) ? undefined : localItem;
    }
    return mergeValue(beforeItem, localItem, serverItem, context);
  };
  const out: unknown[] = [];
  // a reordered array keeps the local order: a drag or a split by the person is newer than the server's order
  if (!sameOrder([...old.keys()], [...local.keys()])) {
    for (const key of local.keys()) {
      const item = merged(key);
      if (item !== undefined) out.push(item);
    }
  } else {
    // the person did not reorder it: the server's order wins (another window may have dragged a block)
    for (const key of server.keys()) {
      const item = merged(key);
      if (item !== undefined) out.push(item);
    }
  }
  const place = () => new Map(out.map((item, at) => [keyOf(item) ?? `${at}`, at]));
  const afterNeighbour = (list: readonly unknown[], item: unknown): number => {
    const positions = place();
    for (let at = list.indexOf(item) - 1; at >= 0; at--) {
      const previous = keyOf(list[at]);
      if (previous !== null && positions.has(previous)) return positions.get(previous)!;
    }
    return -1;
  };
  // additions only the person made keep their place after the element they follow locally
  for (const [key, item] of local) {
    if (old.has(key) || server.has(key)) continue;
    // one the read already placed here (a block the server moved in) or that the reordered branch above emitted
    if (out.some((present) => keyOf(present) === key)) continue;
    const id = idOf(item);
    if (!belongsHere(id)) continue;
    const image = id ? context.read.get(id) : undefined;
    const value = image === undefined ? item : mergeValue(id ? context.before.get(id) : undefined, item, image, context);
    out.splice(afterNeighbour(cur, item) + 1, 0, value);
  }
  // a block the person changed while the server dropped it: the correction is newer than the deletion, keep it rather than
  // dropping it silently just because the server order did not visit it
  for (const [key, item] of local) {
    if (!old.has(key) || server.has(key)) continue;
    // a whole chapter the server dropped goes with it; only a block the person changed is kept
    if (objectLike(item) && Array.isArray(item.blocks)) continue;
    if (same(item, old.get(key))) continue;
    if (out.some((present) => keyOf(present) === key)) continue;
    if (!belongsHere(idOf(item))) continue;
    out.splice(afterNeighbour(cur, item) + 1, 0, item);
  }
  // additions only the server made go after the read element they follow
  for (const item of read) {
    const key = keyOf(item);
    if (!key || old.has(key) || local.has(key) || out.some((present) => keyOf(present) === key)) continue;
    if (!belongsHere(idOf(item))) continue;
    // a chapter the server added anew may keep the blocks of a chapter it replaced (a rebuilt book): their identities
    // still name the locally edited blocks, so they are merged before the chapter is copied
    if (objectLike(item) && Array.isArray(item.blocks) && idOf(item)) {
      const chapter = idOf(item)!;
      const blocks = item.blocks.map((block) => {
        const id = idOf(block);
        const localBlock = id ? context.cur.get(id) : undefined;
        if (!id || localBlock === undefined || context.destination.get(id) !== chapter) return block;
        return mergeValue(context.before.get(id), localBlock, block, context);
      });
      out.splice(afterNeighbour(read, item) + 1, 0, { ...item, blocks });
      continue;
    }
    out.splice(afterNeighbour(read, item) + 1, 0, item);
  }
  return out;
}

type MergeContext = { before: Map<string, unknown>; cur: Map<string, unknown>; read: Map<string, unknown>; destination: Map<string, string> };

function mergeValue(before: unknown, cur: unknown, read: unknown, context: MergeContext, owner?: string): unknown {
  // an object with an id is merged with its own counterpart wherever it sits: a block moved to another chapter still gets
  // the server's takes
  const id = idOf(cur);
  if (id) {
    before = context.before.get(id) ?? before;
    read = context.read.get(id) ?? read;
  }
  // nothing local changed since the read started: the server's value is the newer one - but a chapter copied as it is may
  // hold a block the server moved into it that the person edited, so its blocks are merged before the copy
  if (same(cur, before)) {
    if (id && objectLike(cur) && Array.isArray(cur.blocks) && objectLike(read) && Array.isArray(read.blocks)) {
      return { ...read, blocks: mergeArray(cur.blocks, cur.blocks, read.blocks, context, id) };
    }
    return read;
  }
  if (same(cur, read)) return cur;
  if (Array.isArray(cur) && Array.isArray(read) && (before === undefined || Array.isArray(before))) {
    return mergeArray((before ?? []) as readonly unknown[], cur, read, context, owner);
  }
  if (objectLike(cur) && objectLike(read) && (before === undefined || objectLike(before))) {
    const beforeRecord = (before ?? {}) as Record<string, unknown>;
    const out: Record<string, unknown> = { ...read };
    for (const key of new Set([...Object.keys(cur), ...Object.keys(read)])) {
      const oldValue = beforeRecord[key];
      const localValue = cur[key];
      // an omitted response container is an empty one: the server removed its last entry, while the local map may have more
      const readValue = key in read ? read[key] : Array.isArray(localValue) ? [] : objectLike(localValue) ? {} : undefined;
      if (same(localValue, oldValue)) {
        if (key in read) out[key] = read[key];
        else delete out[key];
      } else if (same(localValue, readValue)) out[key] = localValue;
      else if (key in cur && !(key in read) && !(key in beforeRecord)) out[key] = localValue;
      // a chapter's blocks know their owner so a block both sides dragged is placed once
      else if (key === "blocks" && id) out[key] = mergeValue(oldValue, localValue, readValue, context, id);
      else out[key] = mergeValue(oldValue, localValue, readValue, context);
    }
    return out;
  }
  return cur;
}



