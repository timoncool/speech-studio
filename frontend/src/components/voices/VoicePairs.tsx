import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { apiFetch, type VoiceEntry } from "../../lib/api";
import { profile, rank, type Profile } from "../../lib/voicePair";
import { sampleUrl, stopPreview } from "../../lib/voicePreview";
import { voiceLabel } from "../../lib/voices";
import VoicePreview from "./VoicePreview";

type Props = { shown: VoiceEntry[]; source: string; onClose: () => void; filterKey: string };

export default function VoicePairs(props: Props) {
  const [cache] = useState(() => new Map<string, Profile>());
  if (!props.source) return null;
  const key = JSON.stringify([props.filterKey, props.source, props.shown.map(v => [sampleUrl(v), v.audio_revision ?? v.revision])]);
  return <Comparison key={key} {...props} cache={cache} />;
}

function Comparison({ shown, source, onClose, cache }: Props & { cache: Map<string, Profile> }) {
  const { t } = useTranslation();
  const [contrast, setContrast] = useState(false);
  const [result, setResult] = useState<string[]>();
  const [errors, setErrors] = useState<string[]>([]);
  const [changed, setChanged] = useState(false);
  const request = useRef<AbortController | null>(null);
  useLayoutEffect(() => () => request.current?.abort(), []);
  const [started, setStarted] = useState(false);
  const voices = new Map(shown.map(v => [v.name, v]));
  const origin = voices.get(source);
  if (!origin) return null;

  function invalidate() {
    request.current?.abort();
    stopPreview();
    cache.clear();
    setChanged(true);
    setResult(undefined);
  }

  async function compare(start: VoiceEntry, opposite: boolean) {
    setContrast(opposite);
    setErrors([]);
    setResult(undefined);
    const profiles = new Map<string, Profile>();
    request.current = new AbortController();
    const { signal } = request.current;
    for (const voice of [start, ...voices.values()]) {
      if (signal.aborted) return;
      if (profiles.has(voice.name)) continue;
      const revision = voice.audio_revision;
      let features = revision ? cache.get(revision) : undefined;
      if (!features) {
        try {
          const response = await apiFetch(sampleUrl(voice) + "&profile=1", { signal });
          if (signal.aborted) return;
          if (response.status === 409) return invalidate();
          if (response.ok && Number(response.headers.get("content-length")) <= 384044) {
            const bytes = await response.arrayBuffer();
            if (signal.aborted) return;
            features = profile(bytes) ?? undefined;
          }
        } catch {
          if (signal.aborted) return;
          features = undefined;
        }
        if (!features) {
          setErrors(previous => [...previous, voiceLabel(voice)]);
          if (voice === start) break;
          continue;
        }
        if (revision) cache.set(revision, features);
      }
      profiles.set(voice.name, features);
    }
    const base = profiles.get(source);
    setResult(base ? rank(base, profiles).map(match => match.name) : []);
  }


  return (
    <section className="mx-5 mt-2 p-2 rounded-lg border border-[var(--color-border)] text-xs overflow-auto max-h-48 shrink-0">
      <div className="flex items-center gap-3 flex-wrap">
        <VoicePreview voice={origin} onFailure={invalidate} />
        <strong>{voiceLabel(origin)}</strong>
        {[false, true].map(opposite => (
          <button key={String(opposite)} type="button" disabled={changed || (started && !result)}
            className="text-[var(--color-accent)] disabled:opacity-50 hover:underline"
            aria-pressed={started && contrast === opposite}
            onClick={() => { setStarted(true); void compare(origin, opposite); }}>
            {t(opposite ? "audition.contrast" : "audition.similar")}
          </button>
        ))}
        <button type="button" className="ml-auto" onClick={onClose}>{t("a11y.close")}</button>
      </div>
      <p className="text-[var(--color-muted)]">{t("audition.relative")}</p>
      {changed ? <p role="alert">{t("audition.changed")}</p> :
        started && !result && <p role="status">{t("audition.running")}</p>}
      {errors.length > 0 && <p role="alert" className="text-[var(--color-warn)]">{t("audition.invalid")}: {errors.join(", ")}</p>}
      {result?.length === 0 && <p role="status">{t("audition.empty")}</p>}
      <ol>
        {(contrast ? result?.slice().reverse() : result)?.map(name => {
          const voice = voices.get(name)!;
          return <li key={name}><VoicePreview voice={voice} onFailure={invalidate} /> {voiceLabel(voice)}</li>;
        })}
      </ol>
    </section>
  );
}
