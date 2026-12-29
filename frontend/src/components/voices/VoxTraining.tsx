import { useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { X } from "lucide-react";
import { named } from "../../lib/a11y";
import { useEscapeLayer } from "../../lib/escape";
import { readDataset, voxStatus, type VoxDataset, type VoxStatus } from "../../lib/voxTraining";
import ConfirmDialog from "../ConfirmDialog";
import VoxTrainingDataset, { button } from "./VoxTrainingDataset";

export default function VoxTraining({ onClose }: { onClose: () => void }) {
  const { t, i18n } = useTranslation();
  const dialog = useRef<HTMLDivElement>(null);
  const [status, setStatus] = useState<VoxStatus | null>(null);
  const [refresh, setRefresh] = useState(0);
  const [loading, setLoading] = useState(true);
  const [failure, setFailure] = useState("");
  const [selected, setSelected] = useState<VoxDataset | null>(null);
  const [generation, setGeneration] = useState(0);
  const [dirty, setDirty] = useState(false);
  const [saving, setSaving] = useState(false);
  const [pending, setPending] = useState<(() => void) | null>(null);
  const [reading, setReading] = useState(false);
  const [readError, setReadError] = useState("");
  const reader = useRef<AbortController | null>(null);
  const number = (n: number) => n.toLocaleString(i18n.language);

  function leave(action: () => void) {
    if (saving || pending) return;
    if (dirty) setPending(() => action);
    else action();
  }
  useEscapeLayer(() => leave(onClose), true, true, dialog);
  useLayoutEffect(() => {
    dialog.current?.focus();
    return () => reader.current?.abort();
  }, []);
  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    voxStatus(signal).then(next => {
      if (!signal.aborted) {
        setStatus(next);
        setFailure("");
      }
    }, error => {
      if (!signal.aborted) setFailure(String(error));
    }).finally(() => { if (!signal.aborted) setLoading(false); });
    return () => controller.abort();
  }, [refresh]);

  function reload() {
    setLoading(true);
    setRefresh(n => n + 1);
  }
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
  return <div className="fixed inset-0 z-[65] grid place-items-center glass-scrim" onClick={event => {
    event.stopPropagation();
    if (event.target === event.currentTarget) leave(onClose);
  }}>
    <div ref={dialog} tabIndex={-1} role="dialog" aria-modal="true" aria-labelledby="vox-title"
      className="glass-panel w-[min(96vw,850px)] max-h-[94vh] overflow-y-auto rounded-xl p-3 space-y-3 text-sm [overflow-wrap:anywhere]">
      <header className="flex items-center gap-2">
        <h2 id="vox-title" className="grow font-semibold">{t("voxdata.title")}</h2>
        <button className={button} disabled={saving} {...named(t("a11y.close"))} onClick={() => leave(onClose)}><X size={16} /></button>
      </header>
      <section className="space-y-2" aria-label={t("voxdata.sets")}>
        <div className="flex flex-wrap gap-2 items-center">
          <h3 className="font-semibold">{t("voxdata.sets")}</h3>
          <button className={button} disabled={saving || loading} onClick={reload}>{failure ? t("voxdata.retry") : t("voxdata.refresh")}</button>
          <button className={button} disabled={saving} onClick={() => open()}>{t("voxdata.new")}</button>
        </div>
        {(loading || reading) && <p role="status">{t("voxdata.loading")}</p>}
        {failure && <p role="alert">{t("voxdata.failure", { reason: failure })}</p>}
        {status && <>
          {!status.profiles.some(p => p.ready && p.can_train) && <p>{t("voxdata.unavailable")}</p>}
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
        <VoxTrainingDataset key={generation} saved={selected} disabled={reading || !!pending} accessError={!!failure || !!readError}
          stale={stale} latest={latest?.revision} onDirty={setDirty} onSaving={setSaving}
          onOpen={open} onSaved={set => { take(set); setSaving(false); reload(); }} />
      </section>
    </div>
    {pending && <ConfirmDialog danger title={t("voxdata.discard")} message={t("voxdata.unsaved")}
      confirmLabel={t("voxdata.discard")} onCancel={() => setPending(null)}
      onConfirm={() => { setPending(null); pending(); }} />}
  </div>;
}
