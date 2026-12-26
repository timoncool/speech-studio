import { useEffect, useMemo, useState } from "react";
import i18n from "./i18n";
import { ApiError, isObsoleteSnapshot, snapshotRev } from "./api";
import { speechApi, type SpeechProject } from "./speech";
import { cloneProject } from "./blockEdits";
import { planProjectMerge } from "./projectMerge";
import { readableProject, rejectedBeforeWrite, type ConflictChoice, type ProjectConflict } from "./saveRecovery";
import { listenApi, type ListenProject } from "./listen";
import { PROJECT_CHANGED, isMine, useChanged, type ChangeNotice } from "./mcpBridge";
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
  plan: (base: T, local: T, server: T) => { project: T; conflicts: string[] };
  readable?: (project: T) => boolean;
};

const SPEECH: Doc<SpeechProject> = {
  get: speechApi.get, put: speechApi.put, keep: (cur, saved) => ({ ...cur, status: saved.status }),
  plan: planProjectMerge, clone: cloneProject, readable: readableProject,
};
const LISTEN: Doc<ListenProject> = {
  get: listenApi.get, put: listenApi.put, keep: (cur) => cur,
  plan: (base, local, server) => ({ project: mergeRead(base, local, server), conflicts: [] }),
};

/**
 * One speech project in the window: read, edited locally, saved after a short pause (a PUT with the revision the
 * window knows), undone and redone, and read again whenever a job, an agent or another window saved it.
 */
export function useSpeechProject(pid: string) {
  const { recovery, editor } = useEditedProject(pid, SPEECH);
  return { ...editor, ...recovery };
}

/** The same for a Listening project. */
export function useListenProject(pid: string) {
  return useEditedProject(pid, LISTEN).editor;
}

function useEditedProject<T>(pid: string, doc: Doc<T>) {
  const [view, setView] = useState<EditorView<T> | null>(null);
  // A closing writer can finish its last debounce without sharing its queue or undo stack with the next pid.
  const editor = useMemo(() => createEditor(pid, doc, setView), [pid, doc]);
  useEffect(() => editor.mount(), [editor]);
  useChanged(PROJECT_CHANGED, editor.changed);
  const current = view?.pid === pid ? view : null;
  return {
    editor: {
      project: current ? current.project : null, error: current ? current.error : null,
      saving: !!current?.saving, canUndo: !!current?.canUndo, canRedo: !!current?.canRedo,
      ...editor.actions,
    },
    recovery: {
      diagnosticActivity: editor.diagnosticActivity,
      isDiagnosticCurrent: () => !!current && editor.isDiagnosticCurrent(current.project),
      conflict: current?.conflict ?? null,
      resolveConflict: (choice: ConflictChoice) => editor.resolveConflict(choice, current),
    },
  };
}

type EditorView<T> = {
  pid: string; project: T | null; error: string | null; saving: boolean; canUndo: boolean; canRedo: boolean;
  conflict: ProjectConflict | null;
};

function createEditor<T>(pid: string, doc: Doc<T>, publish: (view: EditorView<T>) => void) {
  let active = false;
  let latest: T | null = null;
  // Keep the original response: neither a clone nor another consumer's read owns this revision.
  let lastSaved: T | null = null;
  let baseRev: number | undefined;
  const past: T[] = [];
  const future: T[] = [];
  let timer: number | null = null;
  let pending: Promise<void> | null = null;
  let replacing = false;
  let conflict: ProjectConflict | null = null;
  let candidate: T | null = null;
  let error: string | null = null;
  let epoch = 0;
  let session = 0;
  let read = 0;
  let reading: Promise<T> | null = null;
  let missed = false;
  const listeners = new Set<() => void>();

  function isBusy() {
    return !active || missed || reading !== null || timer !== null || pending !== null
      || replacing || conflict !== null || error !== null || latest !== lastSaved;
  }

  const diagnosticActivity = {
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    read: () => ({ busy: isBusy() }),
    isBusy,
  };

  function isDiagnosticCurrent(project: T | null) {
    return !isBusy() && project !== null && project === lastSaved && baseRev !== undefined
      && snapshotRev(project) === baseRev && !isObsoleteSnapshot(project);
  }

  function notifyActivity() {
    for (const listener of listeners) listener();
  }

  function show() {
    notifyActivity();
    const locked = !!conflict || replacing;
    if (active) publish({ pid, project: latest, error, conflict, saving: pending !== null,
      canUndo: !locked && !!past.length, canRedo: !locked && !!future.length });
  }

  function clearHistory() {
    past.length = future.length = 0;
    show();
  }

  function cancelTimer() {
    if (timer !== null) window.clearTimeout(timer);
    timer = null;
  }

  function invalidateRead() {
    read++;
    reading = null;
  }

  function stale(answer: T) {
    return (doc.readable && !doc.readable(answer)) || isObsoleteSnapshot(answer)
      || (baseRev !== undefined && snapshotRev(answer) === undefined);
  }

  function accept(answer: T, current: T) {
    baseRev = snapshotRev(answer);
    lastSaved = answer;
    latest = current;
    error = null;
  }

  function load(retryObsolete = true) {
    if (!active || conflict) return;
    missed = true;
    notifyActivity();
    if (pending || replacing || latest !== lastSaved) return;
    const started = ++read;
    const before = latest;
    reading = doc.get(pid);
    reading.then(
      answer => {
        if (started !== read) return;
        reading = null;
        if (stale(answer)) {
          if (retryObsolete) {
            load(false);
            return;
          }
          error = i18n.t("speech.changedElsewhere");
          show();
          return;
        }
        let current = answer;
        if (before && latest && latest !== before) {
          const plan = doc.plan(before, latest, answer);
          if (plan.conflicts.length) {
            hold("merge", answer, plan.conflicts);
            return;
          }
          current = plan.project;
        }
        accept(answer, current);
        missed = false;
        clearHistory();
      },
      problem => {
        if (started !== read) return;
        reading = null;
        error = errorText(problem);
        show();
      },
    );
  }

  function hold(kind: ProjectConflict["kind"], server: T | null, conflicts: string[], busy = false) {
    cancelTimer();
    invalidateRead();
    candidate = server;
    const verified = server !== null && snapshotRev(server) !== undefined && !stale(server);
    conflict = {
      kind, busy, canUseServer: verified,
      canKeepLocal: verified && !conflicts.some(path => path.startsWith("invalid:")),
    };
    error = i18n.t(kind === "unknownWrite" ? "speech.conflictUnknownWrite" : "speech.conflictMerge");
    show();
  }

  async function readConflict(kind: ProjectConflict["kind"]) {
    hold(kind, null, [], true);
    const started = read;
    try {
      const server = await doc.get(pid);
      const rev = snapshotRev(server);
      if (!active || started !== read || !latest || !lastSaved || rev === undefined || stale(server)) {
        throw new Error(i18n.t("speech.changedElsewhere"));
      }
      const plan = doc.plan(lastSaved, latest, server);
      if (kind === "unknownWrite" && rev === baseRev && snapshotRev(lastSaved) === rev
          && same(lastSaved, server) && !plan.conflicts.length) {
        candidate = null;
        conflict = null;
        missed = false;
        accept(server, latest === lastSaved ? server : latest);
        show();
        return;
      }
      hold(kind, server, plan.conflicts);
    } catch (problem) {
      if (active && started === read && conflict) {
        conflict = { ...conflict, busy: false };
        error = errorText(problem);
        show();
      }
      throw problem;
    }
  }

  async function resolveConflict(choice: ConflictChoice, view: EditorView<T> | null): Promise<void> {
    if (!active || !conflict || conflict.busy || pending || !latest || !lastSaved
        || view?.conflict !== conflict || view.project !== latest) {
      throw new Error(i18n.t("speech.changedElsewhere"));
    }
    if (choice === "retry") return readConflict(conflict.kind);
    if (!candidate || !conflict.canUseServer || stale(candidate)) {
      hold(conflict.kind, null, []);
      throw new Error(i18n.t("speech.changedElsewhere"));
    }
    if (choice === "server") {
      const server = candidate;
      candidate = null;
      conflict = null;
      install(server);
      return;
    }
    const plan = doc.plan(lastSaved, latest, candidate);
    const base = snapshotRev(candidate);
    if (base === undefined || !conflict.canKeepLocal || plan.conflicts.some(path => path.startsWith("invalid:"))) {
      throw new Error(i18n.t("speech.changedElsewhere"));
    }
    conflict = { ...conflict, busy: true };
    await save({ body: plan.project, base, snapshot: latest, version: read });
    if (!active || conflict || error) throw new Error(error ?? i18n.t("speech.changedElsewhere"));
  }

  function save(decision?: { body: T; base: number; snapshot: T; version: number }): Promise<void> {
    cancelTimer();
    if (conflict && !decision) return Promise.resolve();
    if (pending) return pending;
    if (replacing || (!decision && latest === lastSaved)) return Promise.resolve();
    const queued = epoch;
    pending = Promise.resolve().then(async () => {
      let attempts = 0;
      let rejectedBase = false;
      try {
        while (queued === epoch && latest && lastSaved && (decision || (!conflict && latest !== lastSaved))) {
          cancelTimer();
          const generation = epoch;
          const connection = session;
          const merging = !!decision || missed || (baseRev !== undefined && snapshotRev(lastSaved) === undefined);
          let recoveryRead: number | undefined;
          let snapshot: T = latest;
          try {
            if (doc.readable && !doc.readable(snapshot)) {
              hold("merge", lastSaved, ["invalid:project"]);
              return;
            }
            let body: T = snapshot;
            let base = baseRev;
            if (decision) {
              if (!active || !candidate || stale(candidate) || decision.version !== read || decision.snapshot !== latest) {
                throw new Error(i18n.t("speech.changedElsewhere"));
              }
              body = decision.body;
              base = decision.base;
              missed = false;
            } else if (merging) {
              if (++attempts > 3) {
                error = i18n.t("speech.changedElsewhere");
                return;
              }
              // Take over an outstanding reload. Its callback must no longer install anything over this write.
              const request = reading ?? doc.get(pid);
              invalidateRead();
              recoveryRead = read;
              const server = await request;
              if (!active && recoveryRead !== read) return;
              if (generation !== epoch || recoveryRead !== read || stale(server)) continue;
              recoveryRead = undefined;
              snapshot = latest;
              cancelTimer();
              base = snapshotRev(server);
              const plan = doc.plan(lastSaved, snapshot, server);
              if (plan.conflicts.length) {
                hold("merge", server, plan.conflicts);
                return;
              }
              body = plan.project;
              missed = false;
            } else if (doc.readable) {
              const plan = doc.plan(lastSaved, snapshot, lastSaved);
              if (plan.conflicts.some(path => path.startsWith("invalid:"))) {
                hold("merge", lastSaved, plan.conflicts);
                return;
              }
            }
            const saved = await doc.put(pid, body, base);
            if (generation !== epoch) continue;
            if (!active && latest === snapshot) return;
            // Another reader can supersede an acknowledgement in the shared cache, but only a session
            // reset invalidates its own base. A previously signed copy must never become an unsigned PUT.
            if (connection !== session || (doc.readable && !doc.readable(saved))
                || (snapshotRev(saved) === undefined && (base !== undefined || isObsoleteSnapshot(saved)))) {
              if (decision) throw new Error(i18n.t("speech.changedElsewhere"));
              missed = true;
              continue;
            }
            if (decision) {
              decision = undefined;
              candidate = null;
              conflict = null;
            }
            let current: T = saved;
            if (latest !== snapshot) {
              if (merging) {
                const plan = doc.plan(snapshot, latest, saved);
                if (plan.conflicts.length) {
                  lastSaved = snapshot;
                  hold("merge", saved, plan.conflicts);
                  return;
                }
                current = plan.project;
              } else current = doc.keep(latest, saved);
            }
            accept(saved, current);
            rejectedBase = false;
            attempts = 0;
            if (merging) {
              cancelTimer();
              clearHistory();
            } else {
              show();
            }
          } catch (problem) {
            if (generation !== epoch || (recoveryRead !== undefined && recoveryRead !== read)) continue;
            if (!active && latest === snapshot) return;
            if (merging) missed = true;
            const collision = problem instanceof ApiError && ["project_changed", "http_409"].includes(problem.code) && !!doc.readable;
            if (decision && conflict) {
              if (collision && active) await readConflict("merge");
              else {
                hold(conflict.kind, null, []);
                error = errorText(problem);
              }
              return;
            }
            // A conflict invalidates the base of the entire queue, even when the failed text has been superseded.
            if (connection !== session || collision) {
              rejectedBase = collision;
              missed = true;
              continue;
            }
            if (rejectedBase && recoveryRead !== undefined) {
              hold("merge", null, []);
              error = errorText(problem);
              return;
            }
            if (latest === snapshot) {
              error = errorText(problem);
              return;
            }
          }
          // A timer that already fired, an undo, or a concurrent flush made the newer edit due immediately.
          if (timer !== null) return;
        }
      } finally {
        pending = null;
        show();
        if (missed && latest === lastSaved && !reading) load();
      }
    });
    show();
    return pending;
  }

  async function settle(): Promise<void> {
    if (!active || replacing || conflict) throw new Error(error ?? i18n.t("speech.changedElsewhere"));
    const generation = epoch;
    // Only entry retries an earlier failure. Subsequent passes must have new work, not just a failed draft.
    await save();
    while (active && !conflict && generation === epoch && (timer !== null || pending)) await save();
    if (!active || generation !== epoch || conflict || replacing) throw new Error(error ?? i18n.t("speech.changedElsewhere"));
    if (error !== null) throw new Error(error);
  }

  function edit(change: (p: T) => T) {
    if (!active || !latest) return;
    // One full history copy per typing burst, not per keystroke.
    if (timer === null && !conflict && !replacing) {
      past.push(structuredClone(latest));
      if (past.length > HISTORY) past.shift();
      future.length = 0;
    }
    latest = change(doc.clone ? doc.clone(latest) : structuredClone(latest));
    cancelTimer();
    if (conflict && candidate && lastSaved) {
      const plan = doc.plan(lastSaved, latest, candidate);
      hold(conflict.kind, candidate, plan.conflicts, conflict.busy);
      return;
    }
    if (!replacing && !conflict) timer = window.setTimeout(() => { void save(); }, SAVE_DELAY);
    show();
  }

  function step(from: T[], to: T[]) {
    if (!active || !latest || !from.length || replacing || conflict) return;
    to.push(structuredClone(latest));
    latest = from.pop()!;
    void save();
    show();
  }

  function install(fresh: T) {
    if (!active || conflict) return;
    if (stale(fresh)) {
      load();
      return;
    }
    epoch++;
    invalidateRead();
    cancelTimer();
    missed = false;
    accept(fresh, fresh);
    clearHistory();
  }

  async function replace(request: () => Promise<T>): Promise<T> {
    await settle();
    if (!active || replacing || conflict || !latest || latest !== lastSaved) throw new Error(i18n.t("speech.changedElsewhere"));
    const before = latest;
    const generation = ++epoch;
    const connection = session;
    invalidateRead();
    replacing = true;
    show();
    let uncertain = false;
    try {
      const fresh = await request();
      if (generation !== epoch || !active || connection !== session || stale(fresh)) {
        throw new Error(i18n.t("speech.changedElsewhere"));
      }
      // Merge the delta by identity. Replaying callbacks can allocate ids twice or target a different chapter.
      const plan = before === latest ? null : doc.plan(before, latest, fresh);
      if (plan?.conflicts.length) {
        hold("merge", fresh, plan.conflicts);
        throw new Error(i18n.t("speech.changedElsewhere"));
      }
      const refresh = missed;
      install(fresh);
      missed = refresh;
      if (plan) latest = plan.project;
      return fresh;
    } catch (problem) {
      if (doc.readable && active && generation === epoch && !conflict && !rejectedBeforeWrite(problem)) {
        uncertain = true;
        epoch++;
        await readConflict("unknownWrite");
      }
      throw problem;
    } finally {
      replacing = false;
      show();
      if (active && !conflict && !uncertain) {
        if (latest !== lastSaved) timer = window.setTimeout(() => { void save(); }, SAVE_DELAY);
        else if (missed && !pending) load();
      }
    }
  }

  function changed(notice: ChangeNotice) {
    const reconnect = notice.changed === "everything";
    if (!reconnect && notice.pid !== pid) return;
    if (notice.deleted) {
      epoch++;
      invalidateRead();
      cancelTimer();
      latest = lastSaved = null;
      candidate = null;
      conflict = null;
      baseRev = undefined;
      missed = false;
      error = i18n.t("speech.projectGone");
      clearHistory();
      return;
    }
    if (!reconnect && isMine(notice) && !notice.job) return;
    if (reconnect) session++;
    if (conflict) {
      missed = true;
      hold(conflict.kind, null, []);
      return;
    }
    invalidateRead();
    missed = true;
    clearHistory();
    if (latest === lastSaved) load();
    else if (reconnect && !pending && !replacing) void save();
  }

  function mount() {
    active = true;
    load();
    return () => {
      active = false;
      notifyActivity();
      invalidateRead();
      if (conflict || replacing) {
        epoch++;
        cancelTimer();
      } else if (timer !== null) void save();
    };
  }

  return {
    mount, changed, resolveConflict, diagnosticActivity, isDiagnosticCurrent,
    actions: {
      edit, undo: () => step(past, future), redo: () => step(future, past),
      reload: () => load(), clearHistory, install, replace, flush: () => save(), flushStrict: settle,
    },
  };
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
