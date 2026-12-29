import { api, ApiError, jobEvent, jobFailure, jobI18n as i18n, reconcileJobProgress, validJobSnapshot, JobCancelledError, JobStreamError,
  type JobCheckpoint, type JobEvent, type JobKind, type JobSnapshot } from "./api";
import { runningProgress, useStore } from "../store";
import { playSfx } from "./sfx";

type Options = {
  signal?: AbortSignal; snapshot?: JobSnapshot; pid?: string; agentLabel?: string;
  discoveryVersion?: number; recoverStream?: boolean;
  isCurrent?: () => boolean;
  onProgress?: (event: JobEvent) => void;
  onConnection?: (problem: JobStreamError | null) => void;
  retryBridge?: (shared: boolean) => { resume: () => void; cancel: () => void } | undefined;
};
type Group = {
  checkpoint: JobCheckpoint;
  followers: Set<Options>; leases: Map<AbortSignal, { release: () => void; notify: boolean; resume?: () => void }>;
  finished: boolean; restoring: boolean; phase: "unknown" | "queued" | "running"; label: string;
};
const following = new Map<string, Group>();
const recovering = new WeakSet<JobStreamError>();

function followedFailure(error?: string, kind?: JobKind) {
  if (kind !== "voice_transfer" || !error || error === "voice_source_changed") return jobFailure(error, kind);
  const detail = error === "transfer_model_missing" ? i18n.t("voices.transferMissingModel")
    : error === "transfer_gone" ? i18n.t("voices.transferExpired") : "";
  const failure = new ApiError(error, detail);
  if (detail) failure.message = detail;
  return failure;
}

export async function followJob(jobId: string, kind: JobKind | undefined, options: Options = {}): Promise<unknown> {
  const { signal, snapshot, pid, agentLabel } = options;
  if (signal?.aborted) throw new DOMException("aborted", "AbortError");
  const valid = snapshot?.id === jobId && (!pid || snapshot.pid === pid);
  if (valid && !validJobSnapshot(snapshot)) throw new ApiError("invalid_response", "job");
  const identified = typeof useStore.getState().recordTerminal === "function";
  // The POST response can arrive after the bridge has already observed the terminal.
  const terminal = useStore.getState().terminalJobs?.get(jobId);
  if (terminal) {
    if (terminal.status === "cancelled" && !agentLabel) throw new JobCancelledError();
    if (terminal.status === "error" && !agentLabel) throw followedFailure(terminal.error, terminal.kind ?? kind);
    return terminal.result;
  }
  const label = agentLabel ?? (kind ? i18n.t(`jobs.kind.${kind}`) : i18n.t("bridge.job.other"));
  const existing = following.get(jobId);
  const group: Group = existing ?? {
    checkpoint: { version: 0, firstPass: true, ...useStore.getState().bridgeOutages?.get(jobId) },
    followers: new Set(), leases: new Map(), finished: false, restoring: false,
    phase: useStore.getState().detachedProgress?.has(jobId) ? "running" : "unknown", label,
  };
  const member = { ...options };
  if (valid) group.checkpoint.interrupted = true;
  group.followers.add(member);
  if (signal) group.leases.get(signal)?.release();
  following.set(jobId, group);
  if (!agentLabel) group.label = label;
  const resumeBridge = () => {
    for (const lease of [...group.leases.values()]) lease.resume?.();
  };
  const leave = () => {
    group.followers.delete(member);
    if (!group.followers.size && !group.leases.size && following.get(jobId) === group) {
      following.delete(jobId);
      if (!group.finished) useStore.getState().detachJob?.(jobId);
    }
  };
  signal?.addEventListener("abort", leave, { once: true });
  function terminalOnly() {
    const owners = [...group.followers].filter(f => f.isCurrent);
    return owners.length > 0 && !owners.some(f => f.isCurrent?.());
  }
  function update(event: JobEvent, initial = false, ticket?: number, displayOnly = false) {
    if (event.type === "done" || event.type === "error" || event.type === "cancelled") {
      const start = event.started_at;
      if (start != null && Number.isSafeInteger(start) && start > 0 && start <= Date.now()) group.phase = "running";
      // Only an explicit terminal event rules out a late running snapshot. Transport rejection does not.
      useStore.getState().recordTerminal?.(jobId, event.type, event.result, event.error, event.kind ?? kind);
      return;
    }
    if (event.stage === "speech_block_done" || !["progress", "running", "queued"].includes(event.type)) return;
    const queued = event.type === "queued";
    if (!queued) group.phase = "running";
    else if (!initial && group.phase !== "running") group.phase = "queued";
    if (terminalOnly()) return;
    const { progress, detachedProgress, setProgress } = useStore.getState();
    if (!identified) {
      setProgress(event.stage || kind || group.label, event.msg || "", event.pct);
      return;
    }
    // Replayed phase determines recovery even when another job owns the display.
    if (displayOnly && progress.job?.id !== jobId && queued && progress.job?.phase === "queued") return;
    const prior = progress.job?.id === jobId && progress.job.phase === "running" ? progress : detachedProgress.get(jobId);
    const stage = event.stage || prior?.stage || kind || group.label;
    const ahead = queued && !event.msg && event.position != null && Number.isSafeInteger(event.position) && event.position >= 0
      ? i18n.t("jobs.queuedAhead", { n: event.position }) : "";
    setProgress(stage, event.msg || ahead, event.pct, {
      id: jobId, ticket, phase: queued ? "queued" : "running", start: queued ? event.created_at : event.started_at,
      placeholder: !queued && !event.stage && event.pct == null && (!prior || prior.job?.placeholder === true),
    }, group.restoring || displayOnly || !!ahead, displayOnly);
  }
  function finish(outcome: "success" | "cancelled" | "error", message: string, alreadyReported = false) {
    if (group.finished || signal?.aborted) return;
    group.finished = true;
    const notify = [...group.leases.values()].some(lease => lease.notify) || [...group.followers].some(f => !f.agentLabel);
    for (const lease of group.leases.values()) lease.release();
    const { progress, setProgress } = useStore.getState();
    const retired = terminalOnly();
    // A terminal replay can follow a missed running transition without carrying started_at.
    if (outcome === "success" && group.phase === "queued" && !group.checkpoint.interrupted &&
        !retired && identified && runningProgress(progress) && progress.job?.id !== jobId) return;
    const stage = outcome === "error" ? "error" : "done";
    if (identified) setProgress(stage, message, null, { id: jobId, phase: "terminal" }, alreadyReported);
    else setProgress(stage, message, null);
    if (outcome !== "cancelled" && notify) playSfx(outcome);
  }
  let streamFailure: Error | undefined;
  try {
    const { progress, detachedProgress } = useStore.getState();
    const resuming = progress?.job?.id === jobId && progress.job.phase === "running";
    if (identified && !existing && agentLabel && !resuming && !detachedProgress.has(jobId) && !useStore.getState().bridgeOutages.has(jobId)) {
      useStore.getState().pushActivity(i18n.t("bridge.jobStarted", { kind: label }), "agent", true);
    }
    if (valid && (snapshot.status === "done" || snapshot.status === "cancelled" || snapshot.status === "error")) {
      reconcileJobProgress(snapshot, options.discoveryVersion ?? 0);
      update(jobEvent(snapshot));
      if (snapshot.status === "cancelled") throw new JobCancelledError();
      if (snapshot.status === "error") throw followedFailure(snapshot.error, snapshot.kind ?? kind);
      finish("success", i18n.t("bridge.jobDone", { kind: group.label }));
      return snapshot.result;
    }
    if (!valid && !existing) {
      const saved = detachedProgress?.get(jobId);
      if (!identified || !runningProgress(progress)) update({ type: saved ? "running" : "queued" }, true);
    }
    // A joining listener alone receives synchronous replay. It can restore an idle
    // display, but only the leader publishes subsequent events shared by the group.
    let joining = true;
    const ordered = (e: JobEvent, ticket?: number, displayOnly?: boolean) => {
      if (signal?.aborted) return;
      if (e.type === "error" && (e.kind ?? kind) === "voice_transfer") {
        streamFailure = followedFailure(e.error, "voice_transfer");
      }
      if (e.type === "progress" && !signal?.aborted && !group.finished) options.onProgress?.(e);
      if (!joining && group.followers.values().next().value !== member) return;
      // Replaying the checkpoint on subscribe is not evidence that the service recovered.
      if (!joining && useStore.getState().bridgeOutages?.has(jobId)) useStore.getState().markBridgeOutage(jobId, null);
      update(e, false, ticket, joining || displayOnly);
    };
    const receive = Object.assign((event: JobEvent) => ordered(event), { ordered, checkpoint: group.checkpoint });
    // Synchronous discovery and stream replay restore the display, not a new journal action.
    group.restoring = !!existing || (valid && options.discoveryVersion !== undefined);
    const watching = options.onConnection ? api.watchJob(jobId, receive, signal, options.onConnection)
      : signal ? api.watchJob(jobId, receive, signal) : api.watchJob(jobId, receive);
    joining = false;
    group.restoring = valid && options.discoveryVersion !== undefined;
    if (valid) reconcileJobProgress(snapshot, options.discoveryVersion ?? 0);
    group.restoring = false;
    if (!agentLabel) resumeBridge();
    const result = await watching;
    finish("success", i18n.t("bridge.jobDone", { kind: group.label }));
    return result;
  } catch (reason) {
    const e = streamFailure ?? reason;
    if (e instanceof JobStreamError) {
      // Only observers with a pending retry retain ownership after the transport ends.
      const editorOwnsRecovery = [...group.leases.values()].some(lease => lease.notify) ||
        [...group.followers].some(f => f.recoverStream && f.signal && !f.signal.aborted);
      if (editorOwnsRecovery || [...group.followers].some(f => f.recoverStream && !f.signal?.aborted)) recovering.add(e);
      if (signal && !signal.aborted && !group.finished) {
        const bridgeOnly = group.phase !== "unknown" && group.followers.size === 1 && !recovering.has(e);
        const retry = identified && agentLabel && (bridgeOnly || editorOwnsRecovery) ? options.retryBridge?.(editorOwnsRecovery) : undefined;
        if (bridgeOnly && retry) {
          if (!useStore.getState().bridgeOutages.has(jobId)) useStore.getState().pushActivity(i18n.t("common.streamLost"), "error", true);
          useStore.getState().markBridgeOutage(jobId, group.checkpoint);
          recovering.add(e);
        }
        if (options.recoverStream || retry) {
          const release = () => {
            retry?.cancel();
            signal.removeEventListener("abort", release);
            group.leases.delete(signal);
            leave();
            // If the editor leaves before rediscovery, the bridge becomes the reconnect owner.
            if (!agentLabel && signal.aborted && !group.finished && !group.followers.size &&
                ![...group.leases.values()].some(lease => lease.notify)) resumeBridge();
          };
          group.leases.set(signal, { release, notify: !agentLabel, resume: retry?.resume });
          signal.addEventListener("abort", release, { once: true });
        }
      }
    }
    if (signal?.aborted || (e instanceof JobStreamError && recovering.has(e))) {
      if (agentLabel) return;
      throw e;
    }
    if (e instanceof JobCancelledError) {
      finish("cancelled", i18n.t("jobs.cancelledKind", { kind: group.label }));
    } else {
      const text = e instanceof JobStreamError ? i18n.t("common.streamLost") : e instanceof Error ? e.message : String(e);
      const bridgeLoss = identified && e instanceof JobStreamError && !!agentLabel;
      const reported = bridgeLoss && useStore.getState().bridgeOutages.has(jobId);
      if (bridgeLoss && !group.finished) {
        useStore.getState().markBridgeOutage(jobId, group.checkpoint);
        // Exhaustion ends the transport, not the job. Leave its clock detached for the next notice.
        if (group.checkpoint.replay && group.followers.size === 1) {
          if (!reported) useStore.getState().pushActivity(i18n.t("common.streamLost"), "error", true);
          return;
        }
      }
      finish("error", i18n.t("bridge.jobFailed", { kind: group.label, error: text }), reported);
    }
    if (!agentLabel) throw e;
  } finally {
    signal?.removeEventListener("abort", leave);
    leave();
  }
}
