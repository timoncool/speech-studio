import { ApiError, postCoded, type SetupStatus } from "./api";
import type { Release } from "./componentUpdates";

export type Fields = Record<string, boolean | number>;
export type ProfileSelection = { route_id: string; session: Fields; request: Fields };
export type Rule = { type: "boolean" } | { type: "integer"; enum?: number[]; minimum?: number; maximum?: number };
export type Scope = "session" | "request";
export type Target = {
  targetId: string; kind: string; backend: string; capability: string; state: string; reason: string | null;
  requiredBytes: number | null; availableBytes: number | null;
};
export type Package = Partial<ProfileSelection> & {
  unitId: string; release_id: string; variant: string; generation: string; installed: boolean; selected: boolean;
  busy: boolean; targetId?: string | null; revision?: string | null; downloadBytes: number;
  files: { fileId: string; bytes: number; missing: boolean }[];
  package: null | Pick<Release, "unitId" | "releaseId" | "variant" | "digest"> & { action: string; offline: boolean };
};
export type ModelRoute = {
  route_id: string; model: string; engine: string; mode: string; task: string; languages?: string[] | null;
  requested_backend: string | null; planned_backend: string | null; backend: string | null;
  requested_device: string | null; actual_device: string | null; running: boolean;
  release_id: string | null; generation: string | null; identity_reason: string | null;
  runningReleaseId?: string | null; runningReason?: string | null;
  requestedTargetId?: string | null; plannedTargetId?: string | null; runningTargetId?: string | null;
  targets?: Target[]; revision?: string | null; targetReason?: string;
  selectable: boolean; selection_reason: string | null; reason: string | null;
  profile_params: Record<Scope, Record<string, Rule>>; packages: Package[]; packageReason?: string;
};

const id = (value: unknown): value is string => typeof value === "string" && !!value.trim();
const size = (n: number) => Number.isSafeInteger(n) && n >= 0;
export function modelRoutes(status: SetupStatus) {
  const caps = (status as SetupStatus & { engine_capabilities?: { schema: number; routes: ModelRoute[] } }).engine_capabilities;
  if (caps?.schema !== 1 || !Array.isArray(caps.routes)) return null;
  const rows = caps.routes;
  if (rows.some(r => !r || ![r.route_id, r.model, r.task, r.engine, r.mode].every(id)
    || !Array.isArray(r.packages) || r.packages.some(p => !p || ![p.unitId, p.release_id, p.variant].every(id))
    || (r.languages != null && (!Array.isArray(r.languages) || !r.languages.every(id)))
    || (r.targets !== undefined && (!Array.isArray(r.targets) || r.targets.some(t => !t || !id(t.targetId)))))
    || new Set(rows.map(r => r.route_id)).size !== rows.length) return null;
  return rows;
}

export function targetProblem(r: ModelRoute) {
  if (r.targetReason) return r.targetReason;
  if (!r.targets) return r.requestedTargetId || r.plannedTargetId ? "target_missing" : null;
  const requested = r.targets.find(t => t.targetId === r.requestedTargetId);
  const card = r.targets.find(t => t.targetId === r.plannedTargetId);
  if (!card || !requested || !id(r.revision)) return "target_missing";
  if (new Set(r.targets.map(t => t.targetId)).size !== r.targets.length || card.kind === "auto"
    || (requested.kind !== "auto" && card !== requested)
    || (r.runningTargetId && r.runningTargetId !== card.targetId)) return "target_conflict";
  for (const t of [requested, card]) {
    if (t.backend !== r.planned_backend || !["ready", "missing"].includes(t.state)
      || (t.state === "ready" && t.reason)) return t.reason || "target_unavailable";
  }
  if (card.requiredBytes != null) {
    if (!size(card.requiredBytes) || card.availableBytes == null || !size(card.availableBytes)) return "memory_unknown";
    if (card.requiredBytes > card.availableBytes) return card.kind === "cpu" ? "insufficient_ram" : "insufficient_vram";
  }
  return null;
}

export function matchRelease(r: ModelRoute, p: Package, releases?: Release[]) {
  const row = releases?.find(x => x.releaseId === p.release_id && x.variant === p.variant && x.unitId === p.unitId);
  if (!row || p.route_id !== r.route_id || !id(p.generation) || (row.backend !== "any" && row.backend !== r.planned_backend)
    || (p.targetId ?? null) !== (r.plannedTargetId ?? null) || (p.revision ?? null) !== (r.revision ?? null)
    || r.packages.filter(x => x.release_id === p.release_id).length !== 1
    || !Array.isArray(p.files) || !p.files.length || p.files.some(f => !f || !id(f.fileId) || !size(f.bytes) || typeof f.missing !== "boolean")
    || new Set(p.files.map(f => f.fileId)).size !== p.files.length
    || p.files.reduce((sum, f) => sum + (f.missing ? f.bytes : 0), 0) !== p.downloadBytes
    || p.downloadBytes !== row.downloadBytes || p.installed !== (row.installedReleaseId === p.release_id)
    || (p.selected && row.selectedReleaseId !== p.release_id)
    || (p.session === undefined) !== (p.request === undefined)
    || [p.session, p.request].some(fields => fields !== undefined && (!fields || typeof fields !== "object" || Array.isArray(fields)))) return null;
  const plan = p.package;
  if (!p.installed && (!plan || plan.digest !== row.digest || plan.action !== "install" || plan.unitId !== row.unitId
    || plan.variant !== row.variant || plan.releaseId !== row.releaseId || plan.offline !== (p.downloadBytes === 0))) return null;
  if (p.installed && (p.downloadBytes !== 0 || plan != null)) return null;
  return row;
}

export function validRule(rule: Rule) {
  return rule?.type === "boolean" || (rule?.type === "integer" && (rule.enum !== undefined
    ? Array.isArray(rule.enum) && rule.enum.length > 0 && rule.enum.every(size)
    : rule.minimum !== undefined && size(rule.minimum) && rule.maximum !== undefined
      && Number.isInteger(rule.maximum) && rule.maximum >= rule.minimum));
}

export function validValue(rule: Rule, v: number | boolean) {
  if (!validRule(rule)) return false;
  if (rule.type === "boolean") return typeof v === "boolean";
  return typeof v === "number" && size(v) && (rule.enum ? rule.enum.includes(v) : v >= rule.minimum! && v <= rule.maximum!);
}

export function sameFields(a: Fields, b: Fields) {
  return !!b && Object.keys(a).length === Object.keys(b).length && Object.entries(a).every(([k, v]) => b[k] === v);
}

type Receipt = ProfileSelection & Pick<Package, "release_id" | "variant" | "generation" | "unitId" | "selected" | "targetId" | "revision">
  & { planId?: string; plannedTargetId?: string; reason?: string; restartRequired?: boolean };
export async function selectProfile(r: ModelRoute, p: Package, values: ProfileSelection, plan?: Receipt) {
  const planning = !!r.targets && !plan;
  const reply = await postCoded<Receipt>("/engine/select", {
    ...values, release_id: p.release_id,
    ...(planning ? { mode: "plan", targetId: r.requestedTargetId } : {}),
    ...(plan && { targetId: plan.targetId, revision: plan.revision, planId: plan.planId }),
  });
  if (reply?.reason) throw new ApiError(reply.reason, "");
  if (!reply || reply.route_id !== r.route_id || reply.release_id !== p.release_id || reply.unitId !== p.unitId
    || reply.generation !== p.generation || reply.variant !== p.variant
    || !sameFields(values.session, reply.session) || !sameFields(values.request, reply.request)
    || (r.targets && (reply.targetId !== r.requestedTargetId || reply.plannedTargetId !== r.plannedTargetId
      || !id(reply.planId) || reply.revision !== r.revision || (plan && reply.planId !== plan.planId)))
    || (!planning && reply.selected !== true)) throw new ApiError("selection_changed", "");
  return reply;
}
