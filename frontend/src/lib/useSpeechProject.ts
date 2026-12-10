import { useCallback, useEffect, useRef, useState } from "react";
import i18n from "./i18n";
import { ApiError, projectRev } from "./api";
import { speechApi, type SpeechProject } from "./speech";
import { cloneProject } from "./blockEdits";
import { rebaseProject } from "./projectMerge";
import { listenApi, type ListenProject } from "./listen";
import { PROJECT_CHANGED, isMine, useChanged } from "./mcpBridge";
import { errorText } from "./voices";

const SAVE_DELAY = 500;
const HISTORY = 100;

type Doc<T> = {
  get: (pid: string) => Promise<T>;
  /** `base` is the revision the state was read at: the studio refuses the save when someone else saved after it. */
  put: (pid: string, project: T, base?: number) => Promise<T>;
  /** What of the saved answer the window takes while newer local edits wait to be saved. */
  keep: (cur: T, saved: T) => T;
  /** A copy an edit may change: cheap for a book of thousands of blocks. */
  clone?: (project: T) => T;
  /** The window's edits put on top of an answer another author saved meanwhile (a job voiced a block): what this
   * window did not change comes from the server. */
  rebase?: (base: T, local: T, server: T) => T;
  /** The server's own changes carried into a locally edited state whose read was not taken: `before` is the state the read
   * started from, `cur` the edited state, `read` the answer. */
  merge: (before: T, cur: T, read: T) => T;
};

const SPEECH: Doc<SpeechProject> = { get: speechApi.get, put: speechApi.put, keep: (cur, saved) => ({ ...cur, status: saved.status }), merge: mergeRead, clone: cloneProject, rebase: (base, local, server) => rebaseProject(base, local, server) };
const LISTEN: Doc<ListenProject> = { get: listenApi.get, put: listenApi.put, keep: (cur) => cur, merge: mergeRead };

/**
 * One speech project in the window: read, edited locally, saved after a short pause (a PUT with the revision the
 * window knows), undone and redone, and read again whenever a job, an agent or another window saved it.
 */
export function useSpeechProject(pid: string) {
  return useEditedProject(pid, SPEECH);
}

/** The same for a Listening project. */
export function useListenProject(pid: string) {
  return useEditedProject(pid, LISTEN);
}

function useEditedProject<T>(pid: string, doc: Doc<T>) {
  const [project, setProject] = useState<T | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const past = useRef<T[]>([]);
  const future = useRef<T[]>([]);
  const latest = useRef<T | null>(null);
  /** What the server holds as far as this window knows: the base of the merge a revision conflict recovers with. */
  const lastSaved = useRef<T | null>(null);
  const timer = useRef<number | null>(null);
  /** The saves of this window, one after another; `flush` waits for the whole chain. */
  const pending = useRef<Promise<void>>(Promise.resolve());
  /** Saves queued or running: a background reload must not replace the state they are about to put. */
  const busy = useRef(0);
  /** A change notice that came while the saves were busy: the project is read again once the chain is done. */
  const missed = useRef(false);
  /**
   * The save generation: a revision conflict drops the saves still queued for a state the server no longer has, and a
   * whole-text replacement drops the ones queued for the old text.
   */
  const epoch = useRef(0);
  /** A save failed without the studio's answer: its state is still unsaved, so a read of the project must not replace
   * it and hide the failure; the deferred reload waits for a save that succeeds. */
  const failed = useRef(false);
  /** A recovery read the server or merged and then failed: the next save must read and merge again, never PUT the
   * kept copy whole over the takes the other author saved. */
  const recoverNext = useRef(false);
  /** The revision the local state was read at: a save names it, so a save the window has not read yet is refused, not
   * written over it. */
  const baseRev = useRef<number | undefined>(projectRev(pid));
  /** A read that a newer read, an install or a local edit has made obsolete: its answer is not installed. */
  const read = useRef(0);
  /** The failure the last save chain ended with, for an action that must not go on after a failed save. */
  const failure = useRef<string | null>(null);
  /** A whole-document request in flight (a text replaced as a whole): a save queued while it is on its way waits for its
   * answer, and the install of the answer drops it - it carries the state that request replaced. */
  const replacing = useRef<Promise<void> | null>(null);
  /** Edits made while a whole-document request is in flight: they are not about the text it replaces, so they are applied
   * to its answer instead of being dropped with the old state. */
  const deferred = useRef<((p: T) => T)[]>([]);
  const replaying = useRef(false);
  const [history, setHistory] = useState({ undo: 0, redo: 0 });
  const counted = () => setHistory({ undo: past.current.length, redo: future.current.length });

  const load = useCallback(() => {
    const at = epoch.current;
    const seen = latest.current;
    const started = ++read.current;
    doc.get(pid).then(
      (p) => {
        // a replacement or a newer read has answered since this one started: its project is the one to keep
        if (at !== epoch.current || started !== read.current) return;
        // an edit made while the read was on its way is newer than the read, but the read may carry this window's own
        // job's result (a take, a rewritten chapter, a transcript): merge it into the edited state rather than dropping
        // it, or the next save (accepted over the job's, same window) would write the old result back
        if (latest.current !== seen) {
          if (latest.current) {
            const merged = seen ? doc.merge(seen, latest.current, p) : latest.current;
            latest.current = merged;
            lastSaved.current = p;
            setProject(merged);
            // the response carries the revision the merged document is now based on, so the next edit's save is taken;
            // the older undo/redo snapshots do not contain the server's part and would bring the old document back
            baseRev.current = projectRev(pid);
            past.current = [];
            future.current = [];
            counted();
          }
          return;
        }
        latest.current = p;
        lastSaved.current = p;
        setProject(p);
        setError(null);
        baseRev.current = projectRev(pid);
      },
      (e: unknown) => { if (at === epoch.current && started === read.current) setError(errorText(e)); },
    );
  }, [pid, doc]);
  useEffect(() => { past.current = []; future.current = []; load(); }, [load]);
  useEffect(() => () => { past.current = []; future.current = []; }, []);

  const save = useCallback((): Promise<void> => {
    if (timer.current) { window.clearTimeout(timer.current); timer.current = null; }
    // Правка, ради которой зовут save, снимается сейчас: пока сохранение ждёт очереди, фоновое перечитывание не
    // должно подменить latest.current более старым снимком и увести в PUT не ту правку.
    const snapshot = latest.current;
    const generation = epoch.current;
    busy.current += 1;
    // Сохранения этого окна идут по одному: следующее начинается, когда ответило предыдущее. Flush ждёт всю очередь,
    // поэтому замена текста не может обогнать уже начатое сохранение и быть им перезаписанной.
    const queued = pending.current.then(async () => {
      try {
      /**
       * Saves the window's edits on top of the answer another author saved meanwhile: the server is read, the local state
       * is rebased over it and written again, three tries at most. Typing that went on during the recovery is rebased once
       * more over the saved answer, so no keystroke is lost either; the next save of it is scheduled then. Answers false
       * when recovery cannot be done or keeps losing the race, and the caller falls back to rereading the project.
       */
      const recover = async (): Promise<"saved" | "keep" | "drop"> => {
        const rebase = doc.rebase;
        const base0 = lastSaved.current;
        if (!rebase || !base0) return "drop";
        for (let attempt = 0; attempt < 3; attempt++) {
          const local0 = latest.current;
          if (!local0) return "drop";
          let server: T;
          try {
            server = await doc.get(pid);
          } catch {
            break;
          }
          const merged = rebase(base0, local0, server);
          try {
            const saved = await doc.put(pid, merged);
            epoch.current += 1;
            lastSaved.current = saved;
            const cur = latest.current;
            const final = cur && cur !== local0 ? rebase(local0, cur, saved) : saved;
            latest.current = final;
            setProject(final);
            baseRev.current = projectRev(pid);
            past.current = [];
            future.current = [];
            counted();
            failed.current = false;
            failure.current = null;
            setError(null);
            // Typing that went on during the recovery is unsaved: it does not wait out the typing pause, the merge
            // itself is already saved, so the chain continues at once.
            if (final !== saved) void save();
            return "saved";
          } catch (e2) {
            if (!(e2 instanceof ApiError && e2.code === "project_changed")) break;
          }
        }
        // The merge could not be written: the edits stay in the copy the window shows, and the next save reads the
        // server and merges again instead of writing the copy whole over what the other author saved.
        recoverNext.current = true;
        failed.current = true;
        failure.current = i18n.t("speech.changedElsewhere");
        setError(failure.current);
        return "keep";
      };
        // a whole-text request in flight answers with the project that replaces this snapshot: wait for it, and let the
        // generation below drop the save if its answer was installed
        const request = replacing.current;
        if (request) await request;
        // a conflict or a replacement since this save was queued: its snapshot is a state the server no longer has, and
        // the read that followed the conflict has put the new revision in the window's cache: sending it would overwrite
        // the very save it lost to.
        if (generation !== epoch.current) return;
        if (!snapshot) return;
        // A recovery that could not write retries before any plain save: the copy it kept must never be PUT whole,
        // or it would overwrite the takes the other author saved. A recovery that cannot merge at all falls through
        // to the plain save, as before the merge existed.
        if (recoverNext.current) {
          recoverNext.current = false;
          if ((await recover()) !== "drop") return;
        }
        // the revision is read when the save starts: an earlier save of this chain may have raised it since the snapshot
        const base = baseRev.current;
        setSaving(true);
        try {
          const saved = await doc.put(pid, snapshot, base);
          lastSaved.current = saved;
          recoverNext.current = false;
          if (latest.current === snapshot) { latest.current = saved; setProject(saved); }
          else setProject((cur) => (cur ? doc.keep(cur, saved) : cur));
          baseRev.current = projectRev(pid);
          failed.current = false;
          failure.current = null;
          setError(null);
        } catch (e) {
          if (e instanceof ApiError && e.code === "project_changed") {
            // A voicing job (or an agent, another window) saved after the revision this state was read at: the edits
            // are not dropped — they are rebased onto what the server holds now and saved again, the saves queued for
            // the state before the merge dropping out with the generation bump.
            const outcome = await recover();
            if (outcome === "drop") {
              epoch.current += 1;
              failed.current = false;
              failure.current = i18n.t("speech.changedElsewhere");
              setError(failure.current);
              load();
            }
          } else {
            failed.current = true;
            failure.current = errorText(e);
            setError(failure.current);
          }
        } finally { setSaving(false); }
      } finally {
        busy.current -= 1;
        if (busy.current === 0 && missed.current && timer.current === null && !failed.current) {
          missed.current = false;
          load();
        }
      }
    });
    pending.current = queued;
    return queued;
  }, [pid, load, doc]);

  /** Save what waits now and wait for the chain; a failed save rejects with its cause, so an action that destroys state
   * does not go on over an unsaved project (the failure is shown in the editor as well). */
  const flushStrict = useCallback(async (): Promise<void> => {
    await save();
    if (failure.current) throw new Error(failure.current);
  }, [save]);

  /** Wait for every save of this window, starting the one the pause has not started yet: no save of the old state may be
   * in flight when that state is replaced. A save can chain on the one being waited for while it is in flight (an edit
   * whose pause runs out), and an edit made while the last save runs can start a new timer without touching the queue:
   * the drain goes on until neither is left. */
  const settle = useCallback(async (): Promise<void> => {
    // a failed save left an unsaved snapshot: a new attempt saves it again instead of replaying the cached failure
    if (failure.current) await save();
    for (;;) {
      if (timer.current) {
        await save();
      } else {
        const waited = pending.current;
        await waited;
        if (waited === pending.current && !timer.current) break;
      }
    }
    if (failure.current) throw new Error(failure.current);
  }, [save]);

  const schedule = useCallback(() => {
    if (timer.current) window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => { void save(); }, SAVE_DELAY);
  }, [save]);
  useEffect(() => () => { if (timer.current) { window.clearTimeout(timer.current); void save(); } }, [save]);

  const edit = useCallback((change: (p: T) => T) => {
    const cur = latest.current;
    if (!cur) return;
    // `baseRev` stays at the revision of the project actually installed here: a read this edit did not take must not
    // hand the save the revision of a state the edit has not seen
    // Typing is one undo step: while a save of the same burst is pending, its snapshot stays the step to go back to;
    // a full copy of the project is only taken then, not on every keystroke.
    if (timer.current === null) {
      past.current = [...past.current, structuredClone(cur)].slice(-HISTORY);
      future.current = [];
    }
    const next = change(doc.clone ? doc.clone(cur) : structuredClone(cur));
    latest.current = next;
    setProject(next);
    counted();
    schedule();
    // the replacement's answer has not been made yet: this edit is not in it, so it is applied to the answer too
    if (replacing.current && !replaying.current) deferred.current.push(change);
  }, [schedule, doc]);

  const step = useCallback((from: React.MutableRefObject<T[]>, to: React.MutableRefObject<T[]>) => {
    const cur = latest.current;
    const target = from.current[from.current.length - 1];
    if (!cur || !target) return;
    from.current = from.current.slice(0, -1);
    to.current = [...to.current, structuredClone(cur)].slice(-HISTORY);
    latest.current = target;
    setProject(target);
    counted();
    void save();
  }, [save]);
  const undo = useCallback(() => step(past, future), [step]);
  const redo = useCallback(() => step(future, past), [step]);
  /** The project was replaced as a whole: the old snapshots would bring the removed chapters back through Undo/Redo. */
  const clearHistory = useCallback(() => {
    past.current = [];
    future.current = [];
    setHistory({ undo: 0, redo: 0 });
  }, []);
  /** The server answered with the project as it stands now (a whole-text replacement): install it, so the old chapters
   * cannot be edited and saved back while a read of the new ones is pending, and drop the saves of the old text. */
  const install = useCallback((fresh: T) => {
    epoch.current += 1;
    failed.current = false;
    failure.current = null;
    clearHistory();
    latest.current = fresh;
    lastSaved.current = fresh;
    setProject(fresh);
    setError(null);
    baseRev.current = projectRev(pid);
  }, [pid, clearHistory]);

  /** Replace the whole document (a project's text): what waits is saved first, so no save of the replaced state is left
   * running, and the saves queued while the request is on its way wait for its answer and are dropped by the install -
   * otherwise one of them would write the replaced text back after it. The edits made meanwhile are applied to the
   * answer, which the studio made before it saw them. */
  const replace = useCallback(async (request: () => Promise<T>): Promise<T> => {
    await settle();
    let release!: () => void;
    replacing.current = new Promise<void>((resolve) => { release = resolve; });
    try {
      const fresh = await request();
      const made = deferred.current;
      deferred.current = [];
      install(fresh);
      // an edit made during the request (a cast assigned, a stress pass finished) came after the project the studio read
      // for its answer: applying it to the answer keeps it, while an edit of the replaced text finds nothing to change
      if (made.length) {
        replaying.current = true;
        try {
          edit((project) => made.reduce((project, change) => change(project), project));
        } finally {
          replaying.current = false;
        }
      }
      return fresh;
    } catch (e) {
      // the request made nothing: the edits are in the current state, and the saves waiting for it will write them
      deferred.current = [];
      throw e;
    } finally {
      replacing.current = null;
      release();
    }
  }, [settle, install, edit]);

  useChanged(PROJECT_CHANGED, (n) => {
    if (n.pid !== pid) return;
    if (n.deleted) {
      if (timer.current) { window.clearTimeout(timer.current); timer.current = null; }
      latest.current = null;
      setProject(null);
      setError(i18n.t("speech.projectGone"));
      return;
    }
    if (isMine(n) && !n.job) return;
    // the project was changed by an agent or another window: the old snapshots would undo their change too — before the
    // deferred reload below, which is why they are dropped here and not after it
    if (!isMine(n)) { past.current = []; future.current = []; counted(); }
    // Пока сохранения ждут очереди или идут, их снимки новее прочитанного с сервера: перечитывание откладывается до
    // конца цепочки, иначе оно подменит ещё не сохранённую правку. Правка, чьё сохранение не удалось, — тоже: пока
    // удачное сохранение не сменит её, чтение стёрло бы её и спрятало причину отказа.
    // Work kept from a failed recovery is unsaved: a read now would replace it with the server's copy. The next
    // save reads and merges again instead, so the notice asks for that retry rather than a reload. It goes before
    // the busy check: the recovery failure itself is what keeps the failed flag up here.
    if (recoverNext.current && timer.current === null && busy.current === 0) { void save(); return; }
    if (timer.current || busy.current > 0 || failed.current) { missed.current = true; return; }
    load();
  });

  return { project, error, saving, edit, undo, redo, canUndo: history.undo > 0, canRedo: history.redo > 0, reload: load, clearHistory, install, replace, flush: save, flushStrict };
}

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
function mergeRead<T>(before: T, cur: T, read: T): T {
  const context: MergeContext = { before: byId(before), read: byId(read), destination: blockDestination(before, cur, read) };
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

/** Where each block belongs after resolving both moves: the server's move is the newer, then the person's. */
function blockDestination(before: unknown, cur: unknown, read: unknown): Map<string, string> {
  const was = chaptersOf(before);
  const now = chaptersOf(cur);
  const served = chaptersOf(read);
  const out = new Map<string, string>();
  for (const block of new Set([...was.keys(), ...now.keys(), ...served.keys()])) {
    const here = was.get(block);
    const local = now.get(block);
    const server = served.get(block);
    const destination = server !== undefined && server !== here ? server : local !== undefined && local !== here ? local : server ?? local ?? here;
    if (destination !== undefined) out.set(block, destination);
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
  const common = new Set(before.filter((key) => cur.includes(key)));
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
    const localItem = local.get(key);
    if (localItem === undefined) return undefined;
    const id = idOf(localItem);
    // a block the person moved to another chapter is gone from this array but still itself in the document: merge it with
    // its own before/read image wherever the server has it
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
  // additions only the server made go after the read element they follow
  for (const item of read) {
    const key = keyOf(item);
    if (!key || old.has(key) || local.has(key) || out.some((present) => keyOf(present) === key)) continue;
    if (!belongsHere(idOf(item))) continue;
    out.splice(afterNeighbour(read, item) + 1, 0, item);
  }
  return out;
}

type MergeContext = { before: Map<string, unknown>; read: Map<string, unknown>; destination: Map<string, string> };

function mergeValue(before: unknown, cur: unknown, read: unknown, context: MergeContext, owner?: string): unknown {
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
  if (Array.isArray(cur) && Array.isArray(read) && (before === undefined || Array.isArray(before))) {
    return mergeArray((before ?? []) as readonly unknown[], cur, read, context, owner);
  }
  if (objectLike(cur) && objectLike(read) && (before === undefined || objectLike(before))) {
    const beforeRecord = (before ?? {}) as Record<string, unknown>;
    const out: Record<string, unknown> = { ...read };
    for (const key of new Set([...Object.keys(cur), ...Object.keys(read)])) {
      const oldValue = beforeRecord[key];
      const localValue = cur[key];
      if (same(localValue, oldValue)) out[key] = read[key];
      else if (same(localValue, read[key])) out[key] = localValue;
      else if (key in cur && !(key in read) && !(key in beforeRecord)) out[key] = localValue;
      // a chapter's blocks know their owner so a block both sides dragged is placed once
      else if (key === "blocks" && id) out[key] = mergeValue(oldValue, localValue, read[key], context, id);
      else out[key] = mergeValue(oldValue, localValue, read[key], context);
    }
    return out;
  }
  return cur;
}
