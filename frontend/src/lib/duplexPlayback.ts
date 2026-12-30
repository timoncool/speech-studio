import { api, ApiError, BASE, postCoded, requestSetupDetails } from "./api";
import { aloudPlayback, type DuplexReply } from "./livePlayback";
import { modelRoutes, resolveProfile, targetProblem, type ModelRoute } from "./modelRoutes";
import type { NativeSession } from "./talk";
import { HARU } from "./talkPrefs";

type DuplexRoute = ModelRoute & {
  duplex?: { protocol: string; input_rate: number; output_rate: number; actions: string[] };
};

export async function haruSupport() {
  const release = requestSetupDetails();
  try {
    const routes = modelRoutes(await api.setupStatus());
    const row: DuplexRoute | undefined = routes?.find(r => r.model === HARU);
    if (!routes || !row) return { problem: "haru.contract" } as const;
    const pkg = row.packages.find(p => p.selected);
    if (!pkg?.installed || pkg.variant !== "q8_0" || pkg.unitId !== "haru" ||
        pkg.files?.length !== 1 || pkg.files[0]?.missing !== false) return { problem: "haru.install" } as const;
    const target = row.targets?.find(t => t.targetId === row.plannedTargetId);
    const reason = targetProblem(row);
    if (!target || !target.requiredBytes || reason?.match(/memory|ram/)) return { problem: "haru.memory" } as const;
    if (reason || target.state !== "ready" || row.runningTargetId !== target.targetId ||
        pkg.targetId !== target.targetId || pkg.revision !== row.revision || !row.running ||
        !row.backend || row.backend !== row.planned_backend) return { problem: "haru.backend" } as const;
    const binding = resolveProfile(routes, row, pkg, "duplex");
    const caps = row.duplex;
    if (!binding || row.profile_slug !== "haru" || row.engine !== "audio.cpp" || row.family !== "haru" ||
        !/^r1-[a-f0-9]{64}$/.test(row.route_id) || routes.filter(r => r.model === HARU).length !== 1 ||
        pkg.release_id !== "579922bb7e8135b6343edf9c66fc33747d59e7da" || pkg.busy || pkg.restartRequired ||
        row.restartRequired || row.pendingTargetId || row.packages.filter(p => p.selected).length !== 1 ||
        caps?.protocol !== "studio.duplex.v1" || caps.input_rate !== 24000 || caps.output_rate !== 24000 ||
        !Array.isArray(caps.actions) || caps.actions.length !== 3 ||
        !["played_frames", "interrupt_output", "resume_output"].every(action => caps.actions.includes(action)))
      return { problem: "haru.contract" } as const;
    return { binding, backend: row.backend, identity: JSON.stringify([row.route_id, row.generation, row.revision, target.targetId, row.backend]) };
  } finally {
    release();
  }
}

let lastEpoch = -1;

export function subscribeDuplex(session: NativeSession, confirmed: () => void, ended: (error?: unknown) => void) {
  const { session_id, epoch, profile, output_rate } = session;
  const player = aloudPlayback();
  if (!player || !session_id?.trim() || !Number.isSafeInteger(epoch) || epoch <= lastEpoch ||
      session.input !== "pcm16" || session.output !== "pcm16" || session.starting !== true ||
      session.input_rate !== (profile === HARU ? 24000 : 16000) || output_rate !== (profile === HARU ? 24000 : 48000))
    throw new ApiError("invalid_response", "duplex");
  const source = new EventSource(`${BASE}/speech/live?profile=${profile}&session_id=${encodeURIComponent(session_id)}&epoch=${epoch}`);
  lastEpoch = epoch;
  let current: DuplexReply | undefined;
  let closed = false;
  let seq = 0;
  const seen = new Set<string>();
  const cuts = new Set<string>();
  const stream = player.openDuplex("session", session_id, epoch, async (reply, played_frames, interrupted) => {
    if (closed || epoch !== lastEpoch) return;
    if (interrupted) {
      if (profile !== HARU || !cuts.delete(reply.reply_id)) return;
    } else if (reply !== current) return;
    try {
      const result = await postCoded<{ played_frames: number }>("/speech/listen/playback",
        { session_id, epoch, reply_id: reply.reply_id, played_frames, interrupted });
      if (result.played_frames !== played_frames) throw new ApiError("invalid_response", "played_frames");
    } catch (error) {
      // A rejected in-flight progress report must not poison the cut queued behind it.
      if (profile !== HARU || interrupted || (!closed && epoch === lastEpoch && reply === current)) throw error;
      console.warn("Late Haru playback response:", error);
    }
  }, output_rate);
  const close = () => {
    closed = true;
    source.close();
    stream.stop();
  };
  source.onopen = () => {
    if (!closed) confirmed();
  };
  source.onerror = () => {
    if (closed) return;
    close();
    ended(new ApiError("invalid_response", "duplex"));
  };
  source.onmessage = message => {
    if (closed) return;
    try {
      const event = JSON.parse(message.data);
      if (event.session_id !== session_id || event.epoch !== epoch || event.seq <= seq) return;
      if (!Number.isSafeInteger(event.seq)) throw new ApiError("invalid_response", "seq");
      seq = event.seq;
      const { reply_id } = event;
      if (event.kind === "session_end") { close(); ended(); return; }
      if (event.kind === "error") throw new ApiError(event.reason_code, "duplex");
      if (event.kind === "reply_start") {
        if (typeof reply_id !== "string" || !reply_id.trim() || seen.has(reply_id)) return;
        seen.add(reply_id);
        current = { session_id, epoch, reply_id, attempt: seq };
        stream.start(current);
      } else if (current && reply_id === current.reply_id) {
        if (event.kind === "pcm") {
          if (event.sample_rate !== output_rate || !Number.isSafeInteger(event.frame_index) || event.frame_index < 0 ||
              !Array.isArray(event.samples) || !event.samples.every((n: number) => Number.isInteger(n) && n >= -32768 && n <= 32767))
            throw new ApiError("invalid_response", "pcm");
          stream.pcm(current, event.frame_index, Int16Array.from(event.samples));
        } else if (event.kind === "yield") {
          if (profile === HARU && event.receipt_required !== true) throw new ApiError("invalid_response", "receipt_required");
          if (event.receipt_required === true) cuts.add(reply_id);
          stream.yield(current);
          current = undefined;
        } else if (event.kind === "reply_end") {
          stream.end(current);
          current = undefined;
        }
      }
    } catch (error) {
      close();
      ended(error);
    }
  };
  return close;
}
