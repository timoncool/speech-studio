import { useState } from "react";
import { useTranslation } from "react-i18next";
import { BASE } from "../../lib/api";
import { directorApi, type DirectorReport, type Join, type TempoRow } from "../../lib/directorReview";
import { speechApi, previousForMatch, type SpeechProject } from "../../lib/speech";
import DirectorReviewAnnotations from "./DirectorReviewAnnotations";
import DirectorChapterBaseline from "./DirectorChapterBaseline";
import DirectorPronunciation from "./DirectorPronunciation";
import { reviewButton } from "./directorReviewUi";
import { useDirectorJob } from "./useDirectorJob";

export default function DirectorReviewPanel({ pid, report, onReport, tempo, onTempo, clock, onJump, onPlay, onPlayJoin, onCompare, flush, onRefresh, project, refresh }: {
  pid: string; report: DirectorReport | null; onReport: (report: DirectorReport) => void;
  tempo: string | null; onTempo: (block: string) => void; clock: (position: number) => string;
  onJump: (block: string) => void; onPlay: (block: string) => void; onPlayJoin: (url: string) => void;
  onCompare: (block: string, baselineChapter?: string) => void;
  flush: () => Promise<void>; onRefresh: () => void; project: SpeechProject; refresh?: unknown;
}) {
  const { t, i18n } = useTranslation();
  const chapters = project.chapters;
  const [threshold, setThreshold] = useState(20);
  const [selectedJoin, setSelectedJoin] = useState<number | null>(null);
  const [baselineOpen, setBaselineOpen] = useState(false);
  const job = useDirectorJob();
  const found = report?.blocks ?? [];
  const pairs = report?.joins ?? [];
  const row = found.find(item => item.block === tempo) ?? found.find(item => item.tempo_warning || item.qc_warning) ?? found[0];
  const joinIndex = Math.min(selectedJoin ?? Math.max(0, pairs.findIndex(item => item.warning || item.pace?.warning)), pairs.length - 1);
  const join = pairs[joinIndex];
  const valid = !report?.stale;
  const measured = new Map(found.map(row => [row.block, row]));
  const annotationRows = chapters.flatMap(chapter => chapter.blocks.map((block): TempoRow => ({
    ...(valid ? measured.get(block.id) : undefined),
    block: block.id, chapter: chapter.id, speaker: block.speaker,
    source: (valid ? measured.get(block.id)?.source : undefined) ?? "unvoiced", approved_take: block.approved_take,
  })));
  const number = (value: number) => new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 2 }).format(value);
  const metric = (value: number | null | undefined, key: "directorReview.words" | "directorReview.seconds" | "directorReview.blockPace" | "directorReview.speechPace" | "directorReview.baseline" | "directorReview.deviation" | "directorReview.span" | "directorReview.wordGap" | "directorReview.explicit") => value == null ? null : t(key, { value: number(value) });
  const sourceKey = { asr: "directorReview.source_asr", needs_asr: "directorReview.source_needs_asr", skipped: "directorReview.source_skipped", unvoiced: "directorReview.source_unvoiced" } as const;
  const kindKey = { pause: "directorReview.kind_pause", overlap: "directorReview.kind_overlap", interrupt: "directorReview.kind_interrupt", chapter: "directorReview.kind_chapter" } as const;
  const analyze = (pair?: Join, jev = false, listen = false) => void job.run<DirectorReport>(async () => {
    await flush();
    const joins = pair ? [{ left: pair.left, right: pair.right }] : undefined;
    return directorApi.analyze(pid, { tempo_threshold: threshold, joins, jev });
  }, "analyze", result => {
    onReport(result);
    if (!listen || !pair) return;
    const preview = result.joins?.find(item => item.left === pair.left && item.right === pair.right)?.audio_url;
    if (preview) onPlayJoin(preview);
    else job.setError(t("directorReview.previewUnavailable"));
  });
  const recognise = (item: TempoRow) => void job.run(async () => {
    await flush();
    return speechApi.check(pid, [item.block]);
  }, "synth", async () => {
    onRefresh();
    await job.run<DirectorReport>(() => directorApi.analyze(pid, { tempo_threshold: threshold }), "analyze", onReport);
  });
  const selectJoin = (left: string, right: string) => {
    const index = pairs.findIndex((item) => item.left === left && item.right === right);
    if (index >= 0) setSelectedJoin(index);
  };
  const jumpJoin = (left: string, right: string) => { selectJoin(left, right); onJump(right); };
  const listenJoin = (left: string, right: string) => {
    const selected = pairs.find((item) => item.left === left && item.right === right);
    if (!selected) { onJump(right); return; }
    selectJoin(left, right);
    if (valid && selected.audio_url) onPlayJoin(selected.audio_url);
    else analyze(selected, false, true);
  };
  const decision = join?.jev && Object.values(join.jev.answer.answers)[0];
  return <div className="space-y-2 text-xs">
    <div className="flex flex-wrap items-center gap-2">
      <button title={t("hint.directorAnalyze")} className={reviewButton} onClick={() => analyze()} disabled={job.busy}>{t("directorReview.analyze")}</button>
      <label>{t("directorReview.threshold")} <input title={t("hint.directorThreshold")} className="w-16 rounded border border-[var(--color-border)] px-1" type="number" min={0} max={100} value={threshold} disabled={job.busy}
        onChange={event => setThreshold(Math.min(100, Math.max(0, Number(event.target.value))))} /></label>
      {job.job && <button title={t("hint.cancelWork")} className={reviewButton} onClick={job.cancel}>{t("audioTools.cancel")}</button>}
      {report?.stale && <span role="status" className="text-[var(--color-warn)]">{t("directorReview.stale")}</span>}
    </div>
    {job.error && <p role="alert" className="text-[var(--color-warn)]">{job.error}</p>}
    {report?.model?.status === "unavailable" && <p role="status">{t("directorReview.unavailable")} {report.model.error}</p>}
    {valid && <div className="grid gap-2 lg:grid-cols-2">
      {row && <section aria-label={t("directorReview.tempo")} className="space-y-2 rounded border border-[var(--color-border)] p-2">
        <label className="flex flex-wrap items-center gap-2">{t("directorReview.tempo")}
          <select className={reviewButton} value={row.block} onChange={event => onTempo(event.target.value)}>
            {found.map(item => <option key={item.block} value={item.block}>{item.start == null ? item.speaker : `${clock(item.start)} · ${item.speaker}`}</option>)}
          </select>
        </label>
        <p className={row.tempo_warning || row.qc_warning ? "text-[var(--color-warn)]" : undefined}>
          {[t(sourceKey[row.source]), metric(row.words, "directorReview.words"), metric(row.duration, "directorReview.seconds"),
            metric(row.block_wpm, "directorReview.blockPace"), metric(row.speech_wpm, "directorReview.speechPace"),
            metric(row.baseline_wpm, "directorReview.baseline"), metric(row.deviation_pct, "directorReview.deviation"),
            row.qc_warning ? t("directorReview.qcWarning") : null].filter(Boolean).join(" · ")}
        </p>
        <div className="flex flex-wrap gap-1.5">
          <button title={t("hint.directorOpenBlock")} className={reviewButton} onClick={() => onJump(row.block)}>{t("directorReview.openBlock")}</button>
          {row.start != null && <button title={t("hint.directorPlayBlock")} className={reviewButton} onClick={() => onPlay(row.block)}>{t("directorReview.playBlock")}</button>}
          <button title={t("hint.directorOpenCompare")} className={reviewButton} onClick={() => onCompare(row.block)}>{t("directorReview.compare")}</button>
          {row.source === "needs_asr" && <button title={t("hint.directorRecognize")} className={reviewButton} onClick={() => recognise(row)} disabled={job.busy}>{t("directorReview.recognise")}</button>}
        </div>
        {row.take != null && <DirectorPronunciation key={`${row.block}:${row.take}`} pid={pid} bid={row.block} take={row.take} flush={flush} />}
      </section>}
      {join && <section aria-label={t("directorReview.joins")} className="space-y-2 rounded border border-[var(--color-border)] p-2">
        <label className="flex flex-wrap items-center gap-2">{t("directorReview.joins")}
          <select className={reviewButton} value={joinIndex} disabled={job.busy} onChange={event => setSelectedJoin(Number(event.target.value))}>
            {pairs.map((item, i) => <option key={item.right} value={i}>{`${clock(item.time)} · ${t(kindKey[item.kind])}${item.warning || item.pace?.warning ? " ⚑" : ""}`}</option>)}
          </select>
        </label>
        <p className={join.warning ? "text-[var(--color-warn)]" : undefined}>
          {[metric(join.gap, "directorReview.span"), metric(join.word_gap, "directorReview.wordGap"),
            metric(join.explicit_pause_ms, "directorReview.explicit"), join.cue_time == null ? null : t("directorReview.cue", { value: clock(join.cue_time) }),
            join.complex ? t("directorReview.complex") : null, join.unchecked ? t("directorReview.unchecked") : null].filter(Boolean).join(" · ")}
        </p>
        {join.pace && <p className={join.pace.warning ? "text-[var(--color-warn)]" : undefined}>
          {t("directorReview.paceChange", { before: number(join.pace.before_wpm), after: number(join.pace.after_wpm), change: number(join.pace.change_pct) })}
        </p>}
        <div className="flex flex-wrap gap-1.5">
          {!join.audio_url && <button title={t("hint.directorJoinPreview")} className={reviewButton} onClick={() => analyze(join)} disabled={join.unchecked || job.busy}>{t("directorReview.preview")}</button>}
          <button title={t("hint.directorJudgeJoin")} className={reviewButton} onClick={() => analyze(join, true)} disabled={!join.jev_eligible || job.busy}>{t("directorReview.judge")}</button>
          {!join.unchecked && !join.complex && join.kind === "pause" && previousForMatch(project, join.right)?.block === join.left &&
            <button title={t("directorReview.matchHint")} className={reviewButton} disabled={job.busy} onClick={() => onCompare(join.right)}>{t("directorReview.matchJoin")}</button>}
          <button title={t("hint.directorOpenBlock")} className={reviewButton} onClick={() => onJump(join.right)}>{t("directorReview.openBlock")}</button>
          <button title={t("hint.directorPlayJoin")} className={reviewButton} onClick={() => listenJoin(join.left, join.right)} disabled={join.unchecked || job.busy}>{t("directorReview.playJoin")}</button>
        </div>
        {join.audio_url && <audio controls className="w-full" src={BASE + join.audio_url} aria-label={t("directorReview.preview")} />}
        {decision?.choice && <p role="status">{t("directorReview.assessed")} {decision.choice} {t("directorReview.listenHint")}</p>}
        {decision?.probabilities && <dl className="grid grid-cols-[1fr_auto] gap-x-3">
          {Object.entries(decision.probabilities).map(([name, probability]) => <div key={name} className="contents"><dt>{decision.legend?.[name] ?? name}</dt><dd>{new Intl.NumberFormat(i18n.language, { style: "percent", maximumFractionDigits: 1 }).format(probability)}</dd></div>)}
        </dl>}
        {join.jev_error && <p role="alert">{t("directorReview.unavailable")} {join.jev_error}</p>}
      </section>}
    </div>}
    {report && <DirectorReviewAnnotations pid={pid} report={{ ...report, blocks: annotationRows }} annotations={report.annotations ?? { marks: [], issues: [] }}
      onChanged={onRefresh} onJump={onJump} onPlay={onPlay} onPlayJoin={listenJoin} onCompare={onCompare} />}
    <button title={t("hint.directorOpenBaseline")} type="button" className={reviewButton} aria-expanded={baselineOpen} onClick={() => setBaselineOpen(open => !open)}>{t("directorBaseline.title")}</button>
    {baselineOpen && <DirectorChapterBaseline pid={pid} chapters={chapters} onJump={onJump} onCompare={onCompare} onJumpJoin={jumpJoin} flush={flush} refresh={refresh} />}
  </div>;
}
