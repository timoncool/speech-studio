import { createRef, useEffect, useId, useLayoutEffect, useRef, useState, type RefObject } from "react";
import FieldDictation from "../FieldDictation";
import { useTranslation } from "react-i18next";
import { ChevronDown, ChevronRight } from "lucide-react";
import { api, slot, type Capabilities, type GpuReport, type VoiceEntry } from "../../lib/api";
import { fishBatch, FishBatchError, type FishRequest } from "../../lib/audioTools";

const button = "inline-flex items-center gap-1 px-2.5 py-1 rounded-md border border-[var(--color-border)] text-[var(--color-text)] hover:border-[var(--color-accent)] disabled:opacity-50";
const field = "min-w-0 px-2 py-1 rounded-md bg-[var(--color-surface)] text-[var(--color-text)] border border-[var(--color-border)]";
const errorClass = "text-[var(--color-bad)] break-words";

type FishProps = {
  installed: boolean;
  cudaBuild: GpuReport["cudaBuild"];
  capabilities: Capabilities | null;
  loadError: string | null;
};

export function FishBatchTool({ installed, cudaBuild, capabilities, loadError }: FishProps) {
  const { t } = useTranslation();
  const [open, setOpen] = useState(false);
  const cuda = cudaBuild === "cuda12" || cudaBuild === "cuda13";
  return (
    <section data-settings-part="fish-audio" className="space-y-2 rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] p-2.5 text-[12px]">
      <div className="flex flex-wrap items-center gap-2">
        {installed && (
          <button type="button" aria-expanded={open} onClick={() => setOpen(!open)} className={button}>
            {open ? <ChevronDown size={14} /> : <ChevronRight size={14} />}
            {t("settings.fishBatch.title")}
          </button>
        )}
        <span>{t(installed ? "setup.installed" : "settings.notInstalled")}</span>
        <a className="underline text-[var(--color-text)]" target="_blank" rel="noopener noreferrer"
          href="https://huggingface.co/fishaudio/s2-pro/blob/1de9996b6be38b745688de084d87a5633f714e4e/LICENSE.md">
          {t("settings.fishBatch.license")}
        </a>
      </div>
      <p>{t("settings.fishBatch.hint")}</p>
      {!cuda && <p role="alert" className={errorClass}>{t("settings.fishBatch.cudaMissing")}</p>}
      {installed && open && (
        <FishForm capabilities={capabilities} loadError={loadError} cuda={cuda} />
      )}
    </section>
  );
}

type Draft = { id: number; text: string; seed: string; voice: string; area: RefObject<HTMLTextAreaElement | null> };
type Recording = { index: number; url: string };
type Validation = { id: number; reason: "invalidText" | "invalidSeed" | "noTranscript" };
type BatchStatus =
  | { phase: "idle" | "running" | "done" | "cancelled" }
  | { phase: "failed"; cause: FishBatchError | "networkFailed" };
const blank = (id: number): Draft => ({ id, text: "", seed: "", voice: "", area: createRef<HTMLTextAreaElement>() });

function FishForm({ capabilities, loadError, cuda }: Pick<FishProps, "capabilities" | "loadError"> & { cuda: boolean }) {
  const { t } = useTranslation();
  const textId = useId();
  const [drafts, setDrafts] = useState<Draft[]>(() => [blank(0)]);
  const nextId = useRef(1);
  const [voices, setVoices] = useState<VoiceEntry[]>([]);
  const [voicesFailed, setVoicesFailed] = useState(false);
  const [saving, setSaving] = useState(false);
  const [saveFailed, setSaveFailed] = useState(false);
  const [validation, setValidation] = useState<Validation | null>(null);
  const [status, setStatus] = useState<BatchStatus>({ phase: "idle" });
  const [results, setResults] = useState<Recording[]>([]);
  const active = useRef<AbortController | null>(null);
  const urls = useRef<string[]>([]);
  const players = useRef<HTMLDivElement>(null);
  const running = status.phase === "running";
  const selection = capabilities?.selection;

  useEffect(() => {
    let mounted = true;
    api.voices().then(({ voices }) => {
      if (mounted) setVoices(voices);
    }, () => {
      if (mounted) setVoicesFailed(true);
    });
    return () => { mounted = false; };
  }, []);

  const release = () => {
    active.current?.abort();
    active.current = null;
    players.current?.querySelectorAll("audio").forEach((player) => player.pause());
    urls.current.forEach((url) => URL.revokeObjectURL(url));
    urls.current = [];
  };
  useLayoutEffect(() => release, []);

  const save = async (key: "fish_audio_backend" | "fish_audio_codec_window" | "fish_audio_cache", value: string) => {
    setSaving(true);
    setSaveFailed(false);
    try {
      await api.setSelection(key, value);
    } catch {
      setSaveFailed(true);
    } finally {
      setSaving(false);
    }
  };

  const update = (id: number, fields: Partial<Draft>) => {
    setValidation(null);
    setDrafts(drafts.map((row) => row.id === id ? { ...row, ...fields } : row));
  };

  const start = async () => {
    if (active.current || !cuda || saving || !capabilities || loadError !== null) return;
    release();
    setResults([]);
    setStatus({ phase: "idle" });
    const requests: FishRequest[] = [];
    for (const { id, text, seed, voice } of drafts) {
      if (!text.trim() || text.includes("\0") || Array.from(text).length > 1200) {
        setValidation({ id, reason: "invalidText" });
        return;
      }
      if (seed && (!/^\d+$/.test(seed) || Number(seed) > 4294967295)) {
        setValidation({ id, reason: "invalidSeed" });
        return;
      }
      if (voice && !voices.some((v) => v.name === voice && v.transcript?.trim())) {
        setValidation({ id, reason: "noTranscript" });
        return;
      }
      requests.push({ text, ...(voice && { voice }), ...(seed && { seed: Number(seed) }) });
    }
    setValidation(null);
    const controller = new AbortController();
    active.current = controller;
    setStatus({ phase: "running" });
    try {
      await fishBatch(requests, controller.signal, (index, wav) => {
        if (active.current !== controller) return;
        const url = URL.createObjectURL(wav);
        urls.current.push(url);
        setResults((current) => [...current, { index, url }].sort((a, b) => a.index - b.index));
      });
      if (active.current === controller) setStatus({ phase: "done" });
    } catch (cause) {
      if (active.current !== controller) return;
      release();
      setResults([]);
      setStatus({ phase: "failed", cause: cause instanceof FishBatchError ? cause : "networkFailed" });
    } finally {
      if (active.current === controller) active.current = null;
    }
  };

  return (
    <div className="space-y-2">
      <fieldset disabled={running || saving || !capabilities || loadError !== null} className="flex flex-wrap items-center gap-3">
        <label>{t("settings.fishBatch.backend")}{" "}
          <select className={field} value={slot(selection, "fish_audio_backend") ?? "auto"}
            onChange={(e) => void save("fish_audio_backend", e.target.value)}>
            <option value="auto">{t("settings.auto")}</option>
            <option value="gpu">{t("settings.fishBatch.gpu")}</option>
          </select>
        </label>
        <label>{t("settings.fishBatch.codecWindow")}{" "}
          <select className={field} value={slot(selection, "fish_audio_codec_window") ?? "32"}
            onChange={(e) => void save("fish_audio_codec_window", e.target.value)}>
            {[0, 32, 64].map((value) => <option key={value} value={value}>{value}</option>)}
          </select>
        </label>
        <label className="flex items-center gap-1">
          <input type="checkbox" checked={slot(selection, "fish_audio_cache") === "1"}
            onChange={(e) => void save("fish_audio_cache", e.target.checked ? "1" : "0")} />
          {t("settings.fishBatch.cache")}
        </label>
      </fieldset>
      {loadError && <p role="alert" className={errorClass}>{loadError}</p>}
      {saveFailed && <p role="alert" className={errorClass}>{t("settings.fishBatch.saveFailed")}</p>}
      {voicesFailed && <p role="alert" className={errorClass}>{t("settings.fishBatch.voicesFailed")}</p>}
      {drafts.map((row, index) => {
        const n = index + 1;
        const problem = validation?.id === row.id ? validation.reason : null;
        return (
          <fieldset key={row.id} disabled={running} className="space-y-1.5 min-w-0">
            <label className="block" htmlFor={`${textId}-${row.id}`}>{t("settings.fishBatch.text", { n })}</label>
            <div className="dictation-field">
              <textarea id={`${textId}-${row.id}`} ref={row.area} className={field + " block w-full"} value={row.text} aria-invalid={problem === "invalidText"}
                onChange={(e) => update(row.id, { text: e.target.value })} />
            <FieldDictation inset area={row.area} value={row.text} targetKey={String(row.id)} disabled={running}
              onChange={text => update(row.id, { text })} />
            </div>
            <div className="flex flex-wrap gap-2 items-end">
              <label className="flex flex-col min-w-0 flex-1">{t("settings.fishBatch.voice", { n })}
                <select className={field} value={row.voice} aria-invalid={problem === "noTranscript"}
                  onChange={(e) => update(row.id, { voice: e.target.value })}>
                  <option value="">{t("settings.fishBatch.noVoice")}</option>
                  {voices.map((v) => (
                    <option key={v.name} value={v.name} disabled={!v.transcript?.trim()}>
                      {v.name}{!v.transcript?.trim() && ` · ${t("settings.fishBatch.noTranscript")}`}
                    </option>
                  ))}
                </select>
              </label>
              <label className="flex flex-col">{t("settings.fishBatch.seed", { n })}
                <input className={field} inputMode="numeric" value={row.seed} aria-invalid={problem === "invalidSeed"}
                  onChange={(e) => update(row.id, { seed: e.target.value })} />
              </label>
              {drafts.length > 1 && <button type="button" className={button} onClick={() => {
                setValidation(null);
                setDrafts(drafts.filter((draft) => draft.id !== row.id));
              }}>{t("settings.fishBatch.remove", { n })}</button>}
            </div>
            {problem && <p role="alert" className={errorClass}>{t(`settings.fishBatch.${problem}`, { n })}</p>}
          </fieldset>
        );
      })}
      <div className="flex gap-2 flex-wrap items-center">
        <button type="button" className={button} disabled={running || drafts.length >= 4}
          onClick={() => setDrafts([...drafts, blank(nextId.current++)])}>{t("settings.fishBatch.add")}</button>
        <button type="button" className={button} disabled={running || !cuda || saving || !capabilities || loadError !== null}
          onClick={() => void start()}>{t("settings.fishBatch.start")}</button>
        {running && <button type="button" className={button} onClick={() => {
          release();
          setResults([]);
          setStatus({ phase: "cancelled" });
        }}>{t("common.cancel")}</button>}
        {status.phase !== "idle" && status.phase !== "failed" && (
          <span role="status">{t(`settings.fishBatch.${status.phase}`)}</span>
        )}
      </div>
      {status.phase === "failed" && <p role="alert" className={errorClass}>
        {status.cause === "networkFailed" ? t("settings.fishBatch.networkFailed") :
          t(`settings.fishBatch.${status.cause.reason}`, { message: status.cause.message })}
      </p>}
      <div ref={players} className="space-y-2">
        {results.map(({ index, url }) => {
          const n = index + 1;
          return (
            <div key={url} className="flex flex-wrap items-center gap-2">
              <span>{t("settings.fishBatch.result", { n })}</span>
              <audio controls preload="none" src={url} aria-label={t("settings.fishBatch.play", { n })} />
              <a href={url} download={`fish-${n}.wav`} className={button}>{t("settings.fishBatch.download", { n })}</a>
            </div>
          );
        })}
      </div>
    </div>
  );
}
