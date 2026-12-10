import { useCallback, useEffect, useRef, useState } from "react";
import i18n from "./i18n";
import { ApiError, projectRev } from "./api";
import { speechApi, type SpeechProject } from "./speech";
import { listenApi, type ListenProject } from "./listen";
import { PROJECT_CHANGED, isMine, useChanged } from "./mcpBridge";
import { errorText } from "./voices";

const SAVE_DELAY = 500;
const HISTORY = 100;

type Saved<T> = { project: T; rev?: number };

type Doc<T> = {
  get: (pid: string) => Promise<Saved<T>>;
  /** `base` is the revision the state was read at: the studio refuses the save when someone else saved after it. */
  put: (pid: string, project: T, base?: number) => Promise<Saved<T>>;
  /** What of the saved answer the window takes while newer local edits wait to be saved. */
  keep: (cur: T, saved: T) => T;
};

const SPEECH: Doc<SpeechProject> = { get: speechApi.getWithRev, put: speechApi.putWithRev, keep: (cur, saved) => ({ ...cur, status: saved.status }) };
const LISTEN: Doc<ListenProject> = { get: listenApi.getWithRev, put: listenApi.putWithRev, keep: (cur) => cur };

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
  const timer = useRef<number | null>(null);
  /** A read that a newer read or a local edit has made obsolete: its answer is not installed. */
  const read = useRef(0);
  /** The revision the installed state was read at: a save names it, so a save the window has not read is refused. */
  const baseRev = useRef<number | undefined>(projectRev(pid));
  /** Saves of this window on their way: a read of the project must not replace the state they are about to put. */
  const busy = useRef(0);
  /** A read that came while a save was on its way: the project is read again once it ends. */
  const refreshMissed = useRef(false);
  /** The last save failed without the server's answer: its edit is still unsaved, so a read must not replace it. */
  const failed = useRef(false);
  /** Saves that succeeded: a read whose only competitor is a completed save is still wanted and runs again. */
  const savedSeq = useRef(0);
  /** The load, called again from its own answer when only a completed save invalidated the read. */
  const loadRef = useRef<() => void>(() => {});
  const [history, setHistory] = useState({ undo: 0, redo: 0 });
  const counted = () => setHistory({ undo: past.current.length, redo: future.current.length });

  const load = useCallback(() => {
    const started = ++read.current;
    const seen = latest.current;
    const savesAt = savedSeq.current;
    doc.get(pid).then(
      ({ project: p, rev }) => {
        // a save of this window is on its way: its answer is newer than this read, which would bring the state before it
        if (busy.current > 0) { refreshMissed.current = true; return; }
        if (started !== read.current) return;
        // a failed save's edit is still unsaved: a read of the server state would replace it and hide the failure
        if (failed.current) return;
        if (latest.current !== seen) {
          // a save completed while this read was on its way: the read is still wanted, so it runs once more
          if (savedSeq.current !== savesAt) {
            // a queued edit is newer than the completed save: keep the read deferred until that edit is saved (refresh
            // checks the pending edit and never replaces it)
            if (timer.current) { refreshMissed.current = true; return; }
            window.setTimeout(() => {
              // an edit can start waiting between this answer and the retry: the retry must not read over it
              if (busy.current || failed.current) return;
              if (timer.current) { refreshMissed.current = true; return; }
              loadRef.current();
            }, 0);
          }
          return;
        }
        latest.current = p;
        setProject(p);
        setError(null);
        baseRev.current = rev;
      },
      (e: unknown) => { if (started === read.current) setError(errorText(e)); },
    );
  }, [pid, doc]);
  useEffect(() => { loadRef.current = load; }, [load]);
  /** Read the project again for a change made behind this window (its dictionary changed the blocks' statuses): a status
   * refresh needs no save, and it waits while an edit's own save has not started, so it cannot replace that edit. */
  const refresh = useCallback(() => {
    if (timer.current || busy.current > 0 || failed.current) { refreshMissed.current = true; return; }
    load();
  }, [load]);
  useEffect(() => { past.current = []; future.current = []; load(); }, [load]);
  useEffect(() => () => { past.current = []; future.current = []; }, []);

  const save = useCallback(async () => {
    if (timer.current) { window.clearTimeout(timer.current); timer.current = null; }
    const p = latest.current;
    if (!p) return;
    busy.current += 1;
    setSaving(true);
    try {
      const { project: saved, rev } = await doc.put(pid, p, baseRev.current);
      // only the save of the newest snapshot proves the newest edit persisted: an older save's success must not clear a
      // newer edit's failure, or a read makes that unsaved edit look saved and replaces it
      if (latest.current === p) {
        latest.current = saved;
        setProject(saved);
        failed.current = false;
        setError(null);
      } else {
        setProject((cur) => (cur ? doc.keep(cur, saved) : cur));
      }
      // a read installed after this save started may already name a newer revision: the save's own answer cannot lower it
      if (rev !== undefined) baseRev.current = Math.max(baseRev.current ?? 0, rev);
      savedSeq.current += 1;
    } catch (e) {
      if (e instanceof ApiError && e.code === "project_changed") { failed.current = false; setError(i18n.t("speech.changedElsewhere")); load(); }
      else { failed.current = true; setError(errorText(e)); }
    } finally {
      setSaving(false);
      busy.current -= 1;
      // the read that came while this save was on its way is made now that the server has the save; a queued edit or a
      // failed save keeps it deferred
      if (busy.current === 0 && refreshMissed.current && !failed.current) { refreshMissed.current = false; refresh(); }
    }
  }, [pid, load, doc, refresh]);

  const schedule = useCallback(() => {
    if (timer.current) window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => { void save(); }, SAVE_DELAY);
  }, [save]);
  useEffect(() => () => { if (timer.current) { window.clearTimeout(timer.current); void save(); } }, [save]);

  const edit = useCallback((change: (p: T) => T) => {
    const cur = latest.current;
    if (!cur) return;
    const next = change(structuredClone(cur));
    past.current = [...past.current, cur].slice(-HISTORY);
    future.current = [];
    latest.current = next;
    setProject(next);
    counted();
    schedule();
  }, [schedule]);

  const step = useCallback((from: React.MutableRefObject<T[]>, to: React.MutableRefObject<T[]>) => {
    const cur = latest.current;
    const target = from.current[from.current.length - 1];
    if (!cur || !target) return;
    from.current = from.current.slice(0, -1);
    to.current = [...to.current, cur].slice(-HISTORY);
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
    if (timer.current) return;
    // the project was changed by an agent or another window: the old snapshots would undo their change too
    if (!isMine(n)) { past.current = []; future.current = []; counted(); }
    load();
  });

  return { project, error, saving, edit, undo, redo, canUndo: history.undo > 0, canRedo: history.redo > 0, reload: load, refresh, flush: save };
}






