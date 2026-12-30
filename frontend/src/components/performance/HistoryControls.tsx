import { useLayoutEffect, useRef, useState, type RefObject } from "react";
import { useTranslation } from "react-i18next";
import type { Audition } from "../../lib/performance/managedTake";
import type { Take } from "../../lib/speech";
import { control } from "../../lib/performance/control";
import type { HistorySource, Preview, Phase } from "../../lib/performance/historyTypes";

export default function HistoryControls({ activeRef, source, driver, take, managed }: {
  activeRef: RefObject<(() => void) | null>; source: HistorySource; driver: Audition; take: Take; managed: boolean;
}) {
  const { t, i18n } = useTranslation();
  const [phase, setPhase] = useState<Phase>("idle");
  const [preview, setPreview] = useState<Preview>();
  const session = useRef<{ preview?: Preview; audio?: HTMLAudioElement; checking?: boolean; accepting?: boolean } | null>(null);
  useLayoutEffect(() => {
    return () => {
      if (session.current) activeRef.current?.();
    };
  }, [driver, activeRef, managed]);

  function cancel(intent: Preview) {
    void intent.cancel().catch(() => console.error("acting_cancel_failed"));
  }
  function begin() {
    activeRef.current?.();
    const attempt: NonNullable<typeof session.current> = {};
    session.current = attempt;
    const stop = () => {
      session.current = null;
      activeRef.current = null;
      if (attempt.audio) {
        attempt.audio.pause();
        URL.revokeObjectURL(attempt.audio.src);
      }
      if (attempt.preview && !attempt.accepting) cancel(attempt.preview);
      setPreview(undefined);
      setPhase("idle");
    };
    activeRef.current = stop;
    return attempt;
  }
  function fail(attempt: NonNullable<typeof session.current>) {
    if (session.current !== attempt) return;
    activeRef.current?.();
    setPhase("failed");
  }
  async function listen() {
    const attempt = begin();
    setPhase("loading");
    try {
      const blob = await source.listen();
      if (session.current !== attempt) return;
      const audio = new Audio(URL.createObjectURL(blob));
      attempt.audio = audio;
      audio.onended = () => { if (session.current === attempt) activeRef.current?.(); };
      audio.onerror = () => fail(attempt);
      await audio.play();
      if (session.current === attempt) setPhase("playing");
    } catch { fail(attempt); }
  }
  async function plan() {
    const attempt = begin();
    setPhase("planning");
    try {
      const intent = await source.preview();
      if (session.current !== attempt) return cancel(intent);
      attempt.preview = intent;
      setPreview(intent);
      setPhase("review");
    } catch { fail(attempt); }
  }
  async function submit() {
    const attempt = session.current;
    if (!attempt || !preview || attempt.preview !== preview || attempt.accepting || attempt.checking) return;
    try {
      if (phase === "review") {
        attempt.checking = true;
        setPhase("checking");
        await preview.recheck();
        attempt.checking = false;
        if (session.current === attempt) setPhase("confirmed");
      } else if (phase === "confirmed") {
        attempt.accepting = true;
        setPhase("accepting");
        await preview.accept();
        if (session.current === attempt) activeRef.current?.();
      }
    } catch { fail(attempt); }
  }
  const qc = take.qc?.text_checked ? take.qc.passed ? "passed" : "failed" : "unavailable";
  const allowed = managed && !driver.protectedTake && qc === "passed" && take.source === "managed"
    && take.cut == null && driver.block.active !== take.n;
  const playing = phase === "playing" || phase === "loading";
  const busy = phase === "accepting" || phase === "checking" || phase === "planning";
  return <section data-author-unlink="" className="grid gap-1 text-xs" aria-live="polite">
    <strong>{t("fk019.take", { n: take.n.toLocaleString(i18n.language) })} · {t(`fk041.qc.${qc}`)}</strong>
    {take.qc?.text_checked && <span>{t("fk041.wer", { value: new Intl.NumberFormat(i18n.language, { style: "percent", maximumFractionDigits: 2 }).format(take.qc.wer) })}</span>}
    <button type="button" className={control} disabled={busy}
      onClick={() => playing ? activeRef.current?.() : void listen()}>{t(playing ? "speech.stopPlaying" : "speech.play")}</button>
    {!allowed ? <span>{t(driver.protectedTake ? "fk040.protected" : "fk042.listenOnly")}</span> : <>
      <span>{t("fk040.saved", { language: driver.language })} · {driver.text}</span>
      {preview && <>
        <p>{t("fk040.constraints")} {preview.plan.constraints.join(", ") || t("manner.none")}</p>
        <p>{t("manner.losses")} {preview.plan.losses.join(", ") || t("manner.none")}</p>
      </>}
      {phase === "review" ? <button type="button" className={control} onClick={submit}>{t("fk042.recheck")}</button>
        : <button type="button" className={control} disabled={busy} onClick={plan}>{t("fk040.plan")}</button>}
      <button type="button" className={control} disabled={phase !== "confirmed"} onClick={submit}>{t("fk040.accept")}</button>
      {phase !== "confirmed" && <span>{t("fk042.required")}</span>}
      {(preview || phase === "planning") && <button type="button" className={control} disabled={phase === "accepting"}
        onClick={() => activeRef.current?.()}>{t("common.cancel")}</button>}
    </>}
    {busy && <span role="status">{t("status.working")}</span>}
    {phase === "failed" && <span role="alert">{t("fk040.unavailable")}</span>}
  </section>;
}
