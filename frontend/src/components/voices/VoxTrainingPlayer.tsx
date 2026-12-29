import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Pause, Play, Volume2, VolumeX } from "lucide-react";
import { named } from "../../lib/a11y";
import {
  comparisonSources, playbackTarget, type PlaybackFailure, type PlaybackState,
  type VoxTrainingPlayerProps, type VoxTrainingSide,
} from "../../lib/voxTrainingPlayer";

const sides = ["base", "adapted"] as const;
const focus = "focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:outline-[var(--color-accent)]";

export default function VoxTrainingPlayer(props: VoxTrainingPlayerProps) {
  const { t } = useTranslation();
  const [volume, setVolume] = useState(1);
  const sources = comparisonSources(props);
  if (!sources) return <p role="alert" className="text-[13px] text-[var(--color-warn)]">{t("voxPlayer.invalid")}</p>;

  const { pairId, base, adapted } = props;
  const identity = JSON.stringify([pairId, base.id, base.src, adapted.id, adapted.src]);
  return <Comparison key={identity} {...props} sources={sources} volume={volume} setVolume={setVolume} />;
}

function silence(audio: HTMLAudioElement) {
  audio.muted = true;
  audio.pause();
}

function Comparison({ base, adapted, sources, onSideChange, volume, setVolume }: VoxTrainingPlayerProps & {
  sources: Record<VoxTrainingSide, string>;
  volume: number;
  setVolume: (value: number) => void;
}) {
  const { t, i18n } = useTranslation();
  const [side, setSide] = useState<VoxTrainingSide>("base");
  const [state, setState] = useState<PlaybackState>("paused");
  const [position, setPosition] = useState(0);
  const [durations, setDurations] = useState<Record<VoxTrainingSide, number | null>>({ base: null, adapted: null });
  const [failures, setFailures] = useState<Partial<Record<VoxTrainingSide, PlaybackFailure>>>({});
  const before = useRef<HTMLAudioElement>(null);
  const after = useRef<HTMLAudioElement>(null);
  const attempt = useRef<{ audio: HTMLAudioElement } | null>(null);
  const reported = useRef<VoxTrainingSide | null>(null);
  const duration = durations[side];
  const active = state === "playing" || state === "waiting";
  const unavailable = (value: VoxTrainingSide) => failures[value] && failures[value].kind !== "play";
  const track = (value: VoxTrainingSide) => (value === "base" ? before : after).current!;

  useEffect(() => {
    if (reported.current !== side) {
      reported.current = side;
      onSideChange?.(side);
    }
  }, [side, onSideChange]);

  useLayoutEffect(() => {
    const a = before.current!;
    const b = after.current!;
    a.muted = b.muted = true;
    a.src = sources.base;
    b.src = sources.adapted;
    return () => {
      attempt.current = null;
      for (const audio of [a, b]) {
        silence(audio);
        audio.removeAttribute("src");
        audio.load();
      }
    };
  }, [sources.base, sources.adapted]);

  useLayoutEffect(() => {
    before.current!.volume = after.current!.volume = volume;
  }, [volume]);

  function stop(audio: HTMLAudioElement, state: "paused" | "ended" = "paused") {
    attempt.current = null;
    silence(audio);
    setState(state);
  }

  function fail(value: VoxTrainingSide, failure: PlaybackFailure) {
    if (value === side) stop(track(value));
    setFailures(previous => ({ ...previous, [value]: failure }));
  }

  async function start(value: VoxTrainingSide) {
    const audio = track(value);
    const request = { audio };
    attempt.current = request;
    setState("waiting");
    setFailures(previous => ({ ...previous, [value]: undefined }));
    audio.muted = false;
    try {
      await audio.play();
      if (attempt.current === request) setState("playing");
      // A later A → B → A may now own the same element with a different play promise.
      else if (attempt.current?.audio !== audio) silence(audio);
    } catch (reason) {
      if (attempt.current === request) {
        stop(audio);
        setFailures(previous => ({ ...previous, [value]: {
          kind: "play", detail: reason instanceof Error ? reason.message : String(reason),
        } }));
      }
    }
  }

  function move(value: VoxTrainingSide, seconds: number, length: number | null, resume: boolean) {
    const target = playbackTarget(seconds, length, resume);
    setPosition(target.position);
    if (length === null) {
      setState(target.state);
      return;
    }
    const audio = track(value);
    if (audio.currentTime !== target.position) audio.currentTime = target.position;
    if (target.state === "ended") {
      stop(audio, "ended");
    } else if (target.state === "paused") {
      setState(target.state);
    } else if (!attempt.current) {
      void start(value);
    }
  }

  function metadata(value: VoxTrainingSide) {
    const audio = track(value);
    const length = audio.duration;
    if (length === durations[value] || unavailable(value)) return;
    if (!Number.isFinite(length) || length <= 0) {
      setDurations(previous => ({ ...previous, [value]: null }));
      fail(value, { kind: "duration" });
      return;
    }
    setDurations(previous => ({ ...previous, [value]: length }));
    if (value === side) move(value, duration === null ? position : audio.currentTime, length, active);
  }

  function select(value: VoxTrainingSide) {
    if (side === value) return;
    const audio = track(side);
    const at = duration === null ? position : audio.currentTime;
    stop(audio);
    setSide(value);
    move(value, at, durations[value], active);
  }

  function toggle() {
    const audio = track(side);
    if (active) {
      stop(audio);
      if (duration !== null) setPosition(audio.currentTime);
    } else {
      move(side, state === "ended" ? 0 : position, duration, true);
    }
  }

  const labels = {
    base: t("voxPlayer.base", { name: base.label }),
    adapted: t("voxPlayer.adapted", { name: adapted.label }),
  };
  const seconds = new Intl.NumberFormat(i18n.language, { style: "unit", unit: "second", maximumFractionDigits: 2 });
  const time = seconds.format(position);
  const level = volume.toLocaleString(i18n.language, { style: "percent" });
  const status = failures[side] ? t("voxPlayer.failed") : t(`voxPlayer.${state}`);

  return (
    <section aria-label={t("voxPlayer.title")} className="min-w-0 space-y-2 rounded-xl border border-[var(--color-border)] p-3 text-[13px] [overflow-wrap:anywhere]">
      {sides.map(value => (
        <audio key={value} ref={value === "base" ? before : after} preload="metadata"
          onLoadedMetadata={() => metadata(value)}
          onDurationChange={() => {
            if (durations[value] !== null) metadata(value);
          }}
          onTimeUpdate={event => {
            if (side === value && duration !== null) setPosition(event.currentTarget.currentTime);
          }}
          onEnded={event => {
            const audio = event.currentTarget;
            if (side !== value || attempt.current?.audio !== audio) return;
            stop(audio, "ended");
            setPosition(audio.currentTime);
          }}
          onError={event => {
            const error = event.currentTarget.error;
            fail(value, { kind: "media", detail: error ? error.message || error.code.toLocaleString(i18n.language) : "" });
          }} />
      ))}
      <div className="flex flex-wrap gap-2">
        {sides.map(value => (
          <button type="button" key={value} disabled={unavailable(value)} aria-pressed={side === value}
            onClick={() => select(value)}
            className={`${focus} min-h-11 min-w-0 flex-1 basis-40 rounded-lg border border-[var(--color-border)] px-3 py-2 font-medium hover:border-[var(--color-accent)] aria-pressed:border-[var(--color-accent)] aria-pressed:bg-[var(--color-surface-2)] aria-pressed:text-[var(--color-accent)] disabled:opacity-50`}>
            {labels[value]}
          </button>
        ))}
      </div>
      <div className="flex flex-wrap items-center gap-x-3">
        <button type="button" onClick={toggle} disabled={unavailable(side)}
          {...named(active ? t("transport.pause") : t("voxPlayer.play"))}
          className={`${focus} grid size-11 shrink-0 place-items-center rounded-full bg-[var(--color-accent)] text-[var(--color-on-accent)] disabled:opacity-40`}>
          {active ? <Pause size={17} /> : <Play size={17} />}
        </button>
        <span role="status" className="font-medium">{status}</span>
        <span className="mono tabnum text-[12px] text-[var(--color-muted)]">
          {duration === null ? time : t("voxPlayer.time", { time, duration: seconds.format(duration) })}
        </span>
      </div>
      <input type="range" min={0} max={duration ?? 0} step={0.01} value={position}
        disabled={duration === null || unavailable(side)} aria-label={t("voxPlayer.position")} aria-valuetext={time}
        onChange={event => move(side, event.currentTarget.valueAsNumber, duration, active)}
        className={`${focus} block h-10 w-full min-w-0 accent-[var(--color-accent)]`} />
      <label className="flex items-center gap-2 tabnum text-[12px] text-[var(--color-muted)]">
        {volume === 0 ? <VolumeX size={16} /> : <Volume2 size={16} />}
        <input type="range" min={0} max={1} step={0.01} value={volume} aria-label={t("voxPlayer.volume")} aria-valuetext={level}
          onChange={event => setVolume(event.currentTarget.valueAsNumber)}
          className={`${focus} h-10 min-w-0 flex-1 accent-[var(--color-accent)]`} />
        {level}
      </label>
      {sides.map(value => {
        const failure = failures[value];
        if (!failure) return null;
        return (
          <p key={value} role="alert" className="text-[var(--color-warn)]">
            {labels[value]} — {failure.kind === "duration" ? t("voxPlayer.badDuration") :
              failure.kind === "media" ? t("voxPlayer.loadError") : t("voxPlayer.playError")}
            {failure.kind !== "duration" && failure.detail && <span> {failure.detail}</span>}
          </p>
        );
      })}
    </section>
  );
}
