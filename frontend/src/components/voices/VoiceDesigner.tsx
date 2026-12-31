import { useId, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { Loader2, Pause, Play, Save, Wand2 } from "lucide-react";
import { api } from "../../lib/api";
import { followJob } from "../../lib/followJob";
import { errorText } from "../../lib/voices";
import { named } from "../../lib/a11y";
import { LANG_CHOICES } from "../speech/langs";
import { NO_ATTRS, VOICE_ATTRS, describe, type VoiceAttrs } from "../../lib/voiceAttributes";
import Hint from "../Hint";
import FieldDictation from "../FieldDictation";

type Candidate = { k: number; seconds: number; seed: number };

/** A voice from a description (Qwen3-TTS VoiceDesign): describe it, hear a few candidates of a sample text, keep the one
 * that fits as a library voice, the sample text becoming its reference transcript. */
export default function VoiceDesigner({ active = true, onBusy, onDirty, onKept, onClose }: {
  active?: boolean; onBusy?: (busy: boolean) => void; onDirty?: (dirty: boolean) => void;
  onKept: (name: string) => void; onClose?: () => void;
}) {
  const { t } = useTranslation();
  const descriptionId = useId();
  const sampleId = useId();
  const [description, setDescription] = useState("");
  const [attrs, setAttrs] = useState<VoiceAttrs>(NO_ATTRS);
  const [sample, setSample] = useState("");
  const descriptionArea = useRef<HTMLTextAreaElement>(null);
  const sampleArea = useRef<HTMLTextAreaElement>(null);
  const [lang, setLang] = useState("auto");
  const [count, setCount] = useState(3);
  const [batch, setBatch] = useState<{ id: string; candidates: Candidate[]; description: string; sample: string; lang: string } | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [playing, setPlaying] = useState<number | null>(null);
  const [name, setName] = useState("");
  const player = useRef<HTMLAudioElement | null>(null);
  useLayoutEffect(() => onBusy?.(busy), [busy, onBusy]);
  useLayoutEffect(() => onDirty?.(!!(description || sample || batch || name || attrs !== NO_ATTRS || lang !== "auto" || count !== 3)),
    [description, sample, batch, name, attrs, lang, count, onDirty]);
  useLayoutEffect(() => {
    if (!active) setPlaying(null);
    return () => {
      player.current?.pause();
      player.current = null;
    };
  }, [active]);
  const make = async () => {
    setBusy(true);
    setError(null);
    player.current?.pause();
    player.current = null;
    setPlaying(null);
    try {
      const { job_id } = await api.voiceDesign(description, sample, lang, count);
      const r = (await followJob(job_id, "voice_design")) as { id: string; candidates: Candidate[] };
      setBatch({ ...r, description, sample, lang });
    } catch (e) { setError(errorText(e)); } finally { setBusy(false); }
  };
  const play = (k: number) => {
    player.current?.pause();
    player.current = null;
    if (playing === k || !batch) { setPlaying(null); return; }
    const a = new Audio(api.voiceDesignSampleUrl(batch.id, k));
    player.current = a;
    a.onended = () => { if (player.current === a) setPlaying(null); };
    setPlaying(k);
    a.play().catch((e: unknown) => {
      if (player.current !== a) return;
      setPlaying(null);
      setError(errorText(e));
    });
  };
  const keep = async (k: number) => {
    if (!batch) return;
    setBusy(true);
    setError(null);
    try {
      const r = await api.voiceDesignKeep({ id: batch.id, k, name: name.trim(), description: batch.description, sample: batch.sample, lang: batch.lang });
      onKept(r.voice.name);
    } catch (e) { setError(errorText(e)); } finally { setBusy(false); }
  };
  const field = "w-full bg-[var(--color-surface-2)] border border-[var(--color-border)] rounded-md px-2 py-1.5 text-[13px] focus:border-[var(--color-accent)] focus:outline-none";
  return (
      <div className="mx-auto max-w-3xl p-5 space-y-3 wrap-anywhere">
        <div className="flex items-center justify-between">
          <h2 id="vd-title" className="font-semibold flex items-center gap-2"><Wand2 size={16} className="text-[var(--color-accent)]" />{t("voices.designTitle")}</h2>
          {onClose && <button type="button" disabled={busy} onClick={onClose}>{t("a11y.close")}</button>}
        </div>
        <p className="text-[12px] text-[var(--color-muted)] leading-relaxed">{t("voices.designHint")}</p>
        <div className="space-y-1">
          <div className="flex items-center gap-1"><label className="text-[12px] text-[var(--color-muted)]" htmlFor={descriptionId}>{t("voices.designDescription")}</label><Hint text={t("hint.designDescription")} /></div>
          <div className="dictation-field">
            <textarea ref={descriptionArea} id={descriptionId} value={description} onChange={(e) => setDescription(e.target.value)} rows={3} placeholder={t("voices.designDescriptionPlaceholder")} className={`${field} resize-y`} />
            <FieldDictation area={descriptionArea} value={description} onChange={setDescription} targetKey="description" disabled={!active} inset />
          </div>
        </div>
        <details className="rounded-lg border border-[var(--color-border)] px-3 py-2">
          <summary className="cursor-pointer text-[12px] text-[var(--color-muted)]">{t("voices.attrsTitle")}</summary>
          <div className="mt-2 grid grid-cols-2 gap-2">
            {(["gender", "age", "pitch", "pace"] as const).map((key) => (
              <label key={key} className="space-y-1 text-[12px] text-[var(--color-muted)]">{t(`voices.attr_${key}`)}
                <select value={attrs[key]} onChange={(e) => setAttrs((a) => ({ ...a, [key]: e.target.value }))} className={field}>
                  <option value="">{t("voices.attrAny")}</option>
                  {Object.keys(VOICE_ATTRS[key]).map((v) => <option key={v} value={v}>{t(`voices.attr_${key}_${v}` as "voices.attr_gender_female")}</option>)}
                </select>
              </label>
            ))}
          </div>
          {(["timbre", "manner"] as const).map((key) => (
            <fieldset key={key} className="mt-2">
              <legend className="text-[12px] text-[var(--color-muted)] mb-1">{t(`voices.attr_${key}`)}</legend>
              <div className="flex flex-wrap gap-1">
                {(Object.keys(VOICE_ATTRS[key]) as (keyof (typeof VOICE_ATTRS)[typeof key])[]).map((v) => {
                  const on = (attrs[key] as string[]).includes(v);
                  return (
                    <button key={v} type="button" aria-pressed={on} onClick={() => setAttrs((a) => ({ ...a, [key]: on ? (a[key] as string[]).filter((x) => x !== v) : [...(a[key] as string[]), v] }))}
                      className={`px-2 py-0.5 rounded-md border text-[11px] ${on ? "border-[var(--color-accent)] text-[var(--color-text)]" : "border-[var(--color-border)] text-[var(--color-muted)] hover:text-[var(--color-text)]"}`}>{t(`voices.attr_${key}_${v}` as "voices.attr_gender_female")}</button>
                  );
                })}
              </div>
            </fieldset>
          ))}
          <label className="mt-2 block space-y-1 text-[12px] text-[var(--color-muted)]">{t("voices.attr_accent")}
            <input value={attrs.accent} onChange={(e) => setAttrs((a) => ({ ...a, accent: e.target.value }))} placeholder={t("voices.attr_accentHint")} className={field} />
          </label>
          <button type="button" onClick={() => setDescription(describe(attrs))} className="mt-2 inline-flex items-center gap-1.5 px-2.5 py-1 rounded-md border border-[var(--color-border)] text-[12px] text-[var(--color-accent-2)] hover:border-[var(--color-accent)]">
            <Wand2 size={12} />{t("voices.attrsBuild")}
          </button>
        </details>
        <div className="space-y-1">
          <div className="flex items-center gap-1"><label className="text-[12px] text-[var(--color-muted)]" htmlFor={sampleId}>{t("voices.designSample")}</label><Hint text={t("hint.designSample")} /></div>
          <div className="dictation-field">
            <textarea ref={sampleArea} id={sampleId} value={sample} onChange={(e) => setSample(e.target.value)} rows={2} placeholder={t("voices.designSamplePlaceholder")} className={`${field} resize-y`} />
            <FieldDictation area={sampleArea} value={sample} onChange={setSample} targetKey={`sample:${lang}`} lang={lang} disabled={!active} inset />
          </div>
        </div>
        <div className="flex flex-wrap items-end gap-3">
          <label className="space-y-1 text-[12px] text-[var(--color-muted)]">{t("speech.lang")}
            <select value={lang} onChange={(e) => setLang(e.target.value)} className={`${field} w-28`}>
              {LANG_CHOICES.map((l) => <option key={l} value={l}>{l === "auto" ? t("speech.langAuto") : l.toUpperCase()}</option>)}
            </select>
          </label>
          <label className="space-y-1 text-[12px] text-[var(--color-muted)]">{t("voices.designCount")} <Hint text={t("hint.designCount")} />
            <select value={count} onChange={(e) => setCount(Number(e.target.value))} className={`${field} w-20`}>
              {[1, 2, 3, 4, 5, 6].map((n) => <option key={n} value={n}>{n}</option>)}
            </select>
          </label>
          <button onClick={() => void make()} disabled={busy || !description.trim() || !sample.trim()} className="ml-auto inline-flex items-center gap-1.5 px-4 py-2 rounded-lg bg-[var(--color-accent)] text-[var(--color-on-accent)] text-[13px] font-semibold disabled:opacity-40">
            {busy && !batch ? <Loader2 size={14} className="animate-spin" /> : <Wand2 size={14} />}{batch ? t("voices.designAgain") : t("voices.designMake")}
          </button>
        </div>
        {batch && (
          <div className="space-y-2 pt-2 border-t border-[var(--color-border)]">
            <label className="block space-y-1 text-[12px] text-[var(--color-muted)]">{t("voices.designName")}
              <input value={name} onChange={(e) => setName(e.target.value)} placeholder={t("voices.designNamePlaceholder")} className={field} />
            </label>
            <ul className="space-y-1.5">
              {batch.candidates.map((c) => (
                <li key={c.k} className="flex items-center gap-2 rounded-lg border border-[var(--color-border)] px-2.5 py-1.5">
                  <button onClick={() => play(c.k)} className="p-1 rounded-md text-[var(--color-muted)] hover:text-[var(--color-text)]" {...named(playing === c.k ? t("speech.stopPlaying") : t("speech.play"))}>
                    {playing === c.k ? <Pause size={14} /> : <Play size={14} />}
                  </button>
                  <span className="text-[13px] flex-1">{t("voices.designCandidate", { n: c.k + 1 })}</span>
                  <span className="text-[11px] tabnum text-[var(--color-muted)]">{c.seconds.toFixed(1)} {t("settings.sec")}</span>
                  <button onClick={() => void keep(c.k)} disabled={busy} className="inline-flex items-center gap-1 px-2.5 py-1 rounded-md border border-[var(--color-border)] text-[12px] hover:border-[var(--color-accent)] disabled:opacity-40"><Save size={12} />{t("voices.designKeep")}</button>
                </li>
              ))}
            </ul>
          </div>
        )}
        {error && <p role="alert" className="text-[12px] text-[var(--color-warn)] break-words">{error}</p>}
      </div>
  );
}
