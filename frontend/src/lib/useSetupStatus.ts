import { useCallback, useEffect, useRef, useState } from "react";
import { api, getCodedPolled, postCoded, type DownloadJob, type SetupStatus } from "./api";
import { refreshEngines } from "./engines";
import { useStore } from "../store";

let lastStatus: SetupStatus | null = null;

export function cachedStatus(): SetupStatus | null {
  return lastStatus;
}

export type SetupCatalogue = {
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

export type CatalogueError = { op: "load" | "refresh" | "rollback"; message: string };

// Статус «Первого запуска» с фоновой закачкой: пока закачка идёт, опрашиваем /setup/status раз в секунду
// (прогресс, скорость, ожидание сервера); onSettled — когда идущая закачка завершилась, встала на паузу или упала.
export function useSetupStatus(onSettled?: (job: DownloadJob, status: SetupStatus) => void, seed?: SetupStatus | null) {
  const [status, setStatus] = useState<SetupStatus | null>(() => seed ?? cachedStatus());
  const [error, setError] = useState<string | null>(null);
  const [catalogue, setCatalogue] = useState<SetupCatalogue | null>(null);
  const [catalogueErr, setCatalogueErr] = useState<CatalogueError | null>(null);
  const [catalogueBusy, setCatalogueBusy] = useState<"refresh" | "rollback" | null>(null);
  const wasRunning = useRef(false);
  const settled = useRef(onSettled);
  useEffect(() => { settled.current = onSettled; }, [onSettled]);

  const apply = useCallback((s: SetupStatus) => {
    setStatus(s);
    lastStatus = s;
    setError(null);
    const running = s.active?.status === "downloading";
    // Закачка идёт мимо очереди джоб: шапка узнаёт о ней отсюда, как о шаге «download».
    if (running && s.active) {
      const a = s.active;
      useStore.getState().setProgress("download", "", a.total > 0 ? Math.round((a.downloaded / a.total) * 100) : null);
    } else if (wasRunning.current) {
      useStore.getState().setProgress("", "", null);
    }
    // A finished download can make an engine available: pickers that are already open read the list again.
    if (wasRunning.current && !running && s.active) {
      refreshEngines();
      settled.current?.(s.active, s);
    }
    wasRunning.current = running;
    return s;
  }, []);
  const fail = useCallback((e: unknown) => { setError(e instanceof Error ? e.message : String(e)); }, []);
  // Ошибка запроса и показывается (error), и отдаётся вызывающему.
  const refresh = useCallback(() => api.setupStatus().then(apply, (e: unknown) => { fail(e); throw e; }), [apply, fail]);

  const loadCatalogue = useCallback(() => {
    getCodedPolled<SetupCatalogue>("/setup/catalogue").then(
      (c) => { setCatalogue(c); setCatalogueErr(null); },
      (e: unknown) => setCatalogueErr({ op: "load", message: e instanceof Error ? e.message : String(e) }),
    );
  }, []);
  useEffect(() => { loadCatalogue(); }, [loadCatalogue]);

  const runCatalogue = useCallback((op: "refresh" | "rollback") => {
    setCatalogueBusy(op);
    setCatalogueErr(null);
    return postCoded<SetupCatalogue>(`/setup/catalogue/${op}`, {})
      .then((c) => { setCatalogue(c); return refresh(); })
      .catch((e: unknown) => setCatalogueErr({ op, message: e instanceof Error ? e.message : String(e) }))
      .finally(() => setCatalogueBusy(null));
  }, [refresh]);
  const refreshCatalogue = useCallback(() => runCatalogue("refresh"), [runCatalogue]);
  const rollbackCatalogue = useCallback(() => runCatalogue("rollback"), [runCatalogue]);

  const downloading = status?.active?.status === "downloading";
  useEffect(() => {
    const load = () => { api.setupStatus().then(apply, fail); };
    load();
    if (!downloading) return;
    const id = setInterval(load, 1000);
    return () => clearInterval(id);
  }, [downloading, apply, fail]);

  // Статус пришёл из ответа другого маршрута (удаление/импорт) — принимаем его без перехода закачки.
  const adopt = useCallback((s: SetupStatus) => {
    setStatus(s);
    lastStatus = s;
    wasRunning.current = s.active?.status === "downloading";
    // A component that was just removed or imported changes which engines are available.
    refreshEngines();
  }, []);

  return { status, error, refresh, adopt, downloading, catalogue, catalogueErr, catalogueBusy, refreshCatalogue, rollbackCatalogue };
}
