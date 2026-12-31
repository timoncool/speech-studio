import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Check, ChevronLeft, ChevronRight, CircleHelp, Play, RotateCcw, SkipForward, Undo2, X } from "lucide-react";
import { recognitionGeneration } from "../../lib/api";
import { listenApi, stageSpeakerMarks, transcriptParts, type ListenProject, type SpeakerMatch } from "../../lib/listen";
import {
  boundaryAuditionRange, boundaryMark, originalBoundaryRange, setBoundaryMark,
  sameProjectState, speakerBoundaries, transferBoundaryWord,
  type SpeakerBoundaryEdge, type SpeakerBoundaryItem,
} from "../../lib/speakerBoundary";
import { useEscapeLayer } from "../../lib/escape";
import { errorText } from "../../lib/voices";
import type { useListenProject } from "../../lib/useSpeechProject";
import { named } from "../../lib/a11y";

type Props = {
  pid: string;
  editor: ReturnType<typeof useListenProject>;
  hiddenSpeakers: ReadonlySet<string>;
  matches?: Record<string, SpeakerMatch> | null;
  threshold?: number;
  onClose: () => void;
};

type ActionRecord = { before: ListenProject; after: ListenProject };

export default function SpeakerBoundary(props: Props) {
  if (!props.editor.project) return null;
  return <BoundaryDialog key={props.pid} {...props} project={props.editor.project} />;
}

function BoundaryDialog({ pid, editor, hiddenSpeakers, matches, threshold, onClose, project }:
  Props & { project: ListenProject }) {
  const { t, i18n } = useTranslation();
  const generation = recognitionGeneration(project);
  const queue = useMemo(() => speakerBoundaries(project, { hiddenSpeakers, matches, threshold }),
    [project, hiddenSpeakers, matches, threshold]);
  const [index, setIndex] = useState(0);
  const [rightSelection, setRightSelection] = useState<string | null>(null);
  const [audioError, setAudioError] = useState("");
  const [skipped, setSkipped] = useState<Set<string>>(new Set());
  const [records, setRecords] = useState<Map<string, ActionRecord>>(new Map());
  const [localError, setLocalError] = useState("");
  const [staleNotice, setStaleNotice] = useState(false);
  const panel = useRef<HTMLDialogElement>(null);
  const item = useRef<HTMLElement>(null);
  const alert = useRef<HTMLParagraphElement>(null);
  const audio = useRef<HTMLAudioElement>(null);
  const stopAt = useRef<number | null>(null);
  const playTicket = useRef(0);
  const generationRef = useRef(generation);
  const focusItem = useRef(false);
  const lastAction = useRef<string | null>(null);
  const safeIndex = queue.length ? Math.min(index, queue.length - 1) : 0;
  const active = queue.length ? queue[safeIndex] : undefined;
  const edge = active && rightSelection === active.id ? "right" : "left";
  const word = edge === "left" ? active?.leftWord : active?.rightWord;
  const currentMark = active && boundaryMark(project, active, edge);
  const seconds = new Intl.NumberFormat(i18n.language, { style: "unit", unit: "second", maximumFractionDigits: 3 });
  const locked = !!editor.conflict;
  const alertParts: string[] = [];
  if (localError) alertParts.push(localError);
  if (editor.error) alertParts.push(editor.error);
  if (editor.conflict) alertParts.push(t("idea09.conflict"));
  const alerts = alertParts.join(" ");
  const number = new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 2 });
  const button = "inline-flex items-center gap-1.5 rounded-lg border border-[var(--color-border)] px-3 py-1.5 text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40";

  useEscapeLayer(onClose);

  useLayoutEffect(() => {
    const dialog = panel.current;
    if (!dialog) return;
    const previous = document.activeElement;
    dialog.showModal();
    return () => {
      playTicket.current++;
      stopAt.current = null;
      audio.current?.pause();
      dialog.close();
      if (previous instanceof HTMLElement && previous.isConnected) previous.focus();
    };
  }, []);

  useEffect(() => {
    if (generationRef.current === generation) return;
    generationRef.current = generation;
    focusItem.current = true;
    setIndex(0);
    setSkipped(new Set());
    setRecords(new Map());
    setStaleNotice(true);
    setLocalError("");
  }, [generation]);

  useEffect(() => {
    const node = item.current;
    if (!node) return;
    if (typeof node.scrollIntoView === "function") node.scrollIntoView({ block: "nearest" });
    if (focusItem.current) {
      focusItem.current = false;
      node.focus();
    }
  }, [active?.id]);

  useEffect(() => {
    if (alerts) alert.current?.focus();
  }, [alerts]);

  function stopAudio() {
    playTicket.current++;
    stopAt.current = null;
    audio.current?.pause();
  }

  function playRange(range: { start: number; end: number }) {
    const player = audio.current;
    if (!player) {
      setAudioError(t("idea09.audioUnavailable"));
      return;
    }
    setAudioError("");
    player.pause();
    const ticket = ++playTicket.current;
    stopAt.current = range.end;
    player.currentTime = Math.max(0, range.start);
    void player.play().catch((problem: unknown) => {
      if (ticket === playTicket.current) setAudioError(errorText(problem));
    });
  }

  function audition(boundary: SpeakerBoundaryItem, edge: SpeakerBoundaryEdge) {
    const range = boundaryAuditionRange(project, boundary, edge);
    if (!range) {
      setLocalError(t("idea09.stale"));
      return;
    }
    playRange(range);
  }

  function playOriginal(boundary: SpeakerBoundaryItem) {
    const range = originalBoundaryRange(project, boundary);
    if (!range) {
      setLocalError(t("idea09.stale"));
      return;
    }
    playRange(range);
  }

  function applyChange(boundary: SpeakerBoundaryItem, change: (draft: ListenProject) => ListenProject | null) {
    const before = project;
    let after: ListenProject | null = null;
    focusItem.current = true;
    editor.edit((draft) => {
      const result = change(draft);
      if (!result) return draft;
      after = result;
      return result;
    });
    if (!after) {
      focusItem.current = false;
      setLocalError(t("idea09.stale"));
      return;
    }
    const snapshot = after as ListenProject;
    lastAction.current = boundary.id;
    stageSpeakerMarks(pid, snapshot.speaker_marks);
    setLocalError("");
    setRecords((current) => new Map(current).set(boundary.id, {
      before: structuredClone(before),
      after: structuredClone(snapshot),
    }));
  }

  function move(boundary: SpeakerBoundaryItem, edge: SpeakerBoundaryEdge) {
    stopAudio();
    applyChange(boundary, (draft) => transferBoundaryWord(draft, boundary, edge));
  }

  function mark(boundary: SpeakerBoundaryItem, edge: SpeakerBoundaryEdge, kind: "together" | "uncertain") {
    stopAudio();
    applyChange(boundary, (draft) => setBoundaryMark(draft, boundary, edge, kind));
  }

  function restore(boundary: SpeakerBoundaryItem) {
    stopAudio();
    const record = records.get(boundary.id);
    if (!record || !sameProjectState(project, record.after)) {
      setLocalError(t("idea09.restoreBlocked"));
      return;
    }
    let restored: ListenProject | null = null;
    editor.edit((draft) => {
      if (!sameProjectState(draft, record.after)) return draft;
      const snapshot = structuredClone(record.before);
      if (snapshot.speaker_marks === undefined) snapshot.speaker_marks = [];
      restored = snapshot;
      return snapshot;
    });
    if (!restored) {
      setLocalError(t("idea09.restoreBlocked"));
      return;
    }
    stageSpeakerMarks(pid, (restored as ListenProject).speaker_marks);
    if (lastAction.current === boundary.id) lastAction.current = null;
    setRecords((current) => {
      const next = new Map(current);
      next.delete(boundary.id);
      return next;
    });
    setLocalError("");
  }

  function skip() {
    if (!active) return;
    stopAudio();
    setSkipped((current) => new Set(current).add(active.id));
    if (safeIndex + 1 < queue.length) {
      setRightSelection(null);
      focusItem.current = true;
      setIndex(safeIndex + 1);
    }
  }

  function go(delta: -1 | 1) {
    stopAudio();
    setRightSelection(null);
    const next = Math.min(queue.length - 1, Math.max(0, safeIndex + delta));
    if (next !== safeIndex) focusItem.current = true;
    setIndex(next);
  }

  function undoOne() {
    stopAudio();
    const last = lastAction.current;
    const record = last ? records.get(last) : undefined;
    if (last && record && sameProjectState(project, record.after)) {
      const boundary = queue.find((candidate) => candidate.id === last);
      if (boundary) {
        restore(boundary);
        return;
      }
    }
    editor.undo();
  }

  function speakerLabel(boundary: SpeakerBoundaryItem, side: SpeakerBoundaryEdge) {
    const line = boundary[side];
    return boundary.left.speakerName === boundary.right.speakerName
      ? t("uxboundary.distinct", { name: line.speakerName, id: line.speaker })
      : line.speakerName;
  }

  function contextLine(boundary: SpeakerBoundaryItem, side: SpeakerBoundaryEdge) {
    const token = side === "left" ? boundary.leftWord : boundary.rightWord;
    const parts = transcriptParts(project.lines[token.lineIndex]);
    const speaker = speakerLabel(boundary, side);
    const selector = (
      <button data-boundary-word={side} disabled={locked} aria-pressed={edge === side}
        aria-label={t("uxboundary.select", { word: token.text, speaker })}
        className="max-w-full rounded border border-[var(--color-accent)] px-1 font-semibold [overflow-wrap:anywhere] aria-pressed:bg-[var(--color-surface-2)] aria-pressed:text-[var(--color-accent)] aria-pressed:ring-2"
        onClick={() => {
          stopAudio();
          setRightSelection(side === "right" ? boundary.id : null);
        }}>
        {token.text}
      </button>
    );
    return (
      <div className="min-w-0 [overflow-wrap:anywhere]">
        <strong>{speaker}</strong>
        <p className="mt-1 leading-7">
          {parts[token.wordIndex]?.aligned
            ? parts.map((part, index) => (
              <span key={index}>{part.before}{index === token.wordIndex ? selector : part.text}{part.after}</span>
            ))
            : <>{boundary[side].text} {selector}</>}
        </p>
      </div>
    );
  }

  return (
    <dialog ref={panel} aria-labelledby="speaker-boundary-title"
      onCancel={(event) => { event.preventDefault(); onClose(); }}
      className="m-auto w-[min(96vw,920px)] max-h-[92dvh] overflow-auto glass-panel rounded-xl p-3 sm:p-4 text-[13px] text-[var(--color-text)] backdrop:bg-[var(--scrim)]">
      <div className="relative flex items-center gap-2">
        <h2 id="speaker-boundary-title" className="font-semibold">{t("idea09.title")}</h2>
        <span tabIndex={0} className="group text-[var(--color-muted)]" aria-describedby="boundary-help">
          <CircleHelp size={16} />
          <span role="tooltip" id="boundary-help" className="absolute left-0 top-full z-10 hidden max-w-md rounded-lg bg-[var(--color-surface-2)] p-2 shadow-lg group-hover:block group-focus:block">{t("idea09.intro")}</span>
        </span>
        <button className={button + " ml-auto"} onClick={onClose} {...named(t("idea09.close"))}><X size={15} /></button>
      </div>
      {staleNotice && <p role="status" className="mt-2 break-words text-[var(--color-warn)]">{t("idea09.stale")}</p>}
      {alerts && <p ref={alert} role="alert" tabIndex={-1} className="mt-2 break-words text-[var(--color-warn)]">{alerts}</p>}

      {!active || !word ? (
        <p className="my-4 break-words">{t("idea09.empty")}</p>
      ) : (
        <>
          <div className="my-3 flex flex-wrap items-center gap-1.5">
            <button className={button} disabled={locked || safeIndex === 0} onClick={() => go(-1)}>
              <ChevronLeft size={13} />{t("idea09.previous")}
            </button>
            <span role="status" className="px-1 tabnum text-[var(--color-muted)]">
              {t("idea09.queue", { current: number.format(safeIndex + 1), total: number.format(queue.length) })}
            </span>
            <button className={button} disabled={locked || safeIndex + 1 >= queue.length} onClick={() => go(1)}>
              {t("idea09.next")}<ChevronRight size={13} />
            </button>
            <button className={button} disabled={locked} onClick={skip}>
              <SkipForward size={12} />{t("idea09.skip")}
            </button>
            <button className={button} disabled={locked} onClick={() => restore(active)}>
              <RotateCcw size={12} />{t("idea09.restoreOriginal")}
            </button>
          </div>

          <section ref={item} tabIndex={-1} className="space-y-3 rounded-lg border border-[var(--color-border)] p-3 focus:outline-none">
            <div className="grid gap-2 md:grid-cols-2">
              {contextLine(active, "left")}
              {contextLine(active, "right")}
            </div>

            <div className="flex flex-wrap items-center gap-2">
              <strong aria-live="polite" className="[overflow-wrap:anywhere]">{t("uxboundary.who", { word: word.text })}</strong>
              <span className="tabnum text-[var(--color-muted)]">{seconds.formatRange(word.start, word.end)}</span>
              <button className={button} disabled={locked} onClick={() => audition(active, edge)}
                aria-label={t("idea09.playWord", { word: word.text })}>
                <Play size={12} />{t("idea09.listen")}
              </button>
              <button className={button} disabled={locked} onClick={() => playOriginal(active)}>
                <Play size={12} />{t("idea09.playOriginal")}
              </button>
              {audioError && <span role="alert" className="text-[12px] text-[var(--color-warn)] [overflow-wrap:anywhere]">{audioError}</span>}
            </div>
            <div className="flex flex-wrap gap-1.5">
              {(["left", "right"] as const).map((side) => {
                const current = active[side].speaker === word.speaker;
                const speaker = speakerLabel(active, side);
                return (
                  <button key={side} disabled={locked} aria-pressed={current}
                    className={button + " max-w-full [overflow-wrap:anywhere] aria-pressed:border-[var(--color-accent)]"}
                    aria-label={t("uxboundary.assign", { word: word.text, speaker })}
                    onClick={() => { if (!current) move(active, edge); }}>
                    {current && <Check size={14} className="shrink-0" />}{speaker}
                  </button>
                );
              })}
              <button className={button} disabled={locked} onClick={() => mark(active, edge, "together")}
                aria-label={t("idea09.markTogether", { word: word.text })} aria-pressed={currentMark?.kind === "together"}>
                {t("idea09.together")}
              </button>
              <button className={button} disabled={locked} onClick={() => mark(active, edge, "uncertain")}
                aria-label={t("idea09.markUncertain", { word: word.text })} aria-pressed={currentMark?.kind === "uncertain"}>
                {t("idea09.uncertain")}
              </button>
            </div>
            {currentMark && (
              <p role="status" className="break-words text-[12px] text-[var(--color-accent)]">
                {currentMark.kind === "together" ? t("idea09.markedTogether") : t("idea09.markedUncertain")}
              </p>
            )}

            <ul className="flex flex-wrap gap-1.5">
              {active.reasons.map((reason) => (
                <li key={reason} className="rounded-full border border-[var(--color-border)] px-2 py-0.5 text-[11px] break-words">
                  {t(`idea09.reason_${reason}`)}
                </li>
              ))}
              {active.reasons.includes("overlap") && (
                <li className="rounded-full border border-[var(--color-warn)] px-2 py-0.5 text-[11px] tabnum">
                  {t("idea09.overlapValue", { seconds: number.format(active.overlap) })}
                </li>
              )}
              {active.reasons.includes("tight_gap") && (
                <li className="rounded-full border border-[var(--color-border)] px-2 py-0.5 text-[11px] tabnum">
                  {t("idea09.gapValue", { seconds: number.format(Math.max(0, active.gap)) })}
                </li>
              )}
            </ul>

            {active.profile && (
              <div className="rounded-lg border border-[var(--color-border)] p-3 break-words">
                <p>
                  {active.profile.threshold !== undefined
                    ? t("idea09.profileValue", {
                      name: active.profile.name,
                      left: number.format(active.profile.leftScore),
                      right: number.format(active.profile.rightScore),
                      threshold: number.format(active.profile.threshold),
                    })
                    : t("idea09.profileValueNoThreshold", {
                      name: active.profile.name,
                      left: number.format(active.profile.leftScore),
                      right: number.format(active.profile.rightScore),
                    })}
                </p>
                <p className="mt-1 text-[var(--color-muted)]">{t("idea09.profileNotProof")}</p>
              </div>
            )}

            {skipped.has(active.id) && <p role="status" className="text-[12px] text-[var(--color-muted)]">{t("idea09.skipped")}</p>}
          </section>
        </>
      )}

      <div className="mt-3 flex flex-wrap items-center gap-1.5">
        <button className={button} disabled={!editor.canUndo || locked} onClick={undoOne}>
          <Undo2 size={12} />{t("speech.undo")}
        </button>
      </div>
      <audio ref={audio} src={listenApi.audioUrl(pid)} preload="metadata"
        onTimeUpdate={(event) => {
          const limit = stopAt.current;
          if (limit !== null && event.currentTarget.currentTime >= limit) {
            event.currentTarget.pause();
            stopAt.current = null;
          }
        }}
        onEnded={() => { stopAt.current = null; }}
        onError={() => setAudioError(t("idea09.audioFailed"))} />
    </dialog>
  );
}
