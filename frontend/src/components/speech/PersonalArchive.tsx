import { useContext, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { ActingContext } from "../../lib/performance/editor";
import type { PersonalPlan } from "../../lib/performance/transport";
import type { SpeechProject } from "../../lib/speech";

const initial = { audio: true, notes: false, samples: false, transcripts: false };
const button = "rounded-md border border-[var(--color-border)] px-3 py-1.5 hover:border-[var(--color-accent)] disabled:opacity-40";
type Notice = "saved" | "cancelled" | "denied" | "changed" | "expired" | "unknown" | "failed" | "saveFailed";

export default function PersonalArchive({ pid, project, flush }: {
  pid: string; project: SpeechProject; flush: () => Promise<unknown>;
}) {
  const { t } = useTranslation();
  const context = useContext(ActingContext);
  const driver = context?.pid === pid && context.personal?.project === project ? context.personal : undefined;
  const [source, setSource] = useState({ driver, project });
  const [choices, setChoices] = useState(initial);
  const [plan, setPlan] = useState<PersonalPlan>();
  const [notice, setOutcome] = useState<Notice>();
  const [busy, setBusy] = useState(false);
  const pending = useRef(false);
  const epoch = useRef(0);
  if (source.driver !== driver || source.project !== project) {
    setSource({ driver, project });
    setPlan(undefined);
    setOutcome(undefined);
    setBusy(false);
    setChoices(initial);
  }
  useLayoutEffect(() => () => {
    epoch.current++;
    pending.current = false;
  }, [source]);
  useLayoutEffect(() => {
    if (!plan) return;
    const timer = setTimeout(() => {
      setPlan(undefined);
      setOutcome("expired");
    }, Math.max(0, plan.expires - Date.now()));
    return () => clearTimeout(timer);
  }, [plan]);

  const run = async () => {
    if (!driver || pending.current) return;
    const serial = epoch.current;
    const active = () => serial === epoch.current;
    pending.current = true;
    setBusy(true);
    setPlan(undefined);
    setOutcome(undefined);
    let flushed = false;
    try {
      await flush();
      flushed = true;
      if (!active()) return;
      if (!driver.current()) throw Error("409");
      if (plan) {
        const saved = await plan.commitCopy();
        if (active() && driver.current()) setOutcome(saved ? "saved" : "cancelled");
      } else {
        const { audio, ...groups } = choices;
        const preview = await driver.preview(audio, groups, active);
        if (active() && driver.current()) setPlan(preview);
      }
    } catch (error) {
      const reason = error instanceof Error ? error.message : error;
      if (active()) setOutcome(!flushed ? "saveFailed" : reason === "403" ? "denied" : reason === "409" ? "changed"
        : reason === "410" ? "expired" : reason === "unknown_loss" ? "unknown" : "failed");
    } finally {
      if (active()) {
        pending.current = false;
        setBusy(false);
      }
    }
  };
  const available = driver?.current();
  const selected = choices.notes || choices.samples || choices.transcripts;
  return (
    <div className="space-y-2 text-[12px]">
      <p>{t("personalCopy.description")}</p>
      {!available && <p role="status">{t("personalCopy.unavailable")}</p>}
      <fieldset disabled={busy || !available} className="space-y-1">
        <legend>{t("personalCopy.select")}</legend>
        {(["audio", "notes", "samples", "transcripts"] as const).map(key => (
          <label key={key} className="flex items-center gap-2">
            <input type="checkbox" name={key} checked={choices[key]} onChange={event => {
              epoch.current++;
              setChoices({ ...choices, [key]: event.target.checked });
              setPlan(undefined);
              setOutcome(undefined);
            }} />
            {key === "audio" ? t("speech.packAudio") : t(`personalCopy.${key}`)}
          </label>
        ))}
      </fieldset>
      {available && plan && (plan.losses.length ? (
        <div role="alert" className="text-[var(--color-warn)]">
          <p>{t("personalCopy.losses")}</p>
          <ul className="list-disc pl-4">{plan.losses.map(code => <li key={code}>{t(`personalCopy.${code}`)}</li>)}</ul>
        </div>
      ) : <p role="status">{t("personalCopy.ready")}</p>)}
      <div className="flex flex-wrap gap-2">
        <button className={button} disabled={busy || !available || !selected} onClick={() => void run()}>
          {t(plan ? (plan.losses.length ? "personalCopy.accept" : "personalCopy.confirm") : "personalCopy.preview")}
        </button>
        {plan && <button className={button} onClick={() => {
          epoch.current++;
          setPlan(undefined);
        }}>{t("common.cancel")}</button>}
      </div>
      {available && notice && <p role={notice === "saved" || notice === "cancelled" ? "status" : "alert"}>
        {t(`personalCopy.${notice}`)}
      </p>}
    </div>
  );
}
