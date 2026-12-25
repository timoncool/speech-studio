import { useEffect, useRef, useState, type RefObject } from "react";
import { useTranslation } from "react-i18next";
import { ListMusic, Pause, PencilLine, Play, RotateCcw, RotateCw, SkipBack, SkipForward, Square, Volume2, VolumeX } from "lucide-react";
import { named } from "../../lib/a11y";
import { masterVolume, setMasterVolume, MASTER_VOLUME_EVENT } from "../../lib/masterVolume";

import { RATES } from "./rates";
import type { TimedBlock, TransportBlock } from "../../lib/transportTimeline";
export type { TransportBlock };

const NO_TIME = { at: 0, of: 0 };

function moveTo(a: HTMLAudioElement, to: number) {
  a.currentTime = to;
}

function clock(s: number): string {
  const m = Math.floor(s / 60);
  return `${m}:${(s - m * 60).toFixed(1).padStart(4, "0")}`;
}

/** The editor's player bar: what plays, where in it, and the controls to move through the project. */
export default function Transport({ blocks, audio, playing, paused, waiting, waitAt, rate, start, tint, continuous, sounding, audition, timeline, duration, onContinuous, onSeekProject,
  onPlay, onPause, onResume, onStop, onSkip, onRate, onShow, onEdit }: {
  /** Every block in reading order; duration is null for a block without a take. */
  blocks: TransportBlock[];
  audio: RefObject<HTMLAudioElement | null>;
  playing: string | null;
  paused: boolean;
  /** A listen is between two blocks, its pause running: the session is on with nothing sounding. */
  waiting: boolean;
  /** Where the project's own scale stands during that pause: the continuous controls follow it too. */
  waitAt: number | null;
  rate: number;
  /** Where ▶ starts when nothing plays: the selected block or the first. */
  start: string | null;
  /** The player runs the whole book as one: blocks in order with the project pauses, on one scale. */
  continuous: boolean;
  /** An A/B audition or an older take sounds although the block has a ready take: it has no place on the project scale. */
  audition: boolean;
  /** The take actually sounding — an auditioned one may not be the block's active take: where in its file the block keeps
   * its part starts, and how long that part is. */
  sounding: { from: number; span: number } | null;
  onContinuous: () => void;
  /** The project's own scale: where each block starts and how long it sounds; `duration` is its end. */
  timeline: TimedBlock[];
  duration: number;
  onSeekProject: (at: number) => void;
  tint: (speaker: string) => string;
  onPlay: (from: string) => void;
  onPause: () => void;
  onResume: () => void;
  onStop: () => void;
  onSkip: (step: 1 | -1) => void;
  onRate: (rate: number) => void;
  onShow: (id: string) => void;
  /** Stops on the sentence being read and opens it for editing in its block. */
  onEdit: () => void;
}) {
  const { t } = useTranslation();
  const [heard, setTime] = useState({ at: 0, of: 0 });
  const time = playing ? heard : NO_TIME;
  useEffect(() => {
    if (!playing) return;
    let frame = 0;
    const tick = () => {
      const a = audio.current;
      if (!a) return;
      setTime((cur) => {
        const at = a.currentTime;
        const of = Number.isFinite(a.duration) ? a.duration : 0;
        return cur.at === at && cur.of === of ? cur : { at, of };
      });
    };
    tick();
    if (paused) {
      // A seek while paused loads and positions the take without playing, so the bars have to follow the player now and
      // then instead of waiting for the sound to start again.
      const timer = window.setInterval(tick, 100);
      return () => window.clearInterval(timer);
    }
    const loop = () => { tick(); frame = requestAnimationFrame(loop); };
    frame = requestAnimationFrame(loop);
    return () => cancelAnimationFrame(frame);
  }, [playing, paused, audio]);

  const [vol, setVol] = useState(masterVolume());
  const beforeMute = useRef(masterVolume() || 1);
  useEffect(() => {
    const onVolume = (e: Event) => setVol((e as CustomEvent<number>).detail);
    window.addEventListener(MASTER_VOLUME_EVENT, onVolume);
    return () => window.removeEventListener(MASTER_VOLUME_EVENT, onVolume);
  }, []);
  const toggleMute = () => {
    if (vol > 0) { beforeMute.current = vol; setMasterVolume(0); }
    else { setMasterVolume(beforeMute.current || 1); }
  };

  const index = playing ? blocks.findIndex((b) => b.id === playing) : -1;
  const current = index >= 0 ? blocks[index] : null;
  const entry = continuous && playing ? timeline.find((e) => e.id === playing) ?? null : null;
  // A listen between two blocks keeps the continuous clock and slider: they follow the pause the queue is waiting.
  const gapAt = !current && continuous && waiting && waitAt != null ? Math.min(Math.max(0, waitAt), duration) : null;
  // The audio element plays the take's file: a take whose edges were moved starts at its cut, so the project's position
  // is the block's start plus the time heard since that cut. The sounding take is the one the player's clock follows,
  // which for an A/B audition is not the block's active take.
  const from = sounding?.from ?? current?.from ?? 0;
  const span = sounding?.span ?? entry?.duration ?? 0;
  const projectAt = entry ? Math.min(entry.start + Math.max(0, time.at - from), entry.start + span, duration) : 0;
  const total = blocks.reduce((s, b) => s + (b.duration ?? 0), 0);
  const voiced = blocks.filter((b) => b.duration != null).length;
  const anyPlayable = voiced > 0;
  const standalone = !!current && (current.duration == null || audition);
  const projectScale = continuous && !standalone;
  const seek = (to: number) => { const a = audio.current; if (a && playing) moveTo(a, Math.max(0, Math.min(to, time.of || to))); };
  const round = "grid place-items-center w-8 h-8 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)] hover:bg-[var(--color-surface-2)] disabled:opacity-30";
  const fromSelected = start && blocks[0] && start !== blocks[0].id;
  // A listen is on while a block sounds and while its pause runs: both the pause asked for and the stop belong to the
  // whole listen, not only to the block sounding now.
  const on = !!playing || waiting;
  const held = on && paused;

  return (
    <div role="region" aria-label={t("transport.label")} className="shrink-0 border-t border-[var(--color-border)] bg-[var(--color-surface)]/80 px-3 md:px-5 py-2 flex items-center gap-2 md:gap-3">
      <button onClick={() => onSkip(-1)} disabled={index <= 0} className={round} {...named(t("transport.prev"))}><SkipBack size={15} /></button>
      <button onClick={() => (!on ? start && onPlay(start) : held ? onResume() : onPause())} disabled={!on && (!start || !anyPlayable)}
        className="grid place-items-center w-9 h-9 rounded-full bg-[var(--color-accent)] text-[var(--color-on-accent)] disabled:opacity-40 shrink-0"
        {...named(!on ? (fromSelected ? t("transport.fromSelected") : t("transport.fromStart")) : held ? t("transport.resume") : t("transport.pause"))}>
        {on && !held ? <Pause size={15} /> : <Play size={15} />}
      </button>
      <button onClick={() => onSkip(1)} disabled={!playing || index >= blocks.length - 1} className={round} {...named(t("transport.next"))}><SkipForward size={15} /></button>
      <button type="button" role="switch" aria-checked={continuous} onClick={onContinuous} aria-label={t("transport.continuous")} title={t("transport.continuousHint")}
        className={`flex items-center gap-1.5 shrink-0 rounded-md px-1.5 h-8 text-xs font-medium hover:bg-[var(--color-surface-2)] ${continuous ? "text-[var(--color-accent)]" : "text-[var(--color-muted)]"}`}>
        <ListMusic size={15} className="sm:hidden" />
        <span className="max-sm:hidden">{t("transport.inSequence")}</span>
        <span aria-hidden="true" className={`flex w-7 h-4 rounded-full p-0.5 ${continuous ? "bg-[var(--color-accent)] justify-end" : "bg-[var(--color-muted)] justify-start"}`}>
          <span className="size-3 rounded-full bg-[var(--color-surface)]" />
        </span>
      </button>
      <button onClick={() => seek(time.at - 5)} disabled={!playing} className={`${round} max-md:hidden`} {...named(t("transport.back5"))}><RotateCcw size={14} /></button>
      <button onClick={() => seek(time.at + 5)} disabled={!playing} className={`${round} max-md:hidden`} {...named(t("transport.forward5"))}><RotateCw size={14} /></button>
      {current ? (
        <>
          <button onClick={() => onShow(current.id)} className="min-w-0 flex-1 md:flex-none md:w-64 lg:w-80 text-left text-[12px] truncate rounded px-1 hover:bg-[var(--color-surface-2)]" title={current.text}>
            <span className="tabnum text-[var(--color-muted)]">{index + 1}/{blocks.length}</span>{" "}
            <span className="font-semibold" style={{ color: tint(current.speaker) }}>{current.speaker}</span>{" "}
            <span className="text-[var(--color-muted)]">{current.text}</span>
          </button>
          {projectScale ? (
            <>
              <span className="mono text-[11px] tabnum text-[var(--color-muted)] shrink-0 max-sm:hidden">{clock(projectAt)} / {clock(duration)}</span>
              <input type="range" min={0} max={duration || 1} step={0.05} value={projectAt} onChange={(e) => onSeekProject(Number(e.target.value))} aria-label={t("transport.position")}
                className="flex-1 min-w-0 accent-[var(--color-accent)] max-sm:hidden" />
            </>
          ) : (
            <>
              <span className="mono text-[11px] tabnum text-[var(--color-muted)] shrink-0 max-sm:hidden">{clock(time.at)} / {clock(time.of)}</span>
              <input type="range" min={0} max={time.of || 1} step={0.05} value={time.at} onChange={(e) => seek(Number(e.target.value))} aria-label={t("transport.position")}
                className="flex-1 min-w-0 accent-[var(--color-accent)] max-sm:hidden" />
            </>
          )}
        </>
      ) : gapAt != null ? (
        <>
          <span className="min-w-0 flex-1 text-[12px] text-[var(--color-muted)] truncate">{t("transport.gap")}</span>
          <span className="mono text-[11px] tabnum text-[var(--color-muted)] shrink-0 max-sm:hidden">{clock(gapAt)} / {clock(duration)}</span>
          <input type="range" min={0} max={duration || 1} step={0.05} value={gapAt} onChange={(e) => onSeekProject(Number(e.target.value))} aria-label={t("transport.position")}
            className="flex-1 min-w-0 accent-[var(--color-accent)] max-sm:hidden" />
        </>
      ) : !anyPlayable ? (
        <span className="min-w-0 flex-1 text-[12px] text-[var(--color-muted)] truncate">{t("transport.noReady")}</span>
      ) : (
        <span className="min-w-0 flex-1 text-[12px] text-[var(--color-muted)] truncate tabnum">{t("transport.idle", { voiced, total: blocks.length, length: clock(continuous ? duration : total) })}</span>
      )}
      <button onClick={toggleMute} className={`${round} shrink-0`} {...named(vol > 0 ? t("transport.mute") : t("transport.unmute"))}>
        {vol > 0 ? <Volume2 size={15} /> : <VolumeX size={15} />}
      </button>
      <input type="range" min={0} max={1} step={0.01} value={vol} onChange={(e) => setMasterVolume(Number(e.target.value))}
        aria-label={t("transport.volume")} className="shrink-0 w-20 accent-[var(--color-accent)] max-md:hidden" />
      <select value={rate} onChange={(e) => onRate(Number(e.target.value))} aria-label={t("transport.rate")}
        className="shrink-0 bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-1.5 py-1 text-[12px] tabnum">
        {RATES.map((r) => <option key={r} value={r}>{r}×</option>)}
      </select>
      {playing && <button onClick={onEdit} className={round} {...named(t("transport.edit"))}><PencilLine size={14} /></button>}
      {on && <button onClick={onStop} className={round} {...named(t("transport.stop"))}><Square size={14} /></button>}
    </div>
  );
}
