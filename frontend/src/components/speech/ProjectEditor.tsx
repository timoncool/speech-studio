import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { api, ApiError, JobCancelledError } from "../../lib/api";
import type { VoiceAge, VoiceGender } from "../../lib/api";
import { activeTake, engineOf, fxOf, newId, spliceChars, SPEAKER_TINTS, speechApi, stressDoubts, voiceOf, type Block, type BlockState, type Take, type SpeechProject, type QueuedSynth, type StressWord, type BookPreview } from "../../lib/speech";
import { openSettings } from "../../lib/settingsNav";
import { useSpeechProject } from "../../lib/useSpeechProject";
import { sentenceAt, wordAt, wordTimes } from "../../lib/readAlong";
import { useLivePlayback } from "../../lib/livePlayback";
import { LAYER_OPENED, coveringLayerOpen, useEscapeLayer } from "../../lib/escape";
import { useEngines } from "../../lib/engines";
import { followJob } from "../../lib/followJob";
import { errorText } from "../../lib/voices";
import { useSimpleMode } from "../../lib/simpleMode";
import { useVoices } from "../../lib/voices";
import { comboOf, matches, modalOpen, typingIn, unclaimedDelete, useShortcuts } from "../../lib/shortcuts";
import { currentUiZoom, menuPlacement } from "../../lib/uiScale";
import type { EnrichChange, EnrichMode } from "./EnrichDialog";
import { cloudApi } from "../../lib/cloud";
import type { TransportBlock } from "./Transport";
import { RATES } from "./rates";
import { useStore } from "../../store";
import { usePublishEditor } from "../../lib/editorBridge";
import { CLOUD_ENGINE_NAMES, askCloud, askDirector } from "../../lib/cloudConsent";
import { JOBS_CHANGED, bridgeError, isMine, useChanged } from "../../lib/mcpBridge";
import { KeyboardSensor, PointerSensor, useSensor, useSensors, type Announcements, type DragEndEvent, type DragOverEvent, type DragPendingEvent, type DragStartEvent, type UniqueIdentifier } from "@dnd-kit/core";
import { sortableKeyboardCoordinates } from "@dnd-kit/sortable";
import type { BlockActions } from "./BlockRow";
import { rowId, showBlockRow } from "./blockRows";
import { applyBlockDrop, currentPointerDrop } from "./blockDrop";
import { createDragNeighborhood, dragNeighborhood } from "./dragNeighborhood";
import { useRowRetention } from "../../lib/rowRetention";
import { visibleBlocks, type ReviewFilter, type StatusFilter } from "../../lib/blockFilter";
import { cloneProject, duplicateBlocks, insertBlock, removeBlocks } from "../../lib/blockEdits";
import { timelineOf, pauseAfter, pausePosition, seekProject } from "../../lib/transportTimeline";
import { playbackModel, QUEUE_POLL_MS, dropSkipped, pauseLeftNow, queueMove, startPause, type PauseWait } from "../../lib/playbackQueue";
import { changedBlocks, currentPlaybackTake, withLiveBlocks, readContinuous, writeContinuous } from "../../lib/continuousPlayback";
import { renderEditor } from "./EditorView";

/** Where the settings mend what keeps voicing from starting, by the studio's code for it. */
const NOT_READY_SETTINGS: Record<string, string> = { no_key: "cloud:key", model_missing: "models", no_device: "models" };

function blockList(p: SpeechProject): Block[] {
  return p.chapters.flatMap((c) => c.blocks);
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
  const model = useEditorModel(pid, onBack);
  return renderEditor(model);
}

export type EditorModel = ReturnType<typeof useEditorModel>;

function useEditorModel(pid: string, onBack: () => void) {
  const { t, i18n } = useTranslation();
  const { project, error, saving, edit, undo, redo, canUndo, canRedo, flush, flushStrict, reload, replace } = useSpeechProject(pid);
  const [job, setJob] = useState<{ id: string; ids: string[] | null; suffix?: string[] | null; forced?: boolean } | null>(null);
  const [stoppingJob, setStoppingJob] = useState<string | null>(null);
  const latestProject = useRef(project);
  const latestJob = useRef(job);
  const listenRevision = useRef(0);
  const waitingForJob = useRef<string | null>(null);
  const [autoplayView, setAutoplayView] = useState<{ snapshot: SpeechProject; baseline: SpeechProject } | null>(null);
  // The queued blocks the window edited while the run owns playback: their live copies stand in for the snapshot's, so a
  // trim or a hidden toggle the reader made is what the run plays, while untouched queued blocks keep the job's fresh takes.
  const [editedIds, setEditedIds] = useState<ReadonlySet<string>>(() => new Set());
  useEffect(() => { latestProject.current = project; latestJob.current = job; }, [project, job]);
  // The player's setting is read before the editor's error state: a window whose storage refuses the read says why in
  // that state, and the setting then lasts for the session rather than being quietly off.
  const [storedContinuous] = useState(() => readContinuous(() => window.localStorage));
  const [jobError, setJobError] = useState<string | null>(storedContinuous.error);
  const [playing, setPlaying] = useState<string | null>(null);
  const [playingTake, setPlayingTake] = useState<number | null>(null);
  const [preview, setPreview] = useState(false);
  const [queue, setQueue] = useState<string[]>([]);
  const [settings, setSettings] = useState(false);
  const [exporting, setExporting] = useState(false);
  const [dictionary, setDictionary] = useState(false);
  const [searching, setSearching] = useState(false);
  const [found, setFound] = useState<{ re: RegExp | null; current: string | null }>({ re: null, current: null });
  const onFound = useCallback((re: RegExp | null, current: string | null) => setFound({ re, current }), []);
  // стабильная ссылка для окна словаря: новый колбэк на каждый рендер — лишняя зависимость его эффектов
  const onDictionarySaved = useCallback(() => { void flush(); }, [flush]);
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
    const inherited = (project.settings.one_voice ? null : project.cast[b.speaker]) || project.settings.voice || null;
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
    } catch (e) { if (!(e instanceof JobCancelledError)) setJobError(errorText(e)); } finally { setCasting(false); }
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
    } catch (e) { if (!(e instanceof JobCancelledError)) setJobError(errorText(e)); } finally { setEnriching(false); }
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
    } catch (e) { if (!(e instanceof JobCancelledError)) setAsking({ mode, error: errorText(e) }); } finally { setEnriching(false); }
  };
  // The selected blocks that still exist: a whole-text replacement made by another window or an agent reloads the
  // chapters under this one, and the removed ids must not stay and act on the new list.
  const [selectedIds, setSelected] = useState<string[]>([]);
  const liveBlockIds = new Set((project?.chapters ?? []).flatMap((c) => c.blocks.map((b) => b.id)));
  const selected = selectedIds.filter((id) => liveBlockIds.has(id));
  const [recast, setRecast] = useState<{ speaker: string; to: string | null } | null>(null);
  const [anchor, setAnchor] = useState<string | null>(null);
  const [fragment, setFragment] = useState<string | null>(null);
  const [textDialog, setTextDialog] = useState(false);
  const [menu, setMenu] = useState<{ left: number; top: number; id: string } | null>(null);
  // The player runs the book as one when asked: blocks with the project pauses between them, on one scale.
  const [continuous, setContinuous] = useState(storedContinuous.on);
  const lastPlayedId = useRef<string | null>(null);
  const seekTimer = useRef<number | null>(null);
  const seekWanted = useRef<number | null>(null);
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
      if (matches(e, "search")) { e.preventDefault(); setSearching(true); return; }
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
    const scrolled = () => setMenu(null);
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
  const detachTake = useRef<(() => void) | null>(null);
  const releaseAudio = useCallback(() => {
    const previous = audio.current;
    audio.current = null;
    detachTake.current?.();
    detachTake.current = null;
    previous?.pause();
  }, []);
  useEffect(() => releaseAudio, [releaseAudio]);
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
    if (!autoplayView || !project) return playbackModel(autoplayView?.snapshot ?? null, project);
    const { snapshot, baseline } = autoplayView;
    const changes = new Set([...changedBlocks(baseline, project), ...editedIds]);
    return {
      ...withLiveBlocks(snapshot, project, changes),
      settings: { ...snapshot.settings, pause_same_ms: project.settings.pause_same_ms, pause_switch_ms: project.settings.pause_switch_ms },
    };
  }, [autoplayView, project, editedIds]);
  const transportBlocks = useMemo<TransportBlock[]>(() => (playbackProject ? transportOf(playbackProject) : []), [playbackProject]);
  const playbackBlocks = useMemo(() => (playbackProject ? blockList(playbackProject) : []), [playbackProject]);
  const playbackById = useMemo(() => new Map(playbackBlocks.map((b) => [b.id, b])), [playbackBlocks]);
  // An A/B audition or an older take is not the project's scale: it sounds on the block's own clock, as a stale-take
  // preview does.
  const auditioning = !!playing && (preview || !playbackProject || currentPlaybackTake(playbackProject, playbackById.get(playing))?.n !== playingTake);
  const timeline = useMemo(
    () => timelineOf(transportBlocks, { pause_same_ms: playbackProject?.settings.pause_same_ms ?? 300, pause_switch_ms: playbackProject?.settings.pause_switch_ms ?? 600 }, continuous),
    [transportBlocks, playbackProject?.settings.pause_same_ms, playbackProject?.settings.pause_switch_ms, continuous],
  );
  const cancelSeek = useCallback(() => {
    if (seekTimer.current !== null) window.clearTimeout(seekTimer.current);
    seekTimer.current = null;
    seekWanted.current = null;
  }, []);
  const toggleContinuous = () => {
    const next = !continuous;
    cancelSeek();
    if (!next) {
      if (!playing) stopAudio();
      else {
        waitingForJob.current = null;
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
  const playbackNow = useRef({ timeline, playbackProject, playbackById, transportBlocks });
  useEffect(() => {
    pausedNow.current = paused;
    playbackNow.current = { timeline, playbackProject, playbackById, transportBlocks };
  });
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
      const { timeline, playbackProject, playbackById } = playbackNow.current;
      const hit = seekProject(timeline.entries, goal);
      if (!hit || !playbackProject) { stopAudio(); return; }
      const block = playbackById.get(hit.id);
      const take = currentPlaybackTake(playbackProject, block);
      if (!block || !take) { stopAudio(); return; }
      const from = timeline.entries.findIndex((entry) => entry.id === hit.id);
      const rest = timeline.entries.slice(from + 1).map((entry) => entry.id);
      waitingForJob.current = null;
      // A seek into the pause after this block waits there instead of sounding the end of the block: the queue sets out
      // from the block after it, and the held listen stays held.
      if (continuous && hit.pauseLeft > 0) {
        releaseAudio();
        setPlaying(null);
        setPaused(pausedNow.current);
        gapWait.current = null;
        gapLeft.current = hit.pauseLeft * 1000;
        setWaitAt(goal);
        setQueue(rest);
        return;
      }
      startTake(block, take, rest, (take.cut?.[0] ?? 0) + hit.offset, pausedNow.current);
    }, SEEK_THROTTLE_MS);
  };
  useEffect(() => cancelSeek, [cancelSeek]);
  const counts = blocks.reduce<Record<string, number>>((acc, b) => { const s = stateOf(b); acc[s] = (acc[s] ?? 0) + 1; return acc; }, {});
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
    // An insertion can request retention before its first index arrives. Only forget rows that disappeared.
    const gone = (id: string) => previous.pid !== pid || (previous.blockIndex.has(id) && !blockIndex.has(id));
    const removed = keptRows.filter(gone);
    if (removed.length) forgetRows(removed);
    if (panel !== null && gone(panel)) setPanel(null);
    if (anchor !== null && gone(anchor)) setAnchor(null);
    if (selectedIds.some(gone)) setSelected(selectedIds.filter((id) => !gone(id)));
  }, [pid, blockIndex, keptRows, forgetRows, panel, anchor, selectedIds]);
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
  const revealWant = useRef<{ id: string; focus?: boolean } | null>(null);
  const revealBlock = useCallback((id: string, how: { focus?: boolean } = {}) => {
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

  // A stop ends the run of blocks: a new listen starts with no pause, not with the pause after the block that played
  // in the previous one. A seek asked for a moment ago is dropped too, so the slider cannot start the sound again.
  const stopAudio = useCallback(() => {
    listenRevision.current++;
    waitingForJob.current = null;
    releaseAudio();
    setPlaying(null);
    setPlayingTake(null);
    setPreview(false);
    setPaused(false);
    setQueue([]);
    lastPlayedId.current = null;
    gapLeft.current = null;
    gapWait.current = null;
    setAutoplayView(null);
    setEditedIds(new Set());
    setWaitAt(null);
    cancelSeek();
  }, [cancelSeek, releaseAudio]);
  // A pause between two blocks is part of the listen: with no block sounding the pause is the transport's to hold.
  const pauseAudio = () => {
    if (playing) audio.current?.pause();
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
  const playAudio = useCallback((a: HTMLAudioElement) => {
    a.play().catch((e: unknown) => {
      if (audio.current !== a || pausedBeforeStart(e)) return;
      releaseAudio();
      setPlaying(null);
      setPlayingTake(null);
      setJobError(errorText(e));
    });
  }, [releaseAudio]);
  const resumeAudio = () => {
    if (!playing) {
      if (queue.length) setPaused(false);
      return;
    }
    if (!audio.current) return;
    setPaused(false);
    playAudio(audio.current);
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
  const takeSrc = useCallback((b: Block, take: Take) => {
    const fx = latestProject.current ? fxOf(latestProject.current, b) : null;
    const url = speechApi.takeUrl(pid, take.file, fx, b.mix, take.cut, latestProject.current?.settings.loudness);
    return `${url}${url.includes("?") ? "&" : "?"}n=${take.n}`;
  }, [pid]);
  const startTake = useCallback((b: Block, take: Take, rest: string[], at = 0, hold = false) => {
    releaseAudio();
    const a = new Audio(takeSrc(b, take));
    audio.current = a;
    a.volume = volume.current;
    a.playbackRate = rate.current;
    const [from, to] = take.cut ?? [0, Infinity];
    const startAt = Math.max(at, from);
    const seekStart = () => {
      if (audio.current === a) a.currentTime = Math.min(startAt, Math.max(0, a.duration - 0.05));
    };
    if (startAt > 0 && a.readyState >= HTMLMediaElement.HAVE_METADATA) seekStart();
    else if (startAt > 0) a.addEventListener("loadedmetadata", seekStart, { once: true });
    const finish = () => {
      if (audio.current !== a) return;
      releaseAudio();
      setPlaying(null);
      setPlayingTake(null);
    };
    const checkCut = () => {
      if (a.currentTime >= to && !a.paused) finish();
    };
    if (to < Infinity) a.addEventListener("timeupdate", checkCut);
    a.onended = finish;
    detachTake.current = () => {
      a.onended = null;
      a.removeEventListener("loadedmetadata", seekStart);
      a.removeEventListener("timeupdate", checkCut);
    };
    setPlaying(b.id);
    setPlayingTake(take.n);
    setPaused(hold);
    gapWait.current = null;
    gapLeft.current = null;
    setWaitAt(null);
    lastPlayedId.current = b.id;
    setQueue(rest);
    // A seek made while paused loads and positions the take; the sound starts only when the reader resumes.
    if (hold) return;
    playAudio(a);
  }, [playAudio, releaseAudio, takeSrc]);

  const playBlock = (b: Block, rest: string[], n?: number, at = 0, hold = false) => {
    const take = n == null ? activeTake(b) : b.takes.find((tk) => tk.n === n);
    if (!take?.file.trim()) return;
    stopAudio();
    setPreview(true);
    startTake(b, take, rest, at, hold);
  };

  useEffect(() => {
    if (!job) return;
    const tick = () => speechApi.queue(pid).then((r) => setQueueList(r.queue), () => undefined);
    const timer = window.setInterval(tick, 2000);
    return () => window.clearInterval(timer);
  }, [job, pid]);
  useEffect(() => {
    if (playing) return;
    if (!queue.length) {
      if (lastPlayedId.current) stopAudio();
      return;
    }
    const { playbackProject: p, transportBlocks, timeline } = playbackNow.current;
    if (!p) return;
    const resolve = (id: string) => {
      const { playbackProject: model, playbackById } = playbackNow.current;
      const b = playbackById.get(id);
      const take = model && currentPlaybackTake(model, b);
      const state = model?.status?.[id]?.state ?? "pending";
      const following = waitingForJob.current !== null && waitingForJob.current === latestJob.current?.id;
      const move = queueMove(b && !b.hidden ? { state, hasTake: !!take } : null, following, !following);
      return { b, take, move };
    };
    const audible = dropSkipped(queue, (id) => resolve(id).move === "skip");
    if (!audible.length) { stopAudio(); return; }
    if (audible.length !== queue.length) { setQueue([...audible]); return; }
    // The reader held the listen in the pause: the remainder waits with it, and the transport keeps its stop.
    if (paused) return;
    // The next block plays once the pause the project gives between the two has passed when the player is continuous.
    // While a voicing run may still give that block its take the queue looks at its head again instead of stopping:
    // the head has no timer of its own otherwise, and the queue would stall until something else moved it.
    const before = transportBlocks.find((b) => b.id === lastPlayedId.current);
    const next = transportBlocks.find((b) => b.id === queue[0]);
    const pause = continuous ? gapLeft.current ?? (before && next ? pauseAfter(before, next, p.settings) : 0) : 0;
    gapLeft.current = pause;
    // The pause is timed from the moment its wait began; a slice only says when to look at the clock again, so the
    // heard silence is exactly the pause the scale shows, a late timer does not stretch it, and a hold keeps the rest.
    // The player's speed applies to the silence too: the wait runs in real time at `rate`, while `pause` is project time.
    const wait = startPause(pause, rate.current);
    gapWait.current = wait;
    // The transport draws its own slider through the pause: where the next block starts less what the pause still owes.
    const nextEntry = timeline.entries.find((e) => e.id === queue[0]) ?? null;
    const show = (left: number) => setWaitAt(continuous && nextEntry ? pausePosition(nextEntry, left) : null);
    show(pause);
    let timer = 0;
    const move = () => {
      const [next, ...rest] = queue;
      const { b, take, move: queued } = resolve(next);
      if (queued === "play" && b && take) startTake(b, take, rest);
      else if (queued === "skip") setQueue(rest);
      else if (queued === "stop") stopAudio();
      else {
        // The head is still being voiced: the transport holds the position where it will start instead of falling back
        // to the end of the project while the queue polls.
        const entry = playbackNow.current.timeline.entries.find((e) => e.id === next) ?? null;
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
  }, [playing, queue, startTake, continuous, paused, stopAudio]);

  const runSynth = async (scope: { ids?: string[]; from?: string; force?: boolean; seed?: number }) => {
    // The editor's copy when the run started: what changed while the completion read was on its way is a local edit, while
    // a take the read brings is the run's own work and must not be mistaken for one.
    const editorAtStart = latestProject.current;
    const autoplayRevision = playing || queue.length ? null : listenRevision.current;
    setJobError(null);
    let startedJob: string | undefined;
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
      startedJob = r.job_id;
      // A Listen-from-here run is tracked as the suffix it asked for: earlier blocks are not part of it, so their rows
      // keep their voicing action instead of offering to cancel this run.
      const runOrder = latestProject.current ? blockList(latestProject.current).map((b) => b.id) : [];
      const fromAt = scope.ids === undefined && scope.from !== undefined ? runOrder.indexOf(scope.from) : -1;
      setJob({ id: startedJob, ids: scope.ids ?? null, suffix: fromAt >= 0 ? runOrder.slice(fromAt) : null, forced: !!scope.force });
      await followJob(startedJob, "synth");
      if (scope.from !== undefined || autoplayRevision !== listenRevision.current || !mounted.current) return;
      // The project can ask for the result to sound once the run ends: the block it voiced, or the whole book from the
      // first block that got a take. Nothing is started when nothing was voiced, and a run started to voice what a
      // listen already plays does not restart that listen: its queue goes on instead of jumping back to the first take.
      // The window follows the run through change notices whose last one may still be on its way: the decision reads the
      // project the server holds now, so the blocks the run voiced are ready here too. The read only looks at that copy —
      // it does not become the window's and does not advance the revision its copy is at, so an answer that comes back
      // after newer typing cannot replace the typing, the next save still meets the merge path if the job saved, and it
      // is safe while a save waits to be made.
      const local = latestProject.current;
      const fresh = local?.settings.autoplay
        ? await speechApi.peek(pid).catch((e: unknown) => { setJobError(errorText(e)); return null; })
        : null;
      const p = fresh ?? local;
      // The reader may have turned autoplay off while the read was in flight: the choice is the local project's now, not
      // the snapshot the read answered with.
      const live = latestProject.current;
      if (p && editorAtStart && live?.settings.autoplay && autoplayRevision === listenRevision.current && mounted.current && !coveringLayerOpen()) {
        const model = withLiveBlocks(p, live, changedBlocks(editorAtStart, live));
        const single = scope.ids?.length === 1 ? scope.ids[0] : null;
        const [head, ...rest] = blockList(model).filter((b) => (!single || b.id === single) && currentPlaybackTake(model, b));
        const take = currentPlaybackTake(model, head);
        if (head && take) {
          stopAudio();
          setAutoplayView({ snapshot: p, baseline: editorAtStart });
          startTake(head, take, rest.map((b) => b.id));
        }
      }
    } catch (e) {
      if (e instanceof JobCancelledError) return;
      setJobError(errorText(e));
      if (e instanceof ApiError && e.code === "no_voice") {
        setCastOpen(true);
        document.getElementById("speech-cast")?.scrollIntoView({ block: "nearest" });
      }
      const mend = e instanceof ApiError ? NOT_READY_SETTINGS[e.code] : undefined;
      if (mend) openSettings(mend);
      if (e instanceof ApiError && e.code === "no_model") setSettings(true);
    } finally {
      if (startedJob) {
        setJob((current) => current?.id === startedJob ? null : current);
        setStoppingJob((current) => current === startedJob ? null : current);
      }
    }
  };
  /** A voicing of this project started elsewhere (the agent, another window) is followed here as if started here. */
  const adoptJob = useCallback((id: string) => {
    void speechApi.queue(pid).then((r) => setQueueList(r.queue), () => undefined);
    if (latestJob.current?.id === id) return;
    setJob({ id, ids: null });
    void api.watchJob(id, () => undefined).catch((e: unknown) => {
      if (!(e instanceof JobCancelledError)) setJobError(errorText(e));
    }).finally(() => {
      setJob((current) => current?.id === id ? null : current);
      setStoppingJob((current) => current === id ? null : current);
    });
  }, [pid]);
  useChanged(JOBS_CHANGED, (n) => {
    if (n.pid !== pid || n.kind !== "synth" || isMine(n) || !n.job_id) return;
    adoptJob(n.job_id);
  });
  useEffect(() => {
    api.jobs(pid).then((r) => {
      const running = r.jobs.find((j) => j.kind === "synth" && j.pid === pid && (j.status === "running" || j.status === "queued"));
      if (running) adoptJob(running.id);
    }, () => undefined);
  }, [pid, adoptJob]);
  const stopSynth = async () => {
    if (!job || stoppingJob === job.id) return;
    const id = job.id;
    setStoppingJob(id);
    setJobError(null);
    try {
      await api.cancelJob(id);
    } catch (e) {
      if (e instanceof ApiError && e.code === "job_finished") return;
      if (latestJob.current?.id === id) setJobError(errorText(e));
      setStoppingJob((current) => current === id ? null : current);
    }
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
  const playExisting = (id: string, mode: "single" | "existingOnly", step?: 1 | -1) => {
    if (!playbackProject) return;
    let at = playbackBlocks.findIndex((b) => b.id === id);
    if (at < 0) return;
    if (step) at += step;
    while (at >= 0 && at < playbackBlocks.length) {
      const b = playbackBlocks[at];
      const take = currentPlaybackTake(playbackProject, b);
      if (take) {
        const rest = mode === "single" ? [] : playbackBlocks.slice(at + 1)
          .filter((block) => currentPlaybackTake(playbackProject, block)).map((block) => block.id);
        cancelSeek();
        listenRevision.current++;
        waitingForJob.current = null;
        setPreview(false);
        startTake(b, take, rest, 0, !!step && paused);
        return;
      }
      if (!step && mode === "single") break;
      at += step ?? 1;
    }
    if (!step) stopAudio();
  };
  const listenFrom = (id: string) => playExisting(id, continuous ? "existingOnly" : "single");
  const skip = (step: 1 | -1) => {
    if (playing) playExisting(playing, continuous ? "existingOnly" : "single", step);
  };
  const showBlock = (id: string) => {
    setSelected([id]);
    setAnchor(id);
    revealBlock(id);
  };

  const playFromHere = (id: string) => {
    if (!job || autoplayView) return playExisting(id, "existingOnly");
    const from = blockIndex.get(id);
    if (!project || from === undefined) return;
    const scope = job.ids ?? job.suffix;
    const covered = scope ? new Set(scope) : null;
    const rest = blocks.slice(from).filter((b) => {
      if (currentPlaybackTake(project, b)) return true;
      const state = stateOf(b);
      return !b.hidden && state !== "skipped" && state !== "ready" && (!covered || covered.has(b.id));
    });
    stopAudio();
    waitingForJob.current = job.id;
    setQueue(rest.map((b) => b.id));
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
            const base: Block = i === 0 ? b : { ...b, id: newId(), takes: [], active: null, pinned: null, error: null, note: "", marker: "", start: null, end: null, word_notes: [] };
            return speaker === b.speaker ? { ...base, text: part.text } : { ...base, speaker, text: part.text, voice: null, engine: undefined, params: undefined };
          });
        });
      }
      return p;
    });
  };
  const bookFile = useRef<HTMLInputElement>(null);
  const [bookUpdate, setBookUpdate] = useState<BookPreview | null>(null);
  const openEditedBook = async (f: File) => {
    setJobError(null);
    try { await flush(); setBookUpdate(await speechApi.bookPreview(f)); } catch (e) { setJobError(errorText(e)); }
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
    drag.current = { pid, active: String(active.id), over: null, activator: activatorEvent };
    refreshNeighbors();
  };
  const onDragOver = ({ over, activatorEvent }: DragOverEvent) => {
    const current = drag.current;
    const target = over ? String(over.id) : null;
    if (!current || current.activator !== activatorEvent || current.over === target) return;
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
  const markReview = (ids: string[], review: "approved" | "fix") => edit((p) => {
    for (const b of blockList(p)) if (ids.includes(b.id)) b.review = review;
    return p;
  });
  // A block the run will still sound, edited while the run owns playback: its live copy replaces the snapshot's for it,
  // while every block the window did not touch keeps the fresh take the run read.
  const touchBlock = (id: string) => {
    if (!autoplayView || (playing !== id && !queue.includes(id))) return;
    setEditedIds((cur) => (cur.has(id) ? cur : new Set(cur).add(id)));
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
    menu: (x, y) => openMenu(b.id, x, y),
    select: (range, toggle) => {
      selectBlock(b.id, range, toggle);
      if (wide && panel && panel !== b.id) movePanel(b.id);
    },
    panel: (open) => movePanel(open ? b.id : null),
    focus: () => {
      if (wide && panel && panel !== b.id) movePanel(b.id);
      else keepRow(b.id);
    },
    release: () => {
      if (wide && panel === b.id) return;
      retention.cancel(b.id);
      releaseRow(b.id);
    },
    ownRef: async (file, whole, keep) => { await flush(); await speechApi.setOwnRef(pid, b.id, file, whole, keep).catch((e: unknown) => { throw new Error(errorText(e)); }); reload(); },
    setText: (text) => edit((p) => { const at = locate(p, b.id); if (at) p.chapters[at[0]].blocks[at[1]].text = text; return p; }),
    fragment: () => void flush().then(() => setFragment(b.id)),
    // A take choice, a trim or a pin on a block the autoplay queue still plays takes the window's edit: its live copy
    // stands in for the snapshot's for that block, and the fresh takes of the blocks it did not touch stay.
    patch: (change) => {
      touchBlock(b.id);
      edit((p) => { const at = locate(p, b.id); if (at) Object.assign(p.chapters[at[0]].blocks[at[1]], change); return p; });
    },
    compare: () => void flush().then(() => setComparing(b.id)),
    split: (pos) => edit((p) => {
      const at = locate(p, b.id);
      if (!at) return p;
      const src = p.chapters[at[0]].blocks[at[1]];
      const head = src.text.slice(0, pos).trim();
      const tail = src.text.slice(pos).trim();
      if (!head || !tail) return p;
      src.text = head;
      p.chapters[at[0]].blocks.splice(at[1] + 1, 0, { ...src, id: newId(), text: tail, takes: [], active: null, pinned: null, error: null, note: "", marker: "", start: null, end: null });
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
      if (playing === b.id) { stopAudio(); return; }
      if (!continuous && project && !currentPlaybackTake(project, b)) {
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

  return {
    pid, onBack, t, i18n, project, error, saving, edit, undo, redo, canUndo, canRedo, flush, flushStrict, reload, replace,
    blockList, locate, pausedBeforeStart, blocks, blockIndex, counts, stateOf, engines, simple, keys, pushActivity,
    job, stoppingJob, jobError, setJobError, runSynth, stopSynth, dirty, cost,
    synthQueue, setQueueList, queueOpen, setQueueOpen, editQueued,
    settings, setSettings, exporting, setExporting, exported, setExported, dictionary, setDictionary, onDictionarySaved,
    searching, setSearching, found, setFound, onFound, timelineOpen, setTimelineOpen, musicOpen, setMusicOpen,
    history, setHistory, linting, setLinting, quality, setQuality, comparing, setComparing, fragment, setFragment,
    textDialog, setTextDialog, bookFile, bookUpdate, setBookUpdate, openEditedBook,
    castOpen, setCastOpen, casting, castCharacters, picking, autoCast, speakers, tintOf, castVoice, setCharacter,
    recast, setRecast, castBlocks, setCast, emotions, setEmotion, variantsFor,
    enriching, enrich, enriched, setEnriched, asking, setAsking, direct, splitting, splitSpeech,
    note, setNote, notes, stressMissing, setStressMissing, stressing, stressBlocks,
    selected, setSelected, shownState, setShownState, shownReview, setShownReview, filterQuery, setFilterQuery,
    matchAt, setMatchAt, jumpMatch, countOf, countText, shownBlocks, shownIds, keptIds, revealBlock,
    sensors, neighbors, onDragPending, onDragStart, onDragOver, onDragEnd, clearDrag, announcements, chapterItemIds,
    actions, panel, wide, side, setSide, touchBlock,
    menu, setMenu, menuRef, menuIds, cloneChosen, addNear, markReview, deleteChosen,
    playing, playingTake, queue, audio, volume, paused, speed, waitAt, transportBlocks, continuous, auditioning,
    toggleContinuous, timeline, seekToProject, listenFrom, playBlock, pauseAudio, resumeAudio, stopAudio,
    skip, changeRate, showBlock, editSpoken,
  };
}
