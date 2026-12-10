/**
 * A three-way merge for a document the window edits locally while the studio (a job, an agent, another window) writes
 * it: `before` is the state a read started from, `cur` the state after the local edits, `read` the answer of that read.
 * A value left as `before` takes the server's newer `read`; a value changed locally is kept. Arrays of objects with an
 * `id` (or a take's `n`) are merged element by element, keeping the local order and insertion places (a split block, a
 * drag) while the server's additions go after the read element they follow and its removals of untouched elements are
 * taken; a local destruction of an element it changed stays. Primitives changed on both sides are local.
 */
export function mergeRead<T>(before: T, cur: T, read: T): T {
  return mergeValue(before, cur, read) as T;
}

const same = (a: unknown, b: unknown): boolean => JSON.stringify(a) === JSON.stringify(b);

function keyOf(value: unknown): string | null {
  if (value === null || typeof value !== "object" || Array.isArray(value)) return null;
  const record = value as Record<string, unknown>;
  if (typeof record.id === "string" && record.id) return `id:${record.id}`;
  if (typeof record.n === "number") return `n:${record.n}`;
  return null;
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

function mergeArray(before: readonly unknown[], cur: readonly unknown[], read: readonly unknown[]): unknown[] {
  const old = indexByIdentity(before);
  const local = indexByIdentity(cur);
  const server = indexByIdentity(read);
  if (!old || !local || !server) return cur.slice();
  // the local order first: a block split there or dragged keeps its place, and each element known before takes the
  // server's newer value
  const out: unknown[] = [];
  for (const [key, localItem] of local) {
    if (!server.has(key)) {
      // the server dropped it: an untouched element goes with the server, one changed locally stays
      if (!old.has(key) || !same(localItem, old.get(key))) out.push(localItem);
      continue;
    }
    const serverItem = server.get(key);
    out.push(old.has(key) ? mergeValue(old.get(key), localItem, serverItem) : serverItem);
  }
  // the server's additions go after the read element they follow, so a job's lines keep their place
  const place = () => new Map(out.map((item, at) => [keyOf(item) ?? `${at}`, at]));
  for (const item of read) {
    const key = keyOf(item);
    if (!key || old.has(key) || local.has(key)) continue;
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

function mergeValue(before: unknown, cur: unknown, read: unknown): unknown {
  // nothing local changed since the read started: the server's value is the newer one
  if (same(cur, before)) return read;
  if (same(cur, read)) return cur;
  if (Array.isArray(cur) && Array.isArray(read) && Array.isArray(before)) return mergeArray(before, cur, read);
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
      else out[key] = mergeValue(oldValue, localValue, readRecord[key]);
    }
    return out;
  }
  return cur;
}
