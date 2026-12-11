import { useState } from "react";
import { api, JobCancelledError, type JobKind } from "../../lib/api";
import { followJob } from "../../lib/followJob";
import { errorText } from "../../lib/voices";

export function useDirectorJob() {
  const [job, setJob] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const run = async <T,>(start: () => Promise<{ job_id: string }>, kind: JobKind, done: (result: T) => void | Promise<void>) => {
    setBusy(true);
    setError("");
    try {
      const { job_id } = await start();
      setJob(job_id);
      await done(await followJob(job_id, kind) as T);
    } catch (e) {
      if (!(e instanceof JobCancelledError)) setError(errorText(e));
    } finally {
      setJob(null);
      setBusy(false);
    }
  };
  const cancel = () => { if (job) void api.cancelJob(job).catch(e => setError(errorText(e))); };
  return { busy, job, error, setError, run, cancel };
}
