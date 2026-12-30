import { ApiError } from "./api";
import type { NativeSession } from "./talk";
import { AMPHION, HARU, type NativeProfile } from "./talkPrefs";

type Operation = "start" | "open" | "next" | "playback" | "mute" | "stop";
export type DuplexInvoke = (operation: Operation, body: Record<string, unknown>) => Promise<unknown>;
let bridge: { invoke: DuplexInvoke; ready: () => boolean } | undefined;
let generation = 0;
let lastEpoch = 0;
const departures = new Set<() => void>();
const stops = new WeakMap<NativeSession, Promise<void>>();

export function bindDuplex(invoke: DuplexInvoke, ready: () => boolean, onDeparture: (fn: () => void) => void) {
  if (bridge || typeof invoke !== "function") throw new Error("Invalid duplex connection");
  bridge = { invoke, ready };
  onDeparture(() => {
    generation++;
    for (const cancel of departures) cancel();
  });
}

export function followDuplexDeparture(cancel: () => void) {
  departures.add(cancel);
  return () => departures.delete(cancel);
}

async function call(operation: Operation, body: Record<string, unknown>) {
  if (!bridge || (operation !== "stop" && !bridge.ready())) throw new ApiError("player_required", operation);
  let result: unknown;
  try {
    result = await bridge.invoke(operation, body);
  } catch (reason) {
    throw new ApiError(typeof reason === "string" ? reason : "invalid_response", operation);
  }
  if (!result || typeof result !== "object" || Array.isArray(result)) throw new ApiError("invalid_response", operation);
  return result as Record<string, unknown>;
}

function identity({ session_id, epoch }: NativeSession) {
  return { session_id, epoch };
}

function matches(session: NativeSession, result: Record<string, unknown>) {
  return result.session_id === session.session_id && result.epoch === session.epoch;
}

export function stopNative(session: NativeSession) {
  const pending = stops.get(session);
  if (pending) return pending;
  const stop = call("stop", identity(session)).then(result => {
    if (!matches(session, result) || result.stopped !== true) throw new ApiError("invalid_response", "stop");
  });
  stops.set(session, stop);
  return stop;
}

export async function startNative(profile: NativeProfile) {
  if (profile !== HARU && profile !== AMPHION) throw new ApiError("bad_live_profile", "start");
  const started = generation;
  const previous = lastEpoch;
  const result = await call("start", { profile });
  const { session_id, epoch } = result;
  if (typeof session_id !== "string" || !session_id.trim() || typeof epoch !== "number" ||
      !Number.isSafeInteger(epoch) || epoch <= previous || epoch === lastEpoch) throw new ApiError("invalid_response", "start");
  lastEpoch = Math.max(lastEpoch, epoch);
  const session = result as NativeSession;
  if (epoch < lastEpoch || started !== generation || result.profile !== profile || result.starting !== true ||
      result.input !== "pcm16" || result.output !== "pcm16" ||
      result.input_rate !== (profile === HARU ? 24000 : 16000) || result.output_rate !== (profile === HARU ? 24000 : 48000)) {
    await stopNative(session);
    throw new ApiError("invalid_response", "start");
  }
  return session;
}

export async function muteNative(session: NativeSession) {
  const result = await call("mute", { ...identity(session), toggle: true });
  if (!matches(session, result) || typeof result.muted !== "boolean") throw new ApiError("invalid_response", "mute");
  return { muted: result.muted };
}

export async function openNative(session: NativeSession) {
  const result = await call("open", { ...identity(session), profile: session.profile });
  if (result.ok !== true || Object.keys(result).length !== 1) throw new ApiError("invalid_response", "open");
}

export async function nextNative(session: NativeSession) {
  const event = await call("next", identity(session));
  if (event.session_id !== session.session_id || !Number.isSafeInteger(event.epoch) ||
      !Number.isSafeInteger(event.seq) || typeof event.kind !== "string") throw new ApiError("invalid_response", "next");
  return event as { session_id: string; epoch: number; seq: number; kind: string; reply_id: string;
    text?: string; sample_rate?: number; frame_index: number; samples?: number[]; reason_code: string; receipt_required?: boolean };
}

export async function reportNative(session: NativeSession, reply_id: string, played_frames: number, interrupted: boolean) {
  const result = await call("playback", { ...identity(session), reply_id, played_frames, interrupted });
  if (result.played_frames !== played_frames) throw new ApiError("invalid_response", "played_frames");
}
