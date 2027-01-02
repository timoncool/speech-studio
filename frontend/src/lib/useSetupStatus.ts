import { useCallback, useEffect, useRef, useState } from "react";
import { api, getCodedPolled, postCoded, type DownloadJob, type QueueJob, type SetupStatus } from "./api";
import { refreshEngines } from "./engines";
import { runningProgress, useStore } from "../store";
import { validateQueue } from "./setupQueue";
import { updateCode, type Candidate, type checks } from "./componentUpdates";

// The last status this window saw (components, gpu and the active download): a reopened Models tab seeds from it,
// so a running download keeps its progress bar and Cancel instead of flashing a loader until the next poll.
let lastStatus: SetupStatus | null = null;
let statusOrder = 0;
let lastStatusOrder = 0;

export function cachedStatus(): SetupStatus | null {
  return lastStatus;
}

// The signed component catalogue channel as `GET /setup/catalogue` reports it: which revision the downloads
// follow, whether a check or a rollback can run and why the last refresh failed when it did.
export type SetupCatalogue = {
  digest?: string;
  check_status?: typeof checks[number];
  candidate?: Candidate | null;
  revision: number;
  updated_at: string;
  source: string;
  can_rollback: boolean;
  status: string;
  overrides_count: number;
  built_in_revision: number;
  checked_at: number | null;
  checked_url: string | null;
  refresh_error: string | null;
};

// Which catalogue operation an error belongs to — a failed rollback is not a failed update check.
type CatalogueAction = "refresh" | "rollback" | "check" | "accept";
export type CatalogueError = { op: "load" | CatalogueAction; message: string };

// Статус «Первого запуска» с фоновой закачкой: пока закачка идёт, опрашиваем /setup/status раз в секунду
// (прогресс, скорость, ожидание сервера); onSettled — когда идущая закачка завершилась, встала на паузу или упала.
export function useSetupStatus(onSettled?: (job: DownloadJob, status: SetupStatus) => void, seed?: SetupStatus | null, fresh=false) {
  const [status, setStatus] = useState<SetupStatus | null>(() => fresh ? null : seed ?? cachedStatus());
  const [error, setError] = useState<string | null>(null);
  const [catalogue, setCatalogue] = useState<SetupCatalogue | null>(null);
  const [catalogueErr, setCatalogueErr] = useState<CatalogueError | null>(null);
  const [catalogueBusy, setCatalogueBusy] = useState<CatalogueAction | null>(null);
  const catalogueOrder = useRef(0);
  const changing = useRef(false);
  const previous = useRef<SetupStatus | null>(status);
  const delivered = useRef(new Set<string>());
  const request = useRef(0);
  const applied = useRef(0);
  const mounted = useRef(true);
  const pollingRequest = useRef(false);
  const settled = useRef(onSettled);
  useEffect(() => { settled.current = onSettled; }, [onSettled]);

  const apply = useCallback((s: SetupStatus) => {
    validateQueue(s);
    const prior = previous.current;
    previous.current = s;
    setStatus(s);
    lastStatus = s;
    setError(null);
    const running = s.active?.status === "downloading";
    // Закачка идёт мимо очереди джоб: шапка узнаёт о ней отсюда, как о шаге «download».
    const progress = useStore.getState().progress;
    if (running && s.active && !progress.job && (progress.stage === "download" || !runningProgress(progress))) {
      const a = s.active;
      useStore.getState().setProgress("download", "", a.total > 0 ? Math.round((a.downloaded / a.total) * 100) : null);
    } else if (!running && prior?.active?.status === "downloading" && !progress.job && progress.stage === "download") {
      useStore.getState().setProgress("", "", null);
    }
    if (prior && s.queue && prior.queue) {
      const observed = new Set(prior.queue.items.map(job => JSON.stringify([job.id, job.attempt])));
      for (const job of s.queue.items) {
        const key = JSON.stringify([job.id, job.attempt]);
        if (observed.has(key) && !delivered.current.has(key) && job.status !== "queued" && job.status !== "downloading" &&
            prior.queue.items.some(old => old.id === job.id && old.attempt === job.attempt && (old.status === "queued" || old.status === "downloading"))) {
          delivered.current.add(key);
          refreshEngines();
          settled.current?.(job, s);
        }
      }
    } else if (prior?.active?.status === "downloading" && s.active?.id === prior.active.id && !running) {
      refreshEngines();
      settled.current?.(s.active, s);
    }
    return s;
  }, []);
  const fail = useCallback((e: unknown) => { setError(e instanceof Error ? e.message : String(e)); }, []);
  // Ошибка запроса и показывается (error), и отдаётся вызывающему.
  const refresh = useCallback(async (poll = false) => {
    const ticket = ++request.current;
    const order = ++statusOrder;
    try {
      const answer = poll && previous.current ? await api.setupStatus(previous.current) : await api.setupStatus();
      validateQueue(answer);
      if (!mounted.current || ticket < applied.current || order < lastStatusOrder ||
          (answer.queue && lastStatus?.queue && answer.queue.revision < lastStatus.queue.revision) ||
          (answer.queue && previous.current?.queue && answer.queue.revision < previous.current.queue.revision)) {
        throw new Error("obsolete setup status");
      }
      applied.current = ticket;
      lastStatusOrder = order;
      return apply(answer);
    } catch (e) {
      if (mounted.current && ticket >= applied.current && order >= lastStatusOrder &&
          !(e instanceof Error && e.message === "obsolete setup status")) {
        applied.current = ticket;
        fail(e);
      }
      throw e;
    }
  }, [apply, fail]);

  // The catalogue revision is read once when the section opens; a failure is shown, not retried in a loop.
  const loadCatalogue = useCallback((notice: CatalogueError | null = null) => {
    const ticket = ++catalogueOrder.current;
    return getCodedPolled<SetupCatalogue>("/setup/catalogue").then((state) => {
      if (ticket !== catalogueOrder.current) return;
      setCatalogue(state);
      setCatalogueErr(notice);
    }).catch((error: unknown) => {
      if (ticket === catalogueOrder.current) {
        setCatalogue(null);
        setCatalogueErr({ op: "load", message: updateCode(error) });
      }
    });
  }, []);
  useEffect(() => {
    void loadCatalogue();
    return () => { catalogueOrder.current++; };
  }, [loadCatalogue]);

  // A refresh or a rollback changes which component versions the downloads follow, so the setup status is
  // re-read right after — the update marks below light up at once.
  const runCatalogue = useCallback(async (op: CatalogueAction, body: object = {}) => {
    if (changing.current) return;
    changing.current = true;
    const ticket = ++catalogueOrder.current;
    setCatalogueBusy(op);
    setCatalogueErr(null);
    try {
      const state = await postCoded<SetupCatalogue>(`/setup/catalogue/${op}`, body);
      if (ticket !== catalogueOrder.current) return;
      setCatalogue(state);
      if (op !== "check") await refresh();
    } catch (error) {
      if (ticket !== catalogueOrder.current) return;
      const notice = { op, message: updateCode(error) };
      if (notice.message === "catalogue_changed") {
        await loadCatalogue(notice);
        await refresh().catch(fail);
      } else setCatalogueErr(notice);
    } finally {
      changing.current = false;
      setCatalogueBusy(null);
    }
  }, [refresh, loadCatalogue, fail]);
  const refreshCatalogue = useCallback(() => runCatalogue("refresh"), [runCatalogue]);
  const rollbackCatalogue = useCallback(() => runCatalogue("rollback"), [runCatalogue]);

  const downloading = status?.active?.status === "downloading";
  const polling = downloading || !!status?.queue?.items.some(job => job.status === "queued" || job.status === "downloading");
  useEffect(() => {
    mounted.current = true;
    const load = () => {
      if (pollingRequest.current) return;
      pollingRequest.current = true;
      void refresh(polling).then(
        () => { pollingRequest.current = false; },
        () => { pollingRequest.current = false; },
      );
    };
    load();
    const id = polling ? setInterval(load, 1000) : undefined;
    return () => { mounted.current = false; if (id !== undefined) clearInterval(id); };
  }, [polling, refresh]);

  const adopt = useCallback((s: SetupStatus) => {
    validateQueue(s);
    if (s.queue && lastStatus?.queue && s.queue.revision < lastStatus.queue.revision) return;
    if (s.queue && previous.current?.queue && s.queue.revision < previous.current.queue.revision) return;
    applied.current = ++request.current;
    lastStatusOrder = ++statusOrder;
    apply(s);
    // A component that was just removed or imported changes which engines are available.
    refreshEngines();
  }, [apply]);

  const settlePackage = useCallback(async (before: SetupStatus, result: SetupStatus | QueueJob) => {
    if ("components" in result) {
      if (previous.current === before && lastStatus === before &&
          (!before.queue || (result.queue && result.queue.revision >= before.queue.revision))) {
        adopt(result);
      } else {
        await refresh();
        refreshEngines();
      }
      return true;
    }
    // A poll may already have seen this attempt, even if a different job is now active.
    try {
      await refresh();
    } catch (error) {
      if (!(error instanceof Error && error.message === "obsolete setup status" && mounted.current)) throw error;
    }
    const job = previous.current?.queue?.items.find(item => item.id === result.id && item.attempt === result.attempt);
    if (!job) throw new Error("invalid_response");
    if (job.status === "queued" || job.status === "downloading" ||
        delivered.current.has(JSON.stringify([job.id, job.attempt]))) return false;
    refreshEngines();
    return true;
  }, [adopt, refresh]);

  return { status, error, refresh, adopt, downloading, catalogue, catalogueErr, catalogueBusy, refreshCatalogue, rollbackCatalogue, runCatalogue, loadCatalogue, settlePackage };
}
