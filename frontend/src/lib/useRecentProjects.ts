import { useCallback, useEffect, useRef, useState } from "react";
import { PROJECTS_CHANGED, useChanged } from "./mcpBridge";
import { errorText } from "./voices";

export function useRecentProjects<T extends { pid: string }>(read: (signal: AbortSignal) => Promise<T[]>) {
  const [projects, setProjects] = useState<T[] | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const mounted = useRef(false);
  const current = useRef<AbortController | null>(null);

  const load = useCallback(async () => {
    if (!mounted.current) return;
    current.current?.abort();
    const request = new AbortController();
    current.current = request;
    const { signal } = request;
    const timer = window.setTimeout(() => {
      request.abort(new DOMException("Project list request timed out after 45 seconds", "TimeoutError"));
    }, 45_000);
    setLoadError(null);
    try {
      // The list transport does not accept a signal, so cancel the wait independently.
      const next = await new Promise<T[]>((resolve, reject) => {
        signal.onabort = () => reject(signal.reason);
        read(signal).then(resolve, reject);
      });
      if (current.current === request) setProjects(next);
    } catch (error) {
      if (current.current === request) setLoadError(errorText(error));
    } finally {
      window.clearTimeout(timer);
      signal.onabort = null;
      if (current.current === request) current.current = null;
    }
  }, [read]);

  useEffect(() => {
    mounted.current = true;
    let disposed = false;
    // StrictMode disposes the probe effect before the first microtask.
    queueMicrotask(() => {
      if (!disposed && !current.current) void load();
    });
    return () => {
      disposed = true;
      mounted.current = false;
      current.current?.abort();
      current.current = null;
    };
  }, [load]);
  useChanged(PROJECTS_CHANGED, load);

  const removed = (pid: string) => {
    if (!mounted.current) return;
    setProjects((cards) => cards === null ? null : cards.filter((card) => card.pid !== pid));
    void load();
  };

  return { projects, loadError, load, removed };
}
