import { useCallback, useEffect, useRef, useState } from "react";
import { ApiError, type DownloadJob, type SetupStatus } from "./api";
import { useSetupStatus } from "./useSetupStatus";

/** A start the studio refused with `asr_downloading` runs again once the background download of what it lacks is
 * done; `waiting` is the studio's word about it meanwhile, the header shows the download's progress. */
export function useAfterDownload(onError: (e: string) => void) {
  const again = useRef<(() => void) | null>(null);
  const failed = useRef(onError);
  const expected = useRef<{ ids: string[]; detail: string; id?: string; attempt?: number } | null>(null);
  useEffect(() => { failed.current = onError; }, [onError]);
  useEffect(() => () => { again.current = null; expected.current = null; }, []);
  const [waiting, setWaiting] = useState<string | null>(null);
  const settle = useCallback((job: DownloadJob | null, status?: SetupStatus) => {
    const go = again.current;
    if (!go) return;
    const target = expected.current;
    if (status?.queue) {
      if (!target || !job || !target.id || job.id !== target.id || !("attempt" in job) || job.attempt !== target.attempt) return;
    } else if (target?.ids.length && (!job || !target.ids.every(id => job.ids.includes(id)))) {
      again.current = null;
      expected.current = null;
      setWaiting(null);
      failed.current(target.detail);
      return;
    }
    again.current = null;
    expected.current = null;
    setWaiting(null);
    if (job?.status === "completed") go();
    else failed.current(job?.error || job?.status || "");
  }, []);
  const { refresh, status } = useSetupStatus(settle);
  const caught = useCallback((e: unknown, retry: () => void) => {
    if (!(e instanceof ApiError) || e.code !== "asr_downloading") return false;
    again.current = retry;
    const ids = Array.isArray(e.args.ids) && e.args.ids.every(id => typeof id === "string") ? e.args.ids as string[] : [];
    const target: { ids: string[]; detail: string; id?: string; attempt?: number } = { ids, detail: e.detail };
    const live = status?.queue?.items.filter(job => (job.status === "queued" || job.status === "downloading") &&
      ids.length > 0 && ids.every(id => job.ids.includes(id)));
    if (live?.length === 1) {
      target.id = live[0].id;
      target.attempt = live[0].attempt;
    }
    expected.current = target;
    setWaiting(e.detail);
    refresh().then((s) => {
      if (expected.current !== target || !again.current) return;
      if (!s.queue) {
        if (s.active?.status !== "downloading") settle(s.active);
        return;
      }
      if (target.id) {
        const observed = s.queue.items.find(job => job.id === target.id && job.attempt === target.attempt);
        if (observed && observed.status !== "downloading" && observed.status !== "queued") settle(observed, s);
        return;
      }
      const matches = s.queue.items.filter(job => (job.status === "queued" || job.status === "downloading") &&
        target.ids.length > 0 && target.ids.every(id => job.ids.includes(id)));
      if (matches.length !== 1) {
        again.current = null;
        expected.current = null;
        setWaiting(null);
        failed.current(target.detail);
        return;
      }
      const job = matches[0];
      target.id = job.id;
      target.attempt = job.attempt;
    }, (problem: unknown) => {
      if (expected.current !== target || !again.current) return;
      again.current = null;
      expected.current = null;
      setWaiting(null);
      failed.current(problem instanceof Error ? problem.message : String(problem));
    });
    return true;
  }, [refresh, settle, status]);
  return { waiting, caught };
}
