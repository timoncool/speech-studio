/**
 * A three-way merge for a document the window edits locally while the studio (a job, an agent, another window) writes
 * it: `before` is the state a read started from, `cur` the state after the local edits, `read` the answer of that read.
 * A value left as `before` takes the server's newer `read`; a value changed locally is kept. Arrays of objects with an
 * `id` (or a take's `n`) merge element by element, and an object with an `id` is merged with its counterpart wherever it
 * sits in the document, so a block moved to another chapter still gets the server's takes. An array the person reordered
 * keeps the local order; one they did not follows the server's order, with local additions kept in their place. Primitives
 * changed on both sides are local.
 */
export function mergeRead<T>(before: T, cur: T, read: T): T {
  const context = { before: byId(before), read: byId(read) };
  return mergeValue(before, cur, read, context) as T;
}

const same = (a: unknown, b: unknown): boolean => JSON.stringify(a) === JSON.stringify(b);

function idOf(value: unknown): string | null {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return null;
  const id = (value as Record<string, unknown>).id;
  return typeof id === "string" && id ? id : null;
}

function keyOf(value: unknown): string | null {
  const id = idOf(value);
  if (id) return `id:${id}`;
  if (value !== null && typeof value === "object" && !Array.isArray(value)) {
    const n = (value as Record<string, unknown>).n;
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
    if (value === null || typeof value !== "object") return;
    const id = idOf(value);
    if (id && !out.has(id)) out.set(id, value);
    for (const child of Object.values(value as Record<string, unknown>)) walk(child);
  };
  walk(document);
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
  const common = new Set(before.filter((key) => cur.includes(key)));
  const beforeCommon = before.filter((key) => common.has(key));
  const curCommon = cur.filter((key) => common.has(key));
  return beforeCommon.length === curCommon.length && beforeCommon.every((key, at) => key === curCommon[at]);
}

function mergeArray(before: readonly unknown[], cur: readonly unknown[], read: readonly unknown[], context: MergeContext): unknown[] {
  const old = indexByIdentity(before);
  const local = indexByIdentity(cur);
  const server = indexByIdentity(read);
  if (!old || !local || !server) return cur.slice();
  const merged = (key: string) => {
    const localItem = local.get(key);
    if (localItem === undefined) return undefined;
    // a block the person moved to another chapter is gone from this array but still itself in the document: merge it with
    // its own before/read image wherever the server has it
    const id = idOf(localItem);
    const beforeItem = old.get(key) ?? (id ? context.before.get(id) : undefined);
    const serverItem = server.get(key);
    if (serverItem === undefined) {
      // the server moved the block to another chapter: it is gone from this array, and the destination array's read adds it
      if (id && context.read.has(id) && old.has(key)) return undefined;
      // the person moved it here: it is merged with its server image wherever the server has it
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
  // additions only the person made keep their place after the element they follow locally; one the server has elsewhere in
  // the document (a block moved to another chapter) is merged with its server image
  const place = () => new Map(out.map((item, at) => [keyOf(item) ?? `${at}`, at]));
  for (const [key, item] of local) {
    if (old.has(key) || server.has(key)) continue;
    // one the read already placed here (a block the server moved in) or that the reordered branch above emitted
    if (out.some((present) => keyOf(present) === key)) continue;
    const id = idOf(item);
    const serverItem = id ? context.read.get(id) : undefined;
    const value = serverItem === undefined ? item : mergeValue(id ? context.before.get(id) : undefined, item, serverItem, context);
    const positions = place();
    let after = -1;
    for (let at = cur.indexOf(item) - 1; at >= 0; at--) {
      const previous = keyOf(cur[at]);
      if (previous !== null && positions.has(previous)) {
        after = positions.get(previous)!;
        break;
      }
    }
    out.splice(after + 1, 0, value);
  }
  // additions only the server made go after the read element they follow
  for (const item of read) {
    const key = keyOf(item);
    if (!key || old.has(key) || local.has(key) || out.some((present) => keyOf(present) === key)) continue;
    const positions = place();
    let after = -1;
    for (let at = read.indexOf(item) - 1; at >= 0; at--) {
      const previous = keyOf(read[at]);
      if (previous !== null && positions.has(previous)) {
        after = positions.get(previous)!;
        break;
      }
    }
    out.splice(after + 1, 0, item);
  }
  return out;
}

type MergeContext = { before: Map<string, unknown>; read: Map<string, unknown> };

function mergeValue(before: unknown, cur: unknown, read: unknown, context: MergeContext): unknown {
  // an object with an id is merged with its own counterpart wherever it sits: a block moved to another chapter still gets
  // the server's takes
  const id = idOf(cur);
  if (id) {
    before = context.before.get(id) ?? before;
    read = context.read.get(id) ?? read;
  }
  // nothing local changed since the read started: the server's value is the newer one
  if (same(cur, before)) return read;
  if (same(cur, read)) return cur;
  if (Array.isArray(cur) && Array.isArray(read) && Array.isArray(before)) return mergeArray(before, cur, read, context);
  if (cur !== null && read !== null && before !== null && typeof cur === "object" && typeof read === "object" && typeof before === "object" && !Array.isArray(cur) && !Array.isArray(read) && !Array.isArray(before)) {
    const beforeRecord = before as Record<string, unknown>;
    const curRecord = cur as Record<string, unknown>;
    const readRecord = read as Record<string, unknown>;
    const out: Record<string, unknown> = { ...readRecord };
    for (const key of new Set([...Object.keys(curRecord), ...Object.keys(readRecord)])) {
      const oldValue = beforeRecord[key];
      const localValue = curRecord[key];
      if (same(localValue, oldValue)) out[key] = readRecord[key];
      else if (same(localValue, readRecord[key])) out[key] = localValue;
      else if (key in curRecord && !(key in readRecord) && !(key in beforeRecord)) out[key] = localValue;
      else out[key] = mergeValue(oldValue, localValue, readRecord[key], context);
    }
    return out;
  }
  return cur;
}
