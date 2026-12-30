import { useCallback, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { VOICES_CHANGED } from "../../lib/mcpBridge";
import { useVoices } from "../../lib/voices";
import type { Audition, Review, Trial } from "../../lib/performance/managedTake";
import type { Requested } from "../../lib/performance/types";
import { playedFrames, reviewReference, type Recording, type ReferenceTarget } from "../../lib/performance/referenceReview";

type Props = {
  driver: Audition;
  target: ReferenceTarget;
  onPlan: (trial: Trial, plan: Review) => void;
  onReset: () => void;
  onAuto: () => void;
  reviewed: boolean;
};

export default function ReviewedReferencePlayer({ driver, target, onPlan, onReset, onAuto, reviewed }: Props) {
  const { t } = useTranslation();
  const { listing, error } = useVoices();
  const voice = listing?.voices.find(entry => entry.name === target.voice);
  const [mode, setMode] = useState<Requested>("auto");
  const [failed, setFailed] = useState(false);
  const [complete, setComplete] = useState(false);
  const [recording, setRecording] = useState<Recording>();
  const audio = useRef<HTMLAudioElement>(null);
  const attempt = useRef<{
    controller: AbortController;
    url?: string;
    approve?: (played: [number, number][]) => void;
  } | null>(null);
  const channel = target.channel;
  const available = channel.current() && !error && voice?.revision && voice.audio_revision && voice.card.kind !== "preset"
    && !listing?.broken.some(item => item.name === target.voice);
  const transcript = voice?.transcript?.trim();

  const release = useCallback(() => {
    const active = attempt.current;
    attempt.current = null;
    active?.controller.abort();
    if (audio.current) {
      audio.current.pause();
      audio.current.removeAttribute("src");
    }
    if (active?.url) URL.revokeObjectURL(active.url);
  }, []);

  const reset = useCallback((failure: boolean) => {
    release();
    setRecording(undefined);
    setComplete(false);
    setFailed(failure);
    setMode("auto");
    onReset();
  }, [release, onReset, setRecording, setComplete, setFailed, setMode]);

  const source = JSON.stringify([available, voice?.revision, voice?.audio_revision, voice?.card.consent, voice?.transcript]);
  useLayoutEffect(() => {
    if (attempt.current) reset(true);
  }, [source, reset]);

  useLayoutEffect(() => {
    const invalidate = () => { if (attempt.current) reset(true); };
    const unsubscribe = channel.onInvalidate(invalidate);
    window.addEventListener("blur", invalidate);
    window.addEventListener(VOICES_CHANGED, invalidate);
    document.addEventListener("visibilitychange", invalidate);
    return () => {
      unsubscribe();
      window.removeEventListener("blur", invalidate);
      window.removeEventListener(VOICES_CHANGED, invalidate);
      document.removeEventListener("visibilitychange", invalidate);
      release();
    };
  }, [channel, release, reset]);

  async function open(next: Requested) {
    reset(false);
    if (next === "auto") return;
    if (!available || !channel.current() || (next === "in_context" && !transcript)) {
      setFailed(true);
      return;
    }
    setMode(next);
    const controller = new AbortController();
    const { signal } = controller;
    attempt.current = { controller };
    try {
      const result = await reviewReference(driver, target, next, transcript, signal, wav =>
        new Promise((resolve, reject) => {
          const active = attempt.current;
          if (!active || signal.aborted) return reject(Error("stale_source"));
          signal.addEventListener("abort", () => reject(signal.reason), { once: true });
          active.url = URL.createObjectURL(wav.blob);
          active.approve = resolve;
          setRecording({ ...wav, url: active.url });
        }));
      if (!signal.aborted) onPlan(result.trial, result.plan);
    } catch {
      if (!signal.aborted) reset(true);
    }
  }

  function update(element: HTMLAudioElement) {
    if (!recording || element !== audio.current) return;
    if (!channel.current() || element.error || element.muted || !element.volume
      || element.src !== recording.url || element.currentSrc !== recording.url) return reset(true);
    setComplete(!!playedFrames(element, recording));
  }

  return <div className="grid gap-2">
    {available && <label>{t("fk044.mode", { voice: target.voice })}
      <select value={mode} onChange={event => void open(event.target.value as Requested)}>
        <option value="auto">{t("fk044.auto")}</option>
        <option value="in_context" disabled={!transcript}>{t("fk044.context")}</option>
        <option value="x_vector_only">{t("fk044.vector")}</option>
      </select>
    </label>}
    {mode === "auto" ? <button type="button" onClick={onAuto}>{t("fk040.plan")}</button> : <>
      {mode === "in_context" && <p data-mcp-secret="">{transcript}</p>}
      {!reviewed && recording && <audio key={recording.url} ref={audio} controls preload="metadata"
        aria-label={t("fk044.listen")} src={recording.url} className="w-full"
        onTimeUpdate={event => update(event.currentTarget)} onPause={event => update(event.currentTarget)}
        onEnded={event => update(event.currentTarget)} onVolumeChange={event => update(event.currentTarget)}
        onSeeking={() => setComplete(false)} onSeeked={event => update(event.currentTarget)}
        onEmptied={() => reset(true)} onError={() => reset(true)} />}
      {!reviewed && <button type="button" disabled={!complete} onClick={event => {
        const active = attempt.current;
        if (!event.isTrusted || !active?.approve || !audio.current || !recording) return;
        const played = playedFrames(audio.current, recording);
        if (!played || !channel.current()) return reset(true);
        active.approve(played);
        active.approve = undefined;
        setRecording(undefined);
        setComplete(false);
        audio.current.pause();
        URL.revokeObjectURL(recording.url);
        active.url = undefined;
      }}>{t("fk044.confirm")}</button>}
    </>}
    {failed && <p role="alert">{t("fk044.failed")}</p>}
  </div>;
}
