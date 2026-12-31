import { useCallback, useId, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Bug, CheckCircle2, ExternalLink, HelpCircle, Lightbulb, Loader2, X } from "lucide-react";
import { apiFetch, BASE, type GpuReport } from "../../lib/api";
import { LINKS, reportTemplate } from "../../lib/links";
import { previewRequest, validPreview, type Draft, type Kind, type Preview } from "../../lib/reportPreview";
import { appVersion } from "../../lib/appVersion";
import { useEscapeLayer } from "../../lib/escape";
import { named } from "../../lib/a11y";
import FieldDictation from "../FieldDictation";
import { byPerson, PERSON_ONLY } from "../../lib/person";

type Filed = { number: number; url: string };
type FailureBody = { error?: unknown; retry_after_s?: unknown };

const KINDS: { id: Kind; icon: typeof Bug }[] = [
  { id: "bug", icon: Bug },
  { id: "idea", icon: Lightbulb },
  { id: "question", icon: HelpCircle },
];

const MIN_CHARS = 10;
const releaseVersion = /^(?!0\.0\.0$)\d+\.\d+\.\d+$/;
function formatGpu(gpu: Record<string, string>) {
  return Object.entries(gpu).map(([field, value]) => {
    switch (field) {
      case "vendor": case "backend": return value.toUpperCase();
      case "vram_gb": return `VRAM: ${value} GB`;
      case "compute": return `Compute: ${value}`;
      default: return `${field}: ${value}`;
    }
  }).join(" · ");
}
const empty = { what: "", steps: "", expected: "" };
type DraftText = Omit<Draft, "kind">;
const initialDrafts = { bug: empty, idea: empty, question: empty };

function validReceipt(data: Partial<Filed> | null): data is Filed {
  return typeof data?.number === "number" && Number.isSafeInteger(data.number) && data.number > 0
    && data.url === `${LINKS.issues}/${data.number}`;
}

export default function ProblemReportDialog({ open, onClose: requestClose, gpu }: { open: boolean; onClose: () => void; gpu?: GpuReport | null }) {
  const { t, i18n } = useTranslation();
  const [kind, setKind] = useState<Kind>("bug");
  // Drafts are separate; the two form options stay as chosen until a successful submission.
  const [drafts, setDrafts] = useState<Record<Kind, DraftText>>(initialDrafts);
  const { what, steps, expected } = drafts[kind];
  const reportId = useId();
  const whatArea = useRef<HTMLTextAreaElement>(null);
  const stepsArea = useRef<HTMLTextAreaElement>(null);
  const expectedArea = useRef<HTMLTextAreaElement>(null);
  const [busy, setBusy] = useState(false);
  const [invalid, setInvalid] = useState(false);
  const [dictating, setDictating] = useState<string | null>(null);
  const trackDictation = useCallback((target: string, active: boolean) => {
    setDictating(previous => active ? target : previous === target ? null : previous);
  }, []);
  useLayoutEffect(() => {
    if (invalid) whatArea.current?.focus();
  }, [invalid]);
  const [includeLog, setIncludeLog] = useState(true);
  const [prefill, setPrefill] = useState(true);
  const [preview, setPreview] = useState<Preview | null>(null);
  const [language, setLanguage] = useState(i18n.language);
  const submitting = useRef(false);
  const revision = useRef(0);
  const session = useRef(0);
  const [error, setError] = useState<{ code: string; retryAfterS?: number } | null>(null);
  const [filed, setFiled] = useState<Filed | null>(null);
  const onClose = () => {
    if (!submitting.current) requestClose();
  };
  const layer = useRef<HTMLDivElement>(null);
  const closeButton = useRef<HTMLButtonElement>(null);
  useEscapeLayer(onClose, open, true, layer);
  useLayoutEffect(() => {
    if (!open) return;
    if (busy) layer.current?.focus();
    else closeButton.current?.focus();
  }, [open, busy, preview, filed]);
  useLayoutEffect(() => () => {
    session.current++;
  }, [open]);
  useLayoutEffect(() => () => {
    revision.current++;
  }, [open, i18n.language]);
  if (language !== i18n.language) {
    setLanguage(i18n.language);
    setPreview(null);
  }
  if (!open) {
    if (invalid) setInvalid(false);
    if (preview) setPreview(null);
    if (filed) {
      setIncludeLog(true);
      setPrefill(true);
      setFiled(null);
      setKind("bug");
      setDrafts(initialDrafts);
      setError(null);
    }
    return null;
  }

  const currentVersion = appVersion();
  const version = releaseVersion.test(currentVersion) ? currentVersion : "";
  const draft = { kind, what, steps, expected };
  const github = reportTemplate(draft, prefill, version, gpu);

  const switchKind = (next: Kind) => {
    if (next === kind) return;
    setInvalid(false);
    setKind(next);
    revision.current++;
    setError(null);
  };

  const submit = async () => {
    if (submitting.current || dictating) return;
    if (!preview && Array.from(what.trim()).length < MIN_CHARS) {
      if (invalid) whatArea.current?.focus();
      else setInvalid(true);
      return;
    }
    const action = preview ? "confirm" : "preview";
    const started = revision.current;
    const opened = session.current;
    submitting.current = true;
    setBusy(true);
    setError(null);
    try {
      const body = preview ? { action, token: preview.token } : previewRequest(draft, includeLog);
      const r = await apiFetch(`${BASE}/hub/report-problem`, { method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(body) });
      const data = await r.json();
      if (opened !== session.current || (!preview && started !== revision.current)) return;
      if (r.ok) {
        if (preview) {
          if (!validReceipt(data)) {
            setPreview(null);
            setError({ code: "hub_unreachable" });
            return;
          }
          setFiled(data);
        } else if (validPreview(data, kind, includeLog)) {
          setPreview(data);
        } else {
          setError({ code: "hub_unreachable" });
        }
        return;
      }
      setPreview(null);
      const payload = data as FailureBody;
      const known = ["report_refused", "report_rate_limited", "hub_not_configured", "hub_busy", "hub_unreachable", "report_stale", "report_forbidden"];
      setError({
        code: typeof payload?.error === "string" && known.includes(payload.error) ? payload.error : `http_${r.status}`,
        retryAfterS: typeof payload?.retry_after_s === "number" ? payload.retry_after_s : undefined,
      });
    } catch {
      if (opened === session.current && (preview || started === revision.current)) {
        setPreview(null);
        setError({ code: "hub_unreachable" });
      }
    } finally {
      submitting.current = false;
      setBusy(false);
    }
  };

  const box = "resize-y bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md pl-2 pb-2 text-[13px] text-[var(--color-text)] placeholder:text-[var(--color-muted)] focus:border-[var(--color-accent)] focus:outline-none";
  const fields = { what: whatArea, steps: stepsArea, expected: expectedArea };
  const field = (key: keyof DraftText, label: string, rows: number, placeholder: string) => {
    const area = fields[key];
    const value = drafts[kind][key];
    const change = (text: string) => {
      revision.current++;
      if (invalid && key === "what" && Array.from(text.trim()).length >= MIN_CHARS) setInvalid(false);
      setDrafts(current => ({ ...current, [kind]: { ...current[kind], [key]: text } }));
      setError(null);
    };
    const id = `${reportId}-${key}`;
    const required = key === "what";
    const hasError = required && invalid;
    const target = kind + ":" + key;
    return <div className="space-y-1 text-[12px]">
      <label htmlFor={id} className="block text-[var(--color-muted)]">{label}{required && <span className="font-medium text-[var(--color-text)]"> {t("report.requiredNote")}</span>}</label>
      <div className="dictation-field">
        <textarea id={id} ref={area} required={required} aria-invalid={hasError || undefined}
          aria-describedby={hasError ? id + "-error" : undefined}
          style={hasError ? { borderColor: "var(--color-bad)" } : undefined}
          value={value} rows={rows} disabled={busy} placeholder={placeholder}
          onChange={e => change(e.target.value)} className={box} />
        <span {...PERSON_ONLY} className="contents" onClickCapture={event => { if (!byPerson(event)) event.stopPropagation(); }}>
          <FieldDictation inset area={area} value={value} onChange={change} targetKey={target} onActivity={trackDictation}
            disabled={busy || (dictating !== null && dictating !== target)} />
        </span>
      </div>
      {hasError && <p role="alert" id={id + "-error"} className="text-[var(--color-bad)]">{t("report.tooShort", { min: MIN_CHARS })}</p>}
    </div>;
  };

  return (
    <div ref={layer} tabIndex={-1} className="fixed inset-0 z-[70] flex items-center justify-center glass-scrim anim-fade wrap-anywhere" onClick={(e) => { e.stopPropagation(); onClose(); }}>
      {filed ? (
        <div role="dialog" aria-modal="true" aria-label={t("report.successTitle")} className="w-[94%] max-w-[460px] max-h-[94%] overflow-y-auto overscroll-contain rounded-xl glass-panel anim-pop p-5 space-y-4" onClick={(e) => e.stopPropagation()}>
          <div className="flex items-start gap-3">
            <CheckCircle2 size={20} className="shrink-0 mt-0.5" style={{ color: "var(--color-good)" }} />
            <div className="min-w-0 flex-1">
              <h2 className="font-semibold text-[15px]">{t("report.successTitle")}</h2>
              <p className="mt-1.5 text-[13px] leading-relaxed text-[var(--color-muted)] break-words">
                {t("report.successBody", { number: filed.number })}{" "}
                <a href={filed.url} target="_blank" rel="noreferrer" className="text-[var(--color-accent)] hover:underline break-all">#{filed.number}</a>
              </p>
            </div>
            <button ref={closeButton} type="button" onClick={onClose} className="shrink-0 p-1.5 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(t("a11y.close"))}><X size={16} /></button>
          </div>
          <div className="flex justify-end">
            <button type="button" onClick={onClose} className="px-3.5 py-1.5 rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] text-[13px] text-[var(--color-text)] hover:border-[var(--color-accent)] transition-colors">{t("common.done")}</button>
          </div>
        </div>
      ) : (
        <form noValidate role="dialog" aria-modal="true" aria-label={preview ? t("report.review") : t("report.title")} className="w-[94%] max-w-[560px] max-h-[94%] overflow-y-auto overscroll-contain rounded-xl glass-panel anim-pop p-3 sm:p-5 space-y-3 [&_:focus-visible]:outline-2 [&_:focus-visible]:outline-[var(--color-accent)]" onClick={(e) => e.stopPropagation()}
          onSubmit={(e) => { e.preventDefault(); e.stopPropagation(); if (!preview) void submit(); }}>
          <div className="flex items-center gap-2">
            <div className="flex min-w-0 flex-wrap items-baseline gap-x-2">
              <h2 className="font-semibold">{preview ? t("report.review") : t("report.title")}</h2>
              {version && <span className="mono text-[11px] text-[var(--color-muted)]">v{version}</span>}
            </div>
            <button ref={closeButton} type="button" onClick={onClose} disabled={busy} className="ml-auto shrink-0 p-1.5 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-40" {...named(t("a11y.close"))}><X size={16} /></button>
          </div>
          {error && (
            <div className="rounded-lg border border-[var(--color-bad)]/40 bg-[var(--color-bad)]/10 px-3 py-2 space-y-1">
              <p role="alert" className="text-[12px] font-medium" style={{ color: "var(--color-bad)" }}>
                {error.code === "report_refused" && t("report.error.refused")}
                {error.code === "report_rate_limited" && t("report.error.rateLimited", { minutes: Math.max(1, Math.ceil((error.retryAfterS ?? 0) / 60)) })}
                {error.code === "hub_not_configured" && t("report.error.hubNotConfigured")}
                {error.code === "hub_busy" && t("report.error.hubBusy")}
                {error.code === "hub_unreachable" && t("report.error.hubUnreachable")}
                {error.code === "report_stale" && t("report.stale")}
                {error.code === "report_forbidden" && t("report.forbidden")}
                {error.code.startsWith("http_") && t("report.error.unknown", { code: error.code })}
              </p>
              {error.code === "report_refused" || error.code === "hub_not_configured" || error.code === "report_forbidden" || error.code === "report_rate_limited" ? (
                <button type="button" className="text-[12px] underline underline-offset-4" onClick={() => whatArea.current?.focus()}>{t("report.editDraft")}</button>
              ) : (
                <button type="submit" disabled={busy || dictating !== null} className="text-[12px] underline underline-offset-4 disabled:opacity-50">{t("uxreport.retry")}</button>
              )}
            </div>
          )}
          {preview ? (
            <div className="space-y-3 text-[13px]">
              <h3 className="font-semibold">{t("report.publicContent")}</h3>
              <p className="text-[12px] text-[var(--color-muted)]">{t("report.formatNotice")}</p>
              <div className="rounded-lg bg-[var(--color-surface-2)] p-3 space-y-2">
                <strong>{t(`report.kind.${preview.public.kind}`)}</strong>
                <p className="whitespace-pre-wrap">{preview.public.what}</p>
                {preview.public.steps && <div>
                  <strong>{kind === "idea" ? t("report.howLabel") : t("report.stepsLabel")}</strong>
                  <p className="whitespace-pre-wrap">{preview.public.steps}</p>
                </div>}
                {preview.public.expected && <div>
                  <strong>{kind === "idea" ? t("report.examplesLabel") : t("report.expectedLabel")}</strong>
                  <p className="whitespace-pre-wrap">{preview.public.expected}</p>
                </div>}
                <p className="border-t border-[var(--color-border)] pt-2 text-[12px] text-[var(--color-muted)]">
                  {releaseVersion.test(preview.public.version) && <>{t("report.versionLabel")}: {preview.public.version} · </>}{preview.public.os}
                </p>
                {Object.keys(preview.public.gpu).length > 0 && <p className="text-[12px] text-[var(--color-muted)]">
                  {t("report.deviceInfo")}: {formatGpu(preview.public.gpu)}
                </p>}
                {preview.public.log && <pre className="whitespace-pre-wrap text-[11px]">{preview.public.log}</pre>}
                {includeLog && !preview.public.log && <p>{t("report.emptyLog")}</p>}
              </div>
              <h3 className="font-semibold">{t("report.hubOnly")}</h3>
              <div className="space-y-1 text-[12px] text-[var(--color-muted)]">
                <p>{t("prefs.uiLanguage")}: {preview.technical.ui_lang.toUpperCase()} · {preview.technical.app}/{preview.technical.schema}
                  {Object.keys(preview.technical.gpu).length > 0 && " · " + t("report.deviceInfo") + ": " + formatGpu(preview.technical.gpu)}
                </p>
                <p>{t("report.installId")}: {t(preview.technical.install ? "report.included" : "report.excluded")} · {t("report.machineId")}: {t(preview.technical.machine ? "report.included" : "report.excluded")}</p>
                <p>{t("report.identifiers")}</p>
              </div>
              <button type="button" disabled={busy} className="text-[var(--color-accent)] hover:underline" onClick={() => setPreview(null)}>{t("report.editDraft")}</button>
            </div>
          ) : (
          <>
          <div className="flex flex-wrap gap-1.5" role="radiogroup" aria-label={t("report.kindLabel")}>
            {KINDS.map(({ id, icon: Icon }, index) => (
              <button key={id} type="button" role="radio" aria-checked={kind === id} disabled={busy}
                tabIndex={kind === id ? 0 : -1} onClick={() => switchKind(id)}
                onKeyDown={event => {
                  const step = { ArrowLeft: -1, ArrowUp: -1, ArrowRight: 1, ArrowDown: 1 }[event.key];
                  if (!step || event.altKey || event.ctrlKey || event.metaKey) return;
                  event.preventDefault();
                  event.stopPropagation();
                  const next = (index + step + KINDS.length) % KINDS.length;
                  switchKind(KINDS[next].id);
                  event.currentTarget.parentElement?.querySelectorAll<HTMLButtonElement>('[role="radio"]')[next]?.focus();
                }}
                className={`inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border text-[12px] transition-colors disabled:opacity-40 ${kind === id ? "border-[var(--color-accent)] bg-[var(--color-accent)]/15 text-[var(--color-text)]" : "border-[var(--color-border)] bg-[var(--color-surface-2)] text-[var(--color-muted)] hover:text-[var(--color-text)]"}`}>
                <Icon size={13} />{t(`report.kind.${id}`)}
              </button>
            ))}
          </div>
          {kind === "bug" && field("what", t("report.whatLabel"), 4, t("report.whatPlaceholder"))}
          {kind === "idea" && field("what", t("report.ideaWhatLabel"), 4, t("report.ideaWhatPlaceholder"))}
          {kind === "question" && field("what", t("report.questionLabel"), 4, t("report.questionPlaceholder"))}
          {kind === "bug" && field("steps", t("report.stepsLabel"), 3, t("report.stepsPlaceholder"))}
          {kind === "bug" && field("expected", t("report.expectedLabel"), 2, t("report.expectedPlaceholder"))}
          {kind === "idea" && field("steps", t("report.howLabel"), 2, t("report.howPlaceholder"))}
          {kind === "idea" && field("expected", t("report.examplesLabel"), 2, t("report.examplesPlaceholder"))}
          <section className="space-y-1.5 text-[12px]">
          <h3 className="font-semibold">{t("uxreport.contents")}</h3>
          <label className="flex items-start gap-2 text-[12px]">
            <input type="checkbox" checked={includeLog} disabled={busy} onChange={event => setIncludeLog(event.target.checked)} />
            {t("report.includeLog")}
          </label>
          <p>{t("report.intro")}</p>
          </section>
          <section className="space-y-1.5 rounded-lg bg-[var(--color-surface-2)] p-2.5 text-[12px]">
          <p id={reportId + "-external"}>{t("uxreport.external")}</p>
          <label className="flex items-start gap-2 text-[12px]">
            <input type="checkbox" checked={prefill} disabled={busy} onChange={event => setPrefill(event.target.checked)} />
            {t("report.githubPrefill")}
          </label>
          {github.omitted && <p role="status" className="text-[12px] text-[var(--color-muted)]">{t("report.cleanTemplate")}</p>}
          <a href={busy || dictating ? undefined : github.url} aria-disabled={busy || dictating !== null} aria-describedby={reportId + "-external"} target="_blank" rel="noreferrer" className="inline-flex items-center gap-1.5 min-h-8 underline underline-offset-4 text-[var(--color-text)] hover:text-[var(--color-accent)] transition-colors">
            <ExternalLink className="shrink-0" size={13} aria-hidden="true" />{t("report.githubFallback")}
          </a>
          </section>
          </>
          )}
          <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
            {!preview && <p className="flex-1 min-w-32 text-[12px] text-[var(--color-muted)]">{t("uxreport.check")}</p>}
            <div className="ml-auto flex flex-wrap gap-2">
              <button type="button" onClick={onClose} disabled={busy} className="px-3.5 py-1.5 rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] text-[13px] text-[var(--color-text)] hover:border-[var(--color-accent)] disabled:opacity-40 transition-colors">{t("common.cancel")}</button>
              <button key={preview ? "confirm" : "preview"} type={preview ? "button" : "submit"} disabled={busy || dictating !== null}
                onClick={preview ? (event) => { if (event.detail <= 1) void submit(); } : undefined}
                className="inline-flex items-center gap-1.5 px-3.5 py-1.5 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[13px] font-semibold hover:brightness-105 disabled:opacity-50 transition">
                {busy && <Loader2 size={13} className="animate-spin" />}{preview ? t("report.submit") : t("report.review")}
              </button>
            </div>
          </div>
        </form>
      )}
    </div>
  );
}
