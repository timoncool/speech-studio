import { useCallback, useContext, useLayoutEffect, useRef, useState } from "react";
import { ActingContext } from "../../lib/performance/editor";
import { referenceTarget } from "../../lib/performance/referenceReview";
import ReviewedReferencePlayer from "./ReviewedReferencePlayer";
import { useTranslation } from "react-i18next";
import { speechApi } from "../../lib/speech";
import type { Audition, Published, Review, Trial } from "../../lib/performance/managedTake";

type Props = { driver: Audition; writing: { current: boolean }; onClose: () => void };
type Phase = "draft" | "review" | "running" | "recover" | "cancelled" | "error" | "done" | "accepted";
type Player = { audio: HTMLAudioElement; url?: string };

export default function ActingAudition({ driver, writing, onClose }: Props) {
  const editor = useContext(ActingContext);
  const target = referenceTarget(editor, driver);
  const [session, setSession] = useState({ driver, generation: 0 });
  if (session.driver !== driver) setSession({ driver, generation: session.generation + 1 });
  return <AuditionSession key={JSON.stringify([session.generation, driver.pid, editor?.revision, driver.block?.id, target?.voice, target?.role_id])}
    driver={driver} writing={writing} onClose={onClose} target={target} />;
}

function AuditionSession({ driver, writing, onClose, target }: Props & { target: ReturnType<typeof referenceTarget> }) {
  const { t, i18n } = useTranslation();
  const [trial, setTrial] = useState<Trial>(() => driver.trial());
  const [explicit, setExplicit] = useState(false);
  const [phase, setPhase] = useState<Phase>(driver.pending ? "recover" : "draft");
  const [plan, setPlan] = useState<Review | undefined>(driver.pending?.plan);
  const [confirmed, setConfirmed] = useState(false);
  const [published, setPublished] = useState<Published>();
  const [busy, setBusy] = useState(false);
  const [failed, setFailed] = useState(false);
  const [playing, setPlaying] = useState(false);
  const [cancelRequested, setCancelRequested] = useState(driver.pending?.cancelled === true);
  const [heard, setHeard] = useState(false);
  const [permission, setPermission] = useState<string>();
  const run = useRef({ serial: 0, pending: false, started: !!driver.pending, timer: 0, player: null as Player | null });
  const stop = () => {
    const player = run.current.player;
    run.current.player = null;
    if (player) {
      player.audio.pause();
      if (player.url) URL.revokeObjectURL(player.url);
    }
    setPlaying(false);
  };
  useLayoutEffect(() => {
    const state = run.current;
    function leave() {
      if (writing.current) return;
      state.serial++;
      window.clearTimeout(state.timer);
      state.pending = false;
      stop();
      setBusy(false);
      setPermission(undefined);
      setConfirmed(false);
      setHeard(false);
      if (state.started) setPhase("recover");
    }
    window.addEventListener("blur", leave);
    document.addEventListener("visibilitychange", leave);
    return () => {
      state.serial++;
      window.clearTimeout(state.timer);
      window.removeEventListener("blur", leave);
      document.removeEventListener("visibilitychange", leave);
      stop();
      if (state.started && !driver.pending && driver.current()) driver.refresh();
    };
  }, [driver, writing]);

  function live(serial: number) {
    return run.current.serial === serial && driver.current();
  }

  async function perform(action: (serial: number) => Promise<void>) {
    const state = run.current;
    if (state.pending || writing.current || !driver.current()) return;
    window.clearTimeout(state.timer);
    state.pending = true;
    const serial = ++state.serial;
    stop();
    setPermission(undefined);
    setBusy(true);
    setFailed(false);
    try {
      await action(serial);
    } catch {
      if (live(serial)) {
        setFailed(true);
        setHeard(false);
        if (state.started && phase !== "done") setPhase("recover");
      }
    } finally {
      if (state.serial === serial) {
        state.pending = false;
        setBusy(false);
      }
    }
  }

  async function inspect(serial: number, cancel = false) {
    if (!plan) throw Error("acting_response");
    const report = await trial.status(plan, cancel);
    if (!live(serial)) return;
    if (report.status === "done") {
      setPublished(report);
      setPhase("done");
    } else if (report.status === "error" || report.status === "cancelled") {
      run.current.started = false;
      setPhase(report.status);
    } else {
      setPhase("running");
      run.current.timer = window.setTimeout(() => {
        if (live(serial)) void perform(inspect);
      }, 800);
    }
  }

  async function start(serial: number) {
    if (!confirmed || !plan || run.current.started) return;
    if (explicit && !target?.channel.current()) throw Error("stale_source");
    run.current.started = true;
    setPhase("running");
    try {
      await trial.start(plan);
    } catch {
      if (live(serial)) setFailed(true);
    }
    if (live(serial)) await inspect(serial);
  }

  async function cancel(serial: number) {
    setCancelRequested(true);
    try {
      await inspect(serial, true);
    } catch {
      if (!live(serial)) return;
      setFailed(true);
      await inspect(serial);
    }
  }

  async function play(serial: number, candidate: boolean) {
    setHeard(false);
    const blob = candidate && published ? await trial.audio(published.frames) : undefined;
    if (!live(serial)) return;
    const audio = new Audio();
    const url = blob && URL.createObjectURL(blob);
    run.current.player = { audio, url };
    const finish = (success: boolean) => {
      if (!live(serial) || run.current.player?.audio !== audio) return;
      stop();
      setFailed(!success);
      setHeard(success && candidate);
    };
    audio.onended = () => finish(!candidate || !!published && !audio.error
      && Math.abs(audio.currentTime - published.take.duration) < 0.01);
    audio.onerror = () => finish(false);
    if (url) audio.src = url;
    else if (!candidate && driver.original) audio.src = speechApi.takeUrl(driver.pid, driver.original.file);
    else throw Error("acting_response");
    setPlaying(true);
    try {
      await audio.play();
    } catch {
      finish(false);
    }
  }

  async function accept(serial: number) {
    if (!permission || !heard || !published?.checked || cancelRequested) return;
    writing.current = true;
    try {
      await trial.accept(permission);
      run.current.started = false;
      if (live(serial)) {
        setPhase("accepted");
        onClose();
      }
    } finally {
      writing.current = false;
    }
  }

  const number = new Intl.NumberFormat(i18n.language);
  const resetReference = useCallback(() => {
    setTrial(driver.trial());
    setExplicit(false);
    setConfirmed(false);
    setPlan(undefined);
    setPhase("draft");
  }, [driver]);
  const autoPlan = () => void perform(async serial => {
    const review = await trial.plan();
    if (live(serial)) { setPlan(review); setPhase("review"); }
  });
  return <section className="grid gap-2 border-t border-[var(--color-border)] pt-2">
    <p>{t("fk040.saved", { language: driver.language })}</p>
    <p>{driver.text}</p>
    {driver.protectedTake && <p>{t("fk040.protected")}</p>}
    <p>{t("fk040.limits")}</p>
    <p>{t("fk040.late")}</p>
    <div className="grid grid-cols-2 gap-2">
      <div>{t("fk040.current")} {driver.original ? <>
        {number.format(driver.original.n)}
        <button type="button" className="block" disabled={busy || playing || phase === "running"}
          onClick={() => void perform(serial => play(serial, false))}>{t("speech.play")}</button>
      </> : t("manner.none")}</div>
      <div>{t("fk040.candidate")} {phase === "done" && published ? <>
        {number.format(published.take.n)}
        <button type="button" className="block" disabled={busy || playing}
          onClick={() => void perform(serial => play(serial, true))}>{t("speech.play")}</button>
        {!published.checked && <p role="alert">{t("fk040.unavailable")}</p>}
      </> : t("manner.none")}</div>
    </div>
    {playing && <button type="button" onClick={stop}>{t("speech.stopPlaying")}</button>}
    <fieldset disabled={busy || playing} className="grid gap-2 disabled:opacity-60">
      {target && (phase === "draft" || (explicit && phase === "review")) ?
        <ReviewedReferencePlayer driver={driver} target={target} reviewed={phase === "review"} onAuto={autoPlan}
          onPlan={(next, review) => {
            setTrial(next);
            setExplicit(true);
            setPlan(review);
            setPhase("review");
          }}
          onReset={resetReference} />
        : phase === "draft" && <button type="button" onClick={autoPlan}>{t("fk040.plan")}</button>}
      {plan && <>
        <p>{t("fk040.constraints")} {plan.constraints.join(", ") || t("manner.none")}</p>
        <p>{t("manner.losses")} {plan.losses.join(", ") || t("manner.none")}</p>
      </>}
      {phase === "review" && <>
        <label><input type="checkbox" checked={confirmed} onChange={event => setConfirmed(event.target.checked)} />
          {t("fk040.confirm")}</label>
        <button type="button" disabled={!confirmed} onClick={() => void perform(start)}>{t("fk040.start")}</button>
      </>}
      {phase === "recover" && <button type="button" onClick={() => void perform(inspect)}>{t("fk040.status")}</button>}
      {(phase === "running" || phase === "recover") &&
        <button type="button" onClick={() => void perform(cancel)}>{t("fk040.cancel")}</button>}
      {phase === "cancelled" && <p role="status">{t("fk040.cancelled")}</p>}
      {phase === "done" && published?.checked && !cancelRequested && <>
        <button type="button" disabled={!heard} onClick={() => void perform(async serial => {
          const token = await trial.recheck();
          if (live(serial)) setPermission(token);
        })}>{t("fk040.check")}</button>
        <button type="button" disabled={!permission} onClick={() => void perform(accept)}>{t("fk040.accept")}</button>
      </>}
      {(phase === "done" || phase === "recover") && <button type="button" onClick={() => {
        run.current.started = false;
        driver.dismiss();
        onClose();
      }}>{t("fk040.dismiss")}</button>}
    </fieldset>
    {(busy || phase === "running") && <p role="status">{t("status.working")}</p>}
    {(failed || phase === "error") && <p role="alert">{t("fk040.unavailable")}</p>}
  </section>;
}
