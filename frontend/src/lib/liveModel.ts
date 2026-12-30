import { api, postCoded, requestSetupDetails } from "./api";
import { modelRoutes, resolveProfile, targetProblem, type ModelRoute, type ProfileSelection } from "./modelRoutes";

export type LiveInput = "default" | "half_duplex";
type Settings = Partial<Record<"live" | "asr" | "turn", ProfileSelection>>;
export type LiveProfile = { input?: LiveInput; cleanup?: string; asr?: string; turn?: string; settings?: Settings };
type Handler = {
  engine: string; model: string; route_id: string | null; generation: string | null;
  backend: string; reason: string | null;
};
export type ActiveLive = {
  cleanup?: Handler | null; settings?: Settings;
  generation: number; lang: string; input: LiveInput; asr: Handler; label: string;
  input_id: "text" | "half_duplex"; turn_selection: "timer" | "smart_turn" | null;
  turn: "timer" | "smart_turn"; turn_route: Handler | null; reason: string | null;
};

export function liveBinding(routes: ModelRoute[], route: ModelRoute) {
  const pkg = route.packages.find(p => p.release_id === route.release_id);
  if (!pkg || (route.task !== "turn" && route.mode !== "streaming")
    || (pkg.targetId ?? null) !== (route.plannedTargetId ?? null)
    || (pkg.revision ?? null) !== (route.revision ?? null)) return null;
  return resolveProfile(routes, route, pkg, "live");
}

export function liveAvailable(route: ModelRoute & { live_reason?: string | null }, routes: ModelRoute[] = [route]) {
  if (route.live_reason || route.selection_reason || route.selectable === false) return false;
  if (route.profile_slug || route.profile_stage) return !!liveBinding(routes, route);
  if (route.engine !== "audio.cpp" || !route.planned_backend || targetProblem(route)
    || (route.reason && route.reason !== "not_running") || (!route.usable && route.reason !== "not_running")) return false;
  if (route.task === "turn") return route.model === "smart-turn";
  return route.task === "asr" && route.mode === "streaming"
    && ["gigaam-v4-live", "gigaam-multilingual-live"].includes(route.model);
}

export async function liveRoutes() {
  const release = requestSetupDetails();
  try {
    const rows = modelRoutes(await api.setupStatus());
    if (!rows || !rows.length) throw new Error("probe_failed");
    return rows.filter(r => r.task === "asr" || r.task === "turn" || r.task === "live");
  } finally {
    release();
  }
}

export function applyLive(profile: LiveProfile, options: { generation?: number; engine?: string; device?: string; lang?: string }) {
  return postCoded<{ live_profile: ActiveLive; turn?: { note: string | null } }>(
    "/speech/listen", { ...options, live_profile: profile },
  );
}
