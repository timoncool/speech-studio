import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ArrowDown, ArrowUp, Pause, Play } from "lucide-react";
import { named } from "../../lib/a11y";
import FieldDictation from "../FieldDictation";
import { ApiError } from "../../lib/api";
import { readClip, writeDataset, type ClipEdit, type DatasetClip, type VoxDataset } from "../../lib/voxTraining";
import type { VoxTrainingBatch } from "../../lib/voxTrainingClips";
import VoxTrainingClips from "./VoxTrainingClips";

export const button = "inline-flex min-h-9 max-w-full items-center justify-center gap-1 rounded-lg border border-[var(--color-border)] px-2 py-1 hover:border-[var(--color-accent)] disabled:opacity-40 focus-visible:outline-2 focus-visible:outline-[var(--color-accent)]";
const field = "min-h-9 max-w-full bg-[var(--color-surface-2)] rounded-lg p-2 focus-visible:outline-2 focus-visible:outline-[var(--color-accent)]";
const invalid = (text: string) => !text.trim() || /[\t\r\n]/.test(text) || text.includes("\0");
const warnings = ["silence", "clipping", "little_speech", "long_pause", "edge", "pause_noise"] as const;

type Props = {
  saved: VoxDataset | null; disabled: boolean; stale: boolean; latest?: number; accessError: boolean;
  onDirty: (value: boolean) => void; onSaving: (value: boolean) => void;
  onOpen: (id: string, revision?: number) => void; onSaved: (set: VoxDataset) => void;
};

function Preview({ saved, id, onStop, onError }: {
  saved: VoxDataset; id: string; onStop: () => void; onError: (error: unknown) => void;
}) {
  const callbacks = useRef({ onStop, onError });
  useLayoutEffect(() => { callbacks.current = { onStop, onError }; });
  useLayoutEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    const audio = new Audio();
    let url: string | undefined;
    const fail = (error: unknown) => {
      if (!signal.aborted) callbacks.current.onError(error);
    };
    readClip(saved, id, signal).then(blob => {
      if (signal.aborted) return;
      url = URL.createObjectURL(blob);
      audio.onerror = () => fail(new ApiError("invalid_wav", ""));
      audio.onended = () => { if (!signal.aborted) callbacks.current.onStop(); };
      audio.src = url;
      return audio.play();
    }).catch(fail);
    return () => {
      controller.abort();
      audio.onended = audio.onerror = null;
      audio.pause();
      audio.removeAttribute("src");
      if (url) URL.revokeObjectURL(url);
    };
  }, [saved, id]);
  return null;
}

export default function VoxTrainingDataset({ saved, disabled, stale, latest, accessError, onDirty, onSaving, onOpen, onSaved }: Props) {
  const { t, i18n } = useTranslation();
  const [rows, setRows] = useState<DatasetClip[]>(saved ? saved.clips : []);
  const [consent, setConsent] = useState(saved?.consent === true);
  const [playing, setPlaying] = useState("");
  const [activeClip, setActiveClip] = useState<string | null>(null);
  const textArea = useRef<HTMLTextAreaElement>(null);
  const [access, setAccess] = useState({ disabled, latest, stale, accessError });
  if (access.disabled !== disabled || access.latest !== latest || access.stale !== stale || access.accessError !== accessError) {
    setAccess({ disabled, latest, stale, accessError });
    setPlaying("");
  }
  const [error, setError] = useState("");
  const [conflict, setConflict] = useState<number | null>(null);
  const [busy, setBusy] = useState(false);
  const sending = useRef<AbortController | null>(null);
  const operation = useRef<{ key: string; id: string } | null>(null);
  useLayoutEffect(() => () => sending.current?.abort(), []);
  const number = (n: number) => n.toLocaleString(i18n.language);
  const duration = (clips: DatasetClip[]) => t("voxclips.seconds", {
    n: number(clips.reduce((sum, c) => sum + c.frames / c.sample_rate, 0)),
  });

  function fail(reason: unknown) {
    setPlaying("");
    if (reason instanceof ApiError) {
      if (reason.args.status === 409 && saved) {
        const current = reason.args.current_revision;
        setConflict(typeof current === "number" && Number.isSafeInteger(current) ? current : 0);
      }
      const detail = reason.code === "invalid_wav" ? t("voxclips.badAudio")
        : reason.code === "split_duplicate" ? t("voxdata.duplicate")
        : reason.code === "invalid_ref" ? t("voxdata.invalidRef") : "";
      setError(t("voxdata.failure", { reason: [detail, reason.message].filter(Boolean).join(" ") }));
    } else setError(t("voxdata.failure", { reason: String(reason) }));
  }

  async function submit(source: VoxDataset | VoxTrainingBatch, clips: ClipEdit[], allowed: boolean) {
    if (sending.current || disabled || conflict !== null) throw new ApiError("busy", "");
    const key = JSON.stringify([clips, allowed, "pairs" in source && source.pairs.map(p => p.id)]);
    if (operation.current?.key !== key) operation.current = { key, id: crypto.randomUUID() };
    sending.current = new AbortController();
    const { signal } = sending.current;
    onSaving(true);
    setBusy(true);
    setPlaying("");
    setError("");
    try {
      const result = await writeDataset(signal, operation.current.id, allowed, clips, source);
      if (!signal.aborted) onSaved(result);
    } catch (reason) {
      if (!signal.aborted) {
        fail(reason);
        setBusy(false);
        onSaving(false);
        sending.current = null;
      }
      if ("pairs" in source) throw reason;
    }
  }

  const alert = error && <p className="text-[var(--color-warn)]" role="alert">{error}</p>;
  if (!saved) return <>
    <VoxTrainingClips disabled={disabled || busy} onDirtyChange={onDirty} onSubmit={batch =>
      submit(batch, batch.pairs.map(({ text }, index) => ({
        clip_id: "clip_" + (index + 1), text, enabled: true, split: "train",
      })), batch.consent)} />
    {alert}
  </>;

  const included = rows.filter(c => c.enabled);
  const excluded = rows.filter(c => !c.enabled);
  const train = included.filter(c => c.split === "train").length;
  const holdout = included.length - train;
  const validRef = (row: DatasetClip, other: DatasetClip) => other.enabled && row.split === other.split && row !== other;
  const badRef = (row: DatasetClip) => !!row.ref_clip_id && !included.some(c => c.clip_id === row.ref_clip_id && validRef(row, c));
  const changed = rows !== saved.clips || consent !== saved.consent;
  const locked = disabled || busy;
  function edit(next: DatasetClip[]) {
    setRows(next);
    setConsent(false);
    onDirty(true);
    setPlaying("");
    setError("");
  }
  function move(index: number, offset: number) {
    const copy = rows.slice();
    copy.splice(index + offset, 0, ...copy.splice(index, 1));
    edit(copy);
  }
  const current = conflict || latest;
  return <fieldset className="space-y-3 min-w-0 text-xs" disabled={locked}>
    <legend className="font-semibold">{t("voxdata.version", { id: saved.dataset_id, n: number(saved.revision) })}</legend>
    <div className="flex flex-wrap gap-2">
      <button className={button} onClick={() => onOpen(saved.dataset_id)}>{t("voxdata.reopen")}</button>
      {saved.revision > 1 && <button className={button} onClick={() => onOpen(saved.dataset_id, saved.revision - 1)}>
        {t("voxdata.previous")}
      </button>}
      {current && saved.revision < current && <button className={button} onClick={() => onOpen(saved.dataset_id, saved.revision + 1)}>
        {t("voxdata.next")}
      </button>}
    </div>
    {conflict !== null && <p role="alert">{t("voxdata.stale")} {conflict > 0 && t("voxdata.version", { id: saved.dataset_id, n: number(conflict) })}</p>}
    <p>{t("voxdata.summary", { train: number(train), holdout: number(holdout), active: number(included.length),
      duration: duration(included), excluded: number(excluded.length), other: duration(excluded) })}</p>
    {!holdout && <p>{t("voxdata.noCheck")}</p>}
    {!train && <p role="alert">{t("voxdata.noTrain")}</p>}
    {alert}
    {!locked && playing && <Preview key={playing} saved={saved} id={playing} onStop={() => setPlaying("")} onError={fail} />}
    <ol className="space-y-2">
      {rows.map((row, index) => {
        const name = row.clip_id;
        const patch = (changes: Partial<ClipEdit>) => edit(rows.map(c => c === row ? { ...c, ...changes } : c));
        return <li key={name} className="space-y-2 rounded-xl border border-[var(--color-border)] bg-[var(--color-surface)] p-2">
          <div className="flex flex-wrap gap-2 items-center">
            <strong>{name}</strong>
            <span>{duration([row])} · {t("voxdata.patches", { n: number(row.patches) })}</span>
            <button className={button} disabled={accessError || (stale && !latest)}
              {...named(playing === name ? t("voxclips.stop", { name }) : t("voxclips.play", { name }))}
              onClick={() => { setError(""); setPlaying(playing === name ? "" : name); }}>
              {playing === name ? <Pause size={14} /> : <Play size={14} />}
            </button>
            <button className={button} {...named(t("voxdata.up", { name }))} disabled={!index} onClick={() => move(index, -1)}><ArrowUp size={14} /></button>
            <button className={button} {...named(t("voxdata.down", { name }))} disabled={index === rows.length - 1} onClick={() => move(index, 1)}><ArrowDown size={14} /></button>
            <button className={button} onClick={() => patch({ enabled: !row.enabled })}>{row.enabled ? t("voxclips.exclude") : t("voxclips.include")}</button>
          </div>
          {row.warnings.map(code => {
            const known = warnings.find(w => w === code);
            return <p key={code} className="text-[var(--color-warn)]">{known ? t(`voxdata.${known}`) : code}</p>;
          })}
          <div className="dictation-field">
            <textarea ref={activeClip === name ? textArea : undefined} className={field + " w-full"} aria-label={t("voxclips.text", { name })} value={row.text}
              onFocus={() => setActiveClip(name)}
              onChange={event => patch({ text: event.target.value })} />
            {activeClip === name && <FieldDictation area={textArea} value={row.text}
              onChange={text => patch({ text })} targetKey={JSON.stringify([saved.dataset_id, saved.revision, name])}
              clipFilename={name} disabled={locked} inset />}
          </div>
          {invalid(row.text) && <p role="alert">{row.text.trim() ? t("voxclips.invalidText") : t("voxclips.missing")}</p>}
          <div className="flex flex-wrap gap-2">
            <label>{t("voxdata.group")} <select className={field} value={row.split}
              onChange={event => patch({ split: event.target.value as ClipEdit["split"] })}>
              <option value="train">{t("voxdata.train")}</option>
              <option value="holdout">{t("voxdata.holdout")}</option>
            </select></label>
            <label className="min-w-0">{t("voxdata.reference")} <select className={field} value={row.ref_clip_id ?? ""}
              onChange={event => patch({ ref_clip_id: event.target.value || undefined })}>
              <option value="">{t("voxdata.none")}</option>
              {badRef(row) && <option disabled value={row.ref_clip_id!}>{row.ref_clip_id}</option>}
              {included.filter(c => validRef(row, c)).map(c => <option key={c.clip_id} value={c.clip_id}>{c.clip_id}</option>)}
            </select></label>
          </div>
          {badRef(row) && <p role="alert">{t("voxdata.invalidRef")}</p>}
        </li>;
      })}
    </ol>
    <label className="flex gap-2 items-start">
      <input type="checkbox" checked={consent} onChange={event => {
        setConsent(event.target.checked);
        setPlaying("");
        onDirty(rows !== saved.clips || event.target.checked !== saved.consent);
      }} />
      {t("voxclips.consent")}
    </label>
    {!consent && <p>{t("voxdata.revoked")}</p>}
    <button className={button} disabled={locked || stale || conflict !== null || !changed || !train || rows.some(c => invalid(c.text) || badRef(c))}
      onClick={() => submit(saved, rows.map(({ clip_id, text, split, enabled, ref_clip_id }) =>
        ({ clip_id, text, split, enabled, ref_clip_id: ref_clip_id ?? undefined })), consent)}>
      {t("voxdata.save")}
    </button>
  </fieldset>;
}
