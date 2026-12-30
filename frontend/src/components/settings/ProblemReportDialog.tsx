import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Bug, CheckCircle2, ExternalLink, HelpCircle, Lightbulb, Loader2, X } from "lucide-react";
import { apiFetch, BASE, type GpuReport } from "../../lib/api";
import { reportTemplate } from "../../lib/links";
import { previewRequest, validPreview, type Kind, type Preview } from "../../lib/reportPreview";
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

export default function ProblemReportDialog({ open, onClose: requestClose, gpu }: { open: boolean; onClose: () => void; gpu?: GpuReport | null }) {
  const { t, i18n } = useTranslation();
  const [kind, setKind] = useState<Kind>("bug");
  const [what, setWhat] = useState("");
  const [steps, setSteps] = useState("");
  const [expected, setExpected] = useState("");
  const whatArea = useRef<HTMLTextAreaElement>(null);
  const stepsArea = useRef<HTMLTextAreaElement>(null);
  const expectedArea = useRef<HTMLTextAreaElement>(null);
  const [busy, setBusy] = useState(false);
  const [includeLog, setIncludeLog] = useState(false);
  const [prefill, setPrefill] = useState(false);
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
    if (preview) setPreview(null);
    if (includeLog) setIncludeLog(false);
    if (prefill) setPrefill(false);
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
  const submitReady = Array.from(trimmedWhat).length >= MIN_CHARS;
  const draft = { kind, what, steps, expected };
  const github = reportTemplate(draft, prefill, version, gpu);

  const switchKind = (next: Kind) => {
    if (next === kind) return;
    setKind(next);
    setSteps("");
    setExpected("");
    setIncludeLog(false);
    setPrefill(false);
    setError(null);
  };

  const submit = async () => {
    if (submitting.current || !submitReady) return;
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
          if (!Number.isSafeInteger(data?.number) || typeof data?.url !== "string" || !/^https:\/\//.test(data.url)) {
            setPreview(null);
            setError({ code: "hub_unreachable" });
            return;
          }
          setFiled(data as Filed);
        } else if (validPreview(data, kind, includeLog)) {
          setPreview(data);
          setPrefill(false);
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

  const box = "w-full resize-y bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1.5 text-[13px] text-[var(--color-text)] placeholder:text-[var(--color-muted)] focus:border-[var(--color-accent)] focus:outline-none";
  const fields = {
    what: { area: whatArea, value: what, setValue: setWhat },
    steps: { area: stepsArea, value: steps, setValue: setSteps },
    expected: { area: expectedArea, value: expected, setValue: setExpected },
  };
  const field = (key: keyof typeof fields, label: string, rows: number, placeholder: string) => {
    const { area, value, setValue } = fields[key];
    const change = (text: string) => {
      revision.current++;
      setValue(text);
      setPrefill(false);
    };
    return <div className="flex items-end gap-1">
      <label className="min-w-0 flex-1 space-y-1 text-[12px]">
        <span className="text-[var(--color-muted)]">{label}{key === "what" && <span className="text-[var(--color-warn)]"> *</span>}</span>
        <textarea ref={area} value={value} rows={rows} disabled={busy} placeholder={placeholder}
          onChange={e => change(e.target.value)} className={box} />
      </label>
      <span {...PERSON_ONLY} className="contents" onClickCapture={event => { if (!byPerson(event)) event.stopPropagation(); }}>
        <FieldDictation area={area} value={value} onChange={change} targetKey={kind + ":" + key} disabled={busy} />
      </span>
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
        <form role="dialog" aria-modal="true" aria-label={t("report.title")} className="w-[94%] max-w-[560px] max-h-[94%] overflow-y-auto overscroll-contain rounded-xl glass-panel anim-pop p-5 space-y-3" onClick={(e) => e.stopPropagation()}
          onSubmit={(e) => { e.preventDefault(); if (!preview) void submit(); }}>
          <div className="flex items-center gap-2">
            <h2 className="font-semibold">{t("report.title")}</h2>
            <span className="mono text-[11px] text-[var(--color-muted)]">v{version}</span>
            <button ref={closeButton} type="button" onClick={onClose} disabled={busy} className="ml-auto shrink-0 p-1.5 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-40" {...named(t("a11y.close"))}><X size={16} /></button>
          </div>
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
                <pre className="whitespace-pre-wrap text-[11px]">{JSON.stringify({
                  version: preview.public.version, os: preview.public.os, gpu: preview.public.gpu,
                }, null, 2)}</pre>
                {preview.public.log && <pre className="whitespace-pre-wrap text-[11px]">{preview.public.log}</pre>}
                {includeLog && !preview.public.log && <p>{t("report.emptyLog")}</p>}
              </div>
              <h3 className="font-semibold">{t("report.hubOnly")}</h3>
              <p className="text-[12px] text-[var(--color-muted)]">{t("report.identifiers")}</p>
              <pre className="whitespace-pre-wrap text-[11px]">{JSON.stringify(preview.technical, null, 2)}</pre>
              <button type="button" disabled={busy} className="text-[var(--color-accent)] hover:underline" onClick={() => setPreview(null)}>{t("report.editDraft")}</button>
            </div>
          ) : (
          <>
          <div className="flex flex-wrap gap-1.5" role="radiogroup" aria-label={t("report.kindLabel")}>
            {KINDS.map(({ id, icon: Icon }) => (
              <button key={id} type="button" role="radio" aria-checked={kind === id} disabled={busy} onClick={() => switchKind(id)}
                className={`inline-flex items-center gap-1.5 px-2.5 py-1.5 rounded-lg border text-[12px] transition-colors disabled:opacity-40 ${kind === id ? "border-[var(--color-accent)] bg-[var(--color-accent)]/15 text-[var(--color-text)]" : "border-[var(--color-border)] bg-[var(--color-surface-2)] text-[var(--color-muted)] hover:text-[var(--color-text)]"}`}>
                <Icon size={13} />{t(`report.kind.${id}`)}
              </button>
            ))}
          </div>
          <p className="text-[12px] leading-relaxed text-[var(--color-muted)]">{t("report.intro")}</p>
          {kind === "bug" && field("what", t("report.whatLabel"), 4, t("report.whatPlaceholder"))}
          {kind === "idea" && field("what", t("report.ideaWhatLabel"), 4, t("report.ideaWhatPlaceholder"))}
          {kind === "question" && field("what", t("report.questionLabel"), 4, t("report.questionPlaceholder"))}
          {kind === "bug" && field("steps", t("report.stepsLabel"), 3, t("report.stepsPlaceholder"))}
          {kind === "bug" && field("expected", t("report.expectedLabel"), 2, t("report.expectedPlaceholder"))}
          {kind === "idea" && field("steps", t("report.howLabel"), 2, t("report.howPlaceholder"))}
          {kind === "idea" && field("expected", t("report.examplesLabel"), 2, t("report.examplesPlaceholder"))}
          {!submitReady && trimmedWhat.length > 0 && (
            <p className="text-[11px] text-[var(--color-warn)]">{t("report.tooShort", { min: MIN_CHARS })}</p>
          )}
          <label className="flex items-start gap-2 text-[12px]">
            <input type="checkbox" checked={includeLog} disabled={busy} onChange={event => setIncludeLog(event.target.checked)} />
            {t("report.includeLog")}
          </label>
          <label className="flex items-start gap-2 text-[12px]">
            <input type="checkbox" checked={prefill} disabled={busy} onChange={event => setPrefill(event.target.checked)} />
            {t("report.githubPrefill")}
          </label>
          {github.omitted && <p role="status" className="text-[12px] text-[var(--color-warn)]">{t("report.cleanTemplate")}</p>}
          </>
          )}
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
            </div>
          )}
          <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
            <a href={busy ? undefined : github.url} aria-disabled={busy} target="_blank" rel="noreferrer" className="inline-flex items-center gap-1.5 text-[11px] text-[var(--color-muted)] hover:text-[var(--color-accent)] transition-colors">
              <ExternalLink size={11} />{t("report.githubFallback")}
            </a>
            <div className="flex flex-wrap gap-2">
              <button type="button" onClick={onClose} disabled={busy} className="px-3.5 py-1.5 rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] text-[13px] text-[var(--color-text)] hover:border-[var(--color-accent)] disabled:opacity-40 transition-colors">{t("common.cancel")}</button>
              <button key={preview ? "confirm" : "preview"} type={preview ? "button" : "submit"} disabled={busy || !submitReady}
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
