import { useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { LoaderCircle } from "lucide-react";
import type { SetupStatus } from "../../lib/api";
import DeviceTargets from "./DeviceTargets";
import { matchRelease, modelRoutes } from "../../lib/modelRoutes";
import { checks, matchesTarget, packagesFor, providerRelease, submitPackage, trainingModel, transfers, updateCode, validCandidate, validDigest, voxRunner,
  type Action, type Operation, type Release } from "../../lib/componentUpdates";
import { useEscapeLayer } from "../../lib/escape";
import { fmtBytes } from "../../lib/format";
import type { useSetupStatus } from "../../lib/useSetupStatus";

type Props = {
  setup: ReturnType<typeof useSetupStatus>;
  status: SetupStatus;
  selection: string;
  disabled: boolean;
  loadCap: () => Promise<void>;
};
type Review = { snapshot: string; key: string; button: HTMLButtonElement; operation: Operation | "rollback" | "refresh" };

const button = "min-w-0 max-w-full whitespace-normal rounded-md border border-[var(--color-border)] px-2 py-1 text-[var(--color-accent-2)] hover:border-[var(--color-accent)] focus-visible:outline-2 focus-visible:outline-[var(--color-accent)] aria-disabled:opacity-60 disabled:opacity-60";
const controls = "flex min-w-0 max-w-full flex-wrap items-center gap-2";

function failure(code: string) {
  switch (code) {
    case "digest_changed": return "changed";
    case "selection_changed": return "drift";
    case "disk_space": return "disk";
    case "busy": case "dependency_busy": return "busy";
    case "held": return "held";
    case "offline_import_failed": case "offline_missing": return "files";
    case "not_installed": case "rollback_unavailable": return "missing";
    case "package_incompatible": return "blocked";
    default: return "failed";
  }
}

export default function ComponentUpdates({ setup, status, selection, disabled, loadCap }: Props) {
  const { t, i18n } = useTranslation();
  const { catalogue: catalog, catalogueBusy, catalogueErr, runCatalogue, loadCatalogue, refresh, settlePackage } = setup;
  const [offline, setOffline] = useState(false);
  const [pending, setPending] = useState(false);
  const [error, setFailureKey] = useState<ReturnType<typeof failure> | null>(null);
  const [review, setReview] = useState<Review | null>(null);
  const [reviewed, setReviewed] = useState<{ revision: number; digest: string } | null>(null);
  const locked = useRef(false);
  const section = useRef<HTMLElement>(null);
  const confirm = useRef<HTMLButtonElement>(null);
  const focused = useRef<HTMLElement | null>(null);
  const busy = pending || !!catalogueBusy;
  const legacy = !!catalog && !("packages" in status) && !("check_status" in catalog) &&
    !("candidate" in catalog) && !("digest" in catalog);
  const modern = catalog?.check_status && checks.includes(catalog.check_status) && validDigest(catalog.digest);
  const candidate = modern && catalog.candidate && validCandidate(catalog.candidate) ? catalog.candidate : null;
  const groups = packagesFor(status, catalog?.digest);
  const snapshot = JSON.stringify([selection, catalog, "packages" in status && status.packages, offline, disabled]);
  const latest = useRef(snapshot);
  const stale = review && review.snapshot !== snapshot;
  if (stale) setReview(null);
  useLayoutEffect(() => {
    latest.current = snapshot;
    if (review && !stale) confirm.current?.focus();
    else if (review && stale && review.button.isConnected && document.activeElement === document.body) review.button.focus();
    else if (focused.current && !focused.current.isConnected && document.activeElement === document.body) {
      section.current?.querySelector<HTMLButtonElement>("button:not(:disabled)")?.focus();
    }
  }, [snapshot, review, stale, busy]);
  const cancel = () => {
    review?.button.focus();
    setReview(null);
  };
  useEscapeLayer(cancel, !!review, false);

  const reload = async () => {
    await Promise.all([loadCatalogue(), refresh(), loadCap()]);
  };
  const run = async (operation: Review["operation"] | "accept" | "check" | "retry") => {
    if (locked.current || busy || (disabled && operation !== "retry")) return;
    locked.current = true;
    setPending(true);
    setFailureKey(null);
    if (review && operation !== "retry") cancel();
    try {
      if (operation === "retry" && review) await refresh();
      else if (operation === "retry") await reload();
      else if (operation === "check") await runCatalogue("check", { offline });
      else if (operation === "accept" && candidate) {
        const { revision, digest } = candidate;
        setReviewed({ revision, digest });
        await runCatalogue("accept", { revision, digest });
      } else if (operation === "rollback" || operation === "refresh") {
        await runCatalogue(operation);
      } else if (typeof operation === "object") {
        const answer = await submitPackage(operation, offline, () => latest.current === snapshot);
        if (answer && await settlePackage(status, answer)) await loadCap();
      }
    } catch (e) {
      const code = updateCode(e);
      if (code === "disk_space" && typeof operation === "object" && latest.current === snapshot) setReview(review);
      setFailureKey(failure(code));
      if (code === "digest_changed" || code === "selection_changed") {
        await reload().catch(() => setFailureKey("failed"));
      }
    } finally {
      locked.current = false;
      setPending(false);
    }
  };

  const number = (value: number) => value.toLocaleString(i18n.language, { useGrouping: false });
  const actionLabel = (action: Action, local: boolean) => local
    ? t("up08.folder", { action: t(`up08.${action}`) }) : t(`up08.${action}`);
  const free = status.freeBytes;
  const known = free !== null && Number.isSafeInteger(free) && free >= 0;
  const transfer = review && typeof review.operation === "object" && transfers(review.operation.action)
    ? review.operation.row : null;
  const deficit = transfer && known ? Math.max(0, transfer.downloadBytes - free) : 0;
  const disk = deficit > 0 || (transfer && error === "disk");
  const ask = (operation: Review["operation"], label: string, target = "", details = "") => {
    const key = typeof operation === "string" ? operation : JSON.stringify([operation.row.unitId,
      operation.row.releaseId, operation.row.variant, operation.action, operation.local]);
    return <>
      <button type="button" className={button} aria-disabled={busy || disabled} disabled={disabled}
        aria-label={target ? label + ": " + target : label}
        onClick={event => {
          if (!busy && !disabled) {
            setFailureKey(null);
            setReview({ operation, snapshot, key, button: event.currentTarget });
          }
        }}>{label}</button>
      {review?.key === key && <div role="alertdialog" aria-label={label} className="basis-full min-w-0 space-y-2 p-2 rounded-md bg-[var(--color-surface)]">
        <p>{label} · {target || t("up08.hint")}</p>
        {details && <p>{details}</p>}
        {disk ? <p role="alert" className="text-warn">
          {deficit ? t("uxcomponents.space", { size: fmtBytes(deficit) }) : t("up08.disk")}{" "}
          <button type="button" className={button} disabled={busy} onClick={() => void run("retry")}>{t("up08.retry")}</button>
        </p> : transfer && !known && <p>{t("downloads.freeUnknown")}</p>}
        {typeof operation !== "string" && <>
          {operation.local && <p>{t("up08.importInfo")}</p>}
          {["select", "update", "rollback"].includes(operation.action) && <p>{t("up08.defer")}</p>}
        </>}
        <div className={controls}>
          <button type="button" className={button} onClick={cancel}>{t("up08.cancel")}</button>
          <button type="button" ref={confirm} className={button} aria-disabled={!!disk || busy}
            onClick={() => { if (!disk) void run(review.operation); }}>{t("up08.confirm")}</button>
        </div>
      </div>}
    </>;
  };
  const invalid = !!catalog && (!Number.isSafeInteger(catalog.revision) || (!legacy && !modern) ||
    (!!catalog.candidate && !candidate));
  const check = catalog?.check_status;
  const checkFailed = check === "unavailable" || check === "rejected" || check === "conflict" || check === "stale";
  const changed = catalogueErr?.message === "catalogue_changed";
  const problem = error ? t(`up08.${error}`)
    : changed ? t("up08.changed")
    : invalid || catalogueErr?.op === "load" ? t("up08.unavailable")
    : catalogueErr?.op === "check" || check === "unavailable" ? t("uxcomponents.network")
    : checkFailed ? t(`up08.${check}`)
    : catalogueErr ? t(`up08.${failure(catalogueErr.message)}`)
    : catalog?.refresh_error || catalog?.status === "error" ? t("up08.unavailable")
    : setup.error || (catalog && !groups) ? t("up08.failed") : null;
  const retryCheck = modern && !invalid && !changed && !error && !setup.error && !!groups &&
    (catalogueErr ? catalogueErr.op === "check" : checkFailed || !!catalog.refresh_error || catalog.status === "error");
  return (
    <section ref={section} aria-label={t("up08.title")} aria-busy={busy}
      onFocus={event => { focused.current = event.target; }}
      className="min-w-0 max-w-full mb-3 p-3 rounded-lg bg-[var(--color-surface-2)] border border-[var(--color-border)] text-[12px] text-[var(--color-text)] [overflow-wrap:anywhere]">
      <div className="flex flex-wrap gap-3 items-center">
        <div className="min-w-0 flex-[1_1_15rem] space-y-1" aria-live="polite">
          <h3 className="font-semibold">{t("up08.title")}</h3>
          {catalog && !invalid ? <>
            {!problem && <p>{modern && check ? t(`up08.${check}`) : catalog.status === "updated" ? t("up08.applied")
              : catalog.status === "built-in" ? t("up08.builtin") : t("up08.current")}</p>}
            <p>{t("up08.hint")} {legacy && t("up08.legacy")}</p>
            <details>
              <summary className="cursor-pointer text-accent-2 focus-visible:outline-2 focus-visible:outline-accent">{t("uxcomponents.details")}</summary>
              <p>{t("up08.active", { revision: number(catalog.revision) })}</p>
              {modern && <p>{t("up08.fingerprint")}: {catalog.digest?.slice(0, 12)}</p>}
              {candidate && <p className="text-[var(--color-accent-2)]">{t("up08.candidate", {
                revision: number(candidate.revision), date: new Date(candidate.updated_at).toLocaleDateString(i18n.language, { timeZone: "UTC" }),
                countText: candidate.overrides_count.toLocaleString(i18n.language),
              })} · {t("up08.fingerprint")}: {candidate.digest.slice(0, 12)}</p>}
              {changed && reviewed && <p>{t("up08.previous")}: {number(reviewed.revision)} · {reviewed.digest.slice(0, 12)}</p>}
            </details>
          </> : !problem && <p>{t("up08.wait")}</p>}
        </div>
        <div className={controls}>
          {modern && !invalid && <>
            <label className="min-w-0"><input type="checkbox" checked={offline} disabled={busy}
              onChange={event => setOffline(event.target.checked)} /> {t("up08.local")}</label>
            <button type="button" className={button} disabled={disabled} aria-disabled={disabled || busy}
              aria-label={t("up08.check") + ": " + t(retryCheck ? "uxcomponents.again" : "uxcomponents.check")}
              onClick={() => void run("check")}>
              {t(retryCheck ? "uxcomponents.again" : "uxcomponents.check")}
            </button>
            {candidate && <button type="button" className={button} disabled={disabled} aria-disabled={disabled || busy}
              onClick={() => void run("accept")}>{t("up08.accept")}</button>}
          </>}
          {legacy && !invalid && ask("refresh", t("up08.refresh"))}
          {!invalid && catalog?.can_rollback && ask("rollback", t("up08.revert"))}
          {busy && <span role="status" className={controls}><LoaderCircle size={14} className="animate-spin" />{t("up08.wait")}</span>}
        </div>
      </div>
      {problem && !disk &&
        <div role="alert" className="mt-2 text-[var(--color-warn)]">
          {problem}{" "}
          {!retryCheck && <button type="button" className={button} disabled={busy} onClick={() => void run("retry")}>{t("up08.retry")}</button>}
        </div>}
      {!invalid && modern && groups && groups.size > 0 && <>
        <h3 className="mt-3 font-semibold">{t("up08.versions")}</h3>
        <div className="max-h-80 overflow-y-auto space-y-2 p-1">
          {[...groups].map(([unitId, rows]) => {
            const first = rows[0];
            const name = first.label[i18n.language] || first.label.en;
            const describe = (coordinate: Release["selected"], legacy: string | null) => {
              if (coordinate === undefined) return legacy;
              if (!coordinate) return null;
              const provider = providerRelease(groups, coordinate)!;
              return t("providerVersions.identity", {
                name: provider.label[i18n.language] || provider.label.en, unit: provider.unitId,
                release: provider.releaseId, variant: provider.variant,
              });
            };
            const training = unitId === voxRunner || unitId === trainingModel;
            if (training && (catalog?.status === "error" || catalogueErr || setup.error)) return null;
            return <article key={unitId} data-model={training ? unitId : undefined}
              data-settings-part={training ? unitId : undefined} tabIndex={training ? -1 : undefined}
              className="p-2 rounded-md bg-[var(--color-surface)] focus-visible:outline-2 focus-visible:outline-[var(--color-accent)]">
              <h4 className="font-medium">{t(`up08.${unitId === "official-voices" ? "voices" : first.kind}`)} · {name} · {first.family} · {unitId}</h4>
              {rows.map(row => {
                const selected = describe(row.selected, row.selectedReleaseId);
                const previous = describe(row.previous, row.previousReleaseId);
                const running = row.running === undefined ? row.runningReleaseId
                  : row.running.map(value => describe(value, null)).join("; ");
                const target = [name, unitId, row.version, row.releaseId, row.variant, row.backend].join(" · ");
                const deps = row.dependencies.map(d => [d.unitId, d.releaseId, d.variant].join(" · ")).join(", ");
                const shared = row.kind === "runtime" || row.dependencies.some(d => groups.get(d.unitId)?.[0].kind === "runtime");
                const size = fmtBytes(row.downloadBytes);
                const details = [t("up08.total", { size }),
                  deps && t("up08.deps") + ": " + deps, shared && t("up08.shared"),
                  row.busy && t("up08.busy"), row.restartRequired && t("up08.restart")].filter(Boolean).join(" · ");
                return <div key={JSON.stringify([row.releaseId, row.variant])} className="mt-2 pt-2 space-y-1 border-t border-[var(--color-border)]">
                  <p className="mono">{row.version} · {row.releaseId} · {row.variant} · {row.backend}</p>
                  <p>{row.damaged ? <span className="text-[var(--color-warn)]">{t("providerVersions.damaged")}</span>
                    : row.installedReleaseId ? t("up08.installed") + ": " + row.installedReleaseId : t("up08.missing")}
                    {row.held && " · " + t("up08.held")}</p>
                  {selected && <p>{t("up08.selected")}: {selected}</p>}
                  {running && <p>{t("up08.running")}: {running}</p>}
                  {previous && <p>{t("up08.previous")}: {previous}</p>}
                  <p>{details}</p>
                  {modelRoutes(status)?.map(route => {
                    if (!route.targets) return null;
                    const pkg = route.packages.find(p => matchRelease(route, p, rows) === row);
                    return pkg && <DeviceTargets key={route.route_id} route={route} pkg={pkg}
                      disabled={disabled || busy || !!setup.error || !!catalogueErr || row.busy || row.held ||
                        !!row.reason || !matchesTarget(row, row.selected, row.selectedReleaseId)} />;
                  })}
                  {row.reason && <p className="text-[var(--color-warn)]">{t(row.reason.includes("abi") ? "up08.abi"
                    : row.reason.includes("external") ? "up08.external" : "up08.blocked")}</p>}
                  <div className={controls}>
                    {row.actions.map(action => {
                      if (action === "rollback" && !matchesTarget(row, row.previous, row.previousReleaseId)) return null;
                      if (action === "update" && row.selected && row.selected.unitId !== unitId) return null;
                      return <div key={action} className={controls}>
                        {ask({ row, action, local: false }, actionLabel(action, false), target,
                          transfers(action) && !offline ? t("up08.size", { size }) + " · " + details : details)}
                        {transfers(action) && ask({ row, action, local: true }, actionLabel(action, true), target, details)}
                      </div>;
                    })}
                  </div>
                </div>;
              })}
            </article>;
          })}
        </div>
      </>}
    </section>
  );
}
