import { useCallback, useEffect, useRef, useState } from "react";
import i18n from "./i18n";
import { ApiError } from "./api";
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
  put: (pid: string, project: T) => Promise<T>;
  /** What of the saved answer the window takes while newer local edits wait to be saved. */
  keep: (cur: T, saved: T) => T;
  /** A copy an edit may change: cheap for a book of thousands of blocks, and not touching the last undo snapshot. */
  clone?: (project: T) => T;
  /** The window's edits put on top of an answer another author saved meanwhile (a job voiced a block, an agent edited
   * one): what this window did not change comes from the server. */
  rebase?: (base: T, local: T, server: T) => T;
};

const SPEECH: Doc<SpeechProject> = {
  get: speechApi.get,
  put: speechApi.put,
  keep: (cur, saved) => ({ ...cur, status: saved.status }),
  clone: cloneProject,
  rebase: (base, local, server) => rebaseProject(base, local, server),
};
const LISTEN: Doc<ListenProject> = { get: listenApi.get, put: listenApi.put, keep: (cur) => cur };

/**
 * One speech project in the window: read, edited locally, saved after a short pause (a PUT with the revision the
 * window knows), undone and redone, and read again whenever a job, an agent or another window saved it.
 */
export function useSpeechProject(pid: string) {
  return useEditedProject(pid, SPEECH);
}

/** Saves the window's copy on top of the answer the server holds now: a job that voiced a block meanwhile is not lost
 * and the edits made during the voicing are not refused. Three tries, each merging onto a fresh answer. */
async function rebaseAndSave<T>(doc: Doc<T>, pid: string, base: T, local: T): Promise<T> {
  const rebase = doc.rebase;
  if (!rebase) throw new Error("no rebase for this project kind");
  let conflict: unknown = null;
  for (let attempt = 0; attempt < 3; attempt++) {
    const server = await doc.get(pid);
    try {
      return await doc.put(pid, rebase(base, local, server));
    } catch (e) {
      if (!(e instanceof ApiError && e.code === "project_changed")) throw e;
      conflict = e;
    }
  }
  throw conflict instanceof Error ? conflict : new Error("project changed");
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
  /** What the server holds as far as this window knows: the base of the next merge. */
  const lastSaved = useRef<T | null>(null);
  /** The end of the save chain: a save runs only after every save asked for before it has settled. */
  const tail = useRef<Promise<void>>(Promise.resolve());
  /** A save is waiting for the chain to reach it; a burst of flushes waits for that one instead of writing again. */
  const queued = useRef(false);
  /** Whether the save on a way is running: a notice that arrives then is read once the chain drains. */
  const inFlight = useRef(false);
  /** A recovery read the server and then failed: the next save must read and merge again, never PUT the kept copy. */
  const recoverNext = useRef(false);
  /** A change notice that arrived while this window's save was in flight: the project is read again after it. */
  const noticeWhileSaving = useRef(false);
  const timer = useRef<number | null>(null);
  /** Edits made in the window: a read whose answer comes back after one must not replace it. */
  const edits = useRef(0);
  /** Queues the next save: a merge that met keystrokes made meanwhile saves their result once more. */
  const saveAfter = useRef<() => void>(() => {});
  const [history, setHistory] = useState({ undo: 0, redo: 0 });
  const counted = () => setHistory({ undo: past.current.length, redo: future.current.length });
  // Answers the project it read: a caller that needs it after an awaited job can wait for the read. Typing that arrives
  // while the answer is on its way is not replaced by it — the read would drop the keystrokes and the autosave then
  // write the older text back; the window keeps its copy and the next save merges it onto the answer.
  const load = useCallback(() => {
    const at = edits.current;
    return doc.get(pid).then(
      (p) => {
        if (edits.current !== at && latest.current) {
          // The answer was read but not installed, and reading it still moved the revision `api.ts` remembers. A plain PUT
          // of the kept copy would now be accepted over the takes this answer carries, so the next save reads and merges.
          recoverNext.current = true;
          return latest.current;
        }
        latest.current = p; lastSaved.current = p; setProject(p); setError(null); return p;
      },
      (e: unknown) => { setError(errorText(e)); },
    );
  }, [pid, doc]);
  useEffect(() => { past.current = []; future.current = []; load(); }, [load]);
  useEffect(() => () => { past.current = []; future.current = []; }, []);

  const doSave = useCallback(async () => {
    const p = latest.current;
    if (!p) return;
    inFlight.current = true;
    setSaving(true);
    let failed = false;
    try {
      if (!recoverNext.current) {
        try {
          const saved = await doc.put(pid, p);
          lastSaved.current = saved;
          if (latest.current === p) { latest.current = saved; setProject(saved); }
          else setProject((cur) => (cur ? doc.keep(cur, saved) : cur));
          setError(null);
          return;
        } catch (e) {
          if (!(e instanceof ApiError && e.code === "project_changed")) throw e;
        }
      }
      // A document with no merge of its own (a Listening project) cannot resolve a conflict by rebasing: read the answer
      // the server holds now and take it as the working copy, so the next save writes normally instead of asking for a
      // merge that does not exist for this kind. Edits that do not reach the server before it are the price of that.
      if (!doc.rebase) {
        recoverNext.current = false;
        lastSaved.current = null;
        await load();
        setError(i18n.t("speech.changedElsewhere"));
        return;
      }
      // A job or another author saved meanwhile: the edits made during the voicing go on top of that answer. The base is
      // the last answer this window knew, the one every local edit grew from. After a failed recovery it is the last
      // answer the merge itself saved: the server moved past it, so a plain PUT of the kept copy would be accepted and
      // overwrite the takes saved meanwhile — while that flag stands, the save reads and merges first.
      let compared = lastSaved.current ?? p;
      let last: T | null = null;
      try {
        let merged: T | null = null;
        for (let attempt = 0; attempt < 3 && !merged; attempt++) {
          const local = latest.current ?? p;
          last = await rebaseAndSave(doc, pid, compared, local);
          if (latest.current === local) merged = last;
          // The next pass compares against the copy this one already saved: a field changed back reads as a change
          // again, not as untouched, so a reversion is not overwritten with the previous pass's value.
          else compared = local;
        }
        recoverNext.current = false;
        if (merged) {
          lastSaved.current = merged;
          latest.current = merged;
          setProject(merged);
          setError(null);
        } else if (last) {
          // A keystroke landed after every answer read: the working copy goes on top of the answer the server now
          // holds, and the next save writes that, not the copy that lost the job's takes.
          const onTop = doc.rebase ? doc.rebase(compared, latest.current ?? p, last) : latest.current ?? p;
          lastSaved.current = last;
          latest.current = onTop;
          setProject(onTop);
          setError(null);
          saveAfter.current();
        }
      } catch (e: unknown) {
        // The window's work is not on the server: keep the working copy and say why the merge failed instead of
        // reloading over it, which would drop the edits and the cause with them. An answer the merge already saved is
        // the base the next attempt compares against, and the kept copy is first put on that answer exactly as the
        // completed path does: the next merge then compares snapshots that grew from one another, so a take the server
        // saved meanwhile is not read as a local reversion.
        failed = true;
        if (last) {
          if (doc.rebase) {
            const onTop = doc.rebase(compared, latest.current ?? p, last);
            latest.current = onTop;
            setProject(onTop);
          }
          lastSaved.current = last;
        }
        recoverNext.current = true;
        setError(`${i18n.t("speech.changedElsewhere")}: ${errorText(e)}`);
      }
    } catch (e) {
      failed = true;
      setError(errorText(e));
    } finally {
      inFlight.current = false;
      setSaving(false);
      // A queued save makes the same read-and-merge itself: reloading now would drop the working copy it is to write.
      if (!queued.current && !failed && noticeWhileSaving.current) {
        noticeWhileSaving.current = false;
        if (!timer.current) void load();
      }
    }
  }, [pid, load, doc]);

  /** Saves the working copy after every save asked for before it: an awaited flush covers the whole chain, so the
   * server-side step that follows it reads a project with the window's edits on disk. A burst of flushes collapses into
   * the save already waiting, which takes the newest working copy when it starts. */
  const save = useCallback(() => {
    if (timer.current) { window.clearTimeout(timer.current); timer.current = null; }
    if (queued.current) return tail.current;
    queued.current = true;
    const run = tail.current.then(() => { queued.current = false; return doSave(); });
    tail.current = run.catch(() => {});
    return run;
  }, [doSave]);

  const schedule = useCallback(() => {
    if (timer.current) window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => { void save(); }, SAVE_DELAY);
  }, [save]);
  useEffect(() => { saveAfter.current = schedule; }, [schedule]);
  useEffect(() => () => { if (timer.current) { window.clearTimeout(timer.current); void save(); } }, [save]);

  const edit = useCallback((change: (p: T) => T) => {
    const cur = latest.current;
    if (!cur) return;
    // Typing is one undo step: while a save of the same burst is pending, its snapshot stays the step to go back to;
    // a full copy of the project is only taken then, not on every keystroke.
    if (timer.current === null) {
      past.current = [...past.current, structuredClone(cur)].slice(-HISTORY);
      future.current = [];
    }
    const next = change(doc.clone ? doc.clone(cur) : structuredClone(cur));
    edits.current += 1;
    latest.current = next;
    setProject(next);
    counted();
    schedule();
  }, [schedule, doc]);

  const step = useCallback((from: React.MutableRefObject<T[]>, to: React.MutableRefObject<T[]>) => {
    const cur = latest.current;
    const target = from.current[from.current.length - 1];
    if (!cur || !target) return;
    from.current = from.current.slice(0, -1);
    to.current = [...to.current, structuredClone(cur)].slice(-HISTORY);
    edits.current += 1;
    latest.current = target;
    setProject(target);
    counted();
    void save();
  }, [save]);
  const undo = useCallback(() => step(past, future), [step]);
  const redo = useCallback(() => step(future, past), [step]);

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
    // A change by another author makes the old snapshots wrong however the read is timed: Undo must not put a copy from
    // before their save on top of the newer answer, so the history goes even when the read waits for the save chain.
    if (!isMine(n)) { past.current = []; future.current = []; counted(); }
    // A queued or running save reads the newer answer when it conflicts; a save already on its way has sent its copy,
    // so the notice would be lost and its older answer installed — read again once the chain is done.
    if (inFlight.current || queued.current) {
      noticeWhileSaving.current = true;
      return;
    }
    if (timer.current) return;
    // Work kept from a failed recovery is unsaved: a read now would replace it with the server's copy. The next save
    // reads and merges (recoverNext), so the notice only asks for that retry instead of a reload.
    if (recoverNext.current) { schedule(); return; }
    load();
  });

  return { project, error, saving, edit, undo, redo, canUndo: history.undo > 0, canRedo: history.redo > 0, reload: load, flush: save, pending: () => timer.current !== null || queued.current || inFlight.current };
}
