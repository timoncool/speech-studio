import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { api, type VoiceEntry, type ReferencePieces } from "../../lib/api";
import { askCloneTerms } from "../../lib/cloudConsent";
import { isCloudEngine, useEngines } from "../../lib/engines";
import { useEscapeLayer } from "../../lib/escape";
import { followJob } from "../../lib/followJob";
import { stopPreview } from "../../lib/voicePreview";
import { errorText, voiceLabel } from "../../lib/voices";
import { useStore } from "../../store";
import FieldDictation from "../FieldDictation";
import EngineTable from "../shell/EngineTable";

type Analysis = ReferencePieces & { jobId: string };
type Draft = {
  voice?: VoiceEntry;
  file?: File;
  name: string;
  text: string;
  clip?: { analysis: Analysis; index: number };
  created?: { name: string; revision?: string };
};
const empty: Draft = { name: "", text: "" };
const control = "rounded-lg border border-[var(--color-border)] bg-[var(--color-surface)] px-2 py-1.5 max-w-full disabled:opacity-50";

type Props = {
  onSaved?: () => void;
  disabled?: boolean;
  active?: boolean;
  onBusy?: (busy: boolean) => void;
  onDirty?: (dirty: boolean) => void;
};

export default function CloneWalkthrough({ onSaved, disabled, active, onBusy, onDirty }: Props) {
  const { t } = useTranslation();
  const trigger = useRef<HTMLButtonElement>(null);
  const [open, setOpen] = useState(false);
  const [draft, setDraft] = useState(empty);
  const [generation, setGeneration] = useState(0);
  useLayoutEffect(() => onDirty?.(draft !== empty), [draft, onDirty]);
  if (active !== undefined) return <Guide key={generation} active={active} onBusy={onBusy} draft={draft} update={setDraft}
    close={() => {
      setDraft(empty);
      setGeneration(n => n + 1);
      onSaved?.();
    }} />;
  return <>
    <button type="button" ref={trigger} disabled={disabled} className={control + " text-xs"} onClick={() => {
      stopPreview();
      setOpen(true);
    }}>{t("uxvoices.sample")}</button>
    {open && createPortal(<Guide draft={draft} update={setDraft} close={saved => {
      setOpen(false);
      trigger.current?.focus({ preventScroll: true });
      if (saved) {
        setDraft(empty);
        onSaved?.();
      }
    }} />, document.body)}
  </>;
}

function Guide({ draft, update, close, active, onBusy }: Pick<Props, "active" | "onBusy"> & {
  draft: Draft; update: (draft: Draft) => void; close: (saved: boolean) => void;
}) {
  const { t, i18n } = useTranslation();
  const engines = useEngines();
  const current = useStore(state => state.speechEngine);
  const engine = engines?.find(item => item.id === current || item.name === current);
  const dialog = useRef<HTMLDivElement>(null);
  const audio = useRef<HTMLAudioElement>(null);
  const transcriptArea = useRef<HTMLTextAreaElement>(null);
  const request = useRef<AbortController | null>(null);
  const activeJob = useRef<string | null>(null);
  const saving = useRef(false);
  const [busy, setBusy] = useState(false);
  const [voices, setVoices] = useState<VoiceEntry[]>([]);
  const [rights, setRights] = useState(false);
  const [review, setReview] = useState(false);
  const [error, setError] = useState("");
  const [analysis, setAnalysis] = useState<Analysis>();
  const [running, setRunning] = useState(false);
  const { voice, file, name, text, clip, created } = draft;
  const piece = clip?.analysis.candidates[clip.index];
  const invalid = t("cloneGuide.invalid");
  const dismiss = () => { if (!saving.current) close(false); };
  const standalone = active === undefined;
  useEscapeLayer(dismiss, standalone, true, dialog);
  useLayoutEffect(() => onBusy?.(busy), [busy, onBusy]);

  useEffect(() => {
    if (active === false) return;
    if (standalone) dialog.current?.focus();
    let live = true;
    api.voices().then(list => {
      if (live) setVoices(list.voices.filter(v => v.card.kind !== "preset" && v.card.consent && v.revision && v.audio_revision));
    }, reason => { if (live) setError(errorText(reason)); });
    return () => { live = false; };
  }, [active, standalone]);
  useEffect(() => () => request.current?.abort(), []);

  useEffect(() => {
    const player = audio.current;
    if (active === false || !player || (!file && !voice)) return;
    const url = file ? URL.createObjectURL(file) : api.voiceSampleUrl(voice!.name, false, voice!.audio_revision);
    player.src = piece ? url + "#t=" + piece.start + "," + piece.end : url;
    return () => {
      player.pause();
      player.removeAttribute("src");
      player.load();
      if (file) URL.revokeObjectURL(url);
    };
  }, [active, voice, file, piece]);

  function cancel() {
    request.current?.abort();
    setRunning(false);
    const job = activeJob.current;
    activeJob.current = null;
    if (job) api.cancelJob(job).catch(reason => setError(errorText(reason)));
  }

  function choose(next: Draft) {
    cancel();
    setAnalysis(undefined);
    setRights(false);
    setReview(false);
    setError("");
    update(next);
  }

  async function recognize() {
    if (!voice || !rights || running) return;
    const controller = new AbortController();
    request.current = controller;
    const { signal } = controller;
    setRunning(true);
    setError("");
    setAnalysis(undefined);
    try {
      const options = await api.voiceAsrOptions(voice.name, signal);
      if (signal.aborted) return;
      const model = options.models.find(m => m.id === options.preferred) ?? options.models[0];
      if (!model || isCloudEngine(model.id)) throw new Error(t("voices.asrNone"));
      const { job_id } = await api.voiceRefSelect(voice.name, "current", model.id);
      if (signal.aborted) {
        await api.cancelJob(job_id).catch(reason => setError(errorText(reason)));
        return;
      }
      activeJob.current = job_id;
      const result = await followJob(job_id, "analyze", { signal }) as ReferencePieces;
      if (signal.aborted) return;
      if (result.name !== voice.name || result.source !== "current" || !result.revision ||
          result.target_revision !== voice.revision || result.audio_revision !== voice.audio_revision) throw new Error(invalid);
      if (!result.candidates.length) throw new Error(t("voices.noPieces"));
      setAnalysis({ ...result, jobId: job_id });
    } catch (reason) {
      if (!signal.aborted) setError(errorText(reason));
    } finally {
      if (!signal.aborted) {
        activeJob.current = null;
        setRunning(false);
      }
    }
  }

  const ready = rights && review && name.trim() && text.trim() && (file || voice) && !running;
  async function save() {
    if (!ready || saving.current) return;
    saving.current = true;
    setBusy(true);
    setError("");
    try {
      if (!await askCloneTerms()) {
        setError(t("cloneGuide.rights"));
        return;
      }
      let target = created;
      if (!target) {
        if (voices.some(v => v.name.toLowerCase() === name.trim().toLowerCase())) throw new Error(invalid);
        if (voice && clip && piece) {
          const result = await api.voiceRefApply(voice.name, piece.start, piece.end, {
            source: "current", expected_revision: clip.analysis.revision, keep_as: name.trim(),
            job_id: clip.analysis.jobId, index: clip.index,
          });
          target = { name: result.voice.name, revision: result.voice.revision };
          if (target.name && target.name !== voice.name && result.voice.transcript?.trim() === text.trim()) {
            close(true);
            return;
          }
        } else {
          let sample = file;
          if (voice) {
            const response = await fetch(api.voiceSampleUrl(voice.name, false, voice.audio_revision));
            if (!response.ok) throw new Error(invalid);
            sample = new File([await response.blob()], voice.name + "." + voice.audio);
            const fresh = (await api.voices()).voices.find(v => v.name === voice.name);
            if (!fresh || fresh.revision !== voice.revision || fresh.audio_revision !== voice.audio_revision) throw new Error(invalid);
          }
          if (!sample) throw new Error(invalid);
          const result = await api.voiceImport([sample], { name: name.trim(), clean: false, transcribe: false });
          target = { name: result.names[0] };
        }
        if (!target.name || target.name === voice?.name) throw new Error(invalid);
        update({ ...draft, created: target });
      }
      if (!target.revision) {
        const targetName = target.name;
        const entry = (await api.voices()).voices.find(v => v.name === targetName);
        if (!entry?.revision || entry.transcript?.trim()) throw new Error(invalid);
        target = { name: entry.name, revision: entry.revision };
        update({ ...draft, created: target });
      }
      await api.voiceSetTranscript(target.name, text.trim(), target.revision);
      close(true);
    } catch (reason) {
      setError(errorText(reason));
    } finally {
      saving.current = false;
      setBusy(false);
    }
  }

  return <div className={standalone ? "fixed inset-0 z-[65] grid place-items-center glass-scrim" : undefined} onClick={standalone ? event => {
    event.stopPropagation();
    if (event.target === event.currentTarget) dismiss();
  } : undefined}>
    <div role={standalone ? "dialog" : "region"} aria-modal={standalone || undefined} aria-labelledby="clone-title" ref={dialog} tabIndex={-1}
      className={standalone ? "w-[min(94vw,680px)] max-h-[90vh] overflow-auto glass-panel rounded-xl p-4 space-y-3 text-sm wrap-anywhere" : "mx-auto max-w-3xl p-5 space-y-4 text-sm wrap-anywhere"}>
      <div className="flex justify-between gap-2">
        <h2 id="clone-title" className="font-semibold">{t("uxvoices.sample")}</h2>
        {standalone && <button type="button" disabled={busy} onClick={dismiss}>{t("a11y.close")}</button>}
      </div>
      <p>{t("uxvoices.hint")}</p>
      <fieldset disabled={busy} className="space-y-3 min-w-0">
        <fieldset disabled={!!created} className="flex flex-wrap gap-2 min-w-0">
          <select aria-label={t("voices.title")} className={control} value={voice?.name ?? ""} onChange={event => {
            const selected = voices.find(v => v.name === event.target.value);
            choose(selected ? { ...empty, voice: selected, text: selected.transcript ?? "" } : empty);
          }}>
            <option value="">{t("voices.title")}</option>
            {voices.map(v => <option key={v.name} value={v.name}>{voiceLabel(v)}</option>)}
          </select>
          <input type="file" aria-label={t("voices.importFiles")} className={control} accept=".wav,.mp3,.flac,.m4a,.ogg" onChange={event => {
            const selected = event.target.files?.[0];
            event.target.value = "";
            if (selected) choose({ ...empty, file: selected });
          }} />
        </fieldset>
        {(file || voice) && <>
          <p>{file?.name ?? voice?.name}</p>
          <audio ref={audio} controls preload="none" className="w-full" onError={() => setError(invalid)} />
          <label className="block"><input type="checkbox" checked={rights} onChange={event => {
            setRights(event.target.checked);
            cancel();
          }} /> {t("cloneGuide.rights")}</label>
          <p>{t("cloneGuide.manual")}</p>
          {voice && !created && <button type="button" className={control} disabled={!rights} onClick={running ? cancel : recognize}>
            {t(running ? "voices.asrCancel" : "voices.asrAnalyze")}
          </button>}
          {analysis && !created && analysis.candidates.map((candidate, index) =>
            <button type="button" key={index} className={control} onClick={() => {
              update({ ...draft, clip: { analysis, index }, text: candidate.text });
              setReview(false);
            }}>{t("voices.usePiece")} · {candidate.text}</button>)}
          <div className="space-y-1"><label className="block" htmlFor="clone-transcript">{t("voices.transcript")}</label>
            <div className="dictation-field">
              <textarea ref={transcriptArea} id="clone-transcript" className={control + " block w-full"} value={text} onChange={event => {
                setReview(false);
                update({ ...draft, text: event.target.value });
              }} />
              <FieldDictation area={transcriptArea} value={text} onChange={value => {
                setReview(false);
                update({ ...draft, text: value });
              }} targetKey={JSON.stringify([voice?.name, voice?.revision, voice?.audio_revision,
                file?.name, file?.size, file?.lastModified, created?.name, created?.revision])} disabled={busy || active === false} inset />
            </div>
          </div>
          <label className="block">{t("cloneGuide.name")} <input className={control} disabled={!!created} value={name}
            onChange={event => update({ ...draft, name: event.target.value })} /></label>
          <label className="block"><input type="checkbox" checked={review} onChange={event => setReview(event.target.checked)} /> {t("cloneGuide.review")}</label>
          {created && !busy && <p role="status">{t("cloneGuide.partial", { name: created.name })}</p>}
          <button type="button" disabled={!ready} className={control} onClick={save}>{created ? t("cloneGuide.retry") : t("cloneGuide.save")}</button>
        </>}
      </fieldset>
      {error && <p role="alert" className="text-[var(--color-warn)]">{error}</p>}
      {current && <p>{current} · {!engine || isCloudEngine(engine.id) || engine.clone === "none" || engine.unavailable
        ? t("cloneGuide.unsupported") : <>
          {engine.ref_text_required ? t("cloneGuide.required") : t("engineTable.clone")}
          {engine.ref_max_secs != null && t("voices.seconds", { s: engine.ref_max_secs.toLocaleString(i18n.language) })}
          {" "}{engine.languages.join(", ")}
        </>}</p>}
      <details>
        <summary>{t("engineTable.title")}</summary>
        <EngineTable />
      </details>
    </div>
  </div>;
}
