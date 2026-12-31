import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, type SetupStatus } from "../../lib/api";
import { queueItems, queueSupported, type QueueAction, type QueueJob } from "../../lib/setupQueue";
import { fmtBytes } from "../../lib/format";
import DownloadProgress from "../DownloadProgress";
import { tabInDialog } from "../../lib/dialogFocus";

export default function DownloadQueuePanel({ status, refresh, onResume, onResumeRequirement }: {
  status: SetupStatus;
  refresh: (queueOnly?: boolean) => Promise<SetupStatus>;
  onResume: (ids: string[]) => void;
  onResumeRequirement?: (key: string) => void;
}) {
  const { t, i18n } = useTranslation();
  const panel = useRef<HTMLElement>(null);
  const locked = useRef(false);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState("");
  const jobs = queueItems(status).filter(job => job.status !== "completed" && job.status !== "cancelled");
  const legacy = !queueSupported(status) && status.active?.status !== "completed" && status.active;
  const [focused, setFocused] = useState<{ element: HTMLElement; jobId?: string } | null>(null);
  const empty = !jobs.length && !legacy && !error && !pending;
  useLayoutEffect(() => {
    const section = panel.current;
    if (!focused || !section) return;
    // Polling can remove a focused button without a blur event.
    if (!focused.element.isConnected && (document.activeElement === document.body || document.activeElement === focused.element)) {
      const row = Array.from(section.querySelectorAll<HTMLElement>("[data-job-id]"))
        .find(item => item.dataset.jobId === focused.jobId);
      const action = row?.querySelector<HTMLButtonElement>("button:not(:disabled)")
        ?? section.querySelector<HTMLButtonElement>("button:not(:disabled)");
      if (action) {
        action.focus();
        return;
      }
      section.focus({ preventScroll: true });
    }
    if (empty && document.activeElement === section) {
      const root = section.closest<HTMLElement>('[role="dialog"],[role="alertdialog"],main') ?? document.body;
      tabInDialog(root, false);
    }
  });
  if (empty && !focused) return null;

  async function actOn(send: () => Promise<unknown>) {
    if (locked.current) return;
    locked.current = true;
    panel.current?.focus({ preventScroll: true });
    setPending(true);
    setError("");
    const errors: string[] = [];
    try {
      await send();
    } catch (e) {
      errors.push(e instanceof Error ? e.message : String(e));
    }
    try {
      await refresh(true);
    } catch (e) {
      errors.push(e instanceof Error ? e.message : String(e));
    }
    if (errors.length) setError(errors.join(" · "));
    locked.current = false;
    setPending(false);
  }

  function row(job: QueueJob) {
    const names = job.ids.map(id => status.components.find(c => c.id === id)?.name ?? id);
    const name = [job.requirement, ...names].filter(Boolean).join(" · ");
    const button = (action: QueueAction, label: string) => (
      <button type="button" disabled={pending} aria-label={label + ": " + name}
        className="min-w-0 max-w-full whitespace-normal rounded-md border border-[var(--color-border)] px-2 py-1 text-[12px] text-[var(--color-accent-2)] disabled:opacity-40"
        onClick={() => actOn(() => api.setupQueueAction(job, action))}>{label}</button>
    );
    const { subscribers, subscription } = job;
    const shared = subscribers !== undefined && subscribers > 1;
    const ownOnly = shared && subscription === "joined";
    const readOnly = subscription === "cancelled" || (subscription === "other" && shared);
    return <li key={JSON.stringify([job.id, job.attempt])} data-job-id={job.id} className="space-y-1">
      <div className="font-medium">{name} · {t("queue84.attempt", { n: job.attempt.toLocaleString(i18n.language) })}</div>
      {subscribers !== undefined && <div>
        {t("packageSubscribers.count", { n: subscribers.toLocaleString(i18n.language) })}
        {subscription === "paused" && <> · {t("packageSubscribers.paused")}</>}
        {subscription === "cancelled" && <> · {t("packageSubscribers.cancelled")}</>}
        {subscription !== "joined" && subscribers > 0 && job.status === "downloading" &&
          <> · {t("packageSubscribers.other")}</>}
      </div>}
      {job.position !== null ? (
        <div className="flex flex-wrap items-center gap-2">
          <span>{t("queue84.position", { n: job.position.toLocaleString(i18n.language) })}</span>
          <span>{job.total > 0 ? fmtBytes(job.total) : t("queue84.unknown")}</span>
          {!readOnly && subscription !== "paused" && button("cancel", ownOnly ? t("packageSubscribers.cancel") : t("queue84.remove"))}
        </div>
      ) : <DownloadProgress job={job} name={name} actions={<>
        {!readOnly && (subscription === "paused" ? button("resume", t("packageSubscribers.resume"))
        : job.status === "downloading" ? <>
          {button("pause", ownOnly ? t("packageSubscribers.pause") : t("downloads.pause"))}
          {button("cancel", ownOnly ? t("packageSubscribers.cancel") : t("queue84.stop"))}
        </> : job.status === "failed" ? button("retry", t("url.retry")) : button("resume", t("downloads.resume")))}
      </>} />}
    </li>;
  }

  return <section ref={panel} tabIndex={0} aria-label={t("queue84.title")}
    onFocus={event => setFocused({ element: event.target, jobId: event.target.closest<HTMLElement>("[data-job-id]")?.dataset.jobId })}
    onBlur={() => setFocused(null)}
    className="mb-3 min-w-0 max-w-full space-y-2 text-[12px] [overflow-wrap:anywhere]">
    {error && <p role="alert" className="text-[var(--color-warn)]">{t("queue84.failed")} {error}</p>}
    {legacy && <DownloadProgress job={legacy} onPause={() => actOn(() => api.setupCancel())}
      onResume={onResume} onResumeRequirement={onResumeRequirement} />}
    {jobs.length > 0 && <ol className="space-y-2">{jobs.map(row)}</ol>}
  </section>;
}
