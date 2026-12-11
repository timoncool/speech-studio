import { useEffect, useRef, useState, type FormEvent } from "react";
import { useTranslation } from "react-i18next";
import { api, type VoiceEntry } from "../../lib/api";
import { audioEvents, decisionStep, type Decision, type DecisionStep } from "../../lib/audioTools";

const inputClass = "block w-full rounded border border-[var(--color-border)] bg-[var(--color-surface)] px-2 py-1 text-sm";
const buttonClass = "rounded border border-[var(--color-border)] px-3 py-1.5 text-sm disabled:opacity-50";

function useAudioTool() {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const active = useRef<AbortController | null>(null);
  useEffect(() => () => active.current?.abort(), []);

  const run = async (work: (signal: AbortSignal) => Promise<void>) => {
    if (active.current) return;
    const controller = new AbortController();
    active.current = controller;
    setBusy(true);
    setError("");
    try {
      await work(controller.signal);
    } catch (err) {
      if (!controller.signal.aborted) setError(err instanceof Error ? err.message : String(err));
    } finally {
      active.current = null;
      setBusy(false);
    }
  };
  return { busy, error, run, stop: () => active.current?.abort() };
}

export function FishBatchTool() {
  const { t, i18n } = useTranslation();
  const [text, setText] = useState("");
  const [voice, setVoice] = useState("");
  const [voices, setVoices] = useState<VoiceEntry[]>([]);
  const [voiceError, setVoiceError] = useState("");
  const [results, setResults] = useState<Record<number, string>>({});
  const { busy, error, run, stop } = useAudioTool();
  const requests = text.split(/\r?\n\s*\n/).map(value => value.trim()).filter(Boolean);
  useEffect(() => {
    let mounted = true;
    void api.voices().then(value => { if (mounted) setVoices(value.voices); }, err => { if (mounted) setVoiceError(String(err)); });
    return () => { mounted = false; };
  }, []);

  const submit = (event: FormEvent) => {
    event.preventDefault();
    void run(async signal => {
      setResults({});
      const received = new Set<number>();
      for await (const event of audioEvents("/audio-tools/fish/batch", {
        signal, headers: { "Content-Type": "application/json" },
        body: JSON.stringify({ requests: requests.map(text => ({ text, voice: voice || undefined })) }),
      }, t("audioTools.incomplete"))) {
        if (event.type !== "task.batch.result") continue;
        const { index, result } = event;
        if (index == null || !Number.isInteger(index) || index < 0 || index >= requests.length || received.has(index) || !result?.audio) {
          throw new Error(t("audioTools.incomplete"));
        }
        received.add(index);
        const url = `data:audio/wav;base64,${result.audio}`;
        setResults(values => ({ ...values, [index]: url }));
      }
      if (received.size !== requests.length) throw new Error(t("audioTools.incomplete"));
    });
  };

  return <form className="space-y-2" onSubmit={submit}>
    <label className="block text-xs">{t("audioTools.batchText")}
      <textarea className={inputClass} rows={4} value={text} onChange={event => setText(event.target.value)} disabled={busy} />
    </label>
    <label className="block text-xs">{t("audioTools.reference")}
      <select className={inputClass} value={voice} onChange={event => setVoice(event.target.value)} disabled={busy}>
        <option value="">{t("audioTools.noReference")}</option>
        {voices.filter(voice => voice.transcript?.trim()).map(voice => <option key={voice.name} value={voice.name}>{voice.name}</option>)}
      </select>
    </label>
    <button title={t("hint.fishBatchRun")} type="submit" className={buttonClass} disabled={busy || requests.length < 1 || requests.length > 4 || requests.some(text => [...text].length > 1200)}>{t("audioTools.synthesize")}</button>
    {busy && <button title={t("hint.cancelWork")} type="button" className={buttonClass} onClick={stop}>{t("audioTools.cancel")}</button>}
    {(error || voiceError) && <p role="alert" className="text-xs text-[var(--color-danger,#ef4444)]">{error || voiceError}</p>}
    {Object.entries(results).map(([index, src]) => <div key={index} className="flex flex-wrap items-center gap-2">
      <audio controls src={src} aria-label={t("audioTools.clip", { index: Number(index) + 1 })} />
      <a title={t("hint.fishSaveClip")} href={src} download={`fish-audio-${Number(index) + 1}.wav`} className={buttonClass}>{t("audioTools.saveClip", { index: new Intl.NumberFormat(i18n.language).format(Number(index) + 1) })}</a>
    </div>)}
  </form>;
}

function DecisionSummary({ answer }: { answer: Decision }) {
  const { t, i18n } = useTranslation();
  const percent = new Intl.NumberFormat(i18n.language, { style: "percent", maximumFractionDigits: 1 });
  return <div className="space-y-1">
    {answer.choice && <strong>{answer.choice}</strong>}
    {typeof answer.noul === "number" && <span>{percent.format(answer.noul)}</span>}
    {typeof answer.score === "number" && <span>{t("audioTools.score", { value: new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 2 }).format(answer.score) })}</span>}
    {answer.probabilities && <dl className="grid grid-cols-[1fr_auto] gap-x-4">
      {Object.entries(answer.probabilities).map(([key, probability]) => <div key={key} className="contents">
        <dt>{answer.legend?.[key] || key}</dt><dd>{percent.format(probability)}</dd>
      </div>)}
    </dl>}
  </div>;
}

export function JevAudioTool() {
  const { t, i18n } = useTranslation();
  const [kind, setKind] = useState<"noul" | "choice" | "score">("noul");
  const [question, setQuestion] = useState("");
  const [labels, setLabels] = useState("");
  const [stream, setStream] = useState(false);
  const [file, setFile] = useState<File | null>(null);
  const [answer, setAnswer] = useState<Decision | null>(null);
  const [steps, setSteps] = useState<DecisionStep[]>([]);
  const { busy, error, run, stop } = useAudioTool();
  const criteria = kind === "noul" ? [] : labels.split(/\r?\n/).map(label => label.trim()).filter(Boolean);
  const time = new Intl.NumberFormat(i18n.language, { maximumFractionDigits: 2 });

  const submit = (event: FormEvent) => {
    event.preventDefault();
    if (!file) return;
    void run(async signal => {
      setAnswer(null);
      setSteps([]);
      const body = new FormData();
      body.set("audio", file);
      body.set("request", JSON.stringify({ question, criteria, stream, decision_type: kind }));
      let complete = false;
      for await (const event of audioEvents("/audio-tools/jev", { signal, body }, t("audioTools.incomplete"))) {
        if (event.type === "task.stream.event") {
          const current = (event.event?.artifacts ?? []).filter(artifact => artifact.meta?.schema === "qwen_audio_jev.stream_step.v1").map(artifact => decisionStep(artifact.payload));
          if (current.length) setSteps(steps => [...steps, ...current]);
        } else if (event.type === "task.stream.done") {
          const result = event.result?.custom_schema_output?.data;
          if (!result) throw new Error(t("audioTools.incomplete"));
          if ("steps" in result) setSteps(result.steps);
          else setAnswer(Object.values(result.answers)[0] ?? null);
          complete = true;
        }
      }
      if (!complete) throw new Error(t("audioTools.incomplete"));
    });
  };

  return <form className="space-y-2" onSubmit={submit}>
    <label className="block text-xs">{t("audioTools.recording")}
      <input type="file" accept="audio/*,.wav,.flac,.mp3,.m4a,.ogg,.opus" className={inputClass} onChange={event => setFile(event.target.files?.[0] ?? null)} disabled={busy} />
    </label>
    <label className="block text-xs">{t("audioTools.question")}
      <input className={inputClass} maxLength={600} value={question} onChange={event => setQuestion(event.target.value)} disabled={busy} />
    </label>
    <label className="block text-xs">{t("audioTools.mode")}
      <select className={inputClass} value={kind} onChange={event => {
        const value = event.target.value;
        if (value === "noul" || value === "choice" || value === "score") setKind(value);
      }} disabled={busy}>
        <option value="noul">{t("audioTools.probability")}</option>
        <option value="choice">{t("audioTools.choice")}</option>
        <option value="score">{t("audioTools.rating")}</option>
      </select>
    </label>
    {kind !== "noul" && <label className="block text-xs">{t("audioTools.criteria")}
      <textarea className={inputClass} rows={2} value={labels} onChange={event => setLabels(event.target.value)} disabled={busy} />
    </label>}
    <label className="flex items-center gap-2 text-xs"><input type="checkbox" checked={stream} onChange={event => setStream(event.target.checked)} disabled={busy} />{t("audioTools.stream")}</label>
    <button title={t("hint.jevRun")} type="submit" className={buttonClass} disabled={busy || !file || !question.trim() || (kind !== "noul" && (criteria.length < 2 || criteria.length > (kind === "score" ? 10 : 12)))}>{t("audioTools.analyze")}</button>
    {busy && <button title={t("hint.cancelWork")} type="button" className={buttonClass} onClick={stop}>{t("audioTools.cancel")}</button>}
    {error && <p role="alert" className="text-xs text-[var(--color-danger,#ef4444)]">{error}</p>}
    {answer && <DecisionSummary answer={answer} />}
    {steps.length > 0 && <ol className="max-h-60 space-y-2 overflow-auto" aria-label={t("audioTools.stream")}>
      {steps.map((step, index) => <li key={index} className="border-b border-[var(--color-border)] pb-1">
        <div className="text-xs text-[var(--color-muted)]">{t("audioTools.timestamp", { value: time.format(step.time_seconds) })}</div>
        {Object.values(step.response.answers).map((answer, index) => <DecisionSummary key={index} answer={answer} />)}
      </li>)}
    </ol>}
  </form>;
}
