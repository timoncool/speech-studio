import { ApiError, getCoded, getCodedPolled, postCoded, sendCoded } from "./api";
import type { SpeechParams, SpeechProfile } from "./speech";
import type { SampleRef } from "./performance/types";
import type { SavedRoleManners } from "./performance/roleStyles";
import { ROLE_CHANGED } from "./mcpBridge";
import type { NativeProfile } from "./talkPrefs";

export type NativeSession = {
  session_id: string; epoch: number; profile: NativeProfile; input_rate: number; output_rate: 24000 | 48000;
  input: string; output: string; starting: boolean; live: boolean; muted: boolean;
};

export type Played = { attempt: number; frames: number; status: "unknown" | "partial" | "complete" | "interrupted"; prefix: string };
export type SayPhrase = { id: string; text: string; state: "said" | "waiting" | "failed" | "interrupted"; first_ms: number | null; seconds: number | null; played?: Played };
/** The voice agents speak aloud with when they give none: chosen in Live's sound window. */
export type TalkVoice = {
  engine: string; voice: string | null; params: SpeechParams | null;
  manner?: LiveManner | null;
  mannerScope?: MannerScope;
  savedRoleManners?: SavedRoleManners;
  mannerReason?: "missing_contract" | "unavailable" | "missing_consent" | "stale_source";
};
export type ReadingRoute = {
  engine: string; default_engine: boolean; voice: string | null; model_profile: SpeechProfile | null;
};
export type MannerScope = {
  roleId: string; characterId: string; projectId: string; revision: number; windowId: string;
};
export type LiveManner = Pick<MannerScope, "roleId" | "characterId"> & {
  styleRev: string; mood: string | null; samples: Required<SampleRef>[];
};
export type HeardLine = { start: number; end: number; text: string };
export type LiveHeard = { running: boolean; lines: HeardLine[]; partial: { start: number; text: string } | null; error: string | null; muted: boolean;
  /** Why Smart Turn did not answer this conversation (its phrase ended by the pause). */
  turn_error?: string | null };

/** A role for a Live conversation: a ready idea of who the agent plays, a file in the studio's roles folder. */
export type LiveRole = {
  id: string;
  performance?: Pick<MannerScope, "projectId" | "characterId">;
  name: string;
  goal: string | null;
  opens: string | null;
  turns: number;
  difficulty: number;
  checks: string[];
  notes: string[];
};
/** A role as the folder lists it: one whose file cannot be read has only its `problem`. */
export type ListedRole = { id: string; name: string; goal?: string | null; problem?: string; last_review: { at: string; goal: string | null } | { problem: string } | null };
/** The role in play, with how many turns the agent took in it. */
export type PlayingRole = LiveRole & { turns_taken: number };
export type RoleReview = { role: string; problem: true } | {
  role: string;
  quotes: string[];
  fixes: string[];
  goal: string | null;
  comparison: Partial<Record<"words" | "wpm" | "fillers_per_100_words" | "pauses_500" | "pauses_1000" | "start_latency_median_ms",
    { before: number; now: number }>>;
};
export type LiveRoles = { folder: string; roles: ListedRole[]; playing: PlayingRole | null; review?: RoleReview | null };

export const retentionChoices = ["keep", "none", "day", "week", "month"] as const;
export type ArchivePolicy = { revision: string; retention: typeof retentionChoices[number] };
export type ArchiveCard = {
  pid: string; name: string; blocks: number;
  live: ArchivePolicy & { session: string; created_at: number; ended_at: number | null; expires_at: number | null; busy: boolean };
};
const archive = "/speech/live/archive";

export async function acquireArchive(pid: string, kind: "reader" | "player", optional: boolean, onFailure: (error: unknown) => void) {
  const path = `${archive}/${encodeURIComponent(pid)}/lease`;
  let lease: string;
  try {
    ({ lease } = await postCoded<{ lease: string }>(path, { op: "acquire", kind }));
    if (!lease) throw new ApiError("invalid_response", "lease");
  } catch (error) {
    if (optional && error instanceof ApiError && error.code === "no_live_session") return null;
    throw error;
  }
  const update = async (op: "renew" | "release") => {
    const result = await postCoded<{ ok: true }>(path, { op, lease });
    if (result.ok !== true) throw new ApiError("invalid_response", op);
  };
  let releasing: Promise<void> | undefined;
  let renewing: Promise<void> | undefined;
  const timer = window.setInterval(() => {
    if (renewing) return;
    renewing = update("renew").catch(onFailure).finally(() => { renewing = undefined; });
  }, 5000);
  const release = () => {
    window.clearInterval(timer);
    releasing ??= Promise.resolve(renewing).then(() => update("release"));
    return releasing;
  };
  release.played = async (block: string, attempt: number, from: number, to: number, end: "progress" | "finished" | "interrupted") => {
    if (releasing) throw new ApiError("invalid_response", "lease released");
    const result = await postCoded<{ ok: true; played: Played }>(path, { op: "played", lease, block, attempt, from, to, end });
    const played = result.played;
    if (result.ok !== true || !played || played.attempt !== attempt || !Number.isSafeInteger(played.frames) || played.frames < 0 ||
      !["unknown", "partial", "complete", "interrupted"].includes(played.status) || typeof played.prefix !== "string") {
      throw new ApiError("invalid_response", "played");
    }
    return played;
  };
  return release;
}

/** The spoken conversation: the microphone heard live, and what an agent says aloud through the studio. */
export const talkApi = {
  archive: async (signal?: AbortSignal) => (await getCoded<{ projects: ArchiveCard[] }>("/projects?scope=live", signal)).projects,
  policy: () => getCoded<ArchivePolicy>(`${archive}/policy`),
  savePolicy: (policy: ArchivePolicy) => sendCoded<ArchivePolicy>("PUT", `${archive}/policy`, policy),
  promote: async (pid: string, revision: string) => {
    const result = await postCoded<{ pid: string; promoted: true }>(`${archive}/${encodeURIComponent(pid)}/promote`, { revision });
    if (result.pid !== pid || result.promoted !== true) throw new ApiError("invalid_response", "promote");
  },
  listenStart: (lang: string, device?: string, engine?: string, profile?: NativeProfile) =>
    postCoded<{ pid: string; turn?: { mode: string; downloading: boolean; note: string | null } } & Partial<NativeSession>>(
      "/speech/listen", profile ? { profile } : { lang, device, engine }),
  listenStop: (session?: NativeSession) => sendCoded<unknown>("DELETE", "/speech/listen" + (session
    ? `?session_id=${encodeURIComponent(session.session_id)}&epoch=${session.epoch}` : "")),
  toggleMute: (session?: NativeSession) => postCoded<{ muted: boolean }>("/speech/listen/mute",
    { toggle: true, session_id: session?.session_id, epoch: session?.epoch }),
  type: (text: string) => postCoded<{ ok: boolean }>("/speech/listen/text", { text }),
  heard: () => getCodedPolled<LiveHeard>("/listen/record/live"),
  level: () => getCodedPolled<{ level: number }>("/record/level"),
  voice: () => getCoded<TalkVoice>("/speech/say/voice"),
  setVoice: (v: TalkVoice) => postCoded<TalkVoice>("/speech/say/voice", v),
  startReading: (reading: "markdown" | "literal", local_reading: ReadingRoute) =>
    postCoded<{ session: string; engine: string; voice: string | null; local_reading: true }>("/speech/say", { reading, local_reading }),
  readText: (session: string, text: string) => postCoded<unknown>(`/speech/say/${encodeURIComponent(session)}`, { text, end: true }),
  stopReading: (session: string) => sendCoded<unknown>("DELETE", `/speech/say/${encodeURIComponent(session)}`),
  micTest: (device: string) => postCoded<{ testing: boolean }>("/record/test", { device }),
  micTestStop: () => postCoded<{ seconds: number; peak: number }>("/record/test/stop", {}),
  session: async (id: string) => {
    const release = await acquireArchive(id, "reader", true, (error) => console.error("[ERROR] session renew:", error));
    try {
      return await getCoded<{ session: string; open: boolean; phrases: SayPhrase[] }>(`/speech/say/${encodeURIComponent(id)}`);
    } finally {
      await release?.();
    }
  },
  silence: () => sendCoded<unknown>("DELETE", "/speech/say"),
  roles: (lang: string, review = false) => getCodedPolled<LiveRoles>(`/speech/roles?lang=${encodeURIComponent(lang)}${review ? "&review=current" : ""}`),
  setRole: async (id: string | null, lang: string) => {
    const result = await postCoded<{ playing: PlayingRole | null }>("/speech/role", { id, lang });
    window.dispatchEvent(new CustomEvent(ROLE_CHANGED, { detail: { changed: "role" } }));
    return result;
  },
};
