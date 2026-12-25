import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { BASE, api, ApiError, JobCancelledError, type VoiceEntry } from "../../lib/api";
import { comparisonPosition, comparisonStart, directorApi, type AcceptedTake, type CompareMode, type Comparison } from "../../lib/directorReview";
import { followJob } from "../../lib/followJob";
import { errorText, groupReferences, referenceLanguage, referenceLanguageName, voiceLabel } from "../../lib/voices";
import { useEngines } from "../../lib/engines";
import type { Block } from "../../lib/speech";
import Hint from "../Hint";
import DirectorPronunciation from "./DirectorPronunciation";
import { reviewButton } from "./directorReviewUi";

type CandidateResult = { candidate_take: number; approved_take: number | null; qc_error?: string | null };
type Side = Comparison["sides"][number];

function blindOrder(sides: Side[]): Side[] {
  const copy = [...sides];
  for (let i = copy.length - 1; i > 0; i--) {
    const j = Math.floor(Math.random() * (i + 1));
    [copy[i], copy[j]] = [copy[j], copy[i]];
  }
  return copy;
}

export default function DirectorCompare({ pid, block, previous, voices, language, engine, baselineChapter, flush, onClose, onAccepted, onRefresh }: {
  pid: string; block: Block; previous?: { block: string; take: number; text: string }; voices: VoiceEntry[]; language: string; engine: string; baselineChapter?: string; onClose: () => void;
  flush: () => Promise<void>; onAccepted: (take: AcceptedTake) => void; onRefresh: () => void;
}) {
  const { t, i18n } = useTranslation();
  const caps = useEngines()?.find(item => item.id === engine);
  const references = caps?.clone === "none" ? [] : voices.filter(item => item.card.kind !== "preset" &&
    (!caps?.ref_text_required || !!item.transcript?.trim()));
  const groups = groupReferences(references, language);
  const option = (item: VoiceEntry) => <option key={item.name} value={item.name}>
    {voiceLabel(item)} · {referenceLanguage(item.card.lang).toUpperCase() || t("speech.referenceLanguageUnknown")}
  </option>;
  const [mode, setMode] = useState<CompareMode>("line");
  const [candidate, setCandidate] = useState<number | null>(baselineChapter ? block.active ?? null : null);
  const [comparison, setComparison] = useState<Comparison | null>(null);
  const [sides, setSides] = useState<Side[]>([]);
  const [revealed, setRevealed] = useState(false);
  const [playing, setPlaying] = useState<number | null>(null);
  const [position, setPosition] = useState(0);
  const [busy, setBusy] = useState(false);
  const [job, setJob] = useState<string | null>(null);
  const [error, setError] = useState("");
  const [qcError, setQcError] = useState("");
  const [voice, setVoice] = useState("");
  const [rate, setRate] = useState(1);
  const audio = useRef<HTMLAudioElement | null>(null);
  const lastSide = useRef<Side | null>(null);
  const pendingSeek = useRef<number | null>(null);
  const operation = useRef(0);

  useEffect(() => () => { operation.current++; audio.current?.pause(); }, []);

  const runJob = async <T,>(start: () => Promise<{ job_id: string }>, kind: "synth" | "analyze"): Promise<T | null> => {
    const run = ++operation.current;
    setBusy(true); setError(""); setJob(null);
    try {
      const started = await start();
      if (operation.current !== run) return null;
      setJob(started.job_id);
      const result = await followJob(started.job_id, kind) as T;
      return operation.current === run ? result : null;
    } catch (e) {
      if (!(e instanceof JobCancelledError)) setError(errorText(e));
      return null;
    } finally {
      if (operation.current === run) { setBusy(false); setJob(null); }
    }
  };
  const cancel = () => { if (job) void api.cancelJob(job).catch((e: unknown) => setError(errorText(e))); };

  const resetComparison = () => {
    audio.current?.pause();
    lastSide.current = null;
    pendingSeek.current = null;
    setComparison(null);
    setSides([]);
    setRevealed(false);
    setPlaying(null);
    setPosition(0);
  };

  const createCandidate = async (match = false) => {
    resetComparison();
    setQcError("");
    const result = await runJob<CandidateResult>(async () => {
      await flush();
      return match && previous
        ? directorApi.candidate(pid, block.id, true, undefined, undefined, { block: previous.block, take: previous.take })
        : directorApi.candidate(pid, block.id, true, voice || undefined, rate === 1 ? undefined : rate);
    }, "synth");
    if (!result) return;
    setCandidate(result.candidate_take);
    setQcError(result.qc_error ?? "");
    onRefresh();
    if (match) {
      setMode("neighbors");
      await compare(result.candidate_take, "neighbors");
    }
  };
  const compare = async (take = candidate, context = mode) => {
    if (take == null) return;
    resetComparison();
    const result = await runJob<Comparison>(async () => { await flush(); return directorApi.compare(pid, block.id, take, context, baselineChapter); }, "analyze");
    if (!result) return;
    setPosition(comparisonStart(result.sides));
    setComparison(result); setSides(blindOrder(result.sides));
  };
  const playSide = (side: Side, sideIndex: number) => {
    const player = audio.current;
    if (!player) return;
    if (playing === sideIndex) { player.pause(); setPlaying(null); return; }
    const previous = lastSide.current;
    const finished = previous && (player.ended || player.currentTime >= previous.playback_duration - 0.01);
    pendingSeek.current = finished ? side.anchor + comparisonStart(sides)
      : previous ? comparisonPosition(previous, side, pendingSeek.current ?? player.currentTime) : side.anchor + position;
    lastSide.current = side;
    if (player.src !== new URL(BASE + side.audio_url, window.location.href).href) player.src = BASE + side.audio_url;
    else if (player.readyState >= 1 && pendingSeek.current != null) { player.currentTime = pendingSeek.current; pendingSeek.current = null; }
    setPlaying(sideIndex);
    void player.play().catch((e: unknown) => { setPlaying(null); setError(errorText(e)); });
  };
  const accept = async () => {
    if (!comparison || !candidate || !revealed || comparison.can_accept === false) return;
    setBusy(true); setError("");
    try {
      const accepted = await directorApi.accept(pid, block.id, comparison);
      onAccepted(accepted); onRefresh(); onClose();
    } catch (e) {
      if (e instanceof ApiError && e.code === "director_review_changed") {
        setError(t("directorReview.conflict")); resetComparison(); setCandidate(null); onRefresh();
      } else setError(errorText(e));
    } finally { setBusy(false); }
  };
  const number = (value: number) => new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 2 }).format(value);
  const candidateReady = candidate != null && comparison?.candidate_take === candidate;
  const reference = block.approved_take ?? block.active;
  const hasReference = reference != null;
  const savedCandidates = block.takes.filter((take) => baselineChapter || take.n !== reference);
  const seekStart = comparisonStart(sides);
  const alignment = block.takes.find(take => take.n === candidate)?.alignment;
  const seekEnd = Math.min(...sides.map(side => side.playback_duration - side.anchor));
  const seekLabel = t("transport.position");

  return <div role="dialog" aria-modal="true" aria-labelledby="director-compare-title" className="fixed inset-0 z-50 grid place-items-center bg-black/50 p-3" onMouseDown={(e) => { if (e.target === e.currentTarget && !busy) onClose(); }}>
    <section className="w-full max-w-3xl max-h-[90vh] overflow-y-auto rounded-xl border border-[var(--color-border)] bg-[var(--color-surface)] p-4 space-y-3 shadow-2xl">
      <header className="flex items-start gap-3">
        <div className="min-w-0 flex-1"><h2 id="director-compare-title" className="font-semibold">{t("directorReview.compareTitle")}</h2><p className="text-xs text-[var(--color-muted)] truncate">{block.speaker} · {block.text}</p></div>
        <button title={t("a11y.close")} className={reviewButton} onClick={onClose} disabled={busy}>{t("a11y.close")}</button>
      </header>
      {previous && !baselineChapter && <section className="space-y-1 rounded border border-[var(--color-border)] p-2 text-xs">
        <p className="truncate" title={previous.text}>{previous.text}</p>
        <button title={t("directorReview.matchHint")} className={reviewButton} disabled={busy || !block.text.trim()} onClick={() => void createCandidate(true)}>{t("directorReview.matchPrevious")}</button>
        <p className="text-[var(--color-muted)]">{t("directorReview.matchHint")}</p>
      </section>}
      {!block.approved_take && <p role="status" className="text-xs text-[var(--color-muted)]">{t(hasReference ? "directorReview.currentReference" : "directorReview.noApprovedTake")}</p>}
      <div className="flex flex-wrap items-center gap-2">
        {hasReference && references.length > 0 && <label className="text-xs">{t("directorReview.candidateVoice")} <Hint text={t("hint.directorVoice")} /> <select title={t("hint.directorVoice")} className={reviewButton} value={voice} onChange={e => setVoice(e.target.value)} disabled={busy}>
          <option value="">{t("directorReview.sameVoice")}</option>
          {groups.matching.length > 0 && <optgroup label={t("speech.referenceMatches", { language: referenceLanguageName(language, i18n.language) })}>{groups.matching.map(option)}</optgroup>}
          {groups.other.length > 0 && <optgroup label={t(language ? "speech.referenceAlternates" : "speech.libraryClone")}>{groups.other.map(option)}</optgroup>}
        </select></label>}
        {hasReference && <label className="text-xs">{t("directorReview.candidateRate")} <select title={t("hint.directorRate")} className={reviewButton} value={rate} onChange={e => setRate(Number(e.target.value))} disabled={busy}>
          {[0.7, 0.8, 0.85, 0.9, 0.95, 1, 1.05, 1.1, 1.2, 1.3].map(value => <option key={value} value={value}>{number(value)}×</option>)}
        </select></label>}
        <button title={t("hint.directorNewTake")} className={reviewButton} onClick={() => void createCandidate()}
          disabled={busy || !block.text.trim() || !hasReference || (!!voice && !references.some(item => item.name === voice))}>{t("directorReview.newCandidate")}</button>
        {savedCandidates.length > 0 && <label className="text-xs">{t("speech.takes")}
          <select title={t("hint.directorCompareTakes")} className={`${reviewButton} ml-1`} value={candidate ?? ""} onChange={(e) => { setQcError(""); setCandidate(e.target.value ? Number(e.target.value) : null); resetComparison(); }} disabled={busy || !hasReference}>
            <option value="">—</option>{savedCandidates.map((take) => <option key={take.n} value={take.n}>#{take.n} · {number(take.duration)}{t("settings.sec")}</option>)}
          </select>
        </label>}
        {candidate != null && <label className="text-xs">{t("directorReview.mode")}
          <select title={t("hint.directorCompareMode")} className={`${reviewButton} ml-1`} value={mode} onChange={(e) => { setMode(e.target.value as CompareMode); resetComparison(); }} disabled={busy}>
            <option value="line">{t("directorReview.modeLine")}</option><option value="neighbors">{t("directorReview.modeNeighbors")}</option>
          </select>
        </label>}
        {candidate != null && <button title={t("hint.directorCompareTakes")} className={reviewButton} onClick={() => void compare()} disabled={busy}>{t("directorReview.compareCandidates")}</button>}
        {job && <button title={t("hint.cancelWork")} className={reviewButton} onClick={cancel}>{t("audioTools.cancel")}</button>}
      </div>
      {error && <p role="alert" className="text-xs text-[var(--color-warn)]">{error}</p>}
      {qcError && <p role="status" className="text-xs text-[var(--color-muted)]">{t("directorReview.qcUnavailable")} {qcError}</p>}
      {alignment && <p className="text-xs">{t("directorReview.matchRate", { rate: number(alignment.rate) })}</p>}
      {comparison && <>
        {comparison.identical_audio && <p role="status" className="text-sm">{t("directorReview.identicalAudio")}</p>}
        <p className="text-xs text-[var(--color-muted)]">{t("directorReview.durationDelta", { value: number(comparison.duration_delta) })}{comparison.text_changed ? ` · ${t("directorReview.textChanged")}` : ""}{comparison.can_accept === false ? ` · ${t("directorReview.listenOnly")}` : ""}</p>
        <div className="grid gap-2 sm:grid-cols-2">
          {sides.map((side, index) => <section key={`${side.take}-${index}`} className="rounded border border-[var(--color-border)] p-2 space-y-2">
            <div className="flex items-center gap-2"><strong>{t(index === 0 ? "directorReview.sideA" : "directorReview.sideB")}</strong>
              <button title={t(playing === index ? "hint.stopPreview" : "hint.directorPlaySide")} className={reviewButton} onClick={() => playSide(side, index)}>{playing === index ? t("audioTools.cancel") : t("directorReview.playSide")}</button>
              {revealed && <span className="text-xs text-[var(--color-muted)]">{t(side.reference ? (comparison.approved_take ? "directorReview.approved" : "directorReview.currentTake") : "directorReview.candidate")}</span>}
            </div>
            {side.qc && <p className="text-xs text-[var(--color-muted)]">{t("directorReview.qcSummary", { wer: Math.round(side.qc.wer * 100), passed: side.qc.passed ? t("directorReview.qcPassed") : t("directorReview.qcFailed") })}</p>}
            {revealed && !(side.reference && (comparison.baseline_chapter || comparison.text_changed)) && <DirectorPronunciation pid={pid} bid={block.id} take={side.take} flush={flush} />}
          </section>)}
        </div>
        {seekStart < seekEnd && <label className="flex items-center gap-2 text-xs">
          {seekLabel}
          <input type="range" className="flex-1" title={seekLabel} min={seekStart} max={seekEnd} step={0.01}
            value={Math.min(seekEnd, Math.max(seekStart, position))} onChange={event => {
              const offset = Number(event.target.value);
              setPosition(offset);
              if (audio.current && lastSide.current) {
                const at = lastSide.current.anchor + offset;
                if (pendingSeek.current != null) pendingSeek.current = at;
                else audio.current.currentTime = at;
              }
            }} />
          <span>{number(position)} {t("settings.sec")}</span>
        </label>}
        <audio ref={audio} className="hidden" onLoadedMetadata={() => {
          if (audio.current && pendingSeek.current != null) {
            audio.current.currentTime = pendingSeek.current;
            pendingSeek.current = null;
          }
        }} onTimeUpdate={() => {
          const side = lastSide.current;
          if (!audio.current || !side || pendingSeek.current != null) return;
          setPosition(audio.current.currentTime - side.anchor);
          if (audio.current.currentTime >= side.playback_duration) { audio.current.pause(); setPlaying(null); }
        }} onEnded={() => setPlaying(null)} />
        <div className="flex flex-wrap items-center gap-2">
          {!revealed ? <button title={t("hint.directorReveal")} className={reviewButton} onClick={() => { setRevealed(true); audio.current?.pause(); setPlaying(null); }}>{t("directorReview.reveal")}</button> : <>
            <button title={t("hint.directorKeep")} className={reviewButton} onClick={() => { audio.current?.pause(); setPlaying(null); onClose(); }}>{t(comparison.approved_take ? "directorReview.keepApproved" : "directorReview.keepCurrent")}</button>
            <button title={t("hint.directorTie")} className={reviewButton} onClick={() => { audio.current?.pause(); setPlaying(null); onClose(); }}>{t("directorReview.equivalent")}</button>
            <button title={t("hint.directorAcceptTake")} className={`${reviewButton} border-[var(--color-accent)]`} onClick={() => void accept()} disabled={busy || !candidateReady || comparison.can_accept === false}>{t("directorReview.acceptCandidate")}</button>
          </>}
        </div>
      </>}
    </section>
  </div>;
}
