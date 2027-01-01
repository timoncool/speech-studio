import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, type DownloadJob, type SetupStatus } from "../../lib/api";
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
  const [unavailable, setUnavailable] = useState<{ snapshot: SetupStatus; message: string } | null>(null);
  const refreshError = unavailable?.snapshot === status ? unavailable.message : null;
  const [expanded, setExpanded] = useState(false);
  const jobs = queueItems(status).filter(job => job.status !== "completed" && job.status !== "cancelled");
  const legacy = !queueSupported(status) && status.active?.status !== "completed" && status.active?.status !== "cancelled" && status.active;
  const running = jobs.find(job => job.status === "downloading");
  const compact = jobs.length > 3;
  const visible = compact && !expanded ? [running ?? jobs[0]] : jobs;
  const [focused, setFocused] = useState<{ element: HTMLElement; jobId?: string } | null>(null);
  const empty = !jobs.length && !legacy && !error && !refreshError && !pending;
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

  async function actOn(send?: () => Promise<unknown> | void, refreshAfter = true) {
    if (locked.current) return;
    locked.current = true;
    panel.current?.focus({ preventScroll: true });
    setPending(true);
    if (send) {
      setError("");
      try {
        await send();
      } catch (e) {
        setError(e instanceof Error ? e.message : String(e));
      }
    }
    if (refreshAfter) {
      try {
        await refresh(true);
        setUnavailable(null);
      } catch (e) {
        setUnavailable({ snapshot: status, message: e instanceof Error ? e.message : String(e) });
      }
    }
    locked.current = false;
    setPending(false);
  }

  function row(job: DownloadJob | QueueJob) {
    const queued = queueSupported(status) && "attempt" in job ? job : null;
    const componentName = (id: string) => status.components.find(c => c.id === id)?.name ?? id;
    const current = job.parts.find(part => part.done > 0 && (part.total <= 0 || part.done < part.total))
      ?? job.parts.find(part => part.total <= 0 || part.done < part.total);
    const activeId = current && job.ids.includes(current.id) ? current.id : job.ids[0];
    const others = job.ids.filter(id => id !== activeId);
    const name = [job.requirement, activeId && componentName(activeId)].filter(Boolean).join(" · ") || job.id;
    function send(action: QueueAction) {
      if (queued) return api.setupQueueAction(queued, action);
      if (action === "pause") return api.setupCancel();
      if (job.requirement != null) return onResumeRequirement?.(job.requirement);
      return onResume(job.ids);
    }
    const button = (action: QueueAction, label: string) => (
      <button type="button" disabled={pending || !!refreshError} aria-label={label + ": " + name}
        className="min-w-0 max-w-full whitespace-normal rounded-md border border-[var(--color-border)] px-2 py-1 text-[12px] text-[var(--color-accent-2)] disabled:opacity-40"
        onClick={() => actOn(() => send(action), !!queued || action === "pause")}>{label}</button>
    );
    const { subscribers, subscription } = job;
    const shared = subscribers !== undefined && subscribers > 1;
    const ownOnly = shared && subscription === "joined";
    const readOnly = subscription === "cancelled" || (subscription === "other" && shared);
    const failed = job.status === "failed";
    const needsRequirement = !queued && job.requirement != null && !onResumeRequirement;
    return <li key={JSON.stringify([job.id, queued?.attempt])} data-job-id={job.id} className="min-w-0 space-y-1">
      <div className="truncate font-medium" title={name}>{name}</div>
      {others.length > 0 && <details>
        <summary className="cursor-pointer text-[var(--color-accent-2)]">
          {t("uxdownloads.more", { n: others.length.toLocaleString(i18n.language) })}
        </summary>
        <div className="max-h-40 overflow-y-auto">
          {others.map(id => <div key={id}>{componentName(id)}</div>)}
        </div>
      </details>}
      {subscribers !== undefined && <div>
        {t("packageSubscribers.count", { n: subscribers.toLocaleString(i18n.language) })}
        {subscription === "paused" && <> · {t("packageSubscribers.paused")}</>}
        {subscription === "cancelled" && <> · {t("packageSubscribers.cancelled")}</>}
        {subscription !== "joined" && subscribers > 0 && job.status === "downloading" &&
          <> · {t("packageSubscribers.other")}</>}
      </div>}
      {queued && queued.position !== null ? (
        <div className="flex flex-wrap items-center gap-2">
          <span>{t("queue84.position", { n: queued.position.toLocaleString(i18n.language) })}</span>
          <span>{job.total > 0 ? fmtBytes(job.total) : t("queue84.unknown")}</span>
          {!readOnly && subscription !== "paused" && button("cancel", ownOnly ? t("packageSubscribers.cancel") : t("queue84.remove"))}
        </div>
      ) : <DownloadProgress job={{ ...job, error: null }} name={name} actions={<>
        {failed && (readOnly || ownOnly) ? <span>{t("r34download.noRetry")}</span>
        : !readOnly && (subscription === "paused" ? button("resume", t("packageSubscribers.resume"))
        : job.status === "downloading" ? <>
          {button("pause", ownOnly ? t("packageSubscribers.pause") : t("downloads.pause"))}
          {queued && button("cancel", ownOnly ? t("packageSubscribers.cancel") : t("queue84.stop"))}
        </> : needsRequirement ? <span>{t("synthesisSetup.resume")}</span>
        : failed ? <>
          {!refreshError && !pending && <span>{t("r34download.retry")}</span>}
          {button("retry", t("url.retry"))}
        </> : button("resume", t("downloads.resume")))}
      </>} />}
      {failed && <details>
        <summary className="cursor-pointer text-[var(--color-muted)]">{t("uxdownloads.diagnostics")}</summary>
        {queued && <div>{t("queue84.attempt", { n: queued.attempt.toLocaleString(i18n.language) })}</div>}
        <div className="mono">{job.errorCode}</div>
        <div className="mono whitespace-pre-wrap">{job.error}</div>
      </details>}
    </li>;
  }

  return <section ref={panel} tabIndex={0} aria-label={t("queue84.title")}
    onFocus={event => setFocused({ element: event.target, jobId: event.target.closest<HTMLElement>("[data-job-id]")?.dataset.jobId })}
    onBlur={() => setFocused(null)}
    className="mb-3 min-w-0 max-w-full space-y-2 text-[12px] [overflow-wrap:anywhere]">
    {error && <p role="alert" className="text-[var(--color-warn)]">{t("queue84.failed")} {error}</p>}
    {refreshError && <div role="alert">
      {t("uxdownloads.offline")} {refreshError}
      <button type="button" className="ml-2 text-[var(--color-accent-2)]" disabled={pending}
        onClick={() => actOn()}>{t("uxdownloads.refresh")}</button>
    </div>}
    {legacy && <ol>{row(legacy)}</ol>}
    {jobs.length > 0 && <ol className="space-y-2">{visible.map(row)}</ol>}
    {compact && <button type="button" aria-expanded={expanded} className="text-[var(--color-accent-2)]"
      onClick={() => setExpanded(!expanded)}>
      {expanded ? t("uxdownloads.less") : t("uxdownloads.more", { n: (jobs.length - 1).toLocaleString(i18n.language) })}
    </button>}
  </section>;
}
