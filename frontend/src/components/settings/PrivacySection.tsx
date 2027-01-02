import { useEffect, useId, useState } from "react";
import { Trans, useTranslation } from "react-i18next";
import { hubChanged, initializeHubDefaults, refreshHub, resetInstall, savePrivacy, useHubState } from "../../lib/studioHub";
import Hint from "../Hint";
import PrivacyRoutes from "./PrivacyRoutes";

export function HubPrivacyChoices({ busy = false, networkOnly = false, firstRun = !networkOnly, onPreview }: {
  onPreview?: () => void;
  busy?: boolean; networkOnly?: boolean; firstRun?: boolean;
}) {
  const { t, i18n } = useTranslation();
  const hub = useHubState(i18n.language);
  const id = useId();
  const [savedLocalOnly, setSavedLocalOnly] = useState<boolean | null>(null);
  const initial = firstRun && !!hub && hub.privacyError === null && !hub.failedChoice && !hub.telemetry.acknowledged;
  const telemetry = initial ? !hub.telemetry.disabledByEnv : Boolean(hub?.telemetry.enabled);
  const news = initial || Boolean(hub?.news.enabled);
  const localOnly = !initial && (hub?.local_only ?? true);
  useEffect(() => {
    if (initial) void initializeHubDefaults(hub);
  }, [initial, hub]);
  const disabled = busy || !hub || hub.saving || hub.privacyError !== null || !!hub.failedChoice;
  const status = !hub ? t("uxprivacy.loading") : hub.privacyError ? t("hub.consentUnavailable")
    : hub.saving ? t("uxprivacy.saving") : hub.failedChoice ? t("uxprivacy.unsaved") : null;
  const choices = networkOnly ? [
    { key: "local_only", label: t("fk071.localOnly"),
      checked: (hub?.saving || hub?.failedChoice) && savedLocalOnly !== null ? savedLocalOnly : localOnly,
      hint: t(localOnly ? "uxprivacy.local" : "uxprivacy.online") },
  ] : [
    { key: "telemetry", label: t("hub.checkbox"), checked: telemetry,
      hint: hub?.telemetry.disabledByEnv ? t("hub.byEnv") : t(telemetry ? "uxprivacy.statsOn" : "uxprivacy.statsOff") },
    { key: "news", label: t("hub.newsCheckbox"), checked: news,
      hint: t(news ? "uxprivacy.newsOn" : "uxprivacy.newsOff") },
  ];
  return (
    <div className="space-y-2">
      {choices.filter(({ key }) => !onPreview || key !== "news").map(({ key, label, checked, hint }) => (
        <div key={key} className="[overflow-wrap:anywhere]">
          <div className="flex items-center gap-2.5">
            <input id={id + key + "-box"} aria-labelledby={id + key + "-text"} type="checkbox" className="m-0 h-4 w-4 shrink-0 accent-[var(--color-accent)]" checked={checked}
              aria-describedby={id + key} disabled={disabled || (key === "telemetry" && hub?.telemetry.disabledByEnv)}
              onChange={(e) => {
                if (networkOnly) setSavedLocalOnly(localOnly);
                void savePrivacy({ telemetry, news, local_only: localOnly, [key]: e.target.checked });
              }} />
            <span className="font-medium [&_.cursor-help]:-translate-y-px">
              <span id={id + key + "-text"}>
                {onPreview && key === "telemetry" ? (
                  <Trans i18nKey="startPlan.stats" components={{
                    toggle: <label htmlFor={id + key + "-box"} className="cursor-pointer" />,
                    preview: <button type="button" aria-haspopup="dialog" onClick={onPreview}
                      className="text-accent underline decoration-current/50 underline-offset-2 hover:decoration-current" />,
                  }} />
                ) : <label htmlFor={id + key + "-box"} className="cursor-pointer">{label}</label>}
              </span>
              {onPreview && <>{"\u00a0"}<Hint text={hint} /></>}
            </span>
          </div>
          <p id={id + key} className={onPreview && !status ? "sr-only" : "ms-6.5 text-[12px] text-[var(--color-muted)]"}>{status ?? hint}</p>
        </div>
      ))}
      {networkOnly && <p className="text-[12px] text-[var(--color-muted)]">{t("fk071.explanation")}</p>}
      {(hub?.privacyError || hub?.failedChoice) && (
        <p role="alert" className="text-[var(--color-warn)]">
          {t(hub.failedChoice ? "hub.saveFailed" : "hub.consentUnavailable")}{" "}
          <button type="button" className="underline" disabled={busy}
            onClick={() => hub.failedChoice ? savePrivacy(hub.failedChoice) : hubChanged()}>{t("url.retry")}</button>
        </p>
      )}
    </div>
  );
}

export default function PrivacySection() {
  const { t, i18n } = useTranslation();
  const hub = useHubState(i18n.language);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const tel = hub?.telemetry;
  const run = (action: () => Promise<unknown>) => {
    setBusy(true);
    setError(null);
    action().catch((e: Error) => setError(e.message)).finally(() => { setBusy(false); hubChanged(); });
  };
  const btn = "px-3 py-1.5 rounded-lg border border-[var(--color-border)] text-[13px] hover:border-[var(--color-accent)] disabled:opacity-40";
  return (
    <div className="space-y-5 text-[13px] [overflow-wrap:anywhere]">
      <section className="space-y-3">
        <HubPrivacyChoices busy={busy} firstRun={false} />
        <details className="rounded-lg border border-[var(--color-border)] p-3">
          <summary className="cursor-pointer font-medium">{t("hub.what")}</summary>
          <p className="mt-2 leading-relaxed text-[var(--color-muted)]">{t("hub.why")}</p>
          <p className="mt-2 font-medium">{t("uxprivacy.example")}</p>
          <p className="mono mt-1 rounded-lg bg-[var(--color-surface-2)] p-2">{t("uxprivacy.sample")}</p>
        </details>
        <div className="flex flex-wrap gap-2">
          <button type="button" className={btn} onClick={() => window.open("https://timoncool.github.io/speech-studio/stats.html", "_blank", "noreferrer")}>{t("hub.stats")}</button>
          {tel?.install && <button type="button" className={btn} disabled={busy} onClick={() => run(resetInstall)}>{t("hub.reset")}</button>}
        </div>
      </section>
      <section className="space-y-2">
        <p className="text-[var(--color-muted)]">
          {hub?.source ? `${t("hub.feedSource")} ${hub.source} · ${new Date((hub.fetchedAt ?? 0) * 1000).toLocaleString(i18n.language)}` : t("hub.feedNever")}
        </p>
        <button type="button" className={btn} disabled={busy || !hub?.news.enabled || hub.saving || !!hub.failedChoice} onClick={() => run(refreshHub)}>{t("hub.refresh")}</button>
      </section>
      {error && <p role="alert" className="text-[12px] text-[var(--color-warn)]">{error}</p>}
      <PrivacyRoutes />
    </div>
  );
}
