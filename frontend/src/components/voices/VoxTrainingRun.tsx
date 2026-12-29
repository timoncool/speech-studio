import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { useTranslation } from "react-i18next";
import { api, ApiError, type SetupStatus } from "../../lib/api";
import type { VoxDataset, VoxStatus } from "../../lib/voxTraining";
import { active, cancel, compatible, history, readRun, sameSet, type Run } from "../../lib/voxTrainingRuns";
import VoxTrainingRecipe, { type Source } from "./VoxTrainingRecipe";
import { button } from "./VoxTrainingDataset";
import VoxTrainingCompare from "./VoxTrainingCompare";

type Step = "data" | "recipe" | "results";
type Props = {
  step: Step; go: (step: Step) => void; set: VoxDataset | null; status: VoxStatus | null; setup: SetupStatus | null;
  blocked: boolean; busy: boolean; onBusy: (value: boolean) => void; refresh: () => void; revision: number;
  onCompare?: (selection: { run_id: string; adapter_id: string }) => void;
  comparisonBlocked?: boolean;
};
const problem = (error: unknown) => error instanceof ApiError ? error.code : "";
const metrics = ["epoch", "epochs", "row", "rows", "loss_diff", "loss_stop", "loss_total", "eval_total",
  "elapsed_ms", "peak_ram_bytes", "peak_vram_bytes", "peak_scope"] as const;

function Attempt({ initial, reload, revision, children }: {
  initial: Run; revision: number; reload: (run: Run) => void; children: (run: Run, verified: boolean) => React.ReactNode;
}) {
  const { t, i18n } = useTranslation();
  const [run, setRun] = useState(initial);
  const [error, setError] = useState<string | null>(null);
  const [verified, setVerified] = useState(false);
  const [stopping, setStopping] = useState(false);
  const [stopError, setStopError] = useState<string | null>(null);
  const [connection, setConnection] = useState(false);
  const [retry, setRetry] = useState(0);
  const [progress, setProgress] = useState<number>();
  const [stage, setStage] = useState("");
  const [log, setLog] = useState([initial.status]);
  const panel = useRef<HTMLElement>(null);
  const ticket = useRef(0);
  const stoppingNow = useRef(false);
  const request = useRef(crypto.randomUUID());
  const live = useRef(false);
  const running = active(run);
  useLayoutEffect(() => {
    live.current = true;
    panel.current?.focus();
    return () => { live.current = false; };
  }, []);
  function accept(next: Run) {
    setRun(next);
    setLog(items => items.at(-1) === next.status ? items : [...items, next.status]);
    setVerified(true);
    setError(null);
  }
  useEffect(() => {
    const controller = new AbortController();
    const { signal } = controller;
    async function check(ended = false) {
      const order = ++ticket.current;
      try {
        const next = await readRun(initial, signal);
        if (signal.aborted || order !== ticket.current) return;
        accept(next);
        if (!active(next) && running) reload(next);
        if (ended && active(next)) setConnection(true);
      } catch (reason) {
        if (!signal.aborted && order === ticket.current) setError(problem(reason));
      }
    }
    void check();
    if (running) {
      const settled = () => { if (!signal.aborted) void check(true); };
      void api.watchJob(initial.job_id, event => {
        if (signal.aborted || !["progress", "queued", "running"].includes(event.type)) return;
        setConnection(false);
        if (event.stage && /^[\w-]+$/.test(event.stage)) setStage(event.stage);
        setProgress(event.pct);
        void check();
      }, signal, issue => {
        if (issue && !signal.aborted) { setConnection(true); void check(); }
      }).then(settled, settled);
    }
    return () => controller.abort();
  }, [initial, retry, running, reload, revision]);

  async function stop() {
    if (stoppingNow.current || !["running", "queued"].includes(run.status)) return;
    stoppingNow.current = true;
    setStopping(true);
    const order = ++ticket.current;
    try {
      const next = await cancel(run, request.current);
      if (live.current && ticket.current === order) {
        accept(next);
        setStopError(null);
        if (!active(next)) reload(next);
        else setRetry(n => n + 1);
      }
    } catch (reason) {
      if (live.current) {
        stoppingNow.current = false;
        setStopping(false);
        setStopError(problem(reason));
        setRetry(n => n + 1);
      }
    }
  }

  const number = (n: number) => n.toLocaleString(i18n.language, { maximumSignificantDigits: 12 });
  return <article tabIndex={-1} ref={panel} className="space-y-2 rounded-lg border border-[var(--color-border)] p-2">
    <h4 className="font-semibold">{run.run_id} · {t("voxrun.attempt", { n: number(run.attempt) })}</h4>
    <p>{t("voxdata.version", { id: run.dataset_id, n: number(run.revision) })} · {run.profile_id} · {run.device_id}</p>
    {run.recipe.warm_start_adapter_id && <p>{t("voxrun.reset", { id: run.recipe.warm_start_adapter_id })}</p>}
    <p role="status">{t(`voxrun.${run.status}`)}</p>
    {running && stage && <p>{t("voxrun.stage", { code: stage })}</p>}
    {running && <progress className="w-full" aria-label={t("voxrun.results")} max={100} value={progress} />}
    <dl className="flex flex-wrap gap-3 tabular-nums">
      {metrics.map(k => {
        const value = run.metrics[k];
        return value == null ? null : <div key={k}><dt>{t(`voxrun.${k}`)}</dt>
          <dd>{typeof value === "number" ? number(value) : value}</dd></div>;
      })}
    </dl>
    {run.reason && <p role="alert">{/oom|out_of_memory/i.test(run.reason) ? t("voxrun.oom")
      : /busy/i.test(run.reason) ? t("voxsetup.busy") : t("voxrun.reason", { code: run.reason })}</p>}
    <details><summary className="cursor-pointer py-2">{t("voxrun.log")}</summary>
      {log.map((state, i) => <p key={i}>{t(`voxrun.${state}`)}</p>)}
    </details>
    {running && connection && <p role="alert">{t("common.streamLost")}</p>}
    {error !== null && <p role="alert">{t("voxrun.failedRead", { code: error })}</p>}
    {running && stopError !== null && <p role="alert">{t("voxrun.failedRead", { code: stopError })}</p>}
    {running && run.status !== "cancelling" && <button className={button} disabled={!verified || stopping || error !== null}
      onClick={stop}>{t("voxrun.stop")}</button>}
    {(connection || error !== null) && <button className={button} onClick={() => setRetry(n => n + 1)}>{t("voxdata.retry")}</button>}
    {children(run, verified && error === null)}
  </article>;
}

export default function VoxTrainingRun({ step, go, set, status, setup, blocked, busy, onBusy, refresh, revision, onCompare, comparisonBlocked = blocked }: Props) {
  const { t, i18n } = useTranslation();
  const [list, setList] = useState<Awaited<ReturnType<typeof history>>>();
  const [error, setError] = useState<string | null>(null);
  const [loaded, setLoaded] = useState(-1);
  const [chosen, setChosen] = useState<Run>();
  const [choice, setChoice] = useState<{ run: Run; id: string; revision: number }>();
  if (choice && (step !== "results" || choice.revision !== revision)) setChoice(undefined);
  const terminal = useCallback((run: Run) => { setChosen(run); refresh(); }, [refresh]);
  const [source, setSource] = useState<Source | null>(null);
  const first = useRef(true);
  const navigate = useRef(go);
  useLayoutEffect(() => { navigate.current = go; });
  useEffect(() => {
    const controller = new AbortController();
    history(controller.signal).then(next => {
      if (controller.signal.aborted) return;
      setList(next);
      setError(null);
      setLoaded(revision);
      const current = next.runs.find(active);
      if (first.current && current) {
        setChosen(current);
        navigate.current("results");
      }
      first.current = false;
    }, reason => {
      if (!controller.signal.aborted) { setError(problem(reason)); setLoaded(revision); }
    });
    return () => controller.abort();
  }, [revision]);
  const loading = loaded !== revision;
  const locked = blocked || busy || loading || error !== null || !set?.consent || !set.train_count;
  const current = list?.runs.find(active);
  const selected = chosen ?? current ?? list?.runs[0];
  const number = (n: number) => n.toLocaleString(i18n.language);
  function prepare(next: Source | null) {
    setSource(next);
    go("recipe");
  }
  return <>
    <nav className="flex flex-wrap gap-2">
      <button className={button} disabled={busy} aria-pressed={step === "data"} onClick={() => go("data")}>{t("voxdata.sets")}</button>
      <button className={button} disabled={locked || !setup} aria-pressed={step === "recipe"}
        onClick={() => prepare(source && set && sameSet(source.run, set) ? source : null)}>{t("voxrun.recipe")}</button>
      <button className={button} disabled={busy} aria-pressed={step === "results"}
        onClick={() => { setChosen(current ?? selected); go("results"); }}>{t("voxrun.results")}</button>
      {step !== "data" && <button className={button} disabled={busy} onClick={refresh}>{t("voxdata.refresh")}</button>}
    </nav>
    {loading && <p role="status">{t("voxdata.loading")}</p>}
    {error !== null && <p role="alert">{t("voxrun.failedRead", { code: error })}</p>}
    {current && step !== "results" && <p>{t("voxsetup.busy")} · {current.run_id}</p>}
    <div hidden={step !== "recipe"}>
      {source && <button className={button} disabled={busy} onClick={() => prepare(null)}>{t("voxrun.clean")}</button>}
      {set && status && setup && <VoxTrainingRecipe set={set} status={status} setup={setup} visible={step === "recipe"}
        source={source && sameSet(source.run, set) ? source : null} blocked={locked || !!current}
        onBusy={onBusy} refresh={refresh} onStarted={run => { setChosen(run); go("results"); refresh(); }} />}
    </div>
    {step === "results" && <>
      {selected && <Attempt key={JSON.stringify([selected.run_id, selected.attempt, selected.job_id])}
        initial={selected} revision={revision} reload={terminal}>
        {(run, verified) => {
          const canStart = verified && !locked && !current && !active(run) && set && sameSet(run, set);
          const profile = status?.profiles.find(p => p.profile_id === run.profile_id);
          return <>
            {!active(run) && (!set || !sameSet(run, set)) && <p>{t("voxrun.selectSet")}</p>}
            {!active(run) && <button className={button} disabled={!canStart} onClick={() => prepare({ run })}>{t("voxrun.restart")}</button>}
            {run.adapter_ids.map(id => {
              const version = list?.adapters.find(a => a.adapter_id === id && compatible(run, a));
              if (!version) return <p key={id}>{id} · {t("voxrun.missing")}</p>;
              const warm = version.can_warm_start && run.can_warm_start && profile?.can_warm_start;
              const canCompare = version.can_compare && profile?.ready && profile.can_compare;
              const canRender = version.can_render && profile?.ready && profile.can_render;
              return <section key={id} className="space-y-2 border-t border-[var(--color-border)] py-2">
                <strong>{id} · {t(`voxrun.${version.kind}`)} {version.epoch != null && number(version.epoch)}</strong>
                <p>{version.profile_id} · {t("voxrun.rank")} {number(version.rank)} · {t("voxrun.alpha")} {number(version.alpha)}</p>
                <p>{t("voxrun.can_compare")}: {canCompare ? t("voxrun.yes") : t("voxrun.no")} ·
                  {" "}{t("voxrun.can_render")}: {canRender ? t("voxrun.yes") : t("voxrun.no")}</p>
                <p>{(["can_scale", "can_warm_start"] as const).map(k =>
                  t(`voxrun.${k}`) + ": " + (version[k] ? t("voxrun.yes") : t("voxrun.no"))).join(" · ")}</p>
                {!canCompare && <p>
                  {t("voxcompare.unavailable")} {profile?.reason !== "render_unavailable" && profile?.reason}{" "}
                  {version.reason !== "render_unavailable" && version.reason}
                </p>}
                {!canRender && <p>
                  {t("voxcompare.noRender")} {version.reason ?? profile?.reason}
                </p>}
                {warm && <button className={button} disabled={!canStart} onClick={() => prepare({ run, adapter: version })}>{t("voxrun.warm")}</button>}
                {canCompare && <button className={button}
                  disabled={!verified || error !== null || loading || busy}
                  aria-pressed={choice?.id === id}
                  onClick={() => {
                    setChoice({ run, id, revision });
                    onCompare?.({ run_id: run.run_id, adapter_id: id });
                  }}>{t("voxrun.can_compare")}</button>}
              </section>;
            })}
          </>;
        }}
      </Attempt>}
      <VoxTrainingCompare key={JSON.stringify([selected?.run_id, revision])}
        choice={choice?.run.run_id === selected?.run_id ? choice : undefined}
        status={status} adapters={list?.adapters} blocked={comparisonBlocked || busy || loading || error !== null} />
      <h3>{t("voxrun.history")}</h3>
      {list?.reason && <p>{t("voxrun.reason", { code: list.reason })}</p>}
      {list?.runs.map(r => <button className={button} key={r.run_id} onClick={() => { setChoice(undefined); setChosen(r); }}>
        {r.run_id} · {r.dataset_id} · {t(`voxrun.${r.status}`)}
      </button>)}
    </>}
  </>;
}
