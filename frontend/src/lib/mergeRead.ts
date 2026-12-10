/**
 * A three-way merge for a document the window edits locally while the studio (a job, an agent, another window) writes
 * it: `before` is the state a read started from, `cur` the state after the local edits, `read` the answer of that read.
 * A value left as `before` takes the server's newer `read`; a value changed locally is kept. Arrays of objects with an
 * `id` (or a take's `n`) are merged element by element, so a job's new take, block or transcript line and a local edit
 * both survive; an element dropped locally stays dropped. Primitives changed on both sides are local.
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

function mergeValue(before: unknown, cur: unknown, read: unknown): unknown {
  // nothing local changed since the read started: the server's value is the newer one
  if (same(cur, before)) return read;
  if (same(cur, read)) return cur;
  if (Array.isArray(cur) && Array.isArray(read) && Array.isArray(before)) {
    const old = indexByIdentity(before);
    const local = indexByIdentity(cur);
    const server = indexByIdentity(read);
    if (old && local && server) {
      const out: unknown[] = [];
      for (const item of read) {
        const key = keyOf(item);
        if (!key) return cur;
        const localItem = local.get(key);
        if (localItem === undefined) {
          // known before but gone locally: the person removed it; not known before: the server's addition
          if (!old.has(key)) out.push(item);
          continue;
        }
        if (!old.has(key)) {
          out.push(item); // new on the server and not known locally: the job's, take it
          continue;
        }
        out.push(mergeValue(old.get(key), localItem, item));
      }
      // a local addition the server has not seen is kept after the server's elements
      for (const [key, item] of local) if (!old.has(key) && !server.has(key)) out.push(item);
      return out;
    }
    return cur;
  }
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
