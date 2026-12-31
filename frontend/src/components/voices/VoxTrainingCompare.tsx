import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { I18nextProvider, useTranslation } from "react-i18next";
import { createInstance } from "i18next";
import { api, ApiError } from "../../lib/api";
import FieldDictation from "../FieldDictation";
import { readDataset, type VoxDataset, type VoxStatus } from "../../lib/voxTraining";
import { compatible, sameSet, type Adapter, type Run } from "../../lib/voxTrainingRuns";
import {
  recording, sides, snapshot, submit, trials, type Intent, type Side, type Trial,
} from "../../lib/voxTrainingCompare";
import { button } from "./VoxTrainingDataset";
import VoxTrainingPlayer from "./VoxTrainingPlayer";

const field = "block min-h-11 w-full min-w-0 rounded-lg border border-[var(--color-border)] bg-[var(--color-surface-2)] p-2 focus-visible:outline-2";
const control = button + " min-h-11";
const code = (error: unknown) => error instanceof ApiError ? error.code : "network";
const active = (row: Trial) => ["running", "queued", "cancelling"].includes(row.status);

function Problem({ value }: { value: string }) {
  const { t } = useTranslation();
  return <p role="alert" className="text-[var(--color-warn)]">
    {value === "network" ? t("voxcompare.network") : value === "not_found" || value === "http_404" ? t("voxcompare.missing")
      : ["revision_conflict", "snapshot_changed", "http_409"].includes(value) ? t("voxcompare.changed")
      : value === "invalid_wav" ? t("voxPlayer.loadError") : t("voxrun.reason", { code: value })}
  </p>;
}

function Single({ src, label }: { src: string; label: string }) {
  const audio = useRef<HTMLAudioElement>(null);
  const [failed, setFailed] = useState(false);
  useLayoutEffect(() => {
    const element = audio.current!;
    element.src = src;
    return () => {
      element.pause();
      element.removeAttribute("src");
      element.load();
    };
  }, [src]);
  return <>
    <audio ref={audio} controls className="w-full" aria-label={label} onError={() => setFailed(true)} />
    {failed && <Problem value="invalid_wav" />}
  </>;
}

function Tracks({ id, left, right, adapter }: { id: string; left: Side; right?: Side; adapter: string }) {
  const { t, i18n } = useTranslation();
  const [urls, setUrls] = useState<string[]>();
  const [error, setError] = useState<string>();
  const label = (side: Side) => t(`voxcompare.${side}`, { id: adapter });
  const first = label(left);
  const second = right && label(right);
  // The shared player normally prefixes its two slots with A and B, even for a base control.
  const local = useMemo(() => {
    const language = i18n.language;
    const scoped = createInstance();
    const resources = i18n.getResourceBundle(language, "t");
    void scoped.init({
      lng: language, defaultNS: "t", interpolation: { escapeValue: false },
      resources: { [language]: { t: {
        transport: resources.transport, voxPlayer: { ...resources.voxPlayer, base: first, adapted: second },
      } } },
    });
    return scoped;
  }, [i18n, first, second]);
  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    const owned: string[] = [];
    function release() {
      for (const url of owned.splice(0)) URL.revokeObjectURL(url);
    }
    Promise.all((right ? [left, right] : [left]).map(side => recording(id, side, signal))).then(blobs => {
      if (signal.aborted) return;
      for (const blob of blobs) owned.push(URL.createObjectURL(blob));
      setUrls([...owned]);
    }).catch(reason => {
      if (!signal.aborted) {
        controller.abort();
        release();
        setError(code(reason));
      }
    });
    return () => { controller.abort(); release(); };
  }, [id, left, right]);
  if (error) return <Problem value={error} />;
  if (!urls) return <p role="status">{t("voxdata.loading")}</p>;
  if (!right || !second) return <Single src={urls[0]} label={first} />;
  return <I18nextProvider i18n={local}>
    <VoxTrainingPlayer pairId={JSON.stringify([id, left, right])}
      base={{ id: left, label: first, src: urls[0] }} adapted={{ id: right, label: second, src: urls[1] }} />
  </I18nextProvider>;
}

function Recordings({ row }: { row: Trial }) {
  const { t, i18n } = useTranslation();
  const [pair, setPair] = useState<Side[]>(row.available_sides.slice(0, 2));
  const seconds = new Intl.NumberFormat(i18n.language, { style: "unit", unit: "second" });
  const available = row.available_sides;
  const label = (side: Side) => t(`voxcompare.${side}`, { id: row.adapter_id });
  return <>
    <div className="flex flex-wrap gap-2">
      {sides.map(side => {
        const measurement = row.measurements[available.indexOf(side)];
        return <p key={side}>{label(side)} · {measurement ? seconds.format(measurement.duration_ms / 1000) : t("voxcompare.unpublished")}</p>;
      })}
    </div>
    {row.base_pcm_equal !== undefined && <p>{row.base_pcm_equal ? t("voxcompare.equal") : t("voxcompare.different")}</p>}
    {row.diagnostic && <p>{row.diagnostic === "adapter_effect_unconfirmed" ? t("voxcompare.effect") : t("voxrun.reason", { code: row.diagnostic })}</p>}
    {available.length > 1 && <div className="flex flex-wrap gap-2">
      {available.flatMap((left, index) => available.slice(index + 1).map(right =>
        <button key={left + right} className={control} aria-pressed={left === pair[0] && right === pair[1]}
          onClick={() => setPair([left, right])}>{label(left)} / {label(right)}</button>))}
    </div>}
    {pair.length > 0 && <Tracks key={pair.join(":")} id={row.comparison_id} left={pair[0]} right={pair[1]} adapter={row.adapter_id} />}
  </>;
}

function Result({ initial, repeat, allowed }: { initial: Trial; repeat: () => void; allowed: boolean }) {
  const { t, i18n } = useTranslation();
  const [row, setRow] = useState<Trial>();
  const [error, setError] = useState<string>();
  const [lost, setLost] = useState(false);
  const [progress, setProgress] = useState<number>();
  const [refresh, setRefresh] = useState(0);
  const [stopping, setStopping] = useState(false);
  const [stopError, setStopError] = useState<string>();
  const pending = useRef(false);
  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    let order = 0;
    let watching = false;
    async function check(ended = false) {
      const ticket = ++order;
      try {
        const next = await snapshot(initial, signal);
        if (signal.aborted || ticket !== order) return;
        setRow(next);
        setError(undefined);
        setLost(ended && active(next));
        if (!active(next)) { controller.abort(); return; }
        if (watching) return;
        watching = true;
        const settled = () => { if (!signal.aborted) void check(true); };
        void api.watchJob(next.job_id, event => {
          if (signal.aborted || !["queued", "running", "progress"].includes(event.type)) return;
          setProgress(event.pct);
          void check();
        }, signal, issue => { if (issue && !signal.aborted) void check(true); }).then(settled, settled);
      } catch (reason) {
        if (!signal.aborted && ticket === order) setError(code(reason));
      }
    }
    void check();
    return () => controller.abort();
  }, [initial, refresh]);
  async function cancel() {
    if (!row || pending.current) return;
    pending.current = true;
    setStopping(true);
    setStopError(undefined);
    try {
      await api.cancelJob(row.job_id);
    } catch (reason) {
      setStopError(code(reason));
      pending.current = false;
      setStopping(false);
    } finally {
      setRefresh(n => n + 1);
    }
  }
  const number = (n: number) => n.toLocaleString(i18n.language);
  return <section className="space-y-2">
    <strong>{initial.comparison_id} · {initial.adapter_id}</strong>
    <p>{t("voxdata.version", { id: initial.dataset_id, n: number(initial.revision) })} · {initial.profile_id} · {initial.device_id}
      {" · "}{t("voxrun.seed")}: {number(initial.seed)} · {initial.ref_clip_id ?? t("voxdata.none")}</p>
    {error ? <Problem value={error} /> : !row ? <p>{t("voxdata.loading")}</p> : <>
      <p role="status">{t(`voxrun.${row.status}`)}</p>
      {row.reason && <Problem value={row.reason} />}
      {active(row) ? <>
        <progress className="w-full" max={100} value={progress} aria-label={t("voxrun.can_compare")} />
        {lost && <p role="alert">{t("common.streamLost")}</p>}
        {stopError && <Problem value={stopError} />}
        <button className={control} disabled={stopping || row.status === "cancelling"} onClick={cancel}>{t("voxcompare.stop")}</button>
      </> : <button className={control} disabled={!allowed} onClick={repeat}>{t("voxcompare.repeat")}</button>}
      <Recordings key={JSON.stringify([row.available_sides, row.status])} row={row} />
    </>}
    {(error || lost) && <button className={control} onClick={() => setRefresh(n => n + 1)}>{t("voxdata.retry")}</button>}
  </section>;
}

type Choice = { run: Run; id: string };
type Props = { choice?: Choice; status: VoxStatus | null; adapters?: Adapter[]; blocked: boolean };

function Form({ choice, status, disabled, start }: {
  choice: Choice; status: VoxStatus; disabled: boolean; start: (intent: Intent) => void;
}) {
  const { t, i18n } = useTranslation();
  const { run, id } = choice;
  const [dataset, setDataset] = useState<VoxDataset>();
  const [error, setError] = useState<string>();
  const [text, setText] = useState("");
  const textArea = useRef<HTMLTextAreaElement>(null);
  const [seed, setSeed] = useState("0");
  const [device, setDevice] = useState("");
  const [reference, setReference] = useState("");
  const profile = status.profiles.find(p => p.profile_id === run.profile_id);
  const devices = status.devices.filter(d => d.available && profile?.device_ids.includes(d.device_id));
  const current = status.datasets.some(set => sameSet(set, run));
  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    readDataset(run.dataset_id, signal, run.revision).then(next => {
      if (!signal.aborted) setDataset(next);
    }, reason => { if (!signal.aborted) setError(code(reason)); });
    return () => controller.abort();
  }, [run]);
  const valid = current && dataset?.consent && sameSet(dataset, run) && devices.some(d => d.device_id === device)
    && (!reference || dataset.clips.some(c => c.enabled && c.clip_id === reference))
    && text.trim() && !text.includes("\0") && text.length <= 8192 && /^\d+$/.test(seed) && Number.isSafeInteger(Number(seed));
  return <fieldset disabled={disabled} className="min-w-0 space-y-2">
    <legend>{id} · {run.profile_id} · {t("voxdata.version", { id: run.dataset_id, n: run.revision.toLocaleString(i18n.language) })}</legend>
    <p>{t("voxcompare.plan")}</p>
    {error && <Problem value={error} />}
    {!current && <p role="alert">{t("voxdata.stale")}</p>}
    {dataset && !dataset.consent && <p role="alert">{t("voxdata.revoked")}</p>}
    {!devices.length && <p role="alert">{t("voxsetup.device")}</p>}
    <div className="space-y-1"><label className="block" htmlFor="voxcompare-text">{t("voxcompare.text")}</label>
      <div className="dictation-field">
        <textarea ref={textArea} id="voxcompare-text" className={field} value={text} onChange={e => setText(e.target.value)} />
        <FieldDictation area={textArea} value={text} onChange={setText}
          targetKey={JSON.stringify([id, run.dataset_id, run.revision, run.profile_id])} disabled={disabled} inset />
      </div>
    </div>
    <label className="block">{t("voxrun.seed")}
      <input className={field} inputMode="numeric" value={seed} onChange={e => setSeed(e.target.value)} />
    </label>
    <label className="block">{t("voxcompare.device")}
      <select className={field} value={device} onChange={e => setDevice(e.target.value)}>
        <option value="">—</option>
        {devices.map(d => <option key={d.device_id} value={d.device_id}>{d.label} · {d.device_id}</option>)}
      </select>
    </label>
    {device && <p>{run.profile_id} · {device}</p>}
    <label className="block">{t("voxdata.reference")}
      <select className={field} value={reference} onChange={e => setReference(e.target.value)}>
        <option value="">{t("voxdata.none")}</option>
        {dataset?.clips.filter(c => c.enabled).map(c => <option key={c.clip_id} value={c.clip_id}>{c.clip_id}</option>)}
      </select>
    </label>
    <button className={control} disabled={!valid || disabled} onClick={() => start({
      adapter_id: id, dataset_id: run.dataset_id, revision: run.revision, profile_id: run.profile_id,
      device_id: device, text, seed: Number(seed), ...(reference && { ref_clip_id: reference }),
    })}>{t("voxcompare.start")}</button>
  </fieldset>;
}

export default function VoxTrainingCompare(props: Props) {
  const [history, setHistory] = useState<Trial[]>([]);
  const [readError, setReadError] = useState<string>();
  useEffect(() => {
    const controller = new AbortController();
    trials(controller.signal).then(rows => {
      if (!controller.signal.aborted) setHistory(current => [
        ...current, ...rows.filter(row => !current.some(item => item.comparison_id === row.comparison_id)),
      ]);
    }, reason => { if (!controller.signal.aborted) setReadError(code(reason)); });
    return () => controller.abort();
  }, []);
  return <>
    {readError && <Problem value={readError} />}
    <Session key={props.choice?.id} {...props} history={history}
      remember={next => setHistory(rows => [next, ...rows.filter(r => r.comparison_id !== next.comparison_id)])} />
  </>;
}

function Session({ choice, status, adapters, blocked, history, remember }: Props & {
  history: Trial[]; remember: (next: Trial) => void;
}) {
  const { t } = useTranslation();
  const [error, setError] = useState<string>();
  const [selected, setSelected] = useState<Trial>();
  const [busy, setBusy] = useState(false);
  const posting = useRef<AbortController | null>(null);
  const retry = useRef<{ payload: string; id: string } | null>(null);
  const [opening, setOpening] = useState(0);
  useLayoutEffect(() => () => posting.current?.abort(), []);
  function ready(id: string, profile: string) {
    return status?.profiles.some(p => p.profile_id === profile && p.ready && p.can_compare)
      && adapters?.some(a => a.adapter_id === id && a.profile_id === profile && a.can_compare);
  }
  async function start(intent: Intent) {
    if (posting.current || blocked) return;
    const controller = new AbortController();
    posting.current = controller;
    const payload = JSON.stringify(intent);
    if (retry.current?.payload !== payload) retry.current = { payload, id: crypto.randomUUID() };
    setBusy(true);
    setError(undefined);
    setSelected(undefined);
    try {
      const next = await submit(intent, retry.current.id, controller.signal, selected);
      if (controller.signal.aborted) return;
      retry.current = null;
      remember(next);
      setSelected(next);
    } catch (reason) {
      if (!controller.signal.aborted) {
        if (reason instanceof ApiError && reason.code !== "invalid_response") retry.current = null;
        setError(code(reason));
        setSelected(selected);
      }
    } finally {
      if (!controller.signal.aborted) { posting.current = null; setBusy(false); }
    }
  }
  return <section aria-label={t("voxcompare.title")} className="min-w-0 space-y-2 rounded-lg border border-[var(--color-border)] p-2">
    {choice && status && <Form choice={choice} status={status} start={start}
      disabled={blocked || busy || !ready(choice.id, choice.run.profile_id)
        || !adapters?.some(a => a.adapter_id === choice.id && compatible(choice.run, a))} />}
    <h3 className="font-semibold">{t("voxcompare.title")}</h3>
    <div className="flex flex-wrap gap-2 max-h-48 overflow-y-auto">
      {history.map(row => <button className={control} key={row.comparison_id} disabled={busy}
        aria-pressed={selected?.comparison_id === row.comparison_id}
        onClick={() => { setError(undefined); setOpening(n => n + 1); setSelected(row); }}>
        {row.adapter_id} · {row.comparison_id}
      </button>)}
    </div>
    {error && <Problem value={error} />}
    {busy && <p role="status">{t("voxdata.loading")}</p>}
    {selected && <Result key={JSON.stringify([selected.comparison_id, opening])} initial={selected}
      allowed={!blocked && !!ready(selected.adapter_id, selected.profile_id)
        && !!status?.devices.some(d => d.available && d.device_id === selected.device_id
          && status.profiles.some(p => p.profile_id === selected.profile_id && p.device_ids.includes(d.device_id)))}
      repeat={() => start({ repeat_of: selected.comparison_id })} />}
  </section>;
}
