import { useCallback, useEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { ArrowLeft, AudioLines, BookOpen, BookUp, ChartGantt, Check, CopyPlus, Download, Drama, FileText, History, ListOrdered, Loader2, MessagesSquare, PenLine, Play, Redo2, Search, Settings2, Sparkles, SpellCheck, Square, Trash2, Undo2, Users, Wand2, Wrench, X, ListChecks, Scale } from "lucide-react";
import { api, ApiError, BASE, JobCancelledError, type JobSnapshot } from "../../lib/api";
import type { VoiceAge, VoiceGender } from "../../lib/api";
import { activeTake, previousForMatch, reviewLanguage, engineOf, fxOf, newId, VOICE_FX, spliceChars, SPEAKER_TINTS, speechApi, stressDoubts, voiceOf, type Block, type BlockState, type SpeechProject, type QueuedSynth, type StressWord, type BookPreview } from "../../lib/speech";
import { openSettings } from "../../lib/settingsNav";
import { useSpeechProject } from "../../lib/useSpeechProject";
import BookImport from "./BookImport";
import { sentenceAt, wordAt, wordTimes } from "../../lib/readAlong";
import { stopLivePlayback, useLivePlayback } from "../../lib/livePlayback";
import { LAYER_OPENED, coveringLayerOpen, useEscapeLayer } from "../../lib/escape";
import { useEngines } from "../../lib/engines";
import { followJob } from "../../lib/followJob";
import { errorText, targetReferenceLanguage, useVoices } from "../../lib/voices";
import { directorApi, type AcceptedTake, type DirectorReport } from "../../lib/directorReview";
import { named } from "../../lib/a11y";
import EditorMore from "../EditorMore";
import StepBar from "./StepBar";
import LintDialog from "./LintDialog";
import EngineAB from "./EngineAB";
import QualityReport, { QualityButton } from "./QualityReport";
import OwnParams from "./OwnParams";
import { useSimpleMode } from "../../lib/simpleMode";
import type { BlockVoiceVariants } from "./VoiceVariants";
import { comboOf, matches, modalOpen, typingIn, unclaimedDelete, useShortcuts } from "../../lib/shortcuts";
import { currentUiZoom, menuPlacement } from "../../lib/uiScale";
import DirectorAsk from "./DirectorAsk";
import DeliveryDialog from "./DeliveryDialog";
import EnrichDialog, { type EnrichChange, type EnrichMode } from "./EnrichDialog";
import { cloudApi } from "../../lib/cloud";
import Transport, { type TransportBlock } from "./Transport";
import { RATES } from "./rates";
import { useStore } from "../../store";
import { usePublishEditor } from "../../lib/editorBridge";
import { safeNumeralUpdates, type NumeralRequestBlock } from "../../lib/numerals";
import ErrorNote from "../ErrorNote";
import RecastDialog from "./RecastDialog";
import { CLOUD_ENGINE_NAMES, askCloud, askDirector } from "../../lib/cloudConsent";
import { JOBS_CHANGED, bridgeError, isMine, useChanged } from "../../lib/mcpBridge";
import { closestCenter, DndContext, KeyboardSensor, PointerSensor, useSensor, useSensors, type Announcements, type DragEndEvent, type UniqueIdentifier } from "@dnd-kit/core";
import { SortableContext, sortableKeyboardCoordinates, verticalListSortingStrategy } from "@dnd-kit/sortable";
import BlockRow, { type BlockActions } from "./BlockRow";
import LazyBlock from "./LazyBlock";

/** Where the settings mend what keeps voicing from starting, by the studio's code for it. */
const NOT_READY_SETTINGS: Record<string, string> = { no_key: "cloud:key", model_missing: "models", no_device: "models" };
import { LAZY_FROM, showBlockRow } from "./blockRows";
import { playableOrder, timelineOf, pauseAfter, pausePosition, seekProject } from "../../lib/transportTimeline";
import { runCovers } from "../../lib/synthRun";
import { playbackModel, stepTarget } from "../../lib/playbackSession";
import { changedBlocks, editsAfter, withLiveBlocks } from "../../lib/autoplaySnapshot";
import { QUEUE_POLL_MS, audibleHead, dropSkipped, handlePlaybackFailure, pauseLeftNow, playableState, queueMove, startPause, type PauseWait } from "../../lib/playbackQueue";
import { playbackOrder, readContinuous, writeContinuous } from "../../lib/continuousPlayback";
import { STATUS_FILTERS, visibleBlocks, type ReviewFilter, type StatusFilter } from "../../lib/blockFilter";
import { chapterVoiceEngine, chapterVoiceOf, duplicateBlocks, insertBlock, removeBlocks, setChapterVoice } from "../../lib/blockEdits";
import { cancelRowRelease, retainedAlive, rowContainsFocus, scheduleRowRelease, watchRowRelease } from "../../lib/rowRetention";
import VoicePicker from "./VoicePicker";
import ProjectSettings from "./ProjectSettings";
import ProjectTextDialog from "./ProjectTextDialog";
import FragmentRevoice from "./FragmentRevoice";
import ExportDialog from "./ExportDialog";
import DictionaryDialog from "./DictionaryDialog";
import SearchReplace from "./SearchReplace";
import ProjectTimeline, { type Montage, type OverlapChoice } from "./ProjectTimeline";
import DirectorReviewPanel from "./DirectorReviewPanel";
import DirectorCompare from "./DirectorCompare";
import MusicDialog from "./MusicDialog";
import EngineSelect from "./EngineSelect";
import HistoryDialog from "./HistoryDialog";
import Hint, { Tip } from "../Hint";

function blockList(p: SpeechProject): Block[] {
  return p.chapters.flatMap((c) => c.blocks);
}

/** The blocks as the player sees them: the kept part of the take each block sounds, and whether it sounds at all. */
function transportOf(p: SpeechProject): TransportBlock[] {
  return p.chapters.flatMap((c) => c.blocks.map((b) => {
    const current = activeTake(b);
    const take = playableState(p.status?.[b.id], current) ? current : null;
    // The player sounds the part of the take the block keeps: a take whose edges were moved counts from its cut.
    const duration = take ? (take.cut ? Math.max(0, take.cut[1] - take.cut[0]) : take.duration) : null;
    // A hidden block never sounds: the player drops it from the queue, so the scale leaves it out too.
    const skipped = b.hidden || p.status?.[b.id]?.state === "skipped";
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

/** A slider drag sends many moments: a seek restarts the take it lands in, so the player follows the latest one only. */
const SEEK_THROTTLE_MS = 120;
/** The inter-block pause is waited in slices of this length, so holding it can keep the part that is left. */
const GAP_SLICE_MS = 250;

const WIDE = "(min-width: 1280px)";
/** The stored row-retention list prunes ids whose blocks were deleted (the Delete key handler runs before it is declared). */
const FORGET_ROWS = "speech:forget-rows";
/** Whether the window is wide enough for the block panel to stand beside the list. */
function useWide(): boolean {
  return useSyncExternalStore((change) => {
    const query = window.matchMedia(WIDE);
    query.addEventListener("change", change);
    return () => query.removeEventListener("change", change);
  }, () => window.matchMedia(WIDE).matches);
}

/** A play() that a pause stopped before the sound started: the player is paused as asked, nothing failed. */
function pausedBeforeStart(e: unknown): boolean {
  return e instanceof DOMException && e.name === "AbortError";
}

export default function ProjectEditor({ pid, onBack }: { pid: string; onBack: () => void }) {
  const { t, i18n } = useTranslation();
  // Undo/Redo and every direct edit replace the project without a block action, so the before/after pair is reported
  // through a ref that the editor fills once its tracking state is declared: a local change the run must see, while a
  // job's reload never passes through the local edit path.
  const localChange = useRef<((before: SpeechProject, after: SpeechProject) => void) | null>(null);
  const onLocalChange = useCallback((before: SpeechProject, after: SpeechProject) => { localChange.current?.(before, after); }, []);
  const { project, error, saving, edit, undo, redo, canUndo, canRedo, flush, flushStrict, reload, refresh, replace } = useSpeechProject(pid, onLocalChange);
  const [job, setJob] = useState<{ id: string; ids: string[] | null; suffix?: string[] | null; forced?: boolean } | null>(null);
  const latestProject = useRef(project);
  const latestJob = useRef(job);
  const jobEpoch = useRef(0);
  // A run asked for here whose job has not reached setJob yet: the queue must wait for it instead of reading its
  // unvoiced head as the end of the queue.
  const runPending = useRef(false);
  const savingNow = useRef(saving);
  // The revision-neutral snapshot the completion autoplay read: the queue plays its remaining blocks from it while the
  // editor's own copy may still be behind the takes the run wrote, and the copy it was read against.
  const autoplayFresh = useRef<SpeechProject | null>(null);
  // The same snapshot as render state: the transport's own scale and the seek resolve from the data the queue plays.
  const [autoplayView, setAutoplayView] = useState<SpeechProject | null>(null);
  // The queued blocks the window edited while the run owns playback: their live copies stand in for the snapshot's, so a
  // trim or a hidden toggle the reader made is what the run plays, while untouched queued blocks keep the job's fresh takes.
  const [editedIds, setEditedIds] = useState<ReadonlySet<string>>(() => new Set());
  // The callbacks that schedule playback (the gap timers, seeks, snapshot navigation) run outside this render: they read
  // the edited blocks through this ref so they play the same reconciled model the transport shows.
  const editedIdsRef = useRef(editedIds);
  useEffect(() => { editedIdsRef.current = editedIds; }, [editedIds]);
  // The local edits the reader makes, numbered so a voicing run can tell the edits it must ride along from the takes its
  // own reloads bring: only a local edit is numbered here. The before/after pair comes from the shared edit/history path,
  // so an edit made through any dialog or bulk action is numbered too. The count is a reference: an overlapping run's
  // early return must not switch the tracking off while another run is still awaiting its job or completion read.
  const localEditSeq = useRef(0);
  const localEdits = useRef(new Map<string, number>());
  // How many voicing runs are outstanding: the numbering is needed while one is, or while its snapshot owns playback.
  // Ordinary editing before a run is flushed before the completion read, so it does not have to walk the book for it.
  const trackedRuns = useRef(0);
  useEffect(() => { latestProject.current = project; latestJob.current = job; savingNow.current = saving; }, [project, job, saving]);
  // The player's setting is read before the editor's error state: a window whose storage refuses the read says why in
  // that state, and the setting then lasts for the session rather than being quietly off.
  const [storedContinuous] = useState(() => readContinuous(() => window.localStorage));
  const [jobError, setJobError] = useState<string | null>(storedContinuous.error);
  const [playing, setPlaying] = useState<string | null>(null);
  const [playingTake, setPlayingTake] = useState<number | null>(null);
  const playingTakeNow = useRef(playingTake);
  const [queue, setQueue] = useState<string[]>([]);
  const existingOnly = useRef(false);
  const [settings, setSettings] = useState(false);
  const [exporting, setExporting] = useState(false);
  const [dictionary, setDictionary] = useState(false);
  const [searching, setSearching] = useState(false);
  const [found, setFound] = useState<{ re: RegExp | null; current: string | null }>({ re: null, current: null });
  const onFound = useCallback((re: RegExp | null, current: string | null) => setFound({ re, current }), []);
  // стабильная ссылка для окна словаря: новый колбэк на каждый рендер — лишняя зависимость его эффектов
  const onDictionarySaved = useCallback(() => { refresh(); }, [refresh]);
  const [timelineOpen, setTimelineOpen] = useState(false);
  const [directorOpen, setDirectorOpen] = useState(false);
  const [directorReport, setDirectorReport] = useState<DirectorReport | null>(null);
  const [directorReload, setDirectorReload] = useState(0);
  const [projectSaved, setProjectSaved] = useState(0);
  const wasSaving = useRef(false);
  const [directorTempo, setDirectorTempo] = useState<string | null>(null);
  const [directorCompare, setDirectorCompare] = useState<{ block: string; baselineChapter?: string } | null>(null);
  const directorPreview = useRef<HTMLAudioElement | null>(null);
  useEffect(() => {
    if (wasSaving.current && !saving) setProjectSaved((n) => n + 1);
    wasSaving.current = saving;
  }, [saving]);
  useEffect(() => {
    if ((!directorOpen && !timelineOpen) || saving) return;
    let alive = true;
    directorApi.report(pid).then((value) => { if (alive) setDirectorReport(value); }, (e: unknown) => {
      if (alive) { setDirectorReport(null); setJobError(errorText(e)); }
    });
    return () => { alive = false; };
  }, [pid, directorOpen, timelineOpen, directorReload, saving]);
  const refreshDirector = useCallback(() => setDirectorReload((n) => n + 1), []);
  const openDirectorCompare = useCallback((block: string, baselineChapter?: string) => {
    setDirectorCompare({ block, ...(baselineChapter ? { baselineChapter } : {}) });
    setDirectorOpen(true);
  }, []);
  const playDirectorJoin = useCallback((url: string) => {
    directorPreview.current?.pause();
    const player = new Audio(BASE + url);
    player.volume = 1;
    directorPreview.current = player;
    void player.play().catch((e: unknown) => setJobError(errorText(e)));
  }, []);
  const [musicOpen, setMusicOpen] = useState(false);
  const [history, setHistory] = useState(false);
  const [castOpen, setCastOpen] = useState(false);
  const simple = useSimpleMode();
  const keys = useShortcuts();
  const { listing: library } = useVoices();
  const variantsFor = (b: Block): BlockVoiceVariants | null => {
    if (!project || project.settings.one_voice || !library) return null;
    const own = voiceOf(project, b);
    if (!own) return null;
    const baseName = library.voices.find((v) => v.name === own)?.card.variant_of || own;
    const list = library.voices.filter((v) => v.card.variant_of === baseName);
    return list.length ? {
      baseName,
      base: library.voices.find((v) => v.name === baseName),
      inherited: voiceOf(project, { ...b, voice: null }),
      list,
    } : null;
  };
  const [exported, setExported] = useState(false);
  const [linting, setLinting] = useState(false);
  const [quality, setQuality] = useState(false);
  const [comparing, setComparing] = useState<string | null>(null);
  const [casting, setCasting] = useState(false);
  const castCharacters = async () => {
    if (!project) return;
    setCasting(true);
    try {
      if (!(await askDirector())) return;
      flush();
      for (const c of project.chapters) {
        const { job_id } = await speechApi.castChapter(pid, c.id);
        await followJob(job_id, "cast");
      }
    } catch (e) { setJobError(errorText(e)); } finally { setCasting(false); }
  };
  const [enriching, setEnriching] = useState(false);
  const [shownReview, setShownReview] = useState<ReviewFilter>("all");
  // A long book: show only the blocks that still need work, one state, or what the search finds.
  const [shownState, setShownState] = useState<StatusFilter>("all");
  const [filterQuery, setFilterQuery] = useState("");
  const [matchAt, setMatchAt] = useState(0);
  const [enriched, setEnriched] = useState<{ changes: EnrichChange[]; refused: number; mode: EnrichMode } | null>(null);
  /** The director's tags for the selected blocks, or every block: shown to keep or drop before anything changes. */
  const enrich = async (ids: string[] | null, mode: "tags" | "punctuation" = "tags") => {
    setEnriching(true);
    try {
      if (!(await askDirector())) return;
      await flush();
      const { job_id } = await speechApi.enrich(pid, ids, mode);
      setEnriched({ ...((await followJob(job_id, "enrich")) as { changes: EnrichChange[]; refused: number }), mode });
    } catch (e) { setJobError(errorText(e)); } finally { setEnriching(false); }
  };
  const [asking, setAsking] = useState<{ mode: "extend" | "rewrite"; error: string | null } | null>(null);
  /** The director asked inside the project: the script's next lines are added after the last block, the chosen blocks
   * worded anew are shown to keep or drop. Either is one edit, so Undo takes it back. */
  const direct = async (text: string, minutes: number) => {
    if (!asking) return;
    const mode = asking.mode;
    setEnriching(true);
    setAsking({ mode, error: null });
    try {
      if (!(await askDirector())) return;
      await flush();
      if (mode === "rewrite") {
        const { job_id } = await speechApi.enrich(pid, selected, "rewrite", text);
        setEnriched({ ...((await followJob(job_id, "enrich")) as { changes: EnrichChange[]; refused: number }), mode });
      } else {
        const { job_id } = await speechApi.extend(pid, minutes, text);
        const { lines } = (await followJob(job_id, "write")) as { lines: { speaker: string; text: string; direction: string }[] };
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
    } catch (e) { setAsking({ mode, error: errorText(e) }); } finally { setEnriching(false); }
  };
  // The selected blocks that still exist: a whole-text replacement made by another window or an agent reloads the
  // chapters under this one, and the removed ids must not stay and act on the new list.
  const [selectedIds, setSelected] = useState<string[]>([]);
  const liveBlockIds = new Set((project?.chapters ?? []).flatMap((c) => c.blocks.map((b) => b.id)));
  const selected = selectedIds.filter((id) => liveBlockIds.has(id));
  const [recast, setRecast] = useState<{ speaker: string; to: string | null } | null>(null);
  const [anchor, setAnchor] = useState<string | null>(null);
  const [delivery, setDelivery] = useState<string | null>(null);
  const [menu, setMenu] = useState<{ left: number; top: number; id: string } | null>(null);
  const [textDialog, setTextDialog] = useState(false);
  const [fragment, setFragment] = useState<string | null>(null);
  // The player runs the book as one when asked: blocks with the project pauses between them, on one scale.
  const [continuous, setContinuous] = useState(storedContinuous.on);
  const lastPlayedId = useRef<string | null>(null);
  const seekTimer = useRef<number | null>(null);
  const seekWanted = useRef<number | null>(null);
  // How much of the pause between two blocks a seek landed in is still to be waited: the queue waits that instead of
  // the whole pause after the block that played. The pause is timed from the moment its wait began, and a held pause
  // keeps what is left.
  const pauseLeft = useRef<number | null>(null);
  const gapLeft = useRef<number | null>(null);
  // The pause being waited now and when it began: what is left of it is measured from the clock, never from a slice
  // counted before its timer ran.
  const gapWait = useRef<PauseWait | null>(null);
  /** Where the project's own scale stands during a pause between blocks: the transport draws its slider from it. */
  const [waitAt, setWaitAt] = useState<number | null>(null);

  const [synthQueue, setQueueList] = useState<QueuedSynth[]>([]);
  const [queueOpen, setQueueOpen] = useState(false);
  const [notes, setNotes] = useState<Record<string, { text: string; words: StressWord[] }>>({});
  const [stressing, setStressing] = useState<string[] | null>(null);
  const [stressMissing, setStressMissing] = useState(false);
  const [spellingNumerals, setSpellingNumerals] = useState(false);
  const audio = useRef<HTMLAudioElement | null>(null);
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
      if (matches(e, "search")) { e.preventDefault(); setMenu(null); setSearching(true); return; }
      if (typingIn(e.target)) return;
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
    const scrolled = (event: Event) => {
      if (event.target instanceof Node && menuRef.current?.contains(event.target)) return;
      setMenu(null);
    };
    window.addEventListener("scroll", scrolled, true);
    return () => window.removeEventListener("scroll", scrolled, true);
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
      edit((p) => { removeBlocks(p, present); return p; });
      // The stored retention list is pruned where it is declared: this effect runs before those declarations.
      window.dispatchEvent(new CustomEvent(FORGET_ROWS, { detail: present }));
      setSelected([]);
    };
    window.addEventListener("keydown", h);
    return () => window.removeEventListener("keydown", h);
  }, [selected, edit, project]);
  useEffect(() => () => { audio.current?.pause(); audio.current = null; directorPreview.current?.pause(); }, []);
  // A voicing run followed after the editor went away must not start a sound no transport can stop.
  const mounted = useRef(true);
  useEffect(() => {
    mounted.current = true;
    return () => { mounted.current = false; };
  }, []);
  useLivePlayback(pid);
  const setSpeechEngine = useStore((s) => s.setSpeechEngine);
  const engines = useEngines();
  // the emotion tags the selected blocks' engines read, and one put at the start of each of those blocks
  const emotionsOf = (id: string) => engines?.find((e) => e.id === id)?.tags.find(([c]) => c === "emotion")?.[1] ?? [];
  const emotions = project ? [...new Set(blockList(project).filter((b) => selected.includes(b.id)).flatMap((b) => emotionsOf(engineOf(project, b))))] : [];
  const setEmotion = (value: string) => {
    if (!value || !project) return;
    let done = 0, skipped = 0;
    edit((p) => {
      for (const b of blockList(p).filter((x) => selected.includes(x.id))) {
        const caps = engines?.find((e) => e.id === engineOf(p, b));
        if (!caps || !emotionsOf(caps.id).length) { skipped++; continue; }
        const [head, tail] = caps.tag_format.replace("{category}", "emotion").split("{value}");
        const escape = (x: string) => x.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
        const bare = b.text.replace(new RegExp(`^\\s*${escape(head)}[^\\s]+?${escape(tail ?? "")}`), "");
        b.text = value === "-" ? bare : `${head}${value}${tail ?? ""}${bare}`;
        done++;
      }
      return p;
    });
    pushActivity(t("speech.emotionApplied", { n: done, skipped }), "done");
  };
  const projectEngine = project ? engines?.find((e) => e.id === project.settings.engine)?.name ?? project.settings.engine : null;
  useEffect(() => {
    setSpeechEngine(projectEngine);
    return () => setSpeechEngine(null);
  }, [projectEngine, setSpeechEngine]);

  const blocks = useMemo(() => (project ? blockList(project) : []), [project]);
  // id -> flat index, so the block list does not do blocks.indexOf(b) per row (O(n^2) on 5000+ block books)
  const blockIndex = useMemo(() => new Map(blocks.map((b, i) => [b.id, i])), [blocks]);
  const speakers = useMemo(() => [...new Set(blocks.map((b) => b.speaker).filter(Boolean))], [blocks]);
  const tintOf = (s: string) => SPEAKER_TINTS[Math.max(0, speakers.indexOf(s)) % SPEAKER_TINTS.length];
  const stateOf = (b: Block): BlockState => project?.status?.[b.id]?.state ?? "pending";
  // While a completion run's queue plays, its read snapshot is the player's model: the editor's copy may still be behind
  // the takes the run wrote, and the transport, its scale and seeks must all describe what is actually heard.
  const playbackProject = useMemo(() => {
    const model = autoplayView && project && editedIds.size ? withLiveBlocks(autoplayView, project, editedIds) : playbackModel(autoplayView, project);
    // The pause the window set its project to is what a listen going on waits: the run's snapshot may predate that edit,
    // and the transport's scale must keep describing the pauses the queue really inserts.
    return autoplayView && project && model
      ? { ...model, settings: { ...model.settings, pause_same_ms: project.settings.pause_same_ms, pause_switch_ms: project.settings.pause_switch_ms } }
      : model;
  }, [autoplayView, project, editedIds]);
  // The run's model as the callbacks outside this render see it: its snapshot with the blocks the window edited meanwhile,
  // which is what playback, navigation and seeks must all resolve against.
  const reconciledModel = useCallback(() => {
    const snapshot = autoplayFresh.current;
    const live = latestProject.current;
    if (!snapshot) return live;
    if (!live) return snapshot;
    // The same model the transport shows: the window's edits over the run's snapshot, with its pause settings, so the
    // queue's waits and the slider's scale cannot disagree.
    return {
      ...withLiveBlocks(snapshot, live, editedIdsRef.current),
      settings: { ...snapshot.settings, pause_same_ms: live.settings.pause_same_ms, pause_switch_ms: live.settings.pause_switch_ms },
    };
  }, []);
  const transportBlocks = useMemo<TransportBlock[]>(() => (playbackProject ? transportOf(playbackProject) : []), [playbackProject]);
  const playbackBlocks = useMemo(() => (playbackProject ? blockList(playbackProject) : []), [playbackProject]);
  // An A/B audition or an older take is not the project's scale: it sounds on the block's own clock, as a stale-take
  // preview does.
  const auditioning = !!playing && playingTake != null && (() => {
    const b = playbackBlocks.find((x) => x.id === playing);
    return !!b && activeTake(b)?.n !== playingTake;
  })();
  const timeline = useMemo(
    () => timelineOf(transportBlocks, { pause_same_ms: playbackProject?.settings.pause_same_ms ?? 300, pause_switch_ms: playbackProject?.settings.pause_switch_ms ?? 600 }, continuous),
    [transportBlocks, playbackProject?.settings.pause_same_ms, playbackProject?.settings.pause_switch_ms, continuous],
  );
  // The take actually sounding: an A/B audition can make it different from the block's active take, and the player's clock
  // and the project slider then follow that recording, not the one the scale was built from.
  const soundingTake = playing ? playbackBlocks.find((b) => b.id === playing)?.takes.find((tk) => tk.n === playingTake) ?? null : null;
  const sounding = soundingTake
    ? { from: soundingTake.cut ? soundingTake.cut[0] : 0, span: soundingTake.cut ? Math.max(0, soundingTake.cut[1] - soundingTake.cut[0]) : soundingTake.duration }
    : null;
  const continuousNow = useRef(continuous);
  const toggleContinuous = () => {
    pauseLeft.current = null;
    const next = !continuous;
    continuousNow.current = next;
    if (!next) {
      if (seekTimer.current !== null) window.clearTimeout(seekTimer.current);
      seekTimer.current = null;
      seekWanted.current = null;
      if (playing) { queueNow.current = []; setQueue([]); }
      else stopAudio();
    } else if (playing && !auditioning) {
      const order = playableOrder(transportBlocks, playing);
      if (order[0] === playing) {
        existingOnly.current = true;
        queueNow.current = order.slice(1);
        setQueue(queueNow.current);
      }
    }
    setContinuous(next);
    const problem = writeContinuous(() => window.localStorage, next);
    if (problem) setJobError(problem);
  };
  // The deferred seek reads the player's state when it runs, not the render that scheduled it: a pause pressed during
  // the wait, or a covering layer that paused the sound, must keep it paused.
  const pausedNow = useRef(paused);
  const playingNow = useRef(playing);
  const queueNow = useRef(queue);
  // The pause between two blocks is timed on the project's own scale, and a seek that runs later needs that scale as it
  // is now: reading it from the effect's dependencies would restart the pause on every edit.
  const timelineNow = useRef(timeline);
  useEffect(() => {
    pausedNow.current = paused;
    playingNow.current = playing;
    playingTakeNow.current = playingTake;
    queueNow.current = queue;
    timelineNow.current = timeline;
  });
  // The read snapshot stops serving the queue when the reader changes what a queued block sounds (see the block actions):
  // from then on the window's own copy is the player's model.
  /** Jumps to a moment of the continuous player's scale: the block that holds it plays from its offset on. A drag sends
   * many moments, so the take restarts for the latest one rather than for every step of the slider. A seek while paused
   * loads that block where the moment says and leaves the player paused; a moment inside the pause between two blocks
   * waits what is left of that pause before the next one starts. */
  const seekToProject = (at: number) => {
    seekWanted.current = Math.max(0, at);
    if (seekTimer.current !== null) return;
    seekTimer.current = window.setTimeout(() => {
      seekTimer.current = null;
      const goal = seekWanted.current;
      seekWanted.current = null;
      if (goal === null) return;
      // A completion run's queue plays from its read snapshot: the seek resolves against the same reconciled model the
      // transport shows, so an edited take or a trim made to it is found at the coordinates the slider displays.
      const snapshot = autoplayFresh.current;
      const model = snapshot ? reconciledModel() : null;
      const seekTimeline = model
        ? timelineOf(transportOf(model), { pause_same_ms: model.settings.pause_same_ms ?? 300, pause_switch_ms: model.settings.pause_switch_ms ?? 600 }, continuous)
        : timelineNow.current;
      const hit = seekProject(seekTimeline.entries, goal);
      if (!hit) { stopAudio(); return; }
      // The refresh that brought this timeline may also have brought takes: resolve the order, the block and its take
      // against the project as it is when the seek runs, not the render that scheduled it.
      const live = model ?? latestProject.current;
      existingOnly.current = true;
      const audible = new Set(seekTimeline.entries.map((entry) => entry.id));
      const source = (live ? blockList(live) : blocks).filter((b) => audible.has(b.id));
      const order = source.map((b) => b.id);
      const from = order.indexOf(hit.id);
      if (from < 0) return;
      const block = source[from];
      const take = activeTake(block);
      if (!take) {
        const next = source.slice(from).find((b) => activeTake(b));
        if (next) playBlock(next, order.slice(order.indexOf(next.id) + 1), undefined, 0, pausedNow.current);
        return;
      }
      // A seek into the pause after this block waits there instead of sounding the end of the block: the queue sets out
      // from the block after it, and the held listen stays held.
      if (continuous && hit.pauseLeft > 0) {
        audio.current?.pause();
        audio.current = null;
        setPlaying(null);
        setPaused(pausedNow.current);
        gapWait.current = null;
        gapLeft.current = hit.pauseLeft * 1000;
        pauseLeft.current = null;
        setWaitAt(goal);
        setQueue(order.slice(from + 1));
        return;
      }
      const hold = pausedNow.current && (!!playingNow.current || queueNow.current.length > 0);
      // A seek within the block that is auditioning another take keeps that take: only the position moves, so the seek's
      // offset is put on that take's own trim rather than silently bringing the active take back.
      const audition = playingNow.current === block.id && playingTakeNow.current != null ? playingTakeNow.current : null;
      const heard = audition != null ? block.takes.find((tk) => tk.n === audition) ?? take : take;
      playBlock(block, order.slice(from + 1), audition ?? undefined, (heard.cut ? heard.cut[0] : 0) + hit.offset, hold);
      pauseLeft.current = hit.pauseLeft > 0 ? hit.pauseLeft : null;
    }, SEEK_THROTTLE_MS);
  };
  useEffect(() => () => { if (seekTimer.current !== null) window.clearTimeout(seekTimer.current); }, []);

  const { counts, voiced, total } = useMemo(() => {
    const counts: Record<string, number> = {};
    let voiced = 0;
    let total = 0;
    for (const b of blocks) {
      const state = b.hidden ? "skipped" : project?.status?.[b.id]?.state ?? "pending";
      counts[state] = (counts[state] ?? 0) + 1;
      if (state === "skipped") continue;
      total++;
      if (playableState(project?.status?.[b.id], activeTake(b))) voiced++;
    }
    return { counts, voiced, total };
  }, [blocks, project]);
  const jobId = project && job?.id;
  useEffect(() => {
    if (!jobId) return;
    const speechProgress = { jobId, voiced, total };
    useStore.setState({ speechProgress });
    return () => {
      if (useStore.getState().speechProgress === speechProgress) useStore.setState({ speechProgress: null });
    };
  }, [jobId, voiced, total]);
  // A row the reader is working in stays drawn whatever the filter says of its block: a status the save brings in must
  // not unmount the field that holds newer keystrokes. A row just inserted joins them until the caret leaves it.
  const [keptRows, setKeptRows] = useState<readonly string[]>([]);
  // The stored list loses an id the project no longer has: a Delete leaves no blur, and an Undo must not resurrect the
  // retention of a row that outlived its block.
  const blockIndexRef = useRef(blockIndex);
  useEffect(() => { blockIndexRef.current = blockIndex; }, [blockIndex]);
  // Every structural removal — a Delete from the keyboard, the toolbar or the menu, a merge taking the next block,
  // a delete from another window — prunes the stored list as the block index loses the id, so an Undo cannot bring
  // an exemption back. Only the tree that has lost a retained block changes anything, so ordinary edits do not.
  if (keptRows.some((id) => !blockIndex.has(id))) setKeptRows((cur) => retainedAlive(cur, blockIndex));
  const keepRow = useCallback((id: string) => {
    cancelRowRelease(id);
    setKeptRows((cur) => {
      const alive = retainedAlive(cur, blockIndexRef.current);
      return alive.includes(id) ? alive : [...alive, id];
    });
  }, []);
  const releaseRow = useCallback((id: string) => {
    cancelRowRelease(id);
    setKeptRows((cur) => (cur.includes(id) ? cur.filter((x) => x !== id) : cur));
  }, []);
  const forgetRows = useCallback((ids: readonly string[]) => setKeptRows((cur) => (cur.some((x) => ids.includes(x)) ? cur.filter((x) => !ids.includes(x)) : cur)), []);
  // The row the open panel leaves stays until the click that moved the focus lands, and while a field in the row itself is
  // still being typed in. Focus inside the leaving panel cannot keep the row: the switch closes that panel, and its
  // focused control is removed with it without emitting a blur.
  const releasePanelRow = (id: string) => scheduleRowRelease(id, () => {
    if (rowContainsFocus(id)) return;
    releaseRow(id);
  });
  useEffect(() => watchRowRelease(), []);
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
  const shownIds = useMemo(() => new Set(shownBlocks.map((b) => b.id)), [shownBlocks]);
  // A jump asked for from outside the list — the search bar, the quality report, the timeline, another window — must
  // reach a block the filter hides: the filters that hide it are cleared, and the row is shown once the list has it.
  const [revealNonce, setRevealNonce] = useState(0);
  const revealWant = useRef<{ id: string; focus?: boolean } | null>(null);
  const revealBlock = useCallback((id: string, how: { smooth?: boolean; focus?: boolean } = {}) => {
    if (!shownIds.has(id)) {
      setShownState("all");
      setShownReview("all");
      setFilterQuery("");
      setMatchAt(0);
    }
    revealWant.current = { id, focus: how.focus };
    setRevealNonce((n) => n + 1);
  }, [shownIds]);
  useEffect(() => {
    const want = revealWant.current;
    if (!want || !shownIds.has(want.id)) return;
    revealWant.current = null;
    showBlockRow(want.id, { smooth: true, focus: want.focus });
  }, [revealNonce, shownIds]);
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
  usePublishEditor({
    kind: "speech",
    pid,
    state: () => ({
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
        if (!id && playing && paused) return resumeAudio();
        if (!id) throw bridgeError("missing", { command: "player_play", field: "id" });
        const b = blocks.find((x) => x.id === id);
        if (!b) throw bridgeError("no_line", { id });
        if (on) return listenFrom(b.id, true, true);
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

  // A stop ends the run of blocks: a new listen starts with no pause, not with the pause after the block that played
  // in the previous one. A seek asked for a moment ago is dropped too, so the slider cannot start the sound again.
  const stopAudio = useCallback(() => {
    existingOnly.current = false;
    audio.current?.pause();
    audio.current = null;
    setPlaying(null);
    setPaused(false);
    setQueue([]);
    lastPlayedId.current = null;
    pauseLeft.current = null;
    gapLeft.current = null;
    gapWait.current = null;
    autoplayFresh.current = null;
    setAutoplayView(null);
    setEditedIds(new Set());
    setWaitAt(null);
    if (seekTimer.current !== null) window.clearTimeout(seekTimer.current);
    seekTimer.current = null;
    seekWanted.current = null;
  }, []);
  // A pause between two blocks is part of the listen: with no block sounding the pause is the transport's to hold.
  const pauseAudio = () => {    if (playing) audio.current?.pause();
    else if (!queue.length) return;
    else if (gapWait.current) {
      // What has not run of the pause waits with the held listen; the wait is over, so a second hold cannot shrink it.
      gapLeft.current = pauseLeftNow(gapWait.current);
      gapWait.current = null;
    }
    setPaused(true);
  };
  const pauseLatest = useRef(pauseAudio);
  useEffect(() => { pauseLatest.current = pauseAudio; });
  useEffect(() => {
    // A covering window that opens now is the newest window: the block menu, with its backdrop above the others, goes
    // first, and the sound pauses with it.
    const pause = () => { setMenu(null); pauseLatest.current(); };
    window.addEventListener(LAYER_OPENED, pause);
    return () => window.removeEventListener(LAYER_OPENED, pause);
  }, []);
  const resumeAudio = () => {
    if (!playing) {
      if (queue.length) setPaused(false);
      return;
    }
    if (!audio.current) return;
    setPaused(false);
    const a = audio.current;
    a.play().catch((e: unknown) => handlePlaybackFailure(a, audio.current, e, stopAudio, (error) => setJobError(errorText(error))));
  };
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
    const wait = gapWait.current;
    if (wait) {
      // The pause runs on the player's speed: re-time what is left so a speed change mid-gap keeps the project's silence.
      const left = pauseLeftNow(wait);
      gapWait.current = startPause(left, r);
      gapLeft.current = left;
    }
    rate.current = r;
    setSpeed(r);
    if (audio.current) audio.current.playbackRate = r;
  };
  const playBlock = useCallback((b: Block, rest: string[], n?: number, at = 0, hold = false) => {
    const take = (n == null ? null : b.takes.find((tk) => tk.n === n)) ?? activeTake(b);
    if (!take) return;
    // A tail of hidden, deleted or skipped blocks cannot sound: the run ends here, not only when the queue is empty. The
    // live lookup is built once for the whole tail.
    const liveNow = latestProject.current;
    const liveMap = new Map(liveNow ? blockList(liveNow).map((x) => [x.id, x]) : []);
    const hasTail = rest.some((id) => {
      const lb = liveMap.get(id) ?? null;
      return !!lb && !lb.hidden && (liveNow?.status?.[id]?.state ?? "pending") !== "skipped";
    });
    audio.current?.pause();
    const fx = latestProject.current ? fxOf(latestProject.current, b) : null;
    const url = speechApi.takeUrl(pid, take.file, fx, b.mix, take.cut, latestProject.current?.settings.loudness);
    const a = new Audio(`${url}${url.includes("?") ? "&" : "?"}n=${take.n}`);
    a.volume = volume.current;
    a.playbackRate = rate.current;
    const [from, to] = take.cut ?? [0, Infinity];
    const startAt = Math.max(at, from);
    if (startAt > 0) a.addEventListener("loadedmetadata", () => { a.currentTime = Math.min(startAt, Math.max(0, a.duration - 0.05)); }, { once: true });
    if (to < Infinity) a.addEventListener("timeupdate", () => {
      if (a.currentTime >= to && !a.paused) {
        a.pause();
        if (audio.current !== a) return;
        setPlaying(null);
        // The take's own edge ended the listen, not its `onended`: the autoplay session is over too when nothing follows.
        if (!queueNow.current.length || (queueNow.current === rest && !hasTail)) { autoplayFresh.current = null; setAutoplayView(null); setEditedIds(new Set()); }
      }
    });
    audio.current = a;
    setPlaying(b.id);
    setPlayingTake(take.n);
    setPaused(hold);
    pauseLeft.current = null;
    gapWait.current = null;
    gapLeft.current = null;
    setWaitAt(null);
    lastPlayedId.current = b.id;
    setQueue(rest);
    const fail = (e: unknown) => handlePlaybackFailure(a, audio.current, e, stopAudio, (error) => setJobError(errorText(error)));
    a.onerror = () => fail(new Error(a.error?.message || t("speech.playbackError", { code: a.error?.code ?? 0 })));
    a.onended = () => {
      if (audio.current !== a) return;
      setPlaying(null);
      // The autoplay session ends with its last block: the editor's copy is the player's model again.
      if (!queueNow.current.length || (queueNow.current === rest && !hasTail)) { autoplayFresh.current = null; setAutoplayView(null); setEditedIds(new Set()); }
    };
    // A seek made while paused loads and positions the take; the sound starts only when the reader resumes.
    if (hold) return;
    a.play().catch(fail);
  }, [pid, stopAudio, t]);

  useEffect(() => {
    if (!job) return;
    let live = true;
    const tick = () => speechApi.queue(pid).then((r) => {
      if (live) setQueueList(r.queue);
    }, (e: unknown) => { if (live) setJobError(errorText(e)); });
    void tick();
    const timer = window.setInterval(tick, 2000);
    return () => { live = false; window.clearInterval(timer); };
  }, [job, pid]);
  /** The pause the project gives between the block that played and the next of the queue, ms: a block's own pause
   * after it wins; at the very start there is none. A seek into the pause carries what is left of it. The block is read
   * from the project as it is now: its pause can be changed while it plays, and the next gap follows the change. */
  const continuousPause = useCallback(() => {
    const left = pauseLeft.current;
    if (left !== null) return left * 1000;
    // The scale is the transport's own: chapters are carried with the blocks, so a chapter boundary waits the same minimum
    // silence the export places there, and the pauses come from the project the window has now.
    const model = reconciledModel();
    if (!model) return 0;
    const scaled = new Map(transportOf(model).map((b) => [b.id, b]));
    const before = lastPlayedId.current ? scaled.get(lastPlayedId.current) ?? null : null;
    if (!before) return 0;
    // The pause is measured to the queue's own head once the blocks that take no time are dropped: a block that is gone,
    // hidden or skipped is passed over exactly as the queue passes it, while a head the queue will wait for (it is still
    // being voiced) is the block this pause belongs to — the queue does not run on to a later ready block past it.
    const live = latestProject.current;
    const liveMap = new Map(live ? blockList(live).map((b) => [b.id, b]) : []);
    const nextId = audibleHead(queue, (id) => {
      const lb = liveMap.get(id);
      if (live && (!lb || lb.hidden)) return true;
      if (existingOnly.current && scaled.get(id)?.duration == null) return true;
      // The queue plays from the reconciled model: a block it marks skipped takes no time even when the editor's older
      // copy does not say so yet, while a head it waits for (still being voiced) does take the pause.
      return (live?.status?.[id]?.state ?? "pending") === "skipped" || (model.status?.[id]?.state ?? "pending") === "skipped";
    });
    const next = nextId ? scaled.get(nextId) ?? null : null;
    return pauseAfter(before, next, { pause_same_ms: model.settings.pause_same_ms, pause_switch_ms: model.settings.pause_switch_ms });
  }, [queue, reconciledModel]);
  useEffect(() => {
    if (playing) return;
    if (!queue.length) {
      if (autoplayFresh.current) { autoplayFresh.current = null; setAutoplayView(null); setEditedIds(new Set()); }
      return;
    }
    const p = latestProject.current;
    if (!p) return;
    // A skipped block, or one gone elsewhere, takes no time: it leaves the queue before the pause to the next audible
    // block is measured, so the pause after the block that played is waited once, not again for every hidden block.
    const byId = new Map(blockList(p).map((x) => [x.id, x]));
    const source = existingOnly.current ? reconciledModel() : null;
    const playable = source && new Set(transportOf(source).filter((b) => !b.skipped && b.duration != null).map((b) => b.id));
    const audible = dropSkipped(queue, (id) => {
      const b = byId.get(id);
      return !b || b.hidden || (playable && !playable.has(id)) || p.status?.[id]?.state === "skipped";
    });
    if (!audible.length) { stopAudio(); return; }
    if (audible.length !== queue.length) { setQueue([...audible]); return; }
    // The reader held the listen in the pause: the remainder waits with it, and the transport keeps its stop.
    if (paused) return;
    // The next block plays once the pause the project gives between the two has passed when the player is continuous.
    // While a voicing run may still give that block its take the queue looks at its head again instead of stopping:
    // the head has no timer of its own otherwise, and the queue would stall until something else moved it.
    const pause = continuous ? Math.max(0, gapLeft.current ?? continuousPause()) : 0;
    gapLeft.current = pause;
    // The pause is timed from the moment its wait began; a slice only says when to look at the clock again, so the
    // heard silence is exactly the pause the scale shows, a late timer does not stretch it, and a hold keeps the rest.
    // The player's speed applies to the silence too: the wait runs in real time at `rate`, while `pause` is project time.
    const wait = startPause(pause, rate.current);
    gapWait.current = wait;
    // The transport draws its own slider through the pause: where the next block starts less what the pause still owes.
    const nextEntry = timelineNow.current.entries.find((e) => e.id === queue[0]) ?? null;
    const show = (left: number) => setWaitAt(continuous && nextEntry ? pausePosition(nextEntry, left) : null);
    show(pause);
    let timer = 0;
    const move = () => {
      // The pause has been waited out: what a seek kept of it is spent.
      pauseLeft.current = null;
      const p = latestProject.current;
      if (!p) return;
      const [next, ...rest] = queue;
      // The block is resolved against the project as it is now, and its data against the run's reconciled model: a block
      // deleted or hidden during the pause does not sound, and an edit made to it is what the queue plays.
      const liveNext = blockList(p).find((x) => x.id === next) ?? null;
      const model = reconciledModel();
      if (!liveNext || liveNext.hidden || (p.status?.[next]?.state ?? "pending") === "skipped") { setQueue(rest); return; }
      const b = model ? blockList(model).find((x) => x.id === next) ?? null : liveNext;
      const state = model?.status?.[next]?.state ?? "pending";
      const queued = queueMove(b ? { state, hasTake: playableState(model?.status?.[next], activeTake(b)) } : null, !!latestJob.current || runPending.current, existingOnly.current);
      if (queued === "play" && b) playBlock(b, rest);
      else if (queued === "skip") setQueue(rest);
      else if (queued === "stop") {
        autoplayFresh.current = null;
        setAutoplayView(null);
        setEditedIds(new Set());
        setQueue([]);
      }
      else {
        // The head is still being voiced: the transport holds the position where it will start instead of falling back
        // to the end of the project while the queue polls.
        const entry = timelineNow.current.entries.find((e) => e.id === next) ?? null;
        if (entry) setWaitAt(pausePosition(entry, 0));
        timer = window.setTimeout(move, QUEUE_POLL_MS);
      }
    };
    const slice = () => {
      const cur = gapWait.current;
      if (!cur) return;
      const left = pauseLeftNow(cur);
      if (left <= 0) {
        gapWait.current = null;
        // The pause is spent, not absent: a hold while the queue is still waiting for the next take must not wait the
        // whole pause again. A block that starts, a stop or a new listen sets the ref where it belongs.
        gapLeft.current = 0;
        setWaitAt(null);
        move();
        return;
      }
      gapLeft.current = left;
      show(left);
      timer = window.setTimeout(slice, Math.min(GAP_SLICE_MS, left / cur.rate));
    };
    timer = window.setTimeout(slice, Math.min(GAP_SLICE_MS, pause / rate.current));
    return () => window.clearTimeout(timer);
  }, [playing, queue, playBlock, continuous, continuousPause, paused, reconciledModel, stopAudio]);

  const runSynth = async (scope: { ids?: string[]; from?: string; force?: boolean; seed?: number }, forPlayback = false) => {
    // The local edits made from here on are the only ones the completion read may ride along: a take the run writes
    // reaches the window through the job's own reloads and is never numbered here, so an intermediate take cannot be
    // mistaken for the reader's edit of the final one.
    const editsFrom = localEditSeq.current;
    trackedRuns.current += 1;
    let started: string | undefined;
    setJobError(null);
    try {
      const provider = project ? CLOUD_ENGINE_NAMES[project.settings.engine] : undefined;
      if (provider && !(await askCloud("speech", provider))) return;
      await flush();
      const r = await speechApi.synth(pid, scope);
      if (r.queued != null) {
        pushActivity(t("speech.queuedAt", { n: r.queued }), "work");
        setQueueList((await speechApi.queue(pid)).queue);
        return;
      }
      const job_id = r.job_id;
      started = job_id;
      jobEpoch.current++;
      // A Listen-from-here run is tracked as the suffix it asked for: earlier blocks are not part of it, so their rows
      // keep their voicing action instead of offering to cancel this run.
      const runOrder = latestProject.current ? blockList(latestProject.current).map((b) => b.id) : [];
      const fromAt = scope.ids === undefined && scope.from !== undefined ? runOrder.indexOf(scope.from) : -1;
      setJob({ id: job_id, ids: scope.ids ?? null, suffix: fromAt >= 0 ? runOrder.slice(fromAt) : null, forced: !!scope.force });
      // The result says how many blocks the run actually voiced: a run over approved blocks returns none, and it must
      // not restart the listen below.
      const result = (await followJob(job_id, "synth")) as { done?: number } | null;
      // The project can ask for the result to sound once the run ends: the block it voiced, or the whole book from the
      // first block that got a take. Nothing is started when nothing was voiced, and a run started to voice what a
      // listen already plays does not restart that listen: its queue goes on instead of jumping back to the first take.
      // The window follows the run through change notices whose last one may still be on its way: the decision reads the
      // project the server holds now, so the blocks the run voiced are ready here too. The read only looks at that copy —
      // it does not become the window's and does not advance the revision its copy is at, so an answer that comes back
      // after newer typing cannot replace the typing, the next save still meets the merge path if the job saved, and it
      // is safe while a save waits to be made.
      const local = latestProject.current;
      const fresh = !forPlayback && local?.settings.autoplay
        ? await speechApi.peek(pid).catch((e: unknown) => { setJobError(errorText(e)); return null; })
        : null;
      const p = fresh ?? local;
      // The reader may have turned autoplay off while the read was in flight: the choice is the local project's now, not
      // the snapshot the read answered with.
      if (p && (result?.done ?? 0) > 0 && latestProject.current?.settings.autoplay && !forPlayback && scope.from === undefined && mounted.current && !coveringLayerOpen()) {
        // The live preview may still have chunks queued: the saved take must not sound over it.
        stopLivePlayback();
        if (scope.ids?.length === 1) {
          const liveNow = latestProject.current;
          const model = liveNow ? withLiveBlocks(p, liveNow, editsAfter(localEdits.current, editsFrom)) : p;
          const b = blockList(model).find((x) => x.id === scope.ids![0]);
          if (b && !b.hidden && playableState(model.status?.[b.id], activeTake(b))) playBlock(b, []);
        } else {
          // The head and the queue come from the run's reconciled model: the reader's own playback edits since the run
          // began stand in for the read answer (it may predate edits still waiting to be saved), the read's fresh takes
          // serve the blocks it did not touch, and a head the window hid, deleted or left without a playable take is passed
          // over. Nothing starts when none is left.
          const liveNow = latestProject.current;
          const edits = editsAfter(localEdits.current, editsFrom);
          const model = liveNow ? withLiveBlocks(p, liveNow, edits) : p;
          const liveMap = new Map(liveNow ? blockList(liveNow).map((b) => [b.id, b]) : []);
          const modelBlocks = blockList(model);
          const usable = (b: Block): boolean => {
            const lb = liveMap.get(b.id);
            if (liveNow && (!lb || lb.hidden)) return false;
            return !b.hidden && playableState(model.status?.[b.id], activeTake(b));
          };
          // One walk over the run's order with one lookup built for it: the like-for-like `find` used to flatten the
          // whole model for every block.
          const head = modelBlocks.find(usable) ?? null;
          if (head) {
            stopAudio();
            // The snapshot belongs to the queue that starts now: stopAudio clears the previous session's refs, so it is
            // installed after the reset and serves the blocks after the head with the reconciled edits over it.
            setEditedIds(edits);
            autoplayFresh.current = p;
            setAutoplayView(p);
            existingOnly.current = continuousNow.current;
            const queueOrder = modelBlocks.filter(usable).map((b) => b.id);
            playBlock(head, playbackOrder(queueOrder, head.id, continuousNow.current).slice(1));
          }
        }
      }
    } catch (e) {
      setJobError(errorText(e));
      if (e instanceof ApiError && e.code === "no_voice") {
        setCastOpen(true);
        document.getElementById("speech-cast")?.scrollIntoView({ block: "nearest" });
      }
      const mend = e instanceof ApiError ? NOT_READY_SETTINGS[e.code] : undefined;
      if (mend) openSettings(mend);
      if (e instanceof ApiError && e.code === "no_model") setSettings(true);
    } finally {
      runPending.current = false;
      trackedRuns.current = Math.max(0, trackedRuns.current - 1);
      if (started) setJob((j) => j?.id === started ? null : j);
    }
  };
  /** A voicing of this project started elsewhere (the agent, another window) is followed here as if started here. */
  const adoptJob = useCallback((id: string, snapshot?: JobSnapshot) => {
    setJob((j) => j?.id === id ? j : { id, ids: null });
    void followJob(id, "synth", snapshot).catch((e: unknown) => {
      if (!(e instanceof JobCancelledError)) setJobError(errorText(e));
    }).finally(() => setJob((j) => j?.id === id ? null : j));
  }, []);
  useChanged(JOBS_CHANGED, (n) => {
    if (n.pid !== pid || n.kind !== "synth" || isMine(n) || !n.job_id) return;
    jobEpoch.current++;
    adoptJob(n.job_id);
  });
  useEffect(() => {
    let live = true;
    const epoch = jobEpoch.current;
    void api.jobs(pid).then((r) => {
      if (!live || epoch !== jobEpoch.current || latestJob.current) return;
      const synth = r.jobs.filter((j) => j.kind === "synth" && j.pid === pid);
      const running = synth.find((j) => j.status === "running") ?? synth.find((j) => j.status === "queued");
      if (running) adoptJob(running.id, running);
    }, (e: unknown) => { if (live) setJobError(errorText(e)); });
    return () => { live = false; };
  }, [pid, adoptJob]);
  const stopSynth = async () => {
    if (!job) return;
    try { await api.cancelJob(job.id); } catch (e) { setJobError(errorText(e)); }
  };
  /** A queued voicing taken back for editing: off the queue, its blocks selected to change and queue again. */
  const editQueued = async (q: QueuedSynth) => {
    const order = blocks.map((b) => b.id);
    const ids = q.scope.ids ?? (q.scope.from ? order.slice(Math.max(0, order.indexOf(q.scope.from))) : order);
    await speechApi.unqueue(pid, q.n);
    setQueueList((await speechApi.queue(pid)).queue);
    setQueueOpen(false);
    if (ids[0]) showBlock(ids[0]);
    setSelected(ids);
  };
  /** Plays `to` inside an autoplay run's snapshot: the run owns playback, so its order and takes stay the source, but a
   * block the window hid or deleted meanwhile is skipped rather than sounded from the snapshot, in the direction the
   * navigation asked for. */
  const playWithin = (snapshot: SpeechProject, to: string, step: 1 | -1 = 1, model = reconciledModel() ?? snapshot, chain = continuous) => {
    const live = latestProject.current;
    const blocks = blockList(model);
    const ids = blocks.map((b) => b.id);
    const byId = new Map(blocks.map((b) => [b.id, b]));
    const liveMap = new Map(live ? blockList(live).map((x) => [x.id, x]) : []);
    // A block the run may navigate to: the window still shows it, and the reconciled model has a playable take for it. A
    // hidden, deleted, unvoiced or stale block is passed over in the direction the navigation asked for.
    const usable = (b: Block): boolean => {
      const lb = liveMap.get(b.id);
      if (live && (!lb || lb.hidden)) return false;
      return !b.hidden && playableState(model.status?.[b.id], activeTake(b));
    };
    const at = ids.indexOf(to);
    if (at < 0) return;
    const target = byId.get(to) ?? null;
    let next: Block | null = target && usable(target) ? target : null;
    for (let i = at + step; next === null && i >= 0 && i < ids.length; i += step) {
      const candidate = blocks[i];
      if (usable(candidate)) next = candidate;
    }
    if (!next) { stopAudio(); return; }
    const edits = editedIdsRef.current;
    stopAudio();
    // The queue that starts now keeps the run's reconciled edits: stopping the previous session must not put the older
    // snapshot back under the blocks the window changed.
    setEditedIds(new Set(edits));
    autoplayFresh.current = snapshot;
    setAutoplayView(snapshot);
    existingOnly.current = chain;
    playBlock(next, playbackOrder(blocks.filter(usable).map((b) => b.id), next.id, chain).slice(1));
  };
  const skip = (step: 1 | -1) => {
    const snapshot = autoplayFresh.current;
    // The target comes from the order the run resolves and plays in, anchored at the sounding block's place in the
    // session's own order: an edited-and-deleted current block no longer steps navigation back to the session start.
    const model = snapshot ? reconciledModel() : project;
    if (!model) return;
    const to = stepTarget(
      blockList(model).map((b) => b.id),
      blockList(snapshot ?? model).map((b) => b.id),
      playing,
      step,
    );
    if (!to) return;
    if (snapshot) playWithin(snapshot, to, step, model);
    else listenFrom(to, continuous, false, step);
  };
  const showBlock = (id: string) => {
    setSelected([id]);
    setAnchor(id);
    revealBlock(id);
  };

  const listenFrom = (id: string, chain = continuous, synthesizeMissing = false, step: 1 | -1 = 1) => {
    if (!project) return;
    // A completion run's snapshot owns playback: a block it holds is reached inside the run, not by rebuilding the queue
    // from the editor's older copy. A block it does not hold falls through to the editor's copy.
    const snapshot = autoplayFresh.current;
    if (snapshot && blockList(snapshot).some((b) => b.id === id)) { playWithin(snapshot, id, step, reconciledModel() ?? snapshot, chain); return; }
    if (!synthesizeMissing) {
      const source = project === playbackProject ? transportBlocks : transportOf(project);
      const order = playableOrder(source, id, step, chain);
      if (order.length) {
        stopAudio();
        existingOnly.current = true;
        setQueue(order);
        return;
      }
      if (chain) return;
    }
    const all = blockList(project);
    const rest = playbackOrder(all.map((b) => b.id), id, chain);
    if (!rest.length) return;
    const scope = new Set(rest);
    const needs = all.some((b) => scope.has(b.id) && ["pending", "stale", "failed"].includes(stateOf(b)));
    stopAudio();
    setQueue(rest);
    if (needs && !job) {
      runPending.current = true;
      void runSynth(chain ? { from: id } : { ids: [id] }, true);
    }
  };

  const [splitting, setSplitting] = useState(false);
  const [note, setNote] = useState<string | null>(null);
  const splitSpeech = async (ids: string[] | null) => {
    if (!project || splitting) return;
    setSplitting(true);
    setJobError(null);
    setNote(null);
    const cut: Record<string, { from: string; parts: { speech: boolean; text: string }[]; speaker: string }> = {};
    try {
      for (const b of blockList(project).filter((b) => b.text.trim() && (ids === null || ids.includes(b.id)))) {
        const r = await speechApi.directSpeech(b.text);
        if (r.parts.some((x) => x.speech) && b.speaker !== r.speaker) cut[b.id] = { from: b.text, ...r };
      }
    } catch (e) { setJobError(errorText(e)); } finally { setSplitting(false); }
    const n = Object.keys(cut).length;
    setNote(n ? t("speech.splitSpeechDone", { n }) : t("speech.splitSpeechNone"));
    if (!n) return;
    edit((p) => {
      for (const c of p.chapters) {
        c.blocks = c.blocks.flatMap((b) => {
          const x = cut[b.id];
          if (!x || x.from !== b.text) return [b];
          return x.parts.map((part, i) => {
            const speaker = part.speech ? x.speaker : b.speaker;
            const base: Block = i === 0 ? b : { ...b, id: newId(), match_previous: false, takes: [], active: null, pinned: null, error: null, note: "", marker: "", start: null, end: null, word_notes: [] };
            return speaker === b.speaker ? { ...base, text: part.text } : { ...base, speaker, text: part.text, voice: null, engine: undefined, params: undefined };
          });
        });
      }
      return p;
    });
  };
  const bookFile = useRef<HTMLInputElement>(null);
  const bookRequest = useRef<{ id: string; controller: AbortController; uploaded: boolean; canceling: boolean } | null>(null);
  const [bookPreviewState, setBookPreviewState] = useState<"processing" | "canceling" | "cancelled" | null>(null);
  const [bookUpdate, setBookUpdate] = useState<BookPreview | null>(null);
  const openEditedBook = async (f: File) => {
    if (bookRequest.current) return;
    const id = crypto.randomUUID();
    const controller = new AbortController();
    const request = { id, controller, uploaded: false, canceling: false };
    bookRequest.current = request;
    setBookPreviewState("processing");
    setJobError(null);
    try {
      await flush();
      if (bookRequest.current !== request) return;
      const result = await speechApi.bookPreview(f, id, controller.signal, () => { request.uploaded = true; });
      if (bookRequest.current === request) setBookUpdate(result);
    } catch (e) { if (!controller.signal.aborted && bookRequest.current === request) setJobError(errorText(e)); }
    finally { if (bookRequest.current === request) { bookRequest.current = null; setBookPreviewState(null); } }
  };
  const cancelEditedBookPreview = async () => {
    const request = bookRequest.current;
    if (!request) return;
    if (request.canceling) return;
    request.canceling = true;
    setBookPreviewState("canceling");
    try {
      if (request.uploaded && !(await speechApi.cancelBookImport(request.id)).cancelled) throw new Error(t("bookProgress.cancelNotAccepted"));
      if (bookRequest.current === request) { request.controller.abort(); bookRequest.current = null; setBookPreviewState("cancelled"); }
    }
    catch (e) { if (bookRequest.current?.id === request.id) { request.canceling = false; setJobError(errorText(e)); setBookPreviewState("processing"); } }
  };
  const [picking, setPicking] = useState(false);
  const autoCast = async () => {
    if (picking) return;
    setPicking(true);
    setJobError(null);
    setNote(null);
    try {
      await flush();
      const { picks } = await speechApi.autoCast(pid);
      const found = picks.filter((x) => x.voice);
      const none = picks.filter((x) => !x.voice).map((x) => x.speaker);
      if (found.length) edit((p) => { for (const x of found) p.cast[x.speaker] = x.voice!; return p; });
      setNote([
        found.length ? t("speech.autoCastDone", { list: found.map((x) => `${x.speaker} — ${x.voice}`).join(", ") }) : !none.length ? t("speech.autoCastAll") : "",
        none.length ? t("speech.autoCastNone", { list: none.join(", ") }) : "",
      ].filter(Boolean).join(" "));
    } catch (e) { setJobError(errorText(e)); } finally { setPicking(false); }
  };
  const setCharacter = (speaker: string, patch: { gender?: VoiceGender; age?: VoiceAge }) => edit((p) => {
    const all = { ...(p.characters ?? {}) };
    const c = { ...all[speaker], ...patch };
    if (!c.gender) delete c.gender;
    if (!c.age) delete c.age;
    if (Object.keys(c).length) all[speaker] = c; else delete all[speaker];
    p.characters = all;
    return p;
  });
  const stressBlocks = async (ids: string[] | null) => {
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
  };
  const spellNumerals = async () => {
    if (!project || spellingNumerals) return;
    const chosen = new Set(selected);
    const todo: NumeralRequestBlock[] = blockList(project).filter((b) => chosen.has(b.id) && b.text.trim()).map((b) => ({
      id: b.id, text: b.text, lang: b.lang?.trim() || project.settings.lang, engine: engineOf(project, b),
    }));
    if (!todo.length) return;
    const uiLanguage = i18n.resolvedLanguage || i18n.language || "en";
    const systemLocale = navigator.language;
    const locale = uiLanguage.includes("-") || systemLocale?.split("-")[0] !== uiLanguage ? uiLanguage : systemLocale;
    setSpellingNumerals(true);
    setNote(null);
    setJobError(null);
    try {
      const result = await speechApi.spellNumerals(locale, todo.map(({ text, lang, engine }) => ({ text, lang, engine })));
      let updated = 0;
      if (result.blocks.some((text, index) => text != null && text !== todo[index]?.text)) {
        edit((p) => {
          const current: NumeralRequestBlock[] = blockList(p).map((b) => ({
            id: b.id, text: b.text, lang: b.lang?.trim() || p.settings.lang, engine: engineOf(p, b),
          }));
          const changes = safeNumeralUpdates(current, todo, result.blocks);
          updated = changes.length;
          const byId = new Map(changes.map((change) => [change.id, change.text]));
          for (const b of blockList(p)) {
            const text = byId.get(b.id);
            if (text !== undefined) b.text = text;
          }
          return p;
        });
      }
      const changed = result.blocks.filter((text, index) => text != null && text !== todo[index]?.text).length;
      const unsupported = result.blocks.filter((text) => text === null).length;
      const formatCount = new Intl.NumberFormat(locale);
      setNote([
        updated ? t("speech.spellNumeralsDone", { n: formatCount.format(updated) }) : t("speech.spellNumeralsNone"),
        unsupported ? t("speech.spellNumeralsUnsupported", { n: formatCount.format(unsupported) }) : "",
        updated < changed ? t("speech.spellNumeralsChanged") : "",
      ].filter(Boolean).join(" "));
    } catch (e) {
      setJobError(errorText(e));
    } finally {
      setSpellingNumerals(false);
    }
  };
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
  /** Move blocks (in their order) next to `target`: after it when dragged down, before it when dragged up; across chapters too. */
  const moveTo = useCallback((ids: string[], target: string, after: boolean) => {
    if (ids.includes(target)) return;
    edit((p) => {
      const moving: Block[] = [];
      for (const c of p.chapters) {
        c.blocks = c.blocks.filter((b) => { if (ids.includes(b.id)) { moving.push(b); return false; } return true; });
      }
      moving.sort((x, y) => ids.indexOf(x.id) - ids.indexOf(y.id));
      const at = locate(p, target);
      if (!at) return p;
      p.chapters[at[0]].blocks.splice(at[1] + (after ? 1 : 0), 0, ...moving);
      return p;
    });
  }, [edit]);
  const sensors = useSensors(
    useSensor(PointerSensor, { activationConstraint: { distance: 4 } }),
    useSensor(KeyboardSensor, { coordinateGetter: sortableKeyboardCoordinates }),
  );
  const onDragEnd = ({ active, over }: DragEndEvent) => {
    if (!over || active.id === over.id) return;
    const order = blocks.map((x) => x.id);
    const from = order.indexOf(String(active.id));
    const to = order.indexOf(String(over.id));
    const ids = selected.includes(String(active.id)) ? order.filter((id) => selected.includes(id)) : [String(active.id)];
    moveTo(ids, String(over.id), from < to);
  };
  const blockLabel = (id: UniqueIdentifier) => {
    const i = blocks.findIndex((x) => x.id === id);
    return i < 0 ? "" : t("speech.dragBlock", { n: i + 1 });
  };
  const announcements: Announcements = {
    onDragStart: ({ active }) => t("speech.dragPicked", { block: blockLabel(active.id) }),
    onDragOver: ({ active, over }) => (over ? t("speech.dragOver", { block: blockLabel(active.id), target: blockLabel(over.id) }) : undefined),
    onDragEnd: ({ active, over }) => (over ? t("speech.dragDropped", { block: blockLabel(active.id), target: blockLabel(over.id) }) : t("speech.dragCancelled", { block: blockLabel(active.id) })),
    onDragCancel: ({ active }) => t("speech.dragCancelled", { block: blockLabel(active.id) }),
  };


  // The actions of a block's right-click menu: what it does to the clicked block or to the whole selection.
  const menuIds = (): string[] => (menu ? (selected.includes(menu.id) ? selected : [menu.id]) : []);
  const openMenu = (id: string, x: number, y: number) => {
    // The menu makes its block the selection, so the range a later Shift-click spans starts from it, not from the block
    // selected before the menu opened.
    setSelected((cur) => (cur.includes(id) ? cur : [id]));
    setAnchor(id);
    setMenu({ id, ...menuPlacement(x, y, window.innerWidth, window.innerHeight, currentUiZoom()) });
  };
  const cloneChosen = (ids: string[]) => {
    let made: string[] = [];
    edit((p) => { made = duplicateBlocks(p, ids, newId); return p; });
    setSelected(made);
    // The copies have no status of their own, so a status or review filter can hide them: the batch is revealed through
    // the filters rather than kept as a set of stray exemptions that no focus would release. The first copy is the range
    // anchor, as with an inserted block, since it is what the selection was replaced with.
    if (made[0]) { setAnchor(made[0]); revealBlock(made[0], { focus: true }); }
  };
  const addNear = (target: string, where: "above" | "below") => {
    let id: string | null = null;
    edit((p) => { id = insertBlock(p, target, where, newId()); return p; });
    if (id) { keepRow(id); setSelected([id]); setAnchor(id); showBlockRow(id, { focus: true }); }
  };
  const deleteChosen = (ids: string[]) => {
    // Deleted elsewhere but still selected: only the blocks the project holds are deleted, so the count of what would be
    // taken away is the count of those.
    const present = ids.filter((id) => blockIndex.has(id));
    if (!present.length) return;
    edit((p) => { if (blockList(p).length > present.length) removeBlocks(p, present); return p; });
    forgetRows(present);
    setSelected([]);
  };
  // A local edit of the block data a run reads: the run's snapshot takes the window's live copy for every block it can
  // still revisit — the one sounding, the queued tail and the blocks Next/Previous can step back to — while every block it
  // did not touch keeps the fresh take the run read. The edit is also numbered for the completion read, so a take the run
  // writes through its own reloads is never mistaken for one.
  const noteLocalEdit = (...ids: string[]) => {
    const seq = ++localEditSeq.current;
    for (const id of ids) localEdits.current.set(id, seq);
    if (!autoplayFresh.current) return;
    setEditedIds((cur) => {
      const missing = ids.filter((id) => !cur.has(id));
      if (!missing.length) return cur;
      return new Set([...cur, ...missing]);
    });
  };
  // A history step (Undo/Redo) and every direct edit change the project without a block action: the blocks whose run data
  // changed are numbered here, so a run's read and its queue see the local change while a job's reload never does.
  useEffect(() => {
    localChange.current = (before, after) => {
      if (!trackedRuns.current && !autoplayFresh.current) return;
      const ids = [...changedBlocks(before, after)];
      if (ids.length) noteLocalEdit(...ids);
    };
  });
  const markReview = (ids: string[], review: "approved" | "fix") => edit((p) => {
    for (const b of blockList(p)) if (ids.includes(b.id)) {
      b.review = review;
      if (review === "approved") b.approved_take = activeTake(b)?.n ?? null;
    }
    return p;
  });
  const actions = (b: Block): BlockActions => ({    menu: (x, y) => openMenu(b.id, x, y),
    select: (range, toggle) => {
      selectBlock(b.id, range, toggle);
      // Selecting a row is working in it: the open side panel follows the click, as it does when a control in the row is
      // clicked. A row the panel leaves keeps its retention while focus is still inside it — its draft is being typed —
      // and gives it up on blur; the clicked row stays drawn for as long as its panel is open.
      if (wide && panel && panel !== b.id) {
        keepRow(b.id);
        releasePanelRow(panel);
        setPanel(b.id);
      }
    },
    panel: (open) => {
      // The panel's close button is a portal child of the row, so its click keeps the row like any click in it does:
      // closing the panel is what ends that use, and the row must leave a filter that excludes it again.
      if (open) {
        // A panel switching rows releases the row it leaves, unless that row still holds the focus (its draft waits).
        if (panel && panel !== b.id) {
          const left = document.getElementById(`block-${panel}`);
          if (!left?.contains(document.activeElement)) releaseRow(panel);
        }
        keepRow(b.id);
      } else releaseRow(b.id);
      setPanel(open ? b.id : null);
    },
    focus: () => {
      keepRow(b.id);
      if (wide && panel && panel !== b.id) {
        // The click that moves focus lands on this row: the old panel's row stays drawn until it has, and only while
        // nothing in it holds the focus.
        releasePanelRow(panel);
        setPanel(b.id);
      }
    },
    // The row is released when the reader leaves it, unless its side panel is open: the panel is a window of its own and
    // keeps the row drawn while it is open, whatever filter the block then falls out of.
    release: () => { if (panel !== b.id) releaseRow(b.id); },
    ownRef: async (file, whole, keep) => { await flushStrict(); await speechApi.setOwnRef(pid, b.id, file, whole, keep).catch((e: unknown) => { throw new Error(errorText(e)); }); reload(); },
    setText: (text) => edit((p) => { const at = locate(p, b.id); if (at) p.chapters[at[0]].blocks[at[1]].text = text; return p; }),
    fragment: () => void flush().then(() => setFragment(b.id)).catch((error: unknown) => setJobError(errorText(error))),
    patch: (change) => edit((p) => {
      const at = locate(p, b.id);
      if (at) {
        const block = p.chapters[at[0]].blocks[at[1]];
        Object.assign(block, change);
        if (Object.prototype.hasOwnProperty.call(change, "review")) {
          if (change.review === "approved") block.approved_take = activeTake(block)?.n ?? null;
          else if (change.review === "") block.approved_take = null;
        }
      }
      return p;
    }),
    compare: () => void flush().then(() => setComparing(b.id)),
    directorReview: () => openDirectorCompare(b.id),
    split: (pos) => edit((p) => {
      const at = locate(p, b.id);
      if (!at) return p;
      const src = p.chapters[at[0]].blocks[at[1]];
      const head = src.text.slice(0, pos).trim();
      const tail = src.text.slice(pos).trim();
      if (!head || !tail) return p;
      src.text = head;
      p.chapters[at[0]].blocks.splice(at[1] + 1, 0, { ...src, id: newId(), text: tail, match_previous: false, takes: [], active: null, pinned: null, approved_take: undefined, review: undefined, error: null, note: "", marker: "", start: null, end: null });
      return p;
    }),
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
    remove: () => edit((p) => { const at = locate(p, b.id); if (at && blockList(p).length > 1) p.chapters[at[0]].blocks.splice(at[1], 1); return p; }),
    synth: (force) => void runSynth({ ids: [b.id], force }),
    cancel: () => void stopSynth(),
    play: () => {
      if (playing === b.id) stopAudio();
      else if (continuous && !b.hidden) listenFrom(b.id);
      else { stopAudio(); playBlock(b, []); }
    },
    ab: (n) => {
      if (playing !== b.id) { playBlock(b, [], n); return; }
      playBlock(b, [], playingTake === n ? activeTake(b)?.n : n, audio.current?.currentTime ?? 0);
    },
    playFrom: () => listenFrom(b.id, true, !continuous),
    stress: () => void stressBlocks([b.id]),
    pick: (w, value) => pickVariant(b, w, value),
  });

  if (!project) {
    return (
      <main className="flex-1 grid place-items-center px-4">
        {error ? (
          <div className="max-w-md text-center space-y-3">
            <p role="alert" className="text-[13px] text-[var(--color-warn)] break-words">{error}</p>
            <button onClick={onBack} className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)]"><ArrowLeft size={13} />{t("speech.allProjects")}</button>
          </div>
        ) : (
          <div className="text-center space-y-3">
            <p role="status" className="flex items-center justify-center gap-2 text-[13px] text-[var(--color-muted)]">
              <Loader2 size={20} className="animate-spin" aria-hidden="true" />{t("speech.openingProject")}
            </p>
            <button type="button" onClick={onBack} className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)]"><ArrowLeft size={13} />{t("speech.allProjects")}</button>
          </div>
        )}
      </main>
    );
  }
  const menuIdList = menuIds().filter((id) => blockIndex.has(id));
  const menuTarget = menu ? blocks.find((b) => b.id === menu.id) : undefined;
  const deliveryBlock = delivery ? blocks.find((b) => b.id === delivery) : undefined;
  const menuCanVoice = !!menuTarget && menuIdList.some((id) => (project.status?.[id]?.state ?? "pending") !== "skipped");
  const waiting = !playing && queue.length > 0;
  const menuItem = "w-full inline-flex items-center gap-2 px-2 py-1.5 rounded-md hover:bg-[var(--color-surface-2)] text-left";
  const bar = "inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] font-medium hover:border-[var(--color-accent)] disabled:opacity-40 transition-colors";
  return (
    <main className="flex-1 min-h-0 flex flex-col" data-mcp-page={`Speech: ${project.name}`}>
      <div className="flex flex-wrap lg:flex-nowrap items-center gap-x-2 gap-y-2 px-3 md:px-5 py-2.5 border-b border-[var(--color-border)] bg-[var(--color-surface)]/60">
        <button onClick={onBack} className="grid place-items-center w-9 h-9 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(t("speech.allProjects"))}><ArrowLeft size={16} /></button>
        <input value={project.name} onChange={(e) => edit((p) => ({ ...p, name: e.target.value }))} aria-label={t("speech.name")}
          className="min-w-0 flex-1 md:flex-initial md:w-56 xl:w-72 lg:min-w-24 bg-transparent text-[15px] font-semibold focus:outline-none rounded px-1 focus:bg-[var(--color-surface-2)]" />
        <span className="hidden sm:inline lg:hidden xl:inline shrink-0 whitespace-nowrap text-[11px] text-[var(--color-muted)] tabnum">{t("speech.readyOf", { ready: voiced.toLocaleString(i18n.language), total: total.toLocaleString(i18n.language) })}{saving ? ` · ${t("speech.saving")}` : ""}</span>
        <QualityButton pid={pid} version={project} onOpen={() => void flush().then(() => setQuality(true))} />
          {!simple && <button onClick={() => { setDirectorOpen((v) => !v); setTimelineOpen(true); }} aria-pressed={directorOpen} className={`${bar} max-md:hidden`} {...named(t("directorReview.title"))} title={t("hint.directorOpen")}><Scale size={13} /><span className="hidden min-[1700px]:inline">{t("directorReview.title")}</span></button>}
        <button onClick={undo} disabled={!canUndo} className="hidden sm:grid place-items-center w-8 h-8 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-30" {...named(t("speech.undo"))}><Undo2 size={15} /></button>
        <button onClick={redo} disabled={!canRedo} className="hidden sm:grid place-items-center w-8 h-8 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-30" {...named(t("speech.redo"))}><Redo2 size={15} /></button>
        <div className="flex items-center gap-1.5 w-full md:w-auto md:shrink-0 max-md:order-last">
          {job && synthQueue.length > 0 && (
            <div className="relative">
              <button onClick={() => setQueueOpen((v) => !v)} aria-expanded={queueOpen} className={bar}><ListOrdered size={13} />{t("speech.queue", { n: synthQueue.length })}</button>
              {queueOpen && (
                <div className="absolute right-0 top-full mt-1 z-30 w-72 rounded-lg glass-panel p-2 space-y-1 text-[12px]">
                  {synthQueue.map((q) => (
                    <div key={q.n} className="flex items-center gap-2">
                      <span className="flex-1 truncate">{q.scope.ids ? t("speech.queueBlocks", { n: q.scope.ids.length }) : q.scope.from ? t("speech.queueFrom") : t("speech.queueAll")}</span>
                      <Tip text={t("speech.queueEditHint")}><button onClick={() => void editQueued(q)} className="px-1.5 rounded text-[11px] text-[var(--color-muted)] hover:text-[var(--color-accent)]">{t("speech.queueEdit")}</button></Tip>
                      <button onClick={() => speechApi.unqueue(pid, q.n).then(() => speechApi.queue(pid)).then((r) => setQueueList(r.queue), () => undefined)} className="p-0.5 rounded text-[var(--color-muted)] hover:text-[var(--color-warn)]" {...named(t("speech.unqueue"))}><X size={12} /></button>
                    </div>
                  ))}
                  <button onClick={() => speechApi.unqueue(pid).then(() => setQueueList([]), () => undefined)} className="w-full mt-1 px-2 py-1 rounded border border-[var(--color-border)] text-[11px] hover:border-[var(--color-warn)]">{t("speech.queueClear")}</button>
                </div>
              )}
            </div>
          )}
          {job ? (
            <button onClick={stopSynth} className={`${bar} flex-1 md:flex-none justify-center border-[var(--color-warn)] text-[var(--color-warn)]`}><Square size={13} />{t("speech.stop")}</button>
          ) : (
            <button onClick={() => void runSynth({})} disabled={!dirty} className={`${bar} flex-1 md:flex-none justify-center whitespace-nowrap bg-[var(--color-accent)] text-[var(--color-on-accent)] border-transparent`}><Sparkles size={13} />{t("speech.voiceDirty", { n: dirty })}{cost?.usd != null && <span className="tabnum font-normal opacity-80">{cost.exact ? "" : "≈ "}${cost.usd < 0.01 ? cost.usd.toFixed(4) : cost.usd.toFixed(2)}</span>}</button>
          )}
          <button onClick={() => setExporting(true)} className={`${bar} max-md:hidden`}><Download size={13} />{t("speech.export")}</button>
        </div>
        <div className="hidden md:flex shrink-0 items-center gap-1.5 ml-auto">
          <button onClick={() => setSettings(true)} className={bar} {...named(t("speech.projectSettings"))}><Settings2 size={13} /><span className="hidden min-[1700px]:inline">{t("speech.projectSettings")}</span></button>
          <button onClick={() => { setMenu(null); setSearching((v) => !v); }} aria-pressed={searching} className={bar} {...named(t("search.title", { keys: keys.search }))}><Search size={13} /><span className="hidden min-[1700px]:inline">{t("search.open")}</span></button>
          {!simple && <>
          <button onClick={() => setTimelineOpen((v) => !v)} aria-pressed={timelineOpen} className={bar} {...named(t("timeline.hint"))}><ChartGantt size={13} /><span className="hidden min-[1700px]:inline">{t("timeline.open")}</span></button>
          <button onClick={() => setDictionary(true)} className={bar} {...named(t("speech.dictionaryHint"))}><BookOpen size={13} /><span className="hidden min-[1700px]:inline">{t("speech.dictionary")}</span></button>
          <button onClick={() => void castCharacters()} disabled={casting} className={bar} {...named(t("speech.castCharactersHint"))}>{casting ? <Loader2 size={13} className="animate-spin" /> : <Drama size={13} />}<span className="hidden min-[1700px]:inline">{t("speech.castCharacters")}</span></button>
          </>}
        </div>
        <EditorMore className="ml-auto md:ml-0" items={[
          { icon: Settings2, label: t("speech.projectSettings"), act: () => setSettings(true), narrowOnly: true },
          { icon: FileText, label: t("speech.textReplace"), act: () => void flushStrict().then(() => setTextDialog(true), (e: unknown) => setJobError(errorText(e))) },
          { icon: Search, label: t("search.open"), act: () => { setMenu(null); setSearching((v) => !v); }, narrowOnly: true },
          { icon: ChartGantt, label: t("timeline.open"), act: () => setTimelineOpen((v) => !v), narrowOnly: !simple },
          { icon: Scale, label: t("directorReview.title"), hint: t("hint.directorOpen"), act: () => { setDirectorOpen(true); setTimelineOpen(true); }, narrowOnly: !simple },
          { icon: BookOpen, label: t("speech.dictionary"), act: () => setDictionary(true), narrowOnly: !simple },
          { icon: Drama, label: t("speech.castCharacters"), act: () => void castCharacters(), disabled: casting, narrowOnly: !simple },
          { icon: Users, label: t("speech.cast"), act: () => setCastOpen((v) => !v), belowLarge: true },
          { icon: ListChecks, label: t("lint.open"), act: () => void flush().then(() => setLinting(true)) },
          { icon: History, label: t("history.open"), act: () => setHistory(true) },
          { icon: Wand2, label: selected.length ? t("enrich.runSelected", { n: selected.length }) : t("enrich.run"), act: () => void enrich(selected.length ? selected : null), disabled: enriching },
          { icon: Wand2, label: selected.length ? t("enrich.punctSelected", { n: selected.length }) : t("enrich.punct"), act: () => void enrich(selected.length ? selected : null, "punctuation"), disabled: enriching },
          { icon: PenLine, label: t("enrich.extend"), act: () => setAsking({ mode: "extend", error: null }), disabled: enriching || !blocks.length },
          ...(selected.length ? [{ icon: PenLine, label: t("enrich.rewriteSelected", { n: selected.length }), act: () => setAsking({ mode: "rewrite" as const, error: null }), disabled: enriching }] : []),
          { icon: MessagesSquare, label: selected.length ? t("speech.splitSpeechSelected", { n: selected.length }) : t("speech.splitSpeech"), act: () => void splitSpeech(selected.length ? selected : null), disabled: splitting || !blocks.length },
          ...(project.book ? [{ icon: BookUp, label: t("book.rebuildOpen"), act: () => bookFile.current?.click() }] : []),
          { icon: SpellCheck, label: t("speech.stressAll"), act: () => void stressBlocks(null), disabled: !!stressing || !blocks.length },
          { icon: Sparkles, label: t("speech.voiceAll"), act: () => void runSynth({ force: true }), disabled: !!job },
          { icon: Download, label: t("speech.export"), act: () => setExporting(true), narrowOnly: true },
        ]} />
      </div>
      {simple && (
        <StepBar steps={[
          { id: "text", done: blocks.some((b) => b.text.trim()), run: () => { const first = blocks[0]; if (first) revealBlock(first.id, { focus: true }); } },
          { id: "voices", done: blocks.length > 0 && blocks.every((b) => voiceOf(project, b) !== null || (!b.match_previous && !!b.own_ref?.file) || engines?.find((e) => e.id === engineOf(project, b))?.needs_voice === false), run: () => { setCastOpen(true); document.getElementById("speech-cast")?.scrollIntoView({ block: "nearest" }); } },
          { id: "voice", done: (counts.ready ?? 0) > 0 && (counts.ready ?? 0) >= blocks.length - (counts.skipped ?? 0), run: () => { if (!job) void runSynth({}); } },
          { id: "export", done: exported, run: () => setExporting(true) },
        ]} />
      )}

      {directorOpen && <section aria-label={t("directorReview.title")} className="border-b border-[var(--color-border)] bg-[var(--color-surface)]/70 px-5 py-3">
        <div className="flex items-center gap-2 mb-2"><h2 className="font-semibold text-sm">{t("directorReview.title")}</h2><Hint text={t("hint.directorOpen")} /><button title={t("a11y.close")} onClick={() => setDirectorOpen(false)} className="ml-auto text-xs text-[var(--color-muted)] hover:text-[var(--color-text)]">{t("a11y.close")}</button></div>
        <DirectorReviewPanel pid={pid} report={directorReport} onReport={setDirectorReport} tempo={directorTempo} onTempo={setDirectorTempo}
          clock={(s) => `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, "0")}`} onJump={(id) => revealBlock(id, { smooth: true })}
          onPlay={(id) => { const block = blocks.find((item) => item.id === id); if (block) playBlock(block, []); }} onPlayJoin={playDirectorJoin}
          onCompare={openDirectorCompare} flush={flush} onRefresh={refreshDirector} project={project} refresh={projectSaved} />
      </section>}

      {selected.length > 0 && (
        <div role="toolbar" aria-label={t("speech.selection")} className="flex flex-wrap items-center gap-2 px-5 py-2 border-b border-[var(--color-border)] bg-[color-mix(in_oklab,var(--color-accent)_8%,var(--color-surface))]">
          <span className="text-[12px] font-medium tabnum">{t("speech.selectedCount", { n: selected.length })}</span>
          {emotions.length > 0 && (
            <select value="" onChange={(e) => setEmotion(e.target.value)} aria-label={t("speech.emotionSelected")} className="bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-1.5 py-1 text-[12px]">
              <option value="">{t("speech.emotionSelected")}</option>
              <option value="-">{t("speech.emotionNone")}</option>
              {emotions.map((v) => <option key={v} value={v}>{t(`tags.${v}` as "tags.anger", { defaultValue: v })}</option>)}
            </select>
          )}
          <button title={t("hint.approveSelected")} onClick={() => markReview(selected, "approved")} className="inline-flex items-center gap-1 px-2.5 py-1 rounded-md border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)]">{t("review.approveSelected")}</button>
          <button title={t("hint.voiceSelected")} onClick={() => void runSynth({ ids: selected, force: true })} disabled={!!job} className="inline-flex items-center gap-1 px-2.5 py-1 rounded-md bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[12px] font-medium disabled:opacity-40"><Sparkles size={12} />{t("speech.voiceSelected")}</button>
          <button title={t("hint.stressSelected")} onClick={() => void stressBlocks(selected)} className="px-2.5 py-1 rounded-md border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)]">{t("speech.stressBlock")}</button>
          <button title={t("hint.spellNumeralsSelected")} onClick={() => void spellNumerals()} disabled={spellingNumerals}
            className="px-2.5 py-1 rounded-md border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40">{t("speech.spellNumerals")}</button>
          <button title={t("hint.hideSelected")} onClick={() => edit((p) => { const all = blockList(p).filter((b) => selected.includes(b.id)); const hide = all.some((b) => !b.hidden); all.forEach((b) => { b.hidden = hide; }); return p; })} className="px-2.5 py-1 rounded-md border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)]">{t("speech.hideShow")}</button>
          <button title={t("hint.deleteSelected")} onClick={() => { edit((p) => { for (const c of p.chapters) c.blocks = c.blocks.filter((b) => !selected.includes(b.id)); if (!blockList(p).length) { if (!p.chapters.length) p.chapters.push({ id: newId(), title: "", blocks: [] }); p.chapters[0].blocks.push({ id: newId(), speaker: t("speech.narrator"), voice: null, text: "", direction: "", pause_ms: null, hidden: false, takes: [], active: null, pinned: null, error: null, note: "", marker: "", start: null, end: null }); } return p; }); setSelected([]); }} className="px-2.5 py-1 rounded-md border border-[var(--color-border)] text-[12px] hover:border-[var(--color-warn)] hover:text-[var(--color-warn)]">{t("speech.deleteSelected")}</button>
          <button title={t("hint.selectAllBlocks")} onClick={() => setSelected(blocks.map((b) => b.id))} className="px-2.5 py-1 rounded-md text-[12px] text-[var(--color-muted)] hover:text-[var(--color-text)]">{t("speech.selectAll")}</button>
          <button onClick={() => setSelected([])} className="ml-auto p-1 rounded text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(t("speech.selectNone"))}><X size={14} /></button>
        </div>
      )}
      {musicOpen && <MusicDialog pid={pid} tracks={(project.tracks ?? []).map((tr) => ({ id: tr.id, name: tr.name }))} flush={flush} onClose={() => setMusicOpen(false)} onDone={() => { setMusicOpen(false); reload(); }} />}
      {searching && (
        <SearchReplace blocks={blocks} onClose={() => { setSearching(false); setFound({ re: null, current: null }); }} onFound={onFound}
          onJump={(id) => revealBlock(id)}
          onReplace={(changes) => edit((p) => { for (const b of blockList(p)) if (changes[b.id] !== undefined) b.text = changes[b.id]; return p; })} />
      )}
      <div className="relative flex-1 min-h-0 flex">
        <aside id="speech-cast" aria-label={t("speech.cast")} className={`${castOpen ? "absolute inset-y-0 left-0 z-20 block bg-[var(--color-surface)] shadow-xl" : "hidden"} lg:static lg:block lg:shadow-none w-64 shrink-0 border-r border-[var(--color-border)] overflow-y-auto p-4 space-y-3`}>
          <h2 className="text-[11px] uppercase tracking-[0.14em] text-[var(--color-muted)] flex items-center gap-1.5"><Users size={12} />{t("speech.cast")}</h2>
          <label className="block text-[11px] text-[var(--color-muted)]">{t("speech.projectVoice")} <Hint text={t("hint.projectVoice")} />
            <VoicePicker engine={project.settings.engine} value={project.settings.voice} onChange={(v) => edit((p) => { p.settings.voice = v; return p; })} label={t("speech.projectVoice")}
              className="mt-1 w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-lg px-2 py-1.5 text-[12px]" />
          </label>
          <label className="flex items-start gap-2 text-[12px] cursor-pointer">
            <input type="checkbox" checked={!!project.settings.one_voice} onChange={(e) => edit((p) => { p.settings.one_voice = e.target.checked; return p; })} className="mt-0.5 w-3.5 h-3.5 accent-[var(--color-accent)]" />
            <span>{t("speech.oneVoice")} <Hint text={t("speech.oneVoiceHint")} /></span>
          </label>
          <Tip text={t("speech.autoCastHint")} className="flex">
            <button onClick={() => void autoCast()} disabled={picking || !speakers.length || !!project.settings.one_voice}
              className="flex-1 inline-flex items-center justify-center gap-1.5 px-2 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40">
              {picking ? <Loader2 size={13} className="animate-spin" /> : <Wand2 size={13} />}{t("speech.autoCast")}
            </button>
          </Tip>
          {speakers.map((s) => (
            <label key={s} className={`block text-[11px] ${project.settings.one_voice ? "opacity-50" : ""}`}>
              <span className="flex items-baseline gap-1.5"><span className="font-semibold" style={{ color: tintOf(s) }}>{s}</span><span className="text-[10px] tabnum text-[var(--color-muted)]">{t("speech.castBlocks", { n: blocks.filter((b) => b.speaker === s && !b.hidden).length })}</span><Hint text={t("hint.castCard")} /></span>
              <VoicePicker engine={project.cast_engines?.[s] || project.settings.engine} value={project.cast[s] ?? null} onChange={(v) => castVoice(s, v)} inherit={t("speech.voiceAsProject")} label={t("speech.voiceFor", { speaker: s })}
                className="mt-1 w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-lg px-2 py-1.5 text-[12px]" />
              <EngineSelect value={project.cast_engines?.[s] ?? null} projectEngine={project.settings.engine} inheritEngine={project.settings.engine} voice={project.cast[s] || project.settings.voice || null} lang={project.settings.lang}
                onChange={(e, v) => edit((p) => { const all = { ...(p.cast_engines ?? {}) }; if (e) all[s] = e; else delete all[s]; p.cast_engines = all; if (v) p.cast[s] = v; else if (v === null) delete p.cast[s]; return p; })}
                inherit={t("speech.engineAsProject")} label={t("speech.engineFor", { speaker: s })}
                className="mt-1 w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-lg px-2 py-1 text-[11px] text-[var(--color-muted)]" />
              <div className="mt-1">
                <OwnParams engine={project.cast_engines?.[s] || project.settings.engine} value={project.cast_params?.[s]} inherited={project.settings.params} label={t("speech.ownParamsSpeaker")}
                  onChange={(v) => edit((p) => { const all = { ...(p.cast_params ?? {}) }; if (v) all[s] = v; else delete all[s]; p.cast_params = all; return p; })} />
              </div>
              <select value={project.cast_fx?.[s] ?? ""} onChange={(e) => edit((p) => { const all = { ...(p.cast_fx ?? {}) }; if (e.target.value) all[s] = e.target.value; else delete all[s]; p.cast_fx = all; return p; })} aria-label={t("speech.voiceFxFor", { speaker: s })}
                className="mt-1 w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-lg px-1.5 py-1 text-[11px] text-[var(--color-muted)]">
                <option value="">{t("speech.voiceFx_none")}</option>
                {VOICE_FX.map((f) => <option key={f} value={f}>{t(`speech.voiceFx_${f}`)}</option>)}
              </select>
              <div className="mt-1 grid grid-cols-1 gap-1">
                <select value={project.characters?.[s]?.gender ?? ""} onChange={(e) => setCharacter(s, { gender: e.target.value as VoiceGender })} aria-label={t("speech.characterGender", { speaker: s })}
                  className="min-w-0 bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-lg px-1.5 py-1 text-[11px] text-[var(--color-muted)]">
                  {(["", "female", "male"] as const).map((g) => <option key={g} value={g}>{g ? t(`voices.gender_${g}`) : t("speech.genderAny")}</option>)}
                </select>
                <select value={project.characters?.[s]?.age ?? ""} onChange={(e) => setCharacter(s, { age: e.target.value as VoiceAge })} aria-label={t("speech.characterAge", { speaker: s })}
                  className="min-w-0 bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-lg px-1.5 py-1 text-[11px] text-[var(--color-muted)]">
                  {(["", "child", "teen", "adult", "senior"] as const).map((a) => <option key={a} value={a}>{a ? t(`voices.age_${a}`) : t("speech.ageAny")}</option>)}
                </select>
              </div>
            </label>
          ))}
        </aside>
        <div data-block-scroll className="flex-1 min-w-0 overflow-y-auto px-4 py-4">
          {error && <ErrorNote text={error} />}
          {jobError && <ErrorNote text={jobError} onClose={() => setJobError(null)} />}
          <input ref={bookFile} type="file" accept=".epub,.fb2,.pdf,.docx,.html,.htm,.md,.txt" hidden onChange={(e) => { const f = e.target.files?.[0]; e.target.value = ""; if (f) void openEditedBook(f); }} />
          {bookPreviewState && <div role="status" className="fixed bottom-4 right-4 z-[55] flex items-center gap-2 rounded-lg glass-panel p-3 text-[12px]">{bookPreviewState !== "cancelled" && <Loader2 size={14} className="animate-spin" />}{t(`bookProgress.${bookPreviewState}`)}{bookPreviewState !== "cancelled" && <button onClick={() => void cancelEditedBookPreview()} disabled={bookPreviewState === "canceling"} className="rounded border border-[var(--color-border)] px-2 py-1 disabled:opacity-50">{t("bookProgress.cancel")}</button>}</div>}
          {bookUpdate && <BookImport preview={bookUpdate} into={pid} onClose={() => setBookUpdate(null)} onCreated={() => { setBookUpdate(null); reload(); }} />}
          {note && (
            <div role="status" className="mb-3 px-3 py-2 rounded-lg border border-[var(--color-border)] text-[12px] text-[var(--color-muted)] flex items-center gap-2">
              <span className="flex-1 min-w-0">{note}</span>
              <button onClick={() => setNote(null)} className="p-0.5 rounded hover:text-[var(--color-text)]" {...named(t("a11y.close"))}><X size={13} /></button>
            </div>
          )}
          {stressMissing && (
            <div role="alert" className="mb-3 px-3 py-2 rounded-lg border border-[var(--color-warn)]/40 text-[12px] text-[var(--color-warn)] flex flex-wrap items-center gap-2">
              <span className="flex-1 min-w-0">{t("speech.stressMissing")}</span>
              <button onClick={() => { setStressMissing(false); openSettings("models"); }} className="px-2 py-1 rounded-md border border-[var(--color-warn)]/60 hover:bg-[var(--color-warn)]/10">{t("speech.openModels")}</button>
            </div>
          )}
          {(blocks.length >= 20 || shownState !== "all" || shownReview !== "all" || filterQuery.trim() !== "") && (
            <div className="max-w-4xl mx-auto mb-2 flex flex-wrap items-center gap-2 text-[12px]">
              <label className="inline-flex items-center gap-1.5 text-[var(--color-muted)]">{t("speech.filterStatus")}
                <select value={shownState} onChange={(e) => { setShownState(e.target.value as StatusFilter); setMatchAt(0); }} className="bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-1.5 py-1 text-[12px]">
                  {STATUS_FILTERS.map((f) => <option key={f} value={f}>{t(`speech.filter_${f}`, { n: countText(countOf(f)) })}</option>)}
                </select>
              </label>
              <input value={filterQuery} onChange={(e) => { setFilterQuery(e.target.value); setMatchAt(0); }} placeholder={t("speech.filterSearch")}
                aria-label={t("speech.filterSearch")} className="flex-1 min-w-[140px] max-w-xs bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px]" />
              {shownBlocks.length > 0 ? (
                <div className="inline-flex items-center gap-1">
                  <button onClick={() => jumpMatch(-1)} aria-label={t("speech.filterPrev")} className="px-1.5 py-0.5 rounded text-[var(--color-muted)] hover:text-[var(--color-text)]">‹</button>
                  <span className="tabnum text-[var(--color-muted)]">{Math.min(matchAt + 1, shownBlocks.length).toLocaleString(i18n.language)} / {shownBlocks.length.toLocaleString(i18n.language)}</span>
                  <button onClick={() => jumpMatch(1)} aria-label={t("speech.filterNext")} className="px-1.5 py-0.5 rounded text-[var(--color-muted)] hover:text-[var(--color-text)]">›</button>
                </div>
              ) : (
                <button onClick={() => { setShownState("all"); setShownReview("all"); setFilterQuery(""); setMatchAt(0); }} className="px-2 py-1 rounded-md border border-[var(--color-border)] text-[var(--color-muted)] hover:border-[var(--color-accent)]">{t("speech.filterReset")}</button>
              )}
            </div>
          )}
          {blocks.some((b) => b.review) && (
            <div className="max-w-4xl mx-auto mb-2 flex items-center gap-2 text-[12px]">
              <label className="inline-flex items-center gap-1.5 text-[var(--color-muted)]">{t("review.show")}
                <select value={shownReview} onChange={(e) => { setShownReview(e.target.value as typeof shownReview); setMatchAt(0); }} className="bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-1.5 py-1 text-[12px] text-[var(--color-text)]">
                  {(["all", "none", "approved", "fix"] as const).map((r) => <option key={r} value={r}>{t(`review.filter_${r}`, { n: countText(r === "all" ? blocks.length : blocks.filter((b) => (r === "none" ? !b.review : b.review === r)).length) })}</option>)}
                </select>
              </label>
            </div>
          )}
          <datalist id="speech-speakers">{speakers.map((s) => <option key={s} value={s} />)}</datalist>
          <DndContext sensors={sensors} collisionDetection={closestCenter} onDragEnd={onDragEnd}
            accessibility={{ announcements, screenReaderInstructions: { draggable: t("speech.dragInstructions") } }}>
          {project.chapters.map((c) => {
            const shown = c.blocks.filter((b) => shownIds.has(b.id));
            if (c.blocks.length && !shown.length) return null;
            const chapterVoice = chapterVoiceEngine(project, c);
            return (
            <SortableContext key={c.id} items={chapterItemIds.get(c.id) ?? []} strategy={verticalListSortingStrategy}>
            <section className="max-w-4xl mx-auto">
              {project.chapters.length > 1 && (
                <div className="mt-4 mb-2 flex flex-wrap items-center gap-2">
                  <h2 className="text-[13px] font-semibold text-[var(--color-muted)]">{c.title || t("speech.chapter")}</h2>
                  {chapterVoice && (
                    <>
                      <span className="text-[11px] text-[var(--color-muted)]">{t("speech.chapterVoice")} <Hint text={t("speech.chapterVoiceHint")} /></span>
                      <VoicePicker engine={chapterVoice} value={chapterVoiceOf(c)}
                        onChange={(v) => edit((p) => { const chapter = p.chapters.find((x) => x.id === c.id); if (chapter) setChapterVoice(chapter, v); return p; })}
                        inherit={t("speech.voiceAsCast")} inheritVoices={c.blocks.map((block) => voiceOf(project, { ...block, voice: null }))}
                        mixed={t("speech.chapterVoiceMixed")} label={t("speech.chapterVoice")}
                        className="w-52 bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-lg px-2 py-1 text-[11px]" />
                    </>
                  )}
                </div>
              )}
              <ol className="space-y-0.5">
                {shown.map((b) => {
                  const index = blockIndex.get(b.id) ?? 0;
                  const rendering = !!job && runCovers(job, b, stateOf(b));
                  const note = notes[b.id];
                  const row = () => <BlockRow key={b.id} pid={pid} engine={engineOf(project, b)} projectEngine={project.settings.engine} projectLang={project.settings.lang} speakerEngine={project.cast_engines?.[b.speaker] || null} voice={voiceOf(project, b)} block={b} index={index} state={stateOf(b)} fit={project.status?.[b.id]?.fit} rendering={rendering} playing={playing === b.id} playingTake={playing === b.id ? playingTake : null} playhead={playing === b.id ? audio : undefined} simple={simple} variants={variantsFor(b)} inheritedParams={(project.settings.one_voice ? undefined : project.cast_params?.[b.speaker]) ?? project.settings.params} tint={tintOf(b.speaker)}
                    stressing={!!stressing?.includes(b.id)} doubts={note && note.text === b.text ? note.words : []}
                    selected={selected.includes(b.id)} selecting={selected.length > 0} open={panel === b.id} side={wide ? side : null} a={actions(b)}
                    found={found.re} foundHere={found.current === b.id} />;
                  if (blocks.length < LAZY_FROM) return row();
                  return <LazyBlock key={b.id} id={b.id} chars={b.text.length} keep={panel === b.id || playing === b.id || found.current === b.id || keptIds.has(b.id)} label={t("speech.blockN", { n: index + 1 })}>{row}</LazyBlock>;
                })}
              </ol>
            </section>
            </SortableContext>
            );
          })}
          </DndContext>
        </div>
        <aside ref={setSide} aria-label={t("speech.blockPanel")} className={`${wide && panel ? "block" : "hidden"} w-80 shrink-0 border-l border-[var(--color-border)] bg-[var(--color-surface)]/60 overflow-y-auto`} />
      </div>
      {timelineOpen && (
        <ProjectTimeline pid={pid} speakers={speakers} tintOf={tintOf} textOf={(id) => blocks.find((b) => b.id === id)?.text ?? ""} refresh={saving ? undefined : project} directorReport={directorReport} onTempo={setDirectorTempo} onClose={() => setTimelineOpen(false)}
          cueTimed={project.settings.timeline}
          tracks={project.tracks ?? []}
          onTrackClip={(trackId, clipId, change) => edit((p) => {
            const clip = p.tracks?.find((tr) => tr.id === trackId)?.clips.find((c) => c.id === clipId);
            if (!clip) return p;
            if (change.start !== undefined) clip.start = Math.max(0, change.start);
            if (change.cut !== undefined) clip.cut = change.cut;
            if (change.mix) clip.mix = change.mix;
            return p;
          })}
          onTrack={(trackId, change) => edit((p) => {
            if (change.remove) { p.tracks = (p.tracks ?? []).filter((tr) => tr.id !== trackId); return p; }
            const track = p.tracks?.find((tr) => tr.id === trackId);
            if (!track) return p;
            if (change.gain_db !== undefined) track.gain_db = change.gain_db;
            if (change.muted !== undefined) track.muted = change.muted;
            return p;
          })}
          onAddFiles={(files, trackId) => { void (async () => {
            try { await flush(); await speechApi.tracksUpload(pid, files, trackId, "", null); reload(); }
            catch (e) { setJobError(errorText(e)); }
          })(); }}
          onMusic={() => setMusicOpen(true)}
          onPlayMedia={(file, [from, to]) => {
            stopAudio();
            const a = new Audio(speechApi.mediaUrl(pid, file));
            a.volume = volume.current;
            a.addEventListener("loadedmetadata", () => { a.currentTime = from; }, { once: true });
            a.addEventListener("timeupdate", () => { if (a.currentTime >= to) a.pause(); });
            audio.current = a;
            a.play().catch((e: unknown) => { if (!pausedBeforeStart(e)) setJobError(errorText(e)); });
          }}
          onPlay={(id) => { const b = blocks.find((x) => x.id === id); if (b) playBlock(b, []); }}
          onMontage={(id, change: Montage) => {
            edit((p) => {
              const at = locate(p, id);
              if (!at) return p;
              const b = p.chapters[at[0]].blocks[at[1]];
            if (change.mix) b.mix = change.mix;
            if (change.cut !== undefined) {
              const take = activeTake(b);
              if (take) take.cut = change.cut;
            }
            if (change.pause) {
              const before = locate(p, change.pause.prev);
              if (before) p.chapters[before[0]].blocks[before[1]].pause_ms = change.pause.ms;
            }
            if (change.shift !== undefined && b.start != null && b.end != null) {
              b.start = Math.max(0, b.start + change.shift);
              b.end = Math.max(b.start, b.end + change.shift);
            }
            return p;
            });
          }}
          onJump={(id) => revealBlock(id)}
          onChoose={(id, previous, choice: OverlapChoice) => edit((p) => {
            const at = locate(p, id);
            const before = locate(p, previous);
            if (!at || !before) return p;
            p.chapters[at[0]].blocks[at[1]].cut_previous = choice === "cut";
            if (choice === "join") p.chapters[before[0]].blocks[before[1]].pause_ms = 0;
            return p;
          })} />
      )}
      <Transport blocks={transportBlocks} audio={audio} playing={playing} paused={paused} waiting={waiting} waitAt={waitAt} sounding={sounding} rate={speed} start={selected[0] ?? blocks[0]?.id ?? null} tint={tintOf}
        continuous={continuous} audition={auditioning} onContinuous={toggleContinuous} timeline={timeline.entries} duration={timeline.total} onSeekProject={seekToProject}
        onPlay={listenFrom} onPause={pauseAudio} onResume={resumeAudio} onStop={stopAudio} onSkip={skip} onRate={changeRate} onShow={showBlock} onEdit={editSpoken} />
      {asking && <DirectorAsk mode={asking.mode} count={selected.length} busy={enriching} error={asking.error} onRun={(text, minutes) => void direct(text, minutes)} onClose={() => setAsking(null)} />}
      {enriched && (
        <EnrichDialog changes={enriched.changes} refused={enriched.refused} mode={enriched.mode} onClose={() => setEnriched(null)}
          onApply={(kept) => { edit((p) => { for (const b of blockList(p)) { const c = kept.find((x) => x.id === b.id); if (c && b.text === c.before) b.text = c.after; } return p; }); setEnriched(null); }} />
      )}
      {history && <HistoryDialog pid={pid} level={project.settings.loudness} onClose={() => setHistory(false)} onRepeat={(block, seed) => { setHistory(false); void runSynth({ ids: [block], force: true, seed }); }} />}
      {dictionary && <DictionaryDialog pid={pid} project={project} onSaved={onDictionarySaved} onClose={() => setDictionary(false)} />}
      {recast && (
        <RecastDialog speaker={recast.speaker} from={project.cast[recast.speaker] ?? null} to={recast.to} blocks={castBlocks(recast.speaker)} engine={project.settings.engine}
          onApply={(revoice) => {
            const ids = castBlocks(recast.speaker).map((b) => b.id);
            setCast(recast.speaker, recast.to);
            setRecast(null);
            if (revoice) void runSynth({ ids, force: true });
          }}
          onClose={() => setRecast(null)} />
      )}
      {settings && <ProjectSettings project={project} onChange={edit} onClose={() => setSettings(false)} />}
      {(() => {
        const target = fragment ? blocks.find((b) => b.id === fragment) : null;
        return target ? <FragmentRevoice pid={pid} block={target} engine={engineOf(project, target)} follow={(jobId) => followJob(jobId, "synth")}
          onClose={() => setFragment(null)} onDone={() => { setFragment(null); reload(); }} onWarn={(message) => setJobError(message)} /> : null;
      })()}
      {textDialog && <ProjectTextDialog hasBlocks={blocks.length > 0} onClose={() => setTextDialog(false)}
        onReplace={async (body) => { await replace(() => speechApi.replaceText(pid, body)); setTextDialog(false); setSelected([]); setShownState("all"); setShownReview("all"); setFilterQuery(""); }} />}
      {comparing && blockList(project).some((b) => b.id === comparing) && (
        <EngineAB pid={pid} project={project} block={blockList(project).find((b) => b.id === comparing)!} onClose={() => setComparing(null)} onReload={() => void reload()}
          onPick={(change) => { edit((p) => { const at = locate(p, comparing); if (at) Object.assign(p.chapters[at[0]].blocks[at[1]], change); return p; }); }} />
      )}
      {directorCompare && (() => {
        const block = blockList(project).find((b) => b.id === directorCompare.block);
        return block && <DirectorCompare key={block.id} pid={pid} block={block} previous={previousForMatch(project, block.id)} voices={library?.voices ?? []} flush={flush}
          language={targetReferenceLanguage(reviewLanguage(project, block), project.settings.lang)} engine={engineOf(project, block)}
          baselineChapter={directorCompare.baselineChapter} onClose={() => setDirectorCompare(null)}
          onAccepted={(take: AcceptedTake) => edit((p) => { const at = locate(p, directorCompare.block); if (at) Object.assign(p.chapters[at[0]].blocks[at[1]], take); return p; })}
          onRefresh={() => { reload(); refreshDirector(); }} />;
      })()}
      {quality && <QualityReport pid={pid} blocks={blocks} onClose={() => setQuality(false)} onChanged={reload} onJump={(id) => { setSelected([id]); revealBlock(id); }} />}
      {linting && <LintDialog pid={pid} blocks={blocks} onClose={() => setLinting(false)} onJump={(id) => { setSelected([id]); revealBlock(id); }} />}
      {exporting && <ExportDialog pid={pid} project={project} onChange={edit} flush={flush} onClose={() => setExporting(false)} onVoiceMissing={(ids) => { setExporting(false); void runSynth({ ids, force: true }); }} onDone={(file) => { setExported(true); pushActivity(t("speech.exported", { file }), "done"); }} />}
      {delivery && <DeliveryDialog key={delivery} block={deliveryBlock} number={(blockIndex.get(delivery) ?? 0) + 1}
        engine={deliveryBlock ? engineOf(project, deliveryBlock) : ""} voice={deliveryBlock ? voiceOf(project, deliveryBlock) : null}
        onClose={() => setDelivery(null)} onApply={(change) => {
          if (deliveryBlock && deliveryBlock.review !== "approved") actions(deliveryBlock).patch(change);
          setDelivery(null);
        }} />}
      {menu && (
          <>
            <div className="fixed inset-0 z-[75]" onMouseDown={() => setMenu(null)}
              onContextMenu={(e) => { e.preventDefault(); setMenu(null); }} />
            <div ref={menuRef} role="menu" aria-label={t("speech.blockMenu")}
              style={{ left: menu.left, top: menu.top }}
              className="fixed z-[76] w-56 max-h-[min(320px,100vh)] overflow-y-auto rounded-lg glass-panel border border-[var(--color-border)] p-1 space-y-0.5 text-[12px] shadow-xl">
              {menuTarget && (
                <button role="menuitem" className={menuItem} disabled={!menuTarget || !activeTake(menuTarget)} onClick={() => { setMenu(null); actions(menuTarget).play(); }}>
                  <Play size={13} />{playing === menuTarget.id ? t("voices.stop") : t("voice.preview")}
                </button>
              )}
              {menuTarget && <button role="menuitem" className={menuItem + " disabled:opacity-40"} disabled={menuTarget.review === "approved"}
                title={menuTarget.review === "approved" ? t("review.approvedHint") : undefined}
                onClick={() => { setMenu(null); setDelivery(menuTarget.id); }}>
                <AudioLines size={13} />{t("speech.deliveryMenu")}
              </button>}
              {/* A scope of nothing but skipped blocks is never voiced: the job skips that state even when the run is
                  forced, so the item stays disabled as the row's own voicing button does. */}
              <button role="menuitem" className={menuItem} disabled={!menuCanVoice}
                onClick={() => { setMenu(null); void runSynth({ ids: menuIdList, force: true }); }}>
                <Sparkles size={13} />{t("speech.voiceBlock")}
              </button>
              <div className="my-1 border-t border-[var(--color-border)]" />
              <button role="menuitem" className={menuItem} onClick={() => { setMenu(null); cloneChosen(menuIdList); }}>
                <CopyPlus size={13} />{t("speech.cloneBlock")}
              </button>
              <button role="menuitem" className={menuItem} onClick={() => { setMenu(null); addNear(menu.id, "above"); }}>
                <ArrowLeft size={13} className="rotate-90" />{t("speech.addAbove")}
              </button>
              <button role="menuitem" className={menuItem} onClick={() => { setMenu(null); addNear(menu.id, "below"); }}>
                <ArrowLeft size={13} className="-rotate-90" />{t("speech.insertAfter")}
              </button>
              <div className="my-1 border-t border-[var(--color-border)]" />
              <button role="menuitem" className={menuItem} onClick={() => { setMenu(null); markReview(menuIdList, "approved"); }}>
                <Check size={13} />{t("review.approveSelected")}
              </button>
              <button role="menuitem" className={menuItem} onClick={() => { setMenu(null); markReview(menuIdList, "fix"); }}>
                <Wrench size={13} />{t("speech.menuFix")}
              </button>
              <button role="menuitem" className={`${menuItem} text-[var(--color-warn)]`} disabled={blocks.length <= menuIdList.length}
                onClick={() => { setMenu(null); deleteChosen(menuIdList); }}>
                <Trash2 size={13} />{t("speech.deleteChosen", { n: countText(menuIdList.length) })}
              </button>
            </div>
          </>
      )}
    </main>
  );
}
