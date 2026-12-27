import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Languages, Loader2, Save, X } from "lucide-react";
import samples from "../../data/voiceTransferSamples.json";
import { named } from "../../lib/a11y";
import { api, ApiError, JobCancelledError, type VoiceEntry } from "../../lib/api";
import { useEscapeLayer } from "../../lib/escape";
import i18n from "../../lib/i18n";
import { openSettings } from "../../lib/settingsNav";
import { playSfx } from "../../lib/sfx";
import { useStore } from "../../store";
import { errorText, voiceLabel } from "../../lib/voices";
import TransferDialog from "./TransferDialog";
import { dropTransferDraft, readTransferDraft, transferKey, writeTransferDraft } from "./transferDraft";

type TransferLanguage = keyof typeof samples;
const languages = Object.keys(samples) as TransferLanguage[];

const field = "w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2.5 py-1.5 text-[13px] focus:border-[var(--color-accent)] focus:outline-none disabled:opacity-60";
const secondary = "inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40";
const primary = "inline-flex items-center gap-1.5 px-3 py-1.5 rounded-md bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[12px] font-semibold disabled:opacity-40";

function suggestedName(voice: string, lang: TransferLanguage) {
  const base = Array.from(voice).slice(0, 45).join("").trimEnd();
  return `${base} ${lang.toUpperCase()}`;
}

type Props = { source: VoiceEntry; onClose: () => void; onKept: (name: string) => void };

export default function VoiceTransfer(props: Props) {
  const sessionKey = transferKey(props.source);
  // Do not dismiss this layer when closing a native select.
  useEscapeLayer(() => {});
  return <TransferDialog sessionKey={sessionKey}><TransferSession key={sessionKey} {...props} /></TransferDialog>;
}

function cancelAbandonedJob(id: string) {
  void api.cancelJob(id).catch((e: unknown) => {
    useStore.getState().pushActivity(i18n.t("jobs.cancelFailed", { id, error: errorText(e) }), "error");
  });
}

function TransferSession({ source, onClose, onKept }: Props) {
  const { t, i18n } = useTranslation();
  const label = voiceLabel(source);
  const display = new Intl.DisplayNames([i18n.resolvedLanguage ?? i18n.language], { type: "language" });
  const sourceKey = transferKey(source);
  const [saved] = useState(() => readTransferDraft(sourceKey));
  const [lang, setLang] = useState<TransferLanguage>(() =>
    saved && Object.hasOwn(samples, saved.lang) && saved.lang !== source.card.lang
      ? saved.lang as TransferLanguage : source.card.lang === "zh" ? "en" : "zh");
  const [texts, setTexts] = useState<Record<string, string>>(() => saved?.texts ?? {});
  const text = texts[lang] ?? samples[lang];
  const [name, setName] = useState(() => saved?.name ?? suggestedName(label, lang));
  const [preview, setPreview] = useState<string | null>(null);
  const [busy, setBusy] = useState<"generate" | "save" | null>(null);
  const [jobId, setJobId] = useState<string | null>(null);
  const [stopping, setStopping] = useState(false);
  const [status, setStatus] = useState("");
  const [error, setError] = useState<{ detail: string; missingModel?: boolean } | null>(null);
  const active = useRef(true);
  const ownedJob = useRef<string | null>(null);
  useLayoutEffect(() => {
    active.current = true;
    return () => {
      active.current = false;
      if (ownedJob.current) cancelAbandonedJob(ownedJob.current);
    };
  }, []);
  useLayoutEffect(() => {
    writeTransferDraft(sourceKey, { lang, texts, name });
  }, [sourceKey, lang, texts, name]);

  const changeLang = (next: TransferLanguage) => {
    setLang(next);
    if (name === suggestedName(label, lang)) setName(suggestedName(label, next));
    setPreview(null);
    setStatus("");
    setError(null);
  };

  const generate = async () => {
    setBusy("generate");
    setStatus("");
    setError(null);
    setPreview(null);
    const kind = "voice_transfer";
    const jobLabel = t("jobs.kind.voice_transfer");
    let admitted: string | null = null;
    const publishProgress = (stage: string, msg: string, pct: number | null = null, running = false) => {
      const store = useStore.getState();
      const current = store.progress;
      if (admitted && (current.jobId === admitted || !current.stage || current.stage === "done" ||
        current.stage === "error" || (active.current && running))) store.setProgress(stage, msg, pct, admitted);
    };
    const finishProgress = (stage: "done" | "error", msg: string) => {
      const store = useStore.getState();
      if (admitted && store.progress.jobId === admitted) store.setProgress(stage, msg, null, admitted);
      else if (admitted || !active.current || stage === "error") store.pushActivity(msg, stage);
    };
    try {
      const { job_id } = await api.voiceTransfer(source.name, lang, text.trim());
      admitted = job_id;
      ownedJob.current = job_id;
      publishProgress(kind, "");
      if (active.current) setJobId(job_id);
      else cancelAbandonedJob(job_id);
      const result = (await api.watchJob(job_id, (event) => {
        if (event.type === "progress" || event.type === "running" || event.type === "queued") {
          publishProgress(event.stage || kind, event.msg || "", event.pct ?? null, event.type !== "queued");
          if (active.current && event.msg) setStatus(event.msg);
        }
      })) as { id: string };
      finishProgress("done", t("bridge.jobDone", { kind: jobLabel }));
      if (!active.current) return;
      playSfx("success");
      setPreview(result.id);
    } catch (e) {
      if (e instanceof JobCancelledError) {
        const cancelled = t("jobs.cancelledKind", { kind: jobLabel });
        finishProgress("done", cancelled);
        if (!active.current) return;
        setStatus(cancelled);
      } else {
        const detail = e instanceof Error ? e.message : String(e);
        finishProgress("error", t("bridge.jobFailed", { kind: jobLabel, error: detail }));
        if (!active.current) return;
        playSfx("error");
        setStatus("");
        setError({ detail: errorText(e), missingModel: e instanceof ApiError && e.code === "transfer_model_missing" });
      }
    } finally {
      ownedJob.current = null;
      if (active.current) {
        setJobId(null);
        setStopping(false);
        setBusy(null);
      }
    }
  };

  const stop = async () => {
    if (!jobId || stopping) return;
    setStopping(true);
    try {
      await api.cancelJob(jobId);
    } catch (e) {
      setError({ detail: errorText(e) });
      setStopping(false);
    }
  };

  const save = async () => {
    if (!preview) return;
    setBusy("save");
    setError(null);
    try {
      const { voice } = await api.voiceTransferKeep(preview, name.trim());
      if (active.current) {
        dropTransferDraft(sourceKey);
        onKept(voice.name);
      }
    } catch (e) {
      setError({ detail: errorText(e) });
    } finally {
      setBusy(null);
    }
  };

  return (
    <>
        <div className="flex items-center justify-between gap-3">
          <h2 id="voice-transfer-title" className="flex items-center gap-2 font-semibold"><Languages size={17} className="text-[var(--color-accent)]" />{t("voices.transfer")}</h2>
          <button type="button" onClick={onClose} disabled={!!busy} {...named(t("a11y.close"))} className="p-1 text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-40"><X size={16} /></button>
        </div>
        <p className="text-[12px] text-[var(--color-muted)]">{t("voices.transferHint", { name: label })}</p>
        <label className="block space-y-1 text-[12px] text-[var(--color-muted)]">
          <span>{t("voices.transferLanguage")}</span>
          <select value={lang} onChange={(e) => changeLang(e.target.value as TransferLanguage)} disabled={!!busy} className={field}>
            {languages.filter((code) => code !== source.card.lang).map((code) => <option key={code} value={code}>{display.of(code) ?? code}</option>)}
          </select>
        </label>
        <label className="block space-y-1 text-[12px] text-[var(--color-muted)]">
          <span>{t("voices.designSample")}</span>
          <textarea lang={lang} value={text} rows={3} maxLength={240} disabled={!!busy} className={`${field} resize-y`} onChange={(e) => { const value = e.target.value; setTexts(cur => ({ ...cur, [lang]: value })); setPreview(null); setStatus(""); setError(null); }} />
        </label>
        <div className="flex flex-wrap items-center gap-2">
          <button type="button" onClick={() => void generate()} disabled={!!busy || !text.trim()} className={preview ? secondary : primary}>
            {busy === "generate" ? <Loader2 size={14} className="animate-spin" /> : <Languages size={14} />}{t(preview ? "voices.designAgain" : "voices.transferGenerate")}
          </button>
          {jobId && <button type="button" onClick={() => void stop()} disabled={stopping} className={secondary}>{t(stopping ? "jobs.cancelling" : "jobs.cancel")}</button>}
          {!preview && <span role="status" className="text-[12px] text-[var(--color-muted)]">{stopping ? t("jobs.cancelling") : status || (busy === "generate" ? t("voices.transferWorking") : "")}</span>}
        </div>
        {preview && (
          <div className="space-y-3 border-t border-[var(--color-border)] pt-3">
            <audio key={preview} controls preload="metadata" src={api.voiceTransferSampleUrl(preview)} aria-label={t("voices.transferPreview")}
              onError={() => setError({ detail: t("voices.transferPlaybackError") })} className="block w-full" />
            <label className="block space-y-1 text-[12px] text-[var(--color-muted)]">
              <span>{t("voices.designName")}</span>
              <input value={name} onChange={(e) => setName(e.target.value)} maxLength={48} disabled={!!busy} className={field} />
            </label>
            <button type="button" onClick={() => void save()} disabled={!!busy || !name.trim()} className={primary}>
              {busy === "save" ? <Loader2 size={14} className="animate-spin" /> : <Save size={14} />}{t("voices.designKeep")}
            </button>
          </div>
        )}
        {error && (
          <div className="space-y-2">
            <p role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{error.detail}</p>
            {error.missingModel && <button type="button" onClick={() => { onClose(); openSettings("models"); }} className={secondary}>{t("prefs.sections.models")}</button>}
          </div>
        )}
    </>
  );
}
