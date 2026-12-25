import { useState } from "react";
import { useTranslation } from "react-i18next";
import { directorApi, type Pronunciation } from "../../lib/directorReview";
import { reviewButton } from "./directorReviewUi";
import { useDirectorJob } from "./useDirectorJob";

export default function DirectorPronunciation({ pid, bid, take, flush }: { pid: string; bid: string; take?: number; flush: () => Promise<void> }) {
  const { t, i18n } = useTranslation();
  const job = useDirectorJob();
  const [result, setResult] = useState<Pronunciation | null>(null);
  const percent = new Intl.NumberFormat(i18n.language, { style: "percent", maximumFractionDigits: 0 });
  const number = new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 1 });
  const assess = () => void job.run<Pronunciation>(async () => {
    await flush();
    return directorApi.pronunciation(pid, bid, take);
  }, "analyze", setResult);
  return <div className="space-y-1">
    <button title={t("hint.directorPronunciation")} className={reviewButton} onClick={assess} disabled={job.busy}>{t("directorReview.pronunciation")}</button>
    {job.job && <button title={t("hint.cancelWork")} className={reviewButton} onClick={job.cancel}>{t("audioTools.cancel")}</button>}
    {(job.error || result?.model_error) && <p role="alert">{job.error || result?.model_error}</p>}
    {result && <div className="space-y-1">
      {result.audio_seconds < result.duration && <p>{t("directorReview.pronunciationWindow", { value: number.format(result.audio_seconds) })}</p>}
      {result.qc?.text_checked && <p>{t("directorReview.pronunciationHeard", { text: result.qc.heard, wer: percent.format(result.qc.wer) })}</p>}
      {(["accent", "clarity"] as const).map(key => {
        const item = result.jev?.[key];
        return item && <p key={key}>{t(`directorReview.pronunciation_${key}`)} · {item.error || (item.decision && `${item.decision.choice} (${percent.format(item.decision.probabilities[item.decision.choice] ?? 0)})`)}</p>;
      })}
      {result.jev && <p className="text-[var(--color-muted)]">{t("directorReview.listenHint")}</p>}
    </div>}
  </div>;
}
