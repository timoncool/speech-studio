import { useLayoutEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { named } from "../../lib/a11y";
import { previousReview, type PreviousReview, type Trial } from "../../lib/directorMatchPrevious";
import { expired } from "../../lib/directorReview";
import { speechApi, type Block, type SpeechProject } from "../../lib/speech";

export type MatchError = "changedSource" | "linkFailed" | "unlinkFailed" | "unavailable";

export default function DirectorMatchPrevious({ pid, project, chapter, block, snapshot, error, retry, run }: {
  pid: string; project: SpeechProject; chapter: string; block: Block; snapshot?: string;
  error: MatchError | null; retry: () => void; run: (trial: Trial) => void;
}) {
  const { t, i18n } = useTranslation();
  const [report, setReport] = useState<PreviousReview | null>(null);
  const [issue, setIssue] = useState<MatchError | null>(null);
  const [attempt, setAttempt] = useState(0);
  useLayoutEffect(() => {
    let current = true;
    async function load() {
      const book = attempt ? await speechApi.peek(pid) : project;
      const line = book.chapters.find(item => item.id === chapter)?.blocks.find(item => item.id === block.id);
      if (!current) return;
      if (!line) {
        setIssue("changedSource");
        return;
      }
      const result = await previousReview(pid, book, chapter, line);
      if (!current) return;
      if (!attempt && snapshot && snapshot !== result.snapshot) setIssue("changedSource");
      else setReport(result);
    }
    void load().catch(cause => { if (current) setIssue(expired(cause) ? "changedSource" : "unavailable"); });
    return () => { current = false; };
  }, [pid, project, chapter, block, snapshot, attempt]);

  const format = new Intl.NumberFormat(i18n.language);
  const problem = error || issue;
  const source = !problem && report?.source;
  const details = !problem && report?.details;
  const target = report?.block;
  const disabled = !target || report?.targetStatus === "skipped" || report?.targetStatus === "missing"
    || target.hidden || !target.text.trim() || target.active == null
    || target.takes.filter(take => take.n === target.active && take.file.trim()).length !== 1;
  const reason = problem || report?.reason || (report && disabled ? "noAudio" : null);
  const label = t("directorPreviousUi.matchPrevious");
  const control = "rounded border border-[var(--color-border)] px-2 py-1 disabled:opacity-50";
  return <fieldset className="space-y-2" aria-label={label}>
    <legend>{label}</legend>
    {details && <p>{t("directorPreviousUi.sourceDetails", { block: details.block, role: details.role,
      language: details.language ?? "", take: details.take === null ? "" : format.format(details.take) })}</p>}
    {!problem && report?.linked && !details &&
      <p>{t("directorPreviousUi.sourceDetails", { block: report.block.match_previous?.source, role: "", language: "", take: "" })}</p>}
    {!problem && report?.linked && source && !reason &&
      <p>{t("directorPreviousUi.linked")}</p>}
    {reason && <p role="alert">{t(`directorPreviousUi.${reason}`)}</p>}
    {source && <>
      <p>{t("directorPreviousUi.factorRange", { min: format.format(0.92), max: format.format(1.08) })}</p>
      {source.correction !== null && <p>{t("directorPreviousUi.appliedFactor", { factor: format.format(source.correction) })}</p>}
    </>}
    {!problem && report && (source || report.linked) && <>
      {!reason && <p>{t("directorPreviousUi.readyToTry")}</p>}
      {source && (!report.linked || report.reason === "changedSource") &&
        <button disabled={disabled} className={control} {...named(t("directorPreviousUi.tryMatch"))}
          onClick={() => run({ snapshot: report.snapshot, block: report.block, enable: true, source: source.block_id })}>
          {t("directorPreviousUi.tryMatch")}
        </button>}
      {report.linked &&
        <button disabled={disabled} className={control} {...named(t("directorPreviousUi.unlink"))}
          onClick={() => run({ snapshot: report.snapshot, block: report.block, enable: false, source: null })}>
          {t("directorPreviousUi.unlink")}
        </button>}
    </>}
    {reason && <button className={control} {...named(t("directorPreviousUi.retryMatch"))} onClick={() => {
      retry();
      setIssue(null);
      setReport(null);
      setAttempt(value => value + 1);
    }}>{t("directorPreviousUi.retryMatch")}</button>}
  </fieldset>;
}
