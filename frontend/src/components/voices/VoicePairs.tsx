import { useEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, type VoiceEntry } from "../../lib/api";
import { errorText, voiceLabel } from "../../lib/voices";
import { acoustic, compareJev, loadProfile } from "../../lib/voicePair";
import VoicePreview from "./VoicePreview";

type Mode = "similar" | "complementary";
type Match = { voice: VoiceEntry; score: number; hz: number };
const button = "px-2 py-1 rounded border border-[var(--color-border)] hover:text-[var(--color-accent)] disabled:opacity-50";

export default function VoicePairs({ source, candidates, close }: {
  source: VoiceEntry; candidates: VoiceEntry[]; close: () => void;
}) {
  const { t } = useTranslation();
  const [jev, setJev] = useState<boolean | "unknown" | null>(null);
  const [enabled, setEnabled] = useState(true);
  const useJev = jev === true && enabled;
  const [mode, setMode] = useState<Mode | null>(null);
  const [rows, setRows] = useState<Match[]>([]);
  const [progress, setProgress] = useState<number | null>(null);
  const [skipped, setSkipped] = useState(0);
  const [error, setError] = useState("");
  const controller = useRef<AbortController | null>(null);
  useEffect(() => {
    let ignore = false;
    const timer = setTimeout(() => { ignore = true; setJev("unknown"); }, 10000);
    void api.setupStatus().then(s => {
      if (!ignore) setJev(s.components.some(c => c.id === "qwen-audio-jev" && c.installed));
    }).catch(() => { if (!ignore) setJev("unknown"); }).finally(() => clearTimeout(timer));
    return () => { ignore = true; clearTimeout(timer); controller.current?.abort(); };
  }, []);
  const run = async (kind: Mode) => {
    if (controller.current) return;
    const task = new AbortController();
    controller.current = task;
    const signal = task.signal;
    setMode(kind);
    setRows([]);
    setSkipped(0);
    setProgress(0);
    setError("");
    try {
      const a = await loadProfile(source, signal);
      if (!a) throw new Error(t("voices.sampleFailed"));
      const matches: Match[] = [];
      for (const voice of candidates) {
        signal.throwIfAborted();
        const b = await loadProfile(voice, signal).catch(() => null);
        signal.throwIfAborted();
        if (!b || (b.clip.length === a.clip.length && b.clip.every((v, i) => v === a.clip[i]))) {
          setSkipped(n => n + 1);
        } else {
          const base = acoustic(a, b)[kind];
          const judgement = useJev ? await compareJev(a, b, AbortSignal.any([signal, AbortSignal.timeout(90000)]), t("audioTools.incomplete")) : null;
          signal.throwIfAborted();
          // Jev can rate even duplicate clips as distinct. Keep acoustics dominant.
          const score = judgement ? 0.8 * base + 0.2 * judgement[kind] : base;
          matches.push({ voice, score, hz: b.hz });
          setRows([...matches].sort((x, y) => y.score - x.score).slice(0, 5));
        }
        setProgress(n => (n ?? 0) + 1);
      }
    } catch (e) {
      if (!signal.aborted) setError(errorText(e));
    } finally {
      controller.current = null;
      if (!signal.aborted) setProgress(null);
    }
  };

  return <section className="mx-5 mt-2 p-3 rounded-lg border border-[var(--color-border)] text-xs space-y-2 overflow-y-auto max-h-[40vh]">
    <div className="flex items-center gap-2">
      <VoicePreview voice={source} />
      <strong className="truncate flex-1">{t("voices.pair")} · {voiceLabel(source)}</strong>
      <button type="button" className={button} onClick={close}>{t("voices.cancel")}</button>
    </div>
    <p>{t("voices.pairHint")} · {t("voices.acoustics")} · {candidates.length}</p>
    {jev === "unknown" && <p role="status">{t("voices.jevUnknown")}</p>}
    {jev === true && <label className="flex gap-2"><input type="checkbox" checked={enabled} disabled={progress !== null}
      onChange={e => { setEnabled(e.target.checked); setRows([]); setMode(null); setSkipped(0); setError(""); }} /> {t("audioTools.jev")}</label>}
    <div className="flex flex-wrap items-center gap-2">
      {(["similar", "complementary"] as const).map(kind =>
        <button type="button" key={kind} className={button} disabled={jev === null || progress !== null || !candidates.length}
          aria-pressed={mode === kind} onClick={() => void run(kind)}>{t(`voices.${kind}`)}</button>)}
      <span role="status">{mode && t(`voices.${mode}`)} {progress !== null && `${progress}/${candidates.length}`}
        {skipped > 0 && ` · ${t("voices.skippedPairs")} ${skipped}`}</span>
    </div>
    {error && <p role="alert" className="break-words text-[var(--color-warn)]">{error}</p>}
    {rows.map(row => <div key={row.voice.name} className="flex items-center gap-2">
      <VoicePreview voice={row.voice} />
      <span className="flex-1 truncate" title={row.voice.name}>{voiceLabel(row.voice)}</span>
      <span>{t("voices.pairPitch", { hz: Math.round(row.hz) })} · {(100 * row.score).toFixed(1)}/100</span>
    </div>)}
  </section>;
}
