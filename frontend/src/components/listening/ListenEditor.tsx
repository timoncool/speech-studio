import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ArrowLeft, AudioLines, ChartPie, Repeat1, ChevronDown, ChevronUp, Download, Eye, EyeOff, FileCheck2, Loader2, Pause, Play, Redo2, RotateCcw, RotateCw, Scissors, Search, Settings2, Undo2, UserPlus, UserSearch, Fingerprint, Users, Wand2, X } from "lucide-react";
import { useListenProject } from "../../lib/useSpeechProject";
import { recognitionGeneration } from "../../lib/listen";
import VersionConflict from "../VersionConflict";
import { askCloneTerms } from "../../lib/cloudConsent";
import { comboOf, matches, typingIn } from "../../lib/shortcuts";
import {
  activeToken, clock, cutSeconds, listenApi, mergeNext, newSpeaker, restoreAll, setLineText, speakerColor, splitLine, stageSpeakerMarks, toggleCut, tokensOf, type ListenLine, type ListenProject, type SpeakerMark, type SpeakerMatch,
} from "../../lib/listen";
import { reconcileSpeakerMarks, sameProjectState } from "../../lib/speakerBoundary";
import { findTranscriptWordMatches } from "../../lib/transcriptFuzzy";
import { followJob } from "../../lib/followJob";
import { errorText, libraryVoiceName } from "../../lib/voices";
import { named } from "../../lib/a11y";
import { LAYER_OPENED, useEscapeLayer } from "../../lib/escape";
import { useStore } from "../../store";
import { usePublishEditor } from "../../lib/editorBridge";
import ErrorNote from "../ErrorNote";
import { CLOUD_ENGINE_NAMES, askCloud } from "../../lib/cloudConsent";
import { bridgeError, flash } from "../../lib/mcpBridge";
import Transcript, { type Selection } from "./Transcript";
import EditorMore from "../EditorMore";
import SourceNotes from "../SourceNotes";
import { RATES } from "../speech/rates";
import ListenSettings from "./ListenSettings";
import ListenExport from "./ListenExport";
import ListenStats, { SpeakerName } from "./ListenStats";
import ReferenceCheck from "./ReferenceCheck";
import SubtitleBounds from "./SubtitleBounds";
import CompareAsr from "./CompareAsr";
import { Captions } from "lucide-react";
import Hint, { Tip } from "../Hint";
import SpeakerBoundary from "./SpeakerBoundary";
import ProcessPreview from "./ProcessPreview";
import DialogueLanes from "./DialogueLanes";
import { currentBase, validDialogue } from "../../lib/listenProcess";
import { api, JobCancelledError, requestSetupDetails, SELECTION_CHANGED, snapshotRev } from "../../lib/api";
import { checkBeatPreview, type BeatPreview } from "../../lib/listen";
import { modelRoutes, resolveProfile, type ModelRoute } from "../../lib/modelRoutes";
import ProfileSlot from "../ProfileSlot";


/** A recording and its transcript: playback, recognition, speakers, editing, cutting by text, exports. */
type EditorProps = { pid: string; onBack: () => void; onOpen: (pid: string) => void };
// ListeningPage remounts the entire editor on every project switch.
const copyOrigins = new Map<string, string>();
type MarkTransition = {
  before: ListenProject; after: ListenProject;
  beforeMarks: SpeakerMark[] | undefined; afterMarks: SpeakerMark[] | undefined;
};

function sameMarks(left: SpeakerMark[] | undefined, right: SpeakerMark[] | undefined): boolean {
  return JSON.stringify(left) === JSON.stringify(right);
}

export default function ListenEditor(props: EditorProps) {
  const { t } = useTranslation();
  const editor = useListenProject(props.pid);
  const project = editor.project;
  const [detached, setDetached] = useState<{ pid: string; text: string } | null>(null);
  const key = project ? JSON.stringify([props.pid, project.source, project.created, recognitionGeneration(project), project.dialogue_pair]) : props.pid;
  const resolveConflict: typeof editor.resolveConflict = async choice => {
    await editor.resolveConflict(choice);
    if (choice === "server" && project && !editor.conflict?.canKeepLocal) {
      setDetached({ pid: props.pid, text: project.lines.map(line => line.text).join("\n") });
    }
  };
  return <>
    {detached?.pid === props.pid && (
      <div className="flex gap-2 p-2">
        <textarea readOnly aria-label={t("listen.copy")} value={detached.text} onFocus={e => e.currentTarget.select()} className="flex-1" />
        <button {...named(t("a11y.close"))} onClick={() => setDetached(null)}><X size={14} /></button>
      </div>
    )}
    <Recording key={key} {...props} editor={{ ...editor, resolveConflict }} />
  </>;
}

function Recording({ pid, onBack, onOpen, editor }: EditorProps & { editor: ReturnType<typeof useListenProject> }) {
  const { t, i18n } = useTranslation();
  const { project, error, saving, edit: rawEdit, undo: rawUndo, redo: rawRedo, canUndo, canRedo, flushStrict, conflict, resolveConflict } = editor;
  const markHistory = useRef<MarkTransition[]>([]);
  const markFuture = useRef<MarkTransition[]>([]);
  const edit = useCallback((change: (draft: ListenProject) => ListenProject) =>
    rawEdit((draft) => {
      const before = draft.speaker_marks;
      const next = reconcileSpeakerMarks(draft, change(draft));
      const after = next.speaker_marks;
      if (!sameMarks(before, after)) {
        markHistory.current.push({
          before: structuredClone(draft),
          after: structuredClone(next),
          beforeMarks: before ? structuredClone(before) : undefined,
          afterMarks: after ? structuredClone(after) : undefined,
        });
        markFuture.current = [];
      }
      if (before !== undefined || after !== undefined) stageSpeakerMarks(pid, after);
      return next;
    }), [rawEdit, pid]);
  const undo = useCallback(() => {
    const transition = markHistory.current[markHistory.current.length - 1];
    if (project && transition && sameProjectState(project, transition.after)) {
      stageSpeakerMarks(pid, transition.beforeMarks);
      markHistory.current.pop();
      markFuture.current.push(transition);
    }
    rawUndo();
  }, [pid, project, rawUndo]);
  const redo = useCallback(() => {
    const transition = markFuture.current[markFuture.current.length - 1];
    if (project && transition && sameProjectState(project, transition.before)) {
      stageSpeakerMarks(pid, transition.afterMarks);
      markFuture.current.pop();
      markHistory.current.push(transition);
    }
    rawRedo();
  }, [pid, project, rawRedo]);
  const previousMarks = useRef<SpeakerMark[] | undefined>(project?.speaker_marks);
  useLayoutEffect(() => {
    const nextMarks = project?.speaker_marks;
    if (nextMarks !== undefined) stageSpeakerMarks(pid, nextMarks);
    else if (previousMarks.current !== undefined) stageSpeakerMarks(pid, []);
    previousMarks.current = nextMarks;
  }, [pid, project]);
  const audio = useRef<HTMLAudioElement>(null);
  const pair = project && validDialogue(project.dialogue_pair, project.duration) ? project.dialogue_pair : null;
  const [lane, setLane] = useState<0 | 1>();
  const offset = pair && lane !== undefined ? pair.start : 0;
  const laneEnd = pair && lane !== undefined ? pair.end : undefined;
  const [audioError, setAudioError] = useState(false);
  const preview = useRef<{ speaker: string } | null>(null);
  const [previewSpeaker, setPreviewSpeaker] = useState<string | null>(null);
  const stopAt = useRef<number | null>(null);
  const finishPreview = useCallback(() => {
    if (!preview.current) return;
    preview.current = null;
    stopAt.current = null;
    setPreviewSpeaker(null);
  }, []);
  const stopPreview = () => {
    if (!preview.current) return;
    finishPreview();
    audio.current?.pause();
  };
  const playAudio = useCallback((player: HTMLAudioElement, sample: { speaker: string } | null = null) => {
    preview.current = sample;
    setPreviewSpeaker(sample?.speaker ?? null);
    void player.play().catch(() => {
      if (audio.current !== player || preview.current !== sample) return;
      finishPreview();
      setAudioError(true);
    });
  }, [finishPreview]);
  const switching = useRef<{ time: number; resume: boolean; volume: number; rate: number } | null>(null);
  const attach = useCallback((player: HTMLAudioElement | null) => {
    if (!player) return;
    audio.current = player;
    const next = switching.current;
    if (next) {
      switching.current = null;
      player.currentTime = next.time;
      player.volume = next.volume;
      player.playbackRate = next.rate;
      if (next.resume) playAudio(player);
    }
    return () => { audio.current = null; player.pause(); };
  }, [playAudio]);
  const [time, setTime] = useState(0);
  const [duration, setDuration] = useState(0);
  const [playing, setPlaying] = useState(false);
  const [rate, setRate] = useState(1);
  const [loop, setLoop] = useState(false);
  const loopRange = useRef<[number, number] | null>(null);
  function selectLane(next?: 0 | 1) {
    const player = audio.current;
    if (!player || !pair || next === lane) return;
    const absolute = player.currentTime + offset;
    const at = next === undefined ? absolute : absolute >= pair.start && absolute < pair.end ? absolute - pair.start : 0;
    switching.current = { time: at, resume: !player.paused, volume: player.volume, rate };
    setPlaying(false);
    setTime(at + (next === undefined ? 0 : pair.start));
    setAudioError(false);
    setLoop(false);
    loopRange.current = null;
    stopAt.current = null;
    setLane(next);
  }
  const [selection, setSelection] = useState<Selection>(null);
  const [busy, setBusy] = useState<string | null>(null);
  const analysis = useRef<string | null>(null);
  const [recognition, setRecognition] = useState<"running" | "stopping" | null>(null);
  const stopRecognition = async () => {
    const id = analysis.current;
    if (!id || recognition !== "running") return;
    setRecognition("stopping");
    try {
      await api.cancelJob(id);
    } catch (error) {
      if (analysis.current !== id) return;
      setRecognition("running");
      setFailure(errorText(error));
    }
  };
  const [notice, setNotice] = useState<string | null>(null);
  const [failure, setFailure] = useState<string | null>(null);
  const [dialog, setDialog] = useState<"settings" | "export" | "check" | "stats" | "bounds" | "compare" | "speakers" | "process" | "region" | null>(null);
  const origin = copyOrigins.get(pid);
  const [editedLines, setEditedLines] = useState(new Set<string>());
  const [query, setQuery] = useState("");
  const [searching, setSearching] = useState(false);
  const [match, setMatch] = useState(0);
  const [hiddenSpeakers, setHiddenSpeakers] = useState<Set<string>>(new Set());
  const searchBox = useRef<HTMLInputElement>(null);
  const [confirmReplace, setConfirmReplace] = useState(false);
  const replacement = useRef<HTMLDivElement>(null);
  const cancelReplace = useRef<HTMLButtonElement>(null);
  useEscapeLayer(() => setConfirmReplace(false), confirmReplace, true, replacement);
  useLayoutEffect(() => {
    if (confirmReplace) cancelReplace.current?.focus();
  }, [confirmReplace]);

  const lines = useMemo(() => project?.lines ?? [], [project]);
  const tokens = useMemo(() => tokensOf(lines), [lines]);
  const active = useMemo(() => activeToken(tokens, time), [tokens, time]);
  const found = useMemo(() => findTranscriptWordMatches(tokens.map(token =>
    hiddenSpeakers.has(lines[token.line].speaker) ? "" : token.text), query), [tokens, lines, hiddenSpeakers, query]);
  const cutSecs = useMemo(() => cutSeconds(lines), [lines]);
  usePublishEditor({
    kind: "listening",
    pid,
    state: () => ({
      name: project?.name ?? null,
      duration: project?.duration ?? null,
      lines: lines.map((l) => ({ id: l.id, speaker: project?.speakers[l.speaker] ?? l.speaker, start: l.start, end: l.end, text: l.text.slice(0, 160), hidden: l.hidden })),
      selected_words: selection ? Math.abs(selection.focus - selection.anchor) + 1 : 0,
      time,
      playing,
      working: busy,
    }),
    select: (id) => {
      const index = lines.findIndex((l) => l.id === id);
      if (index < 0) return false;
      const words = tokens.filter((x) => x.line === index);
      if (words.length) setSelection({ anchor: words[0].index, focus: words[words.length - 1].index });
      const row = document.querySelector(`[data-line="${index}"]`);
      row?.scrollIntoView({ block: "center", behavior: "smooth" });
      flash(row);
      return true;
    },
    player: {
      state: () => ({ playing, position: time, duration: duration || project?.duration || null, rate, volume: audio.current?.volume ?? 1, loop }),
      play: ({ id, on, from, take }) => {
        if (take !== undefined) throw bridgeError("listening_take");
        const a = audio.current;
        if (!a) throw bridgeError("not_loaded");
        if (on) throw bridgeError("listening_on");
        if (id !== undefined) {
          const l = lines.find((x) => x.id === id);
          if (!l) throw bridgeError("no_line", { id });
          return playLine(l);
        }
        if (from !== undefined) seek(from);
        stopAt.current = null;
        playAudio(a);
      },
      pause: () => audio.current?.pause(),
      seek: (seconds) => {
        if (!audio.current) throw bridgeError("not_loaded");
        seek(seconds);
      },
      set: ({ volume, rate: speed, loop: again }) => {
        const a = audio.current;
        if (!a) throw bridgeError("not_loaded");
        if (again !== undefined) setLooping(again);
        if (speed !== undefined) {
          if (!RATES.includes(speed)) throw bridgeError("bad_value", { command: "player_set", field: "rate", expected: RATES.join(", ") });
          setRate(speed);
          a.playbackRate = speed;
        }
        if (volume !== undefined) a.volume = volume;
      },
    },
  });

  useEffect(() => {
    const pause = () => audio.current?.pause();
    window.addEventListener(LAYER_OPENED, pause);
    return () => window.removeEventListener(LAYER_OPENED, pause);
  }, []);

  useEffect(() => {
    if (!playing) return;
    let frame = 0;
    const tick = () => {
      const a = audio.current;
      if (a) {
        const absolute = a.currentTime + offset;
        setTime(absolute);
        const round = preview.current ? null : loopRange.current;
        if (round && absolute >= round[1]) a.currentTime = Math.max(0, round[0] - offset);
        else if (stopAt.current != null && absolute >= stopAt.current) { a.pause(); stopAt.current = null; }
      }
      frame = requestAnimationFrame(tick);
    };
    frame = requestAnimationFrame(tick);
    return () => cancelAnimationFrame(frame);
  }, [playing, offset]);

  const seek = useCallback((at: number) => {
    const a = audio.current;
    if (!a) return;
    a.currentTime = Math.max(0, Math.min(at, laneEnd ?? Infinity) - offset);
    setTime(a.currentTime + offset);
  }, [offset, laneEnd]);
  const toggle = useCallback(() => {
    const a = audio.current;
    if (!a) return;
    if (a.paused) { stopAt.current = null; playAudio(a); } else a.pause();
  }, [playAudio]);
  const playLine = useCallback((l: ListenLine, sample = false) => {
    const a = audio.current;
    if (!a) return;
    const at = Math.max(0, Math.min(l.start, laneEnd ?? Infinity) - offset);
    a.currentTime = at;
    setTime(at + offset);
    if (l.end <= offset || (laneEnd !== undefined && l.start >= laneEnd)) { a.pause(); return; }
    stopAt.current = l.end;
    if (!sample && loopRange.current) loopRange.current = [l.start, l.end];
    playAudio(a, sample ? { speaker: l.speaker } : null);
  }, [offset, laneEnd, playAudio]);
  /** The phrase under the playhead, played round and round until the loop is off. */
  const setLooping = useCallback((on: boolean) => {
    setLoop(on);
    const at = (audio.current?.currentTime ?? 0) + offset;
    const line = lines.find((l) => !l.hidden && at >= l.start - 0.05 && at < l.end) ?? lines.filter((l) => !l.hidden && l.start <= at).at(-1);
    loopRange.current = on && line ? [line.start, line.end] : null;
  }, [lines, offset]);

  const lineEdit = useCallback((change: (lines: ListenLine[]) => ListenLine[]) => edit((p) => ({ ...p, lines: change(p.lines) })), [edit]);
  const onSpeaker = useCallback((line: number, key: string) => edit((p) => {
    const speakers = { ...p.speakers };
    let k = key;
    if (key === "+") {
      const [nk, name] = newSpeaker(speakers, (n) => t("listen.speakerN", { n }));
      speakers[nk] = name;
      k = nk;
    }
    return { ...p, speakers, lines: p.lines.map((l, i) => (i === line ? { ...l, speaker: k } : l)) };
  }), [edit, t]);
  const onText = useCallback((line: number, text: string) => {
    // setLineText preserves token indices and timings only for a one-to-one correction.
    if (dialog !== "compare" || text.split(/\s+/).filter(Boolean).length !== lines[line].words.length) {
      setSelection(null);
      if (dialog === "compare") setDialog(null);
    }
    setEditedLines(previous => new Set(previous).add(lines[line].id));
    lineEdit((ls) => ls.map((l, i) => (i === line ? setLineText(l, text) : l)));
  }, [dialog, lineEdit, lines]);
  const onHide = useCallback((line: number, hidden: boolean) => lineEdit((ls) => ls.map((l, i) => (i === line ? { ...l, hidden } : l))), [lineEdit]);
  const onMerge = useCallback((line: number) => lineEdit((ls) => mergeNext(ls, line)), [lineEdit]);
  const onToggleCut = useCallback(() => {
    if (!selection) return;
    lineEdit((ls) => toggleCut(ls, tokensOf(ls), selection.anchor, selection.focus));
  }, [selection, lineEdit]);
  const onSplit = useCallback(() => {
    if (!selection) return;
    const tok = tokens[Math.min(selection.anchor, selection.focus)];
    if (!tok) return;
    lineEdit((ls) => splitLine(ls, tok.line, tok.word));
    setSelection(null);
  }, [selection, tokens, lineEdit]);

  const run = async (what: "transcribe" | "cut") => {
    setBusy(what);
    setNotice(null);
    setFailure(null);
    try {
      if (what === "transcribe") {
        const provider = project ? CLOUD_ENGINE_NAMES[project.settings.engine] : undefined;
        if (provider && !(await askCloud("listening", provider))) return;
        await flushStrict();
        const track = editor.trackJob();
        const { job_id } = await listenApi.transcribe(pid);
        track(job_id);
        analysis.current = job_id;
        setRecognition("running");
        try {
          await followJob(job_id, "analyze");
        } catch (error) {
          if (!(error instanceof JobCancelledError)) throw error;
          setNotice(t("jobs.cancelledKind", { kind: t("jobs.kind.analyze") }));
          return;
        } finally {
          analysis.current = null;
          setRecognition(null);
        }
        editor.reload();
      } else {
        await flushStrict();
        const { job_id } = await listenApi.cut(pid);
        const r = (await followJob(job_id, "remix")) as { pid: string };
        await flushStrict();
        onOpen(r.pid);
      }
    } catch (e) { setFailure(errorText(e)); } finally { setBusy(null); }
  };
  const toSpeech = async () => {
    setBusy("speech");
    try {
      await flushStrict();
      const r = await listenApi.toSpeech(pid);
      await flushStrict();
      try { localStorage.setItem("speech-studio:speech-project", r.pid); } catch { /* Speech opens on its start screen then */ }
      useStore.getState().setMode("speech");
    } catch (e) { setFailure(errorText(e)); } finally { setBusy(null); }
  };
  const [likeness, setLikeness] = useState<Record<string, SpeakerMatch> | null>(null);
  const [likenessThreshold, setLikenessThreshold] = useState<number>();
  const matchSpeakers = async () => {
    setBusy("match");
    setNotice(null);
    setFailure(null);
    try {
      const answer = await listenApi.speakersMatch(pid);
      setLikeness(Object.fromEntries(answer.speakers.map((m) => [m.speaker, m])));
      setLikenessThreshold(answer.threshold);
    } catch (e) { setFailure(errorText(e)); } finally { setBusy(null); }
  };
  const likeName = (m: SpeakerMatch) => (m.best?.kind === "voice" ? libraryVoiceName(m.best.name) : m.best?.name ?? "");
  const remember = async (speaker: string) => {
    setBusy("remember");
    setNotice(null);
    setFailure(null);
    try { const r = await listenApi.speakerRemember(pid, speaker); setNotice(t("listen.remembered", { name: r.name, n: r.recordings })); } catch (e) { setFailure(errorText(e)); } finally { setBusy(null); }
  };
  const makeVoices = async (speaker?: string) => {
    if (!(await askCloneTerms())) return;
    setBusy("voices");
    setNotice(null);
    setFailure(null);
    try {
      const r = await listenApi.voices(pid, speaker);
      setNotice([r.made.length ? t("listen.voicesMade", { names: r.made.map((m) => m.voice).join(", ") }) : "", r.skipped.length ? t("listen.voicesSkipped", { names: r.skipped.join(", ") }) : ""].filter(Boolean).join(" "));
    } catch (e) { setFailure(errorText(e)); } finally { setBusy(null); }
  };

  useEffect(() => {
    const onKey = (e: KeyboardEvent) => {
      if (confirmReplace || dialog === "bounds" || dialog === "compare" || dialog === "speakers" || dialog === "process" || dialog === "region") return;
      const typing = typingIn(e.target) || (e.target instanceof HTMLSelectElement);
      if (matches(e, "search")) { e.preventDefault(); setSearching(true); setTimeout(() => searchBox.current?.focus(), 0); }
      else if (typing) return;
      else if (matches(e, "undo")) { e.preventDefault(); undo(); }
      else if (matches(e, "redo") || comboOf(e) === "Ctrl+Y") { e.preventDefault(); redo(); }
      else if (e.key === " " && !(e.target instanceof HTMLButtonElement)) { e.preventDefault(); toggle(); }
    };
    window.addEventListener("keydown", onKey);
    return () => window.removeEventListener("keydown", onKey);
  }, [undo, redo, toggle, dialog, confirmReplace]);

  const goMatch = (dir: 1 | -1) => {
    if (!found.spans.length) return;
    const next = (match + dir + found.spans.length) % found.spans.length;
    setMatch(next);
    const span = found.spans[next];
    setSelection({ anchor: span.start, focus: span.end });
    seek(tokens[span.start].start);
  };

  if (!project) {
    return (
      <main className="flex-1 grid place-items-center px-4">
        {error ? (
          <div className="max-w-md text-center space-y-3">
            <p role="alert" className="text-[13px] text-[var(--color-warn)] break-words">{error}</p>
            <button onClick={onBack} className="inline-flex items-center gap-1.5 px-3 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)]"><ArrowLeft size={13} />{t("listen.back")}</button>
          </div>
        ) : <Loader2 size={18} className="animate-spin text-[var(--color-muted)]" />}
      </main>
    );
  }
  const bar = "inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40";
  const shown = lines.filter((l) => !l.hidden).length;
  const flagged = lines.filter((l) => l.hidden && l.flag).length;
  const selCount = selection ? Math.abs(selection.focus - selection.anchor) + 1 : 0;
  const first = selection && tokens[Math.min(selection.anchor, selection.focus)];
  const last = selection && tokens[Math.max(selection.anchor, selection.focus)];
  const limit = duration > 0 && project.duration > 0 ? Math.min(duration, project.duration) : duration || project.duration;
  const rev = snapshotRev(project);
  const selCut = selection ? tokens.slice(Math.min(selection.anchor, selection.focus), Math.max(selection.anchor, selection.focus) + 1).every((x) => x.cut) : false;
  const speakerLines = (k: string) => lines.filter((l) => l.speaker === k && !l.hidden).length;
  const renameSpeaker = (speaker: string, name: string) =>
    edit(p => ({ ...p, speakers: { ...p.speakers, [speaker]: name } }));
  const sampleFor = (speaker: string) => {
    if (!project.source || hiddenSpeakers.has(speaker) || (pair && lane !== undefined && pair.speakers[lane] !== speaker)) return;
    return lines.find(line => line.speaker === speaker && !line.hidden && line.text.trim()
      && Number.isFinite(line.start) && Number.isFinite(line.end) && line.start >= offset
      && line.end > line.start && line.end <= Math.min(limit, laneEnd ?? limit));
  };

  return (
    <main className="flex-1 min-h-0 flex flex-col" data-mcp-page={`Listening: ${project.name}`}>
      <header className="px-3 md:px-5 pt-3 pb-2 border-b border-[var(--color-border)] space-y-2">
        <div className="flex items-center gap-2">
          <button onClick={() => void flushStrict().then(onBack, e => setFailure(errorText(e)))} className="p-1.5 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(t("listen.back"))}><ArrowLeft size={16} /></button>
          <input value={project.name} onChange={(e) => edit((p) => ({ ...p, name: e.target.value }))} aria-label={t("speech.name")}
            className="min-w-0 flex-1 bg-transparent text-[15px] font-semibold rounded px-1 border border-transparent hover:border-[var(--color-border)] focus:border-[var(--color-accent)] focus:outline-none" />
          <span className="hidden sm:inline text-[11px] text-[var(--color-muted)] tabnum whitespace-nowrap">
            {project.made ? t("listen.status", { lines: shown, words: lines.reduce((n, l) => n + (l.hidden ? 0 : l.words.filter((w) => !w.cut).length), 0), speakers: Object.keys(project.speakers).length, by: project.made.by }) : lines.length ? null : t("listen.notYet")}
            {saving ? ` · ${t("speech.saving")}` : ""}
          </span>
          <button onClick={undo} disabled={!canUndo} className="p-1.5 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-30" {...named(t("speech.undo"))}><Undo2 size={15} /></button>
          <button onClick={redo} disabled={!canRedo} className="p-1.5 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-30" {...named(t("speech.redo"))}><Redo2 size={15} /></button>
        </div>
        <div className="flex flex-wrap items-center gap-1.5">
          {origin && <button className={bar} disabled={!!busy || !!conflict}
            onClick={() => void flushStrict().then(() => onOpen(origin), e => setFailure(errorText(e)))}>
            <Undo2 size={13} />{t("idea10.return")}
          </button>}
          <button onClick={() => setDialog("settings")} className={`${bar} max-md:hidden`}><Settings2 size={13} />{t("listen.settings")}</button>
          <SourceNotes pid={pid} project={project} flushStrict={flushStrict}
            current={() => !busy && editor.isDiagnosticCurrent()}
            selection={first && last && first.line === last.line
              ? { id: lines[first.line].id, from: first.word, to: last.word + 1 } : null}
            reveal={async ({ id, from, to, start, end }, play) => {
              const line = lines.findIndex(item => item.id === id);
              const words = tokens.filter(token => token.line === line && token.word >= from && token.word < to);
              const player = audio.current;
              if (!player || words.length !== to - from || player.error || (duration > 0 && end > duration)) throw new Error();
              setHiddenSpeakers(previous => {
                const next = new Set(previous);
                next.delete(lines[line].speaker);
                return next;
              });
              setSelection({ anchor: words[0].index, focus: words.at(-1)!.index });
              requestAnimationFrame(() => {
                if (audio.current === player) document.querySelector(`[data-line="${line}"]`)?.scrollIntoView({ block: "center" });
              });
              player.pause();
              setLooping(false);
              stopAt.current = play ? end : null;
              seek(start);
              if (play) await player.play();
            }} />
          {recognition ? <button onClick={() => void stopRecognition()} disabled={recognition === "stopping"} className={bar}>
            <X size={13} />{t(recognition === "stopping" ? "jobs.cancelling" : "voices.asrCancel")}
          </button> : <button onClick={() => lines.length ? setConfirmReplace(true) : void run("transcribe")} disabled={!!busy} className={`${bar} ${lines.length ? "" : "bg-[var(--color-accent)] text-[var(--color-on-accent)] border-transparent font-semibold"}`}>
            {busy === "transcribe" ? <Loader2 size={13} className="animate-spin" /> : <Wand2 size={13} />}{lines.length || project.made ? t("listen.retranscribe") : t("listen.transcribe")}
          </button>}
          <button onClick={() => { setSearching((v) => !v); setTimeout(() => searchBox.current?.focus(), 0); }} disabled={!shown} className={bar}><Search size={13} />{t("listen.find")}</button>
          <button onClick={() => setDialog("export")} disabled={!shown} className={`${bar} max-md:hidden`}><Download size={13} />{t("listen.export")}</button>
          <button onClick={() => setDialog("speakers")} disabled={!!busy || lines.length === 0} className={bar}><Users size={13} />{t("idea09.title")}</button>
          <Tip text={t("listen.statsHint")}><button onClick={() => setDialog("stats")} disabled={!shown} className={`${bar} max-md:hidden`}><ChartPie size={13} />{t("listen.stats")}</button></Tip>
          <EditorMore className="ml-auto" items={[
            { icon: Settings2, label: t("listen.settings"), act: () => setDialog("settings"), narrowOnly: true },
            { icon: Download, label: t("listen.export"), act: () => setDialog("export"), disabled: !shown, narrowOnly: true },
            { icon: Captions, label: t("idea08.title"), act: () => setDialog("bounds"), disabled: !!busy },
            { icon: AudioLines, label: t("listenProcess.title"), act: () => setDialog("process"), disabled: !!busy || !!conflict || saving || rev === undefined },
            { icon: AudioLines, label: t("idea10.title"), act: () => setDialog("region"), disabled: !!busy || !!conflict || saving || rev === undefined || limit <= 0 },
            { icon: FileCheck2, label: t("listen.check"), act: () => setDialog("check"), disabled: !shown },
            { icon: ChartPie, label: t("listen.stats"), act: () => setDialog("stats"), disabled: !shown, narrowOnly: true },
            { icon: AudioLines, label: t("listen.toSpeech"), act: () => void toSpeech(), disabled: !shown || !!busy },
            { icon: UserPlus, label: t("listen.voicesAll"), act: () => void makeVoices(), disabled: !shown || !!busy },
          ]} />
        </div>
        {searching && (
          <div role="search" className="flex flex-wrap items-center gap-2">
            <input ref={searchBox} value={query} onChange={(e) => { setQuery(e.target.value); setMatch(0); }} onKeyDown={(e) => { if (e.key === "Enter") goMatch(e.shiftKey ? -1 : 1); if (e.key === "Escape") { setSearching(false); setQuery(""); } }}
              placeholder={t("listen.findPlaceholder")} aria-label={t("listen.find")} className="w-64 bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1 text-[12px] focus:border-[var(--color-accent)] focus:outline-none" />
            <button onClick={() => goMatch(-1)} disabled={!found.spans.length} className="p-1 rounded text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-30" {...named(t("search.prev"))}><ChevronUp size={14} /></button>
            <button onClick={() => goMatch(1)} disabled={!found.spans.length} className="p-1 rounded text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-30" {...named(t("search.next"))}><ChevronDown size={14} /></button>
            <span className="text-[11px] tabnum text-[var(--color-muted)]">{query ? (found.approximate ? t("listen.foundSimilar", { n: found.spans.length }) : t("listen.found", { n: found.spans.length })) : ""}</span>
            <button onClick={() => { setSearching(false); setQuery(""); }} className="ml-auto p-1 rounded text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(t("a11y.close"))}><X size={14} /></button>
          </div>
        )}
      </header>

      {Object.keys(project.speakers).length > 0 && (
        <div className="px-5 py-2 border-b border-[var(--color-border)] flex flex-wrap items-center gap-2">
          <Users size={13} className="text-[var(--color-muted)]" /><Hint text={t("hint.listenSpeakersBar")} />
          {Object.entries(project.speakers).map(([k, name]) => (
            <span key={k} className={`inline-flex max-w-full items-center gap-1.5 pl-2 pr-1 py-0.5 rounded-full border text-[12px] ${hiddenSpeakers.has(k) ? "opacity-50 border-dashed border-[var(--color-border)]" : "border-[var(--color-border)]"}`}>
              <span className="w-2 h-2 rounded-full" style={{ background: speakerColor(k) }} />
              <SpeakerName speaker={k} name={name} onRename={renameSpeaker} />
              <span className="text-[10px] tabnum text-[var(--color-muted)]">{speakerLines(k)}</span>
              <button onClick={() => {
                setSelection(null);
                setMatch(0);
                const next = new Set(hiddenSpeakers);
                if (next.has(k)) next.delete(k); else next.add(k);
                setHiddenSpeakers(next);
              }} className="p-0.5 rounded text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(`${t(hiddenSpeakers.has(k) ? "listen.showSpeaker" : "listen.hideSpeaker")}: ${name} (${k})`)}>{hiddenSpeakers.has(k) ? <EyeOff size={12} /> : <Eye size={12} />}</button>
              <button onClick={() => void makeVoices(k)} disabled={!!busy} className="p-0.5 rounded text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-30" {...named(t("listen.voiceOf", { name }))}><UserPlus size={12} /></button>
              <button onClick={() => void remember(k)} disabled={!!busy} className="p-0.5 rounded text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-30" {...named(t("listen.rememberVoice", { name }))}><Fingerprint size={12} /></button>
              {likeness?.[k]?.best?.same && likeName(likeness[k]) !== name && (
                <button onClick={() => { const to = likeName(likeness[k]); edit((p) => ({ ...p, speakers: { ...p.speakers, [k]: to } })); }}
                  className="ml-0.5 px-1.5 rounded-full bg-[var(--color-accent)]/15 text-[11px] text-[var(--color-accent)]" title={t(`listen.matchKind_${likeness[k].best!.kind}`)}>
                  {t("listen.matchSuggest", { name: likeName(likeness[k]), score: likeness[k].best!.score.toFixed(2) })}
                </button>
              )}
              {likeness && !likeness[k]?.best?.same && <span className="text-[10px] text-[var(--color-muted)]">{t("listen.matchNone")}</span>}
            </span>
          ))}
          <button onClick={() => void matchSpeakers()} disabled={!!busy} className="inline-flex items-center gap-1 px-2 py-0.5 rounded-full border border-[var(--color-border)] text-[11px] text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-30">
            {busy === "match" ? <Loader2 size={11} className="animate-spin" /> : <UserSearch size={11} />}{t("listen.matchSpeakers")}
          </button>
          {flagged > 0 && <Tip text={t("listen.flagHint")} className="ml-auto inline-flex"><span className="text-[11px] text-[var(--color-muted)]">{t("listen.flaggedHidden", { n: flagged })}</span></Tip>}
        </div>
      )}

      {conflict && <VersionConflict conflict={conflict} onResolve={resolveConflict} />}
      {notice && <p role="status" className="px-5 py-1.5 text-[12px] text-[var(--color-muted)] border-b border-[var(--color-border)] break-words">{notice}</p>}
      {(failure || error) && <div className="px-5 pt-2"><ErrorNote text={(failure || error) ?? ""} onClose={failure ? () => setFailure(null) : undefined} /></div>}

      <div className="flex-1 min-h-0 overflow-y-auto px-3 py-3">
        {lines.length === 0 ? (
          <div className="max-w-md mx-auto mt-16 text-center space-y-3">
            <p className="text-[14px]">{t("listen.emptyTitle")}</p>
            <p className="text-[12px] text-[var(--color-muted)]">{t("listen.emptyHint")}</p>
            <button onClick={() => void run("transcribe")} disabled={!!busy} className="inline-flex items-center gap-1.5 px-4 py-2 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[13px] font-semibold disabled:opacity-40">
              {busy === "transcribe" ? <Loader2 size={14} className="animate-spin" /> : <Wand2 size={14} />}{t("listen.transcribe")}
            </button>
          </div>
        ) : (
          <Transcript lines={lines} tokens={tokens} speakers={project.speakers} hiddenSpeakers={hiddenSpeakers} time={time} playing={playing} activeIndex={active}
            selection={selection} onSelection={setSelection} matches={found.spans} currentMatch={match}
            onSeek={seek} onPlayLine={playLine} onSpeaker={onSpeaker} onText={onText} onHide={onHide} onMerge={onMerge}
            onToggleCut={onToggleCut} onSplit={onSplit} newSpeakerLabel={t("listen.newSpeaker")} />
        )}
      </div>

      {(selection || cutSecs > 0) && (
        <footer className="px-5 py-2 border-t border-[var(--color-border)] flex flex-wrap items-center gap-2 bg-[var(--color-surface)]">
          {selection && (
            <>
              <span className="text-[12px] text-[var(--color-muted)]">{t("listen.selected", { n: selCount })}</span>
              <button onClick={onToggleCut} className={bar}><Scissors size={13} />{selCut ? t("listen.uncut") : t("listen.cut")}</button>
              <button onClick={onSplit} className={bar}>{t("listen.split")}</button>
              <button onClick={() => setDialog("compare")} disabled={!!busy || !!conflict} className={bar}>{t("idea07.title")}</button>
              <button onClick={() => setSelection(null)} className="p-1 rounded text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(t("a11y.clearSelection"))}><X size={13} /></button>
            </>
          )}
          {cutSecs > 0 && (
            <>
              <span className="ml-auto text-[12px] text-[var(--color-muted)] tabnum">{t("listen.marked", { time: cutSecs.toFixed(1) })}</span>
              <button onClick={() => lineEdit(restoreAll)} className={bar}>{t("listen.restoreAll")}</button>
              <button onClick={() => void run("cut")} disabled={!!busy} className={`${bar} bg-[var(--color-accent)] text-[var(--color-on-accent)] border-transparent font-semibold`}>
                {busy === "cut" ? <Loader2 size={13} className="animate-spin" /> : <Scissors size={13} />}{t("listen.applyCut")}
              </button>
            </>
          )}
        </footer>
      )}

      {confirmReplace && (
        <div className="fixed inset-0 z-[60] grid place-items-center glass-scrim">
          <div ref={replacement} role="alertdialog" aria-modal="true" aria-labelledby="replace-title" aria-describedby="replace-scope"
            className="glass-panel w-[min(94vw,460px)] rounded-xl p-5 space-y-4">
            <h2 id="replace-title" className="font-semibold">{t("listen.retranscribe")}</h2>
            <p id="replace-scope" className="text-sm">{t("uxtranscript.scope", { n: lines.length.toLocaleString(i18n.language) })}</p>
            <div className="flex flex-wrap justify-end gap-2">
              <button ref={cancelReplace} className={bar} onClick={() => setConfirmReplace(false)}>{t("jobs.cancel")}</button>
              <button className={`${bar} text-[var(--color-warn)]`} disabled={!!busy || !!conflict} onClick={() => {
                setConfirmReplace(false);
                void run("transcribe");
              }}>{t("uxtranscript.replace")}</button>
            </div>
          </div>
        </div>
      )}
      {dialog === "settings" && <ListenSettings project={project} onChange={(p) => edit(() => p)} onClose={() => setDialog(null)}
        actions={{
          pid, rev, flushStrict, current: () => !busy && editor.isDiagnosticCurrent(),
          trackJob: editor.trackJob, reload: editor.reload,
          play: async (start, end) => {
            const player = audio.current;
            if (!player || player.error) throw new Error(t("speech.changedElsewhere"));
            setLooping(false);
            seek(start);
            stopAt.current = end;
            return player.play();
          },
          pause: () => audio.current?.pause(),
        }} />}
      {(dialog === "process" || dialog === "region") && <ProcessPreview pid={pid} project={project}
        rev={conflict || !editor.isDiagnosticCurrent() ? undefined : rev}
        region={dialog === "region"}
        onCopy={copy => {
          copyOrigins.set(copy, pid);
          setDialog(null);
          onOpen(copy);
        }}
        key={JSON.stringify([selection, first?.start, last?.end])}
        initial={first && last ? { start: first.start, end: last.end } : null}
        time={time} limit={limit} onClose={() => setDialog(null)} />}
      {dialog === "export" && <ListenExport pid={pid} onClose={() => setDialog(null)} />}
      {dialog === "bounds" && <SubtitleBounds pid={pid} editor={{ ...editor, edit, undo, redo }} onClose={() => setDialog(null)} />}
      {dialog === "speakers" && <SpeakerBoundary pid={pid} editor={{ ...editor, edit, undo, redo }} hiddenSpeakers={hiddenSpeakers}
        matches={likeness} threshold={likenessThreshold} onClose={() => setDialog(null)} />}
      {dialog === "compare" && selection && <CompareAsr pid={pid} editor={{ ...editor, edit, undo, redo }} selection={selection}
        hidden={hiddenSpeakers} editedLines={editedLines} onClose={() => setDialog(null)}
        onApplied={() => { setDialog(null); setSelection(null); document.querySelector<HTMLElement>("ol[tabindex]")?.focus(); }} />}
      {dialog === "stats" && <ListenStats pid={pid} refresh={saving ? undefined : project} speakers={project.speakers}
        sampleFor={sampleFor} previewSpeaker={previewSpeaker} audioError={audioError}
        onPreview={line => {
          stopPreview();
          if (previewSpeaker !== line.speaker) playLine(line, true);
        }}
        onRename={renameSpeaker} saveError={conflict ? t("speech.changedElsewhere") : error}
        onClose={() => { stopPreview(); setDialog(null); }} />}
      {dialog === "check" && <ReferenceCheck pid={pid} reference={project.reference} onReference={(reference) => edit((p) => ({ ...p, reference }))} onAlign={(lines) => edit((p) => ({ ...p, lines }))} onClose={() => setDialog(null)} />}
      {pair && <DialogueLanes pid={pid} pair={pair} speakers={project.speakers} lane={lane} select={selectLane} />}
      {project.dialogue_pair != null && !pair && <p role="alert" className="text-warn">{t("idea11.invalid")}</p>}
      {audioError && <p role="alert" className="text-warn">{t("listenProcess.audioError")}</p>}
      {first && last && lane === undefined && rev !== undefined && !saving && !conflict && !busy
        && first.start < last.end && last.end <= limit && editor.isDiagnosticCurrent() &&
        <BeatLayer key={JSON.stringify([selection, rev, first.start, last.end])}
          pid={pid} project={project} rev={rev} start={first.start} end={last.end} seek={seek} />}
      <div role="region" aria-label={t("transport.label")} className="shrink-0 px-3 md:px-5 py-2 border-t border-[var(--color-border)] bg-[var(--color-surface)]/80 flex items-center gap-2 md:gap-3">
        <button onClick={toggle} className="grid place-items-center w-8 h-8 rounded-full bg-[var(--color-accent)] text-[var(--color-on-accent)]" {...named(playing ? t("listen.pause") : t("listen.play"))}>{playing ? <Pause size={14} /> : <Play size={14} />}</button>
        <Tip text={t("listen.loopHint")}><button onClick={() => setLooping(!loop)} aria-pressed={loop}
          className={`grid place-items-center w-8 h-8 rounded-md hover:bg-[var(--color-surface-2)] ${loop ? "text-[var(--color-accent)]" : "text-[var(--color-muted)] hover:text-[var(--color-text)]"}`} aria-label={t("listen.loop")}><Repeat1 size={14} /></button></Tip>
        <button onClick={() => seek(Math.max(0, time - 5))} className="grid place-items-center w-8 h-8 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)] hover:bg-[var(--color-surface-2)] max-md:hidden" {...named(t("transport.back5"))}><RotateCcw size={14} /></button>
        <button onClick={() => seek(Math.min(duration || project.duration, time + 5))} className="grid place-items-center w-8 h-8 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)] hover:bg-[var(--color-surface-2)] max-md:hidden" {...named(t("transport.forward5"))}><RotateCw size={14} /></button>
        <span className="mono text-[12px] tabnum text-[var(--color-muted)] w-24 shrink-0">{clock(time)} / {clock(duration || project.duration)}</span>
        <input type="range" min={offset} max={laneEnd ?? (duration || project.duration || 1)} step={0.05} value={time} onChange={(e) => seek(Number(e.target.value))} aria-label={t("listen.position")} className="min-w-0 flex-1 accent-[var(--color-accent)]" />
        <select value={rate} onChange={(e) => { const r = Number(e.target.value); setRate(r); if (audio.current) audio.current.playbackRate = r; }} aria-label={t("listen.rate")}
          className="bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-1.5 py-1 text-[12px] tabnum">
          {RATES.map((r) => <option key={r} value={r}>{r}×</option>)}
        </select>
        <audio key={lane ?? "mix"} ref={attach} src={listenApi.audioUrl(pid, lane)} preload="metadata"
          onError={() => { finishPreview(); setPlaying(false); setAudioError(true); }}
          onLoadedMetadata={(e) => { if (lane === undefined) setDuration(e.currentTarget.duration); e.currentTarget.playbackRate = rate; }}
          onPlay={() => { setPlaying(true); setAudioError(false); }}
          onPause={e => {
            if (!e.currentTarget.paused) return;
            finishPreview();
            setPlaying(false);
            setTime(e.currentTarget.currentTime + offset);
          }}
          onEnded={() => { finishPreview(); setPlaying(false); }} onSeeked={(e) => setTime(e.currentTarget.currentTime + offset)} />
      </div>
    </main>
  );
}

export function BeatLayer({ pid, project, rev, start, end, seek }: {
  pid: string; project: ListenProject; rev: number; start: number; end: number; seek: (time: number) => void;
}) {
  const { t, i18n } = useTranslation();
  const [routes, setRoutes] = useState<ModelRoute[]>([]);
  const [preview, setPreview] = useState<BeatPreview>();
  const [visible, setVisible] = useState(true);
  const [working, setWorking] = useState(false);
  const [failure, setFailure] = useState<string>();
  const job = useRef<AbortController | null>(null);
  const attemptId = useRef(0);
  const trigger = useRef<HTMLButtonElement>(null);
  const active = useMemo(() => routes.flatMap(route => route.profile_slug === "beat"
    ? route.packages.flatMap(pkg => {
      const binding = resolveProfile(routes, route, pkg, "ops");
      return binding && pkg.selected && !pkg.busy && !route.restartRequired && route.runningReleaseId === pkg.release_id
        ? [{ route, binding }] : [];
    }) : []), [routes]);
  useLayoutEffect(() => {
    let generation = 0;
    const release = requestSetupDetails();
    const refresh = () => {
      const attempt = ++generation;
      attemptId.current++;
      job.current?.abort();
      job.current = null;
      setWorking(false);
      setRoutes([]);
      setPreview(undefined);
      setFailure(undefined);
      void api.setupStatus().then(status => {
        if (generation !== attempt) return;
        const rows = modelRoutes(status);
        if (!rows) throw new Error(t("speech.engineUnavailable"));
        setRoutes(rows);
      }).catch(error => { if (generation === attempt) setFailure(errorText(error)); });
    };
    refresh();
    window.addEventListener(SELECTION_CHANGED, refresh);
    return () => {
      generation++;
      attemptId.current++;
      window.removeEventListener(SELECTION_CHANGED, refresh);
      job.current?.abort();
      release();
    };
  }, [pid, rev, start, end, t]);
  useEffect(() => {
    if (!preview) return;
    const timer = window.setTimeout(() => {
      setPreview(undefined);
      setFailure(t("listenProcess.expired"));
    }, Math.max(0, preview.expires_at_ms - Date.now()));
    return () => window.clearTimeout(timer);
  }, [preview, t]);

  if (!active.length && !failure) return null;
  if (active.length !== 1) return <p role="alert" className="text-warn">{failure || t("speech.engineUnavailable")}</p>;
  const { route, binding } = active[0];
  async function run() {
    if (job.current) return;
    const attempt = ++attemptId.current;
    const controller = new AbortController();
    job.current = controller;
    setWorking(true);
    setFailure(undefined);
    setPreview(undefined);
    try {
      if (!currentBase(project, rev)) throw new Error("project_changed");
      const { job_id } = await listenApi.beats(pid, route.route_id, rev, start, end);
      if (!job_id || typeof job_id !== "string") throw new Error("invalid_preview");
      const cancel = () => void api.cancelJob(job_id).catch(error => {
        if (attemptId.current === attempt) setFailure(errorText(error));
      });
      const { signal } = controller;
      if (signal.aborted) cancel();
      signal.throwIfAborted();
      signal.addEventListener("abort", cancel, { once: true });
      const result = await api.watchJob(job_id, () => {}, signal) as BeatPreview;
      signal.throwIfAborted();
      if (!currentBase(project, rev)) throw new Error("project_changed");
      setPreview(checkBeatPreview(result, pid, rev, start, end, route));
      setVisible(true);
    } catch (error) {
      if (!controller.signal.aborted) {
        const code = error instanceof Error ? error.message : "";
        setFailure(code === "expired" ? t("listenProcess.expired") : code === "project_changed"
          ? t("speech.changedElsewhere") : code === "invalid_preview" ? t("listenProcess.invalidResult") : errorText(error));
      }
    } finally {
      if (job.current === controller) {
        job.current = null;
        setWorking(false);
      }
    }
  }
  const button = "rounded border border-border px-2 py-1 hover:border-accent focus-visible:outline-accent";
  return <section aria-label={t("beat.run")} className="px-5 py-1 text-xs space-y-1"
    onKeyDown={e => {
      if (e.key !== "Escape") return;
      e.stopPropagation();
      if (working) job.current?.abort();
      else setVisible(false);
      trigger.current?.focus();
    }}>
    <div className="flex flex-wrap items-center gap-2">
      <ProfileSlot binding={binding} values={{ route_id: route.route_id, session: {}, request: {} }}
        allowed={false} onChange={() => { throw new Error("invalid_preview"); }} />
      <button className={button} ref={trigger} onClick={() => working ? job.current?.abort() : void run()}>
        {working ? t("listenProcess.cancel") : t("beat.run")}
      </button>
      {preview && <>
        <button className={button} aria-pressed={visible} onClick={() => setVisible(!visible)}>{t("beat.show")}</button>
        <button className={button} onClick={() => { setPreview(undefined); trigger.current?.focus(); }}>{t("beat.clear")}</button>
      </>}
      {failure && <p role="alert" className="text-warn">{failure}</p>}
    </div>
    {visible && preview && <div className="overflow-x-auto">
      <div className="relative h-8" style={{ minWidth: preview.markers.length * 24 }}>
        {preview.markers.map(marker => <button key={marker.time}
          {...named(t(marker.downbeat ? "beat.downbeat" : "beat.beat") + " " +
            marker.time.toLocaleString(i18n.language, { maximumFractionDigits: 6 }))}
          className="absolute bottom-0 h-8 w-5 focus-visible:outline-accent"
          style={{ left: `calc(${100 * (marker.time - preview.start) / (preview.end - preview.start)}% - 0.5rem)` }}
          onClick={() => {
            if (Date.now() >= preview.expires_at_ms || !currentBase(project, rev)) {
              setPreview(undefined);
              setFailure(t(Date.now() >= preview.expires_at_ms ? "listenProcess.expired" : "speech.changedElsewhere"));
            } else seek(marker.time);
          }}>
          <span className={`absolute bottom-0 left-1/2 ${marker.downbeat ? "h-7 w-1 bg-accent" : "h-3 w-0.5 bg-muted"}`} />
        </button>)}
      </div>
    </div>}
  </section>;
}
