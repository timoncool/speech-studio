import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { byPerson, PERSON_ONLY } from "../../lib/person";
import type { LineDriver, Review } from "../../lib/performance/lineEditor";

type Plan = { plan_id: string; variant: "line"; budget: 1; losses: string[] };
const uuid = /^[a-f0-9]{8}-(?:[a-f0-9]{4}-){3}[a-f0-9]{12}$/;
const button = "rounded-md border border-[var(--color-border)] px-2 py-1 disabled:opacity-40";

export default function PrivateLineAudition({ driver, review, project }: {
  driver: LineDriver; review: Review; project: boolean;
}) {
  const { t } = useTranslation();
  const [plan, setPlan] = useState<Plan>();
  const [protectedLine, setProtectedLine] = useState(false);
  const [status, setPhase] = useState<"idle" | "pending" | "ready" | "preview" | "failed" | "expired">("idle");
  const audio = useRef<HTMLAudioElement>(null);
  const objectUrl = useRef<string | undefined>(undefined);
  const generation = useRef(0);
  const timer = useRef<number | undefined>(undefined);
  const deadline = useRef(0);

  function release() {
    generation.current++;
    window.clearTimeout(timer.current);
    const url = objectUrl.current;
    if (url) {
      objectUrl.current = undefined;
      audio.current?.pause();
      audio.current?.removeAttribute("src");
      URL.revokeObjectURL(url);
    }
  }

  useLayoutEffect(() => {
    const unsubscribe = driver.onInvalidate?.(release);
    return () => { unsubscribe?.(); release(); };
  }, [driver]);

  function reset(next: "idle" | "expired" | "failed") {
    release();
    setPlan(undefined);
    setProtectedLine(false);
    setPhase(next);
  }

  async function run() {
    if (!driver.current() || !driver.linePrivateAuditionEnabled || status === "pending") return;
    const id = ++generation.current;
    const current = () => id === generation.current && driver.current();
    const request = () => ({ request_id: crypto.randomUUID(), review_id: review.review_id });
    const confirmed = { language: true, reading: true, protected: protectedLine };
    setPhase("pending");
    try {
      if (project) {
        const plan_id = crypto.randomUUID();
        const result = await driver.request("preview", {
          review_id: review.review_id, confirmed,
          candidate: { request_id: crypto.randomUUID(), expected_revision: driver.capture.revision,
            performance: { plan_id, route: "tts_line", variant: "line", budget: 1 } },
        }) as Plan & { review_id: string; candidate: unknown; reason_code: string; saved: boolean; route: string };
        if (!current()) return;
        if (result?.review_id !== review.review_id || result.plan_id !== plan_id || result.route !== "tts_line"
          || result.variant !== "line" || result.budget !== 1 || result.saved !== false
          || result.candidate !== null || result.reason_code !== "missing_contract") throw Error("acting_response");
        setPhase("preview");
        return;
      }
      if (!plan) {
        deadline.current = Date.now() + 120_000;
        timer.current = window.setTimeout(() => reset("expired"), 120_000);
        const result = await driver.request("audition/plan", { ...request(), confirmed }) as Plan;
        if (!current()) return;
        if (Date.now() >= deadline.current) return reset("expired");
        if (!uuid.test(result?.plan_id) || result.variant !== "line" || result.budget !== 1
          || !Array.isArray(result.losses) || !result.losses.every(loss => typeof loss === "string"))
          throw Error("acting_response");
        setPlan({ plan_id: result.plan_id, variant: result.variant, budget: result.budget, losses: result.losses });
        setPhase("idle");
        return;
      }
      if (Date.now() >= deadline.current) return reset("expired");
      const result = await driver.request("audition/start", { ...request(), ...plan }) as { result_id: string };
      if (!current()) return;
      if (!uuid.test(result?.result_id)) throw Error("acting_response");
      if (Date.now() >= deadline.current) return reset("expired");
      const blob = await driver.request("audition/listen", { ...request(), result_id: result.result_id });
      if (!current()) return;
      if (Date.now() >= deadline.current) return reset("expired");
      if (!(blob instanceof Blob) || !blob.size || blob.type !== "audio/wav" || !audio.current) throw Error("acting_response");
      objectUrl.current = URL.createObjectURL(blob);
      audio.current.src = objectUrl.current;
      setPhase("ready");
    } catch {
      if (current()) reset("failed");
    }
  }

  return <div className="space-y-1 border-t pt-2">
    {!project && <p>{t("fk046.temporary")}</p>}
    <audio ref={audio} onError={() => { if (audio.current?.hasAttribute("src")) reset("failed"); }} />
    {plan && <p>{t("manner.losses")} {plan.losses.join(", ") || t("manner.none")}</p>}
    {status === "ready" ? <button type="button" {...PERSON_ONLY} className={button} data-line="play"
      onClick={event => {
        if (!byPerson(event)) return;
        if (!driver.current() || !objectUrl.current || Date.now() >= deadline.current) return reset("expired");
        const id = generation.current;
        void audio.current!.play().catch(() => { if (generation.current === id) reset("failed"); });
      }}>{t("fk046.play")}</button> : <>
      <label className="block"><input {...PERSON_ONLY} type="checkbox" checked={protectedLine} disabled={status === "pending"}
        onChange={event => {
          if (!byPerson(event)) return;
          reset("idle");
          setProtectedLine(event.target.checked);
        }} /> {t("fk046.protected")}</label>
      <button type="button" {...PERSON_ONLY} className={button} data-line={project ? "preview" : plan ? "start" : "plan"}
        disabled={status === "pending"} onClick={event => { if (byPerson(event)) void run(); }}>
        {project ? t("fk046.preview") : plan ? t("fk046.start") : t("fk046.plan")}
      </button>
    </>}
    {status === "pending" && <p role="status">{t("sample.pending")}</p>}
    {status === "failed" && <p role="alert">{t("fk046.failed")}</p>}
    {status === "expired" && <p role="status">{t("fk046.expired")}</p>}
    {status === "preview" && <p role="status">{t("fk046.noRender")}</p>}
  </div>;
}
