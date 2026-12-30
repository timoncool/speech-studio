import { useContext, useLayoutEffect, useRef, useState, type RefObject } from "react";
import { useTranslation } from "react-i18next";
import { ActingContext } from "../../lib/performance/editor";
import { historicalTake, type Audition } from "../../lib/performance/managedTake";
import type { Take } from "../../lib/speech";
import { metrics, type Evidence } from "../../lib/directorReview";

type HistorySource = NonNullable<ReturnType<typeof historicalTake>>;
type Preview = Awaited<ReturnType<HistorySource["preview"]>>;
type Phase = "idle" | "loading" | "playing" | "planning" | "review" | "checking" | "confirmed" | "accepting" | "failed";
const control = "rounded border border-[var(--color-border)] px-2 py-1 disabled:opacity-50";

export function useHistoricalTakes(pid: string, revision?: number) {
  const editor = useContext(ActingContext);
  const active = useRef<(() => void) | null>(null);
  function controls(bid: string, row: Pick<Take, "n" | "file" | "created">, managed: boolean) {
    if (!editor || editor.pid !== pid || (revision !== undefined && revision !== editor.revision)) return;
    const scope = editor.scopes.get(bid);
    const driver = scope?.audition;
    if (!driver || driver.pid !== pid || driver.block.id !== bid || !scope.role || scope.source === "off") return;
    const matches = driver.block.takes.filter(item => item.n === row.n);
    const take = matches[0];
    if (matches.length !== 1 || take.file !== row.file || take.created !== row.created) return;
    const source = historicalTake(driver, editor.revision, scope.role, take);
    if (!source) return;
    return <HistoryControls key={JSON.stringify([pid, editor.revision, bid, take.n, take.file, take.created, scope.role])}
      active={active} source={source} driver={driver} take={take} managed={managed && scope.linkedTakes.includes(take.n)} />;
  }
  return { controls, stop: () => active.current?.() };
}

function HistoryControls({ active, source, driver, take, managed }: {
  active: RefObject<(() => void) | null>; source: HistorySource; driver: Audition; take: Take; managed: boolean;
}) {
  const { t, i18n } = useTranslation();
  const [phase, setPhase] = useState<Phase>("idle");
  const [preview, setPreview] = useState<Preview>();
  const session = useRef<{ preview?: Preview; audio?: HTMLAudioElement; checking?: boolean; accepting?: boolean } | null>(null);
  useLayoutEffect(() => {
    return () => {
      if (session.current) active.current?.();
    };
  }, [driver, active, managed]);

  function cancel(intent: Preview) {
    void intent.cancel().catch(() => console.error("acting_cancel_failed"));
  }
  function begin() {
    active.current?.();
    const attempt: NonNullable<typeof session.current> = {};
    session.current = attempt;
    const stop = () => {
      session.current = null;
      active.current = null;
      if (attempt.audio) {
        attempt.audio.pause();
        URL.revokeObjectURL(attempt.audio.src);
      }
      if (attempt.preview && !attempt.accepting) cancel(attempt.preview);
      setPreview(undefined);
      setPhase("idle");
    };
    active.current = stop;
    return attempt;
  }
  function fail(attempt: NonNullable<typeof session.current>) {
    if (session.current !== attempt) return;
    active.current?.();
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
      audio.onended = () => { if (session.current === attempt) active.current?.(); };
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
        if (session.current === attempt) active.current?.();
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
      onClick={() => playing ? active.current?.() : void listen()}>{t(playing ? "speech.stopPlaying" : "speech.play")}</button>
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
        onClick={() => active.current?.()}>{t("common.cancel")}</button>}
    </>}
    {busy && <span role="status">{t("status.working")}</span>}
    {phase === "failed" && <span role="alert">{t("fk040.unavailable")}</span>}
  </section>;
}

export default function TakeEvidence({ evidence, first, rate }: { evidence: Evidence; first: string; rate: number }) {
  const { t, i18n } = useTranslation();
  const number = new Intl.NumberFormat(i18n.language).format;
  const percent = new Intl.NumberFormat(i18n.language, { style: "percent", maximumFractionDigits: 2 }).format;
  const { report, preference } = evidence;
  const { measurements, checks } = report;
  const order: ("control" | "attempt")[] = first === evidence.control ? ["control", "attempt"] : ["attempt", "control"];
  const absent = t("fk041.absent");
  return <section aria-live="polite" className="grid gap-2">
    <p>{t("fk041.notice")}</p>
    <strong>{t(`fk041.${report.outcome}`)}</strong>
    {report.mismatches.map(key => <p key={key}>{t(`fk041.reason.${key}`)}</p>)}
    <div className="grid gap-2 sm:grid-cols-2">
      {order.map((side, index) => {
        const check = checks?.[side];
        const segment = check?.segments[0];
        return <section key={side} className="rounded border border-[var(--color-border)] p-2">
          <strong>{t(`fk041.${side}`, { side: index ? "B" : "A", rate: number(side === "control" ? 1 : rate) })}</strong>
          {evidence[side] === preference && <p>{t("fk041.preferred")}</p>}
          {check && segment && measurements ? <>
            <p>{t(`fk041.qc.${check.qc}`)}</p>
            <p>{t(check.listener ? "fk041.clear" : "fk041.unconfirmed")}</p>
            <p>{segment === "unknown_language" || "unavailable" in segment ? t("fk041.noText")
              : "wer" in segment ? t("fk041.wer", { value: percent(segment.wer) })
              : t("fk041.cer", { value: percent(segment.cer) })}</p>
            <dl>{metrics.map(key => {
              const metric = measurements[key];
              if (!metric) return null;
              return <div key={key} className="flex justify-between gap-2">
                <dt>{t(`fk041.${key}`)}</dt>
                <dd>{"Ok" in metric ? number(metric.Ok[side])
                  : metric.Err[side] === "incompatible" ? t("fk041.incompatible") : absent}</dd>
              </div>;
            })}</dl>
          </> : <p>{absent}</p>}
        </section>;
      })}
    </div>
    {measurements && <p>{t("fk041.cosine", { value: "Ok" in measurements.cosine ? number(measurements.cosine.Ok) : absent })}</p>}
    {preference === null && <p>{t("ab.tie")}</p>}
  </section>;
}
