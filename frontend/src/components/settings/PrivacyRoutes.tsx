import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Cloud, HardDrive, Server } from "lucide-react";
import { api, type Selection } from "../../lib/api";
import { CLOUD_STAGES, consentKey, type CloudStage } from "../../lib/cloudConsent";
import { errorText } from "../../lib/voices";

/** Where each stage's text and audio go: this computer, the person's own server, or a cloud provider; and the
 * stages they allowed to go to the cloud, with a way to be asked again. */
export default function PrivacyRoutes() {
  const { t } = useTranslation();
  const [sel, setSel] = useState<Selection | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [pending, setPending] = useState<CloudStage | null>(null);
  useEffect(() => { api.capabilities().then((c) => setSel(c.selection ?? {}), (e: unknown) => setProblem(errorText(e))); }, []);
  const askAgain = (stage: CloudStage) => {
    setProblem(null);
    setPending(stage);
    const key = consentKey(stage);
    api.setSelection(key, "0").then((selection) => {
      if (selection[key] !== "0") setProblem(t("hub.saveFailed"));
      else setSel(selection);
    }, (e: unknown) => setProblem(errorText(e))).finally(() => setPending(null));
  };
  const director = sel?.llm_provider === "openrouter" ? "cloud" : sel?.llm_provider === "server" ? "server" : sel?.llm_provider === "agent" ? "agent" : "local";
  const icon = (where: "local" | "server" | "cloud") => where === "cloud" ? <Cloud size={13} className="text-[var(--color-warn)]" /> : where === "server" ? <Server size={13} className="text-[var(--color-accent-2)]" /> : <HardDrive size={13} className="text-[var(--color-accent)]" />;
  type RouteKey = "route_speech" | "route_listening" | "route_local" | `route_director_${typeof director}` | `route_assistant_${"agent" | "openrouter"}`;
  const routeKey = (stage: CloudStage | "local"): RouteKey =>
    stage === "director" ? `route_director_${director}` : stage === "assistant" ? `route_assistant_${sel?.assistant === "agent" ? "agent" : "openrouter"}` : `route_${stage}`;
  const rows: { stage: CloudStage | "local"; where: "local" | "server" | "cloud" | "choice" }[] = [
    { stage: "speech", where: "choice" },
    { stage: "listening", where: "choice" },
    { stage: "director", where: director === "agent" ? "local" : director },
    { stage: "assistant", where: sel?.assistant === "agent" ? "local" : "cloud" },
    { stage: "local", where: "local" },
  ];
  return (
    <section className="space-y-2">
      <h4 className="text-[11px] uppercase tracking-[0.14em] text-[var(--color-muted)]">{t("privacy.title")}</h4>
      <p className="text-[12px] text-[var(--color-muted)] leading-relaxed">{t("privacy.hint")}</p>
      {!sel && !problem && <p role="status">{t("uxprivacy.loading")}</p>}
      {sel && <div className="rounded-lg border border-[var(--color-border)] divide-y divide-[var(--color-border)] bg-[var(--color-surface-2)]/40">
        {rows.map(({ stage, where }) => {
          const allowed = stage !== "local" && sel?.[consentKey(stage)] === "1";
          return (
            <div key={stage} className="flex items-start gap-3 px-3 py-2">
              <span className="mt-0.5 shrink-0 inline-flex gap-1">{where === "choice" ? <>{icon("local")}{icon("cloud")}</> : icon(where)}</span>
              <div className="min-w-0 flex-1">
                <div className="text-[13px] font-medium">{t(`privacy.stage_${stage}`)}</div>
                <div className="text-[11px] leading-snug text-[var(--color-muted)]">{t(`privacy.${routeKey(stage)}`)}</div>
                {stage !== "local" && CLOUD_STAGES.includes(stage) && (allowed || where === "choice" || where === "cloud") && (
                  <div className="mt-1 flex flex-wrap items-baseline gap-x-2 text-[12px]">
                    <span>{allowed ? t("uxprivacy.allowed") : t("privacy.willAsk")}</span>
                    {allowed && <button type="button" disabled={pending !== null} onClick={() => askAgain(stage)}
                      className="underline text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-60">
                      {pending === stage ? t("uxprivacy.saving") : t("privacy.askAgain")}
                      <span className="sr-only"> {t(`privacy.stage_${stage}`)}</span>
                    </button>}
                  </div>
                )}
              </div>
            </div>
          );
        })}
      </div>}
      {problem && <p role="alert" className="text-[11px] text-[var(--color-warn)] break-words">{problem}</p>}
    </section>
  );
}
