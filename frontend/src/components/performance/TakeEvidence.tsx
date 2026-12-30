import { useTranslation } from "react-i18next";
import { metrics, type Evidence } from "../../lib/directorReview";

export default function TakeEvidence({ evidence, first, rate }: { evidence: Evidence; first: string; rate?: number }) {
  const { t, i18n } = useTranslation();
  const number = new Intl.NumberFormat(i18n.language).format;
  const percent = new Intl.NumberFormat(i18n.language, { style: "percent", maximumFractionDigits: 2 }).format;
  const { report, preference } = evidence;
  const { measurements, checks } = report;
  const order: ("control" | "attempt")[] = first === evidence.control ? ["control", "attempt"] : ["attempt", "control"];
  const absent = t("fk041.absent");
  return <section aria-live="polite" className="grid gap-2">
    <p>{t("fk041.notice")}</p>
    <strong>{t(`fk041.${report.outcome}`)}</strong>
    {report.mismatches.map(key => <p key={key}>{t(`fk041.reason.${key}`)}</p>)}
    <div className="grid gap-2 sm:grid-cols-2">
      {order.map((side, index) => {
        const check = checks?.[side];
        const segment = check?.segments[0];
        const letter = index ? "B" : "A";
        return <section key={side} className="rounded border border-[var(--color-border)] p-2">
          <strong>{rate === undefined ? t(`pairChoice.${side}`, { side: letter })
            : t(`fk041.${side}`, { side: letter, rate: (side === "control" ? 1 : rate).toLocaleString(i18n.language, { maximumSignificantDigits: 17 }) })}</strong>
          {evidence[side] === preference && <p>{t("fk041.preferred")}</p>}
          {check && segment && measurements ? <>
            <p>{t(`fk041.qc.${check.qc}`)}</p>
            <p>{t(check.listener ? "fk041.clear" : "fk041.unconfirmed")}</p>
            <p>{segment === "unknown_language" || "unavailable" in segment ? t("fk041.noText")
              : "wer" in segment ? t("fk041.wer", { value: percent(segment.wer) })
              : t("fk041.cer", { value: percent(segment.cer) })}</p>
            <dl>{metrics.map(key => {
              const metric = measurements[key];
              if (!metric) return null;
              return <div key={key} className="flex justify-between gap-2">
                <dt>{t(`fk041.${key}`)}</dt>
                <dd>{"Ok" in metric ? number(metric.Ok[side])
                  : metric.Err[side] === "incompatible" ? t("fk041.incompatible") : absent}</dd>
              </div>;
            })}</dl>
          </> : <p>{absent}</p>}
        </section>;
      })}
    </div>
    {measurements && <p>{t("fk041.cosine", { value: "Ok" in measurements.cosine ? number(measurements.cosine.Ok) : absent })}</p>}
    {preference === null && <p>{t("ab.tie")}</p>}
  </section>;
}
