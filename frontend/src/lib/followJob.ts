import i18n from "./i18n";
import { api, JobCancelledError, type JobKind, type JobSnapshot } from "./api";
import { useStore } from "../store";
import { playSfx } from "./sfx";

// The editor, the bridge and a reopened project can all meet the same server job.
const following = new Map<string, Promise<unknown>>();

export function followJob(jobId: string, kind: JobKind, snapshot?: JobSnapshot): Promise<unknown> {
  const running = following.get(jobId);
  if (running) return running;
  const result = watch(jobId, kind, snapshot).finally(() => following.delete(jobId));
  following.set(jobId, result);
  return result;
}

/** Follows a job of the queue: its progress in the status bar, its end in the activity log; resolves with its result. */
async function watch(jobId: string, kind: JobKind, snapshot?: JobSnapshot): Promise<unknown> {
  const label = i18n.t(`jobs.kind.${kind}`);
  const store = useStore.getState();
  const publishQueued = () => {
    const current = useStore.getState();
    if (!current.progress.stage || current.progress.stage === "done" || current.progress.stage === "error") {
      current.setProgress(kind, "", null, jobId);
    }
  };
  const finish = (stage: "done" | "error", message: string) => {
    const current = useStore.getState();
    if (current.progress.jobId === jobId) current.setProgress(stage, message, null);
    else current.pushActivity(message, stage);
  };
  if (snapshot?.status === "running") {
    store.setProgress(snapshot.stage || kind, snapshot.msg || "", snapshot.pct ?? null, jobId,
      snapshot.stage === "speech_synth" ? snapshot.started_at ?? undefined : undefined);
  } else publishQueued();
  try {
    const result = await api.watchJob(jobId, (e) => {
      if (e.stage === "speech_block_done") return;
      if (e.type === "queued") publishQueued();
      else if (e.type === "progress" || e.type === "running") useStore.getState().setProgress(e.stage || kind, e.msg || "", e.pct ?? null, jobId);
    });
    finish("done", i18n.t("bridge.jobDone", { kind: label }));
    playSfx("success");
    return result;
  } catch (e) {
    if (e instanceof JobCancelledError) {
      finish("done", i18n.t("jobs.cancelledKind", { kind: label }));
      throw e;
    }
    const text = e instanceof Error ? e.message : String(e);
    finish("error", i18n.t("bridge.jobFailed", { kind: label, error: text }));
    playSfx("error");
    throw e;
  }
}
