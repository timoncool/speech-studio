import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import i18n from "./i18n";
import { ApiError, isObsoleteSnapshot, projectRev, snapshotRev } from "./api";
import { managedTakeProjection, sameRecording, speechApi, type ManagedTakeState, type SpeechProject, type UnlinkTransport } from "./speech";
import { cloneProject, patchReviewedBlock } from "./blockEdits";
import { confirmedPlain, requestCopies } from "./ipaClone";
import type { AuthorIpaRequest } from "./ipaAnnotations";
import { numeralPlan, numeralSnapshot } from "./numerals";
import { planProjectMerge, withServerTakes } from "./projectMerge";
import { readableProject, rejectedBeforeWrite, type ConflictChoice, type ProjectConflict } from "./saveRecovery";
import { listenApi, type ListenProject } from "./listen";
import { differentTranscript, planListening, readableListening } from "./listenRecovery";
import { PROJECT_CHANGED, isMine, useChanged, type ChangeNotice } from "./mcpBridge";
import { errorText } from "./voices";

const SAVE_DELAY = 500;
const HISTORY = 100;
type HistoryFocus = (redo: boolean) => void;
type HistoryEntry<T> = { project: T; focus?: HistoryFocus };

type DirectedBook = SpeechProject & { director?: unknown };
type DirectorReceiver = (pid: string, prior: SpeechProject, fresh: SpeechProject, director: unknown) => boolean;
const directorReceivers = new WeakMap<SpeechProject, Set<DirectorReceiver>>();
type BookReads = {
  editors: Set<() => boolean>; pending: number; sequence: number;
  highest: object | null;
  latest: object | null;
  noticeRev: number;
};
const sources = new WeakMap<object, { pid: string; contents: string }>();
const bookReads = new Map<string, BookReads>();
const bookWrites = new Map<string, number>();

function readsFor(pid: string): BookReads {
  let reads = bookReads.get(pid);
  if (!reads) {
    reads = { editors: new Set(), pending: 0, sequence: 0, highest: null, latest: null, noticeRev: 0 };
    bookReads.set(pid, reads);
  }
  return reads;
}

// A closing editor can still flush after the last reader has unmounted.
function beginBookWrite(bookId: string) {
  const pid = bookId.toLowerCase();
  bookWrites.set(pid, (bookWrites.get(pid) ?? 0) + 1);
  const reads = bookReads.get(pid);
  if (reads) {
    reads.sequence++;
    reads.latest = null;
  }
  return () => {
    const count = bookWrites.get(pid)!;
    if (count === 1) bookWrites.delete(pid);
    else bookWrites.set(pid, count - 1);
  };
}

// An older request can observe a newer write even when the shared cache ignores its answer.
function observeRevision(pid: string, reads: BookReads, project: object) {
  const revision = snapshotRev(project);
  if (revision === undefined) return;
  if ("kind" in project && project.kind === "speech" && !sources.has(project)) {
    sources.set(project, { pid, contents: JSON.stringify(project) });
  }
  const highest = snapshotRev(reads.highest);
  if (highest === undefined || revision >= highest) reads.highest = project;
}

// Keep a stable callable for consumers that retain the method before any editor mounts.
function trackedRequest<T extends (pid: string, ...args: never[]) => Promise<object>>(method: T, mode: "get" | "read" | "write"): T {
  return new Proxy(method, {
    async apply(target, receiver, args: [string, ...unknown[]]) {
      const pid = args[0].toLowerCase();
      const reads = readsFor(pid);
      const finish = mode === "write" ? beginBookWrite(pid) : undefined;
      const eligible = mode === "get" && !bookWrites.has(pid) && reads.editors.size > 0;
      const sequence = mode === "get" ? ++reads.sequence : reads.sequence;
      reads.pending++;
      if (mode === "get") reads.latest = null;
      try {
        const fresh: object = await Reflect.apply(target, receiver, args);
        observeRevision(args[0], reads, fresh);
        if (eligible && sequence === reads.sequence && snapshotRev(fresh) !== undefined) reads.latest = fresh;
        return fresh;
      } finally {
        finish?.();
        reads.pending--;
        if (!reads.pending && !reads.editors.size) bookReads.delete(pid);
      }
    },
  });
}

if (speechApi.get) speechApi.get = trackedRequest(speechApi.get, "get");
if (speechApi.peek) speechApi.peek = trackedRequest(speechApi.peek, "read");
if (speechApi.projectDictionary) speechApi.projectDictionary = trackedRequest(speechApi.projectDictionary, "read");
if (speechApi.saveProjectDictionary) speechApi.saveProjectDictionary = trackedRequest(speechApi.saveProjectDictionary, "write");
if (speechApi.put) speechApi.put = trackedRequest(speechApi.put, "write");
if (speechApi.replaceText) speechApi.replaceText = trackedRequest(speechApi.replaceText, "write");
if (speechApi.tracksUpload) speechApi.tracksUpload = trackedRequest(speechApi.tracksUpload, "write");
if (speechApi.setOwnRef) speechApi.setOwnRef = trackedRequest(speechApi.setOwnRef, "write");
if (speechApi.remove) speechApi.remove = trackedRequest(speechApi.remove, "write");
if (speechApi.restore) speechApi.restore = trackedRequest(speechApi.restore, "write");

function trackBookReads(bookId: string, isBusy: () => boolean) {
  const pid = bookId.toLowerCase();
  const reads = readsFor(pid);
  reads.editors.add(isBusy);
  return () => {
    reads.editors.delete(isBusy);
    if (!reads.editors.size) {
      reads.sequence++;
      reads.latest = null;
      if (!reads.pending) bookReads.delete(pid);
    }
  };
}

function record(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function onlyFields(value: Record<string, unknown>, ...allowed: string[]) {
  return Object.keys(value).every(key => allowed.includes(key));
}

function unsigned(value: unknown): value is number {
  return typeof value === "number" && Number.isInteger(value) && value >= 0 && value <= 0xffffffff;
}

function validIntent(intent: unknown): boolean {
  if (!record(intent)) return false;
  switch (intent.kind) {
    case "tempo": return onlyFields(intent, "kind", "target_wpm") && unsigned(intent.target_wpm) && intent.target_wpm > 0;
    case "pause": return onlyFields(intent, "kind", "pause_ms") && unsigned(intent.pause_ms) && intent.pause_ms <= 10000;
    case "note": return onlyFields(intent, "kind", "text") && typeof intent.text === "string" && !!intent.text.trim();
    case "reference": return onlyFields(intent, "kind", "block_id", "take")
      && typeof intent.block_id === "string" && !!intent.block_id.trim() && (intent.take == null || unsigned(intent.take));
    default: return false;
  }
}

function validDirector(value: unknown): boolean {
  if (value === undefined) return true;
  if (!record(value) || !onlyFields(value, "annotations", "decisions")) return false;
  const { annotations, decisions } = value;
  if (annotations !== undefined) {
    if (!Array.isArray(annotations)) return false;
    const ids = new Set<string>();
    for (const item of annotations) {
      if (!record(item) || !onlyFields(item, "id", "chapter", "start_id", "end_id", "intent", "take_binding")
          || typeof item.id !== "string" || !item.id.trim() || ids.has(item.id)
          || typeof item.chapter !== "string" || typeof item.start_id !== "string" || typeof item.end_id !== "string"
          || (item.take_binding != null && typeof item.take_binding !== "string") || !validIntent(item.intent)) return false;
      ids.add(item.id);
    }
  }
  return decisions === undefined || (record(decisions) && Object.values(decisions).every(verdict =>
    record(verdict) && onlyFields(verdict, "decision", "remark")
    && (verdict.decision === "accept" || verdict.decision === "fix" || verdict.decision === "dismiss")
    && (verdict.remark == null || typeof verdict.remark === "string")));
}

function equalJson(left: unknown, right: unknown): boolean {
  if (left === right) return true;
  if (Array.isArray(left)) {
    return Array.isArray(right) && left.length === right.length && left.every((item, i) => equalJson(item, right[i]));
  }
  if (!record(left) || !record(right) || Object.prototype.toString.call(right) !== "[object Object]") return false;
  const keys = Object.keys(left);
  return keys.length === Object.keys(right).length && keys.every(key => Object.hasOwn(right, key) && equalJson(left[key], right[key]));
}

export function acceptDirectorSnapshot(pid: string, prior: SpeechProject, fresh: SpeechProject): boolean {
  const receivers = directorReceivers.get(prior);
  const key = pid.toLowerCase();
  const reads = bookReads.get(key);
  const revision = snapshotRev(fresh);
  const source = sources.get(fresh);
  const predecessor = sources.get(prior);
  if (receivers?.size !== 1 || !reads || reads.pending || bookWrites.has(key) || reads.latest !== fresh
      || Array.from(reads.editors).some(isBusy => isBusy())
      || revision === undefined || revision < reads.noticeRev || revision !== snapshotRev(reads.highest)
      || source?.pid.toLowerCase() !== key || predecessor?.pid.toLowerCase() !== key
      || projectRev(source.pid) !== revision) return false;
  const [receive] = receivers;
  let director: unknown;
  try {
    const previous: DirectedBook = structuredClone(prior);
    const next: DirectedBook = structuredClone(fresh);
    if (!equalJson(JSON.parse(predecessor.contents), previous) || !equalJson(JSON.parse(source.contents), next)
        || !readableProject(next) || !validDirector(next.director) || equalJson(previous.director, next.director)) return false;
    director = next.director;
    delete previous.director;
    delete next.director;
    if (!equalJson(previous, next)) return false;
  } catch {
    // Callers can mutate a signed response into a cyclic or non-cloneable object.
    return false;
  }
  return receive(key, prior, fresh, director);
}

type Doc<T> = {
  afterEdit?: (project: T) => T;
  beginWrite?: (pid: string) => () => void;
  observeNotice?: (pid: string, notice: ChangeNotice) => void;
  get: (pid: string) => Promise<T>;
  /** `base` is the revision the state was read at: the studio refuses the save when someone else saved after it. */
  put: (pid: string, project: T, base?: number) => Promise<T>;
  /** What of the saved answer the window takes while newer local edits wait to be saved. */
  keep?: (cur: T, saved: T) => T;
  /** A copy an edit may change: cheap for a book of thousands of blocks. */
  clone?: (project: T) => T;
  /** The window's edits put on top of an answer another author saved meanwhile (a job voiced a block): what this
   * window did not change comes from the server. */
  plan: (base: T, local: T, server: T) => { project: T; conflicts: string[] };
  readable?: (project: T) => boolean;
  boundary?: (before: T, server: T) => boolean;
};

const SPEECH: Doc<SpeechProject> = {
  afterEdit: reconcileProfiles,
  beginWrite: beginBookWrite,
  observeNotice(pid, notice) {
    const key = pid.toLowerCase();
    if (notice.changed !== "everything" && notice.pid?.toLowerCase() !== key) return;
    const reads = bookReads.get(key);
    if (!reads) return;
    if (notice.changed === "everything") {
      reads.noticeRev = 0;
      reads.highest = reads.latest = null;
      reads.sequence++;
    } else if (notice.changed === "project" && notice.rev !== undefined && Number.isSafeInteger(notice.rev)) {
      reads.noticeRev = Math.max(reads.noticeRev, notice.rev);
    }
  },
  get: pid => speechApi.get(pid), put: speechApi.put,
  keep: (cur, saved) => withServerTakes({ ...cur, status: saved.status }, saved),
  plan: planProjectMerge, clone: cloneProject,
  readable: book => readableProject(book) && !("ipa_annotations" in book),
};

// Params are whole overrides. Never attach Audio8's private fields to a different engine.
function reconcileProfiles(project: SpeechProject) {
  const { settings, cast_params, cast_engines } = project;
  if (settings.engine !== "audio8") delete settings.params.model_profile;
  for (const [role, params] of Object.entries(cast_params ?? {})) {
    if ((cast_engines?.[role] || settings.engine) !== "audio8" && params.model_profile) {
      cast_params![role] = { ...params };
      delete cast_params![role].model_profile;
    }
  }
  for (const chapter of project.chapters) for (const block of chapter.blocks) {
    const engine = block.engine || cast_engines?.[block.speaker] || settings.engine;
    const params = block.params ?? cast_params?.[block.speaker] ?? settings.params;
    if (engine !== "audio8" && params.model_profile) {
      block.params = { ...params };
      delete block.params.model_profile;
    }
  }
  return project;
}
const LISTEN: Doc<ListenProject> = {
  get: listenApi.get, put: listenApi.put,
  plan: planListening, readable: readableListening, boundary: differentTranscript,
};

/**
 * One speech project in the window: read, edited locally, saved after a short pause (a PUT with the revision the
 * window knows), undone and redone, and read again whenever a job, an agent or another window saved it.
 */
export function useSpeechProject(pid: string) {
  const { recovery, editor, batch, batchReady, advanceSnapshot, replaceCurrent, isolated } = useEditedProject(pid, SPEECH);
  const project = editor.project;
  const { isBusy } = recovery.diagnosticActivity;
  const clean = recovery.isDiagnosticCurrent();
  const { isDiagnosticCurrent, replacingSnapshot } = recovery.diagnosticActivity;
  const installed = useMemo(() => {
    if (!clean || !project) return;
    const revision = snapshotRev(project);
    const source = sources.get(project);
    if (revision === undefined || source?.pid !== pid) return;
    const current = () => {
      const reads = bookReads.get(pid.toLowerCase());
      return isDiagnosticCurrent(project) && !!reads && reads.noticeRev <= revision
        && snapshotRev(reads.highest) === revision && !bookWrites.has(pid.toLowerCase())
        && source.contents === JSON.stringify(project);
    };
    return { project, revision, current, sending: () => replacingSnapshot(project, revision) };
  }, [clean, project, pid, isDiagnosticCurrent, replacingSnapshot]);
  useLayoutEffect(() => trackBookReads(pid, isBusy), [pid, isBusy]);
  useLayoutEffect(() => {
    const key = pid.toLowerCase();
    if (!project || snapshotRev(project) === undefined || sources.get(project)?.pid.toLowerCase() !== key) return;
    const receive: DirectorReceiver = (bookId, prior, fresh, director) => {
      if (bookId !== key || prior !== project) return false;
      return advanceSnapshot(prior, fresh, (entry: DirectedBook) => {
        const updated = { ...entry };
        if (director === undefined) delete updated.director;
        else updated.director = structuredClone(director);
        return updated;
      });
    };
    const receivers = directorReceivers.get(project) ?? new Set<DirectorReceiver>();
    receivers.add(receive);
    directorReceivers.set(project, receivers);
    return () => {
      receivers.delete(receive);
      if (!receivers.size) directorReceivers.delete(project);
    };
  }, [pid, project, advanceSnapshot]);
  async function spellSelected(ids: readonly string[], locale: string): Promise<number | null> {
    const start = batch.begin();
    if (!start) return null;
    const snapshot = numeralSnapshot(pid, start.generation, start.project, ids);
    if (!snapshot.sources.length) return 0;
    const blocks = snapshot.sources.map(({ text, lang, engine }) => ({ text, lang, engine }));
    try {
      const response = await speechApi.spellNumerals({ locale, blocks });
      const current = batch.current(snapshot);
      if (!current) return null;
      const changes = numeralPlan(snapshot, current, response);
      if (!changes.size) return 0;
      batch.apply(project => {
        for (const chapter of project.chapters) {
          for (const block of chapter.blocks) {
            const text = changes.get(block.id);
            if (text !== undefined) patchReviewedBlock(block, { text });
          }
        }
        return project;
      });
      return changes.size;
    } catch (problem) {
      if (!batch.current(snapshot)) return null;
      throw problem;
    }
  }
  const unlinking = useRef(false);
  async function unlinkManaged(expected: ManagedTakeState, requestId: string, transport: UnlinkTransport): Promise<void> {
    const changed = () => new Error(i18n.t("speech.changedElsewhere"));
    if (!project || unlinking.current || !recovery.isDiagnosticCurrent() || !requestId.trim()) throw changed();
    const revision = snapshotRev(project);
    const { block_id, take, plan_id, recipe_hash } = expected;
    const state = managedTakeProjection(project, block_id, take);
    const recording = (book: SpeechProject) => {
      const blocks = book.chapters.flatMap(chapter => chapter.blocks.filter(block => block.id === block_id));
      if (blocks.length !== 1) return;
      const matches = blocks[0].takes.filter(item => item.n === take);
      if (matches.length === 1) return matches[0];
    };
    const original = recording(project);
    const reads = bookReads.get(pid.toLowerCase());
    const source = sources.get(project);
    if (revision === undefined || !state?.managed || !equalJson(state, expected) || !original
      || source?.pid !== pid || source.contents !== JSON.stringify(project) || !reads || reads.noticeRev > revision
      || snapshotRev(reads.highest) !== revision || reads.pending || bookWrites.has(pid.toLowerCase())) throw changed();
    unlinking.current = true;
    try {
      await replaceCurrent(project, async () => {
        const result = await transport(pid, block_id, {
          request_id: requestId, expected_revision: revision, take, plan_id, recipe_hash, confirmed: true,
        });
        if (result.unlinked !== true || result.block_id !== block_id || result.take !== take) throw changed();
        const sequence = reads.sequence + 1;
        const fresh = await speechApi.get(pid);
        const next = snapshotRev(fresh);
        const updated = managedTakeProjection(fresh, block_id, take);
        if (next === undefined || next <= revision || next < reads.noticeRev || next !== snapshotRev(reads.highest)
          || reads.sequence !== sequence || reads.pending || sources.get(fresh)?.pid !== pid
          || !updated || updated.managed || updated.reason !== "unlinked"
          || updated.plan_id !== plan_id || updated.recipe_hash !== recipe_hash
          || !sameRecording(original, recording(fresh))) throw changed();
        return fresh;
      });
    } finally {
      unlinking.current = false;
    }
  }
  async function duplicateSelected(ids: string[], current: () => boolean, request: AuthorIpaRequest | undefined,
    local: (draft: SpeechProject) => string[], select: (copies: string[] | null) => void) {
    const changed = () => new Error(i18n.t("speech.changedElsewhere"));
    const start = batch.begin();
    if (!project || start?.project !== project || !ids.length) throw changed();
    const snapshot = { pid, generation: start.generation };
    const wanted = new Set(ids);
    const selected = (book: SpeechProject) => book.chapters.flatMap(c => c.blocks.filter(b => wanted.has(b.id)));
    const targets = selected(project);
    if (targets.length !== ids.length || new Set(targets.map(b => b.id)).size !== ids.length) throw changed();
    await editor.flushStrict();
    const before = batch.current(snapshot);
    const revision = snapshotRev(before);
    const reads = bookReads.get(pid.toLowerCase());
    if (!before || revision === undefined || !reads || !current() || !equalJson(selected(before), targets)
      || sources.get(before)?.contents !== JSON.stringify(before)) throw changed();
    const check = () => {
      if (!current() || batch.current(snapshot) !== before || !recovery.diagnosticActivity.isDiagnosticCurrent(before)
        || sources.get(before)?.pid !== pid || reads.noticeRev > revision || snapshotRev(reads.highest) !== revision
        || bookWrites.has(pid.toLowerCase()) || projectRev(pid) !== revision) throw changed();
    };
    check();
    let copies: string[];
    const focus = (redo: boolean) => select(redo ? copies : null);
    if (request && before === project && await confirmedPlain(pid, revision, targets, request)) {
      check();
      batch.apply(draft => {
        copies = local(draft);
        return draft;
      }, focus);
    } else {
      check();
      await replaceCurrent(before, async () => {
        const result = await requestCopies(pid, revision, targets.map(b => b.id), before);
        // The nested POST document has no snapshot token. Only the matching GET can own the next PUT.
        if (!reads.editors.has(isBusy) || snapshotRev(before) !== revision) throw changed();
        const fresh = await speechApi.get(pid);
        if (snapshotRev(fresh) !== revision + 1 || snapshotRev(reads.highest) !== revision + 1
          || reads.noticeRev > revision + 1 || !equalJson(result.project, fresh)) throw changed();
        copies = result.ids;
        return fresh;
      }, focus);
    }
    if (current()) focus(true);
  }
  function prepareStory() {
    if (!project) throw new Error(i18n.t("speech.changedElsewhere"));
    const content = (value: SpeechProject) => JSON.parse(JSON.stringify({ ...value, status: undefined, dictionary: undefined }));
    const confirmed = content(project);
    return isolated(project, current => {
      const key = pid.toLowerCase();
      const reads = bookReads.get(key);
      const revision = snapshotRev(current);
      return !!reads && revision !== undefined && revision >= reads.noticeRev &&
        snapshotRev(reads.highest) === revision && !bookWrites.has(key) && equalJson(confirmed, content(current));
    });
  }
  return { ...editor, ...recovery, installed, prepareStory, unlinkManaged, duplicateSelected, spellSelected, spellingReady: batchReady, cancelSpelling: batch.cancel };
}

/** The same for a Listening project. */
export function useListenProject(pid: string) {
  const { editor, recovery, trackJob } = useEditedProject(pid, LISTEN);
  return { ...editor, ...recovery, trackJob };
}

function useEditedProject<T>(pid: string, doc: Doc<T>) {
  const [view, setView] = useState<EditorView<T> | null>(null);
  // A closing writer can finish its last debounce without sharing its queue or undo stack with the next pid.
  const editor = useMemo(() => createEditor(pid, doc, setView), [pid, doc]);
  useEffect(() => editor.mount(), [editor]);
  useChanged(PROJECT_CHANGED, editor.changed);
  const current = view?.pid === pid ? view : null;
  return {
    trackJob: editor.trackJob,
    isolated: editor.isolated,
    advanceSnapshot: editor.advanceSnapshot,
    replaceCurrent: editor.replaceCurrent,
    batch: editor.batch,
    batchReady: !!current?.batchReady,
    editor: {
      project: current ? current.project : null, error: current ? current.error : null,
      saving: !!current?.saving, canUndo: !!current?.canUndo, canRedo: !!current?.canRedo,
      ...editor.actions,
      edit: doc.boundary ? (change: (p: T) => T) => editor.actions.edit(change, current?.project) : editor.actions.edit,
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
  batchReady: boolean;
  pid: string; project: T | null; error: string | null; saving: boolean; canUndo: boolean; canRedo: boolean;
  conflict: ProjectConflict | null;
};

function createEditor<T>(pid: string, doc: Doc<T>, publish: (view: EditorView<T>) => void) {
  let active = false;
  let latest: T | null = null;
  // Keep the original response: neither a clone nor another consumer's read owns this revision.
  let lastSaved: T | null = null;
  let baseRev: number | undefined;
  const past: HistoryEntry<T>[] = [];
  const future: HistoryEntry<T>[] = [];
  let timer: number | null = null;
  let pending: Promise<void> | null = null;
  let replacing = false;
  let conflict: ProjectConflict | null = null;
  let candidate: T | null = null;
  let error: string | null = null;
  let epoch = 0;
  let batchGeneration = 0;
  let separateNextEdit = false;
  let editVersion = 0;
  let session = 0;
  let read = 0;
  let reading: Promise<T> | null = null;
  let missed = false;
  let mergePending = false;
  let ownJob: { id: string; before: T } | null = null;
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
    isReading: () => reading !== null,
    isBusy,
    isDiagnosticCurrent,
    replacingSnapshot: (project: T, revision: number) => active && replacing && !missed && !conflict
      && project === latest && project === lastSaved && revision === baseRev && !isObsoleteSnapshot(project),
  };

  function isDiagnosticCurrent(project: T | null) {
    return !isBusy() && project !== null && project === lastSaved && baseRev !== undefined
      && snapshotRev(project) === baseRev && !isObsoleteSnapshot(project);
  }

  function notifyActivity() {
    for (const listener of listeners) listener();
  }

  function batchReady() {
    return active && latest !== null && !conflict && !replacing && !missed && !mergePending;
  }

  function show() {
    notifyActivity();
    const locked = !!conflict || replacing;
    if (active) publish({ pid, project: latest, error, conflict, saving: pending !== null, batchReady: batchReady(),
      canUndo: !locked && !!past.length, canRedo: !locked && !!future.length });
  }

  function clearHistory() {
    batchGeneration++;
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

  function load(retryObsolete = true, expected?: ChangeNotice): Promise<void> | void {
    if (!active || conflict) return;
    missed = true;
    show();
    if (pending || replacing || latest !== lastSaved) return;
    const started = ++read;
    const before = latest;
    reading = doc.get(pid);
    return reading.then(
      answer => {
        if (started !== read) return;
        reading = null;
        if (stale(answer)) {
          if (retryObsolete) {
            return load(false, expected);
          }
          error = i18n.t("speech.changedElsewhere");
          show();
          return;
        }
        let current = answer;
        if (before && latest && doc.boundary?.(before, answer)) {
          const own = expected && ownJob && expected.job_id === ownJob.id && expected.rev === snapshotRev(answer)
            && before === ownJob.before && before === latest;
          ownJob = null;
          const plan = doc.plan(before, latest, answer);
          if (!own || plan.conflicts.includes("invalid:source")) {
            hold("recognitionChanged", answer, plan.conflicts);
            return;
          }
        }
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
    batchGeneration++;
    if (server && lastSaved && doc.boundary?.(lastSaved, server)) kind = "recognitionChanged";
    cancelTimer();
    invalidateRead();
    candidate = server;
    const verified = server !== null && snapshotRev(server) !== undefined && !stale(server);
    conflict = {
      kind, busy, canUseServer: verified,
      canKeepLocal: verified && !conflicts.some(path => path.startsWith("invalid:")),
    };
    error = i18n.t(kind === "recognitionChanged" ? "speech.conflictRecognitionChanged"
      : kind === "unknownWrite" ? "speech.conflictUnknownWrite" : "speech.conflictMerge");
    show();
  }

  async function readConflict(kind: ProjectConflict["kind"], requireChoice = false) {
    hold(kind, null, [], true);
    const started = read;
    try {
      const server = await doc.get(pid);
      const rev = snapshotRev(server);
      if (!active || started !== read || !latest || !lastSaved || rev === undefined || stale(server)) {
        throw new Error(i18n.t("speech.changedElsewhere"));
      }
      const plan = doc.plan(lastSaved, latest, server);
      if (!requireChoice && kind === "unknownWrite" && rev === baseRev && snapshotRev(lastSaved) === rev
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
      install(server, true);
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

  function save(decision?: { body: T; base: number; snapshot: T; version: number }, strict?: T): Promise<void> {
    cancelTimer();
    if (conflict && !decision) return Promise.resolve();
    if (pending) return pending;
    if (replacing || (!decision && latest === lastSaved)) return Promise.resolve();
    const queued = epoch;
    const finishWrite = doc.beginWrite?.(pid);
    pending = Promise.resolve().then(async () => {
      let attempts = 0;
      let rejectedBase = false;
      try {
        while (queued === epoch && latest && lastSaved && (decision || (!conflict && latest !== lastSaved))) {
          cancelTimer();
          const generation = epoch;
          const connection = session;
          const merging = !!decision || missed || (baseRev !== undefined && snapshotRev(lastSaved) === undefined);
          // missed is cleared before PUT so a new notice can be distinguished from the one being merged.
          if (mergePending !== merging) {
            mergePending = merging;
            show();
          }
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
              if (strict === snapshot) {
                await readConflict("merge", true);
                return;
              }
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
              if (doc.boundary) body = plan.project;
              else if (doc.keep && strict !== snapshot) body = doc.keep(snapshot, lastSaved);
              if (plan.conflicts.some(path => path.startsWith("invalid:"))) {
                hold("merge", lastSaved, plan.conflicts);
                return;
              }
            }
            const saved = await doc.put(pid, body, base);
            if (generation !== epoch) continue;
            if (!active && latest === snapshot) return;
            if (strict === snapshot && (connection !== session || stale(saved) || missed ||
                base === undefined || snapshotRev(saved) !== base + 1)) {
              throw new Error(i18n.t("speech.changedElsewhere"));
            }
            // Another reader can supersede an acknowledgement in the shared cache, but only a session
            // reset invalidates its own base. A previously signed copy must never become an unsigned PUT.
            if (connection !== session || (doc.readable && !doc.readable(saved))
                || (snapshotRev(saved) === undefined && (base !== undefined || isObsoleteSnapshot(saved)))) {
              if (decision) throw new Error(i18n.t("speech.changedElsewhere"));
              missed = true;
              continue;
            }
            if (doc.boundary?.(body, saved)) {
              hold("recognitionChanged", saved, doc.plan(lastSaved, latest, saved).conflicts);
              return;
            }
            if (decision) {
              decision = undefined;
              candidate = null;
              conflict = null;
            }
            let current: T = saved;
            if (latest !== snapshot) {
              if (merging || !doc.keep) {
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
            if (strict === snapshot) {
              if (conflict) throw problem;
              await readConflict(collision ? "merge" : "unknownWrite", true);
              return;
            }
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
            if ((rejectedBase || doc.boundary) && recoveryRead !== undefined) {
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
        finishWrite?.();
        mergePending = false;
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
    if (doc.boundary && reading) await reading;
    while (active && !conflict && generation === epoch && (timer !== null || pending)) await save();
    if (!active || generation !== epoch || conflict || replacing) throw new Error(error ?? i18n.t("speech.changedElsewhere"));
    if (error !== null) throw new Error(error);
    if (doc.boundary && (missed || !latest || latest !== lastSaved || snapshotRev(latest) === undefined)) {
      throw new Error(i18n.t("speech.changedElsewhere"));
    }
  }

  function edit(change: (p: T) => T, from?: T | null, separate = false, focus?: HistoryFocus) {
    if (!active || !latest || (doc.boundary && (!from || doc.boundary(from, latest)))) return;
    // One full history copy per typing burst, not per keystroke.
    if ((timer === null || separate || separateNextEdit) && !conflict && !replacing) {
      past.push({ project: structuredClone(latest), focus });
      if (past.length > HISTORY) past.shift();
      future.length = 0;
    }
    latest = change(doc.clone ? doc.clone(latest) : structuredClone(latest));
    editVersion++;
    if (doc.afterEdit) latest = doc.afterEdit(latest);
    separateNextEdit = separate;
    cancelTimer();
    if (conflict && candidate && lastSaved) {
      const plan = doc.plan(lastSaved, latest, candidate);
      hold(conflict.kind, candidate, plan.conflicts, conflict.busy);
      return;
    }
    if (!replacing && !conflict) timer = window.setTimeout(() => { void save(); }, SAVE_DELAY);
    show();
  }

  function step(from: HistoryEntry<T>[], to: HistoryEntry<T>[]) {
    if (!active || !latest || !from.length || replacing || conflict) return;
    batchGeneration++;
    const { project: entry, focus } = from.pop()!;
    editVersion++;
    to.push({ project: structuredClone(latest), focus });
    latest = doc.keep && lastSaved ? doc.keep(entry, lastSaved) : entry;
    void save();
    show();
    focus?.(from === future);
  }

  function install(fresh: T, confirmed = false) {
    if (!active || conflict) return;
    if (stale(fresh)) {
      load();
      return;
    }
    if (!confirmed && lastSaved && latest && doc.boundary?.(lastSaved, fresh)) {
      hold("recognitionChanged", fresh, doc.plan(lastSaved, latest, fresh).conflicts);
      return;
    }
    ownJob = null;
    epoch++;
    invalidateRead();
    cancelTimer();
    missed = false;
    accept(fresh, fresh);
    clearHistory();
  }

  async function replace(request: () => Promise<T>, expected?: T, focus?: HistoryFocus): Promise<T> {
    batchGeneration++;
    if (expected === undefined) await settle();
    else if (!isDiagnosticCurrent(expected)) throw new Error(i18n.t("speech.changedElsewhere"));
    if (!active || replacing || conflict || !latest || latest !== lastSaved) throw new Error(i18n.t("speech.changedElsewhere"));
    const before = latest;
    const generation = ++epoch;
    batchGeneration++;
    const connection = session;
    invalidateRead();
    replacing = true;
    const finishWrite = doc.beginWrite?.(pid);
    show();
    let uncertain = false;
    try {
      const fresh = await request();
      if (generation !== epoch || !active || connection !== session || stale(fresh)) {
        throw new Error(i18n.t("speech.changedElsewhere"));
      }
      // Merge the delta by identity. Replaying callbacks can allocate ids twice or target a different chapter.
      const plan = before === latest && !doc.boundary?.(before, fresh) ? null : doc.plan(before, latest, fresh);
      if (plan?.conflicts.length) {
        hold("merge", fresh, plan.conflicts);
        throw new Error(i18n.t("speech.changedElsewhere"));
      }
      if (focus) {
        if (missed) throw new Error(i18n.t("speech.changedElsewhere"));
        past.push({ project: structuredClone(before), focus });
        if (plan) past.push({ project: structuredClone(fresh) });
        if (past.length > HISTORY) past.splice(0, past.length - HISTORY);
        future.length = 0;
        separateNextEdit = true;
        accept(fresh, plan ? plan.project : fresh);
        return fresh;
      }
      const refresh = missed;
      install(fresh);
      missed = refresh;
      if (plan) latest = plan.project;
      return fresh;
    } catch (problem) {
      if (focus && active && generation === epoch && !conflict) {
        missed = true;
      } else if (doc.readable && active && generation === epoch && !conflict && !rejectedBeforeWrite(problem)) {
        uncertain = true;
        epoch++;
        await readConflict("unknownWrite");
      }
      throw problem;
    } finally {
      finishWrite?.();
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
    doc.observeNotice?.(pid, notice);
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
    if (reconnect) {
      session++;
      ownJob = null;
    }
    if (conflict) {
      missed = true;
      hold(conflict.kind, null, []);
      return;
    }
    invalidateRead();
    missed = true;
    clearHistory();
    if (latest === lastSaved) load(true, notice.job ? notice : undefined);
    else if ((reconnect || doc.boundary) && !pending && !replacing) void save();
  }

  function mount() {
    active = true;
    load();
    return () => {
      active = false;
      batchGeneration++;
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
    isolated(expected: T, matches: (current: T) => boolean) {
      const version = editVersion;
      const started = read;
      const generation = epoch;
      const changed = () => new Error(i18n.t("speech.changedElsewhere"));
      if (!batchReady() || latest !== expected) throw changed();
      return async (make: (current: T) => T) => {
        if (!latest || version !== editVersion || started !== read || generation !== epoch ||
          !isDiagnosticCurrent(latest) || !matches(latest)) throw changed();
        const next = make(latest);
        edit(() => next, undefined, true);
        await save(undefined, next);
        if (conflict || error || !isDiagnosticCurrent(latest) || version + 1 !== editVersion) {
          throw new Error(error ?? i18n.t("speech.changedElsewhere"));
        }
        return next;
      };
    },
    replaceCurrent: (expected: T, request: () => Promise<T>, focus?: HistoryFocus) => replace(request, expected, focus),
    advanceSnapshot(prior: T, fresh: T, updateHistory: (entry: T) => T) {
      // The GET already superseded prior in the shared cache; its revision must still match our own base.
      if (isBusy() || mergePending || prior !== lastSaved || baseRev === undefined || snapshotRev(prior) !== baseRev
          || snapshotRev(fresh) !== baseRev + 1 || stale(fresh)) return false;
      const update = (entry: HistoryEntry<T>) => ({ ...entry, project: updateHistory(entry.project) });
      const updatedPast = past.map(update);
      const updatedFuture = future.map(update);
      past.splice(0, past.length, ...updatedPast);
      future.splice(0, future.length, ...updatedFuture);
      accept(fresh, fresh);
      show();
      return true;
    },
    batch: {
      begin() {
        const generation = ++batchGeneration;
        return latest && batchReady() ? { generation, project: latest } : null;
      },
      current(snapshot: { pid: string; generation: number }) {
        return batchReady() && snapshot.pid === pid
          && snapshot.generation === batchGeneration ? latest : null;
      },
      apply: (change: (project: T) => T, focus?: HistoryFocus) => edit(change, undefined, true, focus),
      cancel() { batchGeneration++; },
    },
    trackJob() {
      const before = latest;
      return (id: string) => {
        if (before && before === latest && !isBusy()) ownJob = { id, before };
      };
    },
    actions: {
      edit, undo: () => step(past, future), redo: () => step(future, past),
      reload: () => {
        // Speech comparisons need the new takes. Listening keeps its non-blocking source refresh.
        if (!doc.boundary) return load();
        if (!reading) void load();
      },
      clearHistory, install: (fresh: T) => install(fresh), replace, flush: () => save(), flushStrict: settle,
    },
  };
}

const same = (a: unknown, b: unknown): boolean => JSON.stringify(a) === JSON.stringify(b);
