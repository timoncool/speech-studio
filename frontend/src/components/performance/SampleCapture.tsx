import { useContext, useLayoutEffect, useRef, useState } from "react";
import { createPortal } from "react-dom";
import { useTranslation } from "react-i18next";
import { ActingContext } from "../../lib/performance/editor";
import type { CaptureDriver } from "../../lib/performance/transport";
import type { Purpose } from "../../lib/performance/types";
import type { Block } from "../../lib/speech";
import { useEscapeLayer } from "../../lib/escape";
import { byPerson, PERSON_ONLY } from "../../lib/person";
import LineReviewEditor from "./LineReviewEditor";

const button = "rounded-md border border-[var(--color-border)] px-3 py-2 hover:border-[var(--color-accent)] disabled:opacity-40";
type Recording = Awaited<ReturnType<CaptureDriver["start"]>>;

export default function SampleCapture({ pid, block, lang, locked }: {
  pid: string; block: Block; lang: string; locked: boolean;
}) {
  const { t } = useTranslation();
  const editor = useContext(ActingContext);
  const driver = editor?.scopes.get(block.id)?.capture;
  const [open, setOpen] = useState<CaptureDriver>();
  const line = editor?.scopes.get(block.id)?.line;
  if (open && (locked || driver !== open || editor?.pid !== pid || editor?.revision !== open.revision
    || open.text !== block.text || block.hidden)) setOpen(undefined);
  if (!editor || editor.pid !== pid) return null;
  if (!driver || block.hidden || driver.pid !== pid || driver.bid !== block.id || driver.revision !== editor.revision
    || driver.text !== block.text) return <p className="text-xs">{t("sample.denied")}</p>;
  return <>
    <button type="button" className={button + " text-xs"} aria-haspopup="dialog" disabled={locked}
      data-sample="open" onClick={() => setOpen(driver)}>{t("uxsample.title")}</button>
    {!locked && !open && driver.lineEnabled && line?.capture === driver && line.current() &&
      <LineReviewEditor key={line.key + lang} driver={line} lang={lang} />}
    {!locked && open === driver && createPortal(
      <CaptureDialog key={lang} driver={driver} lang={lang} take={block.active} close={() => setOpen(undefined)} />,
      document.body)}
  </>;
}

function CaptureDialog({ driver, lang, take, close }: {
  driver: CaptureDriver; lang: string; take: number | null; close: () => void;
}) {
  const { t, i18n } = useTranslation();
  const dialog = useRef<HTMLDivElement>(null);
  const [purpose, setPurpose] = useState<Purpose>("style");
  const [storage, setStorage] = useState<"session" | "project">("session");
  const [permission, setPermission] = useState(false);
  const [confirmed, setConfirmed] = useState(false);
  const [phase, setPhase] = useState<"idle" | "pending" | "recording" | "draft" | "saved">("idle");
  const [error, setError] = useState("");
  const [frames, setFrames] = useState(0);
  const [from, setFrom] = useState("");
  const [to, setTo] = useState("");
  const valid = /^\d+$/.test(from) && /^\d+$/.test(to) && Number(from) < Number(to) && Number(to) <= frames;
  const active = useRef<{ controller: AbortController; recording?: Recording } | null>(null);
  const pending = useRef(false);
  const canRecordLine = driver.lineAllowed && !!driver.lineText?.trim();
  const target = purpose === "line" ? t("uxsample.line") : t("uxsample.style");

  function discard() {
    const operation = active.current;
    active.current = null;
    operation?.controller.abort();
    void operation?.recording?.cancel().catch(() => console.error("acting_capture_cancel_failed"));
  }
  function cancel() {
    discard();
    close();
  }
  useEscapeLayer(cancel, true, true, dialog);
  useLayoutEffect(() => {
    dialog.current?.focus();
    return discard;
  }, []);

  async function retry() {
    const operation = active.current;
    if (pending.current || phase !== "draft" || !operation?.recording) return;
    pending.current = true;
    setPhase("pending");
    setPermission(false);
    setConfirmed(false);
    dialog.current?.focus();
    const recording = operation.recording;
    delete operation.recording;
    try {
      await recording.cancel();
    } catch {
      if (active.current === operation) setError(t("sample.failed"));
    } finally {
      if (active.current === operation) {
        active.current = null;
        setPhase("idle");
      }
      pending.current = false;
    }
  }

  async function run() {
    if (pending.current || !permission || phase === "saved" || phase === "pending") return;
    if (purpose === "line" && !canRecordLine) return;
    if (phase === "draft" && (!confirmed || !valid)) return;
    if (phase === "idle" && !active.current) active.current = { controller: new AbortController() };
    const operation = active.current;
    if (!operation) return;
    pending.current = true;
    setPhase("pending");
    setError("");
    try {
      if (phase === "idle") {
        const recording = await driver.start({ purpose, storage, lang }, operation.controller.signal);
        if (operation !== active.current) {
          await recording.cancel();
          return;
        }
        operation.recording = recording;
        setPhase("recording");
      } else if (phase === "recording") {
        const count = await operation.recording!.stop();
        if (operation !== active.current) return;
        setFrom("0");
        setTo(String(count));
        setFrames(count);
        setPhase("draft");
      } else {
        await operation.recording!.saveSample(Number(from), Number(to), confirmed);
        if (operation !== active.current) return;
        active.current = null;
        setPhase("saved");
      }
    } catch (problem) {
      if (operation !== active.current) {
        if (!operation.recording && !(problem instanceof Error && problem.message === "AbortError"))
          console.error("acting_capture_start_or_cleanup_failed");
        return;
      }
      discard();
      const code = problem instanceof Error ? problem.message : problem;
      setError(code === "acting_busy" ? t("sample.busy") : code === "acting_forbidden" || code === "acting_window_only"
        ? t("sample.denied") : code === "bad_request" ? t("sample.invalid") : t("sample.failed"));
      setPhase("idle");
      setPermission(false);
      setConfirmed(false);
    } finally {
      pending.current = false;
    }
  }

  return <div className="fixed inset-0 z-[70] grid place-items-center glass-scrim">
    <div ref={dialog} role="dialog" aria-modal="true" aria-label={t("uxsample.title")} tabIndex={-1}
      onClick={event => event.stopPropagation()}
      className="glass-panel max-h-[92dvh] w-[min(94vw,30rem)] overflow-y-auto rounded-xl p-4 space-y-3 text-sm wrap-anywhere">
      <h2 className="font-semibold">{t("uxsample.title")}</h2>
      {take !== null && <p>{t("sample.take", { n: take.toLocaleString(i18n.language) })}</p>}
      {canRecordLine ? <label className="block">{t("sample.purpose")}
        <select className="block w-full rounded-md border border-[var(--color-border)] bg-[var(--color-surface-2)] p-2 text-[var(--color-text)]" data-sample="purpose" value={purpose} disabled={phase !== "idle"}
          onChange={event => { setPermission(false); setPurpose(event.target.value as Purpose); }}>
          <option value="style">{t("uxsample.style")}</option>
          <option value="line">{t("uxsample.line")}</option>
        </select>
      </label> : <p className="font-medium">{t("uxsample.style")}</p>}
      {purpose === "line" && <p>{t("uxsample.review")}</p>}
      {purpose === "line" && <p data-mcp-secret="" className="whitespace-pre-wrap">{driver.lineText}</p>}
      <label className="block">{t("sample.storage")}
        <select className="block w-full" data-sample="storage" value={storage} disabled={phase !== "idle"}
          onChange={event => { setPermission(false); setStorage(event.target.value as typeof storage); }}>
          <option value="session">{t("sample.session")}</option>
          <option value="project">{t("sample.project")}</option>
        </select>
      </label>
      <p>{t("sample.limits")}</p>
      {phase === "idle" && <label className="block"><input type="checkbox" {...PERSON_ONLY} data-sample="permission"
        checked={permission} onChange={event => { if (byPerson(event)) setPermission(event.target.checked); }} /> {t("sample.allow")}</label>}
      {phase === "draft" && <>
        <p>{t("sample.frames", { n: frames.toLocaleString(i18n.language) })}</p>
        <div className="flex flex-wrap gap-2">
          <label>{t("sample.from")}<input className="block w-28 border" type="number" min={0} max={frames - 1}
            data-sample="from" value={from} onChange={event => { setConfirmed(false); setFrom(event.target.value); }} /></label>
          <label>{t("sample.to")}<input className="block w-28 border" type="number" min={1} max={frames}
            data-sample="to" value={to} onChange={event => { setConfirmed(false); setTo(event.target.value); }} /></label>
        </div>
        {!valid && <p role="alert">{t("sample.invalid")}</p>}
        <label className="block"><input type="checkbox" {...PERSON_ONLY} data-sample="confirm" disabled={!valid}
          checked={confirmed} onChange={event => { if (byPerson(event)) setConfirmed(event.target.checked); }} /> {storage === "project" ? t("sample.keep") : t("sample.temp")}</label>
      </>}
      {error && <p role="alert">{error}</p>}
      {phase === "pending" && <p role="status">{t("sample.pending")}</p>}
      {phase === "saved" && <p role="status">{t("uxsample.saved", { target })}</p>}
      <div className="flex flex-wrap gap-2">
        <button type="button" className={button} data-sample="cancel" onClick={cancel}>{t("a11y.close")}</button>
        {phase === "recording" && <button type="button" className={button} data-sample="stop" onClick={run}>{t("voices.recordStop")}</button>}
        {phase === "draft" && <button type="button" className={button} data-sample="retry" onClick={retry}>{t("uxsample.retry")}</button>}
        {(phase === "idle" || phase === "draft") && <button type="button" {...PERSON_ONLY} className={button}
          data-sample={phase === "idle" ? "start" : "save"} disabled={!permission || (phase === "draft" && (!confirmed || !valid))}
          onClick={event => { if (byPerson(event)) void run(); }}>{phase === "idle" ? t("voices.recordStart") : t("uxsample.save", { target })}</button>}
      </div>
    </div>
  </div>;
}
