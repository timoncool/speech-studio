import { useContext, useLayoutEffect, useMemo, useRef, useState, type MouseEvent } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { Flag, Play, Square, X } from "lucide-react";
import { named } from "../../lib/a11y";
import { ApiError, snapshotRev } from "../../lib/api";
import { ActingContext } from "../../lib/performance/editor";
import { pairChannel } from "../../lib/performance/transport";
import DirectorProsody from "./DirectorProsody";
import { validateReviewReport, type ReviewDecisionSignal } from "../../lib/directorAnnotations";
import { useEscapeLayer, LAYER_OPENED } from "../../lib/escape";
import { rememberDialogSource } from "../../lib/dialogFocus";
import { previews, review, type ActingChannel, type DirectorReport } from "../../lib/directorReview";
import { speechApi, type SpeechProject } from "../../lib/speech";
import DirectorReviewAnnotations from "./DirectorReviewAnnotations";
import DirectorChapterBaseline from "./DirectorChapterBaseline";
import DirectorCompare from "./DirectorCompare";
import DirectorPronunciation from "./DirectorPronunciation";

type Props = {
  pid: string; refresh: unknown; textOf: (id: string) => string; onJump: (id: string) => void;
  onClose: () => void; markers: HTMLDivElement | null; pps: number;
};
type Issue = "invalidThreshold" | "invalidSelection" | "requestFailed" | "playbackFailed" | "staleReport";
const button = "rounded border border-[var(--color-border)] px-2 py-1 hover:text-[var(--color-accent)] disabled:opacity-50";

function speechProjectOf(value: unknown): SpeechProject | null {
  return value && typeof value === "object" && "kind" in value && value.kind === "speech" && "chapters" in value
    ? value as SpeechProject : null;
}

export default function DirectorReviewPanel({ pid, refresh, textOf, onJump, onClose, markers, pps }: Props) {
  const { t, i18n } = useTranslation();
  const editor = useContext(ActingContext);
  useEscapeLayer(onClose, true, false);
  useLayoutEffect(rememberDialogSource, []);
  const [scope, setScope] = useState("book");
  const [chapter, setChapter] = useState("");
  const [ids, setIds] = useState<string[]>([]);
  const [threshold, setThreshold] = useState("20");
  const [project, setProject] = useState<SpeechProject | null>(null);
  const [report, setReport] = useState<DirectorReport | null>(null);
  const [reviewSignals, setReviewSignals] = useState<ReviewDecisionSignal[]>([]);
  const [urls, setUrls] = useState(new Map<string, string | null>());
  const [issue, setIssue] = useState<Issue | null>(null);
  const [busy, setBusy] = useState(false);
  const generation = useRef(0);
  const audio = useRef<HTMLAudioElement | null>(null);
  const [playing, setPlaying] = useState<string | null>(null);
  const [position, setPosition] = useState({ time: 0, duration: 0 });
  const [session, setSession] = useState<{
    channel?: ActingChannel;
    project: SpeechProject; chapter: string; id: string; snapshot: string; mode: "pronunciation" | "blindComparison" | "prosody";
  } | null>(null);
  const dialog = useRef<HTMLDialogElement>(null);
  useEscapeLayer(() => setSession(null), !!session, true, dialog);
  useLayoutEffect(() => {
    if (session) dialog.current?.showModal();
  }, [session]);

  function stop() {
    const player = audio.current;
    audio.current = null;
    if (player) {
      player.onended = player.onerror = player.ontimeupdate = player.onloadedmetadata = null;
      player.pause();
      player.removeAttribute("src");
      player.load();
    }
    setPlaying(null);
    setPosition({ time: 0, duration: 0 });
  }

  function reset() {
    generation.current++;
    stop();
    setReport(null);
    setReviewSignals([]);
    setUrls(new Map());
    setIssue(null);
    setBusy(false);
  }

  useLayoutEffect(() => {
    window.addEventListener(LAYER_OPENED, stop);
    return () => {
      window.removeEventListener(LAYER_OPENED, stop);
      generation.current += 1;
      stop();
    };
  }, [pid, refresh]);

  const [source, setSource] = useState(refresh);
  if (!Object.is(source, refresh)) {
    const previous = speechProjectOf(source) || project;
    const incoming = speechProjectOf(refresh);
    setSource(refresh);
    if (session?.mode === "prosody") setSession(null);
    setProject(incoming || (refresh === undefined ? previous : null));
    setReport(null);
    setReviewSignals([]);
    setUrls(new Map());
    setBusy(false);
    setIssue("staleReport");
  }
  const saved = speechProjectOf(refresh) || project;
  const owners = useMemo(() => {
    const byBlock = new Map<string, string>();
    if (saved) for (const c of saved.chapters) {
      for (const b of c.blocks) if (b.active != null) byBlock.set(b.id, c.id);
    }
    return byBlock;
  }, [saved]);
  const selected = session?.project.chapters.find(c => c.id === session.chapter)?.blocks.find(b => b.id === session.id);

  function failed(error: unknown) {
    stop();
    setBusy(false);
    if (error instanceof ApiError && error.code === "snapshot_changed") {
      reset();
      setIssue("staleReport");
    } else {
      setIssue(error instanceof ApiError && error.code === "invalid_review" ? "invalidSelection" : "requestFailed");
    }
  }

  async function choose(value: string) {
    reset();
    setScope(value);
    if (value === "book" || saved) return;
    const current = generation.current;
    setBusy(true);
    try {
      const book = await speechApi.peek(pid);
      if (current !== generation.current) return;
      setProject(book);
      setBusy(false);
    } catch (error) {
      if (current === generation.current) failed(error);
    }
  }

  async function run() {
    reset();
    const percent = Number(threshold);
    if (!Number.isFinite(percent) || percent <= 0) return setIssue("invalidThreshold");
    if (scope !== "book" && !saved) return choose(scope);
    if ((scope === "chapter" && !chapter) || (scope === "ids" && !ids.length)) return setIssue("invalidSelection");
    const current = generation.current;
    setBusy(true);
    try {
      const result = await review(pid, scope === "chapter" ? { chapter } : scope === "ids" ? { ids } : {}, percent);
      if (current !== generation.current) return;
      const checked = validateReviewReport(result);
      setReport(result);
      setReviewSignals(checked.signals);
      setBusy(false);
    } catch (error) {
      if (current === generation.current) failed(error);
    }
  }

  async function more() {
    if (!report) return;
    const current = ++generation.current;
    setBusy(true);
    setIssue(null);
    try {
      const batch = await previews(pid, report, urls.size);
      if (current !== generation.current) return;
      setUrls(new Map([...urls, ...batch]));
      setBusy(false);
    } catch (error) {
      if (current === generation.current) failed(error);
    }
  }

  async function listen(id: string, url: string) {
    stop();
    setIssue(null);
    const player = new Audio(url);
    audio.current = player;
    setPlaying(id);
    player.onended = stop;
    player.onloadedmetadata = player.ontimeupdate = () => {
      if (Number.isFinite(player.duration)) setPosition({ time: player.currentTime, duration: player.duration });
    };
    player.onerror = async () => {
      stop();
      setIssue("playbackFailed");
      // MediaError hides the HTTP status of a revoked preview.
      const current = generation.current;
      try {
        const response = await fetch(url, { headers: { Range: "bytes=0-0" } });
        if (current === generation.current && response.status === 409) failed(new ApiError("snapshot_changed", ""));
      } catch {
        if (current === generation.current) setIssue("requestFailed");
      }
    };
    try {
      await player.play();
    } catch {
      if (audio.current === player) {
        stop();
        setIssue("playbackFailed");
      }
    }
  }

  const number = new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 2 });
  const seconds = new Intl.NumberFormat(i18n.language, { style: "unit", unit: "second", maximumFractionDigits: 3 });
  const signals = new Set(report?.signals.map(signal => signal.id));
  const joins = new Map(report?.joins.map(join => [join.left, join]));
  const label = (id: string) => textOf(id) || id;
  const remaining = report ? report.joins.length - urls.size : 0;
  const revision = editor && snapshotRev(saved);
  function channelFor(id: string) {
    const scope = editor?.scopes.get(id);
    if (editor?.pid === pid && editor.revision === report?.revision && refresh !== undefined
      && (revision === undefined || revision === editor.revision) && scope?.role && scope.source !== "off" && scope.audition)
      return pairChannel(pid, editor.revision, scope.audition);
  }
  const observation = session?.mode === "prosody" && report?.blocks.find(row => row.id === session.id)?.prosody;
  const channel = session?.channel;
  if (session?.mode === "prosody" && (!channel || channel !== channelFor(session.id))) setSession(null);

  function openSession({ currentTarget }: MouseEvent<HTMLButtonElement>) {
    const { name: mode, value: id } = currentTarget;
    const owner = owners.get(id);
    if (!saved || !report || !owner || (mode !== "pronunciation" && mode !== "blindComparison" && mode !== "prosody")) return;
    currentTarget.focus();
    stop();
    setSession({ project: saved, chapter: owner, id, snapshot: report.snapshot, mode,
      channel: mode === "prosody" ? channelFor(id) : undefined });
  }

  function playJoin({ currentTarget }: MouseEvent<HTMLButtonElement>) {
    const id = currentTarget.value;
    const url = urls.get(id);
    if (url) void listen(id, url);
  }

  return (
    <section aria-label={t("directorReviewUi.report")} className="space-y-1 text-[12px]">
      <div className="flex flex-wrap items-center gap-2">
        <strong>{t("directorReviewUi.report")}</strong>
        <select className={button} disabled={refresh === undefined} aria-label={t("directorReviewUi.selection")}
          value={scope} onChange={e => void choose(e.target.value)}>
          <option value="book">{t("directorReviewUi.wholeBook")}</option>
          <option value="chapter">{t("speech.chapter")}</option>
          <option value="ids">{t("directorReviewUi.selection")}</option>
        </select>
        {scope === "chapter" && saved && <select value={chapter} aria-label={t("speech.chapter")} className={button}
          onChange={e => { reset(); setChapter(e.target.value); }}>
          <option value="">{t("speech.chapter")}</option>
          {saved.chapters.map(c => <option key={c.id} value={c.id}>{c.title || c.id}</option>)}
        </select>}
        <label>{t("directorReviewUi.thresholdPercent")}
          <input type="number" step="any" className="ml-1 w-16 border rounded" value={threshold}
            onChange={e => { reset(); setThreshold(e.target.value); }} />
        </label>
        <button disabled={refresh === undefined} className={button} onClick={run}>
          {report || issue ? t("directorReviewUi.recalculate") : t("directorReviewUi.run")}
        </button>
        {busy && <span role="status">{t("directorReviewUi.loading")}</span>}
        <button className="ml-auto" {...named(t("a11y.close"))} onClick={onClose}><X size={14} /></button>
      </div>
      {scope === "ids" && saved && <div className="max-h-20 overflow-auto">
        {saved.chapters.flatMap(c => c.blocks.filter(b => !b.hidden).map(b =>
          <label key={b.id} className="block truncate"><input type="checkbox" checked={ids.includes(b.id)}
            onChange={e => { reset(); setIds(e.target.checked ? [...ids, b.id] : ids.filter(id => id !== b.id)); }} /> {label(b.id)}</label>
        ))}
      </div>}
      {issue && <p role="alert" className="text-[var(--color-warn)]">{t(`directorReviewUi.${issue}`)}</p>}
      {session && selected && selected.active != null && <dialog ref={dialog}
        aria-label={session.mode === "prosody" ? t("fk048.open") : t(`directorCompareUi.${session.mode}`)}
        className="m-auto w-[min(94vw,560px)] rounded-xl glass-panel p-4 text-[var(--color-text)]"
        onCancel={() => setSession(null)}>
        <button className="ml-auto block" {...named(t("a11y.close"))} onClick={() => setSession(null)}><X size={16} /></button>
        {session.mode === "prosody"
          ? channel && observation && "kind" in observation && <DirectorProsody key={observation.fingerprint} channel={channel} block={selected.id}
              observation={observation} snapshot={session.snapshot} label={label} onClose={() => setSession(null)} />
          : session.mode === "pronunciation"
          ? <DirectorPronunciation pid={pid} snapshot={session.snapshot} blockId={selected.id} take={selected.active} />
          : <DirectorCompare pid={pid} snapshot={session.snapshot} project={session.project} block={selected} chapter={session.chapter}
              reportRevision={report?.revision}
              onClose={() => setSession(null)} onChanged={() => { reset(); setIssue("staleReport"); }} />}
      </dialog>}
      {scope === "chapter" && saved?.chapters.filter(c => c.id === chapter).map(c =>
        <DirectorChapterBaseline key={c.id} pid={pid} chapter={c} refresh={refresh} onJump={onJump} />
      )}
      {saved && <DirectorReviewAnnotations pid={pid} project={saved} textOf={label}
        snapshot={report ? report.snapshot : null} revision={report ? report.revision : null} signals={reviewSignals} />}
      {report && <>
        <div className="flex items-center gap-2">
          {t("directorReviewUi.coverage", { checked: number.format(report.coverage.measured), total: number.format(report.coverage.selected) })}
          {remaining > 0 && <button className={button} disabled={busy} onClick={more}>
            {t("directorReviewUi.morePreviews", { remaining: number.format(remaining) })}
          </button>}
          {playing && <>
            <button {...named(t("transport.stop"))} onClick={stop}><Square size={14} /></button>
            <input type="range" aria-label={t("directorReviewUi.seekJoin")} min={0} max={position.duration}
              step="any" value={position.time} onChange={e => {
                if (audio.current) audio.current.currentTime = Math.min(position.duration, Math.max(0, e.target.valueAsNumber));
                setPosition({ ...position, time: e.target.valueAsNumber });
              }} />
          </>}
        </div>
        <div className="max-h-40 overflow-auto divide-y divide-[var(--color-border)]">
          {report.blocks.map(block => {
            if (block.status === "hidden") return null;
            const join = joins.get(block.id);
            const url = join && urls.get(join.join_id);
            const flagged = signals.has(block.id);
            const owner = owners.get(block.id);
            return <div key={block.id} className="flex items-center flex-wrap gap-2 py-1">
              {flagged && markers && block.start !== null && createPortal(
                <button className="absolute text-[var(--color-warn)]" style={{ left: block.start / report.coverage.sample_rate * pps }}
                  {...named(t("directorReviewUi.signalAt", { time: seconds.format(block.start / report.coverage.sample_rate) }))}
                  onClick={() => onJump(block.id)}><Flag size={16} /></button>, markers)}
              <button className="max-w-48 truncate text-[var(--color-accent)]" onClick={() => onJump(block.id)}
                {...named(t("directorReviewUi.jumpToBlock", { block: label(block.id) }))}>{label(block.id)}</button>
              {saved && owner && block.start !== null && (["pronunciation", "blindComparison"] as const).map(mode =>
                <button key={mode} className={button} name={mode} value={block.id} onClick={openSession}>
                  {t(`directorCompareUi.${mode}`)}
                </button>)}
              {owner && block.prosody && "kind" in block.prosody && block.prosody.kind === "observation"
                && block.prosody.start === block.start && block.prosody.end === block.end && channelFor(block.id) &&
                <button className={button} name="prosody" value={block.id} onClick={openSession}>{t("fk048.open")}</button>}
              {(!session || !editor || session.mode === "pronunciation") && (block.wpm === null || block.active_wpm === null
                ? t(block.reason === "no_timings" ? "directorReviewUi.noTimings" : block.reason === "too_few_words" ? "directorReviewUi.tooFewWords" : "directorReviewUi.noAudio")
                : <>
                  <span>{t("directorReviewUi.tempoWithPauses", { wpm: number.format(block.wpm) })}</span>
                  <span>{t("directorReviewUi.tempoWithoutLongPauses", { wpm: number.format(block.active_wpm) })}</span>
                  {(["previous", "next", "approved"] as const).map(kind => {
                    const comparison = block.comparisons[kind];
                    return <span key={kind} className={flagged ? "text-[var(--color-warn)]" : undefined}>
                      {kind === "previous" ? "← " : kind === "next" ? "→ " : ""}
                      {comparison.delta_pct === null ? t("directorReviewUi.noPeers") :
                        t(kind === "approved" ? "directorReviewUi.approvedDelta" : "directorReviewUi.neighborDelta", { percent: number.format(comparison.delta_pct) })}
                    </span>;
                  })}
                </>)}
              {join && (url === null || join.reason === "no_audio" ? t("directorReviewUi.noAudio") :
                <button className={button} disabled={!url} aria-pressed={playing === join.join_id}
                  {...named(t("directorReviewUi.listenJoin", { from: label(join.left), to: label(join.right) }))}
                  value={join.join_id} onClick={playJoin}><Play size={12} /></button>)}
            </div>;
          })}
        </div>
      </>}
    </section>
  );
}
