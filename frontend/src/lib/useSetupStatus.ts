import { useCallback, useEffect, useRef, useState } from "react";
import { api, type DownloadJob, type SetupStatus } from "./api";
import { refreshEngines } from "./engines";
import { useStore } from "../store";

// The last status this window saw (components, gpu and the active download): a reopened Models tab seeds from it,
// so a running download keeps its progress bar and Cancel instead of flashing a loader until the next poll.
let lastStatus: SetupStatus | null = null;

export function cachedStatus(): SetupStatus | null {
  return lastStatus;
}

// Статус «Первого запуска» с фоновой закачкой: пока закачка идёт, опрашиваем /setup/status раз в секунду
// (прогресс, скорость, ожидание сервера); onSettled — когда идущая закачка завершилась, встала на паузу или упала.
export function useSetupStatus(onSettled?: (job: DownloadJob, status: SetupStatus) => void, seed?: SetupStatus | null) {
  const [status, setStatus] = useState<SetupStatus | null>(() => seed ?? cachedStatus());
  const [error, setError] = useState<string | null>(null);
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

  return { status, error, refresh, adopt, downloading };
}
