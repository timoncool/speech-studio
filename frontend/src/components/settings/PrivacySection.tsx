import { useEffect, useState } from "react";
import { Info } from "lucide-react";
import { useTranslation } from "react-i18next";
import { hubChanged, initializeHubDefaults, refreshHub, resetInstall, savePrivacy, useHubState } from "../../lib/studioHub";
import HubTelemetryPreview from "../HubTelemetryPreview";
import PrivacyRoutes from "./PrivacyRoutes";

export function HubPrivacyChoices({ busy = false, networkOnly = false, onPreview }: {
  busy?: boolean; networkOnly?: boolean; onPreview?: () => void;
}) {
  const { t, i18n } = useTranslation();
  const hub = useHubState(i18n.language);
  const initial = !!hub && hub.privacyError === null && !hub.failedChoice && !hub.telemetry.acknowledged;
  const telemetry = initial ? !hub.telemetry.disabledByEnv : Boolean(hub?.telemetry.enabled);
  const news = initial || Boolean(hub?.news.enabled);
  const localOnly = !initial && (hub?.local_only ?? true);
  useEffect(() => {
    if (initial) void initializeHubDefaults(hub);
  }, [initial, hub]);
  const disabled = busy || !hub || hub.saving || hub.privacyError !== null;
  return (
    <div className={onPreview ? "divide-y divide-[var(--color-border)]" : "space-y-2"}>
      {networkOnly ? (
        <label className="flex items-center gap-2.5 cursor-pointer" title={t("fk071.explanation")}>
          <input type="checkbox" className="h-4 w-4 accent-[var(--color-accent)]" checked={localOnly}
            disabled={disabled} onChange={(e) => savePrivacy({ telemetry, news, local_only: e.target.checked })} />
          <span>{t("fk071.localOnly")}</span>
        </label>
      ) : <>
        <div className="flex flex-wrap items-center gap-x-4">
          <label className={`flex flex-1 items-center gap-2.5 cursor-pointer ${onPreview ? "min-w-[min(100%,18rem)] py-2.5" : ""}`}>
            <input type="checkbox" className="h-4 w-4 shrink-0 accent-[var(--color-accent)]" checked={telemetry}
              disabled={disabled || hub?.telemetry.disabledByEnv}
              onChange={(e) => savePrivacy({ telemetry: e.target.checked, news, local_only: localOnly })} />
            <span>{t("hub.checkbox")}</span>
          </label>
          {onPreview && <button type="button" onClick={onPreview}
            className="inline-flex items-center gap-1.5 rounded-md py-1.5 text-xs text-[var(--color-accent)] hover:underline underline-offset-4">
            <Info size={14} aria-hidden="true" />{t("hub.what")}
          </button>}
        </div>
        {hub?.telemetry.disabledByEnv && <p className="text-[var(--color-warn)]">{t("hub.byEnv")}</p>}
        <label className={`flex items-center gap-2.5 cursor-pointer ${onPreview ? "py-2.5" : ""}`}>
          <input type="checkbox" className="h-4 w-4 shrink-0 accent-[var(--color-accent)]" checked={news} disabled={disabled}
            onChange={(e) => savePrivacy({ telemetry, news: e.target.checked, local_only: localOnly })} />
          <span>{t("hub.newsCheckbox")}</span>
        </label>
      </>}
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
  const [preview, setPreview] = useState(false);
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
    <div className="space-y-5 text-[13px]">
      <PrivacyRoutes />
      <section className="space-y-3">
        <p className="leading-relaxed text-[var(--color-muted)]">{t("hub.why")}</p>
        <HubPrivacyChoices busy={busy} />
        <div className="flex flex-wrap gap-2">
          <button type="button" className={btn} onClick={() => setPreview(true)}>{t("hub.what")}</button>
          <button type="button" className={btn} onClick={() => window.open("https://timoncool.github.io/speech-studio/stats.html", "_blank", "noreferrer")}>{t("hub.stats")}</button>
          {tel?.install && <button type="button" className={btn} disabled={busy} onClick={() => run(resetInstall)}>{t("hub.reset")}</button>}
        </div>
      </section>
      <section className="space-y-2">
        <p className="text-[var(--color-muted)]">
          {hub?.source ? `${t("hub.feedSource")} ${hub.source} · ${new Date((hub.fetchedAt ?? 0) * 1000).toLocaleString(i18n.language)}` : t("hub.feedNever")}
        </p>
        <button type="button" className={btn} disabled={busy || !hub?.news.enabled || hub.saving} onClick={() => run(refreshHub)}>{t("hub.refresh")}</button>
      </section>
      {error && <p role="alert" className="text-[12px] text-[var(--color-warn)]">{error}</p>}
      {preview && <HubTelemetryPreview onClose={() => setPreview(false)} />}
    </div>
  );
}
