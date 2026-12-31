import { useEffect, useState } from "react";
import { useTranslation } from "react-i18next";
import { Check, Copy, ExternalLink, FolderOpen, Scale, Tag } from "lucide-react";
import { api, type AppPaths } from "../../lib/api";
import { LINKS } from "../../lib/links";
import AboutBlocks from "../shell/AboutBlocks";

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
    <div className="@container px-3 py-2">
      <div className="flex flex-wrap items-center gap-2">
        <span className="w-full @[420px]:w-40 shrink-0 text-[12px] text-[var(--color-muted)]">{label}</span>
        <span className="mono text-[12px] wrap-anywhere flex-1 min-w-0" title={path}>{path}</span>
        <button type="button" onClick={() => { void copy(); }} aria-label={`${t("prefs.copyPath")}: ${label}`} title={copied ? t("prefs.copied") : t("prefs.copyPath")}
          className="shrink-0 p-2 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)]">
          {copied ? <Check size={13} className="text-[var(--color-accent)]" /> : <Copy size={13} />}
        </button>
        <span role="status" className="sr-only">{copied && t("prefs.copied")}</span>
      </div>
      {error && <p role="alert" className="mt-1 mono text-[10px] text-[var(--color-warn)] break-words">{error}</p>}
    </div>
  );
}

// «О программе»: версия, ссылки на репозиторий, ишью и лицензии, где лежат данные, автор и поддержка.
export default function AboutSection() {
  const { t } = useTranslation();
  const [paths, setPaths] = useState<AppPaths | null>(null);
  const [pathsError, setPathsError] = useState<string | null>(null);
  useEffect(() => {
    api.appPaths()
      .then(setPaths)
      .catch((e: unknown) => setPathsError(t("prefs.pathsFailed", { error: e instanceof Error ? e.message : String(e) })));
  }, [t]);

  const link = "inline-flex min-h-9 items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] text-[12px] text-[var(--color-text)] hover:border-[var(--color-accent)] transition-colors";
  const heading = "text-[11px] uppercase tracking-[0.14em] text-[var(--color-muted)] mb-2";
  return (
    <div className="max-w-2xl space-y-6 wrap-anywhere">
      <AboutBlocks prefix="settings-" />

      <section>
        <h4 className={heading}>{t("prefs.links")}</h4>
        <div className="flex flex-wrap gap-2">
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
    </div>
  );
}
