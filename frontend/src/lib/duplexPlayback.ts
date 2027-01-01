import { api, ApiError, requestSetupDetails } from "./api";
import { nextNative, openNative, reportNative } from "./nativeDuplex";
import { aloudPlayback, type DuplexReply } from "./livePlayback";
import { modelRoutes, profileRegistry, resolveProfile, targetProblem, type ModelRoute } from "./modelRoutes";
import type { NativeSession } from "./talk";


type DuplexRoute = ModelRoute & {
  display_name?: string;
  duplex?: { protocol: string; input_rate: number; output_rate: number; actions: string[] };
};

function coldCandidate(item: Record<string, unknown>, profile?: string) {
  if (item.reason === "missing_release") return { problem: "haru.install" } as const;
  if (item.reason === "backend") return { problem: "haru.backend" } as const;
  const { model, route_id, release_id, planned_backend: backend, profile_slug } = item;
  const mod = typeof profile_slug === "string" ? profileRegistry(profile_slug) : null;
  if (!mod?.identity.stages.includes("duplex") || item.task !== "duplex" || item.mode !== "streaming" ||
      item.protocol !== "studio.duplex.v1" || item.state !== "installed" || item.engine !== "audio.cpp" ||
      typeof model !== "string" || !model || (profile && model !== profile) ||
      typeof route_id !== "string" || !/^r1-[a-f0-9]{64}$/.test(route_id) ||
      typeof release_id !== "string" || !release_id || typeof backend !== "string" || !backend)
    return { problem: "haru.contract" } as const;
  return { label: typeof item.display_name === "string" ? item.display_name : model, binding: { model, route_id, release_id, stage: "duplex" as const, Renderer: mod.Renderer,
    rules: { session: {}, request: {} } }, backend, identity: JSON.stringify([route_id, release_id, backend]) };
}

export async function duplexSupport(profile?: string) {
  const release = requestSetupDetails();
  try {
    const setup = await api.setupStatus();
    const routes = modelRoutes(setup);
    const cold = (setup as { duplex_candidate?: Record<string, unknown> }).duplex_candidate;
    if (cold && routes && !routes.some(r => r.task === "duplex")) return coldCandidate(cold, profile);
    const row: DuplexRoute | undefined = routes?.find(r => r.task === "duplex" && (!profile || profile === r.model));
    if (!routes || !row) return { problem: "haru.contract" } as const;
    const pkg = row.packages.find(p => p.selected);
    if (!pkg?.installed ||
        !pkg.files?.length || pkg.files.some(file => file.missing !== false)) return { problem: "haru.install" } as const;
    const target = row.targets?.find(t => t.targetId === row.plannedTargetId);
    const reason = targetProblem(row);
    if (!target || !target.requiredBytes || reason?.match(/memory|ram/)) return { problem: "haru.memory" } as const;
    if (reason || target.state !== "ready" || row.runningTargetId !== target.targetId ||
        pkg.targetId !== target.targetId || pkg.revision !== row.revision || !row.running ||
        !row.backend || row.backend !== row.planned_backend) return { problem: "haru.backend" } as const;
    const binding = resolveProfile(routes, row, pkg, "duplex");
    const caps = row.duplex;
    if (!binding || row.engine !== "audio.cpp" ||
        !/^r1-[a-f0-9]{64}$/.test(row.route_id) || routes.filter(r => r.task === "duplex" && r.model === row.model).length !== 1 ||
        binding.release_id !== pkg.release_id || pkg.busy || pkg.restartRequired ||
        row.restartRequired || row.pendingTargetId || row.packages.filter(p => p.selected).length !== 1 ||
        caps?.protocol !== "studio.duplex.v1" || caps.input_rate !== 24000 || caps.output_rate !== 24000 ||
        !Array.isArray(caps.actions) || caps.actions.length !== 3 ||
        !["played_frames", "interrupt_output", "resume_output"].every(action => caps.actions.includes(action)))
      return { problem: "haru.contract" } as const;
    return { label: row.display_name, binding, backend: row.backend, identity: JSON.stringify([row.route_id, pkg.release_id, row.generation, row.revision, target.targetId, row.backend]) };
  } finally {
    release();
  }
}

let lastEpoch = -1;

export function subscribeDuplex(session: NativeSession, confirmed: () => void, ended: (error?: unknown) => void,
  conversation?: (kind: "start" | "text" | "end", text?: string) => void) {
  const { session_id, epoch, output_rate } = session;
  const player = aloudPlayback();
  if (!player || epoch <= lastEpoch)
    throw new ApiError("invalid_response", "duplex");
  lastEpoch = epoch;
  let current: DuplexReply | undefined;
  const draining = new Map<string, DuplexReply>();
  let ending = false;
  let closed = false;
  let seq = 0;
  const seen = new Set<string>();
  const cuts = new Set<string>();
  const stream = player.openDuplex("session", session_id, epoch, async (reply, played_frames, interrupted) => {
    if (closed || epoch !== lastEpoch) return;
    if (interrupted) {
      if (!cuts.has(reply.reply_id)) return;
    } else if (reply !== current && draining.get(reply.reply_id) !== reply) return;
    try {
      await reportNative(session, reply.reply_id, played_frames, interrupted);
      if (interrupted) {
        cuts.delete(reply.reply_id);
        finish();
      }
    } catch (error) {
      // A rejected in-flight progress report must not poison the cut queued behind it.
      if (!closed && epoch === lastEpoch && (interrupted || reply === current || draining.get(reply.reply_id) === reply)) {
        close();
        ended(error);
        throw error;
      }
      console.warn("Late duplex playback response");
    }
  }, output_rate);
  const close = () => {
    if (closed) return;
    closed = true;
    stream.stop();
  };
  const finish = () => {
    if (!ending || closed || draining.size || cuts.size || epoch !== lastEpoch) return;
    close();
    ended();
  };
  const handle = (event: Awaited<ReturnType<typeof nextNative>>) => {
      if (event.session_id !== session_id || event.epoch !== epoch || event.seq <= seq) return;
      if (!Number.isSafeInteger(event.seq)) throw new ApiError("invalid_response", "seq");
      seq = event.seq;
      const { reply_id } = event;
      if (event.kind === "session_end") {
        ending = true;
        finish();
        return;
      }
      if (event.kind === "error") throw new ApiError(event.reason_code, "duplex");
      if (event.kind === "reply_start") {
        if (typeof reply_id !== "string" || !reply_id.trim() || seen.has(reply_id)) return;
        if (draining.has(reply_id)) return;
        if (draining.size >= 256) throw new ApiError("invalid_response", "playback_backpressure");
        if (seen.size >= 256) seen.delete(seen.values().next().value!);
        seen.add(reply_id);
        current = { session_id, epoch, reply_id, attempt: seq };
        stream.start(current);
        conversation?.("start");
      } else if (event.kind === "yield" && draining.has(reply_id)) {
        if (event.receipt_required !== true) throw new ApiError("invalid_response", "receipt_required");
        cuts.add(reply_id);
        stream.yield(draining.get(reply_id)!);
        draining.delete(reply_id);
        if (!current && !draining.size) conversation?.("end");
      } else if (current && reply_id === current.reply_id) {
        if (event.kind === "text") {
          if (typeof event.text !== "string") throw new ApiError("invalid_response", "text");
          if (event.text) conversation?.("text", event.text);
        } else if (event.kind === "pcm") {
          if (event.sample_rate !== output_rate || !Number.isSafeInteger(event.frame_index) || event.frame_index < 0 ||
              !Array.isArray(event.samples) || !event.samples.every((n: number) => Number.isInteger(n) && n >= -32768 && n <= 32767))
            throw new ApiError("invalid_response", "pcm");
          stream.pcm(current, event.frame_index, Int16Array.from(event.samples));
        } else if (event.kind === "yield") {
          if (event.receipt_required !== true) throw new ApiError("invalid_response", "receipt_required");
          cuts.add(reply_id);
          stream.yield(current);
          current = undefined;
          conversation?.("end");
        } else if (event.kind === "reply_end") {
          const reply = current;
          draining.set(reply_id, reply);
          current = undefined;
          stream.end(reply, () => {
            if (closed || epoch !== lastEpoch || !draining.delete(reply_id)) return;
            if (!current && !draining.size) conversation?.("end");
            finish();
          });
        }
      }
  };
  const pull = async () => {
    try {
      await openNative(session);
      if (closed || epoch !== lastEpoch) return;
      confirmed();
      while (!closed && !ending && epoch === lastEpoch) {
        const event = await nextNative(session);
        if (closed || epoch !== lastEpoch) return;
        handle(event);
      }
    } catch (error) {
      if (closed || epoch !== lastEpoch) return;
      close();
      ended(error);
    }
  };
  void pull();
  return close;
}
