import { memo, useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { FileAudio, FolderOpen, Minus, Music, Play, Plus, SlidersHorizontal, Trash2, Volume2, VolumeX, X } from "lucide-react";
import { activeTake, FLAT_MIX, MIX_GAIN_DB, speechApi, type Mix, type SpeechProject, type TimelineBlock, type Track, type TrackClip } from "../../lib/speech";
import { errorText } from "../../lib/voices";
import { named } from "../../lib/a11y";
import Hint, { Tip } from "../Hint";
import { pageZoom } from "../../lib/uiScale";
import { tabInDialog } from "../../lib/dialogFocus";
import DirectorReviewPanel from "./DirectorReviewPanel";

export type OverlapChoice = "cut" | "join" | "keep";
/** What the track editor changed on a clip: the part of the take kept, its gain and fades, or where it sounds — the
 * pause after the block before it (`prev`), or with cue times a shift of its cue. */
export type Montage = { cut?: [number, number] | null; mix?: Mix; pause?: { prev: string; ms: number }; shift?: number };

const MAX_WIDTH = 1_000_000;
const RULER_MARGIN = 40;
const LANE = 28;
const LANE_EDIT = 60;
const RULER = 16;
/** Edges of a clip stick to the end of the reply before within this many seconds (Dub Studio's timeline). */
const SNAP = 0.15;
const MIN_CLIP = 0.1;
/** The pause after a block the project takes, ms (`speech_project` validates it). */
const PAUSE_MS = [-2000, 10_000] as const;
/** Dragging the gain line moves it a decibel every this many pixels, whatever the clip's height. */
const PX_PER_DB = 3;
/** Where the gain line sits in a clip `height` px high: 0 dB in the middle, following the pointer, held inside the clip. */
const lineY = (gain: number, height: number) => Math.max(6, Math.min(94, 50 - (gain * PX_PER_DB * 100) / height));
const [GAIN_MIN, GAIN_MAX] = MIX_GAIN_DB;
const round = (x: number, step: number) => Number((Math.round(x / step) * step).toFixed(3));

/** A clip on the scale: a block's take, or with `track` a sound of the book's track (`file` in the project's media). */
type Row = TimelineBlock & { track?: string; file?: string; label?: string; mediaId?: string };
/** What the editor changed on a clip of a book's track. */
export type ClipChange = { start?: number; cut?: [number, number] | null; mix?: Mix };
const trackLane = (id: string) => `\u0000track:${id}`;
const TRACK_TINT = "var(--color-accent-2)";
const clock = (s: number) => `${Math.floor(s / 60)}:${String(Math.floor(s % 60)).padStart(2, "0")}`;

function MusicButton({ onMusic }: { onMusic: () => void }) {
  const { t } = useTranslation();
  const [launch, setLaunch] = useState(0);
  const launcher = useRef<HTMLButtonElement>(null);
  const restoring = useRef(false);
  const suppressHover = useRef(false);
  const title = t("tracks.musicTitle");
  useLayoutEffect(() => {
    if (!launch) return;
    // MusicDialog is a sibling mounted in the same commit, without a dialog ref on its Escape layer.
    const dialog = Array.from(document.querySelectorAll<HTMLElement>('[role="dialog"][aria-modal="true"]'))
      .find(element => element.getAttribute("aria-label") === title);
    if (!dialog) return;
    tabInDialog(dialog, false);
    const cycle = (event: KeyboardEvent) => {
      if (event.key !== "Tab" || event.altKey || event.ctrlKey || event.metaKey || event.defaultPrevented) return;
      if (!dialog.isConnected || (event.target !== document.body && !dialog.contains(event.target as Node))) return;
      event.preventDefault();
      tabInDialog(dialog, event.shiftKey);
    };
    document.addEventListener("keydown", cycle, true);
    function resumeHover(event: MouseEvent) {
      if (!suppressHover.current) return;
      suppressHover.current = false;
      if (launcher.current?.contains(event.target as Node)) {
        launcher.current.dispatchEvent(new MouseEvent("mouseover", { bubbles: true }));
      }
    }
    const observer = new MutationObserver(() => {
      if (dialog.isConnected) return;
      observer.disconnect();
      document.removeEventListener("keydown", cycle, true);
      // Uncovering the launcher can generate a boundary event without any pointer movement.
      document.addEventListener("mousemove", resumeHover, { once: true, capture: true });
      restoring.current = true;
      launcher.current?.focus({ preventScroll: true });
      restoring.current = false;
    });
    observer.observe(dialog.parentElement!, { childList: true });
    return () => {
      observer.disconnect();
      document.removeEventListener("keydown", cycle, true);
      document.removeEventListener("mousemove", resumeHover, true);
    };
  }, [launch, title]);
  return (
    <span className="inline-flex" onMouseEnter={event => { if (suppressHover.current) event.stopPropagation(); }}>
      <Tip key={launch} text={t("tracks.musicHint")}>
        <button ref={launcher} type="button" aria-haspopup="dialog"
          onFocus={event => {
            if (restoring.current) event.stopPropagation();
            else suppressHover.current = false;
          }}
          onClick={() => { suppressHover.current = true; setLaunch(value => value + 1); onMusic(); }}
          className="inline-flex items-center gap-1 px-2 py-1 rounded-md border border-[var(--color-border)] text-[11px] text-[var(--color-muted)] hover:text-[var(--color-text)] focus-visible:outline focus-visible:outline-[var(--color-accent)]">
          <Music size={12} />{t("tracks.music")}
        </button>
      </Tip>
    </span>
  );
}

function Ruler({ scroller, viewport, pps, total }: {
  scroller: React.RefObject<HTMLDivElement | null>; viewport: number; pps: number; total: number;
}) {
  const [scroll, setScroll] = useState(0);
  useEffect(() => {
    const element = scroller.current;
    if (!element) return;
    const update = () => setScroll(element.scrollLeft);
    update();
    element.addEventListener("scroll", update);
    return () => element.removeEventListener("scroll", update);
  }, [scroller, viewport, total, pps]);
  const ticks = [1, 2, 5, 10, 30, 60, 120, 300, 600, 1800].find(step => step * pps >= 60)
    ?? Math.ceil(60 / pps / 3600) * 3600;
  const first = Math.max(0, Math.floor(scroll / (ticks * pps)) - 1);
  const last = Math.min(Math.floor(total / ticks), Math.ceil((scroll + viewport) / (ticks * pps)) + 1);
  return Array.from({ length: last - first + 1 }, (_, index) => {
    const seconds = (first + index) * ticks;
    return <span key={seconds} className="absolute top-0 text-[9px] tabnum text-[var(--color-muted)] border-l border-[var(--color-border)] pl-0.5 h-full"
      style={{ left: seconds * pps }}>{clock(seconds)}</span>;
  });
}

type Wave = Awaited<ReturnType<typeof speechApi.takePeaks>>;
const Waveform = memo(function Waveform({ wave, start, end, width, gain, tint }: {
  wave: Wave; start: number; end: number; width: number; gain: number; tint: string;
}) {
  const first = Math.floor(start * wave.per_second);
  const count = Math.ceil(end * wave.per_second) - first;
  const stride = Math.max(1, Math.ceil(count / Math.min(2048, Math.ceil(width))));
  const scale = 10 ** (gain / 20);
  const bars = [];
  for (let i = 0; i < count && first + i < wave.peaks.length; i += stride) {
    const limit = Math.min(i + stride, count, wave.peaks.length - first);
    let peak = 0;
    for (let j = i; j < limit; j++) peak = Math.max(peak, wave.peaks[first + j]);
    const h = Math.min(1, peak * scale);
    bars.push(<rect key={i} x={i} y={1 - h} width={0.8 * (limit - i)} height={Math.max(0.02, 2 * h)} fill={tint} opacity={0.75} />);
  }
  return <svg aria-hidden className="absolute inset-0 w-full h-full pointer-events-none" viewBox={`0 0 ${Math.max(1, count)} 2`} preserveAspectRatio="none">{bars}</svg>;
});
type PeakResult = { wave: Wave; error?: never } | { error: string; wave?: never };
const mediaId = (clip: TrackClip) => JSON.stringify([clip.file, clip.source]);

type SavedSources = {
  pid: string; refresh: unknown; revision: number;
  takes: Map<string, { file: string; version: string }>;
  media: Map<string, { cuts: Map<string, string>; revision: number }>;
};
function savedSources(pid: string, refresh: unknown, tracks: Track[], previous?: SavedSources): SavedSources {
  const takes: SavedSources["takes"] = new Map();
  if (refresh && typeof refresh === "object" && "kind" in refresh && refresh.kind === "speech") {
    for (const chapter of (refresh as SpeechProject).chapters) {
      for (const block of chapter.blocks) {
        const take = activeTake(block);
        if (take?.key && take.created != null) {
          const version = JSON.stringify([take.n, take.key, take.created, take.source]);
          takes.set(block.id, { file: take.file, version });
        }
      }
    }
  }
  // Media has no content revision. Only a changed trim on the same clip identifies a visual edit.
  const media: SavedSources["media"] = new Map();
  const revision = previous ? previous.revision + 1 : 0;
  for (const track of tracks) {
    for (const clip of track.clips) {
      const id = mediaId(clip);
      const entry = media.get(id) ?? { cuts: new Map<string, string>(), revision };
      const old = previous?.pid === pid ? previous.media.get(id) : undefined;
      const oldCut = old?.cuts.get(clip.id);
      const cut = JSON.stringify(clip.cut);
      if (old && oldCut !== undefined && oldCut !== cut) entry.revision = old.revision;
      entry.cuts.set(clip.id, cut);
      media.set(id, entry);
    }
  }
  return { pid, refresh, revision, takes, media };
}

type Drag = { block: string; kind: "move" | "left" | "right" | "fin" | "fout" | "gain"; x0: number; y0: number; moved: boolean; from: Live };
type Live = { start: number; cut: [number, number]; mix: Mix };

/** The project on one time scale, as the export lays it out: a lane per speaker, takes as bars (an estimate while a block
 * is not voiced), an interruption striped where it covers the previous reply, with the choice to cut that reply off, join
 * the two back to back or keep both. «Montage» turns it into a track editor: the clip's waveform, its edges trimmed, its
 * fades and gain dragged, the clip moved along the time, everything kept in the project and the take left as it is. */
export default function ProjectTimeline({ pid, speakers, tintOf, textOf, refresh, cueTimed, tracks, onChoose, onJump, onMontage, onPlay, onTrackClip, onTrack, onAddFiles, onMusic, onPlayMedia, onClose }: {
  pid: string;
  /** A block's text, shown inside its clip as far as it fits. */
  textOf: (block: string) => string;
  speakers: string[];
  tintOf: (speaker: string) => string;
  /** Changes when the saved project changes; `undefined` while a save is on its way. */
  refresh: unknown;
  /** Blocks sound at their cue times (a project from subtitles) rather than one after another. */
  cueTimed: boolean;
  /** `previous` is the block the interruption covers: joining zeroes its pause after. */
  onChoose: (block: string, previous: string, choice: OverlapChoice) => void;
  onJump: (block: string) => void;
  onMontage: (block: string, change: Montage) => void;
  onPlay: (block: string) => void;
  /** The book's or the play's own tracks, under the voices. */
  tracks: Track[];
  onTrackClip: (track: string, clip: string, change: ClipChange) => void;
  onTrack: (track: string, change: { gain_db?: number; muted?: boolean; remove?: boolean }) => void;
  /** Sound files onto a track, or a new one when `track` is null. */
  onAddFiles: (files: File[], track: string | null) => void;
  onMusic: () => void;
  onPlayMedia: (file: string, cut: [number, number]) => void;
  onClose: () => void;
}) {
  const { t, i18n } = useTranslation();
  const [saved, setSaved] = useState(() => savedSources(pid, refresh, tracks));
  const [layout, setLayout] = useState<{ saved: typeof saved; rows: TimelineBlock[] } | null>(null);
  const rows = layout?.saved.pid === pid ? layout.rows : null;
  const [error, setError] = useState<string | null>(null);
  const [manualPps, setManualPps] = useState<number | null>(null);
  const [viewport, setViewport] = useState(0);
  const anchor = useRef<{ seconds: number; x: number } | null>(null);
  const [open, setOpen] = useState<string | null>(null);
  const [editing, setEditing] = useState(false);
  const [reviewOpen, setReviewOpen] = useState(false);
  const [forecastDetails, setForecastDetails] = useState(false);
  const [markers, setMarkers] = useState<HTMLDivElement | null>(null);
  const [peaks, setPeaks] = useState(() => new Map<string, PeakResult>());
  const [drag, setDrag] = useState<Drag | null>(null);
  const [live, setLive] = useState<{ block: string; value: Live } | null>(null);
  const scroller = useRef<HTMLDivElement | null>(null);
  const filesInput = useRef<HTMLInputElement | null>(null);
  const folderInput = useRef<HTMLInputElement | null>(null);
  const [target, setTarget] = useState<string | null>(null);
  if (saved.pid !== pid || (refresh !== undefined && !Object.is(saved.refresh, refresh))) {
    setSaved(savedSources(pid, refresh, tracks, saved));
    setError(null);
    if (saved.pid !== pid) {
      setManualPps(null);
      setReviewOpen(false);
      setForecastDetails(false);
      setLayout(null);
      setLive(null);
      setDrag(null);
      setOpen(null);
      setPeaks(new Map());
    } else if ([...peaks.values()].some(result => result.error !== undefined)) {
      setPeaks(new Map([...peaks].filter(([, result]) => result.wave)));
    }
  }
  const trackRows = useMemo<Row[]>(() => tracks.flatMap((track) => track.clips.map((c) => {
    const [a, z] = c.cut ?? [0, c.duration];
    return { block: c.id, speaker: trackLane(track.id), start: c.start, end: c.start + (z - a), voiced: true, overlap: null, cut_previous: false, prev: null, take: null, take_secs: c.duration, cut: c.cut, mix: c.mix ?? FLAT_MIX, track: track.id, file: c.file, label: c.label, mediaId: mediaId(c) };
  })), [tracks]);
  const all = useMemo<Row[]>(() => [...(rows ?? []), ...trackRows], [rows, trackRows]);
  const pick = (folder: boolean, track: string | null) => { setTarget(track); (folder ? folderInput : filesInput).current?.click(); };
  const picked = (list: FileList | null) => {
    const files = [...(list ?? [])].filter((f) => f.type.startsWith("audio/") || /\.(wav|mp3|flac|ogg|opus|m4a|aac|wma|aiff?)$/i.test(f.name));
    if (files.length) onAddFiles(files, target);
  };
  useLayoutEffect(() => {
    if (saved.refresh === undefined) return;
    let alive = true;
    speechApi.timeline(saved.pid).then((r) => {
      if (!alive) return;
      setLayout({ saved, rows: r.blocks });
      setError(null);
      setLive(null);
    }, (e: unknown) => { if (alive) setError(errorText(e)); });
    return () => { alive = false; };
  }, [saved]);
  const sources = useMemo(() => {
    const byRow = new Map<Row, string>();
    const requests = new Map<string, { file: string; media: boolean }>();
    if (layout?.saved.pid === pid) {
      for (const row of all) {
        const file = row.track ? row.file : row.take;
        if (!row.voiced || !file) continue;
        const take = saved.takes.get(row.block);
        const version = row.mediaId ? saved.media.get(row.mediaId)?.revision : take?.file === file ? take.version : undefined;
        // A pending layout can keep a known source in flight, but must not request a superseded take.
        if (layout.saved !== saved && !row.track && version === undefined) continue;
        const key = JSON.stringify([pid, row.track ? "media" : "take", file, version ?? saved.revision, row.mediaId]);
        byRow.set(row, key);
        requests.set(key, { file, media: !!row.track });
      }
    }
    return { byRow, requests };
  }, [all, layout, saved, pid]);
  if (layout?.saved === saved && [...peaks.keys()].some(key => !sources.requests.has(key))) {
    setPeaks(new Map([...peaks].filter(([key]) => sources.requests.has(key))));
  }
  let pendingKey: string | undefined;
  let peakError: string | undefined;
  if (editing) {
    for (const key of sources.requests.keys()) {
      const result = peaks.get(key);
      if (!result) pendingKey ??= key;
      else peakError ??= result.error;
    }
  }
  const next = pendingKey;
  const source = next === undefined ? undefined : sources.requests.get(next);
  const file = source?.file;
  const media = source?.media;
  useLayoutEffect(() => {
    if (!next || !file) return;
    let alive = true;
    const finish = (result: PeakResult) => setPeaks(current => new Map(current).set(next, result));
    void (async () => {
      try {
        const wave = media ? await speechApi.mediaPeaks(pid, file) : await speechApi.takePeaks(pid, file);
        if (alive) finish({ wave });
      } catch (e) {
        if (alive) finish({ error: errorText(e) });
      }
    })();
    return () => { alive = false; };
  }, [next, pid, file, media]);
  const lanes = useMemo(() => {
    const seen = [...speakers];
    for (const r of rows ?? []) if (!seen.includes(r.speaker)) seen.push(r.speaker);
    return [...seen.filter((s) => rows?.some((r) => r.speaker === s)), ...tracks.map((tr) => trackLane(tr.id))];
  }, [rows, speakers, tracks]);
  const loaded = rows !== null;
  useLayoutEffect(() => {
    const element = scroller.current;
    if (!element) return;
    setViewport(element.clientWidth);
    const observer = new ResizeObserver(([entry]) => setViewport(entry.contentRect.width));
    observer.observe(element);
    return () => observer.disconnect();
  }, [loaded, pid]);
  const total = all.reduce((last, row) => Math.max(last, row.end), 0);
  const fit = viewport > RULER_MARGIN && total > 0 ? (viewport - RULER_MARGIN) / total : 16;
  const maximum = Math.min(MAX_WIDTH / Math.max(1, total), Math.max(256, fit * 8));
  const pps = Math.min(manualPps ?? fit, maximum);
  const lane = editing ? LANE_EDIT : LANE;
  const overlaps = (rows ?? []).filter((r) => r.overlap);
  const chosen = rows?.find((r) => r.block === open);
  const currentLayout = refresh !== undefined && Object.is(saved.refresh, refresh) && saved.pid === pid && layout?.saved === saved;
  const number = useMemo(() => new Intl.NumberFormat(i18n.resolvedLanguage, { maximumFractionDigits: 2 }).format, [i18n.resolvedLanguage]);
  const approximate = useMemo(() => new Intl.NumberFormat(i18n.resolvedLanguage, {
    maximumFractionDigits: 1, maximumSignificantDigits: 1, roundingPriority: "morePrecision",
  }).format, [i18n.resolvedLanguage]);

  const valueOf = (r: Row): Live => live?.block === r.block ? live.value : { start: r.start, cut: r.cut ?? [0, r.take_secs ?? r.end - r.start], mix: r.mix ?? FLAT_MIX };
  const clipLength = (r: Row, value: Live) => editing && r.voiced ? value.cut[1] - value.cut[0] : r.end - r.start;
  const recordings = currentLayout && rows ? rows.filter(row => row.voiced) : null;
  const commit = (r: Row, v: Live, kind: Drag["kind"]) => {
    if (r.track) {
      const whole = r.take_secs ?? v.cut[1];
      const cut: [number, number] = [round(v.cut[0], 0.01), round(v.cut[1], 0.01)];
      if (kind === "move") onTrackClip(r.track, r.block, { start: round(v.start, 0.01) });
      else if (kind === "left" || kind === "right") onTrackClip(r.track, r.block, { start: round(v.start, 0.01), cut: cut[0] <= 0.005 && cut[1] >= whole - 0.005 ? null : cut });
      else onTrackClip(r.track, r.block, { mix: v.mix });
      return;
    }
    if (kind === "move") {
      const shift = round(v.start - r.start, 0.01);
      if (Math.abs(shift) < 0.005) return;
      if (cueTimed) { onMontage(r.block, { shift }); return; }
      const before = rows?.find((x) => x.block === r.prev);
      if (!before) return;
      onMontage(r.block, { pause: { prev: before.block, ms: Math.max(PAUSE_MS[0], Math.min(PAUSE_MS[1], Math.round((v.start - before.end) * 1000))) } });
      return;
    }
    if (kind === "left" || kind === "right") {
      const whole = r.take_secs ?? v.cut[1];
      const cut: [number, number] = [round(v.cut[0], 0.01), round(v.cut[1], 0.01)];
      onMontage(r.block, { cut: cut[0] <= 0.005 && cut[1] >= whole - 0.005 ? null : cut });
      return;
    }
    const was = r.mix ?? FLAT_MIX;
    if (v.mix.gain_db !== was.gain_db || v.mix.fade_in !== was.fade_in || v.mix.fade_out !== was.fade_out) onMontage(r.block, { mix: v.mix });
  };
  const change = (r: Row, kind: Drag["kind"], dx: number, dy: number, from: Live): Live => {
    const dt = dx / pps;
    const [a, z] = from.cut;
    const length = z - a;
    const whole = r.take_secs ?? z;
    const mix = from.mix;
    switch (kind) {
      case "move": {
        let start = Math.max(0, from.start + dt);
        const before = rows?.find((x) => x.block === r.prev);
        if (before && Math.abs(start - before.end) < SNAP) start = before.end;
        return { ...from, start };
      }
      case "left": {
        const na = Math.min(z - MIN_CLIP, Math.max(0, a + dt));
        return { ...from, cut: [na, z], start: r.track ? from.start + (na - a) : from.start, mix: { ...mix, fade_in: Math.min(mix.fade_in, z - na), fade_out: Math.min(mix.fade_out, z - na) } };
      }
      case "right": {
        const nz = Math.max(a + MIN_CLIP, Math.min(whole, z + dt));
        return { ...from, cut: [a, nz], mix: { ...mix, fade_in: Math.min(mix.fade_in, nz - a), fade_out: Math.min(mix.fade_out, nz - a) } };
      }
      case "fin": return { ...from, mix: { ...mix, fade_in: round(Math.max(0, Math.min(length - mix.fade_out, mix.fade_in + dt)), 0.01) } };
      case "fout": return { ...from, mix: { ...mix, fade_out: round(Math.max(0, Math.min(length - mix.fade_in, mix.fade_out - dt)), 0.01) } };
      case "gain": return { ...from, mix: { ...mix, gain_db: round(Math.max(GAIN_MIN, Math.min(GAIN_MAX, mix.gain_db - dy / PX_PER_DB)), 0.5) } };
    }
  };
  const begin = (e: React.PointerEvent, r: Row, kind: Drag["kind"]) => {
    if (e.button !== 0) return;
    e.stopPropagation();
    (e.currentTarget as HTMLElement).setPointerCapture(e.pointerId);
    const from = valueOf(r);
    setDrag({ block: r.block, kind, x0: e.clientX, y0: e.clientY, moved: false, from });
    setLive({ block: r.block, value: from });
  };
  const move = (e: React.PointerEvent, r: Row) => {
    if (!drag || drag.block !== r.block) return;
    const dx = (e.clientX - drag.x0) / pageZoom();
    const dy = (e.clientY - drag.y0) / pageZoom();
    if (!drag.moved && Math.abs(dx) < 3 && Math.abs(dy) < 3) return;
    if (!drag.moved) setDrag({ ...drag, moved: true });
    setLive({ block: r.block, value: change(r, drag.kind, dx, dy, drag.from) });
  };
  const end = (e: React.PointerEvent, r: Row) => {
    if (!drag || drag.block !== r.block) return;
    (e.currentTarget as HTMLElement).releasePointerCapture(e.pointerId);
    const kind = drag.kind;
    setDrag(null);
    if (!drag.moved) { setLive(null); if (kind === "move" && !r.track) onJump(r.block); return; }
    if (live) commit(r, live.value, kind);
  };
  const nudge = (e: React.KeyboardEvent, r: Row, kind: Drag["kind"]) => {
    const step = kind === "gain" ? { ArrowUp: 1, ArrowDown: -1 }[e.key as "ArrowUp" | "ArrowDown"] : { ArrowLeft: -1, ArrowRight: 1 }[e.key as "ArrowLeft" | "ArrowRight"];
    if (step === undefined) return;
    e.preventDefault();
    e.stopPropagation();
    const from = valueOf(r);
    const next = kind === "gain"
      ? { ...from, mix: { ...from.mix, gain_db: Math.max(GAIN_MIN, Math.min(GAIN_MAX, from.mix.gain_db + step * 0.5)) } }
      : change(r, kind, step * 0.05 * pps, 0, from);
    setLive({ block: r.block, value: next });
    commit(r, next, kind);
  };
  const reset = (r: Row, kind: "fin" | "fout" | "gain" | "trim") => {
    const v = valueOf(r);
    if (kind === "trim") {
      if (r.track) onTrackClip(r.track, r.block, { start: round(v.start - v.cut[0], 0.01), cut: null });
      else onMontage(r.block, { cut: null });
      return;
    }
    const mix = { ...v.mix, ...(kind === "fin" ? { fade_in: 0 } : kind === "fout" ? { fade_out: 0 } : { gain_db: 0 }) };
    setLive({ block: r.block, value: { ...v, mix } });
    if (r.track) onTrackClip(r.track, r.block, { mix });
    else onMontage(r.block, { mix });
  };
  const zoom = useCallback((inward: boolean, x = viewport / 2) => {
    const element = scroller.current;
    if (!element || !total || (!inward && pps <= fit)) return;
    const next = inward ? Math.min(maximum, pps * 2) : Math.max(fit, pps / 2);
    if (next === pps) return;
    anchor.current = { seconds: (element.scrollLeft + x) / pps, x };
    setManualPps(next === fit ? null : next);
  }, [viewport, total, pps, fit, maximum]);
  useLayoutEffect(() => {
    const element = scroller.current;
    if (!element) return;
    if (manualPps === null) element.scrollLeft = 0;
    else if (anchor.current) element.scrollLeft = Math.max(0, anchor.current.seconds * pps - anchor.current.x);
    anchor.current = null;
  }, [manualPps, pps, loaded, pid]);
  useLayoutEffect(() => {
    const element = scroller.current;
    if (!element) return;
    const wheel = (event: WheelEvent) => {
      if (!(event.ctrlKey || event.metaKey) || !event.deltaY) return;
      event.preventDefault();
      zoom(event.deltaY < 0, (event.clientX - element.getBoundingClientRect().left) / pageZoom());
    };
    element.addEventListener("wheel", wheel, { passive: false });
    return () => element.removeEventListener("wheel", wheel);
  }, [zoom, loaded]);
  const readout = drag?.moved && live ? (() => {
    const v = live.value;
    switch (drag.kind) {
      case "fin": return t("timeline.fadeIn", { secs: v.mix.fade_in.toFixed(2) });
      case "fout": return t("timeline.fadeOut", { secs: v.mix.fade_out.toFixed(2) });
      case "gain": return t("timeline.gain", { db: `${v.mix.gain_db > 0 ? "+" : ""}${v.mix.gain_db.toFixed(1)}` });
      case "left": case "right": return t("timeline.length", { secs: (v.cut[1] - v.cut[0]).toFixed(2) });
      case "move": return clock(v.start) + `.${String(Math.round((v.start % 1) * 100)).padStart(2, "0")}`;
    }
  })() : null;

  return (
    <section aria-label={t("timeline.title")} className="border-b border-[var(--color-border)] bg-[var(--color-surface)]/60 px-5 py-2 space-y-1.5">
      <div className="flex flex-wrap items-center gap-2 text-[12px]">
        <span className="font-semibold">{t("timeline.title")}</span>
        <span className="text-[11px] text-[var(--color-muted)] tabnum">{clock(total)}{overlaps.length ? ` · ${t("timeline.overlaps", { n: overlaps.length })}` : ""}</span>
        {readout && <span className="text-[11px] tabnum text-[var(--color-accent)]">{readout}</span>}
        <div className="ml-auto flex flex-wrap items-center gap-1">
          <button aria-expanded={reviewOpen} onClick={() => setReviewOpen(!reviewOpen)}
            className="rounded-md border border-[var(--color-border)] px-2 py-1 text-[11px]">
            {t("directorReviewUi.open")}
          </button>
          {editing && (
            <>
              <Tip text={t("tracks.addFilesHint")}><button onClick={() => pick(false, null)} className="inline-flex items-center gap-1 px-2 py-1 rounded-md border border-[var(--color-border)] text-[11px] text-[var(--color-muted)] hover:text-[var(--color-text)]"><FileAudio size={12} />{t("tracks.addFiles")}</button></Tip>
              <Tip text={t("tracks.addFolderHint")}><button onClick={() => pick(true, null)} className="inline-flex items-center gap-1 px-2 py-1 rounded-md border border-[var(--color-border)] text-[11px] text-[var(--color-muted)] hover:text-[var(--color-text)]"><FolderOpen size={12} />{t("tracks.addFolder")}</button></Tip>
              <MusicButton onMusic={onMusic} />
              <input ref={filesInput} type="file" multiple accept="audio/*" hidden onChange={(e) => { picked(e.target.files); e.target.value = ""; }} />
              <input ref={folderInput} type="file" multiple hidden {...{ webkitdirectory: "" }} onChange={(e) => { picked(e.target.files); e.target.value = ""; }} />
            </>
          )}
          <Tip text={t("timeline.montageHint")}><button onClick={() => {
            if (editing) setPeaks(current => new Map([...current].filter(([, result]) => result.wave)));
            setEditing((on) => !on);
          }} aria-pressed={editing}
            className={`inline-flex items-center gap-1 px-2 py-1 rounded-md border text-[11px] ${editing ? "border-[var(--color-accent)] text-[var(--color-accent)]" : "border-[var(--color-border)] text-[var(--color-muted)] hover:text-[var(--color-text)]"}`}>
            <SlidersHorizontal size={12} />{t("timeline.montage")}
          </button></Tip>
          {editing && <Hint text={t("timeline.montageHelp")} />}
          <button onClick={() => setManualPps(null)} aria-pressed={manualPps === null}
            className="rounded-md border border-[var(--color-border)] px-2 py-1 text-[11px] aria-pressed:text-[var(--color-accent)]">{t("uxtimeline.fit")}</button>
          <button onClick={() => zoom(false)} disabled={!total || pps <= fit} className="p-1 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-30" {...named(t("timeline.zoomOut"))}><Minus size={13} /></button>
          <button onClick={() => zoom(true)} disabled={!total || pps >= maximum} className="p-1 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-30" {...named(t("timeline.zoomIn"))}><Plus size={13} /></button>
          <button onClick={onClose} className="p-1 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(t("a11y.close"))}><X size={13} /></button>
        </div>
      </div>
      {error && <p role="alert" className="text-[12px] text-[var(--color-warn)]">{error}</p>}
      {reviewOpen && <DirectorReviewPanel key={pid} pid={pid} refresh={refresh} textOf={textOf}
        onJump={onJump} onClose={() => setReviewOpen(false)} markers={markers} pps={pps} />}
      {peakError && <p role="alert" className="text-[12px] text-[var(--color-warn)]">{peakError}</p>}
      {currentLayout && rows?.some(r => !r.voiced && r.forecast) && (
        <>
        <button type="button" aria-expanded={forecastDetails} onClick={() => setForecastDetails(!forecastDetails)}
          className="text-[11px] underline focus-visible:outline focus-visible:outline-[var(--color-accent)]">{t("r34timing.details")}</button>
        <div className="flex flex-wrap gap-2" aria-label={t("idea03.title")} role="group">
          {rows.filter(r => !r.voiced && r.forecast).map(r => {
            const forecast = r.forecast!;
            const excess = forecast.overflow && forecast.available !== undefined ? forecast.seconds - forecast.available : 0;
            return <button key={r.block} onClick={() => onJump(r.block)} className="max-w-full rounded border border-dashed border-[var(--color-border)] px-2 py-1 text-left text-[11px] hover:border-[var(--color-accent)] focus-visible:outline focus-visible:outline-[var(--color-accent)]">
              <span className={forecastDetails ? "block max-w-64 whitespace-pre-wrap wrap-anywhere" : "block max-w-64 truncate"}>{textOf(r.block)}</span>
              <strong>{t("r34timing.estimate", { seconds: approximate(forecast.seconds) })}</strong>
              {excess > 0 && <span className="ml-2 text-[var(--color-warn)]">{t("r34timing.over", { seconds: approximate(excess) })}</span>}
              <span hidden={!forecastDetails}>
                <span className="block">{t("idea03.forecast", { seconds: number(forecast.seconds), source: t(forecast.source === "voice" ? "idea03.voice" : "idea03.table"), samples: number(forecast.samples) })}</span>
                <span className="block">{forecast.available === undefined ? t("idea03.unknownWindow") : t("idea03.window", { seconds: number(forecast.available) })}{forecast.overflow === true ? ` · ${t("idea03.overflow")}` : ""}{forecast.spread === undefined ? "" : ` · ${t("idea03.spread", { seconds: number(forecast.spread) })}`}</span>
              </span>
            </button>;
          })}
        </div>
        </>
      )}
      {!!recordings?.length && (
        <div className="flex flex-wrap gap-2 max-h-24 overflow-y-auto p-0.5">
          {recordings.map(row => (
            <button key={row.block} type="button" onClick={() => onJump(row.block)}
              className="inline-flex max-w-full items-center gap-2 rounded border border-[var(--color-border)] px-2 py-1 text-[11px] hover:border-[var(--color-accent)] focus-visible:outline focus-visible:outline-[var(--color-accent)]">
              <span className="max-w-48 truncate">{textOf(row.block)}</span>
              <strong className="shrink-0 tabnum">{t("r34timing.duration", { seconds: number(clipLength(row, valueOf(row))) })}</strong>
            </button>
          ))}
        </div>
      )}
      {rows && (
        <div className="flex">
          <div className={`shrink-0 ${editing ? "w-36" : "w-24"}`} style={{ paddingTop: RULER + (reviewOpen ? 20 : 0) }}>
            {lanes.map((s) => {
              const track = tracks.find((tr) => trackLane(tr.id) === s);
              if (!track) return <div key={s} style={{ height: lane, lineHeight: `${lane}px`, color: tintOf(s) }} className="text-[11px] font-semibold truncate pr-2" title={s}>{s}</div>;
              return (
                <div key={s} style={{ height: lane }} className={`pr-2 flex flex-col justify-center gap-0.5 ${track.muted ? "opacity-50" : ""}`}>
                  <span className="text-[11px] font-semibold truncate" style={{ color: TRACK_TINT }} title={track.name}>{track.name}</span>
                  {editing && (
                    <span className="flex items-center gap-1">
                      <button onClick={() => onTrack(track.id, { muted: !track.muted })} aria-pressed={track.muted} className="p-0.5 rounded text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(t(track.muted ? "tracks.unmute" : "tracks.mute"))}>{track.muted ? <VolumeX size={12} /> : <Volume2 size={12} />}</button>
                      <Tip text={t("tracks.gainHint")}><input type="number" value={track.gain_db} step={0.5} min={GAIN_MIN} max={GAIN_MAX} onChange={(e) => { const v = Number(e.target.value); if (Number.isFinite(v)) onTrack(track.id, { gain_db: Math.max(GAIN_MIN, Math.min(GAIN_MAX, v)) }); }}
                        className="w-12 bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded px-1 text-[10px] tabnum" aria-label={t("tracks.gain")} /></Tip>
                      <button onClick={() => pick(false, track.id)} className="p-0.5 rounded text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(t("tracks.addHere"))}><Plus size={12} /></button>
                      <button onClick={() => onTrack(track.id, { remove: true })} className="p-0.5 rounded text-[var(--color-muted)] hover:text-[var(--color-warn)]" {...named(t("tracks.remove"))}><Trash2 size={12} /></button>
                    </span>
                  )}
                </div>
              );
            })}
          </div>
          <div ref={scroller} className="relative flex-1 min-w-0 overflow-x-auto pb-1">
            {reviewOpen && <div ref={setMarkers} className="relative h-5" />}
            <div className="relative" style={{ width: total * pps + RULER_MARGIN, height: RULER + lanes.length * lane }}>
              <Ruler scroller={scroller} viewport={viewport} pps={pps} total={total} />
              {all.map((r) => {
                const top = RULER + lanes.indexOf(r.speaker) * lane + 4;
                const v = valueOf(r);
                const length = clipLength(r, v);
                const left = (editing ? v.start : r.start) * pps;
                const width = Math.max(2, length * pps);
                const height = lane - 8;
                const tint = r.track ? TRACK_TINT : tintOf(r.speaker);
                const key = sources.byRow.get(r);
                const wave = key && layout?.saved === saved ? peaks.get(key)?.wave : undefined;
                const owner = r.track ? tracks.find((tr) => tr.id === r.track) : undefined;
                const who = owner ? owner.name : r.speaker;
                const duration = r.voiced && (r.track || currentLayout) ? t("r34timing.duration", { seconds: number(length) })
                  : currentLayout && r.forecast ? t("r34timing.estimate", { seconds: approximate(r.forecast.seconds) }) : "";
                const label = r.track ? r.label : textOf(r.block);
                const caption = r.track ? `${label} · ${duration}` : duration ? `${duration} · ${label}` : label;
                const identity = r.track ? `${who} · ${label}` : who;
                return (
                  <div key={r.block}>
                    {editing && r.voiced ? (
                      <div role="group" aria-label={`${t("timeline.block", { speaker: identity, at: clock(v.start) })}${duration ? ` · ${duration}` : ""}`}
                        onPointerDown={(e) => begin(e, r, "move")} onPointerMove={(e) => move(e, r)} onPointerUp={(e) => end(e, r)}
                        className={`absolute rounded-[4px] border overflow-hidden select-none touch-none ${owner?.muted ? "opacity-40" : ""} ${drag?.block === r.block && drag.kind === "move" ? "cursor-grabbing z-10" : "cursor-grab"}`}
                        style={{ left, width, top, height, borderColor: tint, background: `color-mix(in oklab, ${tint} 22%, transparent)` }}>
                        {wave && <Waveform wave={wave} start={v.cut[0]} end={v.cut[1]} width={width} gain={v.mix.gain_db} tint={tint} />}
                        <svg aria-hidden className="absolute inset-0 w-full h-full pointer-events-none" viewBox="0 0 1000 100" preserveAspectRatio="none">
                          {v.mix.fade_in > 0 && <path d={`M0 0 L${(v.mix.fade_in / length) * 1000} 0 L0 100 Z`} fill="var(--scrim)" />}
                          {v.mix.fade_out > 0 && <path d={`M${1000 - (v.mix.fade_out / length) * 1000} 0 L1000 0 L1000 100 Z`} fill="var(--scrim)" />}
                        </svg>
                        <span aria-hidden className="absolute left-2.5 right-2.5 top-2 text-[10px] leading-[14px] text-[var(--color-text)] truncate pointer-events-none">{caption}</span>
                        <button onPointerDown={(e) => e.stopPropagation()} onClick={(e) => { e.stopPropagation(); if (r.track && r.file) onPlayMedia(r.file, v.cut); else onPlay(r.block); }}
                          className="absolute left-2.5 bottom-1 p-0.5 rounded bg-[var(--color-accent)] text-[var(--color-on-accent)]" {...named(t("timeline.listen"))}><Play size={9} /></button>
                        <div onPointerDown={(e) => begin(e, r, "gain")} onPointerMove={(e) => move(e, r)} onPointerUp={(e) => end(e, r)}
                          onDoubleClick={(e) => { e.stopPropagation(); reset(r, "gain"); }} onKeyDown={(e) => nudge(e, r, "gain")}
                          role="slider" tabIndex={0} aria-label={t("timeline.gainHandle")} aria-valuemin={GAIN_MIN} aria-valuemax={GAIN_MAX} aria-valuenow={v.mix.gain_db} aria-valuetext={`${v.mix.gain_db} dB`}
                          title={t("timeline.gainHandleHint")} className="absolute left-3 right-3 h-[7px] -translate-y-1/2 cursor-ns-resize flex items-center focus-visible:outline focus-visible:outline-1 focus-visible:outline-[var(--color-accent)]"
                          style={{ top: `${lineY(v.mix.gain_db, height)}%` }}>
                          <span className="block w-full h-px" style={{ background: v.mix.gain_db === 0 ? "color-mix(in srgb,var(--color-text) 45%,transparent)" : "var(--color-accent)" }} />
                        </div>
                        {(["fin", "fout"] as const).map((k) => (
                          <button key={k} onPointerDown={(e) => begin(e, r, k)} onPointerMove={(e) => move(e, r)} onPointerUp={(e) => end(e, r)}
                            onDoubleClick={(e) => { e.stopPropagation(); reset(r, k); }} onKeyDown={(e) => nudge(e, r, k)}
                            className="absolute top-0 h-2.5 w-2.5 -translate-x-1/2 rounded-[2px] border border-[var(--color-bg)]/70 bg-[var(--color-text)] cursor-ew-resize touch-none"
                            style={{ left: `${k === "fin" ? (v.mix.fade_in / length) * 100 : 100 - (v.mix.fade_out / length) * 100}%` }}
                            title={t(k === "fin" ? "timeline.fadeInHandleHint" : "timeline.fadeOutHandleHint")} aria-label={t(k === "fin" ? "timeline.fadeInHandle" : "timeline.fadeOutHandle")} />
                        ))}
                        {(["left", "right"] as const).map((k) => (
                          <button key={k} onPointerDown={(e) => begin(e, r, k)} onPointerMove={(e) => move(e, r)} onPointerUp={(e) => end(e, r)}
                            onDoubleClick={(e) => { e.stopPropagation(); reset(r, "trim"); }} onKeyDown={(e) => nudge(e, r, k)}
                            className={`absolute top-3 bottom-0 w-1.5 cursor-col-resize bg-[var(--color-text)]/15 hover:bg-[var(--color-accent)] ${k === "left" ? "left-0" : "right-0"}`}
                            title={t("timeline.trimHint")} aria-label={t(k === "left" ? "timeline.trimStart" : "timeline.trimEnd")} />
                        ))}
                      </div>
                    ) : (
                      <button onClick={() => { if (!r.track) onJump(r.block); }} title={`${identity} · ${clock(r.start)}–${clock(r.end)}${r.voiced ? "" : ` · ${t("timeline.estimate")}`}`}
                        className={`absolute rounded-[4px] border ${r.voiced ? "" : "border-dashed"} ${owner?.muted ? "opacity-40" : ""} hover:brightness-125`}
                        style={{ left, width, top, height, borderColor: tint, background: r.voiced ? `color-mix(in oklab, ${tint} 35%, transparent)` : "transparent" }}
                        aria-label={`${t("timeline.block", { speaker: identity, at: clock(r.start) })}${duration ? ` · ${duration}` : ""}${r.voiced ? "" : ` · ${t("timeline.estimate")} · ${label}`}`}>
                        <span aria-hidden className="block px-1 text-[10px] leading-[20px] text-left text-[var(--color-text)] truncate pointer-events-none">{caption}</span>
                      </button>
                    )}
                    {r.overlap && !editing && (
                      <button onClick={() => setOpen(open === r.block ? null : r.block)} aria-expanded={open === r.block} aria-controls="timeline-overlap"
                          className={`absolute rounded-[4px] border z-10 ${open === r.block ? "border-[var(--color-text)]" : "border-[var(--color-warn)]"}`}
                          style={{ left: r.start * pps, width: Math.max(4, r.overlap.secs * pps), top: top - 2, height: lane - 4, background: "repeating-linear-gradient(135deg, color-mix(in oklab, var(--color-warn) 45%, transparent) 0 4px, transparent 4px 8px)" }}
                          aria-label={t("timeline.overlap", { secs: r.overlap.secs.toFixed(2) })} title={t("timeline.overlap", { secs: r.overlap.secs.toFixed(2) })} />
                    )}
                  </div>
                );
              })}
            </div>
          </div>
        </div>
      )}
      {chosen?.overlap && !editing && (
        <div id="timeline-overlap" role="group" aria-label={t("timeline.overlap", { secs: chosen.overlap.secs.toFixed(2) })} className="flex flex-wrap items-center gap-1.5 text-[12px]">
          <span className="text-[var(--color-warn)] tabnum">{t("timeline.overlap", { secs: chosen.overlap.secs.toFixed(2) })}</span>
          {(["cut", "join", "keep"] as const).map((c) => {
            const current = c === "cut" ? chosen.cut_previous : c === "keep" ? !chosen.cut_previous : false;
            return (
              <button key={c} onClick={() => { if (chosen.overlap) onChoose(chosen.block, chosen.overlap.with, c); setOpen(null); }} aria-pressed={current} title={t(`timeline.choiceHint_${c}`)}
                className={`px-2.5 py-1 rounded-md border text-[12px] ${current ? "border-[var(--color-accent)] text-[var(--color-accent)]" : "border-[var(--color-border)] hover:border-[var(--color-accent)]"}`}>
                {t(`timeline.choice_${c}`)}
              </button>
            );
          })}
        </div>
      )}
    </section>
  );
}
