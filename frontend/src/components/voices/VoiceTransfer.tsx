import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Languages, Loader2, Save, X } from "lucide-react";
import samples from "../../data/voiceTransferSamples.json";
import { named } from "../../lib/a11y";
import { api, ApiError, JobCancelledError, type VoiceEntry } from "../../lib/api";
import { useEscapeLayer } from "../../lib/escape";
import { openSettings } from "../../lib/settingsNav";
import { playSfx } from "../../lib/sfx";
import { useStore } from "../../store";
import { errorText, voiceLabel } from "../../lib/voices";
import TransferDialog from "./TransferDialog";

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
  const { name, revision, audio_revision } = props.source;
  return <TransferSession key={JSON.stringify([name, revision, audio_revision])} {...props} />;
}

function TransferSession({ source, onClose, onKept }: Props) {
  const { t, i18n } = useTranslation();
  const label = voiceLabel(source);
  const display = new Intl.DisplayNames([i18n.resolvedLanguage ?? i18n.language], { type: "language" });
  const [lang, setLang] = useState<TransferLanguage>(source.card.lang === "zh" ? "en" : "zh");
  const [text, setText] = useState(samples[lang]);
  const [name, setName] = useState(() => suggestedName(label, lang));
  const [preview, setPreview] = useState<string | null>(null);
  const [audio, setAudio] = useState("");
  const [editingClip, setEditingClip] = useState(false);
  const [clip, setClip] = useState("");
  const [sampleFirst, setSampleFirst] = useState(false);
  const [revealed, setRevealed] = useState(false);
  const blind = !!preview && !!clip && !revealed;
  useEffect(() => () => { if (clip) URL.revokeObjectURL(clip); }, [clip]);
  const [linked, setLinked] = useState(false);
  const [variant, setVariant] = useState("");
  const parent = source.card.variant_of || source.name;
  const session = useRef<AbortController | null>(null);
  useEffect(() => {
    const controller = new AbortController();
    session.current = controller;
    return () => controller.abort();
  }, []);
  useEffect(() => () => { if (audio) URL.revokeObjectURL(audio); }, [audio]);
  const [busy, setBusy] = useState<"generate" | "save" | null>(null);
  const [jobId, setJobId] = useState<string | null>(null);
  const [stopping, setStopping] = useState(false);
  const [status, setStatus] = useState("");
  const [error, setError] = useState<{ detail: string; missingModel?: boolean } | null>(null);
  useEscapeLayer(() => { if (!busy) onClose(); });

  const changeLang = (next: TransferLanguage) => {
    setClip("");
    setLang(next);
    setText(samples[next]);
    setName(suggestedName(label, next));
    setPreview(null);
    setStatus("");
    setError(null);
  };

  const generate = async () => {
    const controller = session.current;
    if (!controller || controller.signal.aborted || busy) return;
    setBusy("generate");
    setStatus("");
    setError(null);
    setPreview(null);
    const kind = "voice_transfer";
    const jobLabel = t("jobs.kind.voice_transfer");
    try {
      const { job_id } = await api.voiceTransfer(source.name, lang, text.trim());
      if (controller.signal.aborted) return;
      setJobId(job_id);
      useStore.getState().setProgress(kind, "", null);
      const result = (await api.watchJob(job_id, (event) => {
        if (event.type === "progress" || event.type === "running" || event.type === "queued") {
          useStore.getState().setProgress(event.stage || kind, event.msg || "", event.pct ?? null);
          if (event.msg) setStatus(event.msg);
        }
      }, controller.signal)) as { id: string };
      if (controller.signal.aborted) return;
      if (!result || typeof result.id !== "string" || !result.id.trim()) throw new ApiError("invalid_response", "id");
      const blob = await api.voiceTransferAudio(result.id, "sample", controller.signal);
      if (controller.signal.aborted) return;
      setAudio(URL.createObjectURL(blob));
      setSampleFirst(Math.random() < 0.5);
      setRevealed(false);
      useStore.getState().setProgress("done", t("bridge.jobDone", { kind: jobLabel }), null);
      playSfx("success");
      setPreview(result.id);
    } catch (e) {
      if (controller.signal.aborted) return;
      if (e instanceof JobCancelledError) {
        const cancelled = t("jobs.cancelledKind", { kind: jobLabel });
        useStore.getState().setProgress("done", cancelled, null);
        setStatus(cancelled);
      } else {
        const detail = e instanceof Error ? e.message : String(e);
        useStore.getState().setProgress("error", t("bridge.jobFailed", { kind: jobLabel, error: detail }), null);
        playSfx("error");
        setStatus("");
        setError({ detail: errorText(e), missingModel: e instanceof ApiError && e.code === "transfer_model_missing" });
      }
    } finally {
      setJobId(null);
      setStopping(false);
      setBusy(null);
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
    if (!preview || blind || busy || !name.trim() || (linked && !variant.trim())) return;
    setBusy("save");
    setError(null);
    try {
      const link = linked ? { variant_of: parent, variant: variant.trim() } : undefined;
      const { voice } = await api.voiceTransferKeep(preview, name.trim(), link);
      if (session.current && !session.current.signal.aborted) onKept(voice.name);
    } catch (e) {
      setError({ detail: errorText(e) });
    } finally {
      setBusy(null);
    }
  };

  return (
    <div className="fixed inset-0 z-[70] grid place-items-center glass-scrim anim-fade" onClick={(e) => { e.stopPropagation(); if (!busy) onClose(); }}>
      <div role="dialog" aria-modal="true" aria-labelledby="voice-transfer-title" className="w-[min(94vw,500px)] max-h-[90vh] space-y-4 overflow-y-auto rounded-xl glass-panel anim-pop p-5" onClick={(e) => e.stopPropagation()}>
        <div className="flex items-center justify-between gap-3">
          <h2 id="voice-transfer-title" className="flex items-center gap-2 font-semibold"><Languages size={17} className="text-[var(--color-accent)]" />{t("voices.transfer")}</h2>
          <button type="button" onClick={onClose} disabled={!!busy} {...named(t("a11y.close"))} className="p-1 text-[var(--color-muted)] hover:text-[var(--color-text)] disabled:opacity-40"><X size={16} /></button>
        </div>
        {!blind && <>
        <p className="text-[12px] text-[var(--color-muted)]">{t("voices.transferHint", { name: label })}</p>
        <label className="block space-y-1 text-[12px] text-[var(--color-muted)]">
          <span>{t("voices.transferLanguage")}</span>
          <select value={lang} onChange={(e) => changeLang(e.target.value as TransferLanguage)} disabled={!!busy} className={field}>
            {languages.filter((code) => code !== source.card.lang).map((code) => <option key={code} value={code}>{display.of(code) ?? code}</option>)}
          </select>
        </label>
        <label className="block space-y-1 text-[12px] text-[var(--color-muted)]">
          <span>{t("voices.designSample")}</span>
          <textarea lang={lang} value={text} rows={3} maxLength={240} disabled={!!busy} className={`${field} resize-y`} onChange={(e) => { setText(e.target.value); setPreview(null); setStatus(""); setError(null); }} />
        </label>
        <button type="button" disabled={!!busy} className={secondary} onClick={() => {
          setPreview(null);
          setError(null);
          setStatus("");
          setClip("");
          setEditingClip(!editingClip && !clip);
        }}>{t(editingClip || clip ? "clipCompare.remove" : "clipCompare.add")}</button>
        {editingClip && <TransferDialog key={lang} source={source} lang={lang} field={field} secondary={secondary}
          onReady={blob => { setClip(URL.createObjectURL(blob)); setEditingClip(false); }} />}
        {!editingClip && <div className="flex flex-wrap items-center gap-2">
          <button type="button" onClick={() => void generate()} disabled={!!busy || !text.trim()} className={preview ? secondary : primary}>
            {busy === "generate" ? <Loader2 size={14} className="animate-spin" /> : <Languages size={14} />}{t(preview ? "voices.designAgain" : "voices.transferGenerate")}
          </button>
          {jobId && <button type="button" onClick={() => void stop()} disabled={stopping} className={secondary}>{t(stopping ? "jobs.cancelling" : "jobs.cancel")}</button>}
          {!preview && <span role="status" className="text-[12px] text-[var(--color-muted)]">{stopping ? t("jobs.cancelling") : status || (busy === "generate" ? t("voices.transferWorking") : "")}</span>}
        </div>}
        </>}
        {preview && clip && <div className="space-y-2 text-[12px]">
          {[sampleFirst, !sampleFirst].map((sample, index) => {
            const side = t("clipCompare.side", { n: (index + 1).toLocaleString(i18n.language) });
            return <div key={side}>
              {side}{revealed && <> · {t(sample ? "clipCompare.generated" : "clipCompare.source")}</>}
              <audio controls src={sample ? audio : clip} aria-label={side} className="block w-full"
                onPlay={e => {
                  for (const player of e.currentTarget.closest('[role="dialog"]')!.querySelectorAll("audio")) {
                    if (player !== e.currentTarget) player.pause();
                  }
                }}
                onError={() => { setPreview(null); setError({ detail: t("voices.transferPlaybackError") }); }} />
            </div>;
          })}
          {blind ? <button type="button" className={primary} onClick={() => setRevealed(true)}>{t("clipCompare.reveal")}</button>
            : <p>{t("clipCompare.limits")}</p>}
        </div>}
        {preview && !blind && (
          <div className="space-y-3 border-t border-[var(--color-border)] pt-3">
            {!clip && <audio key={preview} controls preload="metadata" src={audio} aria-label={t("voices.transferPreview")}
              onError={() => { setPreview(null); setError({ detail: t("voices.transferPlaybackError") }); }} className="block w-full" />}
            <label className="block space-y-1 text-[12px] text-[var(--color-muted)]">
              <span>{t("voices.designName")}</span>
              <input value={name} onChange={(e) => setName(e.target.value)} maxLength={48} disabled={!!busy} className={field} />
            </label>
            <label className="flex items-center gap-2 text-[12px]">
              <input type="checkbox" checked={linked} disabled={!!busy} onChange={e => setLinked(e.target.checked)} />
              {t("voices.variantOf")} {parent}
            </label>
            {linked && <label className="block space-y-1 text-[12px]">
              <span>{t("voices.variantName")}</span>
              <input className={field} value={variant} disabled={!!busy} maxLength={32} onChange={e => setVariant(e.target.value)} />
            </label>}
            <button type="button" onClick={() => void save()} disabled={!!busy || !name.trim() || (linked && !variant.trim())} className={primary}>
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
      </div>
    </div>
  );
}
