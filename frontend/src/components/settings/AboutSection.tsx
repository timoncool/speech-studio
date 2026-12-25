import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Bug, Check, CodeXml, Copy, ExternalLink, FolderOpen, Globe, HandHeart, Scale, Send, Star, Tag } from "lucide-react";
import { api, type AppPaths, type GpuReport } from "../../lib/api";
import { DONATE, LINKS } from "../../lib/links";
import { appVersion } from "../../lib/appVersion";
import ProblemReportDialog from "./ProblemReportDialog";

// Handles are identical in every language and are not prose, so they are literals here, not t() keys.
const HANDLE = { telegram: "@nerual_dreming", neuroport: "@neuroport", x: "@nerualdreming", github: "timoncool" };
const CURRENCIES = "RUB · USD · EUR";

function PathRow({ label, path }: { label: string; path: string }) {
  const { t } = useTranslation();
  const [copied, setCopied] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const copy = async () => {
    setError(null);
    try {
      await navigator.clipboard.writeText(path);
      setCopied(true);
      window.setTimeout(() => setCopied(false), 1200);
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    }
  };
  return (
    <div className="px-3 py-2">
      <div className="flex items-center gap-2">
        <span className="w-40 shrink-0 text-[12px] text-[var(--color-muted)]">{label}</span>
        <span className="mono text-[11px] truncate flex-1 min-w-0" title={path}>{path}</span>
        <button type="button" onClick={() => { void copy(); }} aria-label={t("prefs.copyPath")} title={copied ? t("prefs.copied") : t("prefs.copyPath")}
          className="shrink-0 p-1 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)]">
          {copied ? <Check size={13} className="text-[var(--color-accent)]" /> : <Copy size={13} />}
        </button>
      </div>
      {error && <p role="alert" className="mt-1 mono text-[10px] text-[var(--color-warn)] break-words">{error}</p>}
    </div>
  );
}

// «О программе»: версия, ссылки на репозиторий, ишью и лицензии, где лежат данные, автор и поддержка.
export default function AboutSection() {
  const { t, i18n } = useTranslation();
  const [paths, setPaths] = useState<AppPaths | null>(null);
  const [pathsError, setPathsError] = useState<string | null>(null);
  const [gpu, setGpu] = useState<GpuReport | null>(null);
  const [reportOpen, setReportOpen] = useState(false);
  const donatePage = `https://timoncool.github.io/speech-studio/donate.html?from=app&lang=${encodeURIComponent((i18n.language || "en").slice(0, 2))}`;
  useEffect(() => {
    api.setupStatus().then((status) => setGpu(status.gpu), (e: unknown) => console.error("[ERROR] the report link goes without the graphics card:", e));
  }, []);
  useEffect(() => {
    api.appPaths()
      .then(setPaths)
      .catch((e: unknown) => setPathsError(t("prefs.pathsFailed", { error: e instanceof Error ? e.message : String(e) })));
  }, [t]);

  const link = "inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] text-[12px] text-[var(--color-text)] hover:border-[var(--color-accent)] transition-colors";
  const heading = "text-[11px] uppercase tracking-[0.14em] text-[var(--color-muted)] mb-2";
  return (
    <div className="max-w-2xl space-y-6">
      <div className="flex items-center gap-3">
        <img src="/favicon.svg" alt="" width={36} height={36} className="rounded-lg" />
        <div>
          <div className="font-semibold text-[16px]">{t("app.name")} <span className="mono text-[12px] font-normal text-[var(--color-muted)]">v{appVersion()}</span></div>
          <div className="text-[13px] text-[var(--color-muted)]">{t("app.tagline")}</div>
        </div>
      </div>

      <section>
        <h4 className={heading}>{t("prefs.links")}</h4>
        <div className="flex flex-wrap gap-2">
          <a href={LINKS.repo} target="_blank" rel="noreferrer" className={link}><CodeXml size={13} />{t("prefs.repo")}</a>
          <button type="button" onClick={() => setReportOpen(true)} className={link}><Bug size={13} />{t("prefs.reportProblem")}</button>
          <a href={LINKS.releases} target="_blank" rel="noreferrer" className={link}><Tag size={13} />{t("prefs.releases")}</a>
          <a href={LINKS.license} target="_blank" rel="noreferrer" className={link}><Scale size={13} />{t("prefs.license")}</a>
          <a href={LINKS.modelLicenses} target="_blank" rel="noreferrer" className={link}><ExternalLink size={13} />{t("prefs.modelLicenses")}</a>
        </div>
      </section>

      <section>
        <h4 className={`${heading} flex items-center gap-1.5`}><FolderOpen size={12} />{t("prefs.dataTitle")}</h4>
        <p className="mb-2 text-[12px] text-[var(--color-muted)]">{t("prefs.dataHint")}</p>
        {pathsError && <p role="alert" className="mono text-[11px] text-[var(--color-warn)] break-words">{pathsError}</p>}
        {paths && (
          <div className="rounded-lg border border-[var(--color-border)] divide-y divide-[var(--color-border)] bg-[var(--color-surface-2)]/40">
            <PathRow label={t("prefs.dataDir")} path={paths.data_dir} />
            <PathRow label={t("prefs.projectsDir")} path={paths.projects_dir} />
            <PathRow label={t("prefs.modelsDir")} path={paths.models_dir} />
          </div>
        )}
      </section>

      <section>
        <h4 className={heading}>{t("help.donateTitle")}</h4>
        <p className="text-[12px] leading-relaxed text-[var(--color-muted)]">
          {t("help.madeBy")} <a className="text-[var(--color-text)] hover:text-[var(--color-accent)]" href={DONATE.telegram} target="_blank" rel="noreferrer">Nerual Dreming</a> — {t("help.founder")} <a className="text-[var(--color-text)] hover:text-[var(--color-accent)]" href="https://artgeneration.me" target="_blank" rel="noreferrer">ArtGeneration.me</a>
        </p>
        <p className="mt-2 text-[12px] leading-relaxed text-[var(--color-muted)]">{t("help.supportLine")}</p>
        <div className="mt-2.5 grid gap-2.5 sm:grid-cols-2">
          <a href="https://app.lava.top/timoncool" target="_blank" rel="noreferrer"
            className="rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] p-3 hover:border-[var(--color-accent)] transition-colors">
            <div className="flex items-center justify-between gap-2">
              <span className="inline-flex items-center gap-1.5 text-[13px] font-medium"><Globe size={13} className="text-[var(--color-accent)]" />{t("help.donateAnyCountry")}</span>
              <ExternalLink size={12} className="text-[var(--color-muted)] shrink-0" />
            </div>
            <div className="mt-1.5 text-[11px] font-medium text-[var(--color-text)]">{t("help.donateAnyCountryMeta")}</div>
            <div className="text-[11px] text-[var(--color-muted)]">{CURRENCIES}</div>
            <div className="mt-1 text-[11px] leading-relaxed text-[var(--color-muted)]">{t("help.donateAnyCountryMethods")}</div>
          </a>
          <a href={DONATE.boosty} target="_blank" rel="noreferrer"
            className="rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] p-3 hover:border-[var(--color-accent)] transition-colors">
            <div className="flex items-center justify-between gap-2">
              <span className="inline-flex items-center gap-1.5 text-[13px] font-medium"><HandHeart size={13} className="text-[var(--color-accent)]" />{t("help.donateRussiaCis")}</span>
              <ExternalLink size={12} className="text-[var(--color-muted)] shrink-0" />
            </div>
            <div className="mt-1.5 text-[11px] font-medium text-[var(--color-text)]">{t("help.donateRussiaCisMeta")}</div>
            <div className="mt-1 text-[11px] leading-relaxed text-[var(--color-muted)]">{t("help.donateRussiaCisMethods")}</div>
          </a>
        </div>
        <div className="mt-2">
          <a href={donatePage} target="_blank" rel="noreferrer"
            className="inline-flex items-center gap-1.5 text-[12px] font-medium text-[var(--color-text)] underline decoration-[var(--color-border)] underline-offset-4 hover:text-[var(--color-accent)] transition-colors">
            {t("help.supportPageButton")}
            <ExternalLink size={12} aria-hidden="true" />
          </a>
        </div>
        <p className="mt-1.5 text-[11px] text-[var(--color-muted)]">{t("help.supportThanks")}</p>
        <div className="mt-2.5 flex flex-wrap gap-1.5">
          <a href={DONATE.telegram} target="_blank" rel="noreferrer" className="inline-flex items-center gap-1 px-2 py-1 rounded-md border border-[var(--color-border)] bg-[var(--color-surface-2)] text-[11px] hover:border-[var(--color-accent)] transition-colors"><Send size={11} />Telegram<span className="text-[var(--color-muted)]"> · </span><span className="mono">{HANDLE.telegram}</span></a>
          <a href="https://t.me/neuroport" target="_blank" rel="noreferrer" className="inline-flex items-center gap-1 px-2 py-1 rounded-md border border-[var(--color-border)] bg-[var(--color-surface-2)] text-[11px] hover:border-[var(--color-accent)] transition-colors"><Send size={11} />Telegram<span className="text-[var(--color-muted)]"> · </span><span className="mono">{HANDLE.neuroport}</span></a>
          <a href={DONATE.x} target="_blank" rel="noreferrer" className="inline-flex items-center gap-1 px-2 py-1 rounded-md border border-[var(--color-border)] bg-[var(--color-surface-2)] text-[11px] hover:border-[var(--color-accent)] transition-colors"><Send size={11} />X<span className="text-[var(--color-muted)]"> · </span><span className="mono">{HANDLE.x}</span></a>
          <a href={DONATE.github} target="_blank" rel="noreferrer" className="inline-flex items-center gap-1 px-2 py-1 rounded-md border border-[var(--color-border)] bg-[var(--color-surface-2)] text-[11px] hover:border-[var(--color-accent)] transition-colors"><Star size={11} />GitHub<span className="text-[var(--color-muted)]"> · </span><span className="mono">{HANDLE.github}</span></a>
        </div>
      </section>
      <ProblemReportDialog open={reportOpen} onClose={() => setReportOpen(false)} gpu={gpu} />
    </div>
  );
}
