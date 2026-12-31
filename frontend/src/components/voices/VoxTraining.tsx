import { useCallback, useImperativeHandle, useLayoutEffect, useRef, useState, type Ref } from "react";
import VoxTrainingRun from "./VoxTrainingRun";
import { useTranslation } from "react-i18next";
import { readDataset, voxStatus, type VoxDataset, type VoxStatus } from "../../lib/voxTraining";
import ConfirmDialog from "../ConfirmDialog";
import VoxTrainingDataset, { button } from "./VoxTrainingDataset";
import { api, requestSetupDetails, type SetupStatus } from "../../lib/api";
import { openSettings } from "../../lib/settingsNav";
import { validProfiles } from "../../lib/voxTrainingSetup";
import { useStore } from "../../store";
import { VoxSummary } from "../setup/VoxTrainingComponents";

export default function VoxTraining({ active, ref, onBusy }: {
  active: boolean; ref: Ref<{ leave: (action: () => void) => void }>; onBusy: (busy: boolean) => void;
}) {
  const { t, i18n } = useTranslation();
  const [status, setStatus] = useState<VoxStatus | null>(null);
  const [refresh, setRefresh] = useState(0);
  const [setup, setSetup] = useState<SetupStatus | null>(null);
  const [setupFailed, setSetupFailed] = useState(false);
  const settings = useStore(state => state.overlay === "settings");
  const [covered, setCovered] = useState(settings);
  const [loading, setLoading] = useState(true);
  if (covered !== settings) {
    setCovered(settings);
    if (!settings) setLoading(true);
  }
  const [failure, setFailure] = useState("");
  const [selected, setSelected] = useState<VoxDataset | null>(null);
  const [generation, setGeneration] = useState(0);
  const [dirty, setDirty] = useState(false);
  const [saving, setSaving] = useState(false);
  const [step, setStep] = useState<"data" | "recipe" | "results">("data");
  const [starting, setStarting] = useState(false);
  const [pending, setPending] = useState<(() => void) | null>(null);
  const [reading, setReading] = useState(false);
  const [readError, setReadError] = useState("");
  const reader = useRef<AbortController | null>(null);
  const number = (n: number) => n.toLocaleString(i18n.language);

  function leave(action: () => void) {
    if (saving || pending || starting) return;
    if (dirty) setPending(() => action);
    else action();
  }
  useImperativeHandle(ref, () => ({ leave }));
  useLayoutEffect(() => onBusy(saving || starting), [saving, starting, onBusy]);
  useLayoutEffect(() => () => reader.current?.abort(), []);
  useLayoutEffect(() => {
    if (settings) return;
    const controller = new AbortController();
    const { signal } = controller;
    voxStatus(signal).then(next => {
      if (!signal.aborted) {
        setStatus(next);
        setFailure("");
        setSetupFailed(!validProfiles(next));
        if (validProfiles(next) && next.profiles.length) {
          const release = requestSetupDetails();
          api.setupStatus().then(result => {
            if (!signal.aborted) { setSetup(result); setLoading(false); }
          }, () => {
            if (!signal.aborted) { setSetupFailed(true); setLoading(false); }
          });
          release();
        } else setLoading(false);
      }
    }, error => {
      if (!signal.aborted) { setFailure(String(error)); setLoading(false); }
    });
    return () => controller.abort();
  }, [refresh, settings]);

  const reload = useCallback(() => {
    setLoading(true);
    setRefresh(n => n + 1);
  }, []);
  function take(set: VoxDataset | null, current = true) {
    if (set && current) {
      const { dataset_id, revision, train_count, holdout_count } = set;
      setStatus(previous => previous && {
        ...previous,
        datasets: [{ dataset_id, revision, train_count, holdout_count },
          ...previous.datasets.filter(s => s.dataset_id !== dataset_id)],
      });
    }
    setSelected(set);
    setGeneration(n => n + 1);
    setDirty(false);
    setReadError("");
  }
  function open(id?: string, revision?: number) {
    leave(async () => {
      reader.current?.abort();
      setReadError("");
      if (!id) {
        setReading(false);
        take(null);
        return;
      }
      reader.current = new AbortController();
      const { signal } = reader.current;
      setReading(true);
      try {
        const set = await readDataset(id, signal, revision);
        if (!signal.aborted) {
          take(set, !revision);
          if (!revision && status?.datasets.find(s => s.dataset_id === id)?.revision !== set.revision) reload();
        }
      } catch (error) {
        if (!signal.aborted) setReadError(String(error));
      } finally {
        if (!signal.aborted) setReading(false);
      }
    });
  }

  const latest = status?.datasets.find(s => s.dataset_id === selected?.dataset_id);
  const stale = !!selected && !!status && (!latest || latest.revision !== selected.revision);
  return <>
    <div hidden={!active} role="tabpanel" id="voices-training" aria-labelledby="tab-training"
      className="flex-1 min-h-0 overflow-y-auto p-4 space-y-3 text-sm [overflow-wrap:anywhere]">
      <header className="flex flex-wrap items-center gap-2">
        <h2 id="vox-title" className="grow font-semibold">{t("voxdata.title")}</h2>
        <p className="text-xs text-[var(--color-muted)]">{t("uxvoices.steps")}</p>
      </header>
      <VoxTrainingRun step={step} go={setStep} set={selected} status={status && validProfiles(status) ? status : null}
        comparisonBlocked={!active || dirty || reading || loading || settings || !!failure}
        setup={setup} blocked={dirty || stale || reading || loading || settings || setupFailed || !!failure || !!readError}
        busy={saving || starting || !!pending} onBusy={setStarting} refresh={reload} revision={refresh} />
      {step !== "data" && (failure || setupFailed || stale) && <p role="alert">{stale ? t("voxdata.stale") : t("voxsetup.error")}</p>}
      <section hidden={step !== "data"} className="space-y-2" aria-label={t("voxdata.sets")}>
        <div className="flex flex-wrap gap-2 items-center">
          <h3 className="font-semibold">{t("voxdata.sets")}</h3>
          <button className={button} disabled={saving || loading} onClick={reload}>{failure ? t("voxdata.retry") : t("voxdata.refresh")}</button>
          <button className={button} disabled={saving} onClick={() => open()}>{t("voxdata.new")}</button>
        </div>
        {(loading || reading) && <p role="status">{t("voxdata.loading")}</p>}
        {failure && <p role="alert">{t("voxdata.failure", { reason: failure })}</p>}
        {status && <>
          {!loading && !failure && !settings && (!status.profiles.length ? <p>{t("voxdata.unavailable")}</p>
            : setupFailed ? <p role="alert">{t("voxsetup.error")}</p>
            : setup ? <VoxSummary status={status} setup={setup} navigate={openSettings} />
            : <p role="status">{t("voxdata.loading")}</p>)}
          {!status.datasets.length && !failure && !loading && <p>{t("voxdata.empty")}</p>}
          <div className="flex flex-wrap gap-2 max-h-40 overflow-y-auto">
            {status.datasets.map(s => <button key={s.dataset_id} className={button} disabled={saving}
              aria-pressed={s.dataset_id === selected?.dataset_id} onClick={() => open(s.dataset_id)}>
              {t("voxdata.version", { id: s.dataset_id, n: number(s.revision) })}
            </button>)}
          </div>
        </>}
        {readError && <p role="alert">{t("voxdata.failure", { reason: readError })}</p>}
        {stale && <p role="alert">{t("voxdata.stale")}</p>}
        <VoxTrainingDataset key={generation} saved={selected} disabled={!active || reading || !!pending || step !== "data"} accessError={!!failure || !!readError}
          stale={stale} latest={latest?.revision} onDirty={setDirty} onSaving={setSaving}
          onOpen={open} onSaved={set => { take(set); setSaving(false); reload(); }} />
      </section>
    </div>
    {pending && <ConfirmDialog danger title={t("voxdata.discard")} message={t("voxdata.unsaved")}
      confirmLabel={t("voxdata.discard")} onCancel={() => setPending(null)}
      onConfirm={() => { setPending(null); pending(); }} />}
  </>;
}
