import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { live, readDictionaries, samePin, selected, sendDictionary, type Dictionary, type Snapshot } from "../../lib/ipaDictionaryDownload";
import { useDownloadErrorText } from "../../lib/setupText";
import { fmtBytes } from "../../lib/format";
import DownloadProgress from "../DownloadProgress";

const button = "max-w-full rounded-md border border-[var(--color-border)] px-2 py-1 text-[var(--color-accent-2)] disabled:opacity-40";

export default function IpaDictionaryDownload({ focus }: { focus: string }) {
  const { t, i18n } = useTranslation();
  const errorText = useDownloadErrorText();
  const [snapshot, setSnapshot] = useState<Snapshot>();
  const [asking, setAsking] = useState<Dictionary>();
  const [busy, setBusy] = useState(false);
  const [failure, setFailure] = useState<unknown>();
  const [stale, setStale] = useState(false);
  const panel = useRef<HTMLElement>(null);
  const opener = useRef<HTMLButtonElement | null>(null);
  const locked = useRef(false);
  const ticket = useRef(0);
  const revision = useRef(-1);
  const expected = useRef<{ id: string; attempt: number } | null>(null);

  const refresh = useCallback(async () => {
    const serial = ++ticket.current;
    try {
      const next = await readDictionaries();
      if (serial !== ticket.current) return;
      const target = expected.current;
      if (next.revision < revision.current || (target && !next.jobs.some(job =>
        job.id === target.id && job.attempt >= target.attempt))) throw new Error("invalid_response");
      expected.current = null;
      revision.current = next.revision;
      setSnapshot(next);
      setAsking(previous => {
        if (!previous) return;
        const latest = next.rows.find(row => row.id === previous.id);
        return latest?.installed === false && !live(selected(next, latest)) ? previous : undefined;
      });
      setStale(false);
      return next;
    } catch (error) {
      if (serial === ticket.current) {
        setStale(true);
        setFailure(error);
        setAsking(undefined);
      }
    }
  }, []);

  useEffect(() => {
    const timer = setTimeout(() => void refresh(), 0);
    return () => { clearTimeout(timer); ticket.current++; };
  }, [refresh]);
  useEffect(() => {
    if (busy || !snapshot?.jobs.some(live)) return;
    const timer = setTimeout(() => void refresh(), 1000);
    return () => clearTimeout(timer);
  }, [busy, snapshot, refresh]);
  const loaded = !!snapshot;
  useLayoutEffect(() => {
    if (loaded && focus) Array.from(panel.current!.querySelectorAll<HTMLElement>("[data-model]"))
      .find(card => card.dataset.model === focus)?.focus();
  }, [loaded, focus]);
  useLayoutEffect(() => {
    if (asking || busy || !opener.current) return;
    const target = opener.current;
    opener.current = null;
    if (target.isConnected && !target.disabled) target.focus();
    else panel.current?.focus();
  }, [asking, busy]);

  async function submit(row: Dictionary, stop = false) {
    if (locked.current || !snapshot || stale) return;
    locked.current = true;
    setBusy(true);
    setAsking(undefined);
    setFailure(undefined);
    const job = selected(snapshot, row);
    try {
      if (stop && job && live(job)) {
        expected.current = await sendDictionary({ action: "cancel", id: job.id, attempt: job.attempt });
      } else if (!stop) {
        const current = await refresh();
        if (!current || !panel.current?.isConnected) return;
        const updated = current.rows.find(item => item.id === row.id);
        const latest = selected(current, row);
        if (!updated || !samePin(updated, row) || updated.size !== row.size || updated.installed !== false ||
            live(latest) || latest?.id !== job?.id || latest?.attempt !== job?.attempt) {
          setFailure("requirement_changed");
          return;
        }
        expected.current = await sendDictionary({ id: row.id, version: row.version, sha256: row.sha256 });
      }
    } catch (error) {
      setFailure(error);
    } finally {
      if (panel.current?.isConnected) await refresh();
      locked.current = false;
      setBusy(false);
    }
  }

  function reason(code: unknown) {
    switch (code) {
      case "generation_changed": case "dependency_busy": return t("ipaInstall.conflict");
      case "acting_unavailable": case "blocked_external_asset": case "unsupported_platform": return t("ipaLocal.unsupported");
      case "acting_window_only": case "window_required": return t("ipaInstall.denied");
      case "io": case "invalid_installation": return t("ipaLocal.disk");
      case "cleanup_failed": return t("ipaInstall.cleanup");
      case "requirement_changed": return t("synthesisSetup.changed");
      default: return errorText(typeof code === "string" ? code : null);
    }
  }

  return <section ref={panel} tabIndex={-1} aria-label={t("ipaInstall.title")}
    className="mb-3 min-w-0 space-y-2 text-xs [overflow-wrap:anywhere]">
    <h4>{t("ipaInstall.title")}</h4>
    <p className="text-[var(--color-muted)]">{t("ipaInstall.manual")}</p>
    {failure !== undefined && <div role="alert" className="text-[var(--color-warn)]">{reason(failure)}{" "}
      {stale && <button className={button} type="button" onClick={() => {
        setFailure(undefined);
        void refresh();
      }}>{t("url.retry")}</button>}
    </div>}
    {snapshot?.rows.map(row => {
      const job = selected(snapshot, row);
      const name = t(`ipaLocal.${row.source}`);
      const confirming = asking?.id === row.id;
      const changed = asking && (!samePin(asking, row) || asking.size !== row.size);
      const running = live(job);
      const retry = job && job.status !== "completed";
      return <article key={row.id} data-model={row.id} data-settings-part={row.id} data-dictionary={row.id}
        tabIndex={-1} aria-label={name} className="space-y-1 rounded-lg bg-[var(--color-surface-2)] p-2">
        <strong>{name}</strong>
        <p>{row.source} · {row.version} · {fmtBytes(row.size)} ·{" "}
          <a className="underline" href={row.terms} target="_blank" rel="noopener noreferrer">{row.license}</a>
          {row.attribution && <> · {row.attribution}</>}
        </p>
        <p className="mono text-[10px]">{t("ipaInstall.hash", { hash: row.sha256 })}</p>
        {job && <div role="status">
          {t("queue84.attempt", { n: job.attempt.toLocaleString(i18n.language) })}
          {job.pin && !samePin(job.pin, row) && <p>{t("ipaInstall.previous", { version: job.pin.version })}</p>}
          {job.stopping && running ? <p>{t("ipaInstall.stopping")}</p>
            : job.position !== null ? <p>{t("queue84.position", { n: job.position.toLocaleString(i18n.language) })}</p>
            : job.status === "cancelled" ? <p>{t("ipaLocal.cancelled")}</p>
            : job.status !== "completed" && <DownloadProgress name={name} job={job} actions={<></>} />}
          {job.status === "failed" && <p className="text-[var(--color-warn)]">{reason(job.errorCode)}</p>}
        </div>}
        {row.installed === null ? <p role="alert">{reason(row.reason)}</p>
          : !running && <p>{t(row.installed ? "ipaLocal.verified" : "ipaLocal.missing")}</p>}
        {running && !job?.stopping && <button type="button" className={button} disabled={busy || stale}
          onClick={() => void submit(row, true)}>{t("queue84.stop")}</button>}
        {!running && row.installed === false && <div className="flex flex-wrap gap-2"
          onKeyDown={event => {
            if (confirming && event.key === "Escape") {
              event.stopPropagation();
              setAsking(undefined);
            }
          }}>
          {confirming && <p className="w-full">{changed ? t("synthesisSetup.changed") : t("ipaInstall.accept", { license: row.license })}</p>}
          <button type="button" className={button} disabled={busy || stale || !!asking}
            onClick={event => {
              opener.current = event.currentTarget;
              setAsking(row);
            }}>{retry ? t("url.retry") : t("setup.downloadOne")}</button>
          {confirming && <>
            <button type="button" autoFocus className={button} onClick={() => setAsking(undefined)}>{t("common.cancel")}</button>
            <button type="button" className={button} disabled={busy || stale || changed}
              onClick={() => void submit(row)}>{t("ipaInstall.confirm")}</button>
          </>}
        </div>}
      </article>;
    })}
  </section>;
}
