import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { flushSync } from "react-dom";
import { useTranslation } from "react-i18next";
import studioI18n, { numeralLocale } from "../../lib/i18n";
import { api, ApiError, bindQueueSignal, isObsoleteSnapshot, JobCancelledError, jobFailure, jobProgressVersion, JobStreamError, onQueueRemoved, projectRev, queueResponseTicket, reconcileJobProgress, type JobSnapshot } from "../../lib/api";
import type { VoiceAge, VoiceGender } from "../../lib/api";
import { activeTake, engineOf, fxOf, MAT3, newId, reviewableTake, sameRecording, sourceOffsets, spliceChars, SPEAKER_TINTS, speechApi, stressDoubts, voiceOf, type Block, type BlockState, type Take, type SpeechProject, type QueuedSynth, type StressWord, type BookPreview } from "../../lib/speech";
import { openSettings } from "../../lib/settingsNav";
import { useSpeechProject } from "../../lib/useSpeechProject";
import { ActingContext } from "../../lib/performance/editor";
import BatchAuditions from "../performance/BatchAuditions";
import { useActingSession } from "../../lib/performance/session";
import { expressionEdit, expressions, leadingEmotion } from "../../lib/expressionLibrary";
import { numeralBlocks } from "../../lib/numerals";
import { savedProjectAction } from "../../lib/savedProjectAction";
import { useBookPreview } from "../../lib/bookOperation";
import VersionConflict from "../VersionConflict";
import ConfirmDialog from "../ConfirmDialog";
import { managedTakeState, type HistoryTake, type ManagedTakeState, type UnlinkTransport } from "../../lib/speech";
import type { TakeAccess } from "./HistoryDialog";
import { sentenceAt, wordAt, wordTimes } from "../../lib/readAlong";
import { useLivePlayback } from "../../lib/livePlayback";
import { RestartTake, transportSpace } from "../../lib/restartTake";
import { navigationArrow, wordTarget } from "../../lib/wordBlockNavigation";
import { LAYER_OPENED, coveringLayerOpen, useEscapeLayer } from "../../lib/escape";
import { useEngines } from "../../lib/engines";
import { followJob } from "../../lib/followJob";
import { errorText } from "../../lib/voices";
import { useSimpleMode } from "../../lib/simpleMode";
import { useVoices } from "../../lib/voices";
import { comboOf, matches, modalOpen, typingIn, unclaimedDelete, useShortcuts } from "../../lib/shortcuts";
import { currentUiZoom, menuPlacement, UI_SCALE_EVENT } from "../../lib/uiScale";
import type { EnrichChange, EnrichMode } from "./EnrichDialog";
import { cloudApi } from "../../lib/cloud";
import type { TransportBlock } from "./Transport";
import { RATES } from "./rates";
import { useStore } from "../../store";
import { usePublishEditor } from "../../lib/editorBridge";
import { useEditProposal } from "../../lib/editProposal";
import { CLOUD_ENGINE_NAMES, askCloud, askCloneTerms, askDirector } from "../../lib/cloudConsent";
import { useRecordingImports } from "../../lib/recordingImports";
import { JOBS_CHANGED, PROJECT_CHANGED, bridgeError, isMine, useChanged } from "../../lib/mcpBridge";
import { KeyboardSensor, PointerSensor, useSensor, useSensors, type Announcements, type DragEndEvent, type DragOverEvent, type DragPendingEvent, type DragStartEvent, type UniqueIdentifier } from "@dnd-kit/core";
import { sortableKeyboardCoordinates } from "@dnd-kit/sortable";
import type { BlockActions } from "./BlockRow";
import type { TagTarget } from "./BlockTagMenu";
import { rowId, showBlockRow } from "./blockRows";
import { applyBlockDrop, currentPointerDrop } from "./blockDrop";
import { createDragNeighborhood, dragNeighborhood } from "./dragNeighborhood";
import { useRowRetention } from "../../lib/rowRetention";
import { DEFAULT_STAGE_FACT, FACT_STAGE, summarizeBookStages, visibleBlocks, type BookStage, type BookStageFact, type ReviewFilter, type StatusFilter } from "../../lib/blockFilter";
import { cloneProject, duplicateBlocks, emptyBlock, insertBlock, newStory, patchReviewedBlock, planSpeechSplit, projectSpeakers, removeBlocks, unvoicedCopy } from "../../lib/blockEdits";
import { timelineOf, pauseAfter, pausePosition, seekProject } from "../../lib/transportTimeline";
import { QUEUE_POLL_MS, pauseLeftNow, queueMove, startPause, type PauseWait } from "../../lib/playbackQueue";
import { currentPlaybackTake, readContinuous, writeContinuous } from "../../lib/continuousPlayback";
import { autoplayProject, autoplayRun, hasResult, type AutoplaySnapshot } from "../../lib/autoplaySnapshot";
import { PlaybackSession, pausedBeforeStart } from "../../lib/playbackSession";
import { renderEditor } from "./EditorView";

/** Where the settings mend what keeps voicing from starting, by the studio's code for it. */
const NOT_READY_SETTINGS: Record<string, string> = { no_key: "cloud:key", model_missing: "models", no_device: "models" };

function blockList(p: SpeechProject): Block[] {
  return p.chapters.flatMap((c) => c.blocks);
}

function patchFromRow(current: Block, shown: Block, change: Partial<Block>) {
  if (change.review === "approved" && (shown.id !== current.id || shown.pinned !== current.pinned
    || !sameRecording(reviewableTake(shown), reviewableTake(current)))) return;
  patchReviewedBlock(current, change);
}

/** The blocks as the player sees them: the kept part of the take each block sounds, and whether it sounds at all. */
function transportOf(p: SpeechProject): TransportBlock[] {
  return p.chapters.flatMap((c) => c.blocks.map((b) => {
    const take = currentPlaybackTake(p, b);
    // The player sounds the part of the take the block keeps: a take whose edges were moved counts from its cut.
    const duration = take ? (take.cut ? Math.max(0, take.cut[1] - take.cut[0]) : take.duration) : null;
    const skipped = !take;
    return { id: b.id, speaker: b.speaker, text: b.text, duration, pauseAfter: b.pause_ms, from: take?.cut ? take.cut[0] : null, skipped, chapter: c.id };
  }));
}

/** Where a block sits: its chapter and index, for edits that move or cut blocks. */
function locate(p: SpeechProject, id: string): [number, number] | null {
  for (let c = 0; c < p.chapters.length; c++) {
    const i = p.chapters[c].blocks.findIndex((b) => b.id === id);
    if (i >= 0) return [c, i];
  }
  return null;
}

const WIDE = "(min-width: 1280px)";
/** The stored row-retention list prunes ids whose blocks were deleted (the Delete key handler runs before it is declared). */
const FORGET_ROWS = "speech:forget-rows";
/** A slider drag sends many moments: a seek restarts the take it lands in, so the player follows the latest one only. */
const SEEK_THROTTLE_MS = 120;
/** The inter-block pause is waited in slices of this length, so holding it can keep the part that is left. */
const GAP_SLICE_MS = 250;
// A request can outlive its editor. The local token identifies the attempt
// without retaining the dialog, file or server operation ID.
const detachedBookApplies = new Map<string, symbol>();
const bookRefusals = new Set([
  "project_changed", "book-refused", "book-invalid-selection", "book-import-cancelled",
  "book-import-active", "invalid_revision", "bad_request", "forbidden",
  "http_400", "http_403", "http_413", "http_415", "http_422",
]);

// BookImport calls the shared transport immediately after its void barrier.
// Bind just that submission, not subsequent unconditional uses of this preview.
function bindBookRevision(pid: string, preview: string, dryRun: boolean, rev: number, onRefused: () => void) {
  const send = speechApi.fromBook;
  const restore = () => {
    if (speechApi.fromBook === submit) speechApi.fromBook = send;
  };
  const submit: typeof send = (body, request) => {
    if (body.into !== pid || body.id !== preview || body.dry_run !== dryRun) return send(body, request);
    restore();
    const confirmed = { ...body, rev };
    return send(confirmed, request).catch((problem: unknown) => {
      if (!dryRun && problem instanceof ApiError && bookRefusals.has(problem.code)) onRefused();
      throw problem;
    });
  };
  speechApi.fromBook = submit;
  return restore;
}

function bookCloseButton(dialog: HTMLElement | null) {
  return dialog?.querySelector("#book-title")?.parentElement?.querySelector("button");
}

function bookCancelled(dialog: HTMLElement, cancelled: string) {
  return [...dialog.querySelectorAll('[role="status"]')].some(
    status => !status.closest("fieldset") && status.textContent === cancelled,
  );
}

/** Whether the window is wide enough for the block panel to stand beside the list. */
function useWide(): boolean {
  return useSyncExternalStore((change) => {
    const query = window.matchMedia(WIDE);
    query.addEventListener("change", change);
    return () => query.removeEventListener("change", change);
  }, () => window.matchMedia(WIDE).matches);
}

export default function ProjectEditor({ pid, onBack, unlinkTransport }: { pid: string; onBack: () => void; unlinkTransport?: UnlinkTransport }) {
  const model = useEditorModel(pid, onBack, unlinkTransport);
  return <ActingContext.Provider value={model.actingContext}>
    {renderEditor(model)}
    {model.project && !model.currentBook && <BatchAuditions key={`auditions-${pid}`} pid={pid}
      chapters={model.project.chapters} selected={model.selected} />}
    {model.groupStop && <ConfirmDialog danger title={model.t("speech.stopVoice")} confirmLabel={model.t("speech.stop")}
      message={model.t("pr036edit.group")} onConfirm={model.groupStop.confirm} onCancel={model.groupStop.cancel} />}
    {(model.pendingAutoplay || model.restarting) && <button type="button" onClick={model.stopSynth}
      className="fixed bottom-5 right-5 z-40 rounded-lg border border-[var(--color-warn)] bg-[var(--color-surface)] px-4 py-2 text-sm text-[var(--color-warn)] shadow-lg">
      {model.t("speech.stop")}
    </button>}
    {model.conflict && <VersionConflict key={`conflict-${pid}`} conflict={model.conflict} onResolve={model.resolveConflict} />}
    {model.unlinkDialog && <div data-author-unlink="">
      <ConfirmDialog danger title={model.t("fk019.detach")} confirmLabel={model.t("fk019.detach")}
        message={model.unlinkDialog.disabled ? model.t("speech.changedElsewhere") : model.t("fk019.confirm", { n: model.unlinkDialog.take })}
        disabled={model.unlinkDialog.disabled} onConfirm={model.unlinkDialog.confirm} onCancel={model.unlinkDialog.cancel} />
    </div>}
  </ActingContext.Provider>;
}

export type EditorModel = ReturnType<typeof useEditorModel>;
type Discovery = { snapshot: JobSnapshot; discoveryVersion: number };
type Verification = { jobs: JobSnapshot[]; version: number };
type Submission = {
  gate: Promise<void> | null;
  foreignJobs: Set<string>;
  dispatch?: { at: number; version: number; predecessors: Set<string>; baseline: boolean; searchUntil: number; append: boolean };
  adopted?: JobSnapshot;
  retry?: (result: Verification) => void;
  invalidate: () => void;
  terminals: Map<string, Discovery>;
};

function discoveryWindow(durationMs: number) {
  const at = Date.now();
  return { at, searchUntil: at + durationMs };
}

// A delayed response needs recent evidence, not every result ever seen in this session.
function rememberTerminal(submission: Submission, snapshot: JobSnapshot, discoveryVersion: number) {
  const history = submission.terminals;
  history.delete(snapshot.id);
  if (history.size >= 500) history.delete(history.keys().next().value!);
  history.set(snapshot.id, { snapshot, discoveryVersion });
}

// DELETE targets a number; only a view-only list difference needs full scope identity.
type QueueRemoval = QueuedSynth | number;
function withoutRemoved(queue: QueuedSynth[], removed: QueueRemoval[]) {
  if (!removed.length) return queue;
  return queue.filter(item => !removed.some(old => typeof old === "number" ? old === item.n : old.n === item.n && old.added === item.added &&
    old.scope.from === item.scope.from && old.scope.force === item.scope.force && old.scope.seed === item.scope.seed &&
    JSON.stringify(old.scope.ids) === JSON.stringify(item.scope.ids)));
}

// Bound the wait as well as the transport: a late response must not resume a timed-out continuation.
async function jobRead<T>(owner: AbortSignal, read: (signal: AbortSignal) => Promise<T>): Promise<T> {
  owner.throwIfAborted();
  const controller = new AbortController();
  const abort = () => controller.abort(owner.reason);
  owner.addEventListener("abort", abort, { once: true });
  const timer = window.setTimeout(() => controller.abort(new JobStreamError(studioI18n.t("common.streamLost"))), 5000);
  const { signal } = controller;
  try {
    const cancelled = new Promise<never>((_, reject) => {
      signal.addEventListener("abort", () => reject(signal.reason), { once: true });
    });
    return await Promise.race([read(signal), cancelled]);
  } finally {
    window.clearTimeout(timer);
    owner.removeEventListener("abort", abort);
  }
}

function useEditorModel(pid: string, onBack: () => void, unlinkTransport?: UnlinkTransport) {
  const { t, i18n } = useTranslation();
  const { project, error, saving, edit: writeEdit, undo: stepBack, redo: stepForward, canUndo, canRedo, flushStrict, reload: readProject, clearHistory, replace, conflict, resolveConflict,
    diagnosticActivity, isDiagnosticCurrent, spellSelected, spellingReady, cancelSpelling, unlinkManaged, installed, duplicateSelected, prepareStory } = useSpeechProject(pid);
  const acting = useActingSession(pid, installed);
  const audio = useRef<HTMLAudioElement | null>(null);
  const session = useMemo(() => new PlaybackSession(audio, pid), [pid]);
  const storyOwner = useRef<{ session: PlaybackSession; running: boolean } | null>(null);
  const [story, setStory] = useState<{ session: PlaybackSession; confirm: () => Promise<void>; cancel: () => void } | null>(null);
  const storyDialog = story?.session === session && !conflict ? story : null;
  const storyWriting = () => storyOwner.current?.session === session && storyOwner.current.running;
  const restart = useMemo(() => new RestartTake(pid), [pid]);
  const [restarting, setRestarting] = useState(false);
  type BookChoice = { session: PlaybackSession; file: File };
  type CompletedBook = { choice: BookChoice; preview: BookPreview };
  type Departure = { completed?: CompletedBook };
  type Selection = {
    latest: BookChoice;
    retiring: boolean;
    savedGeneration?: number;
    completed?: CompletedBook;
  };
  const bookChoice = useRef<BookChoice | null>(null);
  const activePreview = useRef<{ cancel: () => Promise<void> } | null>(null);
  const countedRevision = useRef<number | undefined>(undefined);
  const bookSubmission = useRef<symbol | null>(null);
  const releaseSubmission = useRef<(() => void) | null>(null);
  const pendingBook = useRef<Selection | null>(null);
  const preparingSession = useRef<PlaybackSession | null>(null);
  const departure = useRef<Departure | null>(null);
  const leavingSession = useRef<PlaybackSession | null>(null);
  const [bookHandoff, setHandoff] = useState<BookChoice | null>(null);
  const publication = useRef<{ attempt: symbol; preview: string | null; phase: "applying" | "uncertain" | "saved"; duringSave?: number } | null>(null);
  const bookDialog = useRef<HTMLDivElement>(null);
  const [book, setBook] = useState<{ choice: BookChoice; preview: BookPreview | null; guardEscape?: boolean } | null>(null);
  const currentBook = book?.choice.session === session ? book : null;
  const roleRequest = useRef<symbol | null>(null);
  const splitGeneration = useRef(0);
  // Keep the player's initial storage error visible for this session.
  const [storedContinuous] = useState(() => readContinuous(() => window.localStorage));
  const [jobError, setJobError] = useState<string | null>(storedContinuous.error);
  // Already running actions finish normally, including their edits. Count
  // and apply drain them before flushing the existing document writer.
  const pendingEdits = useRef(new Set<Promise<void>>());
  useLayoutEffect(() => {
    const actions = pendingEdits.current;
    return () => { actions.clear(); };
  }, [session]);
  async function editingAction(action: () => Promise<void>) {
    if (!session.active || bookDialog.current || storyWriting()) return;
    const work = action();
    pendingEdits.current.add(work);
    try { await work; } finally { pendingEdits.current.delete(work); }
  }
  const latestProject = useRef(project);
  // The writer changes its current snapshot synchronously, before React publishes the next project.
  const edit = useCallback((change: Parameters<typeof writeEdit>[0], separate = false) => {
    splitGeneration.current++;
    const tracked = (draft: SpeechProject) => {
      const next = change(draft);
      latestProject.current = next;
      return next;
    };
    if (separate) expressionEdit<SpeechProject>(writeEdit, tracked);
    else writeEdit(tracked);
  }, [writeEdit]);
  const undo = useCallback(() => {
    if (bookDialog.current || storyOwner.current?.running) return;
    splitGeneration.current++;
    stepBack();
  }, [stepBack]);
  const redo = useCallback(() => {
    if (bookDialog.current || storyOwner.current?.running) return;
    splitGeneration.current++;
    stepForward();
  }, [stepForward]);
  const reload = useCallback(() => { splitGeneration.current++; return readProject(); }, [readProject]);
  useLayoutEffect(() => () => { roleRequest.current = null; }, [pid]);
  const [job, setJob] = useState<{ id: string; ids: string[] | null; suffix?: string[] | null; forced?: boolean; candidates?: ReadonlySet<string>; submittedAt?: number; completion?: Promise<void> } | null>(null);
  const [groupTarget, setGroupTarget] = useState(job);
  const [stoppingJob, setStoppingJob] = useState<string | null>(null);
  const [pendingAutoplay, setPendingAutoplay] = useState(false);
  const latestJob = useRef(job);
  const cancelling = useRef(job);
  const jobObserver = useRef<AbortController | null>(null);
  const retiring = useRef(new Set<AbortController>());
  const submitting = useRef<Submission | null>(null);
  const knownSynth = useRef<Set<string> | null>(null);
  const pendingOutcomes = useRef(new Set<string>());
  const confirmedScopes = useRef(new Map<string, NonNullable<typeof job>>());
  const adoptedRun = useRef<{
    submission: Submission | null; observer: AbortController; completion: Promise<void>;
    restoreScope: (owner: NonNullable<typeof job>) => void;
  } | null>(null);
  const submissionEpoch = useRef(0);
  const recovery = useRef<((found: Discovery | undefined) => void) | null>(null);
  const replacement = useRef<string | null>(null);
  const pendingNotice = useRef<{ id: string | null; decision: Promise<void>; settle: () => void; terminal?: boolean; completed?: string; streamError?: string } | null>(null);
  const peeking = useRef<string | null>(null);
  const handoff = useRef<AbortController | null>(null);
  const [jobRevision, refreshJobs] = useState(0);
  const discoveryRequest = useRef<{ reconnect: boolean } | null>(null);
  const [discoveryError, setDiscoveryError] = useState<string | null>(null);
  const [queueError, setQueueError] = useState<{ owner: NonNullable<typeof job>; session: PlaybackSession; message: string } | null>(null);
  const listenRevision = useRef(0);
  const [waitingForJob, setWaitingForJob] = useState<string | null>(null);
  const [autoplayView, setAutoplayView] = useState<AutoplaySnapshot | null>(null);
  const generation = useRef(0);
  const committedWriter = useRef(isDiagnosticCurrent);
  const waitingForCommit = useRef<(() => void) | null>(null);
  const [, requestCommit] = useState(0);
  useLayoutEffect(() => { latestProject.current = project; }, [project]);
  useLayoutEffect(() => {
    committedWriter.current = isDiagnosticCurrent;
    if (!waitingForCommit.current) return;
    // Speech flushes settle writes, but a job-triggered refresh can still be reading.
    if (diagnosticActivity.isBusy() && !error && !conflict) return;
    waitingForCommit.current?.();
    waitingForCommit.current = null;
  });
  const afterSave = useMemo(() => savedProjectAction(flushStrict, (message) => {
    if (session.active) setJobError(message);
  }), [flushStrict, session, setJobError]);
  const leaveProject = async () => {
    restart.clear();
    setRestarting(false);
    if (bookDialog.current || departure.current) return;
    departure.current = {};
    if (leavingSession.current === session) return;
    leavingSession.current = session;
    try {
      // A file selection supersedes Back. If Back wins again, give it its
      // own flush once the previous invocation releases the transition key.
      while (session.active && departure.current) {
        const leaving: Departure = departure.current;
        await afterSave("back", () => {
          if (!session.active || departure.current !== leaving) return;
          closeBook();
          onBack();
        });
        if (departure.current !== leaving) continue;
        departure.current = null;
        if (session.active && leaving.completed) setBook(leaving.completed);
      }
    } finally {
      if (leavingSession.current === session) leavingSession.current = null;
    }
  };
  const [playing, setPlaying] = useState<string | null>(null);
  const [sounding, setSounding] = useState<Take | null>(null);
  const playingTake = sounding?.n ?? null;
  const [preview, setPreview] = useState(false);
  const [remaining, setQueue] = useState<string[]>([]);
  const followTail = useRef(false);
  const [settings, setSettings] = useState(false);
  const [exporting, setExporting] = useState(false);
  const [dictionary, setDictionary] = useState(false);
  const [searching, setSearching] = useState(false);
  const [found, setFound] = useState<{ re: RegExp | null; current: string | null }>({ re: null, current: null });
  const onFound = useCallback((re: RegExp | null, current: string | null) => setFound({ re, current }), [setFound]);
  // стабильная ссылка для окна словаря: новый колбэк на каждый рендер — лишняя зависимость его эффектов
  const onDictionarySaved = reload;
  const [timelineOpen, setTimelineOpen] = useState(false);
  const [musicOpen, setMusicOpen] = useState(false);
  const [history, setHistory] = useState(false);
  const [castOpen, setCastOpen] = useState(false);
  const simple = useSimpleMode();
  const keys = useShortcuts();
  const { listing: library } = useVoices();
  // the character's variants (angry, whispering) a block can speak with, from the voice it gets from its speaker
  const variantsFor = (b: Block): { base: string; inherited: string | null; list: { name: string; variant: string }[] } | null => {
    if (!project) return null;
    const inherited = voiceOf(project, { ...b, voice: null });
    const own = voiceOf(project, b);
    if (!own) return null;
    const base = library?.voices.find((v) => v.name === own)?.card.variant_of || own;
    const list = (library?.voices ?? []).filter((v) => v.card.variant_of === base).map((v) => ({ name: v.name, variant: v.card.variant }));
    return list.length ? { base, inherited, list } : null;
  };
  const [exported, setExported] = useState(false);
  const [linting, setLinting] = useState(false);
  const [quality, setQuality] = useState(false);
  const [comparing, setComparing] = useState<string | null>(null);
  const [casting, setCasting] = useState(false);
  const [splitting, setSplitting] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const castCharacters = async () => {
    if (!project || roleRequest.current || conflict || !session.active) return;
    const request = Symbol();
    roleRequest.current = request;
    setCasting(true);
    try {
      if (!(await askDirector()) || roleRequest.current !== request) return;
      await flushStrict();
      for (const c of project.chapters) {
        if (roleRequest.current !== request) return;
        const { job_id } = await speechApi.castChapter(pid, c.id);
        if (roleRequest.current !== request) return;
        await followJob(job_id, "cast");
      }
    } catch (e) {
      if (roleRequest.current === request && !(e instanceof JobCancelledError)) setJobError(errorText(e));
    } finally {
      if (roleRequest.current === request) {
        roleRequest.current = null;
        setCasting(false);
      }
    }
  };
  const [enriching, setEnriching] = useState(false);
  const director = useRef<PlaybackSession | null>(null);
  const [shownReview, setShownReview] = useState<ReviewFilter>("all");
  // A long book: show only the blocks that still need work, one state, or what the search finds.
  const [shownState, setShownState] = useState<StatusFilter>("all");
  const [filterQuery, setFilterQuery] = useState("");
  const [matchAt, setMatchAt] = useState(0);
  const [stageView, setStageView] = useState<{ stage: BookStage; fact: BookStageFact } | null>(null);
  const [returnSelection, setReturnSelection] = useState<string[]>([]);
  const [enriched, setEnriched] = useState<{ changes: EnrichChange[]; refused: number; mode: EnrichMode } | null>(null);
  /** The director's tags for the selected blocks, or every block: shown to keep or drop before anything changes. */
  const enrich = async (ids: string[] | null, mode: "tags" | "punctuation" = "tags") => {
    if (!session.active || director.current || storyWriting()) return;
    director.current = session;
    setEnriching(true);
    try {
      if (!(await askDirector()) || !session.active) return;
      await flushStrict();
      if (!session.active) return;
      const { job_id } = await speechApi.enrich(pid, ids, mode);
      const result = await followJob(job_id, "enrich") as { changes: EnrichChange[]; refused: number };
      if (session.active) setEnriched({ ...result, mode });
    } catch (e) {
      if (session.active && !(e instanceof JobCancelledError)) setJobError(errorText(e));
    } finally {
      if (director.current === session) { director.current = null; setEnriching(false); }
    }
  };
  const [asking, setAsking] = useState<{ mode: "extend" | "rewrite"; error: string | null } | null>(null);
  /** The director asked inside the project: the script's next lines are added after the last block, the chosen blocks
   * worded anew are shown to keep or drop. Either is one edit, so Undo takes it back. */
  const direct = (text: string, minutes: number) => editingAction(async () => {
    if (!asking || director.current) return;
    const mode = asking.mode;
    if (mode === "extend" && !latestProject.current?.chapters.some(chapter =>
      chapter.blocks.some(b => !b.hidden && b.text.trim()))) return;
    director.current = session;
    setEnriching(true);
    setAsking({ mode, error: null });
    try {
      if (!(await askDirector()) || !session.active) return;
      await flushStrict();
      if (!session.active) return;
      const source = latestProject.current;
      if (!source || (mode === "extend" && !blockList(source).some(b => !b.hidden && b.text.trim()))) {
        throw new Error(t("speech.changedElsewhere"));
      }
      if (mode === "rewrite") {
        const { job_id } = await speechApi.enrich(pid, selected, "rewrite", text);
        const result = await followJob(job_id, "enrich") as { changes: EnrichChange[]; refused: number };
        if (!session.active) return;
        setEnriched({ ...result, mode });
      } else {
        const { job_id } = await speechApi.extend(pid, minutes, text);
        const { lines } = (await followJob(job_id, "write")) as { lines: { speaker: string; text: string; direction: string }[] };
        if (!session.active) return;
        if (!latestProject.current || source.chapters[0]?.id !== latestProject.current.chapters[0]?.id) {
          throw new Error(t("speech.changedElsewhere"));
        }
        edit((p) => {
          // a whole-text replacement by another window may have cleared every chapter while this job ran: the lines the
          // director wrote still belong in the project, in a chapter of their own
          if (!p.chapters.length) p.chapters.push({ id: newId(), title: "", blocks: [] });
          const last = p.chapters[p.chapters.length - 1];
          for (const l of lines) last.blocks.push({ id: newId(), speaker: l.speaker, voice: null, text: l.text, direction: l.direction, pause_ms: null, hidden: false, takes: [], active: null, pinned: null, error: null, note: "", marker: "", start: null, end: null });
          return p;
        });
      }
      setAsking(null);
    } catch (e) {
      if (session.active && !(e instanceof JobCancelledError)) setAsking({ mode, error: errorText(e) });
    } finally {
      if (director.current === session) { director.current = null; setEnriching(false); }
    }
  });
  // The selected blocks that still exist: a whole-text replacement made by another window or an agent reloads the
  // chapters under this one, and the removed ids must not stay and act on the new list.
  const [selectedIds, setSelected] = useState<string[]>([]);
  const blocks = useMemo(() => (project ? blockList(project) : []), [project]);
  // id -> flat index, so the block list does not do blocks.indexOf(b) per row (O(n^2) on 5000+ block books)
  const blockIndex = useMemo(() => new Map(blocks.map((b, i) => [b.id, i])), [blocks]);
  const transport = acting?.unlink ?? unlinkTransport;
  const lease = useMemo(() => ({ pid, transport }), [pid, transport]);
  const liveLease = useRef(lease);
  useLayoutEffect(() => { liveLease.current = lease; }, [lease]);
  const [unlink, setUnlink] = useState<{
    lease: typeof lease; book: SpeechProject; expected: ManagedTakeState; opener: HTMLButtonElement;
  } | null>(null);
  const submitted = useRef<typeof unlink>(null);
  const closeUnlink = () => {
    setUnlink(null);
    if (unlink?.opener.isConnected) unlink.opener.focus();
  };
  const unlinkDialog = unlink && unlink.lease.pid === pid && {
    take: unlink.expected.take,
    disabled: unlink.lease !== lease || unlink.book !== project || !isDiagnosticCurrent(),
    cancel: closeUnlink,
    confirm: async () => {
      if (submitted.current === unlink) return;
      if (!session.active || unlink.lease !== liveLease.current || !unlink.lease.transport
        || unlink.book !== latestProject.current || !isDiagnosticCurrent()) throw new Error(t("speech.changedElsewhere"));
      submitted.current = unlink;
      try {
        await flushStrict();
        if (!session.active || unlink.lease !== liveLease.current || unlink.book !== latestProject.current
          || !isDiagnosticCurrent()) throw new Error(t("speech.changedElsewhere"));
        await unlinkManaged(unlink.expected, crypto.randomUUID(), unlink.lease.transport);
      } catch {
        if (session.active) setJobError(t("fk019.failed"));
      } finally {
        if (session.active) closeUnlink();
      }
    },
  };
  if (unlink && unlink.lease.pid !== pid) setUnlink(null);
  const takeAccess = (id: string, n: number): TakeAccess | null => {
    if (!project) return { reason: t("fk019.unknown") };
    if (!project.performance && project._managed_takes === undefined) return null;
    const state = managedTakeState(project, id, n);
    if (state === undefined || ((project.performance || project._managed_takes?.length) && !isDiagnosticCurrent())) {
      return { reason: t("fk019.unknown") };
    }
    if (!state) return null;
    if (!state.managed) return { reason: t("fk019.historical") };
    return {
      reason: t("fk019.managed"), managed: true,
      open: lease.transport && (!acting || acting.context.scopes.get(state.block_id)?.linkedTakes.includes(state.take)) ? opener => {
        if (!session.active || liveLease.current !== lease || !isDiagnosticCurrent() || latestProject.current !== project) return;
        setUnlink({ lease, book: project, expected: { ...state }, opener });
      } : undefined,
    };
  };
  const locked = (b: Block) => [b.active, b.pinned, b.approved_take].some(n => n != null && takeAccess(b.id, n) !== null)
    || (!!project?.performance && (!Array.isArray(project._managed_takes) || !isDiagnosticCurrent()));
  const canAssign = (id: string) => {
    const index = blockIndex.get(id);
    return index !== undefined && !locked(blocks[index]);
  };
  const historyAccess = (row: HistoryTake) => {
    const index = blockIndex.get(row.block);
    const b = index === undefined ? undefined : blocks[index];
    if (row.pid !== pid || !b || !b.takes.some(item => item.n === row.n && item.file === row.file && item.created === row.created)) {
      return { reason: t("fk019.unknown") };
    }
    return takeAccess(row.block, row.n);
  };
  const selected = selectedIds.filter((id) => blockIndex.has(id));
  const [recast, setRecast] = useState<{ speaker: string; to: string | null } | null>(null);
  const [anchor, setAnchor] = useState<string | null>(null);
  const activeBlock = useRef<string | null>(null);
  useLayoutEffect(() => { activeBlock.current = null; }, [pid]);
  const [fragment, setFragment] = useState<string | null>(null);
  const { imports, rows: recordingRows } = useRecordingImports(session, {
    block: id => blocks[blockIndex.get(id) ?? -1],
    fragment,
    waiting: () => diagnosticActivity.isReading?.() || (!error && !conflict && diagnosticActivity.isBusy()),
    failed: !!error || !!conflict,
    changed: () => setJobError(t("speech.changedElsewhere")),
  });
  const [textDialog, setTextDialog] = useState(false);
  const spellRequest = useRef<symbol | null>(null);
  const [spelling, setSpelling] = useState(false);
  const selectionKey = JSON.stringify([...new Set(selected)].sort());
  const bookOpen = !!currentBook?.preview;
  useLayoutEffect(() => () => {
    if (spellRequest.current) {
      spellRequest.current = null;
      cancelSpelling();
      setSpelling(false);
    }
  }, [pid, selectionKey, cancelSpelling, conflict, textDialog]);
  const canSpell = spellingReady && !textDialog && !bookOpen && !!project && selected.length > 0 && numeralBlocks(project, selected).size > 0;
  const spellSelection = () => editingAction(async () => {
    if (!canSpell || spellRequest.current) return;
    const request = Symbol();
    spellRequest.current = request;
    setSpelling(true);
    setJobError(null);
    setNote(null);
    try {
      const n = await spellSelected([...selected], numeralLocale(i18n.language));
      if (request !== spellRequest.current || n === null) return;
      if (n > 0) splitGeneration.current++;
      setNote(n ? t("speech.spellNumeralsDone", { n: countText(n) }) : t("speech.spellNumeralsNone"));
    } catch (problem) {
      if (request === spellRequest.current) setJobError(errorText(problem));
    } finally {
      if (request === spellRequest.current) {
        spellRequest.current = null;
        setSpelling(false);
      }
    }
  });
  useLayoutEffect(() => { splitGeneration.current++; }, [project, conflict, textDialog]);
  const [menu, setMenu] = useState<{ left: number; top: number; id: string; target?: TagTarget } | null>(null);
  // The player runs the book as one when asked: blocks with the project pauses between them, on one scale.
  const [continuous, setContinuous] = useState(storedContinuous.on);
  const [lastPlayedId, setLastPlayedId] = useState<string | null>(null);
  const listening = useRef(false);
  const seekTimer = useRef<number | null>(null);
  const seekWanted = useRef<number | null>(null);
  const loaded = useRef<{ id: string; active: number | null; take: Take; at: number; pending: number | null } | null>(null);
  const gapLeft = useRef<number | null>(null);
  const gapTotal = useRef(0);
  // The pause being waited now and when it began: what is left of it is measured from the clock, never from a slice
  // counted before its timer ran.
  const gapWait = useRef<PauseWait | null>(null);
  /** Where the project's own scale stands during a pause between blocks: the transport draws its slider from it. */
  const [gapElapsed, setGapElapsed] = useState(0);

  const [synthQueue, setQueueList] = useState<QueuedSynth[]>([]);
  const queueSubmission = useRef(0);
  const [queueRevision, setQueueRevision] = useState(0);
  const publishedQueueTicket = useRef(0);
  const invalidatedQueueTicket = useRef(0);
  const acknowledgedRemoval = useRef(0);
  const removalTickets = useRef(new WeakMap<QueuedSynth[], number>());
  const queueRead = useRef<{ owner: NonNullable<typeof job>; controller: AbortController; ticket: number; refresh: boolean; removed: QueueRemoval[] } | null>(null);
  const [queueOpen, setQueueOpen] = useState(false);
  const [notes, setNotes] = useState<Record<string, { text: string; words: StressWord[] }>>({});
  const [stressing, setStressing] = useState<string[] | null>(null);
  const [stressMissing, setStressMissing] = useState(false);
  const volume = useRef(1);
  const rate = useRef(1);
  const [speed, setSpeed] = useState(1);
  const [paused, setPaused] = useState(false);
  const [panel, setPanel] = useState<string | null>(null);
  const [side, setSide] = useState<HTMLElement | null>(null);
  const menuRef = useRef<HTMLDivElement | null>(null);
  const menuReturn = useRef<HTMLElement | null>(null);
  const wide = useWide();
  const pushActivity = useStore((s) => s.pushActivity);

  useEffect(() => {
    const h = (e: KeyboardEvent) => {
      if (bookDialog.current || document.querySelector("[data-author-unlink] [role=alertdialog]")) return;
      if (matches(e, "search")) { e.preventDefault(); setSearching(true); return; }
      if (typingIn(e.target) && !(e.target instanceof HTMLTextAreaElement && e.target.dataset.expressionUndo)) return;
      if (matches(e, "undo")) { e.preventDefault(); undo(); }
      else if (matches(e, "redo") || comboOf(e) === "Ctrl+Y") { e.preventDefault(); redo(); }
    };
    window.addEventListener("keydown", h);
    return () => window.removeEventListener("keydown", h);
  }, [undo, redo]);
  // The menu is the newest window: Escape dismisses it before the bar or the dialog opened earlier, without pausing
  // the player a covering window would pause.
  useEscapeLayer(() => setMenu(null), menu !== null, false);
  useEffect(() => {
    if (!menu) return;
    const close = () => setMenu(null);
    const scrolled = (event: Event) => {
      if (event.target instanceof Node && menuRef.current?.contains(event.target)) return;
      close();
    };
    window.addEventListener("scroll", scrolled, true);
    window.addEventListener("resize", close);
    window.addEventListener(UI_SCALE_EVENT, close);
    return () => {
      window.removeEventListener("scroll", scrolled, true);
      window.removeEventListener("resize", close);
      window.removeEventListener(UI_SCALE_EVENT, close);
    };
  }, [menu]);
  // The menu takes the place of the browser's own context menu, so it takes the keyboard's focus and gives it back when
  // it closes: Shift+F10 on a row's button must reach the items instead of Enter toggling the panel underneath.
  useEffect(() => {
    if (!menu) return;
    const active = document.activeElement;
    if (active instanceof HTMLElement && !menuRef.current?.contains(active)) menuReturn.current = active;
    menuRef.current?.querySelector<HTMLButtonElement>('button[role="menuitem"]:not([disabled])')?.focus();
    return () => {
      const now = document.activeElement;
      const lost = !now || now === document.body || !(now as HTMLElement).isConnected;
      if (menuReturn.current?.isConnected && lost) menuReturn.current.focus();
    };
  }, [menu]);
  useEffect(() => {
    const h = (e: KeyboardEvent) => {
      if (!unclaimedDelete(e) || !selected.length || typingIn(e.target) || modalOpen()) return;
      // A block deleted elsewhere stays selected: only the selected blocks the project still holds count here. The
      // lookup is built once, so a Delete with most of a long book selected does not walk the block list per id.
      const held = project ? new Set(blockList(project).map((b) => b.id)) : null;
      const present = held ? selected.filter((id) => held.has(id)) : [];
      if (!held || !present.length) return;
      e.preventDefault();
      // the last block stays, as in the menu and the row: a selection that would empty the project keeps itself
      if (held.size <= present.length) return;
      let removed = 0;
      edit((p) => { removed = removeBlocks(p, present); return p; });
      if (!removed) return;
      // The stored retention list is pruned where it is declared: this effect runs before those declarations.
      window.dispatchEvent(new CustomEvent(FORGET_ROWS, { detail: present }));
      setSelected([]);
    };
    window.addEventListener("keydown", h);
    return () => window.removeEventListener("keydown", h);
  }, [selected, edit, project]);
  const [playbackPid, setPlaybackPid] = useState(pid);
  const reserved = useCallback(() => !!audio.current || listening.current || restart.pending, [restart]);
  const livePlayer = useLivePlayback(pid, reserved);
  const setSpeechEngine = useStore((s) => s.setSpeechEngine);
  const engines = useEngines();
  // the emotion tags the selected blocks' engines read, and one put at the start of each of those blocks
  const libraries = useMemo(() => new Map(engines?.map(caps => [caps.id, expressions(caps)] as const)), [engines]);
  const emotions = new Set<string>();
  if (project && selected.length) {
    const chosen = new Set(selected);
    for (const b of blockList(project)) {
      if (!chosen.has(b.id)) continue;
      libraries.get(engineOf(project, b))?.forEach(tag => {
        if (tag.category === "emotion") emotions.add(tag.value);
      });
    }
  }
  const setEmotion = (value: string) => {
    if (!value || !project) return;
    let done = 0, skipped = 0;
    edit((p) => {
      for (const b of blockList(p).filter((x) => selected.includes(x.id))) {
        const tags = libraries.get(engineOf(p, b));
        const next = tags && leadingEmotion(tags, b.text, value);
        if (next == null || next === b.text || b.review === "approved" || locked(b)) { skipped++; continue; }
        b.text = next;
        done++;
      }
      return p;
    }, true);
    pushActivity(t("speech.emotionApplied", { n: done, skipped }), "done");
  };
  const projectEngine = project ? engines?.find((e) => e.id === project.settings.engine)?.name ?? project.settings.engine : null;
  useEffect(() => {
    setSpeechEngine(projectEngine);
    return () => setSpeechEngine(null);
  }, [projectEngine, setSpeechEngine]);

  const speakers = useMemo(() => projectSpeakers(project), [project]);
  const tintOf = (s: string) => SPEAKER_TINTS[Math.max(0, speakers.indexOf(s)) % SPEAKER_TINTS.length];
  const stateOf = (b: Block): BlockState => project?.status?.[b.id]?.state ?? "pending";
  // While a completion run's queue plays, its read snapshot is the player's model: the editor's copy may still be behind
  // the takes the run wrote, and the transport, its scale and seeks must all describe what is actually heard.
  const playbackProject = useMemo(() => autoplayView?.pid === pid && project
    ? autoplayProject(autoplayView, project) : project, [autoplayView, project, pid]);
  const transportBlocks = useMemo<TransportBlock[]>(() => (playbackProject ? transportOf(playbackProject) : []), [playbackProject]);
  const playbackBlocks = useMemo(() => (playbackProject ? blockList(playbackProject) : []), [playbackProject]);
  const playbackById = useMemo(() => new Map(playbackBlocks.map((b) => [b.id, b])), [playbackBlocks]);
  const queue = useMemo(() => {
    if (!remaining.length || !playbackProject) return remaining;
    const ids = new Set(remaining);
    return playbackBlocks.filter(b => ids.has(b.id) && !b.hidden &&
      (currentPlaybackTake(playbackProject, b) || (job && waitingForJob === job.id && job.candidates?.has(b.id) &&
        playbackProject.status?.[b.id]?.state !== "skipped"))).map(b => b.id);
  }, [remaining, playbackBlocks, playbackProject, job, waitingForJob]);
  // An A/B audition or an older take is not the project's scale: it sounds on the block's own clock, as a stale-take
  // preview does.
  const current = playing && playbackProject ? currentPlaybackTake(playbackProject, playbackById.get(playing)) : null;
  const validSource = !!current && !!sounding && current.n === sounding.n && current.file === sounding.file &&
    current.key === sounding.key && current.created === sounding.created &&
    current.cut?.[0] === sounding.cut?.[0] && current.cut?.[1] === sounding.cut?.[1];
  const auditioning = !!playing && (preview || !validSource);
  const timeline = useMemo(
    () => timelineOf(transportBlocks, { pause_same_ms: playbackProject?.settings.pause_same_ms ?? 300, pause_switch_ms: playbackProject?.settings.pause_switch_ms ?? 600 }, continuous),
    [transportBlocks, playbackProject?.settings.pause_same_ms, playbackProject?.settings.pause_switch_ms, continuous],
  );
  const nextId = !playing && continuous ? queue[0] : null;
  const gap = useMemo(() => {
    if (!nextId || !playbackProject) return null;
    const before = transportBlocks.find(b => b.id === lastPlayedId);
    const next = transportBlocks.find(b => b.id === nextId);
    const total = before && next ? pauseAfter(before, next, playbackProject.settings) : 0;
    return { total, entry: timeline.entries.find(e => e.id === nextId) };
  }, [lastPlayedId, nextId, playbackProject, transportBlocks, timeline]);
  const waitAt = gap?.entry ? pausePosition(gap.entry, gap.total - gapElapsed) : null;
  const cancelSeek = useCallback(() => {
    if (loaded.current) loaded.current.pending = null;
    if (seekTimer.current !== null) window.clearTimeout(seekTimer.current);
    seekTimer.current = null;
    seekWanted.current = null;
  }, []);
  const toggleContinuous = () => {
    if (!session.active) return;
    const next = !continuous;
    cancelSeek();
    followTail.current = next && !auditioning;
    if (!next) {
      if (!playing) stopAudio();
      else {
        setWaitingForJob(null);
        setQueue([]);
      }
    } else if (playing && !auditioning && playbackProject && !queue.length) {
      const at = playbackBlocks.findIndex((b) => b.id === playing);
      setQueue(playbackBlocks.slice(at + 1).filter((b) => currentPlaybackTake(playbackProject, b)).map((b) => b.id));
    }
    setContinuous(next);
    const problem = writeContinuous(() => window.localStorage, next);
    if (problem) setJobError(problem);
  };
  // The deferred seek reads the player's state when it runs, not the render that scheduled it: a pause pressed during
  // the wait, or a covering layer that paused the sound, must keep it paused.
  const pausedNow = useRef(paused);
  // The pause between two blocks is timed on the project's own scale, and a seek that runs later needs that scale as it
  // is now: reading it from the effect's dependencies would restart the pause on every edit.
  const playbackNow = useRef({ timeline, playbackProject, playbackById });
  useLayoutEffect(() => {
    pausedNow.current = paused;
    playbackNow.current = { timeline, playbackProject, playbackById };
  });
  /** Jumps to a moment of the continuous player's scale: the block that holds it plays from its offset on. A drag sends
   * many moments, so the take restarts for the latest one rather than for every step of the slider. A seek while paused
   * loads that block where the moment says and leaves the player paused; a moment inside the pause between two blocks
   * waits what is left of that pause before the next one starts. */
  const seekToProject = (at: number) => {
    if (!session.active) return;
    if (auditioning && audio.current) {
      audio.current.currentTime = Math.max(0, Math.min(at, audio.current.duration || at));
      return;
    }
    seekWanted.current = Math.max(0, at);
    if (seekTimer.current !== null) return;
    setPendingAutoplay(false);
    restart.clear();
    setRestarting(false);
    const revision = ++listenRevision.current;
    seekTimer.current = window.setTimeout(() => {
      if (!session.active || revision !== listenRevision.current || seekTimer.current === null) return;
      seekTimer.current = null;
      const goal = seekWanted.current;
      seekWanted.current = null;
      if (goal === null) return;
      const { timeline, playbackProject, playbackById } = playbackNow.current;
      const hit = seekProject(timeline.entries, goal);
      if (!hit || !playbackProject) { stopAudio(); return; }
      const block = playbackById.get(hit.id);
      const take = currentPlaybackTake(playbackProject, block);
      if (!block || !take) { stopAudio(); return; }
      const from = timeline.entries.findIndex((entry) => entry.id === hit.id);
      followTail.current = continuous || followTail.current;
      const rest = followTail.current ? timeline.entries.slice(from + 1).map(entry => entry.id) : [];
      setWaitingForJob(null);
      // A seek into the pause after this block waits there instead of sounding the end of the block: the queue sets out
      // from the block after it, and the held listen stays held.
      if (continuous && hit.pauseLeft > 0) {
        livePlayer?.stop();
        session.release();
        listening.current = true;
        setLastPlayedId(hit.id);
        setPlaying(null);
        setSounding(null);
        setPaused(pausedNow.current);
        gapWait.current = null;
        gapTotal.current = timeline.entries[from].pause * 1000;
        gapLeft.current = hit.pauseLeft * 1000;
        setGapElapsed(gapTotal.current - gapLeft.current);
        setQueue(rest);
        return;
      }
      startTake(block, take, rest, (take.cut?.[0] ?? 0) + hit.offset, pausedNow.current);
    }, SEEK_THROTTLE_MS);
  };
  const counts = blocks.reduce<Record<string, number>>((acc, b) => { const s = stateOf(b); acc[s] = (acc[s] ?? 0) + 1; return acc; }, {});
  const displayCounts = useMemo(() => {
    let ready = 0;
    let skipped = 0;
    for (const block of blocks) {
      if (block.hidden || project?.status?.[block.id]?.state === "skipped") skipped++;
      else if (project && currentPlaybackTake(project, block)) ready++;
    }
    return { ready, skipped };
  }, [blocks, project]);
  const bookStages = useMemo(() => summarizeBookStages(project, engines), [project, engines]);
  const primarySelected = selected[0] ?? null;
  const stageResultIndex = stageView && selected.length === 1 && primarySelected
    ? bookStages.ids[stageView.fact].indexOf(primarySelected) : -1;
  const liveReturnSelection = useMemo(
    () => returnSelection.filter((id) => blockIndex.has(id)),
    [blockIndex, returnSelection],
  );
  // A row the reader is working in stays drawn whatever the filter says of its block: a status the save brings in must
  // not unmount the field that holds newer keystrokes. A row just inserted joins them until the caret leaves it.
  const [keptRows, setKeptRows] = useState<readonly string[]>([]);
  const releaseRow = useCallback((id: string) => setKeptRows((cur) => (cur.includes(id) ? cur.filter((x) => x !== id) : cur)), []);
  const retention = useRowRetention(releaseRow);
  const keepRow = useCallback((id: string) => {
    retention.cancel(id);
    setKeptRows((cur) => cur.includes(id) ? cur : [...cur, id]);
  }, [retention]);
  const forgetRows = useCallback((ids: readonly string[]) => {
    retention.forget(ids);
    setKeptRows((cur) => cur.some((id) => ids.includes(id)) ? cur.filter((id) => !ids.includes(id)) : cur);
  }, [retention]);
  const previousRows = useRef({ pid, blockIndex });
  useLayoutEffect(() => {
    const previous = previousRows.current;
    if (previous.pid === pid && previous.blockIndex === blockIndex) return;
    previousRows.current = { pid, blockIndex };
    if (previous.pid !== pid) setQuality(false);
    // An insertion can request retention before its first index arrives. Only forget rows that disappeared.
    const gone = (id: string) => previous.pid !== pid || (previous.blockIndex.has(id) && !blockIndex.has(id));
    const removed = keptRows.filter(gone);
    if (removed.length) forgetRows(removed);
    if (panel !== null && gone(panel)) setPanel(null);
    if (anchor !== null && gone(anchor)) setAnchor(null);
    if (menu && (previous.pid !== pid || !blockIndex.has(menu.id))) setMenu(null);
    if (selectedIds.some(gone)) setSelected(selectedIds.filter((id) => !gone(id)));
  }, [pid, blockIndex, keptRows, forgetRows, panel, anchor, selectedIds, menu]);
  const keptIds = useMemo(() => new Set(keptRows.filter((id) => blockIndex.has(id))), [keptRows, blockIndex]);
  useEffect(() => {
    const h = (e: Event) => forgetRows((e as CustomEvent<readonly string[]>).detail);
    window.addEventListener(FORGET_ROWS, h);
    return () => window.removeEventListener(FORGET_ROWS, h);
  }, [forgetRows]);
  // The filter is one walk over the blocks; the list itself then looks up the ids it shows.
  const shownBlocks = useMemo(
    () => visibleBlocks(blocks, (b) => project?.status?.[b.id]?.state ?? "pending", shownState, shownReview, filterQuery, keptIds),
    [blocks, project, shownState, shownReview, filterQuery, keptIds],
  );
  const shownOrder = useMemo(() => shownBlocks.map((b) => b.id), [shownBlocks]);
  const shownIds = useMemo(() => new Map(shownOrder.map((id, index) => [id, index])), [shownOrder]);
  // A jump asked for from outside the list — the search bar, the quality report, the timeline, another window — must
  // reach a block the filter hides: the filters that hide it are cleared, and the row is shown once the list has it.
  const [revealNonce, setRevealNonce] = useState(0);
  const [revealKeep, setRevealKeep] = useState<string | null>(null);
  const revealWant = useRef<{ id: string; focus?: boolean } | null>(null);
  const revealBlock = useCallback((id: string, how: { focus?: boolean } = {}) => {
    if (!shownIds.has(id)) {
      setShownState("all");
      setShownReview("all");
      setFilterQuery("");
      setMatchAt(0);
    }
    revealWant.current = { id, focus: how.focus };
    setRevealKeep(id);
    setRevealNonce((n) => n + 1);
  }, [shownIds, setShownState, setShownReview, setFilterQuery, setMatchAt, setRevealKeep, setRevealNonce]);
  useEffect(() => {
    const want = revealWant.current;
    if (!want || !shownIds.has(want.id)) return;
    const row = document.getElementById(rowId(want.id));
    if (!row || row.hasAttribute("data-cold-block")) return;
    revealWant.current = null;
    showBlockRow(want.id, { smooth: true, focus: want.focus });
  }, [revealNonce, revealKeep, shownIds]);
  if (revealKeep && !blockIndex.has(revealKeep)) setRevealKeep(null);
  // dnd-kit keeps its sortable items by the identity of the array: one walk per project or filter, not per list render.
  const chapterItemIds = useMemo(
    () => new Map((project?.chapters ?? []).map((c) => [c.id, c.blocks.filter((b) => shownIds.has(b.id)).map((b) => b.id)])),
    [project, shownIds],
  );
  const countOf = (f: StatusFilter) => f === "all" ? blocks.length
    : f === "problem" ? (counts.pending ?? 0) + (counts.stale ?? 0) + (counts.failed ?? 0)
    : counts[f] ?? 0;
  // Counts shown to the reader are written in the interface language, not as bare digits.
  const countText = (n: number) => n.toLocaleString(i18n.language);
  const jumpMatch = (step: 1 | -1) => {
    if (!shownBlocks.length) return;
    // The cursor follows the matches as filtered results shrink: a block becoming ready can take the last match away
    // while the cursor still points past it, and the step must wrap from the last match the list has.
    const at = Math.min(matchAt, shownBlocks.length - 1);
    const next = (at + step + shownBlocks.length) % shownBlocks.length;
    setMatchAt(next);
    showBlockRow(shownBlocks[next].id, { smooth: true });
  };
  const dirty = (counts.pending ?? 0) + (counts.stale ?? 0) + (counts.failed ?? 0);
  const paid = project && (project.settings.engine === "fal" || project.settings.engine === "runware") && project.settings.cloud_model ? project.settings.engine : null;
  const paidBlocks = paid && project ? blocks.filter((b) => ["pending", "stale", "failed"].includes(stateOf(b)) && engineOf(project, b) === paid) : [];
  const paidChars = paidBlocks.reduce((n, b) => n + b.text.length, 0);
  const [estimate, setCost] = useState<{ usd: number | null; exact: boolean | null } | null>(null);
  const cost = paid && project && paidBlocks.length ? estimate : null;
  const cloudModel = project?.settings.cloud_model;
  const cloudValues = project?.settings.cloud_values;
  const paidCount = paidBlocks.length;
  useEffect(() => {
    if (!paid || cloudModel == null || !paidCount) return;
    let alive = true;
    const timer = window.setTimeout(() => {
      cloudApi.estimate(paid, cloudModel, cloudValues ?? {}, paidCount, paidChars)
        .then((c) => { if (alive) setCost(c); }, () => { if (alive) setCost(null); });
    }, 400);
    return () => { alive = false; window.clearTimeout(timer); };
  }, [paid, cloudModel, cloudValues, paidCount, paidChars]);
  // the blocks a character's voice reaches: theirs, without a voice of their own
  const castBlocks = (speaker: string) => blocks.filter((b) => b.speaker === speaker && !b.voice && !b.hidden);
  const setCast = (speaker: string, v: string | null) => edit((p) => { if (v) p.cast[speaker] = v; else delete p.cast[speaker]; return p; });
  const castVoice = (speaker: string, v: string | null) => {
    if (castBlocks(speaker).some((b) => b.takes.length > 0)) setRecast({ speaker, to: v });
    else setCast(speaker, v);
  };
  const proposal = useEditProposal({
    pid, project, edit, flushStrict, canAssign,
    ready: () => session.active && !storyDialog && !error && !saving && !conflict && !job && !currentBook && !textDialog
      && latestProject.current === project && isDiagnosticCurrent(),
  });
  usePublishEditor({
    kind: "speech",
    pid,
    proposeEdits: proposal.proposeEdits,
    state: () => ({
      ...proposal.coordinates(),
      name: project?.name ?? null,
      blocks: blocks.map((b) => ({ id: b.id, speaker: b.speaker, text: b.text.slice(0, 160), state: stateOf(b), hidden: b.hidden, takes: b.takes.map((tk) => tk.n), active: activeTake(b)?.n ?? null })),
      selected,
      playing,
      voicing: !!job,
    }),
    select: (id) => {
      if (!blocks.some((b) => b.id === id)) return false;
      setSelected([id]);
      setAnchor(id);
      revealBlock(id);
      return true;
    },
    player: {
      state: () => {
        const a = playing ? audio.current : null;
        return { playing, take: playing ? playingTake : null, paused, queued: queue, position: a?.currentTime ?? null, duration: a && Number.isFinite(a.duration) ? a.duration : null, volume: volume.current, rate: rate.current };
      },
      play: ({ id, on, from, take }) => {
        if (from !== undefined) throw bridgeError("speech_from");
        if (!id && paused && (playing || queue.length)) return resumeAudio();
        if (!id) throw bridgeError("missing", { command: "player_play", field: "id" });
        const b = blocks.find((x) => x.id === id);
        if (!b) throw bridgeError("no_line", { id });
        if (on) return playFromHere(b.id);
        if (!activeTake(b)) throw bridgeError("no_take", { id });
        if (take === undefined) { playBlock(b, []); return; }
        if (!b.takes.some((tk) => tk.n === take)) throw bridgeError("no_such_take", { id, take });
        playBlock(b, [], take, playing === b.id ? audio.current?.currentTime ?? 0 : 0);
      },
      pause: () => pauseAudio(),
      seek: (seconds) => {
        const a = audio.current;
        if (!a || !playing) throw bridgeError("nothing_plays");
        a.currentTime = seconds;
      },
      set: ({ volume: level, rate, loop }) => {
        if (loop !== undefined) throw bridgeError("bad_value", { command: "player_set", field: "loop", expected: "a Listening recording open (a Speech project plays block by block)" });
        if (rate !== undefined && !RATES.includes(rate)) throw bridgeError("bad_value", { command: "player_set", field: "rate", expected: RATES.join(", ") });
        if (rate !== undefined) changeRate(rate);
        if (level === undefined) return;
        volume.current = level;
        if (audio.current) audio.current.volume = level;
      },
    },
  });

  const resetListen = useCallback(() => {
    setPendingAutoplay(false);
    setWaitingForJob(null);
    setPlaying(null);
    setSounding(null);
    setPreview(false);
    setPaused(false);
    setQueue([]);
    setLastPlayedId(null);
    setAutoplayView(null);
    setGapElapsed(0);
  }, []);
  const clearListen = useCallback(() => {
    loaded.current = null;
    listenRevision.current++;
    listening.current = false;
    followTail.current = false;
    gapLeft.current = null;
    gapWait.current = null;
    cancelSeek();
  }, [cancelSeek]);
  const stopAudio = useCallback(() => {
    if (!session.active) return;
    restart.clear();
    setRestarting(false);
    livePlayer?.stop();
    session.release();
    clearListen();
    resetListen();
  }, [clearListen, resetListen, session, livePlayer, restart]);

  // Reconcile the transport before publishing it; the layout cleanup owns the actual audio element.
  if (playbackPid !== pid) {
    setPlaybackPid(pid);
    setFragment(null);
    setStageView(null);
    setReturnSelection([]);
    setDiscoveryError(null);
    setTextDialog(false);
    setCasting(false);
    setSplitting(false);
    setNote(null);
    setJob(null);
    setStoppingJob(null);
    setQueueList([]);
    setJobError(null);
    resetListen();
  } else if (playing && !preview && !validSource) {
    setPlaying(null);
    setSounding(null);
  } else if (!playing && !queue.length && (lastPlayedId !== null || waitingForJob !== null)) {
    resetListen();
  }
  useLayoutEffect(() => {
    session.mount((error) => {
      stopAudio();
      setJobError(errorText(error));
    });
    // Mount-time reset of the restart latch paired with the ref resets below.
    // eslint-disable-next-line react-hooks/set-state-in-effect
    setRestarting(false);
    generation.current++;
    director.current = null;
    storyOwner.current = null;
    setStory(null);
    setEnriching(false);
    setAsking(null);
    setEnriched(null);
    latestJob.current = null;
    submitting.current = null;
    knownSynth.current = null;
    pendingOutcomes.current.clear();
    confirmedScopes.current.clear();
    adoptedRun.current = null;
    replacement.current = null;
    peeking.current = null;
    return () => {
      restart.clear();
      generation.current++;
      submissionEpoch.current++;
      submitting.current?.invalidate();
      waitingForCommit.current?.();
      pendingNotice.current?.settle();
      jobObserver.current?.abort();
      jobObserver.current = null;
      for (const observer of retiring.current) observer.abort();
      retiring.current.clear();
      handoff.current?.abort();
      handoff.current = null;
      session.unmount();
      setPendingAutoplay(false);
      clearListen();
    };
  }, [session, clearListen, stopAudio, restart]);
  // A pause between two blocks is part of the listen: with no block sounding the pause is the transport's to hold.
  const pauseAudio = () => {
    if (!session.active) return;
    if (audio.current) session.pause();
    else if (!queue.length) return;
    else if (gapWait.current) {
      // What has not run of the pause waits with the held listen; the wait is over, so a second hold cannot shrink it.
      gapLeft.current = pauseLeftNow(gapWait.current);
      setGapElapsed(gapTotal.current - gapLeft.current);
      gapWait.current = null;
    }
    pausedNow.current = true;
    setPaused(true);
  };
  const pauseLatest = useRef(pauseAudio);
  useEffect(() => { pauseLatest.current = pauseAudio; });
  useEffect(() => {
    // A covering window that opens now is the newest window: the block menu, with its backdrop above the others, goes
    // first, and the sound pauses with it.
    const pause = () => {
      if (seekTimer.current === null) {
        setPendingAutoplay(false);
        listenRevision.current++;
      }
      setMenu(null);
      pauseLatest.current();
    };
    window.addEventListener(LAYER_OPENED, pause);
    return () => window.removeEventListener(LAYER_OPENED, pause);
  }, []);
  const resumeAudio = () => {
    if (!session.active) return;
    if (!audio.current) {
      if (queue.length) setPaused(false);
      return;
    }
    if (playing && !preview && !validSource) { stopAudio(); return; }
    pausedNow.current = false;
    setPaused(false);
    session.play();
  };
  useEffect(() => {
    const toggle = (e: KeyboardEvent) => {
      if (!session.active || menu || bookDialog.current || storyOwner.current) return;
      if (listening.current && !drag.current && !restart.pending && navigationArrow(e)) {
        // The keydown listener runs after render, when navigate (declared later for hook ordering) is initialized.
        // eslint-disable-next-line react-hooks/immutability
        if (navigate(e.key)) e.preventDefault();
        return;
      }
      if (!transportSpace(e)) return;
      if (audio.current || queue.length) {
        e.preventDefault();
        if (paused) resumeAudio();
        else pauseAudio();
      } else if (livePlayer?.speaking || livePlayer?.paused) {
        e.preventDefault();
        void livePlayer.togglePause().catch(error => {
          if (session.active) setJobError(errorText(error));
        });
      }
    };
    window.addEventListener("keydown", toggle);
    return () => window.removeEventListener("keydown", toggle);
  });
  const editSpoken = () => {
    const b = playing ? blocks.find((x) => x.id === playing) : null;
    if (!b) return;
    const take = b.takes.find((tk) => tk.n === playingTake) ?? activeTake(b);
    const word = take && (!take.text || take.text === b.text) ? wordAt(wordTimes(b.text, take.duration, take.qc?.timed), audio.current?.currentTime ?? 0) : null;
    pauseAudio();
    // The row can be filtered out or lazily unrendered: the edit reveals it first, then takes the caret to the sentence
    // being read once the row exists.
    const open = (tries: number) => {
      const field = document.getElementById(`block-${b.id}`)?.querySelector<HTMLTextAreaElement>("textarea");
      if (!field) {
        if (tries <= 0) return;
        if (tries === 12) revealBlock(b.id);
        window.setTimeout(() => open(tries - 1), 50);
        return;
      }
      field.scrollIntoView({ block: "center" });
      field.focus();
      if (word) field.setSelectionRange(...sentenceAt(b.text, word[0]));
    };
    open(12);
  };
  const changeRate = (r: number) => {
    rate.current = r;
    setSpeed(r);
    if (audio.current) audio.current.playbackRate = r;
  };
  const takeSrc = useCallback((b: Block, take: Take) => {
    const fx = latestProject.current ? fxOf(latestProject.current, b) : null;
    const url = speechApi.takeUrl(session.pid, take.file, fx, b.mix, take.cut, latestProject.current?.settings.loudness);
    return `${url}${url.includes("?") ? "&" : "?"}n=${take.n}`;
  }, [session]);
  const startTake = useCallback((b: Block, take: Take, rest: string[], at = 0, hold = false) => {
    if (!session.active) return;
    restart.clear();
    setRestarting(false);
    cancelSeek();
    livePlayer?.stop();
    const [from, to] = take.cut ?? [0, Infinity];
    session.load(takeSrc(b, take), volume.current, rate.current, Math.max(at, from), to, () => {
      loaded.current = null;
      setPlaying(null);
      setSounding(null);
      setPreview(false);
    });
    const source = { id: b.id, active: b.active, take, at: Math.max(at, from), pending: null as number | null };
    loaded.current = source;
    const element = audio.current!;
    if (element.readyState < HTMLMediaElement.HAVE_METADATA) {
      // PlaybackSession positions the initial cut first; an arrow pressed during loading supersedes it.
      element.addEventListener("loadedmetadata", () => {
        if (!session.active || audio.current !== element || loaded.current !== source || source.pending === null) return;
        const block = playbackNow.current.playbackById.get(source.id);
        const latest = block?.takes.find(candidate => candidate.n === take.n);
        if (block && block.active === source.active && !block.hidden && latest && sameRecording(latest, take) &&
            latest.cut?.[0] === take.cut?.[0] && latest.cut?.[1] === take.cut?.[1] &&
            latest.text === block.text && latest.text === take.text && latest.qc?.text_checked &&
            JSON.stringify(latest.qc.timed) === JSON.stringify(take.qc?.timed)) element.currentTime = source.pending;
      }, { once: true });
    }
    element.addEventListener("seeked", () => { source.pending = null; });
    setPlaying(b.id);
    setSounding(take);
    pausedNow.current = hold;
    setPaused(hold);
    gapWait.current = null;
    gapLeft.current = null;
    setGapElapsed(0);
    listening.current = true;
    setLastPlayedId(b.id);
    setQueue(rest);
    // A seek made while paused loads and positions the take; the sound starts only when the reader resumes.
    if (hold) return;
    session.play();
  }, [session, livePlayer, cancelSeek, takeSrc, restart]);

  const playMedia = (file: string, [from, to]: [number, number]) => {
    if (!session.active) return;
    stopAudio();
    session.load(speechApi.mediaUrl(pid, file), volume.current, rate.current, from, to, stopAudio);
    session.play();
  };

  const playBlock = (b: Block, rest: string[], n?: number, at = 0, hold = false) => {
    const take = n == null ? activeTake(b) : b.takes.find((tk) => tk.n === n);
    if (!session.active || !take?.file.trim()) return;
    stopAudio();
    setPreview(true);
    followTail.current = rest.length > 0;
    startTake(b, take, rest, at, hold);
  };

  const confirmRemoval = useCallback((removed: QueueRemoval[], scope: "single" | "empty" | "all" = "single", started = Infinity) => {
    if (!job || !session.active || latestJob.current !== job || !jobObserver.current) return;
    // A clear covers unseen scopes too, but a late response must not erase a subsequent submission.
    if (!Number.isFinite(started) && queueRevision !== queueSubmission.current) return;
    if (Number.isFinite(started)) invalidatedQueueTicket.current = Math.max(invalidatedQueueTicket.current, started);
    const pending = queueRead.current;
    const cutoff = scope === "single" && Number.isFinite(started)
      ? jobProgressVersion() : started;
    if (Number.isFinite(cutoff)) acknowledgedRemoval.current = Math.max(acknowledgedRemoval.current, cutoff);
    if (scope !== "single") {
      if (queueRead.current?.owner === job && queueRead.current.ticket < started) {
        queueRead.current.controller.abort();
        queueRead.current = null;
      }
      if (scope === "all" && publishedQueueTicket.current < started) {
        setQueueList([]);
        return;
      }
    }
    if (!removed.length) return;
    if (publishedQueueTicket.current >= cutoff) return;
    setQueueList(current => withoutRemoved(current, removed));
    // Invalidate these identities in an outstanding read without dropping newer scopes it may carry.
    if (pending?.owner === job && pending.ticket < cutoff) pending.removed.push(...removed);
  }, [job, session, queueRevision, setQueueList]);
  useLayoutEffect(() => {
    if (job) return onQueueRemoved(pid, (n, started) => {
      removalTickets.current.set(synthQueue, started);
      if (n == null) confirmRemoval(synthQueue, "all", started);
      else confirmRemoval([n], "single", started);
    });
  }, [pid, job, synthQueue, confirmRemoval]);
  const readQueue = useCallback(async (owner: NonNullable<typeof job>) => {
    const observer = jobObserver.current;
    if (!observer || observer.signal.aborted || latestJob.current !== owner) return;
    queueRead.current?.controller.abort();
    const controller = new AbortController();
    const read = { owner, controller, ticket: 0, refresh: false, removed: [] as QueueRemoval[] };
    queueRead.current = read;
    const signal = AbortSignal.any([observer.signal, controller.signal]);
    const current = () => session.active && !signal.aborted && latestJob.current === owner;
    try {
      do {
        read.refresh = false;
        read.ticket = jobProgressVersion();
        read.removed = [];
        try {
          const response = await jobRead(signal, request => bindQueueSignal(speechApi.queue(pid), request));
          // A GET requested during DELETE is dispatched after the acknowledgement.
          const dispatched = queueResponseTicket(response.queue);
          const ticket = dispatched ?? read.ticket;
          if (current() && ticket > Math.max(publishedQueueTicket.current, invalidatedQueueTicket.current)) {
            publishedQueueTicket.current = ticket;
            setQueueList(dispatched === undefined ? withoutRemoved(response.queue, read.removed) : response.queue);
            setQueueError(null);
          }
        } catch (error) {
          if (current()) setQueueError({ owner, session, message: errorText(error) });
        }
      } while (read.refresh && current());
    } finally {
      if (queueRead.current?.controller === controller) queueRead.current = null;
    }
  }, [pid, session]);
  useEffect(() => {
    if (!job) return;
    const tick = () => {
      if (queueRead.current?.owner !== job) void readQueue(job);
    };
    void tick();
    const timer = window.setInterval(tick, 2000);
    return () => {
      window.clearInterval(timer);
      if (queueRead.current?.owner === job) queueRead.current.controller.abort();
    };
  }, [job, readQueue]);
  useLayoutEffect(() => {
    if (!session.active || playing || !listening.current) return;
    if (audio.current) {
      session.release();
      cancelSeek();
    }
    if (!queue.length) {
      clearListen();
      return;
    }
    const resolve = (id: string) => {
      const { playbackProject: model, playbackById } = playbackNow.current;
      const b = playbackById.get(id);
      const take = model && currentPlaybackTake(model, b);
      const state = model?.status?.[id]?.state ?? "pending";
      const following = waitingForJob !== null && waitingForJob === latestJob.current?.id;
      const move = queueMove(b && !b.hidden ? { state, hasTake: !!take } : null, following, !following);
      return { b, take, move };
    };
    // The next block plays once the pause the project gives between the two has passed when the player is continuous.
    // While a voicing run may still give that block its take the queue looks at its head again instead of stopping:
    // the head has no timer of its own otherwise, and the queue would stall until something else moved it.
    const total = gap?.total ?? 0;
    const spent = gapLeft.current === null ? 0 : gapTotal.current - gapLeft.current;
    const pause = Math.max(0, total - spent);
    gapTotal.current = total;
    gapLeft.current = pause;
    // The pause is timed from the moment its wait began; a slice only says when to look at the clock again, so the
    // heard silence is exactly the pause the scale shows, a late timer does not stretch it, and a hold keeps the rest.
    // The player's speed applies to the silence too: the wait runs in real time at `rate`, while `pause` is project time.
    if (paused) return;
    const wait = startPause(pause, speed);
    gapWait.current = wait;
    let disposed = false;
    let timer = 0;
    const move = () => {
      if (disposed || !session.active || pausedNow.current || audio.current || seekTimer.current !== null) return;
      const [next, ...rest] = queue;
      const { b, take, move: queued } = resolve(next);
      if (queued === "play" && b && take) startTake(b, take, rest);
      else if (queued === "skip") setQueue(rest);
      else if (queued === "stop") stopAudio();
      else {
        // The head is still being voiced: the transport holds the position where it will start instead of falling back
        // to the end of the project while the queue polls.
        setGapElapsed(total);
        timer = window.setTimeout(move, QUEUE_POLL_MS);
      }
    };
    const slice = () => {
      const cur = gapWait.current;
      if (disposed || cur !== wait) return;
      const left = pauseLeftNow(cur);
      if (left <= 0) {
        gapWait.current = null;
        // The pause is spent, not absent: a hold while the queue is still waiting for the next take must not wait the
        // whole pause again. A block that starts, a stop or a new listen sets the ref where it belongs.
        gapLeft.current = 0;
        move();
        return;
      }
      gapLeft.current = left;
      setGapElapsed(total - left);
      timer = window.setTimeout(slice, Math.min(GAP_SLICE_MS, left / cur.rate));
    };
    timer = window.setTimeout(slice, Math.min(GAP_SLICE_MS, pause / speed));
    return () => {
      disposed = true;
      window.clearTimeout(timer);
      if (gapWait.current === wait) {
        gapLeft.current = pauseLeftNow(wait);
        gapWait.current = null;
      }
    };
  }, [playing, queue, startTake, gap, paused, stopAudio, speed, session, waitingForJob, cancelSeek, clearListen]);

  const retireControls = useCallback((finished: NonNullable<typeof job>) => {
    if (!session.active || latestJob.current !== finished || !jobObserver.current) return;
    jobObserver.current = null;
    setJob(null);
    setStoppingJob(null);
    setQueueList([]);
    setQueueOpen(false);
  }, [session, setQueueList, setQueueOpen]);
  const finishJob = useCallback((finished: NonNullable<typeof job>) => {
    if (!session.active || latestJob.current !== finished) return;
    pendingNotice.current?.settle();
    handoff.current?.abort();
    handoff.current = null;
    peeking.current = null;
    replacement.current = null;
    retireControls(finished);
    setPendingAutoplay(false);
    latestJob.current = null;
    refreshJobs(value => value + 1);
  }, [session, retireControls]);
  const observeSynth = useCallback(async (id: string, observer: AbortController, discovery?: Discovery) => {
    const { signal } = observer;
    const isCurrent = () => session.active && jobObserver.current === observer && latestJob.current?.id === id;
    const onConnection = (problem: JobStreamError | null) => {
      if (!signal.aborted && isCurrent()) setDiscoveryError(problem ? errorText(problem) : null);
    };
    // Keep the caller's scope and autoplay continuation alive while discovery reconnects.
    while (!signal.aborted) {
      const { searchUntil: retryAt } = discoveryWindow(5000);
      try {
        await followJob(id, "synth", { pid, signal, isCurrent, onConnection, recoverStream: true, ...discovery });
        return;
      } catch (error) {
        if (signal.aborted || !(error instanceof JobStreamError)) throw error;
        if (!isCurrent()) {
          await followJob(id, "synth", { pid, signal, isCurrent });
          return;
        }
        setDiscoveryError(errorText(error));
        discovery = await new Promise<Discovery | undefined>(resolve => {
          let timer: number | undefined;
          const abort = () => resume(undefined);
          const resume = (found: Discovery | undefined) => {
            unsubscribe();
            window.clearTimeout(timer);
            signal.removeEventListener("abort", abort);
            if (recovery.current === resume) recovery.current = null;
            resolve(found);
          };
          const unsubscribe = useStore.subscribe(state => {
            if (state.terminalJobs.has(id)) resume(undefined);
          });
          recovery.current = resume;
          if (useStore.getState().terminalJobs.has(id)) return resume(undefined);
          signal.addEventListener("abort", abort, { once: true });
          const delay = retryAt - Date.now();
          if (delay > 0) timer = window.setTimeout(() => refreshJobs(value => value + 1), delay);
          else refreshJobs(value => value + 1);
        });
        if (signal.aborted) throw error;
        const terminal = useStore.getState().terminalJobs.get(id);
        if (terminal) {
          if (isCurrent()) setDiscoveryError(null);
          if (terminal.status === "cancelled") throw new JobCancelledError();
          if (terminal.status === "error") throw jobFailure(terminal.error ?? discovery?.snapshot.error, terminal.kind);
          return;
        }
        if (!isCurrent()) {
          await followJob(id, "synth", { pid, signal, isCurrent, ...discovery });
          return;
        }
        if (!discovery) throw error;
      }
    }
  }, [pid, session]);
  const runSynth = async (scope: { ids?: string[]; from?: string; force?: boolean; seed?: number }, retry?: () => boolean) => {
    if (storyWriting()) return;
    if (!retry && restart.pending) {
      restart.clear();
      setRestarting(false);
    }
    const target = (p: SpeechProject) => {
      const block = blockList(p).find(b => b.id === scope.ids?.[0]);
      if (!block || block.hidden || p.status?.[block.id]?.state === "skipped" || pendingEdits.current.size)
        throw new Error(t("speech.changedElsewhere"));
      return block;
    };
    const allowed = () => {
      if (!project) return false;
      if (!project.performance && !project._managed_takes?.length) {
        return !latestProject.current?.performance && !latestProject.current?._managed_takes?.length;
      }
      const ids = scope.ids ? new Set(scope.ids) : null;
      const start = scope.from ? blockIndex.get(scope.from) : 0;
      return latestProject.current === project && start !== undefined && isDiagnosticCurrent()
        && !blocks.some((b, index) => index >= start && (!ids || ids.has(b.id)) && locked(b));
    };
    if (!allowed()) { setJobError(t("fk019.blocked")); return; }
    // Playback intent belongs to the click, even if another submission is still pending.
    const autoplayRevision = !retry && (playing || queue.length || audio.current) ? null : listenRevision.current;
    const epoch = submissionEpoch.current;
    const canSubmit = () => session.active && submissionEpoch.current === epoch;
    if (!latestProject.current || !canSubmit() || (stoppingJob && !retry)) return;
    while (submitting.current?.gate) {
      await submitting.current.gate;
      if (!canSubmit()) return;
    }
    submitting.current?.invalidate();
    handoff.current?.abort();
    handoff.current = null;
    if (pendingNotice.current?.id) {
      replacement.current = pendingNotice.current.id;
      pendingNotice.current.settle();
    }
    let release!: () => void;
    let cancel!: () => void;
    const cancelled = new Promise<void>(resolve => { cancel = resolve; });
    const verification = new AbortController();
    let invalidated = false;
    // The deadline releases serialization only. Until superseded, the response
    // may still supply local scope to the observer discovered for this POST.
    const submission: Submission = {
      gate: new Promise<void>(resolve => { release = resolve; }),
      foreignJobs: new Set(),
      terminals: new Map(),
      invalidate: () => {
        invalidated = true;
        verification.abort();
        cancel();
        waitingForCommit.current?.();
        submitted();
      },
    };
    const releaseGate = () => {
      window.clearTimeout(deadline);
      submission.gate = null;
      release();
    };
    const submitted = () => {
      if (submitting.current === submission) {
        submitting.current = null;
        if (!latestJob.current || recovery.current || replacement.current || pendingNotice.current) refreshJobs(value => value + 1);
      }
      releaseGate();
    };
    submitting.current = submission;
    const deadline = window.setTimeout(() => {
      releaseGate();
      if (submission.dispatch && !jobObserver.current) submission.dispatch.append = false;
      if (!jobObserver.current || pendingNotice.current || replacement.current) refreshJobs(value => value + 1);
    }, 5000);
    if (!jobObserver.current || recovery.current) refreshJobs(value => value + 1);
    const runGeneration = ++generation.current;
    setPendingAutoplay(false);
    const currentRun = () => !invalidated && canSubmit() && generation.current === runGeneration &&
      (!retry || !!submission.dispatch || retry());
    setJobError(null);
    let startedJob: typeof job = null;
    let missingModelTarget = "models";
    try {
      // Both consent and flushing may yield to an engine change.
      while (currentRun() && latestProject.current) {
        const initial: SpeechProject = latestProject.current;
        const checked = retry ? target(initial) : null;
        const editVersion = splitGeneration.current;
        const revision = projectRev(pid);
        const engine: SpeechProject["settings"]["engine"] = checked ? engineOf(initial, checked) : initial.settings.engine;
        const provider = CLOUD_ENGINE_NAMES[engine];
        if (provider && !(await Promise.race([askCloud("speech", provider), cancelled]))) return;
        if (!currentRun()) return;
        if (checked) {
          if (editVersion !== splitGeneration.current || initial !== latestProject.current || revision !== projectRev(pid))
            throw new Error(t("speech.changedElsewhere"));
        } else if (latestProject.current?.settings.engine !== engine) continue;
        const beforeFlush = latestProject.current;
        const idle = !diagnosticActivity.isBusy();
        await Promise.race([flushStrict(), cancelled]);
        if (!currentRun()) return;
        // A merge can acknowledge a different engine before React commits the saved document.
        const unchangedUnversioned = idle && beforeFlush === latestProject.current && !isObsoleteSnapshot(beforeFlush)
          && projectRev(pid) === undefined && !diagnosticActivity.isBusy();
        if (!unchangedUnversioned && !committedWriter.current()) {
          await new Promise<void>(resolve => {
            waitingForCommit.current = resolve;
            requestCommit(value => value + 1);
          });
          if (!currentRun()) return;
          if (!committedWriter.current()) throw new Error(t("speech.changedElsewhere"));
        }
        if (checked) {
          const saved = latestProject.current;
          const block = target(saved);
          if (editVersion !== splitGeneration.current || checked.text !== block.text || engineOf(saved, block) !== engine ||
              isObsoleteSnapshot(saved) || latestJob.current) throw new Error(t("speech.changedElsewhere"));
          break;
        }
        if (latestProject.current?.settings.engine === engine) break;
      }
      if (!currentRun() || !latestProject.current) return;
      // Only recordings made after dispatch can be results of this synthesis.
      const editorAtStart = latestProject.current;
      if (!allowed()) throw new Error(t("fk019.blocked"));
      if (scope.ids?.length === 1) {
        const [id] = scope.ids;
        const selected = blockList(editorAtStart).find(b => b.id === id);
        if (selected && engineOf(editorAtStart, selected) === MAT3) missingModelTarget = `models:${MAT3}`;
      }
      const { at: submittedAt, searchUntil } = discoveryWindow(30_000);
      submission.dispatch = {
        at: submittedAt, version: jobProgressVersion(),
        append: !!jobObserver.current, searchUntil,
        baseline: knownSynth.current !== null,
        predecessors: new Set(knownSynth.current),
      };
      for (const id of submission.terminals.keys()) submission.dispatch.predecessors.add(id);
      if (latestJob.current) submission.dispatch.predecessors.add(latestJob.current.id);
      if (!submission.gate && !jobObserver.current) refreshJobs(value => value + 1);
      // Retiring the gate cannot retract an accepted POST. A late answer may request
      // discovery, but must never install its own observer over a successor.
      if (retry) {
        restart.clear();
        setRestarting(false);
      }
      const response = speechApi.synth(pid, scope).then(async answer => {
        const adopted = adoptedRun.current;
        if (!currentRun() && canSubmit() && answer.queued == null &&
            !useStore.getState().terminalJobs.has(answer.job_id)) {
          // An append can win the gate before discovery. Only the original POST
          // identifies the scope; it cannot take back controls or playback.
          const run = autoplayRun(pid, runGeneration, answer.job_id, editorAtStart, scope);
          const owner = { id: run.jobId, ids: run.ids, suffix: run.suffix, forced: run.forced,
            candidates: run.candidates, submittedAt };
          if (latestJob.current?.id === answer.job_id) {
            if (adopted && adopted.observer === jobObserver.current && latestJob.current.submittedAt == null) {
              adopted.restoreScope(owner);
            }
          } else if (!submission.terminals.has(answer.job_id)) {
            const scopes = confirmedScopes.current;
            if (scopes.size >= 500) scopes.delete(scopes.keys().next().value!);
            scopes.set(answer.job_id, owner);
          }
        }
        // Identifying a completed local job owes a notification even if the
        // request has lost its right to install controls or start playback.
        const outcome = submission.terminals.get(answer.job_id);
        if (session.active && outcome && !useStore.getState().terminalJobs.has(answer.job_id)) {
          await followJob(answer.job_id, "synth", { pid, ...outcome });
        }
        if (!currentRun() && session.active && latestJob.current?.id !== answer.job_id &&
            !useStore.getState().terminalJobs.has(answer.job_id)) {
          pendingOutcomes.current.add(answer.job_id);
          if (!pendingNotice.current) beginValidation(answer.job_id);
          refreshJobs(value => value + 1);
        }
        return answer;
      });
      const r = await Promise.race([response, cancelled]);
      if (!r || !currentRun()) return;
      const discovered = adoptedRun.current;
      const ownerAtReply = latestJob.current;
      let verified: Verification | undefined;
      let confirmed: Discovery | undefined;
      let terminal = submission.terminals.get(r.job_id);
      let verifiedNewer = false;
      if (r.queued == null && discovered?.submission === submission && ownerAtReply &&
          ownerAtReply.id !== r.job_id && jobObserver.current === discovered.observer &&
          !useStore.getState().terminalJobs.has(r.job_id)) {
        // Verification belongs to this POST, not to the observer it may outlive.
        pendingOutcomes.current.add(r.job_id);
        const version = jobProgressVersion();
        try {
          const { jobs } = await jobRead(verification.signal, signal => api.jobs(pid, signal));
          verified = { jobs, version };
        } catch (error) {
          if (!currentRun()) return;
          setDiscoveryError(errorText(error));
          if (!pendingNotice.current) beginValidation(r.job_id);
          const retry = new Promise<Verification>(resolve => { submission.retry = resolve; });
          refreshJobs(value => value + 1);
          const result = await Promise.race([retry, cancelled]);
          if (!result) return;
          verified = result;
        }
        if (!currentRun()) return;
        const jobs = verified.jobs.filter(j => j.pid === pid && j.kind === "synth");
        const incoming = jobs.find(j => j.id === r.job_id);
        const prior = jobs.find(j => j.id === ownerAtReply.id);
        const current = latestJob.current;
        if (prior && prior.status !== "running" && prior.status !== "queued" && current === ownerAtReply &&
            incoming?.status !== "running" && incoming?.status !== "queued") {
          if (recovery.current) recovery.current({ snapshot: prior, discoveryVersion: verified.version });
          else reconcileJobProgress(prior, verified.version);
          // The adopted observer handles its own error. Wait for its controls
          // to retire before validating a completed local playback intent.
          await Promise.allSettled([discovered.completion]);
          if (!currentRun()) return;
          finishJob(ownerAtReply);
        }
        if (!incoming) {
          if (current?.id !== r.job_id) return;
        } else {
          confirmed = { snapshot: incoming, discoveryVersion: verified.version };
          if (incoming.status !== "running" && incoming.status !== "queued") {
            terminal = confirmed;
            pendingOutcomes.current.delete(r.job_id);
            verifiedNewer = !!prior && (incoming.created_at != null && prior.created_at != null &&
              incoming.created_at !== prior.created_at ? incoming.created_at > prior.created_at :
              jobs.indexOf(incoming) < jobs.indexOf(prior));
          } else {
            if (current && current !== ownerAtReply && current.id !== r.job_id) return;
            if (incoming.status === "queued" && prior?.status === "running") return;
          }
        }
      }
      // A background follower may have published the result already. Its
      // cached rejection still belongs to this local submission.
      if (terminal || useStore.getState().terminalJobs.has(r.job_id)) {
        await followJob(r.job_id, "synth", { pid, ...terminal });
        if (!currentRun()) return;
      }
      const outcome = useStore.getState().terminalJobs.get(r.job_id);
      if (outcome) {
        const adopted = submission.adopted;
        const earlier = adopted?.created_at != null && terminal?.snapshot.created_at != null &&
          adopted.created_at < terminal.snapshot.created_at;
        if (outcome.status !== "done" || r.queued != null || latestJob.current ||
            (adopted && adopted.id !== r.job_id && !earlier && !(verifiedNewer && adopted.id === ownerAtReply?.id))) return;
        // Reporting a terminal does not consume the local playback intent.
        if (!pendingNotice.current) beginValidation(null);
      }
      if (r.queued != null && latestJob.current?.id !== r.job_id) {
        pendingOutcomes.current.add(r.job_id);
        replacement.current = r.job_id;
      }
      submitted();
      if (r.queued != null) {
        pushActivity(t("speech.queuedAt", { n: r.queued }), "work");
        const owner = latestJob.current;
        if (owner?.id === r.job_id) {
          invalidatedQueueTicket.current = jobProgressVersion();
          setQueueRevision(++queueSubmission.current);
          void readQueue(owner);
        }
        return;
      }
      const run = autoplayRun(pid, runGeneration, r.job_id, editorAtStart, scope);
      const previous = latestJob.current;
      const oldObserver = jobObserver.current;
      const matching = previous?.id === run.jobId && adoptedRun.current?.submission === submission && adoptedRun.current.observer === oldObserver
        ? adoptedRun.current : null;
      if (previous?.id === run.jobId && !matching) return;
      if (!matching && previous && oldObserver && !peeking.current && !useStore.getState().terminalJobs.has(previous.id)) {
        // The POST can overtake the preceding terminal SSE. Keep its listener until either source settles it.
        retiring.current.add(oldObserver);
        const resume = recovery.current;
        recovery.current = null;
        const discoveryVersion = verified?.version ?? jobProgressVersion();
        const priorRead = verified ? Promise.resolve(verified) : jobRead(oldObserver.signal, signal => api.jobs(pid, signal));
        void priorRead.then(({ jobs }) => {
          if (oldObserver.signal.aborted || !retiring.current.has(oldObserver)) return;
          const prior = jobs.find(j => j.pid === pid && j.kind === "synth" && j.id === previous.id);
          if (resume) resume(prior && { snapshot: prior, discoveryVersion });
          else if (prior && prior.status !== "queued" && prior.status !== "running") {
            reconcileJobProgress(prior, discoveryVersion);
          }
        }, (error: unknown) => {
          if (oldObserver.signal.aborted || !retiring.current.has(oldObserver)) return;
          resume?.(undefined);
          if (session.active && latestJob.current === previous && jobObserver.current === oldObserver) {
            setDiscoveryError(errorText(error));
          }
        });
      }
      setDiscoveryError(null);
      peeking.current = null;
      replacement.current = null;
      startedJob = { id: run.jobId, ids: run.ids, suffix: run.suffix, forced: run.forced, candidates: run.candidates, submittedAt };
      latestJob.current = startedJob;
      if (!outcome) {
        pendingOutcomes.current.delete(run.jobId);
        const observer = matching?.observer ?? new AbortController();
        jobObserver.current = observer;
        if (!matching) {
          setQueueList([]);
          setQueueOpen(false);
        }
        startedJob.completion = (matching?.completion ?? observeSynth(run.jobId, observer, confirmed)).finally(() => {
          observer.abort();
          retiring.current.delete(observer);
        });
        setJob(startedJob);
        await startedJob.completion;
        // Keep the run identity for handoff validation, not for queue or Stop controls.
        retireControls(startedJob);
      }
      const eligible = () => currentRun() && latestJob.current === startedJob &&
        !replacement.current &&
        autoplayRevision === listenRevision.current && latestProject.current?.settings.autoplay && !coveringLayerOpen();
      const waitForValidation = async () => {
        while (pendingNotice.current && eligible()) await pendingNotice.current.decision;
      };
      if (scope.from !== undefined || !run.candidates.size || !eligible()) return;
      setPendingAutoplay(true);
      if (pendingNotice.current) await waitForValidation();
      if (!eligible()) return;
      peeking.current = run.jobId;
      let fresh: SpeechProject;
      try {
        fresh = await speechApi.peek(pid);
      } catch (error) {
        if (pendingNotice.current) await waitForValidation();
        if (eligible()) setJobError(errorText(error));
        return;
      }
      if (pendingNotice.current) await waitForValidation();
      const live = latestProject.current;
      if (!live || !eligible()) return;
      const snapshot = { ...run, fresh };
      const model = autoplayProject(snapshot, live);
      if (!hasResult(snapshot, model)) return;
      const order = blockList(model);
      const at = order.findIndex(b => currentPlaybackTake(model, b));
      const head = order[at];
      const take = currentPlaybackTake(model, head);
      if (!take) return;
      stopAudio();
      setAutoplayView(snapshot);
      followTail.current = true;
      startTake(head, take, order.slice(at + 1).map(b => b.id));
    } catch (e) {
      if (!currentRun() || (startedJob && latestJob.current !== startedJob)) return;
      if (e instanceof JobCancelledError) {
        if (startedJob && latestJob.current === startedJob) livePlayer?.stop();
        return;
      }
      setJobError(errorText(e));
      if (e instanceof ApiError && e.code === "no_voice") {
        setCastOpen(true);
        document.getElementById("speech-cast")?.scrollIntoView({ block: "nearest" });
      }
      const mend = e instanceof ApiError ? NOT_READY_SETTINGS[e.code] : undefined;
      if (mend) openSettings(e instanceof ApiError && e.code === "model_missing" ? missingModelTarget : mend);
      if (e instanceof ApiError && e.code === "no_model") setSettings(true);
    } finally {
      submitted();
      if (startedJob) finishJob(startedJob);
    }
  };
  // A service reconnect has no announced id, but must gate autoplay just like a job notice.
  const beginValidation = useCallback((id: string | null) => {
    pendingNotice.current?.settle();
    let resolve!: () => void;
    const decision = new Promise<void>(done => { resolve = done; });
    pendingNotice.current = {
      id, decision,
      settle: () => {
        if (pendingNotice.current?.decision === decision) pendingNotice.current = null;
        resolve();
      },
    };
  }, []);
  useChanged(JOBS_CHANGED, (notice) => {
    if ((notice.pid ?? notice.project_id) !== pid || !notice.job_id ||
        (notice.kind && notice.kind !== "synth" && notice.kind !== "resume")) return;
    const submission = submitting.current;
    if (isMine(notice)) {
      if (submission?.dispatch && !submission.gate && !jobObserver.current) refreshJobs(value => value + 1);
      return;
    }
    if (submission && (!submission.dispatch || Date.now() <= submission.dispatch.searchUntil)) {
      submission.foreignJobs.add(notice.job_id);
    }
    if (useStore.getState().terminalJobs.has(notice.job_id) || latestJob.current?.id === notice.job_id) return;
    if (pendingNotice.current?.id === notice.job_id) return;
    beginValidation(notice.job_id);
    if (latestJob.current && peeking.current === latestJob.current.id && notice.kind === "synth") {
      // The replacement can finish before the queue read answers. Guard that interval on the shared stream.
      const id = notice.job_id;
      const original = latestJob.current;
      const guard = new AbortController();
      handoff.current?.abort();
      handoff.current = guard;
      const noteTerminal = () => {
        if (!session.active || guard.signal.aborted || latestJob.current !== original ||
            handoff.current !== guard || pendingNotice.current?.id !== id || pendingNotice.current.terminal) return;
        pendingNotice.current.terminal = true;
      };
      void api.watchJob(id, event => {
        if (event.type === "done" || event.type === "cancelled" || event.type === "error") {
          useStore.getState().recordTerminal(id, event.type, event.result, event.error, event.kind ?? "synth");
          noteTerminal();
        }
      }, guard.signal).then(noteTerminal, (error: unknown) => {
        const pending = pendingNotice.current;
        if (session.active && !guard.signal.aborted && handoff.current === guard && latestJob.current === original &&
            pending?.id === id && !useStore.getState().terminalJobs.has(id) && !(error instanceof JobCancelledError)) {
          pending.streamError = errorText(error);
        }
      });
    }
    if (!submitting.current?.gate) {
      refreshJobs(value => value + 1);
    }
  });
  useChanged(PROJECT_CHANGED, notice => {
    if (notice.changed !== "everything") return;
    if (discoveryRequest.current && !submitting.current?.gate) {
      discoveryRequest.current.reconnect = true;
      return;
    }
    if (!pendingNotice.current && (latestJob.current || submitting.current)) beginValidation(null);
    if (!submitting.current?.gate) refreshJobs(value => value + 1);
  });
  useEffect(() => {
    const submission = submitting.current;
    if (submission?.gate) {
      // The POST owns successor selection, not the existing observer's transport.
      const resume = recovery.current;
      const owner = latestJob.current;
      const observer = jobObserver.current;
      if (!resume || !owner || !observer) return;
      const request = new AbortController();
      const signal = AbortSignal.any([request.signal, observer.signal]);
      const current = () => session.active && !signal.aborted && latestJob.current === owner &&
        jobObserver.current === observer && recovery.current === resume;
      let retry: number | undefined;
      const discoveryVersion = jobProgressVersion();
      void jobRead(signal, readSignal => api.jobs(pid, readSignal)).then(({ jobs }) => {
        if (!current()) return;
        const synth = jobs.filter(j => j.pid === pid && j.kind === "synth");
        knownSynth.current = new Set(synth.map(item => item.id));
        for (const item of synth) {
          if (item.status !== "queued" && item.status !== "running") rememberTerminal(submission, item, discoveryVersion);
        }
        const own = synth.find(j => j.id === owner.id);
        if (!pendingNotice.current && synth.some(j => j.id !== owner.id && (j.status === "running" || j.status === "queued"))) {
          beginValidation(null);
        }
        setDiscoveryError(null);
        resume(own && { snapshot: own, discoveryVersion });
        if (!submission.gate && pendingNotice.current) refreshJobs(value => value + 1);
      }, (problem: unknown) => {
        if (!current()) return;
        setDiscoveryError(errorText(problem));
        retry = window.setTimeout(() => { if (current()) refreshJobs(value => value + 1); }, 5000);
      });
      return () => {
        request.abort();
        window.clearTimeout(retry);
      };
    }
    if (jobObserver.current && !recovery.current && !replacement.current && !pendingNotice.current && !submission?.retry) return;
    const started = generation.current;
    const guard = handoff.current;
    const observed = latestJob.current;
    let retry: number | undefined;
    let disposed = false;
    const current = () => !disposed && generation.current === started && session.active && observed === latestJob.current &&
      submitting.current === submission;
    const discoveryVersion = jobProgressVersion();
    const pending = pendingNotice.current;
    const announced = pending?.id ?? replacement.current;
    const canPoll = () => submission?.dispatch && Date.now() < submission.dispatch.searchUntil;
    const request = new AbortController();
    const discovery = { reconnect: false };
    discoveryRequest.current = discovery;
    void jobRead(request.signal, signal => api.jobs(pid, signal)).then(({ jobs }) => {
      if (!current() || pending !== pendingNotice.current) return;
      setDiscoveryError(null);
      const { terminalJobs } = useStore.getState();
      const projectJobs = jobs.filter(j => j.kind === "synth" && j.pid === pid);
      knownSynth.current = new Set(projectJobs.map(j => j.id));
      const dispatch = submission?.dispatch;
      // Without a successful pre-dispatch listing, an unfamiliar id is not
      // evidence of a new job. Older servers may supply only the start time.
      const predecessor = (item: JobSnapshot) => !dispatch || discoveryVersion <= dispatch.version ||
        dispatch.predecessors.has(item.id) ||
        (item.created_at != null ? item.created_at < dispatch.at :
          !dispatch.baseline && item.started_at != null && item.started_at < dispatch.at);
      for (const id of pendingOutcomes.current) {
        if (terminalJobs.has(id) || latestJob.current?.id === id) pendingOutcomes.current.delete(id);
      }
      const candidates = projectJobs.filter(j => !terminalJobs.has(j.id));
      const snapshot = candidates.find(j => j.status === "running" && j.id === announced)
        ?? candidates.find(j => j.status === "running") ?? candidates.find(j => j.status === "queued");
      const active = latestJob.current;
      const own = active ? projectJobs.find(j => j.id === active.id) : undefined;
      const terminal = (item: JobSnapshot) => item.status !== "running" && item.status !== "queued";
      for (const item of projectJobs) {
        if (!terminal(item)) continue;
        confirmedScopes.current.delete(item.id);
        if (!pendingOutcomes.current.delete(item.id) || terminalJobs.has(item.id)) continue;
        void followJob(item.id, "synth", { pid, snapshot: item, discoveryVersion }).catch((error: unknown) => {
          if (session.active && !useStore.getState().terminalJobs.has(item.id)) setDiscoveryError(errorText(error));
        });
      }
      if (submission) {
        for (const item of projectJobs) {
          if (!terminal(item)) continue;
          rememberTerminal(submission, item, discoveryVersion);
          // A history delta can end speculative reads, never identify the POST.
          // Without a baseline or timing, keep looking until the search expires.
          if (dispatch?.baseline && !submission.foreignJobs.has(item.id) &&
              (item.created_at != null || item.started_at != null) && !predecessor(item)) {
            dispatch.searchUntil = 0;
          }
        }
      }
      // A terminal SSE may be historical; a newer terminal GET can also beat the first SSE.
      const relativeAge = (item: JobSnapshot) => {
        const origin = own?.created_at ?? active?.submittedAt;
        if (item.created_at != null && origin != null && item.created_at !== origin) return item.created_at - origin;
        if (own?.started_at != null && item.started_at != null && item.started_at !== own.started_at) return item.started_at - own.started_at;
        return own ? projectJobs.indexOf(own) - projectJobs.indexOf(item) : 0;
      };
      const other = projectJobs.find(j => j.id === announced);
      const completed = active && projectJobs.find(j => j.id !== active.id && terminal(j) && relativeAge(j) > 0);
      const replay = pending?.id && pending.id !== active?.id && (pending.terminal || (other && terminalJobs.has(pending.id)))
        && (!other || relativeAge(other) >= 0) ? pending.id : null;
      const finished = active && (terminalJobs.has(active.id) || peeking.current === active.id || (own && terminal(own)));
      const successor = snapshot && snapshot.id !== active?.id && (finished || snapshot.status === "running") ? snapshot : null;
      // A reconnect after the request started leaves its validation outstanding.
      // Adopt positive evidence immediately, but don't release autoplay on an old absence.
      if (discovery.reconnect && active && !successor) {
        if (recovery.current) recovery.current(own && { snapshot: own, discoveryVersion });
        if (!pendingNotice.current) beginValidation(null);
        const validation = pendingNotice.current;
        if (validation && (completed || replay)) validation.completed = completed?.id ?? replay ?? undefined;
        refreshJobs(value => value + 1);
        return;
      }
      replacement.current = successor?.id ?? completed?.id ?? replay ?? pending?.completed ?? null;
      pending?.settle();
      if (submission?.retry) {
        submission.retry({ jobs, version: discoveryVersion });
        submission.retry = undefined;
      }
      if (active && recovery.current && (finished || !successor)) {
        recovery.current(own && { snapshot: own, discoveryVersion });
      } else if (own && (terminal(own) || (!finished && !successor))) {
        reconcileJobProgress(own, discoveryVersion);
      }
      if (!snapshot || (active && !successor)) return;
      replacement.current = null;
      // Discovery owns the observer, but a late POST still owns its scope and playback intent.
      if (restart.pending) {
        restart.clear();
        setRestarting(false);
        setJobError(t("pr036edit.busy"));
      }
      if (!submission) generation.current++;
      // A reconciled terminal still owes its followers their Promise callbacks.
      const prior = jobObserver.current;
      if (prior && !prior.signal.aborted) {
        if (finished) retiring.current.add(prior);
        else prior.abort();
      }
      peeking.current = null;
      setPendingAutoplay(false);
      setQueueList([]);
      setQueueOpen(false);
      setStoppingJob(null);
      let adopted: NonNullable<typeof job> = confirmedScopes.current.get(snapshot.id) ?? { id: snapshot.id, ids: null };
      confirmedScopes.current.delete(snapshot.id);
      const observer = new AbortController();
      jobObserver.current = observer;
      latestJob.current = adopted;
      setJob(adopted);
      if (discovery.reconnect) {
        beginValidation(null);
        refreshJobs(value => value + 1);
      }
      const completion = observeSynth(snapshot.id, observer, { snapshot, discoveryVersion });
      if (submission) {
        if (predecessor(snapshot)) {
          // A later terminal snapshot may omit the timing that identified the predecessor.
          if (dispatch && Date.now() <= dispatch.searchUntil) dispatch.predecessors.add(snapshot.id);
        } else {
          submission.adopted = snapshot;
          if (dispatch && !submission.foreignJobs.has(snapshot.id)) dispatch.searchUntil = 0;
        }
      }
      adoptedRun.current = { submission, observer, completion, restoreScope: owner => {
        if (latestJob.current !== adopted || observer.signal.aborted) return;
        adopted = owner;
        latestJob.current = owner;
        setJob(owner);
      } };
      void completion.catch((e: unknown) => {
        if (!session.active || latestJob.current !== adopted) return;
        if (e instanceof JobCancelledError) livePlayer?.stop();
        else setJobError(errorText(e));
      }).finally(() => {
        observer.abort();
        retiring.current.delete(observer);
        if (adoptedRun.current?.observer === observer) adoptedRun.current = null;
        finishJob(adopted);
      });
    }, (error: unknown) => {
      if (!current() || pending !== pendingNotice.current) return;
      if (pending) {
        // Never hold a completed job open (or play an unverified take) across discovery retries.
        replacement.current = pending.id ?? observed?.id ?? null;
        pending.settle();
      }
      const message = errorText(error);
      setDiscoveryError(pending?.streamError && pending.streamError !== message ? `${message}: ${pending.streamError}` : message);
      if (!submission?.dispatch || submission.retry || recovery.current || pending || canPoll()) {
        retry = window.setTimeout(() => refreshJobs(value => value + 1), 5000);
      }
    }).finally(() => {
      if (discoveryRequest.current === discovery) {
        discoveryRequest.current = null;
        if (discovery.reconnect && current() && !latestJob.current && retry === undefined) {
          refreshJobs(value => value + 1);
        } else if (canPoll() &&
            !jobObserver.current && current() && retry === undefined) {
          // An append usually shares its predecessor. Probe once at the deadline
          // in case retirement raced enqueue and its immediate GET was empty.
          const dispatch = submission?.dispatch;
          const delay = dispatch ? Math.min(dispatch.append ? 30_000 : 5000, dispatch.searchUntil - Date.now()) : 5000;
          retry = window.setTimeout(() => refreshJobs(value => value + 1), delay);
        }
      }
      if (!disposed && guard && handoff.current === guard && !(discovery.reconnect && pending && pendingNotice.current === pending)) {
        guard.abort();
        handoff.current = null;
      }
    });
    return () => {
      disposed = true;
      if (discoveryRequest.current === discovery) discoveryRequest.current = null;
      request.abort();
      window.clearTimeout(retry);
    };
  }, [pid, session, livePlayer, finishJob, observeSynth, jobRevision, beginValidation, restart, t]);
  const latestSynth = useRef(runSynth);
  useLayoutEffect(() => { latestSynth.current = runSynth; });
  const restartBlock = (bid: string) => {
    if (!session.active || restart.pending || departure.current || storyWriting()) return;
    const busy = () => setJobError(t("pr036edit.busy"));
    const owner = latestJob.current;
    if (submitting.current || stoppingJob || (owner && owner === cancelling.current) ||
        (job !== owner && (job || jobObserver.current))) return busy();
    if (owner && !jobObserver.current) finishJob(owner);
    const snapshot = latestProject.current;
    const original = snapshot && blockList(snapshot).find(block => block.id === bid);
    if (!original || original.hidden || snapshot?.status?.[bid]?.state === "skipped") {
      setJobError(t("speech.changedElsewhere"));
      return;
    }
    const epoch = submissionEpoch.current;
    void restart.request(bid, job, {
      busy,
      stop: () => {
        stopAudio();
        setRestarting(true);
        setJobError(null);
      },
      cancel: id => {
        cancelling.current = job;
        setStoppingJob(id);
        return api.cancelJob(id).catch(error => {
          if (session.active && job && latestJob.current === job && !(error instanceof ApiError && error.code === "job_finished")) {
            cancelling.current = null;
            setStoppingJob(null);
            if (!restart.pending) setJobError(errorText(error));
          }
          throw error;
        });
      },
      current: () => session.active && restart.pid === pid && epoch === submissionEpoch.current && !departure.current,
      edits: pendingEdits.current,
      run: async current => {
        if (latestJob.current || submitting.current) return busy();
        await latestSynth.current({ ids: [bid], force: true }, current);
      },
      failed: error => setJobError(errorText(error)),
    }).finally(() => {
      if (session.active && !restart.pending) setRestarting(false);
    });
  };
  const stopSynth = async () => {
    if (job && jobObserver.current && job.ids?.length !== 1 && latestJob.current === job) {
      setGroupTarget(job);
      return;
    }
    await stopConfirmed();
  };
  const stopConfirmed = async () => {
    if (restart.pending) {
      restart.clear();
      setRestarting(false);
      return;
    }
    const target = latestJob.current;
    if (!session.active || !target || (job && job !== target) || stoppingJob === target.id) return;
    const id = target.id;
    if (!jobObserver.current) {
      // Controls retire before the autoplay continuation. Cancel only that run, not a new submission.
      if (!submitting.current) generation.current++;
      finishJob(target);
      if (useStore.getState().terminalJobs.has(id)) return;
    } else {
      if (job !== target) return;
      pendingNotice.current?.settle();
      submissionEpoch.current++;
      confirmedScopes.current.clear();
      generation.current++;
      submitting.current?.invalidate();
      waitingForCommit.current?.();
      if (recovery.current) refreshJobs(value => value + 1);
      livePlayer?.stop();
      setStoppingJob(id);
      setJobError(null);
    }
    try {
      await api.cancelJob(id);
    } catch (e) {
      if (e instanceof ApiError && e.code === "job_finished") return;
      if (!session.active || latestJob.current !== job || !jobObserver.current) return;
      setJobError(errorText(e));
      setStoppingJob((current) => current === id ? null : current);
    }
  };
  /** A queued voicing taken back for editing: off the queue, its blocks selected to change and queue again. */
  const editQueued = async (q: QueuedSynth) => {
    if (!session.active || !job || latestJob.current !== job || !jobObserver.current) return;
    const order = blocks.map((b) => b.id);
    const ids = q.scope.ids ?? (q.scope.from ? order.slice(Math.max(0, order.indexOf(q.scope.from))) : order);
    await speechApi.unqueue(pid, q.n);
    if (!session.active) return;
    if (ids[0]) showBlock(ids[0]);
    setSelected(ids);
    if (latestJob.current === job) {
      setQueueOpen(false);
      await readQueue(job);
    }
  };
  const playExisting = (id: string, mode: "single" | "existingOnly", step?: 1 | -1, includeAnchor = false) => {
    if (!session.active) return;
    const outside = !step && autoplayView && !playbackById.has(id);
    const source = outside ? project : playbackProject;
    const order = outside ? blocks : playbackBlocks;
    if (!source) return;
    let at = order.findIndex((b) => b.id === id);
    if (at < 0) return;
    if (step && !includeAnchor) at += step;
    while (at >= 0 && at < order.length) {
      const b = order[at];
      const take = currentPlaybackTake(source, b);
      if (take) {
        const rest = mode === "single" ? [] : order.slice(at + 1)
          .filter((block) => currentPlaybackTake(source, block)).map((block) => block.id);
        if (outside) setAutoplayView(null);
        cancelSeek();
        setPendingAutoplay(false);
        listenRevision.current++;
        followTail.current = mode === "existingOnly";
        setWaitingForJob(null);
        setPreview(false);
        startTake(b, take, rest, 0, !!step && pausedNow.current);
        return true;
      }
      if (!step && mode === "single") break;
      at += step ?? 1;
    }
    if (!step) stopAudio();
  };
  const listenFrom = (id: string) => { playExisting(id, continuous ? "existingOnly" : "single"); };
  const skip = (step: 1 | -1) => {
    if (playing) playExisting(playing, continuous || followTail.current ? "existingOnly" : "single", step);
  };
  const navigate = (key: string) => {
    if (!playbackProject || playbackNow.current.playbackProject !== playbackProject) return false;
    const element = audio.current;
    const source = element ? loaded.current : null;
    const hit = seekWanted.current === null ? null : seekProject(timeline.entries, seekWanted.current);
    const id = hit?.id ?? source?.id ?? lastPlayedId;
    if (!id || (!element && !queue.length)) return false;
    const inGap = hit ? hit.pauseLeft > 0 : !element;
    const step = key === "ArrowUp" || key === "ArrowLeft" ? -1 : 1;
    if (key === "ArrowUp" || key === "ArrowDown") {
      return playExisting(id, continuous ? "existingOnly" : "single", step, inGap && step === -1);
    }
    if (inGap) return false;
    const block = playbackById.get(id);
    if (!block || block.hidden || playbackProject.status?.[id]?.state === "skipped") return false;
    const take = !hit && preview ? block.takes.find(candidate => candidate.n === source?.take.n)
      : currentPlaybackTake(playbackProject, block);
    if (!take) return false;
    if (hit) {
      const target = wordTarget(block.text, take, (take.cut?.[0] ?? 0) + hit.offset, step);
      if (target === null) return false;
      const index = timeline.entries.findIndex(entry => entry.id === id);
      setWaitingForJob(null);
      startTake(block, take, continuous ? timeline.entries.slice(index + 1).map(entry => entry.id) : [], target, pausedNow.current);
      return true;
    }
    if (!source || !element || block.active !== source.active || !sameRecording(take, source.take) ||
        take.cut?.[0] !== source.take.cut?.[0] || take.cut?.[1] !== source.take.cut?.[1]) return false;
    const loading = element.readyState < HTMLMediaElement.HAVE_METADATA;
    const at = (loading || element.seeking) && source.pending !== null ? source.pending : loading ? source.at : element.currentTime;
    const target = wordTarget(block.text, take, at, step);
    if (target === null) return false;
    // eslint-disable-next-line react-hooks/immutability -- source is a mutable playback cursor ref member
    source.pending = target;
    if (!loading) element.currentTime = target;
    return true;
  };
  const rememberSelection = () => {
    if (!selected.length) return;
    setReturnSelection((current) => {
      const live = current.filter((id) => blockIndex.has(id));
      return live.length ? current : [...selected];
    });
  };
  const showBlock = (id: string) => {
    if (!blockIndex.has(id)) return;
    if (!(selected.length === 1 && selected[0] === id)) rememberSelection();
    setSelected([id]);
    setAnchor(id);
    revealBlock(id);
  };
  const returnToSelection = () => {
    setReturnSelection([]);
    const first = liveReturnSelection[0];
    if (!first) return;
    setSelected(liveReturnSelection);
    setAnchor(first);
    revealBlock(first);
  };
  const applyStageFilter = (fact: BookStageFact) => {
    const status: StatusFilter = fact === "unvoiced" ? "pending"
      : fact === "stale" ? "stale" : fact === "failed" ? "failed" : "all";
    const review: ReviewFilter = fact === "awaiting" ? "none"
      : fact === "confirmed" ? "approved" : fact === "fix" ? "fix" : "all";
    setShownState(status);
    setShownReview(review);
    setMatchAt(0);
  };
  const openBookStage = (stage: BookStage) => {
    const fact = DEFAULT_STAGE_FACT[stage];
    setStageView({ stage, fact });
    applyStageFilter(fact);
  };
  const focusStageFact = (fact: BookStageFact, stage?: BookStage) => {
    setStageView({ stage: stage ?? stageView?.stage ?? FACT_STAGE[fact], fact });
    applyStageFilter(fact);
    const first = bookStages.ids[fact][0];
    if (first) showBlock(first);
  };
  const stepStageResult = (step: 1 | -1) => {
    if (!stageView) return;
    const ids = bookStages.ids[stageView.fact];
    if (!ids.length) return;
    const at = selected.length === 1 ? ids.indexOf(selected[0]) : -1;
    const next = at < 0 ? (step > 0 ? 0 : ids.length - 1) : (at + step + ids.length) % ids.length;
    showBlock(ids[next]);
  };

  const playFromHere = (id: string) => {
    if (!session.active) return;
    if (!job?.candidates || autoplayView) return playExisting(id, "existingOnly");
    const from = blockIndex.get(id);
    if (!project || from === undefined) return;
    const covered = job.candidates;
    const rest = blocks.slice(from).filter((b) => {
      if (currentPlaybackTake(project, b)) return true;
      const state = stateOf(b);
      return !b.hidden && state !== "skipped" && state !== "ready" && covered.has(b.id);
    });
    stopAudio();
    if (!rest.length) return;
    followTail.current = true;
    listening.current = true;
    setWaitingForJob(job.id);
    setQueue(rest.map((b) => b.id));
  };

  const splitSpeech = (ids: string[] | null) => editingAction(async () => {
    if (!project || roleRequest.current || conflict || textDialog || !session.active) return;
    const request = Symbol();
    roleRequest.current = request;
    const started = splitGeneration.current;
    const revision = projectRev(pid);
    const checkCurrent = () => {
      if (roleRequest.current !== request || started !== splitGeneration.current || latestProject.current !== project
        || projectRev(pid) !== revision || isObsoleteSnapshot(project)) throw new Error(t("speech.changedElsewhere"));
    };
    setSplitting(true);
    setJobError(null);
    setNote(null);
    try {
      const plan = await planSpeechSplit(project, ids, (text) => {
        checkCurrent();
        return speechApi.directSpeech(text);
      }, newId);
      checkCurrent();
      if (!plan.matches(project)) throw new Error(t("speech.changedElsewhere"));
      let changed = 0;
      if (plan.changed) {
        edit((current) => {
          changed = plan.apply(current);
          return current;
        });
        if (!changed) throw new Error(t("speech.changedElsewhere"));
      }
      const messages = [];
      if (changed) messages.push(t("speech.splitSpeechDone", { n: countText(changed) }));
      if (plan.timed) messages.push(t("speech.timedSplitSkipped", { n: countText(plan.timed) }));
      setNote(messages.length ? messages.join(" ") : t("speech.splitSpeechNone"));
    } catch (e) {
      if (roleRequest.current === request) setJobError(errorText(e));
    } finally {
      if (roleRequest.current === request) {
        roleRequest.current = null;
        setSplitting(false);
      }
    }
  });
  const bookFile = useRef<HTMLInputElement>(null);
  const retirePreview = useCallback((reason: "close" | "deleted" = "close") => {
    const active = activePreview.current;
    // Deletion invalidates the selection immediately, but the editor stays
    // mounted and must still own a parser that refuses cancellation.
    if (reason !== "deleted") activePreview.current = null;
    bookChoice.current = null;
    countedRevision.current = undefined;
    bookSubmission.current = null;
    releaseSubmission.current?.();
    releaseSubmission.current = null;
    pendingBook.current = null;
    departure.current = null;
    if (active) void active.cancel();
  }, []);
  // Register before useBookPreview's transport cleanup so a running parser
  // receives its UUID cancellation even on a direct unmount.
  useLayoutEffect(() => {
    const detached = detachedBookApplies.get(pid);
    if (detached) {
      detachedBookApplies.delete(pid);
      publication.current = { attempt: detached, preview: null, phase: "uncertain" };
    }
    return () => {
      const pending = publication.current;
      const dialog = bookDialog.current;
      if (pending && pending.phase !== "saved" && !(pending.phase === "applying" && dialog
        && bookCancelled(dialog, studioI18n.t("jobs.state.cancelled")))) {
        detachedBookApplies.set(pid, pending.attempt);
      }
      retirePreview();
      publication.current = null;
    };
  }, [session, pid, retirePreview]);
  const bookPreview = useBookPreview();
  const privatePreview = !!currentBook && !!bookPreview.phase && bookPreview.phase !== "cancelled";
  useLayoutEffect(() => {
    if (currentBook && !bookChoice.current && !privatePreview) {
      activePreview.current = null;
      setBook(null);
    }
  }, [currentBook, privatePreview]);
  const reconcileBook = useCallback(() => {
    publication.current = null;
    clearHistory();
    reload();
  }, [clearHistory, reload]);
  useLayoutEffect(() => {
    const pending = publication.current;
    if (saving || pending?.duringSave === undefined) return;
    // Wait for the PUT's own revision before interpreting a coincident notice.
    const known = projectRev(pid);
    if (known === undefined || pending.duringSave > known) reconcileBook();
    else delete pending.duringSave;
  }, [pid, saving, reconcileBook]);
  // BookImport shares one status between apply, count and chapter reads. Capture
  // an acknowledged cancellation before another click can replace it.
  // Definitive server refusals retire their own attempt at the transport.
  const rememberApplyOutcome = (target?: EventTarget | null) => {
    const pending = publication.current;
    const dialog = bookDialog.current;
    const button = target instanceof Element ? target.closest("button") : null;
    if (button && dialog?.contains(button) && !button.closest("fieldset") && button.textContent === t("common.cancel")) {
      bookSubmission.current = null;
    }
    if (pending?.phase !== "applying" || pending.preview !== currentBook?.preview?.id
      || !dialog || dialog.querySelector("fieldset[disabled]")) return;
    if (bookCancelled(dialog, t("jobs.state.cancelled"))) {
      publication.current = null;
    } else {
      pending.phase = "uncertain";
    }
  };
  // The editor normally ignores its own saves. Remember a publication even
  // if the HTTP reply is lost, without reloading twice on a normal apply.
  useChanged(PROJECT_CHANGED, (notice) => {
    if (notice.changed === "everything" || notice.pid === pid) splitGeneration.current++;
    if (notice.pid === pid && notice.deleted) {
      retirePreview(privatePreview ? "deleted" : "close");
      publication.current = null;
      setHandoff(null);
      if (!privatePreview) setBook(null);
      return;
    }
    rememberApplyOutcome();
    const pending = publication.current;
    if (!pending || notice.pid !== pid || !isMine(notice) || notice.job || notice.rev === undefined) return;
    const known = projectRev(pid);
    if (known !== undefined && notice.rev <= known) return;
    if (currentBook && pending.preview === currentBook.preview?.id && bookChoice.current === currentBook.choice) {
      pending.phase = "saved";
    } else if (saving) {
      pending.duringSave = Math.max(pending.duringSave ?? 0, notice.rev);
    } else {
      reconcileBook();
    }
  });
  const closeBook = () => {
    rememberApplyOutcome();
    const pending = publication.current;
    retirePreview();
    setHandoff(null);
    setBook(null);
    if (pending?.phase === "saved" && pending.preview === currentBook?.preview?.id) reconcileBook();
  };
  // Follow BookImport's close button: count and apply both own server work,
  // whereas an open chapter read can be dropped locally.
  useEscapeLayer(() => {
    const close = bookCloseButton(bookDialog.current);
    if (close && !close.disabled) closeBook();
  }, !!currentBook?.guardEscape, false);
  const showPreview = useCallback((completed: CompletedBook) => {
    if (pendingBook.current) pendingBook.current.completed = completed;
    else if (departure.current) departure.current.completed = completed;
    else setBook(completed);
  }, [setBook]);
  const prepareBook = useCallback(async () => {
    // Deletion clears the selection, not the session's in-flight "book" key.
    // Drain the restored project's choice only after that key is released.
    if (preparingSession.current === session) return;
    preparingSession.current = session;
    try {
      while (session.active) {
        const selection = pendingBook.current;
        if (!selection || selection.latest.session !== session) return;
        const choice = selection.latest;
        let saved = false;
        await afterSave("book", async () => {
          if (!session.active || pendingBook.current !== selection || choice !== selection.latest) return;
          selection.savedGeneration = splitGeneration.current;
          if (activePreview.current && bookChoice.current && !selection.retiring) {
            selection.retiring = true;
            await activePreview.current.cancel();
          }
          saved = true;
        });
        if (pendingBook.current !== selection || choice !== selection.latest) continue;
        if (!session.active) return;
        if (saved) setHandoff(choice);
        else {
          pendingBook.current = null;
          setHandoff(null);
          if (selection.completed) showPreview(selection.completed);
        }
        return;
      }
    } finally {
      if (preparingSession.current === session) preparingSession.current = null;
    }
  }, [afterSave, session, showPreview]);
  const openEditedBook = (file: File) => {
    if (bookDialog.current) return;
    const next = { session, file };
    const pending = pendingBook.current;
    pendingBook.current = {
      latest: next,
      retiring: pending?.retiring ?? false,
      completed: departure.current?.completed ?? pending?.completed,
    };
    departure.current = null;
    return prepareBook();
  };
  useLayoutEffect(() => {
    const selection = pendingBook.current;
    if (!bookHandoff || selection?.latest !== bookHandoff || !session.active || bookHandoff.session !== session) return;
    // A refused cancellation can precede the old preview's successful reply.
    // Keep the latest selection queued until the old operation settles.
    if (activePreview.current && (bookPreview.phase === "canceling" || bookPreview.phase === "processing")) return;
    // An edit, undo, replacement or project notice invalidates the earlier
    // flush while we wait for cancellation or a late parser response.
    if (selection.savedGeneration !== splitGeneration.current) {
      setHandoff(null);
      void prepareBook();
      return;
    }
    pendingBook.current = null;
    setHandoff(null);
    const choice = bookHandoff;
    bookChoice.current = choice;
    countedRevision.current = undefined;
    activePreview.current = { cancel: bookPreview.cancel };
    setBook({ choice, preview: null });
    void bookPreview.start(choice.file).then((preview) => {
      if (!session.active || bookChoice.current !== choice) return;
      activePreview.current = null;
      if (!preview) return;
      showPreview({ choice, preview });
    }, (problem: unknown) => {
      if (!session.active || bookChoice.current !== choice) return;
      activePreview.current = null;
      setJobError(errorText(problem));
    });
  }, [bookHandoff, bookPreview, session, showPreview, prepareBook]);
  const beforeBookSubmit = async () => {
    if (!session.active || !currentBook?.preview || currentBook.choice !== bookChoice.current) throw new Error(t("speech.changedElsewhere"));
    // BookImport locks the fieldset for apply only. Commit that render before
    // inspecting it; never arm the publication listener for a dry run or PUT.
    flushSync(() => setBook({ ...currentBook, guardEscape: true }));
    const applying = !!bookDialog.current?.querySelector("fieldset[disabled]");
    const submission = Symbol();
    bookSubmission.current = submission;
    const checkSubmission = () => {
      if (!session.active || currentBook.choice !== bookChoice.current || bookSubmission.current !== submission) {
        throw new Error(t("speech.changedElsewhere"));
      }
    };
    if (pendingEdits.current.size) await Promise.all(pendingEdits.current);
    checkSubmission();
    await flushStrict();
    checkSubmission();
    bookSubmission.current = null;
    const revision = projectRev(pid);
    if (revision === undefined) throw new Error(t("speech.changedElsewhere"));
    if (applying) {
      if (revision !== countedRevision.current) throw new Error(t("speech.changedElsewhere"));
      // A notice names the project, not the preview. The latest apply owns
      // reconciliation, even if a previous preview lost its reply. Keep the
      // uncertainty so cancelling this attempt cannot dismiss that older write.
      const preview = currentBook.preview.id;
      if (publication.current) publication.current.preview = preview;
      else publication.current = { attempt: submission, preview, phase: "applying" };
    } else {
      countedRevision.current = revision;
    }
    releaseSubmission.current?.();
    releaseSubmission.current = bindBookRevision(pid, currentBook.preview.id, !applying, revision, () => {
      // A rejected retry says nothing about a previous lost response.
      if (publication.current?.attempt === submission) publication.current = null;
      if (detachedBookApplies.get(pid) === submission) detachedBookApplies.delete(pid);
    });
  };
  const bookCreated = (updated: string) => {
    if (!session.active || !currentBook?.preview || currentBook.choice !== bookChoice.current) return;
    if (updated !== pid) {
      setJobError(t("speech.changedElsewhere"));
      return;
    }
    publication.current = { attempt: Symbol(), preview: currentBook.preview.id, phase: "saved" };
    closeBook();
  };
  const [picking, setPicking] = useState(false);
  const autoCast = () => editingAction(async () => {
    if (picking) return;
    setPicking(true);
    setJobError(null);
    setNote(null);
    try {
      await flushStrict();
      const { picks } = await speechApi.autoCast(pid);
      const found = picks.filter((x) => x.voice);
      const none = picks.filter((x) => !x.voice).map((x) => x.speaker);
      if (found.length) edit((p) => { for (const x of found) p.cast[x.speaker] = x.voice!; return p; });
      setNote([
        found.length ? t("speech.autoCastDone", { list: found.map((x) => `${x.speaker} — ${x.voice}`).join(", ") }) : !none.length ? t("speech.autoCastAll") : "",
        none.length ? t("speech.autoCastNone", { list: none.join(", ") }) : "",
      ].filter(Boolean).join(" "));
    } catch (e) { setJobError(errorText(e)); } finally { setPicking(false); }
  });
  const setCharacter = (speaker: string, patch: { gender?: VoiceGender; age?: VoiceAge }) => edit((p) => {
    const all = { ...(p.characters ?? {}) };
    const c = { ...all[speaker], ...patch };
    if (!c.gender) delete c.gender;
    if (!c.age) delete c.age;
    if (Object.keys(c).length) all[speaker] = c; else delete all[speaker];
    p.characters = all;
    return p;
  });
  const stressBlocks = (ids: string[] | null) => editingAction(async () => {
    if (!project || stressing) return;
    const todo = blockList(project).filter((b) => b.text.trim() && (ids === null || ids.includes(b.id)));
    setStressing(todo.map((b) => b.id));
    setJobError(null);
    setStressMissing(false);
    const done: Record<string, { from: string; text: string; words: StressWord[] }> = {};
    try {
      for (const b of todo) {
        const r = await speechApi.stress(b.text, project.settings.lang);
        if (r.russian) done[b.id] = { from: b.text, text: r.text, words: stressDoubts(r.words) };
      }
    } catch (e) {
      if (e instanceof ApiError && e.code === "stress-model-missing") setStressMissing(true);
      else setJobError(errorText(e));
    } finally {
      setStressing(null);
    }
    const changed = Object.keys(done);
    if (!changed.length) return;
    edit((p) => {
      for (const b of blockList(p)) {
        const d = done[b.id];
        if (d && b.text === d.from) b.text = d.text;
      }
      return p;
    });
    setNotes((n) => {
      const next = { ...n };
      for (const id of changed) next[id] = { text: done[id].text, words: done[id].words };
      return next;
    });
  });
  const pickVariant = (b: Block, w: StressWord, value: string) => {
    const note = notes[b.id];
    if (!note || note.text !== b.text) return;
    const text = spliceChars(b.text, w.start, w.end, value);
    const shift = Array.from(value).length - (w.end - w.start);
    edit((p) => { const at = locate(p, b.id); if (at) p.chapters[at[0]].blocks[at[1]].text = text; return p; });
    setNotes((n) => ({ ...n, [b.id]: { text, words: note.words.filter((x) => x !== w).map((x) => (x.start > w.start ? { ...x, start: x.start + shift, end: x.end + shift } : x)) } }));
  };

  /** A plain click selects one block; Ctrl/Cmd adds it to the selection or drops it; Shift keeps what lies between it
   * and the last clicked block. */
  const selectBlock = (id: string, range: boolean, toggle: boolean) => {
    if (range && anchor) {
      // The list shows the filtered blocks only: the range is what the reader sees between the two clicks, and a
      // hidden anchor (the filter changed after its click) falls back to a plain select.
      const order = shownBlocks.map((x) => x.id);
      const from = order.indexOf(anchor);
      const to = order.indexOf(id);
      if (from >= 0 && to >= 0) {
        const [a1, a2] = [from, to].sort((x, y) => x - y);
        setSelected([...new Set([...selected, ...order.slice(a1, a2 + 1)])]);
        return;
      }
    }
    if (toggle) setSelected((cur) => (cur.includes(id) ? cur.filter((x) => x !== id) : [...cur, id]));
    else setSelected([id]);
    setAnchor(id);
  };
  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 4 } }),
    useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates }),
  );
  const [neighbors] = useState(createDragNeighborhood);
  const drag = useRef<{ pid: string; active: string; over: string | null; activator: Event } | null>(null);
  const grabOffset = useRef<number | null>(null);
  const release = useRef<PointerEvent | null>(null);
  const clearDrag = useCallback(() => {
    // eslint-disable-next-line react-hooks/immutability -- drag bookkeeping lives in refs on purpose
    drag.current = null;
    grabOffset.current = null;
    release.current = null;
    neighbors.set(new Set());
  }, [neighbors]);
  useLayoutEffect(() => {
    // The sensor reports a scroll-adjusted delta, not the pointer's final client position.
    const onRelease = (event: PointerEvent) => {
      const down = drag.current?.activator;
      if (down instanceof PointerEvent && down.pointerId === event.pointerId) release.current = event;
    };
    document.addEventListener("pointerup", onRelease, true);
    return () => {
      document.removeEventListener("pointerup", onRelease, true);
      clearDrag();
    };
  }, [pid, clearDrag]);
  const refreshNeighbors = useCallback(() => {
    const current = drag.current;
    if (!current) return;
    const { active, over } = current;
    if (!shownIds.has(active) || (over !== null && !shownIds.has(over))) {
      clearDrag();
      return;
    }
    neighbors.set(dragNeighborhood(shownOrder, active, over, shownIds));
  }, [shownOrder, shownIds, neighbors, clearDrag]);
  useLayoutEffect(refreshNeighbors, [refreshNeighbors]);
  const onDragPending = ({ id, initialCoordinates, offset }: DragPendingEvent) => {
    if (offset) return;
    const rect = document.getElementById(rowId(String(id)))?.getBoundingClientRect();
    grabOffset.current = rect ? rect.top + rect.height / 2 - initialCoordinates.y : null;
  };
  const onDragStart = ({ active, activatorEvent }: DragStartEvent) => {
    // eslint-disable-next-line react-hooks/immutability -- drag bookkeeping lives in refs on purpose
    drag.current = { pid, active: String(active.id), over: null, activator: activatorEvent };
    refreshNeighbors();
  };
  const onDragOver = ({ over, activatorEvent }: DragOverEvent) => {
    const current = drag.current;
    const target = over ? String(over.id) : null;
    if (!current || current.activator !== activatorEvent || current.over === target) return;
    // eslint-disable-next-line react-hooks/immutability -- drag bookkeeping lives in refs on purpose
    current.over = target;
    refreshNeighbors();
  };
  const onDragEnd = ({ active, over, activatorEvent }: DragEndEvent) => {
    const current = drag.current;
    if (!current || current.activator !== activatorEvent) return;
    try {
      if (!project || pid !== current.pid || active.id !== current.active || !over) return;
      const source = current.active;
      const target = String(over.id);
      if (!shownIds.has(source) || !shownIds.has(target) || target === source) return;
      if (activatorEvent instanceof PointerEvent) {
        const up = release.current;
        if (!up || grabOffset.current === null) return;
        const point = { x: up.clientX, y: up.clientY };
        if (!currentPointerDrop(document, source, target, point, point.y + grabOffset.current)) return;
      }
      // edit records history before applying the change and may replay it on a replacement document.
      if (!applyBlockDrop(cloneProject(project), source, target, selected)) return;
      edit((p) => applyBlockDrop(p, source, target, selected) ?? p);
    } finally {
      clearDrag();
    }
  };
  const blockLabel = (id: UniqueIdentifier) => {
    const i = blockIndex.get(String(id));
    return i === undefined ? "" : t("speech.dragBlock", { n: i + 1 });
  };
  const announcements: Announcements = {
    onDragStart: ({ active }) => t("speech.dragPicked", { block: blockLabel(active.id) }),
    onDragOver: ({ active, over }) => (over ? t("speech.dragOver", { block: blockLabel(active.id), target: blockLabel(over.id) }) : undefined),
    onDragEnd: ({ active, over }) => (over ? t("speech.dragDropped", { block: blockLabel(active.id), target: blockLabel(over.id) }) : t("speech.dragCancelled", { block: blockLabel(active.id) })),
    onDragCancel: ({ active }) => t("speech.dragCancelled", { block: blockLabel(active.id) }),
  };


  // The actions of a block's right-click menu: what it does to the clicked block or to the whole selection.
  const menuIds = (): string[] => menu && blockIndex.has(menu.id) && selected.includes(menu.id) ? selected : [];
  const openMenu = (id: string, x: number, y: number, target?: TagTarget) => {
    if (!blockIndex.has(id) || latestProject.current !== project) return;
    // The menu makes its block the selection, so the range a later Shift-click spans starts from it, not from the block
    // selected before the menu opened.
    setSelected((cur) => (cur.includes(id) ? cur : [id]));
    setAnchor(id);
    setMenu({ id, target, ...menuPlacement(x, y, window.innerWidth, window.innerHeight, currentUiZoom()) });
  };
  const chosenIds = (ids: string[]) => {
    if (latestProject.current !== project || (menu && !selected.includes(menu.id))) return [];
    const requested = new Set(ids);
    return selected.filter(id => requested.has(id));
  };
  const cloning = useRef<PlaybackSession | null>(null);
  const cloneTarget = useMemo(() => ({ selectedIds, anchor, shownState, shownReview, filterQuery }),
    [selectedIds, anchor, shownState, shownReview, filterQuery]);
  const liveTarget = useRef(cloneTarget);
  const liveReveal = useRef(revealBlock);
  useLayoutEffect(() => {
    liveTarget.current = cloneTarget;
    liveReveal.current = revealBlock;
  }, [cloneTarget, revealBlock]);
  const cloneChosen = async (ids: string[]) => {
    const present = chosenIds(ids);
    if (!present.length || cloning.current === session || !session.active || storyWriting()) return;
    cloning.current = session;
    splitGeneration.current++;
    const current = () => session.active && liveTarget.current === cloneTarget;
    const restore = (copies: string[] | null) => {
      setSelected(copies ?? selected);
      setAnchor(copies ? copies[0] : anchor);
      if (copies) liveReveal.current(copies[0], { focus: true });
    };
    try {
      await duplicateSelected(present, current, acting?.context.ipa ?? undefined,
        draft => duplicateBlocks(draft, present, newId), restore);
    } catch (problem) {
      if (current()) setJobError(problem instanceof ApiError ? errorText(problem) : t("speech.changedElsewhere"));
    } finally {
      if (cloning.current === session) cloning.current = null;
    }
  };
  const addLastBlock = () => {
    if (!project || latestProject.current !== project) return;
    let id: string | null = null;
    edit(p => {
      if (!p.chapters.length) p.chapters.push({ id: newId(), title: "", blocks: [] });
      const target = (anchor && selected.includes(anchor) ? anchor : selected[0]) ?? activeBlock.current ?? panel;
      const at = target ? locate(p, target) : null;
      const chapter = at ? p.chapters[at[0]] : p.chapters[0];
      const near = at ? chapter.blocks[at[1]] : chapter.blocks[chapter.blocks.length - 1];
      if (near) id = insertBlock(p, near.id, "below", newId());
      else { id = newId(); chapter.blocks.push(emptyBlock(id, projectSpeakers(p)[0] || t("speech.narrator"))); }
      return p;
    }, true);
    if (id) { keepRow(id); setSelected([id]); setAnchor(id); showBlockRow(id, { focus: true }); }
  };
  const addNear = (target: string, where: "above" | "below") => {
    if (!blockIndex.has(target) || latestProject.current !== project) return;
    let id: string | null = null;
    edit((p) => { id = insertBlock(p, target, where, newId()); return p; });
    if (id) { keepRow(id); setSelected([id]); setAnchor(id); showBlockRow(id, { focus: true }); }
  };
  const deleteChosen = (ids: string[]) => {
    // Deleted elsewhere but still selected: only the blocks the project holds are deleted, so the count of what would be
    // taken away is the count of those.
    const present = chosenIds(ids);
    if (!present.length || present.length >= blocks.length) return;
    let removed = 0;
    edit((p) => {
      if (!menu || locate(p, menu.id)) removed = removeBlocks(p, present);
      return p;
    });
    if (!removed) return;
    forgetRows(present);
    setSelected([]);
  };
  const markReview = (ids: string[], review: "approved" | "fix") => {
    const chosen = new Set(chosenIds(ids));
    if (!chosen.size || !session.active || [...chosen].some(id => !canAssign(id))) return;
    edit((p) => {
      if (menu && !locate(p, menu.id)) return p;
      for (const b of blockList(p)) {
        const index = blockIndex.get(b.id);
        if (index !== undefined && chosen.has(b.id)) patchFromRow(b, blocks[index], { review });
      }
      return p;
    });
  };
  const touchBlock = (id: string) => {
    if (playing === id) cancelSeek();
  };
  const movePanel = (next: string | null) => {
    // A focusless click can leave the caret in the old row. Its own blur will release it.
    if (panel && panel !== next && !document.getElementById(rowId(panel))?.contains(document.activeElement)) {
      retention.defer(panel);
    }
    if (next) keepRow(next);
    setPanel(next);
  };
  const actions = (b: Block): BlockActions => ({
    stressEditor: installed && acting && !conflict ? { installed, reload } : undefined,
    takeAccess: n => takeAccess(b.id, n),
    locked: locked(b),
    history: () => setHistory(true),
    menu: (x, y, target) => openMenu(b.id, x, y, target),
    select: (range, toggle) => {
      selectBlock(b.id, range, toggle);
      if (wide && panel && panel !== b.id) movePanel(b.id);
    },
    panel: (open) => movePanel(open ? b.id : null),
    focus: () => {
      activeBlock.current = b.id;
      if (wide && panel && panel !== b.id) movePanel(b.id);
      else keepRow(b.id);
    },
    release: () => {
      if (wide && panel === b.id) return;
      retention.cancel(b.id);
      releaseRow(b.id);
    },
    recording: recordingRows.get(b.id)?.phase,
    rereadRecording: () => imports.retry(b.id, reload),
    ownRef: (file, whole, keep) => editingAction(async () => {
      if (fragment === b.id || conflict || (keep && locked(b))) return;
      const lease = imports.reserve(b.id, "uploading");
      if (!lease) return;
      let sent = false;
      try {
        if (!await askCloneTerms() || !lease.current()) return;
        await flushStrict();
        if (!lease.current()) return;
        if (latestProject.current !== project || diagnosticActivity.isBusy() ||
            isObsoleteSnapshot(project) || (keep && locked(b))) throw new Error(t("speech.changedElsewhere"));
        sent = true;
        const answer = await speechApi.setOwnRef(pid, b.id, file, whole, keep);
        lease.refresh(answer, reload);
      } catch (e) {
        if (!lease.current()) return;
        // A lost reply is not proof of a failed write. Reread without repeating the POST.
        if (sent) lease.refresh(undefined, reload);
        setJobError(errorText(e));
        throw new Error(errorText(e), { cause: e });
      } finally {
        lease.cancel();
      }
    }),
    setText: (text) => edit((p) => { const at = locate(p, b.id); if (at) p.chapters[at[0]].blocks[at[1]].text = text; return p; }),
    setExpression: (text) => edit((p) => {
      const at = locate(p, b.id);
      if (at) {
        const current = p.chapters[at[0]].blocks[at[1]];
        if (project && engineOf(p, current) === engineOf(project, b) &&
          current.text === b.text && current.review !== "approved" && !locked(current)) current.text = text;
      }
      return p;
    }, true),
    fragment: () => {
      if (locked(b) || conflict || fragment) return;
      const lease = imports.reserve(b.id, "opening");
      if (!lease) return;
      let opened = false;
      void afterSave("fragment", () => {
        if (!lease.current()) return;
        if (latestProject.current !== project || diagnosticActivity.isBusy() || isObsoleteSnapshot(project)) {
          throw new Error(t("speech.changedElsewhere"));
        }
        opened = true;
        setFragment(b.id);
      }).finally(() => { if (!opened) lease.cancel(); });
    },
    patch: (change) => {
      if (!session.active) return;
      if (["active", "pinned", "review", "approved_take", "takes", "ab"].some(key => Object.hasOwn(change, key))) {
        if (latestProject.current !== project || locked(b)
          || [change.active, change.pinned, change.approved_take].some(n => n != null && takeAccess(b.id, n))) return;
        if (change.takes && b.takes.some(item => takeAccess(b.id, item.n)
          && JSON.stringify(change.takes!.filter(next => next.n === item.n)) !== JSON.stringify([item]))) return;
      }
      touchBlock(b.id);
      edit((p) => { const at = locate(p, b.id); if (at) patchFromRow(p.chapters[at[0]].blocks[at[1]], b, change); return p; });
    },
    compare: () => { if (!locked(b)) void afterSave("compare", () => setComparing(b.id)); },
    split: (pos) => {
      const canSplit = (src: Block) => src.text === b.text && src.review !== "approved"
        && src.pinned == null && src.start == null && src.end == null;
      const index = blockIndex.get(b.id);
      if (latestProject.current !== project || index === undefined || !canSplit(blocks[index])) return;
      const value = b.text.replace(/\r\n?/g, "\n");
      if (!Number.isInteger(pos) || pos <= 0 || pos >= value.length || value.codePointAt(pos - 1)! > 0xffff) return;
      // The textarea counts a Windows line ending as one UTF-16 unit.
      const offset = value === b.text ? pos : sourceOffsets(b.text, value, pos, pos)[0];
      const head = b.text.slice(0, offset).trim();
      const tail = b.text.slice(offset).trim();
      if (!head || !tail) return;
      edit((p) => {
        const at = locate(p, b.id);
        if (!at) return p;
        const list = p.chapters[at[0]].blocks;
        const src = list[at[1]];
        if (!canSplit(src)) return p;
        const id = newId();
        if (!id || locate(p, id)) throw new ApiError("invalid_response", "block.id");
        list.splice(at[1] + 1, 0, { ...unvoicedCopy(src, id), text: tail, pause_ms: src.pause_ms });
        src.text = head;
        src.pause_ms = null;
        return p;
      });
    },
    mergeNext: () => edit((p) => {
      const at = locate(p, b.id);
      if (!at) return p;
      const list = p.chapters[at[0]].blocks;
      const next = list[at[1] + 1];
      if (!next) return p;
      list[at[1]].text = `${list[at[1]].text.trim()} ${next.text.trim()}`.trim();
      list.splice(at[1] + 1, 1);
      return p;
    }),
    insertAfter: () => {
      let id: string | null = null;
      edit((p) => { id = insertBlock(p, b.id, "below", newId()); return p; });
      if (id) { keepRow(id); setSelected([id]); setAnchor(id); showBlockRow(id, { focus: true }); }
    },
    move: (dir) => edit((p) => {
      const at = locate(p, b.id);
      if (!at) return p;
      const list = p.chapters[at[0]].blocks;
      const to = at[1] + dir;
      if (to < 0 || to >= list.length) return p;
      [list[at[1]], list[to]] = [list[to], list[at[1]]];
      return p;
    }),
    remove: () => {
      if (blocks.length <= 1 || !blockIndex.has(b.id)) return;
      edit((p) => { removeBlocks(p, [b.id]); return p; });
    },
    synth: (force) => void runSynth({ ids: [b.id], force }),
    restart: !job || (job.completion && job.ids?.length === 1 && job.ids[0] === b.id)
      ? () => restartBlock(b.id) : undefined,
    cancel: () => void stopSynth(),
    play: () => {
      if (playing === b.id) { stopAudio(); return; }
      if (!continuous && project && !(playbackProject && currentPlaybackTake(playbackProject, playbackById.get(b.id))) && !currentPlaybackTake(project, b)) {
        if (!b.hidden && stateOf(b) !== "skipped") playBlock(b, []);
        return;
      }
      listenFrom(b.id);
    },
    ab: (n) => {
      if (playing !== b.id) { playBlock(b, [], n); return; }
      playBlock(b, [], playingTake === n ? activeTake(b)?.n : n, audio.current?.currentTime ?? 0);
    },
    playFrom: () => playFromHere(b.id),
    stress: () => void stressBlocks([b.id]),
    pick: (w, value) => pickVariant(b, w, value),
  });

  const storyBlocked = !!conflict || !!job || !!stoppingJob || restarting || pendingAutoplay || synthQueue.length > 0 ||
    !!currentBook || textDialog || recordingRows.size > 0 || !!fragment || !!comparing || spelling || !!stressing ||
    casting || picking || splitting || !!asking || enriching || !!enriched || !!recast || !!unlink ||
    !!proposal.dialog || exporting || musicOpen || dictionary || quality || settings || history || linting;
  const blockedNow = useRef(storyBlocked);
  useLayoutEffect(() => { blockedNow.current = storyBlocked; }, [storyBlocked]);
  const openStory = () => {
    if (!session.active || !project || storyOwner.current || blockedNow.current) return;
    const available = () => session.active && !blockedNow.current && !departure.current &&
      !latestJob.current && !submitting.current && !jobObserver.current && !pendingNotice.current &&
      !discoveryRequest.current && knownSynth.current !== null && !restart.pending && !handoff.current &&
      !roleRequest.current && !director.current && !pendingEdits.current.size && cloning.current !== session &&
      !pendingBook.current && !bookSubmission.current && !bookChoice.current && !drag.current &&
      imports.get() === recordingRows && !recordingRows.size && !diagnosticActivity.isReading();
    if (!available()) { setJobError(t("pr036edit.busy")); return; }
    let apply: ReturnType<typeof prepareStory>;
    try { apply = prepareStory(); }
    catch (problem) { setJobError(errorText(problem)); return; }
    const owner = { session, running: false };
    storyOwner.current = owner;
    const started = generation.current;
    const trigger = document.querySelector<HTMLButtonElement>('[data-story-menu] button[aria-haspopup="menu"]');
    const close = () => {
      if (!session.active || storyOwner.current !== owner) return;
      storyOwner.current = null;
      setStory(null);
      requestAnimationFrame(() => {
        if (session.active && !storyOwner.current && !coveringLayerOpen()) trigger?.focus();
      });
    };
    const confirm = async () => {
      if (storyOwner.current !== owner || owner.running || !session.active) return;
      owner.running = true;
      try {
        if (!available() || started !== generation.current) throw new Error(t("speech.changedElsewhere"));
        await flushStrict();
        if (storyOwner.current !== owner || !available() || started !== generation.current) {
          throw new Error(t("speech.changedElsewhere"));
        }
        const fresh = await apply(current => {
          const next = newStory(current, t("speech.narrator"), newId);
          stopAudio();
          splitGeneration.current++;
          latestProject.current = next;
          setSelected([]);
          setAnchor(null);
          setMenu(null);
          setPanel(null);
          forgetRows([...blockIndex.keys()]);
          revealWant.current = null;
          setRevealKeep(null);
          setStageView(null);
          setReturnSelection([]);
          setSearching(false);
          setFound({ re: null, current: null });
          setShownState("all");
          setShownReview("all");
          setFilterQuery("");
          setMatchAt(0);
          setNotes({});
          setNote(null);
          setJobError(null);
          setExported(false);
          setTimelineOpen(false);
          setCastOpen(false);
          return next;
        });
        if (!session.active || storyOwner.current !== owner) return;
        storyOwner.current = null;
        setStory(null);
        setNote(t("pr036reset.next", { action: t("enrich.extend") }));
        revealBlock(fresh.chapters[0].blocks[0].id, { focus: true });
      } catch (problem) {
        if (session.active && storyOwner.current === owner) {
          close();
          setJobError(errorText(problem));
        }
      }
    };
    setStory({ session, confirm, cancel: () => { if (!owner.running) close(); } });
  };

  return {
    storyDialog, storyBlocked, openStory,
    actingContext: acting?.context ?? null,
    pid, onBack, leaveProject, t, i18n, project, error, saving, edit, undo, redo, canUndo, canRedo, afterSave, flushStrict, reload, replace,
    conflict, resolveConflict, diagnosticActivity, isDiagnosticCurrent, proposalDialog: proposal.dialog,
    blockList, locate, pausedBeforeStart, blocks, blockIndex, counts: displayCounts, stateOf, engines, simple, keys, pushActivity,
    job, stoppingJob, jobError: jobError ?? discoveryError ??
      (queueError && queueError.owner === job && queueError.session === session ? queueError.message : null),
    setJobError: (message: string | null) => {
      setJobError(message);
      if (message === null) {
        setDiscoveryError(null);
        setQueueError(null);
      }
    },
    runSynth, stopSynth, pendingAutoplay, dirty, cost,
    restarting,
    groupStop: groupTarget && groupTarget === job ? {
      cancel: () => setGroupTarget(null),
      confirm: () => {
        setGroupTarget(null);
        if (latestJob.current === groupTarget) void stopConfirmed();
      },
    } : null,
    synthQueue, setQueueList: (remaining: QueuedSynth[]) => {
      if (!job || !session.active || latestJob.current !== job || !jobObserver.current) return;
      // A post-delete GET carries a complete queue; a clear acknowledgement carries no snapshot.
      const ticket = queueResponseTicket(remaining);
      if (ticket !== undefined) {
        if (ticket > Math.max(publishedQueueTicket.current, invalidatedQueueTicket.current, acknowledgedRemoval.current)) {
          publishedQueueTicket.current = ticket;
          setQueueList(remaining);
          setQueueError(null);
        }
        return;
      }
      confirmRemoval(withoutRemoved(synthQueue, remaining), remaining.length ? "single" : "empty", removalTickets.current.get(synthQueue));
      if (queueRead.current?.owner === job) queueRead.current.refresh = true;
      else void readQueue(job);
    }, queueOpen, setQueueOpen, editQueued,
    settings, setSettings, exporting, setExporting, exported, setExported, dictionary, setDictionary, onDictionarySaved,
    searching, setSearching, found, setFound, onFound, timelineOpen, setTimelineOpen, musicOpen, setMusicOpen,
    history, setHistory, historyAccess, canAssign, unlinkDialog, linting, setLinting, quality, setQuality, comparing, setComparing, fragment, setFragment,
    textDialog, setTextDialog, bookFile, bookDialog, currentBook, bookPreview, privatePreview, openEditedBook, closeBook, rememberApplyOutcome, beforeBookSubmit, bookCreated,
    castOpen, setCastOpen, casting: casting || splitting, castCharacters, picking, autoCast, speakers, tintOf, castVoice, setCharacter, addLastBlock,
    recast, setRecast, castBlocks, setCast, emotions: [...emotions], setEmotion, variantsFor,
    enriching, enrich, enriched, setEnriched, asking, setAsking, direct, splitting: splitting || casting, splitSpeech,
    note, setNote, notes, stressMissing, setStressMissing, stressing, stressBlocks,
    canSpell, spelling, spellSelection,
    selected, setSelected, shownState, setShownState, shownReview, setShownReview, filterQuery, setFilterQuery,
    matchAt, setMatchAt, jumpMatch, countOf, countText, shownBlocks, shownIds, keptIds, revealBlock,
    bookStages, stageView, stageResultIndex, openBookStage, focusStageFact, stepStageResult, returnSelection: liveReturnSelection, returnToSelection, revealKeep,
    sensors, neighbors, onDragPending, onDragStart, onDragOver, onDragEnd, clearDrag, announcements, chapterItemIds,
    actions, panel, wide, side, setSide, touchBlock,
    menu, setMenu, menuRef, menuIds, cloneChosen, addNear, markReview, deleteChosen,
    menuTags: menu?.target && !engines?.find(e => e.id === menu.target?.engine)?.unavailable
      ? libraries.get(menu.target.engine) : undefined,
    playing, playingTake, queue, audio, volume, paused, speed, waitAt, transportBlocks, continuous, auditioning,
    toggleContinuous, timeline, seekToProject, listenFrom, playBlock, pauseAudio, resumeAudio, stopAudio,
    skip, changeRate, showBlock, editSpoken, playMedia,
  };
}
