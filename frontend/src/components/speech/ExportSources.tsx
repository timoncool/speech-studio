import { useLayoutEffect, useRef } from "react";
import { useTranslation } from "react-i18next";
import type { ExportSource } from "../../lib/speech";

const fields = ["engine", "model", "weights_version", "weights_digest", "app_version", "voice_kind", "reference_id"] as const;
const restrictions = ["unknown", "attribution", "non_commercial", "other_terms",
  "declared_attribution", "declared_non_commercial", "declared_other_terms"] as const;

export default function ExportSources({ sources, changed }: { sources?: ExportSource[]; changed: boolean }) {
  const { t, i18n } = useTranslation();
  const summary = useRef<HTMLElement>(null);
  useLayoutEffect(() => {
    if (changed) summary.current?.focus();
  }, [changed]);
  return (
    <details open={changed} className="min-w-0 space-y-2 text-[12px]">
      <summary ref={summary} className="cursor-pointer font-semibold">{t("idea06.preview")}</summary>
      {changed && <p role="alert" className="text-[var(--color-warn)]">{t("idea06.changed")}</p>}
      <p className="text-[var(--color-muted)]">{t("idea06.notice")}</p>
      {sources === undefined ? <p>{t("idea06.unsupported")}</p>
        : !Array.isArray(sources) || sources.some(row => !row ||
          !["known", "partial", "unknown"].includes(row.state) || typeof row.kept !== "boolean" ||
          !Number.isSafeInteger(row.count) || row.count < 1 ||
          [...fields, "restriction" as const].some(key => row[key] !== undefined && typeof row[key] !== "string"))
          ? <p role="alert">{t("idea06.malformed")}</p>
        : !sources.length ? <p>{t("idea06.empty")}</p>
        : <ul tabIndex={0} aria-label={t("idea06.preview")} className="max-h-[35vh] overflow-y-auto space-y-2 [overflow-wrap:anywhere]">
          {sources.map((row, index) => {
            const restriction = restrictions.find(value => value === row.restriction);
            return (
              <li key={index} className="rounded-lg border border-[var(--color-border)] p-2">
                <p className="font-semibold">{t(`idea06.${row.state}`)} · {t("idea06.count", { n: row.count.toLocaleString(i18n.language) })}</p>
                {row.kept && <p>{t("idea06.kept")}</p>}
                {fields.map(key => row[key] && <p key={key}>{t(`idea06.${key}`)}: <bdi>{row[key]}</bdi></p>)}
                {row.restriction && <p className="text-[var(--color-warn)]">{t("idea06.restriction")}: <bdi>{restriction ? t(`idea06.terms.${restriction}`) : row.restriction}</bdi></p>}
              </li>
            );
          })}
        </ul>}
    </details>
  );
}
