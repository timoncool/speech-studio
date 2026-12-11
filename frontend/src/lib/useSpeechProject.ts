import { useCallback, useEffect, useRef, useState } from "react";
import i18n from "./i18n";
import { ApiError, projectRev } from "./api";
import { speechApi, type SpeechProject } from "./speech";
import { cloneProject } from "./blockEdits";
import { rebaseProject } from "./projectMerge";
import { listenApi, type ListenProject } from "./listen";
import { PROJECT_CHANGED, isMine, useChanged } from "./mcpBridge";
import { errorText } from "./voices";
import { mergeListenRead } from "./listen";

const SAVE_DELAY = 500;
const HISTORY = 100;

type Snapshot<T> = { project: T; rev?: number };

type Doc<T> = {
  get: (pid: string) => Promise<Snapshot<T>>;
  /** `base` is the revision the state was read at: the studio refuses the save when someone else saved after it. */
  put: (pid: string, project: T, base?: number) => Promise<Snapshot<T>>;
  clone?: (project: T) => T;
  /** What of the saved answer the window takes while newer local edits wait to be saved. */
  keep: (cur: T, saved: T) => T;
  /** The server's own changes carried into a locally edited state whose read was not taken: `before` is the state the read
   * started from, `cur` the edited state, `read` the answer. `conflict` is set when the two cannot be proven to describe
   * the same thing: the edited state is then kept and the conflict shown, never a silent mixture. `accept` is the studio's
   * state with the independent local edits kept, and `keep` the local state in a shape the studio accepts - the two ways
   * out of a conflict, offered only when they can be built. */
  merge: (before: T, cur: T, read: T) => { project: T; conflict?: string; accept?: T; keep?: T };
};

const SPEECH: Doc<SpeechProject> = { get: speechApi.getWithRev, put: speechApi.putWithRev, clone: cloneProject, keep: (cur, saved) => ({ ...cur, status: saved.status }), merge: (before, cur, read) => ({ project: rebaseProject(before, cur, read) }) };
const LISTEN: Doc<ListenProject> = {
  get: listenApi.getWithRev,
  put: listenApi.putWithRev,
  keep: (cur) => cur,
  merge: (before, cur, read) => {
    const merged = mergeListenRead(before, cur, read, i18n.t("listen.retranscribed"));
    return { project: merged.project, conflict: merged.conflict, accept: merged.accept, keep: merged.keep };
  },
};

/**
 * One speech project in the window: read, edited locally, saved after a short pause (a PUT with the revision the
 * window knows), undone and redone, and read again whenever a job, an agent or another window saved it.
 */
export function useSpeechProject(pid: string, onLocalChange?: (before: SpeechProject, after: SpeechProject) => void) {
  return useEditedProject(pid, SPEECH, onLocalChange);
}

/** The same for a Listening project. */
export function useListenProject(pid: string) {
  return useEditedProject(pid, LISTEN);
}

function useEditedProject<T>(pid: string, doc: Doc<T>, onLocalChange?: (before: T, after: T) => void) {
  const [project, setProject] = useState<T | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [saving, setSaving] = useState(false);
  const past = useRef<T[]>([]);
  const future = useRef<T[]>([]);
  const latest = useRef<T | null>(null);
  const timer = useRef<number | null>(null);
  /** The saves of this window, one after another; `flush` waits for the whole chain. */
  const pending = useRef<Promise<void>>(Promise.resolve());
  /** Saves queued or running: a background reload must not replace the state they are about to put. */
  const busy = useRef(0);
  /** A change notice that came while the saves were busy: the project is read again once the chain is done. */
  const missed = useRef(false);
  const manualReloadMissed = useRef(false);
  /** A foreign change notice received during a save: its read is still required after the write is acknowledged. */
  const externalMissed = useRef(false);
  /**
   * The save generation: a revision conflict drops the saves still queued for a state the server no longer has, and a
   * whole-text replacement drops the ones queued for the old text.
   */
  const epoch = useRef(0);
  /** A save failed without the studio's answer: its state is still unsaved, so a read of the project must not replace
   * it and hide the failure; the deferred reload waits for a save that succeeds. */
  const failed = useRef(false);
  /** The revision the local state was read at: a save names it, so a save the window has not read yet is refused, not
   * written over it. */
  const baseRev = useRef<number | undefined>(projectRev(pid));
  /** A read that a newer read, an install or a local edit has made obsolete: its answer is not installed. */
  const read = useRef(0);
  /** The failure the last save chain ended with, for an action that must not go on after a failed save. */
  const failure = useRef<string | null>(null);
  /** The newest queued save owns ordinary failures reported to the editor and strict flush. */
  const saveAttempt = useRef(0);
  /** The last state the server answered with: the base a read after a job of this window is merged against. */
  const lastSaved = useRef<T | null>(null);
  /** A job of this window saved while saves were queued: the queued snapshots are older than the job and must not be
   * written over it; the answer is merged into the edited state and saved instead. */
  const mergeMissed = useRef(false);
  /** Starts a save of the merged state; assigned once the save chain is defined (the read that starts it is defined before). */
  const persist = useRef<() => void>(() => {});
  /** A merged read is on its way or its state is not saved yet: notices must not fall through to a plain read. */
  const rebase = useRef(false);
  /** The merged read itself is on its way (not the save of its state): another notice makes it read again. */
  const rebaseReading = useRef(false);
  const rebaseRead = useRef<Promise<void> | null>(null);
  /** A rebase is needed and has no request of its own yet: a failed read leaves the dirty state for the next notice. */
  const rebaseWanted = useRef(false);
  /** The merged read, called again when another job saved while it was on its way. */
  const reloadRef = useRef<() => void>(() => {});
  /** The retry of a failed merged read: cancelled when the editor is gone, so it cannot save the old state afterwards. */
  const rebaseTimer = useRef<number | null>(null);
  /** A whole-document request in flight (a text replaced as a whole): a save queued while it is on its way waits for its
   * answer, and the install of the answer drops it - it carries the state that request replaced. */
  const replacing = useRef<Promise<void> | null>(null);
  /** Edits made while a whole-document request is in flight: they are not about the text it replaces, so they are applied
   * to its answer instead of being dropped with the old state. */
  const deferred = useRef<((p: T) => T)[]>([]);
  const replaying = useRef(false);
  /** The editor is gone: an outstanding read or retry must not install its state or save over a newer one. */
  const disposed = useRef(false);
  /** The editor is closing: its intentional final saves still run, reads do not. */
  const finalFlush = useRef(false);
  /** A merge could not prove the two states describe the same thing: the kept local state must not be saved over it. */
  const writeBlocked = useRef(false);
  /** A whole-document request failed without the studio's answer: it may have been applied, so no save of the state it
   * was meant to replace may run until a read tells which state the studio actually has. */
  const unknown = useRef(false);
  const [history, setHistory] = useState({ undo: 0, redo: 0 });
  /** A merge that could not prove the two states describe the same thing: what the conflict offers as its ways out. */
  const [conflict, setConflict] = useState<{ text: string; canKeep: boolean } | null>(null);
  const conflictAccept = useRef<T | null>(null);
  const conflictKeep = useRef<T | null>(null);
  const forgetConflict = useCallback(() => {
    conflictAccept.current = null;
    conflictKeep.current = null;
    setConflict(null);
  }, []);
  const counted = () => setHistory({ undo: past.current.length, redo: future.current.length });

  const load = useCallback(async () => {
    // StrictMode runs effect setups again after their cleanup: a load is always for a live editor
    disposed.current = false;
    // a conflict keeps the local state until the person chooses one of its ways out
    if (writeBlocked.current) { missed.current = true; return; }
    // A reload requested while a debounce or PUT is outstanding must follow that write; otherwise its older GET can
    // become the installed base while the queued PUT is still committing a different snapshot.
    if (timer.current !== null || busy.current > 0) { missed.current = true; return; }
    // an edit waits in a merged rebase: a plain read would install the disk state and drop it
    if (rebase.current || rebaseWanted.current) { missed.current = true; return; }
    const at = epoch.current;
    const seen = latest.current;
    const started = ++read.current;
    return doc.get(pid).then(
      ({ project: p, rev }) => {
        if (disposed.current) return;
        // a replacement or a newer read has answered since this one started: its project is the one to keep
        if (at !== epoch.current || started !== read.current) return;
        if (manualReloadMissed.current) {
          manualReloadMissed.current = false;
          const differsFromAcknowledgedWrite = lastSaved.current !== null && JSON.stringify(p) !== JSON.stringify(lastSaved.current);
          const olderRevision = differsFromAcknowledgedWrite && rev !== undefined && baseRev.current !== undefined && rev <= baseRev.current;
          const unversionedStaleAnswer = differsFromAcknowledgedWrite && (rev === undefined || baseRev.current === undefined);
          if (olderRevision || unversionedStaleAnswer) return;
        }
        // an edit made while the read was on its way is newer than the read, but the read may carry this window's own
        // job's result (a take, a rewritten chapter, a transcript): merge it into the edited state rather than dropping
        // it, or the next save (accepted over the job's, same window) would write the old result back
        if (latest.current !== seen) {
          missed.current = true;
          if (latest.current) {
            const outcome = seen ? doc.merge(seen, latest.current, p) : { project: latest.current };
            latest.current = outcome.project;
            setProject(outcome.project);
            if (outcome.conflict) {
              // the read and the edit cannot be proven to describe the same lines: keep the edit and show the conflict;
              // the studio refuses the next save instead of the merge silently mixing the two
              failed.current = true;
              failure.current = outcome.conflict;
              writeBlocked.current = true;
              conflictAccept.current = outcome.accept ?? p;
              conflictKeep.current = outcome.keep ?? null;
              setConflict({ text: outcome.conflict, canKeep: outcome.keep !== undefined });
              setError(outcome.conflict);
              if (timer.current) { window.clearTimeout(timer.current); timer.current = null; }
              return;
            }
            forgetConflict();
            // the response carries the revision the merged document is now based on, so the next edit's save is taken;
            // the older undo/redo snapshots do not contain the server's part and would bring the old document back
            baseRev.current = rev;
            // the acknowledged base is what the server answered; the merged local part is not saved yet
            lastSaved.current = p;
            past.current = [];
            future.current = [];
            counted();
          }
          return;
        }
        latest.current = p;
        setProject(p);
        setError(null);
        // an acknowledged replacing read clears a failure from before: the server state is what is shown now
        failed.current = false;
        failure.current = null;
        writeBlocked.current = false;
        unknown.current = false;
        externalMissed.current = false;
        forgetConflict();
        baseRev.current = rev;
        lastSaved.current = p;
        return p;
      },
      (e: unknown) => { if (at === epoch.current && started === read.current) setError(errorText(e)); },
    );
  }, [pid, doc, forgetConflict]);
  useEffect(() => { past.current = []; future.current = []; load(); }, [load]);
  useEffect(() => () => {
    disposed.current = true;
    past.current = [];
    future.current = [];
    if (rebaseTimer.current) { window.clearTimeout(rebaseTimer.current); rebaseTimer.current = null; }
  }, []);

  /** Read the project again after this window's job saved while saves were queued: the job's take is in the answer, the
   * local edits are in the current state, and the queued snapshots (older than the job) would write it away - so the two
   * are merged and the merged state is saved over the job's revision. A read that cannot be installed leaves the local
   * state and the error as they are, never a silent overwrite. */
  const reloadMerged = useCallback(() => {
    // an editor that is leaving still finishes the merge: saving its dirty state without the job's save would write the
    // job's take away over the same author's revision, and the files of that take would stay orphaned on disk
    if (disposed.current && !finalFlush.current) return;
    mergeMissed.current = false;
    rebaseWanted.current = false;
    rebase.current = true;
    rebaseReading.current = true;
    const at = epoch.current;
    const before = lastSaved.current;
    const started = ++read.current;
    const reading = doc.get(pid).then(
      ({ project: p, rev }) => {
        if (disposed.current && !finalFlush.current) return;
        if (at !== epoch.current || started !== read.current) return;
        rebaseReading.current = false;
        // an edit made while the read was on its way is newer than the read: merge against the state as it is now, or the
        // answer installs the older local state and its save writes the newer edit away
        const current = latest.current;
        // another job of this window saved while this read was on its way: its take is not in this answer, read again
        if (mergeMissed.current) {
          reloadRef.current();
          return;
        }
        const outcome = current && before ? doc.merge(before, current, p) : { project: p };
        latest.current = outcome.project;
        setProject(outcome.project);
        if (outcome.conflict) {
          // a new recognition replaced the lines under the same ids: the local edits are kept and the conflict shown
          rebase.current = false;
          rebaseWanted.current = false;
          failed.current = true;
          failure.current = outcome.conflict;
          writeBlocked.current = true;
          conflictAccept.current = outcome.accept ?? p;
          conflictKeep.current = outcome.keep ?? null;
          setConflict({ text: outcome.conflict, canKeep: outcome.keep !== undefined });
          setError(outcome.conflict);
          if (timer.current) { window.clearTimeout(timer.current); timer.current = null; }
          past.current = [];
          future.current = [];
          counted();
          return;
        }
        forgetConflict();
        writeBlocked.current = false;
        setError(null);
        baseRev.current = rev;
        // the acknowledged base is what the server answered; the merged local part is not saved yet
        lastSaved.current = p;
        // the server's part is in the merged state; the local edits may not be on the server yet
        if (current && (!disposed.current || finalFlush.current)) persist.current();
        past.current = [];
        future.current = [];
        counted();
      },
      (e: unknown) => {
        if (at !== epoch.current || started !== read.current) return;
        // the dirty state stays: the next notice (or this retry) reads again instead of replacing it with the disk state
        rebaseReading.current = false;
        rebase.current = false;
        rebaseWanted.current = true;
        failure.current = `${i18n.t("speech.changedElsewhere")}: ${errorText(e)}`;
        failed.current = true;
        setError(failure.current);
        // a read that failed while the editor was leaving has no notices left to retry it: save the dirty state as the
        // last resort rather than lose the edit silently
        if (disposed.current) {
          if (latest.current) persist.current();
          return;
        }
        if (rebaseTimer.current) window.clearTimeout(rebaseTimer.current);
        rebaseTimer.current = window.setTimeout(() => { if (rebaseWanted.current) reloadRef.current(); }, 2000);
      },
    );
    rebaseRead.current = reading;
    void reading.then(() => { if (rebaseRead.current === reading) rebaseRead.current = null; });
    return reading;
  }, [pid, doc, forgetConflict]);

  const save = useCallback((): Promise<void> => {
    if (timer.current) { window.clearTimeout(timer.current); timer.current = null; }
    // Правка, ради которой зовут save, снимается сейчас: пока сохранение ждёт очереди, фоновое перечитывание не
    // должно подменить latest.current более старым снимком и увести в PUT не ту правку.
    const snapshot = latest.current;
    const generation = epoch.current;
    const attempt = ++saveAttempt.current;
    busy.current += 1;
    // Сохранения этого окна идут по одному: следующее начинается, когда ответило предыдущее. Flush ждёт всю очередь,
    // поэтому замена текста не может обогнать уже начатое сохранение и быть им перезаписанной.
    const queued = pending.current.then(async () => {
      try {
        // a whole-text request in flight answers with the project that replaces this snapshot: wait for it, and let the
        // generation below drop the save if its answer was installed
        const request = replacing.current;
        if (request) await request;
        // a conflict or a replacement since this save was queued: its snapshot is a state the server no longer has, and
        // the read that followed the conflict has put the new revision in the window's cache: sending it would overwrite
        // the very save it lost to.
        if (generation !== epoch.current) return;
        if (disposed.current && !finalFlush.current) return;
        if (!snapshot) return;
        // a conflicted transcript cannot be written over the newer one: reload is the way out, not another PUT
        if (writeBlocked.current) return;
        // a request whose answer was lost may have been applied: the old snapshot must not be written over it until a
        // read tells which state the studio actually has
        if (unknown.current) { missed.current = true; return; }
        // a save created while this window's own job save waits to be merged carries the pre-job state too
        // a save made while the merged read is on its way cannot see its result: keep it behind the read phase
        if (mergeMissed.current || rebaseWanted.current || (rebase.current && rebaseReading.current)) {
            mergeMissed.current = true;
            missed.current = true;
            return;
        }
        // the revision is read when the save starts: an earlier save of this chain may have raised it since the snapshot
        const base = baseRev.current;
        setSaving(true);
        try {
          const { project: saved, rev } = await doc.put(pid, snapshot, base);
          // a job of this window saved while this save was on its way: its answer is newer than this one, and installing
          // the snapshot would hide the job's take until the merged read
          if (generation === epoch.current) {
            const current = latest.current;
            if (current) {
              const next = current === snapshot ? saved
                : rebase.current ? doc.merge(snapshot, current, saved).project
                : doc.keep(current, saved);
              latest.current = next;
              setProject(next);
            }
            baseRev.current = rev;
            lastSaved.current = saved;
            rebase.current = false;
            rebaseWanted.current = false;
            failed.current = false;
            failure.current = null;
            forgetConflict();
            setError(null);
          } else {
            // a job of this window saved while this save was on its way: its answer must not replace the displayed
            // project, but it is still what the server acknowledged - the base a rebase merges against; the local state
            // still needs its own merged save
            lastSaved.current = saved;
            rebaseWanted.current = true;
            failed.current = false;
            failure.current = null;
          }
        } catch (e) {
          // An edit, reload or job notice may already have started a newer save/rebase while this request was pending.
          // Its late failure must not mark that newer state failed or prevent the queued read from reconciling it.
          if (generation !== epoch.current) return;
          if (e instanceof ApiError && e.code === "project_changed") {
            epoch.current += 1;
            // the rebase is abandoned: the conflict reload replaces its merged state, and no request is left to clear it
            rebase.current = false;
            rebaseWanted.current = true;
            rebaseReading.current = false;
            mergeMissed.current = true;
            missed.current = true;
          } else {
            if (attempt !== saveAttempt.current) return;
            failed.current = true;
            if (rebase.current) {
              rebase.current = false;
              rebaseWanted.current = true;
              failure.current = `${i18n.t("speech.changedElsewhere")}: ${errorText(e)}`;
            } else {
              failure.current = errorText(e);
            }
            setError(failure.current);
          }
        } finally { setSaving(false); }
      } finally {
        busy.current -= 1;
        // a failed PUT must not block the merged read that preserves its dirty state: only a plain read has to wait for a
        // successful save
        if (busy.current === 0 && timer.current === null && (mergeMissed.current || (missed.current && !failed.current))) {
          if (mergeMissed.current) {
            missed.current = false;
            failed.current = false;
            failure.current = null;
            reloadMerged();
          } else {
            missed.current = false;
            // A manual reload or refresh requested during a save still needs its read after the save is acknowledged.
            // Manual reloads also use the saved revision below to reject an older response.
            load();
          }
        }
      }
    });
    pending.current = queued;
    return queued;
  }, [pid, load, doc, reloadMerged, forgetConflict]);
  useEffect(() => { persist.current = () => { void save(); }; }, [save]);
  useEffect(() => { reloadRef.current = reloadMerged; }, [reloadMerged]);

  const flush = useCallback(async () => {
    let waitedSave = save();
    let waitedRead: Promise<void> | null = null;
    for (;;) {
      await waitedSave;
      if (failure.current) return;
      const reading = rebaseRead.current;
      if (reading && reading !== waitedRead) {
        waitedRead = reading;
        await reading;
        if (failure.current) return;
        continue;
      }
      const queued = pending.current;
      if (queued !== waitedSave) {
        waitedSave = queued;
        continue;
      }
      if (rebase.current || rebaseWanted.current || mergeMissed.current) return;
      return;
    }
  }, [save]);

  /** Save what waits now and wait for the chain; a failed save rejects with its cause, so an action that destroys state
   * does not go on over an unsaved project (the failure is shown in the editor as well). */
  const flushStrict = useCallback(async (): Promise<void> => {
    await flush();
    if (failure.current) throw new Error(failure.current);
  }, [flush]);

  /** Wait for every save of this window, starting the one the pause has not started yet: no save of the old state may be
   * in flight when that state is replaced. A save can chain on the one being waited for while it is in flight (an edit
   * whose pause runs out), and an edit made while the last save runs can start a new timer without touching the queue:
   * the drain goes on until neither is left. */
  const settle = useCallback(async (): Promise<void> => {
    // a failed save left an unsaved snapshot: a new attempt saves it again instead of replaying the cached failure
    if (failure.current) await save();
    let spins = 0;
    for (;;) {
      if (timer.current) {
        await save();
        continue;
      }
      const waited = pending.current;
      await waited;
      if (waited !== pending.current || timer.current) continue;
      // a merged read or the save of its state holds edits the server has not seen: a whole-document request must wait for
      // it (the check runs after the drain, because a queued save may start the rebase while it completes)
      if (rebase.current || rebaseWanted.current) {
        spins += 1;
        if (spins > 200) throw new Error(i18n.t("speech.changedElsewhere"));
        if (!rebase.current && rebaseWanted.current) reloadRef.current();
        await new Promise<void>((resolve) => { window.setTimeout(resolve, 50); });
        continue;
      }
      break;
    }
    if (failure.current) throw new Error(failure.current);
  }, [save]);

  const schedule = useCallback(() => {
    if (timer.current) window.clearTimeout(timer.current);
    timer.current = window.setTimeout(() => { void save(); }, SAVE_DELAY);
  }, [save]);
  useEffect(() => () => {
    // the last edit still waits for its debounce, or a merged read that would reconcile it cannot finish after leaving:
    // the edited state is saved on leaving, as this window always did
    finalFlush.current = true;
    if (timer.current) { window.clearTimeout(timer.current); timer.current = null; }
    if (rebaseTimer.current) { window.clearTimeout(rebaseTimer.current); rebaseTimer.current = null; }
    // a merge on its way or still needed finishes and saves the merged state itself: saving the dirty state straight
    // away would write a job's save of this window away and leave its files orphaned on disk
    if (rebase.current || rebaseWanted.current || mergeMissed.current) {
      if (!rebase.current) reloadRef.current();
      else if (!rebaseReading.current) persist.current();
      return;
    }
    if (latest.current) void save();
  }, [save]);

  const edit = useCallback((change: (p: T) => T) => {
    const cur = latest.current;
    if (!cur) return;
    // `baseRev` stays at the revision of the project actually installed here: a read this edit did not take must not
    // hand the save the revision of a state the edit has not seen
    const next = change(doc.clone ? doc.clone(cur) : structuredClone(cur));
    past.current = [...past.current, cur].slice(-HISTORY);
    future.current = [];
    latest.current = next;
    setProject(next);
    onLocalChange?.(cur, next);
    counted();
    schedule();
    // the replacement's answer has not been made yet: this edit is not in it, so it is applied to the answer too
    if (replacing.current && !replaying.current) deferred.current.push(change);
  }, [schedule, doc, onLocalChange]);

  const step = useCallback((from: React.MutableRefObject<T[]>, to: React.MutableRefObject<T[]>) => {
    // History snapshots predate the whole-document response and cannot be replayed safely onto it.
    if (replacing.current) return;
    const cur = latest.current;
    const target = from.current[from.current.length - 1];
    if (!cur || !target) return;
    from.current = from.current.slice(0, -1);
    to.current = [...to.current, cur].slice(-HISTORY);
    latest.current = target;
    setProject(target);
    onLocalChange?.(cur, target);
    counted();
    void save();
  }, [save, onLocalChange]);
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
  const install = useCallback((fresh: T, rev?: number) => {
    epoch.current += 1;
    failed.current = false;
    failure.current = null;
    clearHistory();
    forgetConflict();
    latest.current = fresh;
    setProject(fresh);
    setError(null);
    failed.current = false;
    failure.current = null;
    writeBlocked.current = false;
    unknown.current = false;
    externalMissed.current = false;
    baseRev.current = rev ?? projectRev(pid);
    lastSaved.current = fresh;
  }, [pid, clearHistory, forgetConflict]);

  /** The two ways out of a conflict a read could not merge: take the studio's own state (`server`), or keep the local one
   * and save it (`mine`, offered only when it is a state the studio accepts). Nothing else may install a project while the
   * conflict stands, so the person's state is never dropped without this choice. */
  const resolveConflict = useCallback(async (choice: "server" | "mine"): Promise<void> => {
    const accepted = conflictAccept.current;
    if (!accepted) return;
    const kept = choice === "mine" ? conflictKeep.current : null;
    if (choice === "mine" && !kept) return;
    epoch.current += 1;
    failed.current = false;
    failure.current = null;
    writeBlocked.current = false;
    unknown.current = false;
    mergeMissed.current = false;
    missed.current = false;
    const next = kept ?? accepted;
    latest.current = next;
    setProject(next);
    setError(null);
    clearHistory();
    forgetConflict();
    lastSaved.current = accepted;
    baseRev.current = projectRev(pid);
    if (kept) await save();
  }, [pid, clearHistory, forgetConflict, save]);

  /** Applies the edits made while a whole-document request was on its way to the project that request answered with; an
   * edit of the replaced text itself finds nothing to change and keeps the answer as it is. */
  const applyDeferred = useCallback((made: ((project: T) => T)[]) => {
    if (!made.length) return;
    replaying.current = true;
    try {
      edit((project) => made.reduce((project, change) => change(project), project));
    } finally {
      replaying.current = false;
    }
  }, [edit]);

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
      applyDeferred(made);
      return fresh;
    } catch (e) {
      // The request's answer was lost, so the request may have been applied: the state it was meant to replace must not
      // be written over it. The saves queued for that state are dropped and the studio is read to learn which state it
      // actually has; the edits made meanwhile are applied to that answer as they are to a successful one.
      const made = deferred.current;
      deferred.current = [];
      const cause = errorText(e);
      epoch.current += 1;
      unknown.current = true;
      const at = epoch.current;
      const started = ++read.current;
      try {
        const { project: fresh, rev } = await doc.get(pid);
        if (at === epoch.current && started === read.current) {
          install(fresh, rev);
          applyDeferred(made);
          unknown.current = false;
          setError(cause);
        }
      } catch (readError) {
        // the studio cannot be read now: the local state stays and no save runs until a read succeeds; one is started at
        // once, and a later edit or notice retries it through the missed-read path rather than latching a failure
        missed.current = true;
        setError(errorText(readError));
        load();
      }
      throw e;
    } finally {
      replacing.current = null;
      release();
    }
  }, [settle, install, applyDeferred, doc, pid, load]);

  useChanged(PROJECT_CHANGED, (n) => {
    if (n.pid !== pid) return;
    if (n.deleted) {
      if (timer.current) { window.clearTimeout(timer.current); timer.current = null; }
      latest.current = null;
      rebase.current = false;
      rebaseWanted.current = false;
      writeBlocked.current = false;
      unknown.current = false;
      externalMissed.current = false;
      forgetConflict();
      if (rebaseTimer.current) { window.clearTimeout(rebaseTimer.current); rebaseTimer.current = null; }
      setProject(null);
      setError(i18n.t("speech.projectGone"));
      return;
    }
    if (isMine(n) && !n.job) return;
    if (isMine(n) && n.job && (timer.current || busy.current > 0 || failed.current || rebase.current || rebaseWanted.current)) {
      // the job's save is newer than any save queued before it: those snapshots would write the job's take away over the
      // same author's revision, so they are dropped and the job's answer is merged into the edited state instead
      if (timer.current) { window.clearTimeout(timer.current); timer.current = null; }
      mergeMissed.current = true;
      missed.current = true;
      // the merged read itself is on its way and reads the state current when it answers: it takes this save in
      if (rebase.current && rebaseReading.current) return;
      // every queued save is older than this job now: its snapshot would write the job's take away over the same author's
      // revision, so the queue and a merged save in it are dropped and the merged state is read and built again
      epoch.current += 1;
      if (rebase.current) {
        rebase.current = false;
        rebaseWanted.current = true;
      }
      if (busy.current === 0) {
        if (failed.current) schedule();
        else reloadRef.current();
      }
      return;
    }
    // the project was changed by an agent or another window: the old snapshots would undo their change too - before the
    // deferred reload below, and before a pending rebase's early return, which reason is why they are dropped here
    if (!isMine(n)) { past.current = []; future.current = []; counted(); }
    // a pending or needed rebase keeps the local state: a read must wait for it and the save of its merged state
    if (rebase.current || rebaseWanted.current) {
      if (!isMine(n)) externalMissed.current = true;
      missed.current = true;
      return;
    }
    // Пока сохранения ждут очереди или идут, их снимки новее прочитанного с сервера: перечитывание откладывается до
    // конца цепочки, иначе оно подменит ещё не сохранённую правку. Правка, чьё сохранение не удалось, — тоже: пока
    // удачное сохранение не сменит её, чтение стёрло бы её и спрятало причину отказа.
    if (timer.current || busy.current > 0 || failed.current) {
      if (!isMine(n)) externalMissed.current = true;
      missed.current = true;
      return;
    }
    load();
  });

  const refresh = useCallback(() => {
    if (timer.current !== null || busy.current || failed.current || rebase.current || rebaseWanted.current) {
      missed.current = true;
      return;
    }
    void load();
  }, [load]);
  const reload = useCallback(() => {
    if (timer.current !== null || busy.current > 0) manualReloadMissed.current = true;
    return load();
  }, [load]);
  return { project, error, saving, conflict, resolveConflict, edit, undo, redo, canUndo: history.undo > 0, canRedo: history.redo > 0, reload, refresh, pending: () => timer.current !== null || busy.current > 0, clearHistory, install, replace, flush, flushStrict };
}
