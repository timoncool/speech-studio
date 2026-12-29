import { useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, type DramaRuntime, type SetupComponent, type SetupStatus } from "../../lib/api";
import { refreshEngines } from "../../lib/engines";
import { fmtBytes } from "../../lib/format";
import { queueItems } from "../../lib/setupQueue";
import { cachedStatus } from "../../lib/useSetupStatus";

export default function DramaRuntimeStatus({ component, runtime, status, repairId, disabled, refresh, start }: {
  repairId: string | null;
  component: SetupComponent;
  runtime: DramaRuntime;
  status: SetupStatus;
  disabled: boolean;
  refresh: () => Promise<SetupStatus>;
  start: (ids: string[]) => Promise<void>;
}) {
  const { t, i18n } = useTranslation();
  const locked = useRef(false);
  const [checking, setChecking] = useState(false);
  const [error, setError] = useState("");
  const { state, currentVersion, expectedVersion, reason } = runtime;
  const pinned = state === "confirmed" || state === "outdated";
  // The server includes exactly one library entry in missing for non-pinned states.
  const weights = pinned ? component.installed : component.missing?.length === 1;
  const job = queueItems(status)
    .filter(item => runtime.repairId !== component.id && !item.requirement && item.ids.length === 1 && item.ids[0] === runtime.repairId)
    .sort((a, b) => b.updatedAt - a.updatedAt)[0];
  const live = job?.status === "queued" || job?.status === "downloading";
  const size = status.components.find(item => item.id === repairId)?.size ?? job?.total;
  const blocked = disabled || checking || live;
  const buttonClass = "text-[var(--color-accent-2)] underline disabled:opacity-40";

  async function run(action: "repair" | "import" | "refresh") {
    if (locked.current || (action !== "refresh" && (!repairId || blocked || cachedStatus() !== status))) return;
    locked.current = true;
    setChecking(true);
    setError("");
    try {
      if (action === "repair" && repairId) {
        await start([repairId]);
        return;
      }
      if (action === "import" && repairId) {
        const result = await api.setupBrowse(repairId);
        if (!result.picked) return;
        if (result.errors.length) setError(t("downloads.importErrors") + " · " + result.errors.join("; "));
      }
      await refresh();
      refreshEngines();
    } catch (e) {
      setError(e instanceof Error ? e.message : String(e));
    } finally {
      locked.current = false;
      setChecking(false);
    }
  }

  return <div className="space-y-1 text-[11px]">
    <div role="status" tabIndex={0}>
      <p>{t("dramaDll.weights")} · {t(weights ? "setup.installed" : "settings.notInstalled")}</p>
      <p>{t("dramaDll.library")} · {t(`dramaDll.${state}`)} {currentVersion}
        {expectedVersion && t("dramaDll.expected", { version: expectedVersion })}</p>
      {reason && <p>{reason === "drama_runtime_unverified" ? t("dramaDll.unverified") : reason}</p>}
      {checking && <p>{t("downloads.phaseVerify")}</p>}
      {job?.status === "queued" && <p>{t("queue84.position", { n: job.position!.toLocaleString(i18n.language) })}</p>}
      {job?.status === "downloading" && <p>{t(job.phase === "verify" ? "downloads.phaseVerify" : "downloads.phaseDownload")}</p>}
      {job?.status === "cancelled" && state !== "confirmed" && <p>{t("url.cancelled")}</p>}
      {job?.status === "failed" && state === "outdated" && <p>{t("dramaDll.previous")} {currentVersion}</p>}
    </div>
    {job?.status === "failed" && state !== "confirmed" && <p role="alert">{t("queue84.failed")} {job.error}</p>}
    {error && <p role="alert">{error}</p>}
    <div className="flex flex-wrap gap-2">
      {repairId && <>
        {(!job || job.status === "cancelled" || job.status === "completed") &&
          <button type="button" disabled={blocked} className={buttonClass} onClick={() => run("repair")}>{t("dramaDll.repair")}</button>}
        <span>{size && size > 0 ? fmtBytes(size) : t("queue84.unknown")}</span>
        <button type="button" disabled={blocked || status.active?.status === "downloading"} className={buttonClass}
          onClick={() => run("import")}>{t("dramaDll.import")}</button>
      </>}
      <button type="button" disabled={checking} className={buttonClass} onClick={() => run("refresh")}>{t("dramaDll.check")}</button>
    </div>
  </div>;
}
