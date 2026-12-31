import { useCallback, useEffect, useId, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Check, ChevronDown, Copy, FolderOpen, Loader2, Package, RefreshCw } from "lucide-react";
import { getCoded, postCoded, type GpuReport } from "../../lib/api";
import ProblemReportButton from "./ProblemReportButton";
import { errorText } from "../../lib/voices";

type Diagnostics = { text: string; report: { gpu: GpuReport } };

/** The system as the studio sees it (card, driver, CUDA, ffmpeg, components, missing DLLs, the latest log), to copy into
 * an issue or to pack with the activity journal for a bug report; keys never get in. */
export default function DiagnosticsPanel() {
  const { t } = useTranslation();
  const [diag, setDiag] = useState<Diagnostics | null>(null);
  const [loading, setLoading] = useState(true);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [copyError, setCopyError] = useState<string | null>(null);
  const [expanded, setExpanded] = useState(false);
  const actionsId = useId();
  const toggle = useRef<HTMLButtonElement>(null);
  const copyTimer = useRef<number | undefined>(undefined);
  const [problem, setProblem] = useState<string | null>(null);
  const [copied, setCopied] = useState(false);
  const [packing, setPacking] = useState(false);
  const [pack, setPack] = useState<string | null>(null);
  const load = useCallback(() => {
    setLoading(true);
    setLoadError(null);
    getCoded<Diagnostics>("/diagnostics").then(
      data => { setDiag(data); setCopyError(null); setCopied(false); },
      (error: unknown) => setLoadError(errorText(error)),
    ).finally(() => setLoading(false));
  }, []);
  useEffect(load, [load]);
  useEffect(() => () => window.clearTimeout(copyTimer.current), []);
  const copy = async () => {
    if (!diag) return;
    setCopied(false);
    setCopyError(null);
    try {
      await navigator.clipboard.writeText(diag.text);
      setCopied(true);
      window.clearTimeout(copyTimer.current);
      copyTimer.current = window.setTimeout(() => setCopied(false), 1500);
    } catch (error) {
      setCopyError(errorText(error));
    }
  };
  const makePack = async () => {
    setPacking(true);
    try { setPack((await postCoded<{ path: string }>("/diagnostics/report", {})).path); setProblem(null); } catch (e) { setProblem(errorText(e)); } finally { setPacking(false); }
  };
  const reveal = async (path?: string) => {
    try {
      if (path !== undefined) await postCoded("/diagnostics/report/reveal", { path });
      else await postCoded("/diagnostics/logs/reveal", {});
      setProblem(null);
    } catch (error) {
      setProblem(errorText(error));
    }
  };
  const btn = "inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40";
  return (
    <section className="mb-5 wrap-anywhere [&_:focus-visible]:outline-2 [&_:focus-visible]:outline-[var(--color-accent)]" data-settings-part="diagnostics">
      <h4 className="text-[11px] uppercase tracking-[0.14em] text-[var(--color-muted)] mb-2">{t("diag.title")}</h4>
      <div className="mb-3 flex flex-wrap items-center gap-3 text-[12px]">
        <ProblemReportButton label={t("diag.report")} gpu={diag?.report.gpu}
          className="inline-flex items-center gap-2 rounded-lg bg-[var(--color-accent)] px-3 py-2 font-semibold text-[var(--color-on-accent)] hover:brightness-105" />
        <details className="min-w-0 text-[var(--color-muted)]">
          <summary className="cursor-pointer hover:text-[var(--color-text)]">{t("uxdiagnostics.help")}</summary>
          <p className="mt-1 leading-relaxed">{t("diag.hint")}</p>
        </details>
      </div>
      <div className="mb-2 flex flex-wrap items-center gap-2">
        <button type="button" onClick={() => void copy()} disabled={!diag || loading} className={btn}>
          {copied ? <Check size={13} /> : <Copy size={13} />}
          <span role="status">{copied ? t("prefs.copied") : t("diag.copy")}</span>
        </button>
        <button type="button" onClick={load} disabled={loading} aria-label={t("diag.refresh")} title={t("diag.refresh")}
          className="rounded-lg p-2 text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-50">
          <RefreshCw size={14} className={loading ? "animate-spin" : undefined} />
        </button>
        {loading && <span role="status" className="text-[12px] text-[var(--color-muted)]">{t("uxdiagnostics.loading")}</span>}
      </div>
      {loadError && <p role="alert" className="mb-2 text-[12px] text-[var(--color-warn)] wrap-anywhere">{t("uxdiagnostics.loadError", { reason: loadError })}</p>}
      {copyError && <p role="alert" className="mb-2 text-[12px] text-[var(--color-warn)] wrap-anywhere">{t("uxdiagnostics.copyError", { reason: copyError })}</p>}
      {diag && <pre tabIndex={0} className="max-h-72 overflow-auto rounded-lg border border-[var(--color-border)] bg-[var(--color-surface)] p-2 mono text-[11px] leading-snug whitespace-pre-wrap wrap-anywhere">{diag.text}</pre>}
      <div className="my-2" onKeyDown={event => {
        if (expanded && event.key === "Escape") {
          event.stopPropagation();
          setExpanded(false);
          toggle.current?.focus();
        }
      }}>
        <button type="button" ref={toggle} aria-expanded={expanded} aria-controls={actionsId} onClick={() => setExpanded(!expanded)}
          className="inline-flex items-center gap-1 py-1 text-[12px] text-[var(--color-muted)] hover:text-[var(--color-text)]">
          <ChevronDown size={14} className={expanded ? "rotate-180" : undefined} />{t("uxdiagnostics.more")}
        </button>
        <div id={actionsId} hidden={!expanded}>
          <div className="mt-1 flex flex-wrap gap-2">
            <button type="button" onClick={() => void makePack()} disabled={packing} className={btn}>{packing ? <Loader2 size={13} className="animate-spin" /> : <Package size={13} />}{t("diag.pack")}</button>
            <button type="button" onClick={() => void reveal()} className={btn}><FolderOpen size={13} />{t("diag.logs")}</button>
          </div>
        </div>
      </div>
      {pack && (
        <p role="status" className="mb-2 flex flex-wrap items-center gap-2 text-[11px]">
          <span className="text-[var(--color-muted)]">{t("diag.packed")}</span>
          <span className="mono break-all">{pack}</span>
          <button type="button" onClick={() => void reveal(pack)} className="inline-flex items-center gap-1 underline text-[var(--color-muted)] hover:text-[var(--color-text)]"><FolderOpen size={12} />{t("diag.show")}</button>
        </p>
      )}
      {problem && <p role="alert" className="mb-2 mono text-[11px] text-[var(--color-warn)] break-words">{problem}</p>}
    </section>
  );
}
