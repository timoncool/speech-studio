import { useEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Loader2, Pause, Play, Scissors } from "lucide-react";
import { named } from "../../lib/a11y";
import { byPerson, PERSON_ONLY } from "../../lib/person";

const BARS = 160;

type TrimProps = { url: string; busy: boolean; onListen?: () => void } & (
  | { file: File; canSave: boolean; onSave: (file: File) => void; limit?: never; initial?: never; onReset?: never; onApply?: never }
  | { file?: never; limit?: number; initial?: [number, number] | null; onApply: (start: number, end: number) => void; onReset?: () => void }
);

function waveClip(audio: AudioBuffer, start: number, end: number) {
  const first = Math.round(start * audio.sampleRate);
  const last = Math.min(audio.length, Math.round(end * audio.sampleRate));
  const channels = Array.from({ length: audio.numberOfChannels }, (_, i) => audio.getChannelData(i));
  const stride = channels.length * 2;
  const size = (last - first) * stride;
  const bytes = new Uint8Array(44 + size);
  const view = new DataView(bytes.buffer);
  bytes.set(new TextEncoder().encode("RIFF    WAVEfmt "));
  view.setUint32(4, size + 36, true);
  view.setUint32(16, 16, true);
  view.setUint16(20, 1, true);
  view.setUint16(22, channels.length, true);
  view.setUint32(24, audio.sampleRate, true);
  view.setUint32(28, audio.sampleRate * stride, true);
  view.setUint16(32, stride, true);
  view.setUint16(34, 16, true);
  bytes.set(new TextEncoder().encode("data"), 36);
  view.setUint32(40, size, true);
  let offset = 44;
  for (let i = first; i < last; i++) {
    for (const channel of channels) {
      view.setInt16(offset, Math.max(-32768, Math.min(32767, Math.round(channel[i] * 32768))), true);
      offset += 2;
    }
  }
  return new File([bytes], "sample.wav", { type: "audio/wav" });
}

/** A recording's waveform with a start and an end to keep: listen to the piece, then keep it. With `limit` the length
 * a reference should have is checked; `initial` is the piece kept before, `onReset` gives the whole recording back. */
export default function RefTrim(props: TrimProps) {
  const { url, limit, initial, busy, onReset, file } = props;
  const { t, i18n } = useTranslation();
  const seconds = (value: number) => value.toLocaleString(i18n.language, { minimumFractionDigits: 1, maximumFractionDigits: 1 });
  const decoded = useRef<AudioBuffer | null>(null);
  const [peaks, setPeaks] = useState<number[] | null>(null);
  const [duration, setDuration] = useState(0);
  const [range, setRange] = useState<[number, number]>([0, 0]);
  const [error, setError] = useState<string | null>(null);
  const [playing, setPlaying] = useState(false);
  const player = useRef<HTMLAudioElement | null>(null);
  const [from, to] = initial ?? [null, null];
  useEffect(() => {
    let alive = true;
    const ctx = new AudioContext();
    const bytes = file ? file.arrayBuffer() : fetch(url)
      .then((r) => { if (!r.ok) throw new Error(`${r.status} ${r.statusText}`); return r.arrayBuffer(); });
    bytes
      .then((bytes) => ctx.decodeAudioData(bytes))
      .then((audio) => {
        if (!alive) return;
        if (file) decoded.current = audio;
        const data = audio.getChannelData(0);
        const step = Math.max(1, Math.floor(data.length / BARS));
        const out: number[] = [];
        for (let i = 0; i < BARS; i++) {
          let top = 0;
          for (let k = i * step; k < Math.min(data.length, (i + 1) * step); k++) top = Math.max(top, Math.abs(data[k]));
          out.push(top);
        }
        const loudest = Math.max(...out, 1e-6);
        setPeaks(out.map((p) => p / loudest));
        setDuration(audio.duration);
        setRange(from != null && to != null ? [from, to] : [0, Math.min(audio.duration, limit ?? audio.duration)]);
      })
      .catch((e: unknown) => { if (alive) setError(e instanceof Error ? e.message : String(e)); })
      .finally(() => { void ctx.close(); });
    return () => { alive = false; decoded.current = null; player.current?.pause(); player.current = null; };
  }, [url, limit, from, to, file]);
  const [start, end] = range;
  const length = end - start;
  const stop = () => {
    player.current?.pause();
    player.current = null;
    setPlaying(false);
  };
  const listen = () => {
    stop();
    if (playing) return;
    props.onListen?.();
    const a = new Audio(url);
    player.current = a;
    a.currentTime = start;
    a.ontimeupdate = () => { if (player.current === a && a.currentTime >= end) stop(); };
    a.onended = () => { if (player.current === a) stop(); };
    setPlaying(true);
    a.play().catch((e: unknown) => {
      if (player.current !== a) return;
      stop();
      setError(e instanceof Error ? e.message : String(e));
    });
  };
  const bars = useMemo(() => peaks?.map((p, i) => {
    const at = (i / BARS) * duration;
    const inside = at >= start && at <= end;
    return <rect key={i} x={i * 3} y={20 - p * 18} width={2} height={Math.max(1, p * 36)} className={inside ? "fill-[var(--color-accent)]" : "fill-[var(--color-muted)] opacity-40"} />;
  }), [peaks, duration, start, end]);
  if (error) return <p role="alert" className="text-[11px] text-[var(--color-warn)]">{error}</p>;
  if (!peaks) return <Loader2 size={14} className="animate-spin text-[var(--color-muted)]" />;
  const field = "w-full accent-[var(--color-accent)]";
  return (
    <div className="space-y-1.5">
      <svg viewBox={`0 0 ${BARS * 3} 40`} preserveAspectRatio="none" className="w-full h-12 rounded-md bg-[var(--color-surface-2)]" aria-hidden>{bars}</svg>
      <label className="block text-[11px] text-[var(--color-muted)]">{t("voices.trimStart", { s: seconds(start) })}
        <input disabled={busy} type="range" min={0} max={duration} step={0.1} value={start} onChange={(e) => { stop(); setRange([Math.max(0, Math.min(Number(e.target.value), end - 0.5)), end]); }} className={field} />
      </label>
      <label className="block text-[11px] text-[var(--color-muted)]">{t("voices.trimEnd", { s: seconds(end) })}
        <input disabled={busy} type="range" min={0} max={duration} step={0.1} value={end} onChange={(e) => { stop(); setRange([start, Math.min(duration, Math.max(Number(e.target.value), start + 0.5))]); }} className={field} />
      </label>
      <div className="flex flex-wrap items-center gap-2">
        <button onClick={listen} className="p-1.5 rounded-md border border-[var(--color-border)] text-[var(--color-text)] hover:border-[var(--color-accent)]" {...named(playing ? t("voices.trimStop") : t("voices.trimListen"))}>{playing ? <Pause size={13} /> : <Play size={13} />}</button>
        {limit == null ? <span className="text-[11px] tabnum text-[var(--color-muted)]">{t("voices.trimLength", { s: seconds(length) })}</span> : (
          <span className={`text-[11px] tabnum ${length > limit || length < 3 ? "text-[var(--color-warn)]" : "text-[var(--color-muted)]"}`}>
            {t("voices.trimLength", { s: seconds(length) })}{length > limit ? ` · ${t("voices.trimTooLong", { s: limit })}` : length < 3 ? ` · ${t("voices.trimTooShort")}` : ""}
          </span>
        )}
        {onReset && initial && <button onClick={() => { player.current?.pause(); onReset(); }} disabled={busy} className="ml-auto px-2.5 py-1 rounded-md border border-[var(--color-border)] text-[11px] hover:border-[var(--color-accent)] disabled:opacity-40">{t("voices.trimReset")}</button>}
        {props.file ? <button {...PERSON_ONLY} disabled={busy || !props.canSave || length <= 0}
          className="ml-auto rounded-lg px-3 py-2 bg-[var(--color-accent)] text-[var(--color-on-accent)] disabled:opacity-40"
          onClick={event => {
            if (!byPerson(event) || !decoded.current) return;
            stop();
            props.onSave(start === 0 && end === duration ? props.file : waveClip(decoded.current, start, end));
          }}>{t("voices.save")}</button> :
        <button onClick={() => { stop(); props.onApply(start, end); }} disabled={busy || (start === 0 && end >= duration) || (initial != null && start === initial[0] && end === initial[1])}
          className={`${onReset && initial ? "" : "ml-auto "}inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[11px] font-semibold disabled:opacity-40`}>
          {busy ? <Loader2 size={12} className="animate-spin" /> : <Scissors size={12} />}{t("voices.trimApply")}
        </button>}
      </div>
    </div>
  );
}
