import { useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Bug, CheckCircle2, ExternalLink, HelpCircle, Lightbulb, Loader2, X } from "lucide-react";
import { apiFetch, BASE, type GpuReport } from "../../lib/api";
import { issueReportUrl } from "../../lib/links";
import { appVersion } from "../../lib/appVersion";
import { useEscapeLayer } from "../../lib/escape";
import { named } from "../../lib/a11y";

type Kind = "bug" | "idea" | "question";
type Filed = { number: number; url: string };
type FailureBody = { error?: unknown; detail?: unknown; retry_after_s?: unknown };

const KINDS: { id: Kind; icon: typeof Bug }[] = [
  { id: "bug", icon: Bug },
  { id: "idea", icon: Lightbulb },
  { id: "question", icon: HelpCircle },
];

// The server trims empty fields and reads only kind/what/steps/expected here; min length 10 keeps an issue body
// meaningful, matching what the hub's client refuses.
const MIN_CHARS = 10;

export default function ProblemReportDialog({ open, onClose: requestClose, gpu }: { open: boolean; onClose: () => void; gpu?: GpuReport | null }) {
  const { t } = useTranslation();
  const [kind, setKind] = useState<Kind>("bug");
  const [what, setWhat] = useState("");
  const [steps, setSteps] = useState("");
  const [expected, setExpected] = useState("");
  const [busy, setBusy] = useState(false);
  const submitting = useRef(false);
  const [error, setError] = useState<{ code: string; detail: string; retryAfterS?: number } | null>(null);
  const [filed, setFiled] = useState<Filed | null>(null);
  const onClose = () => {
    if (!submitting.current) requestClose();
  };
  useEscapeLayer(onClose, open);
  if (!open) {
    if (filed) {
      setFiled(null);
      setKind("bug");
      setWhat("");
      setSteps("");
      setExpected("");
      setError(null);
    }
    return null;
  }

  const version = appVersion();
  const trimmedWhat = what.trim();
  const submitReady = trimmedWhat.length >= MIN_CHARS;

  const switchKind = (next: Kind) => {
    setKind(next);
    setSteps("");
    setExpected("");
  };

  const submit = async () => {
    if (submitting.current || !submitReady) return;
    submitting.current = true;
    setBusy(true);
    setError(null);
    try {
      const body: Record<string, string> = { kind, what: trimmedWhat };
      if (kind !== "question") {
        if (steps.trim()) body.steps = steps.trim();
        if (expected.trim()) body.expected = expected.trim();
      }
      // apiFetch keeps the window's mark; coded() would drop retry_after_s, so the rate-limit message parses here.
      const r = await apiFetch(`${BASE}/hub/report-problem`, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });
      if (r.ok) {
        setFiled(await r.json() as Filed);
        return;
      }
      const text = await r.text();
      let payload: FailureBody | null = null;
      try { payload = JSON.parse(text) as FailureBody; } catch { payload = null; }
      setError({
        code: typeof payload?.error === "string" ? payload.error : `http_${r.status}`,
        detail: typeof payload?.detail === "string" ? payload.detail : text,
        retryAfterS: typeof payload?.retry_after_s === "number" ? payload.retry_after_s : undefined,
      });
    } catch (e) {
      setError({ code: "hub_unreachable", detail: e instanceof Error ? e.message : String(e) });
    } finally {
      submitting.current = false;
      setBusy(false);
    }
  };

  const box = "w-full resize-y bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1.5 text-[13px] text-[var(--color-text)] placeholder:text-[var(--color-muted)] focus:border-[var(--color-accent)] focus:outline-none";
  const field = (label: string, value: string, setValue: (v: string) => void, rows: number, required: boolean, placeholder: string) => (
    <label className="block space-y-1 text-[12px]">
      <span className="text-[var(--color-muted)]">{label}{required && <span className="text-[var(--color-warn)]"> *</span>}</span>
      <textarea value={value} rows={rows} disabled={busy} placeholder={placeholder} onChange={(e) => setValue(e.target.value)} className={box} />
    </label>
  );

  return (
    <div className="fixed inset-0 z-[70] grid place-items-center glass-scrim anim-fade" onClick={(e) => { e.stopPropagation(); onClose(); }}>
      {filed ? (
        <div role="dialog" aria-modal="true" aria-label={t("report.successTitle")} className="w-[min(94vw,460px)] rounded-xl glass-panel anim-pop p-5 space-y-4" onClick={(e) => e.stopPropagation()}>
          <div className="flex items-start gap-3">
            <CheckCircle2 size={20} className="shrink-0 mt-0.5" style={{ color: "var(--color-good)" }} />
            <div className="min-w-0 flex-1">
              <h2 className="font-semibold text-[15px]">{t("report.successTitle")}</h2>
              <p className="mt-1.5 text-[13px] leading-relaxed text-[var(--color-muted)] break-words">
                {t("report.successBody", { number: filed.number })}{" "}
                <a href={filed.url} target="_blank" rel="noreferrer" className="text-[var(--color-accent)] hover:underline break-all">#{filed.number}</a>
              </p>
            </div>
            <button type="button" onClick={onClose} className="shrink-0 p-1.5 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(t("a11y.close"))}><X size={16} /></button>
          </div>
          <div className="flex justify-end">
            <button type="button" onClick={onClose} className="px-3.5 py-1.5 rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] text-[13px] text-[var(--color-text)] hover:border-[var(--color-accent)] transition-colors">{t("common.done")}</button>
          </div>
        </div>
      ) : (
        <form role="dialog" aria-modal="true" aria-label={t("report.title")} className="w-[min(94vw,560px)] rounded-xl glass-panel anim-pop p-5 space-y-3" onClick={(e) => e.stopPropagation()}
          onSubmit={(e) => { e.preventDefault(); void submit(); }}>
          <div className="flex items-center gap-2">
            <h2 className="font-semibold">{t("report.title")}</h2>
            <span className="mono text-[11px] text-[var(--color-muted)]">v{version}</span>
            <button type="button" onClick={onClose} disabled={busy} className="ml-auto p-1.5 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-40" {...named(t("a11y.close"))}><X size={16} /></button>
          </div>
          <div className="flex gap-1.5" role="radiogroup" aria-label={t("report.kindLabel")}>
            {KINDS.map(({ id, icon: Icon }) => (
              <button key={id} type="button" role="radio" aria-checked={kind === id} disabled={busy} onClick={() => switchKind(id)}
                className={`inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border text-[12px] transition-colors disabled:opacity-40 ${kind === id ? "border-[var(--color-accent)] bg-[var(--color-accent)]/15 text-[var(--color-text)]" : "border-[var(--color-border)] bg-[var(--color-surface-2)] text-[var(--color-muted)] hover:text-[var(--color-text)]"}`}>
                <Icon size={13} />{t(`report.kind.${id}`)}
              </button>
            ))}
          </div>
          <p className="text-[12px] leading-relaxed text-[var(--color-muted)]">{t("report.intro")}</p>
          {kind === "bug" && field(t("report.whatLabel"), what, setWhat, 4, true, t("report.whatPlaceholder"))}
          {kind === "idea" && field(t("report.ideaWhatLabel"), what, setWhat, 4, true, t("report.ideaWhatPlaceholder"))}
          {kind === "question" && field(t("report.questionLabel"), what, setWhat, 4, true, t("report.questionPlaceholder"))}
          {kind === "bug" && field(t("report.stepsLabel"), steps, setSteps, 3, false, t("report.stepsPlaceholder"))}
          {kind === "bug" && field(t("report.expectedLabel"), expected, setExpected, 2, false, t("report.expectedPlaceholder"))}
          {kind === "idea" && field(t("report.howLabel"), steps, setSteps, 2, false, t("report.howPlaceholder"))}
          {kind === "idea" && field(t("report.examplesLabel"), expected, setExpected, 2, false, t("report.examplesPlaceholder"))}
          {!submitReady && trimmedWhat.length > 0 && (
            <p className="text-[11px] text-[var(--color-warn)]">{t("report.tooShort", { min: MIN_CHARS })}</p>
          )}
          {error && (
            <div className="rounded-lg border border-[var(--color-bad)]/40 bg-[var(--color-bad)]/10 px-3 py-2 space-y-1">
              <p role="alert" className="text-[12px] font-medium" style={{ color: "var(--color-bad)" }}>
                {error.code === "report_refused" && t("report.error.refused")}
                {error.code === "report_rate_limited" && t("report.error.rateLimited", { minutes: Math.max(1, Math.ceil((error.retryAfterS ?? 0) / 60)) })}
                {error.code === "hub_not_configured" && t("report.error.hubNotConfigured")}
                {error.code === "hub_busy" && t("report.error.hubBusy")}
                {error.code === "hub_unreachable" && t("report.error.hubUnreachable")}
                {!["report_refused", "report_rate_limited", "hub_not_configured", "hub_busy", "hub_unreachable"].includes(error.code) && t("report.error.unknown", { code: error.code })}
              </p>
              {error.detail && <p className="mono text-[10px] text-[var(--color-muted)] break-words">{error.detail}</p>}
            </div>
          )}
          <div className="flex items-center justify-between gap-2 pt-1">
            <a href={issueReportUrl(version, gpu)} target="_blank" rel="noreferrer" className="inline-flex items-center gap-1.5 text-[11px] text-[var(--color-muted)] hover:text-[var(--color-accent)] transition-colors">
              <ExternalLink size={11} />{t("report.githubFallback")}
            </a>
            <div className="flex gap-2">
              <button type="button" onClick={onClose} disabled={busy} className="px-3.5 py-1.5 rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] text-[13px] text-[var(--color-text)] hover:border-[var(--color-accent)] disabled:opacity-40 transition-colors">{t("common.cancel")}</button>
              <button type="submit" disabled={busy || !submitReady} className="inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[13px] font-semibold hover:brightness-105 disabled:opacity-50 transition">
                {busy && <Loader2 size={13} className="animate-spin" />}{t("report.submit")}
              </button>
            </div>
          </div>
        </form>
      )}
    </div>
  );
}
