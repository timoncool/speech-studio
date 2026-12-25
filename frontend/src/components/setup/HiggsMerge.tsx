import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { useTranslation } from "react-i18next";
import { Check, FileUp, FolderOpen, LoaderCircle, SlidersHorizontal, Square } from "lucide-react";
import { api, ApiError, JobCancelledError, type JobEvent } from "../../lib/api";
import {
  absoluteAdapterPath, higgsMerge, HIGGS_MODES, HIGGS_QUANTS,
  validHiggsName, validHiggsScale, type HiggsMergeMode, type HiggsMergeRequest, type HiggsMergeResult, type HiggsQuant,
} from "../../lib/higgsMerge";

const STORAGE = "speech-studio.higgs-merge.job";
const field = "min-w-0 bg-[var(--color-surface)] border border-[var(--color-border)] rounded-md px-2 py-1.5 text-[12px] focus:outline-none focus:border-[var(--color-accent)] disabled:opacity-50";
const button = "inline-flex items-center justify-center gap-1.5 rounded-md border border-[var(--color-border)] px-2.5 py-1.5 text-[11px] hover:border-[var(--color-accent)] disabled:opacity-40";

// The POST may finish while Settings is closed. The server's job queue ends with the app session.
type Tracking = { id: string | null; request?: HiggsMergeRequest; pending?: boolean; error?: string; storageError?: string };
const listeners = new Set<() => void>();
let tracking: Tracking | undefined;
function currentJob(): Tracking {
  if (!tracking) {
    try { tracking = { id: sessionStorage.getItem(STORAGE) }; }
    catch (e) { tracking = { id: null, storageError: errorText(e) }; }
  }
  return tracking;
}
function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}
function track(next: Tracking) {
  if (next.id !== currentJob().id) {
    try {
      if (next.id) sessionStorage.setItem(STORAGE, next.id);
      else sessionStorage.removeItem(STORAGE);
    } catch (e) { next.storageError = errorText(e); }
  }
  tracking = next;
  listeners.forEach(listener => listener());
}
function resultOf(value: unknown): HiggsMergeResult | null {
  if (!value || typeof value !== "object") return null;
  const r = value as Partial<HiggsMergeResult>;
  return typeof r.path === "string" && absoluteAdapterPath(r.path) &&
    typeof r.tensors === "number" && Number.isInteger(r.tensors) && r.tensors > 0
    ? { path: r.path, tensors: r.tensors } : null;
}
const errorText = (e: unknown) => e instanceof ApiError && e.detail ? e.detail : e instanceof Error ? e.message : String(e);

export default function HiggsMerge({ installed, activeQuant, selectedPath, saving, onApply }: {
  activeQuant: string;
  saving: boolean;
  installed: Partial<Record<HiggsQuant, boolean>>;
  selectedPath: string;
  onApply: (path: string) => Promise<unknown>;
}) {
  const { t, i18n } = useTranslation();
  const { id: job, request, pending, storageError, error: startError } = useSyncExternalStore(subscribe, currentJob);
  const [open, setOpen] = useState(!!job || !!pending || !!startError);
  const [adapter, setAdapter] = useState(request?.adapter ?? "");
  const [name, setName] = useState(request?.name ?? "");
  const [scale, setScale] = useState(String(request?.scale ?? 1));
  const [mode, setMode] = useState<HiggsMergeMode>(request?.mode ?? "delta_f32");
  const [preferred, setPreferred] = useState<HiggsQuant | undefined>(request?.quant);
  const action = useRef(false);
  const [event, setEvent] = useState<JobEvent | null>(null);
  const [result, setResult] = useState<HiggsMergeResult | null>(null);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const [finished, setFinished] = useState(false);
  const [retry, setRetry] = useState(0);
  const base = preferred ?? HIGGS_QUANTS.find(q => q === activeQuant) ?? "q8_0";
  const quant = installed[base] ? base : HIGGS_QUANTS.find(q => installed[q]) ?? base;
  const available = HIGGS_QUANTS.some(q => installed[q]);
  const valid = available && absoluteAdapterPath(adapter) && validHiggsName(name.trim()) && validHiggsScale(scale);

  useEffect(() => {
    if (!job) return;
    const controller = new AbortController();
    const { signal } = controller;
    const complete = (value: unknown) => {
      const merged = resultOf(value);
      if (merged) { setResult(merged); setError(""); }
      else setError(t("settings.higgsMergeInvalidResult"));
      setFinished(true);
    };
    const missing = () => {
      setError(t("settings.higgsMergeMissing"));
      setFinished(true);
    };
    const follow = async () => {
      if (!/^[0-9a-f]{12}$/.test(job)) return missing();
      const snapshot = await api.job(job);
      if (signal.aborted) return;
      if (snapshot.kind !== "higgs_merge" || snapshot.id !== job) return missing();
      if (snapshot.status === "done") return complete(snapshot.result);
      if (snapshot.status === "cancelled" || snapshot.status === "error") {
        setEvent({ type: snapshot.status });
        setError(snapshot.status === "error" ? snapshot.error || t("common.streamLost") : "");
        setFinished(true);
        return;
      }
      setEvent({ type: snapshot.status, msg: snapshot.msg ?? undefined,
        stage: snapshot.stage ?? undefined, pct: snapshot.pct ?? undefined });
      const value = await api.watchJob(job, e => {
        setEvent(e);
        if (e.type === "error") setFinished(true);
      }, signal);
      if (!signal.aborted) complete(value);
    };
    void follow().catch((e: unknown) => {
      if (signal.aborted) return;
      if (e instanceof JobCancelledError) {
        setEvent({ type: "cancelled" });
        setError("");
        setFinished(true);
      } else if (errorText(e).startsWith("404 ")) {
        missing();
      } else {
        // A transport failure can leave the job running. Keep its ID for reconnection.
        setError(errorText(e));
      }
    });
    return () => controller.abort();
  }, [job, retry, t]);

  const pick = async (folder: boolean) => {
    if (action.current) return;
    action.current = true;
    setBusy(true); setError("");
    try {
      const path = folder ? (await api.pickFolder()).dir : (await higgsMerge.pickFile()).file;
      if (path) { clearInputError(); setAdapter(path); }
    } catch (e) { setError(errorText(e)); }
    finally { action.current = false; setBusy(false); }
  };
  const clearInputError = () => {
    if (startError) track({ id: null });
    setError("");
  };
  const start = async () => {
    if (!valid || action.current || currentJob().pending || currentJob().id) return;
    const input = { quant, adapter: adapter.trim(), name: name.trim(), scale: Number(scale), mode };
    setError(""); setResult(null); setEvent(null); setFinished(false);
    track({ id: null, request: input, pending: true });
    try {
      const { job_id } = await higgsMerge.start(input);
      if (!job_id || !/^[0-9a-f]{12}$/.test(job_id)) throw new Error(t("settings.higgsMergeInvalidResult"));
      track({ id: job_id, request: input });
    } catch (e) { track({ id: null, request: input, error: errorText(e) }); }
  };
  const cancel = async () => {
    if (!job || !event || busy) return;
    setBusy(true);
    try { await api.cancelJob(job); }
    catch (e) { setError(errorText(e)); }
    finally { setBusy(false); }
  };
  const dismiss = () => {
    track({ id: null }); setEvent(null); setResult(null); setError(""); setFinished(false);
  };
  const apply = async () => {
    if (!result) return;
    setBusy(true); setError("");
    try { await onApply(result.path); }
    catch (e) { setError(errorText(e)); }
    finally { setBusy(false); }
  };
  const pct = event?.stage === "merge" ? event.pct : undefined;
  const number = new Intl.NumberFormat(i18n.resolvedLanguage || i18n.language, { maximumSignificantDigits: 17 });
  const modeLabels: Record<HiggsMergeMode, string> = {
    delta_f32: t("settings.higgsMergeModeDelta"),
    rankwise_f32: t("settings.higgsMergeModeRankwise"),
    rounded_bf16_delta: t("settings.higgsMergeModeRounded"),
  };
  return (
    <details className="rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] text-[12px]" open={open} onToggle={e => setOpen(e.currentTarget.open)}>
      <summary className="cursor-pointer px-2.5 py-2 font-medium">
        <span className="inline-flex items-center gap-1.5"><SlidersHorizontal size={14} />{t("settings.higgsMergeTitle")}</span>
      </summary>
      <div className="space-y-2 px-2.5 pb-2.5">
        {(job || pending) && request && <div className="space-y-1">
          <p className="break-all font-medium">{request.name} · {request.quant.toUpperCase()} · {modeLabels[request.mode]} · {t("settings.higgsMergeStrength", { value: number.format(request.scale) })}</p>
          <p className="break-all mono text-[11px] text-[var(--color-muted)]">{request.adapter}</p>
        </div>}
        {pending && <LoaderCircle size={13} className="animate-spin" aria-label={t("settings.higgsMergeRunning")} />}
        {!job && !pending && <fieldset disabled={busy} onChange={clearInputError} className="space-y-2">
          <p className="text-[11px] text-[var(--color-muted)]">{t("settings.higgsMergeHint")}</p>
          <label className="block space-y-1">
            <span>{t("settings.higgsMergeAdapter")}</span>
            <input value={adapter} onChange={e => setAdapter(e.target.value)} spellCheck={false} aria-invalid={!!adapter && !absoluteAdapterPath(adapter)} className={`w-full mono ${field}`} placeholder={t("settings.higgsMergePath")} />
            {adapter && !absoluteAdapterPath(adapter) && <span className="block text-[11px] text-[var(--color-warn)]">{t("settings.higgsMergePath")}</span>}
          </label>
          <div className="flex flex-wrap gap-1.5">
            <button type="button" className={button} onClick={() => void pick(false)}><FileUp size={13} />{t("settings.higgsMergeFile")}</button>
            <button type="button" className={button} onClick={() => void pick(true)}><FolderOpen size={13} />{t("settings.higgsMergeFolder")}</button>
          </div>
          <div className="grid grid-cols-2 gap-2">
            <label className="space-y-1"><span>{t("settings.higgsMergeBase")}</span>
              <select className={`w-full ${field}`} value={quant} onChange={e => setPreferred(e.target.value as HiggsQuant)}>
                {HIGGS_QUANTS.map(q => <option key={q} value={q} disabled={!installed[q]}>{q.toUpperCase()}{!installed[q] ? ` · ${t("settings.notInstalled")}` : ""}</option>)}
              </select>
            </label>
            <label className="space-y-1"><span>{t("settings.higgsMergeName")}</span>
              <input className={`w-full ${field}`} value={name} onChange={e => setName(e.target.value)} maxLength={80} spellCheck={false} />
            </label>
          </div>
          {!available && <p className="text-[11px] text-[var(--color-warn)]">{t("settings.higgsMergeInstall")}</p>}
          <div className="grid grid-cols-2 gap-2">
            <label className="space-y-1"><span>{t("settings.higgsMergeScale")}</span>
              <input className={`w-full ${field}`} type="number" min="-2" max="2" step="any" value={scale} aria-invalid={!validHiggsScale(scale)} onChange={e => setScale(e.target.value)} />
              {!validHiggsScale(scale) && <span className="block text-[11px] text-[var(--color-warn)]">{t("settings.higgsMergeScaleError")}</span>}
            </label>
            <label className="space-y-1"><span>{t("settings.higgsMergeMode")}</span>
              <select className={`w-full ${field}`} value={mode} onChange={e => setMode(e.target.value as HiggsMergeMode)}>
                {HIGGS_MODES.map(m => <option key={m} value={m}>{modeLabels[m]}</option>)}
              </select>
            </label>
          </div>
          {name && !validHiggsName(name.trim()) && <p className="text-[11px] text-[var(--color-warn)]">{t("settings.higgsMergeNameHint")}</p>}
          <button type="button" className={button} disabled={!valid || busy} onClick={() => void start()}><SlidersHorizontal size={13} />{t("settings.higgsMergeStart")}</button>
        </fieldset>}
        {job && <div className="space-y-1.5" aria-live="polite">
          {!finished && <><div className="flex items-center gap-1.5 text-[var(--color-muted)]"><LoaderCircle size={13} className="animate-spin" />
            {event?.msg || t("settings.higgsMergeRunning")}{typeof pct === "number" ? ` · ${number.format(pct)}%` : ""}</div>
            {typeof pct === "number" && <progress className="w-full accent-[var(--color-accent)]" max={100} value={pct} />}
            <button type="button" className={button} disabled={busy || !event || event.stage === "publish"} onClick={() => void cancel()}><Square size={12} />{t("common.cancel")}</button>
          </>}
          {event?.type === "cancelled" && <p>{t("settings.higgsMergeCancelled")}</p>}
          {result && <><p className="flex items-center gap-1.5"><Check size={14} />{t("settings.higgsMergeDone", { n: number.format(result.tensors) })}</p>
            <p className="mono break-all text-[11px] text-[var(--color-muted)]">{result.path}</p>
            <button type="button" className={button} disabled={busy || saving || selectedPath === result.path} onClick={() => void apply()}>{t("settings.higgsMergeApply")}</button>
          </>}
          {!finished && error && <div className="flex flex-wrap gap-1.5">
            <button type="button" className={button} onClick={() => { setError(""); setRetry(n => n + 1); }}>{t("settings.higgsMergeReconnect")}</button>
            <button type="button" className={button} onClick={dismiss}>{t("settings.higgsMergeForget")}</button>
          </div>}
          {finished && <button type="button" className={button} disabled={busy} onClick={dismiss}>{t("settings.higgsMergeDismiss")}</button>}
        </div>}
        {(error || startError) && <p role="alert" className="break-words text-[11px] text-[var(--color-danger,#ef4444)]">{error || startError}</p>}
        {storageError && <p role="alert" className="break-words text-[11px] text-[var(--color-warn)]">
          {t("settings.higgsMergeStorageError", { detail: storageError })}
        </p>}
      </div>
    </details>
  );
}
