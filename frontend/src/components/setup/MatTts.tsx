import { useState, type RefObject } from "react";
import { useTranslation } from "react-i18next";
import { api, SELECTION_CHANGED, type SetupStatus } from "../../lib/api";
import { packagesFor, submitPackage, type Release } from "../../lib/componentUpdates";
import { refreshEngines, useEngines } from "../../lib/engines";
import { MAT3, MAT_CAM, matReady } from "../../lib/speech";
import type { useSetupStatus } from "../../lib/useSetupStatus";
import { queueItems } from "../../lib/setupQueue";

type Props = {
  status: SetupStatus;
  setup: ReturnType<typeof useSetupStatus>;
  accepted: boolean;
  disabled: boolean;
  reload: () => Promise<void>;
  queuePanel: RefObject<HTMLDivElement | null>;
};

export default function MatTts({ status, setup, accepted, disabled, reload, queuePanel }: Props) {
  const { t, i18n } = useTranslation();
  const engine = useEngines()?.find(e => e.id === MAT3);
  const [pending, setPending] = useState(false);
  const [error, setError] = useState("");
  const catalog = setup.catalogue;
  const groups = catalog && catalog.status !== "error" && !setup.catalogueErr
    ? packagesFor(status, catalog.digest) : null;
  const base = groups?.get(MAT3)?.filter(row => row.variant === "int8");
  const cam = groups?.get(MAT_CAM)?.filter(row => row.variant === "campplus");
  const busy = pending || disabled || !!setup.catalogueBusy || !!setup.error;
  const reason = engine?.unavailable || (!matReady(engine) && t("mat3.blocked"));
  const button = "rounded-md border border-border px-2 py-1 text-accent disabled:text-muted focus-visible:outline-accent";
  const focusQueue = () => queuePanel.current?.querySelector("section")?.focus();
  async function apply(row?: Release) {
    setPending(true);
    setError("");
    try {
      if (!row) {
        await api.setSelection("mat3_openrail", accepted ? "0" : "1");
        await reload();
      } else {
        const action = row.actions.includes("install") ? "install" : "select";
        const result = await submitPackage({ row, action, local: false }, !row.downloadBytes, () => true);
        if (!result) throw new Error(t("up08.failed"));
        if (!await setup.settlePackage(status, result)) {
          focusQueue();
          return;
        }
      }
      refreshEngines();
      window.dispatchEvent(new Event(SELECTION_CHANGED));
    } catch (err) {
      setError(err instanceof Error ? err.message : String(err));
    } finally {
      setPending(false);
    }
  }
  return <section className="space-y-2 rounded-lg border border-border p-3 text-xs wrap-anywhere">
    <h4 className="font-medium">{t("mat3.title")}</h4>
    {reason && <p role="status" className="text-warn">{reason}</p>}
    <label className="flex items-center gap-2">
      <input type="checkbox" checked={accepted} disabled={busy || !engine || !base?.length}
        onChange={() => void apply()} />{t("mat3.license")}
    </label>
    {[base, cam].map((rows, index) => <div key={index} className="space-y-1">
      {index === 1 && <p>{t("mat3.wav")}</p>}
      {!rows?.length && <p className="text-warn">{t("mat3.blocked")}</p>}
      {rows?.map(row => {
        const active = row.selectedReleaseId === row.releaseId;
        const install = row.actions.includes("install");
        return <div key={row.releaseId} className="flex flex-wrap items-center gap-2">
          <span>{row.version} · {t("up08.size", { size: t("ru2.bytes", { size: row.downloadBytes.toLocaleString(i18n.language) }) })}</span>
          {row.reason && <span className="text-warn">{row.reason}</span>}
          {active ? t("up08.selected") :
            <button type="button" className={button} disabled={busy || !accepted || !engine || !!row.reason || row.busy || row.held
              || (install ? !status.queue : !row.actions.includes("select"))}
              onClick={() => void apply(row)}>{t(install ? "up08.install" : "up08.select")}</button>}
        </div>;
      })}
    </div>)}
    {queueItems(status).some(job => !["completed", "cancelled"].includes(job.status)) &&
      <button type="button" className={button} onClick={focusQueue}>{t("queue84.title")}</button>}
    {error && <p role="alert" className="text-warn">{error}</p>}
  </section>;
}
