import { ApiError, postCoded, type SetupStatus } from "./api";
import type { Release } from "./componentUpdates";
import type { FunctionComponent } from "react";
import tinyAsrLanguages from "./tinyAsrPackLanguages.json";

export type Fields = Record<string, boolean | number | string | string[]>;
export type ProfileSelection = { route_id: string; session: Fields; request: Fields };
export type Rule = { type: "array"; items: { type: "string" } } | { type: "boolean" } | { type: "string"; enum: string[]; text?: boolean }
  | { type: "integer" | "number"; enum?: number[]; minimum?: number; maximum?: number };
export type Scope = "session" | "request";
export type Target = {
  displayName?: string | null; slot?: number | null;
  targetId: string; kind: string; backend: string; capability: string; state: string; reason: string | null;
  requiredBytes: number | null; availableBytes: number | null; build?: string;
};
export type Package = Partial<ProfileSelection> & {
  protocol?: string; abi?: string;
  unitSelected?: boolean;
  unitId: string; release_id: string; variant: string; generation: string; installed: boolean; selected: boolean;
  busy: boolean; targetId?: string | null; revision?: string | null; downloadBytes: number; restartRequired?: boolean;
  files: { fileId: string; role?: string; bytes: number; missing: boolean }[];
  package: null | Pick<Release, "unitId" | "releaseId" | "variant" | "digest"> & { action: string; offline: boolean };
};
export type ModelRoute = {
  analysisProfile?: boolean; canActivate?: boolean; acppOnDemand?: boolean; protocol?: string;
  abi?: string | null;
  family?: string;
  live_stage?: string | null; live_reason?: string | null;
  profile_slug?: string; profile_stage?: ProfileStage; usable?: boolean; schema?: number;
  route_id: string; model: string; engine: string; mode: string; task: string; languages?: string[] | null;
  requested_backend: string | null; planned_backend: string | null; backend: string | null;
  requested_device: string | null; actual_device: string | null; running: boolean;
  release_id: string | null; generation: string | null; identity_reason: string | null;
  runningReleaseId?: string | null; runningReason?: string | null;
  requestedTargetId?: string | null; plannedTargetId?: string | null; runningTargetId?: string | null;
  pendingTargetId?: string | null; previousTargetId?: string | null; confirmedTargetId?: string | null;
  restartRequired?: boolean;
  targets?: Target[]; revision?: string | null; targetReason?: string;
  selectable: boolean; selection_reason: string | null; reason: string | null;
  profile_params: Record<Scope, Record<string, Rule>>; packages: Package[]; packageReason?: string;
};

const id = (value: unknown): value is string => typeof value === "string" && !!value.trim();
const size = (n: number) => Number.isSafeInteger(n) && n >= 0;

const stages = ["tts", "asr", "live", "ops", "vc", "duplex"] as const;
export type ProfileStage = typeof stages[number];
export const parameters = {
  vocabulary: "tcppVocabulary.title", "parakeet.lookahead_ms": "unified.lookahead",
  latency_profile: "nemoDiar.latency", pre_encode_block_frames: "nemoDiar.block",
  graph_arena_mb: "nemoDiar.graph", weight_context_mb: "nemoDiar.weight", speaker_threshold: "nemoDiar.threshold",
  audio_chunk_overlap_sec: "deformer.overlap",
  voice_cache_slots: "zonosSmall.cache", instruction: "zonosSmall.instruction",
  reference_text: "zonosSmall.reference", pauses: "zonosSmall.pauses", headroom_db: "zonosSmall.headroom",
  speaker_labels: "zonosSmall.labels", target_language: "zonosSmall.target", language: "zonosSmall.language",
  voice_id: "neuTts.voice", text_chunk_mode: "neuTts.mode", text_chunk_size: "neuTts.size",
  duration_sec: "deltaDrama.duration", postprocess_output: "deltaDrama.postprocess",
  incremental_streaming: "modelSettings.incremental", stream_chunk_frames: "modelSettings.frames",
  seed: "modelSettings.seed", "gigaam_asr.future_context_ms": "modelSettings.context",
  return_timestamps: "modelSettings.timestamps",
  audio_chunk_mode: "gigaProfile.chunk", audio_chunk_duration_sec: "gigaProfile.duration",
  endpoint_silence_ms: "gigaProfile.silence",
  exit_layer: "modelReuse.layer", lookahead_frames: "modelReuse.frames",
  trim_tail_noise: "modelIndexTail.trim",
} as const;
type Parameter = keyof typeof parameters;
export type ProfileProps = Readonly<{
  model?: string;
  unavailableModel?: string;
  route_id: string; release_id: string; stage: ProfileStage; allowed: boolean;
  session: Readonly<Partial<Record<Parameter, Fields[string]>>>;
  request: Readonly<Partial<Record<Parameter, Fields[string]>>>;
  rules: Readonly<Record<Scope, Readonly<Partial<Record<Parameter, Rule>>>>>;
  onChange: (scope: Scope, key: Parameter, value: Fields[string] | undefined) => boolean;
}>;
export type ProfileModule = {
  readonly identity: Readonly<{ slug: string; stages: readonly ProfileStage[] }>;
  readonly Renderer: FunctionComponent<ProfileProps>;
};

export function buildProfileRegistry(files: Record<string, ProfileModule>) {
  const registry = new Map<string, ProfileModule>();
  for (const [path, mod] of Object.entries(files)) {
    const slug = /^\.\.\/components\/profiles\/([a-z][a-z0-9_]*)\.tsx$/.exec(path)?.[1];
    const declared = mod?.identity?.stages;
    if (!slug || slug !== mod?.identity?.slug || registry.has(slug)
      || !Array.isArray(declared) || !declared.length || !declared.every(stage => stages.includes(stage))
      || new Set(declared).size !== declared.length || typeof mod.Renderer !== "function"
      || Object.keys(mod).some(key => key !== "identity" && key !== "Renderer")) {
      throw new Error(`invalid_profile_registration: ${path}`);
    }
    registry.set(slug, Object.freeze({
      identity: Object.freeze({ slug, stages: Object.freeze([...declared]) }), Renderer: mod.Renderer,
    }));
  }
  return (slug: string) => registry.get(slug);
}

export const profileRegistry = buildProfileRegistry(
  import.meta.glob<ProfileModule>("../components/profiles/*.tsx", { eager: true }),
);

function profileRules(route: ModelRoute, pkg: Package) {
  const rules: ModelRoute["profile_params"] = { session: {}, request: {} };
  const { profile_stage: stage, task, mode } = route;
  if (route.profile_slug === "zonos_small") {
    const keys = stage === "tts" ? ["instruction", "language", "reference_text"] : ["instruction", "target_language"];
    for (const key of keys) {
      const rule = route.profile_params.request[key];
      if (rule?.type === "string" && rule.text === true && (rule.enum === undefined || validRule(rule))) {
        rules.request[key] = { type: "string", text: true, enum: [] };
      }
    }
    include("request", "pauses", "boolean");
    if (stage === "tts") {
      const headroom = route.profile_params.request.headroom_db;
      if (headroom?.type === "number" && headroom.minimum === 0 && headroom.maximum === 24 && validRule(headroom)) {
        rules.request.headroom_db = headroom;
      }
      for (const [scope, key, min, max] of [
        ["session", "stream_chunk_frames", 1, 64],
        ["session", "voice_cache_slots", 0, 4294967295],
        ["request", "seed", 0, 4294967295],
      ] as const) {
        const rule = route.profile_params[scope][key];
        if (rule?.type === "integer" && rule.minimum === min && rule.maximum === max && rule.enum === undefined) {
          rules[scope][key] = rule;
        }
      }
    } else include("request", "speaker_labels", "boolean");
    return rules;
  }
  function include(scope: Scope, key: Parameter, type: Rule["type"]) {
    const rule = route.profile_params?.[scope]?.[key];
    if (rule?.type === "number" && (key === "duration_sec" || key === "audio_chunk_overlap_sec" || key === "speaker_threshold") !== (rule.minimum === 0)) return;
    if (key === "audio_chunk_duration_sec" && route.profile_slug !== "sidon"
      && rule?.type === "number" && rule.maximum === 120) return;
    if (rule?.type === "string" && key === "audio_chunk_mode" && !rule.enum?.every(choice => choice === "auto" || choice === "vad")) return;
    if (rule?.type === type && validRule(rule)) rules[scope][key] = rule;
  }
  if (route.profile_slug === "tcpp_unified" && stage === "live" && task === "asr" && mode === "streaming") {
    include("session", "parakeet.lookahead_ms", "integer");
  }
  if (route.profile_slug === "delta_nemo_diar" && stage === "asr" && task === "diar" && mode === "offline") {
    include("session", "latency_profile", "string");
    include("session", "graph_arena_mb", "integer");
    include("session", "pre_encode_block_frames", "integer");
    include("session", "weight_context_mb", "integer");
    include("request", "speaker_threshold", "number");
  }
  if (route.profile_slug === "tcpp_vocab" && task === "asr" && stage === "asr" && mode === "offline") {
    include("request", "vocabulary", "array");
  }
  if (route.profile_slug === "sidon" && stage === "ops") {
    include("request", "audio_chunk_duration_sec", "number");
    include("request", "audio_chunk_overlap_sec", "number");
  }
  if (route.profile_slug === "delta_drama" && stage === "tts" && task === "tts" && mode === "offline") {
    include("request", "duration_sec", "number");
    include("request", "postprocess_output", "boolean");
  }
  if (route.profile_slug === "index_tail" && stage === "tts" && task === "tts" && mode === "offline"
    && route.engine === "audio.cpp" && route.family === "index_tts2" && route.model === "index_tts2"
    && pkg.unitId === "index_tts2_q8_0" && pkg.variant === "q8_0"
    && !Object.hasOwn(route.profile_params.session, "trim_tail_noise")) {
    include("request", "trim_tail_noise", "boolean");
  }
  if (task === "tts" && stage === "tts" && mode === "streaming") {
    include("session", "incremental_streaming", "boolean");
    include("request", "stream_chunk_frames", "integer");
    include("request", "seed", "integer");
  }
  if (task === "asr" && stage === "live" && mode === "streaming") include("session", "gigaam_asr.future_context_ms", "integer");
  if (route.profile_slug === "reuse" && stage === "live" && task === "live" && mode === "streaming") {
    include("session", "exit_layer", "integer");
    include("session", "lookahead_frames", "integer");
  }
  if (task === "asr" && stage === "asr" && mode !== "streaming") include("request", "return_timestamps", "boolean");
  if (route.profile_slug === "delta_giga_asr") {
    if (stage === "live") include("request", "endpoint_silence_ms", "integer");
    if (stage === "asr") {
      include("request", "audio_chunk_mode", "string");
      include("request", "audio_chunk_duration_sec", "number");
    }
  }
  if (route.profile_slug === "deformer" && stage === "ops" && task === "sep" && mode === "offline") {
    include("request", "audio_chunk_overlap_sec", "number");
  }
  return rules;
}

export type ProfileBinding = Readonly<{
  model?: string;
  Renderer: ProfileModule["Renderer"]; stage: ProfileStage; route_id: string; release_id: string;
  rules: ModelRoute["profile_params"];
}>;

export function isVoxtream(route: ModelRoute) {
  return route.profile_slug === "voxtream" || route.family === "voxtream3" || route.model === "voxtream3";
}

function voxtreamNotice(route: ModelRoute, registry = profileRegistry) {
  if (route.profile_slug !== "voxtream" || route.profile_stage !== "tts" || route.task !== "tts"
    || route.mode !== "streaming" || route.engine !== "audio.cpp" || route.family !== "voxtream3"
    || route.model !== "voxtream3" || !/^r1-[a-f0-9]{64}$/.test(route.route_id)
    || route.selection_reason !== "missing_release" || route.selectable !== false
    || route.running || route.usable || route.release_id !== null || route.generation !== null
    || route.packages.length || route.requestedTargetId || route.plannedTargetId || route.runningTargetId
    || route.runningReleaseId || route.targets?.length) return null;
  const mod = registry("voxtream");
  if (!mod?.identity.stages.includes("tts") || mod.identity.slug !== "voxtream") return null;
  return { Renderer: mod.Renderer, stage: route.profile_stage, model: route.model };
}

function dramaNv(route: ModelRoute) {
  return route.profile_slug === "drama_nv" || route.model === "fish_drama3_ru_en_nvfp4";
}

function unavailableDramaNv(route: ModelRoute, registry: typeof profileRegistry) {
  const module = registry("drama_nv");
  if (module?.identity.slug !== "drama_nv" || !module.identity.stages.includes("tts")
    || route.profile_slug !== "drama_nv" || route.profile_stage !== "tts"
    || route.engine !== "audio.cpp" || route.family !== "fish_drama3" || route.model !== "fish_drama3_ru_en_nvfp4"
    || route.task !== "tts" || route.mode !== "offline" || !/^r1-[a-f0-9]{64}$/.test(route.route_id)
    || route.packages.length || route.release_id !== null || route.generation !== null || route.runningReleaseId !== null
    || route.running !== false || route.usable !== false || route.selectable !== false || route.backend !== null
    || route.reason !== "missing_release" || route.packageReason !== "missing_release"
    || route.selection_reason !== "missing_release" || route.runningReason !== "missing_release"
    || route.requestedTargetId || route.plannedTargetId || route.runningTargetId || targetProblem(route)) return null;
  return { Renderer: module.Renderer, stage: "tts" as const, model: route.model };
}

const neuEnums = {
  voice_id: ["amelia", "oscar", "jonas", "lucia", "camille", "wei", "lena", "felix", "carmen", "diego",
    "chloe", "louis", "giulia", "marco", "haruka", "kenji", "minji", "junho", "rafael", "beatriz", "mei", "hao"],
  language: ["en", "de", "es", "fr", "it", "ja", "ko", "pt", "zh"],
  text_chunk_mode: ["default", "tag_aware", "japanese", "endline"],
};

export type DraftBinding = Omit<ProfileBinding, "release_id"> & { release_id: null };

export function neuDraft(route: ModelRoute): DraftBinding | null {
  const mod = profileRegistry("neutts");
  if (!mod?.identity.stages.includes("tts") || route.profile_slug !== "neutts" || route.profile_stage !== "tts"
    || route.task !== "tts" || !["offline", "streaming"].includes(route.mode) || route.engine !== "audio.cpp"
    || route.model !== "neutts_mini_q8_0" || route.family !== "neutts_mini" || !/^r1-[a-f0-9]{64}$/.test(route.route_id)
    || route.selectable !== false || route.running !== false || route.usable !== false || route.packages.length
    || route.release_id !== null || route.generation !== null || route.runningReleaseId
    || route.selection_reason !== "missing_release" || route.requestedTargetId || route.plannedTargetId
    || route.runningTargetId || route.targets?.length || route.schema !== undefined && route.schema !== 1
    || !route.languages || route.languages.length !== neuEnums.language.length
    || !neuEnums.language.every(lang => route.languages?.includes(lang))) return null;
  const rules = route.profile_params;
  if (!rules?.request || !rules.session || Object.keys(rules.session).length !== 1
    || Object.keys(rules.request).length !== 5) return null;
  for (const [key, values] of Object.entries(neuEnums)) {
    const rule = rules.request[key];
    if (rule?.type !== "string" || !Array.isArray(rule.enum) || rule.enum.length !== values.length
      || !values.every(value => rule.enum.includes(value))) return null;
  }
  for (const [rule, min, max] of [
    [rules.session.voice_cache_slots, 0, Number.MAX_SAFE_INTEGER],
    [rules.request.seed, 0, 4294967295], [rules.request.text_chunk_size, 32, 400],
  ] as const) {
    if (rule?.type !== "integer" || rule.enum || rule.minimum !== min || rule.maximum !== max) return null;
  }
  return { Renderer: mod.Renderer, stage: "tts", route_id: route.route_id, release_id: null, rules };
}

function thinker(route: ModelRoute, pkg: Package) {
  return route.profile_slug === "fish_thinker" || route.family === "fish_realtime"
    || route.model === "fish_realtime_q8_0" || pkg.unitId === "fish_realtime_q8_0";
}

function validThinkerField(key: string, value: Fields[string]) {
  switch (key) {
    case "system_prompt":
    case "instruct": return typeof value === "string" && !value.includes("\0");
    case "enable_thinking": return typeof value === "boolean";
    case "temperature":
    case "top_p": return typeof value === "number" && value >= 0 && value <= (key === "temperature" ? 2 : 1);
    case "max_tokens": return typeof value === "number" && size(value) && value >= 1 && value <= 2048;
    case "top_k": return typeof value === "number" && size(value);
    case "seed": return typeof value === "number" && size(value) && value <= 4294967295;
    default: return false;
  }
}

function fluid(route: ModelRoute) {
  return route.profile_slug === "fluid" || route.family === "fluid_speech"
    || route.model === "fluid_speech_pro_q8_0" || route.model === "fluid_speech_pro_clean_q8_0";
}

export function unavailableProfile(route: ModelRoute, registry = profileRegistry):
  { Renderer: ProfileModule["Renderer"]; stage: ProfileStage; model: string } | null {
  if (isVoxtream(route)) return voxtreamNotice(route, registry);
  if (dramaNv(route)) return unavailableDramaNv(route, registry);
  const stage = route.profile_stage;
  if (isGradium(route)) {
    if (stage !== "tts" || !gradiumCandidate(route)) return null;
    const mod = registry("gradium");
    return mod?.identity.slug === "gradium" && mod.identity.stages.includes(stage)
      ? { Renderer: mod.Renderer, stage, model: route.model } : null;
  }
  if (route.profile_slug !== "fluid" || route.engine !== "audio.cpp" || route.family !== "fluid_speech"
    || route.task !== "asr" || !/^r1-[a-f0-9]{64}$/.test(route.route_id)
    || !(stage === "asr" && route.mode === "offline" || stage === "live" && route.mode === "streaming")
    || route.selectable !== false || route.running || route.usable || route.release_id !== null
    || route.generation !== null || route.packages.length || targetProblem(route)
    || !(route.selection_reason === "missing_release" || route.selection_reason === "missing_contract")) return null;
  const mod = registry("fluid");
  return mod?.identity.slug === "fluid" && mod.identity.stages.includes(stage)
    ? { Renderer: mod.Renderer, stage, model: route.model } : null;
}

export const cohereRelease = "0dc9c9307387635eb7731ae879671026c6994824";
export const smartTurnRelease = "73ce4162f6cce370dd533c6782b772135c1b2a8e";

export function resolveProfile(routes: ModelRoute[], route: ModelRoute, pkg: Package, stage: ProfileStage | undefined,
  registry = profileRegistry): ProfileBinding | null {
  if (fluid(route) || isGradium(route) || dramaNv(route)) return null;
  const { profile_slug: slug, task, mode } = route;
  const cohere = slug === "tcpp_cohere";
  if (cohere || slug === "tcpp_turn") {
    if (route.engine !== "audio.cpp" || route.abi !== "gguf" || mode !== "offline"
      || !/^r1-[a-f0-9]{64}$/.test(route.route_id) || pkg.unitId !== route.model
      || !pkg.selected || pkg.busy || pkg.restartRequired || route.restartRequired || route.runningReason
      || route.packages.filter(p => p.selected).length !== 1
      || (pkg.targetId ?? null) !== (route.plannedTargetId ?? null)
      || (pkg.revision ?? null) !== (route.revision ?? null)
      || [route.profile_params?.session, route.profile_params?.request, pkg.session, pkg.request].some(
        fields => fields !== undefined && (!fields || typeof fields !== "object" || Array.isArray(fields)
          || Object.keys(fields).length))) return null;
    if (cohere) {
      if (task !== "asr" || route.family !== "cohere_asr2"
        || !["cohere-transcribe-2.0", "cohere-transcribe-2.0-nano"].includes(route.model)
        || pkg.variant !== "q8_0" || pkg.release_id !== cohereRelease) return null;
    } else if (task !== "turn" || route.family !== "smart_turn" || route.model !== "smart-turn"
      || route.live_reason || pkg.variant !== "f32" || pkg.release_id !== smartTurnRelease) return null;
  }
  if (isVoxtream(route)) return null;
  if (slug === "neutts" || route.family === "neutts_mini" || pkg.unitId === "neutts_mini_q8_0") return null;
  const small = slug === "zonos_small";
  if (small) {
    if (route.targets) {
      const card = route.targets.find(target => target.targetId === route.plannedTargetId);
      if (!card || card.state !== "ready" || card.requiredBytes == null || card.requiredBytes <= 0) return null;
    }
    const bytes = pkg.variant === "q4_0" ? 35588743744 : pkg.variant === "q8_0" ? 65158586944 : null;
    const files = { backbone: bytes, refcomp: 510290176, wave_encoder: 436806688, decoder: 2199903264 };
    if (!bytes || route.engine !== "audio.cpp" || route.family !== "zonos3_small"
      || !/^r1-[a-f0-9]{64}$/.test(route.route_id) || !["cpu", "cuda"].includes(route.planned_backend ?? "")
      || route.packages.filter(p => p.selected).length !== 1
      || route.model !== `zonos3_small_${pkg.variant}` || pkg.unitId !== route.model
      || !(task === "tts" && mode === "streaming" || task === "asr" && mode === "offline")
      || !pkg.selected || pkg.busy || pkg.restartRequired || route.restartRequired || route.pendingTargetId
      || route.runningReleaseId !== pkg.release_id
      || (pkg.targetId ?? null) !== (route.plannedTargetId ?? null)
      || (route.runningTargetId ?? null) !== (route.plannedTargetId ?? null)
      || (pkg.revision ?? null) !== (route.revision ?? null)
      || !Array.isArray(pkg.files) || pkg.files.length !== 4 || Object.entries(files).some(([role, size]) =>
        !pkg.files.some(file => file?.role === role && file.bytes === size && file.missing === false))) return null;
  }
  if (slug === "delta_drama" && (task !== "tts" || mode !== "offline" || route.engine !== "audio.cpp"
    || route.family !== "fish_drama3" || route.model !== "fish_drama3" || !/^r1-[a-f0-9]{64}$/.test(route.route_id)
    || pkg.unitId !== "fish_drama3_q4_experts_q8_backbone" || pkg.variant !== "q4_k"
    || pkg.release_id !== "060acc8e5d9e5d16baf647c775dfe1a1438f5f35" || route.runningReleaseId !== pkg.release_id
    || !pkg.selected || pkg.busy || pkg.restartRequired || route.restartRequired
    || (pkg.targetId ?? null) !== (route.plannedTargetId ?? null)
    || (route.runningTargetId ?? null) !== (route.plannedTargetId ?? null)
    || (pkg.revision ?? null) !== (route.revision ?? null)
    || route.profile_params?.request?.postprocess_output?.type !== "boolean")) return null;
  if (slug === "index_tail" && (!pkg.selected || pkg.busy || pkg.restartRequired || route.restartRequired
    || route.pendingTargetId || route.runningReason || route.runningReleaseId !== pkg.release_id
    || route.packages.filter(p => p.selected).length !== 1
    || (pkg.targetId ?? null) !== (route.plannedTargetId ?? null)
    || (route.runningTargetId ?? null) !== (route.plannedTargetId ?? null)
    || (pkg.revision ?? null) !== (route.revision ?? null))) return null;
  // A self-consistent probe is not proof of a licensed Thinker release.
  if (thinker(route, pkg)) return null;
  const sidon = slug === "sidon";
  if (sidon) {
    const duration = route.profile_params?.request?.audio_chunk_duration_sec;
    const overlap = route.profile_params?.request?.audio_chunk_overlap_sec;
    if ((task !== "ops" && task !== "sep") || stage !== "ops" || mode !== "offline" || route.engine !== "audio.cpp"
      || route.family !== "dialogue_sidon2" || !/^r1-[a-f0-9]{64}$/.test(route.route_id)
      || !["f16", "q8_0"].includes(pkg.variant) || route.model !== `dialogue_sidon2_${pkg.variant}`
      || pkg.unitId !== route.model || pkg.busy || pkg.restartRequired || route.restartRequired
      || !Array.isArray(pkg.files) || pkg.files.length !== 1 || pkg.files[0]?.missing !== false
      || pkg.files[0].bytes !== (pkg.variant === "f16" ? 799487328 : 625021280)
      || pkg.release_id !== "b0cc520b36ebcf0434a97184224a670677379895" || route.runningReleaseId !== pkg.release_id
      || (pkg.targetId ?? null) !== (route.plannedTargetId ?? null)
      || (pkg.revision ?? null) !== (route.revision ?? null)
      || route.targets?.some(t => t.targetId === route.plannedTargetId && t.state !== "ready")
      || duration?.type !== "number" || duration.minimum !== 0.02 || duration.maximum !== 120 || duration.enum
      || overlap?.type !== "number" || overlap.minimum !== 0 || overlap.maximum !== 120 || overlap.enum
      || Object.keys(route.profile_params.request).length !== 2 || !route.profile_params.session
      || Object.keys(route.profile_params.session).length) return null;
  }
  const beat = slug === "beat";
  const instruments = slug === "deformer";
  if (instruments) {
    const overlap = route.profile_params?.request?.audio_chunk_overlap_sec;
    if (route.engine !== "audio.cpp" || route.family !== "deformer" || task !== "sep" || mode !== "offline"
      || !/^deformer_[ms]_f(16|32)$/.test(route.model) || !/^r1-[a-f0-9]{64}$/.test(route.route_id)
      || pkg.unitId !== route.model || !pkg.selected || pkg.busy !== false || pkg.restartRequired
      || route.packages.filter(p => p.selected).length !== 1 || route.restartRequired || route.runningReason
      || route.runningReleaseId !== pkg.release_id || (pkg.targetId ?? null) !== (route.plannedTargetId ?? null)
      || (route.runningTargetId ?? null) !== (route.plannedTargetId ?? null)
      || (pkg.revision ?? null) !== (route.revision ?? null)
      || route.targets?.some(t => [route.requestedTargetId, route.plannedTargetId].includes(t.targetId) && t.state !== "ready")
      || overlap?.type !== "number" || overlap.minimum !== 0 || overlap.maximum !== 3.9 || !validRule(overlap)
      || !route.profile_params.session || Object.keys(route.profile_params.session).length
      || Object.keys(route.profile_params.request).length !== 1) return null;
  }
  const giga = slug === "delta_giga_asr";
  if (slug === "reuse") {
    const layer = route.profile_params?.session?.exit_layer;
    const frames = route.profile_params?.session?.lookahead_frames;
    if (task !== "live" || stage !== "live" || mode !== "streaming" || route.engine !== "audio.cpp"
      || route.live_stage !== "cleanup" || route.live_reason !== null || route.runningReason
      || route.family !== "realtime_reuse" || route.model !== "realtime_reuse_f32"
      || !/^r1-[a-f0-9]{64}$/.test(route.route_id)
      || pkg.unitId !== route.model || pkg.variant !== "f32" || !pkg.selected || pkg.busy
      || pkg.release_id !== "2619b5cc7dcbc0235915104a293d7b94b3b8a1fc"
      || !Array.isArray(pkg.files) || pkg.files.length !== 1 || pkg.files[0]?.bytes !== 54809024
      || !id(pkg.files[0].fileId) || pkg.files[0].missing !== false || pkg.restartRequired || route.restartRequired
      || pkg.downloadBytes !== 0 || pkg.package !== null
      || (pkg.targetId ?? null) !== (route.plannedTargetId ?? null)
      || (pkg.revision ?? null) !== (route.revision ?? null)
      || route.targets?.some(t => t.targetId === route.plannedTargetId && t.state !== "ready")
      || layer?.type !== "integer" || layer.minimum !== 3 || layer.maximum !== 12 || layer.enum
      || frames?.type !== "integer" || frames.minimum !== 0 || frames.maximum !== 2 || frames.enum
      || Object.keys(route.profile_params.session).length !== 2
      || !route.profile_params.request || Object.keys(route.profile_params.request).length) return null;
  }
  if (giga) {
    const base = mode === "streaming" ? route.model.replace(/-live$/, "") : route.model;
    const multi = base === "gigaam-multilingual";
    const context = route.profile_params?.session?.["gigaam_asr.future_context_ms"];
    const silence = route.profile_params?.request?.endpoint_silence_ms;
    if (task !== "asr" || route.family !== "gigaam_asr" || route.engine !== "audio.cpp"
      || !/^r1-[a-f0-9]{64}$/.test(route.route_id)
      || (mode === "streaming" && (context?.type !== "integer" || !Array.isArray(context.enum)
        || !context.enum.length || context.enum.some(ms => ![160, 320, 640].includes(ms))))
      || (silence && (silence.type !== "integer" || silence.minimum !== 0 || silence.maximum !== 10000 || silence.enum))
      || (!multi && base !== "gigaam-v4") || (mode === "streaming" && base === route.model)
      || pkg.unitId !== `asr-gguf-${base}` || pkg.variant !== (multi ? "q4_k_m" : "q6_k")
      || !Array.isArray(pkg.files) || pkg.files.length !== 1 || pkg.files[0]?.fileId !== `${pkg.unitId}-weights`
      || pkg.files[0].missing !== false || pkg.files[0].bytes !== (multi ? 465101952 : 198385536)
      || pkg.release_id !== (multi ? "900498822f139362454a97a487a9e9778ca57b01" : "442d9ac7b0e71f6db48ad8021600a51bf48509c8")
      || !pkg.selected || pkg.restartRequired || route.restartRequired
      || (pkg.targetId ?? null) !== (route.plannedTargetId ?? null)
      || (pkg.revision ?? null) !== (route.revision ?? null)) return null;
  }
  if (beat && (task !== "midi" || mode !== "offline" || route.engine !== "audio.cpp"
    || route.family !== "beat_this" || !/^r1-[a-f0-9]{64}$/.test(route.route_id)
    || !["final0", "small0"].includes(pkg.variant)
    || route.model !== `beat_this_${pkg.variant}` || pkg.unitId !== route.model
    || pkg.release_id !== "554dc10a5ddb4a3ae335687d659fb0b79fe6eca3"
    || (pkg.targetId ?? null) !== (route.plannedTargetId ?? null)
    || (pkg.revision ?? null) !== (route.revision ?? null))) return null;
  const listening = mode === "offline" && ["asr", "vad", "align", "diar", "paired"].includes(task);
  const tiny = slug === "tinyasr";
  if (tiny || route.engine === "tinyasr" || route.family === "tinyasr" || route.protocol === "tinyasr"
    || Object.hasOwn(tinyAsrLanguages, route.model) || Object.hasOwn(tinyAsrLanguages, pkg.unitId)) {
    if (!tiny || route.engine !== "tinyasr" || route.family !== "tinyasr" || task !== "asr"
      || route.protocol !== "tinyasr" || route.abi !== "gguf" || pkg.variant !== "q4_0"
      || (pkg.protocol !== undefined && pkg.protocol !== route.protocol)
      || (pkg.abi !== undefined && pkg.abi !== route.abi)
      || !Object.hasOwn(tinyAsrLanguages, route.model) || pkg.unitId !== route.model
      || !/^[a-f0-9]{40}$/.test(pkg.release_id) || !/^r1-[a-f0-9]{64}$/.test(route.route_id)
      || !(mode === "offline" && stage === "asr" || mode === "streaming" && stage === "live" && !route.live_reason)
      || !["cpu", "cuda", "metal", "vulkan"].includes(route.backend ?? "")
      || !pkg.selected || pkg.busy !== false || route.packages.filter(p => p.selected).length !== 1
      || pkg.restartRequired || route.restartRequired || route.pendingTargetId || route.runningReason
      || (!route.running && (route.runningReleaseId || route.runningTargetId))
      || (pkg.targetId ?? null) !== (route.plannedTargetId ?? null)
      || (pkg.revision ?? null) !== (route.revision ?? null)
      || route.targets?.some(t => [route.requestedTargetId, route.plannedTargetId].includes(t.targetId) && t.state !== "ready")
      || pkg.downloadBytes !== 0 || pkg.package !== null
      || !Array.isArray(pkg.files) || pkg.files.length !== 1 || pkg.files[0]?.fileId !== "weights"
      || pkg.files[0].role !== "weights" || pkg.files[0].missing !== false
      || !size(pkg.files[0].bytes) || pkg.files[0].bytes === 0
      || [pkg.session, pkg.request].some(
        fields => fields !== undefined && (!fields || typeof fields !== "object" || Array.isArray(fields)
          || Object.keys(fields).length))) return null;
  }
  const acppReady = tiny && route.acppOnDemand === true && route.running === false;
  const expected = beat || sidon || instruments ? "ops" : task === "clon" ? "tts" : listening ? "asr"
    : task === "turn" || (task === "asr" && mode === "streaming") ? "live" : task;
  if (!slug || !stage || route.profile_stage !== stage || expected !== stage
    || (stage === "asr" && (!listening || !pkg.selected || pkg.restartRequired || route.restartRequired
      || !id(pkg.variant) || (pkg.targetId ?? null) !== (route.plannedTargetId ?? null)
      || (pkg.revision ?? null) !== (route.revision ?? null)))
    || (stage === "duplex" && mode !== "streaming")
    || (route.schema !== undefined && route.schema !== 1)
    || [route.profile_params?.session, route.profile_params?.request].some(
      fields => !fields || typeof fields !== "object" || Array.isArray(fields))
    || !routes.includes(route) || !route.packages.includes(pkg) || pkg.route_id !== route.route_id
    || routes.filter(r => r.route_id === route.route_id).length !== 1
    || route.packages.filter(p => p.release_id === pkg.release_id).length !== 1
    || routes.filter(r => r.profile_slug === slug && r.profile_stage === stage
      && (!listening || r.task === task) && (!(beat || giga || sidon || instruments || small || cohere || tiny) || r.model === route.model)).length !== 1
    || route.selectable !== true || (route.running !== true && !acppReady) || route.usable !== true
    || !id(route.backend) || route.backend !== route.planned_backend || route.selection_reason
    || route.reason || route.packageReason || route.identity_reason || targetProblem(route)
    || !pkg.installed || !id(pkg.release_id) || pkg.release_id !== route.release_id
    || !id(pkg.generation) || pkg.generation !== route.generation
    || (route.runningReleaseId != null && route.runningReleaseId !== pkg.release_id)) return null;
  const mod = registry(slug);
  if (!mod || mod.identity.slug !== slug || !mod.identity.stages.includes(stage)) return null;
  return { Renderer: mod.Renderer, stage, model: route.model, route_id: route.route_id,
    release_id: pkg.release_id, rules: profileRules(route, pkg) };
}
function isGradium(route: ModelRoute) {
  return route.family === "gradium_phonon" || route.profile_slug === "gradium"
    || route.model.startsWith("gradium_phonon_");
}

export function modelRoutes(status: SetupStatus) {
  const caps = (status as SetupStatus & { engine_capabilities?: { schema: number; routes: ModelRoute[] } }).engine_capabilities;
  if (caps?.schema !== 1 || !Array.isArray(caps.routes)) return null;
  const rows = caps.routes;
  if (rows.some(r => !r || ![r.route_id, r.model, r.task, r.engine, r.mode].every(id)
    || !Array.isArray(r.packages) || r.packages.some(p => !p || ![p.unitId, p.release_id, p.variant].every(id))
    || (r.languages != null && (!Array.isArray(r.languages) || !r.languages.every(id)))
    || (r.targets !== undefined && (!Array.isArray(r.targets) || r.targets.some(t => !t || !id(t.targetId)))))
    || new Set(rows.map(r => r.route_id)).size !== rows.length) return null;
  // Listening consumes the ops stage; the opaque route id still identifies native sep.
  const visible = rows.filter(r => !isGradium(r) || gradiumCandidate(r));
  return visible.map(r => {
    if (r.profile_slug !== "sidon") return r;
    if (r.task !== "sep") return { ...r, selectable: false };
    const selected = r.packages.filter(p => p.selected);
    return selected.length === 1 && resolveProfile(visible, r, selected[0], "ops") ? { ...r, task: "ops" } : r;
  });
}

function gradiumCandidate(r: ModelRoute) {
  return r.profile_slug === "gradium" && r.profile_stage === "tts" && r.generation === null
    && r.engine === "audio.cpp" && r.task === "tts"
    && r.family === "gradium_phonon" && r.mode === "streaming"
    && /^gradium_phonon_(31m_en|40m_(en|fr|de|es|pt|ar|nl|fi|hi|it|ja|ko|no|pl|sv|multilingual))_q8_0$/.test(r.model)
    && /^r1-[a-f0-9]{64}$/.test(r.route_id) && !r.packages.length && r.release_id === null
    && r.languages == null && !r.running && !r.usable && r.selectable === false && r.selection_reason === "missing_release";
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
  if (fluid(r) || isGradium(r) || isVoxtream(r) || dramaNv(r)) return null;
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

const diarLatency = ["very_high", "low", "very_low", "ultra_low", "asr_la0", "asr_la3", "asr_la6", "asr_la13"];

export function validRule(rule: Rule) {
  if (rule?.type === "array") return rule.items?.type === "string" && Object.keys(rule).length === 2 && Object.keys(rule.items).length === 1;
  if (rule?.type === "string" && !rule.text && Array.isArray(rule.enum) && rule.enum.length === diarLatency.length
    && diarLatency.every((latency, i) => latency === rule.enum[i])) return true;
  if (rule?.type === "string" && rule.text === true) return Array.isArray(rule.enum) && rule.enum.length === 0;
  if (rule?.type === "string") return Array.isArray(rule.enum) && rule.enum.length > 0
    && rule.enum.every(value => value === "auto" || value === "vad");
  if (rule?.type === "number" && rule.minimum === 0.02 && rule.maximum === 120) return !rule.enum;
  if (rule?.type === "number" && rule.minimum === 0) return rule.enum === undefined
    && (rule.maximum === undefined || (Number.isFinite(rule.maximum) && rule.maximum >= 0));
  if (rule?.type === "number") return !rule.enum && Number.isFinite(rule.minimum) && Number.isFinite(rule.maximum)
    && rule.minimum! >= 0.02 && rule.maximum! <= 25 && rule.minimum! <= rule.maximum!;
  return rule?.type === "boolean" || (rule?.type === "integer" && (rule.enum !== undefined
    ? Array.isArray(rule.enum) && rule.enum.length > 0 && rule.enum.every(size)
    : rule.minimum !== undefined && size(rule.minimum) && rule.maximum !== undefined
      && Number.isInteger(rule.maximum) && rule.maximum >= rule.minimum));
}

export function validValue(rule: Rule, v: Fields[string], draft = false) {
  if (draft && rule?.type === "string") return typeof v === "string" && rule.enum.includes(v);
  if (!validRule(rule)) return false;
  if (rule.type === "array") return Array.isArray(v) && v.every(term => typeof term === "string" && !!term.trim() && !/[\r\n\0]/.test(term));
  if (rule.type === "boolean") return typeof v === "boolean";
  if (rule.type === "string") return typeof v === "string" && (rule.text ? !v.includes("\0") : rule.enum.includes(v));
  if (rule.type === "number") return typeof v === "number" && Number.isFinite(v) && v >= rule.minimum!
    && (rule.maximum === undefined || v <= rule.maximum);
  return typeof v === "number" && size(v) && (rule.enum ? rule.enum.includes(v) : v >= rule.minimum! && v <= rule.maximum!);
}

export function sameFields(a: Fields, b: Fields) {
  return !!b && Object.keys(a).length === Object.keys(b).length && Object.entries(a).every(([k, v]) => {
    const other = b[k];
    return v === other || (Array.isArray(v) && Array.isArray(other) && v.length === other.length && v.every((term, i) => term === other[i]));
  });
}

type Receipt = ProfileSelection & Pick<Package, "release_id" | "variant" | "generation" | "unitId" | "selected" | "targetId" | "revision">
  & { planId?: string; plannedTargetId?: string; reason?: string; restartRequired?: boolean };
export async function selectProfile(r: ModelRoute, p: Package, values: ProfileSelection, plan?: Receipt) {
  // A recognition vocabulary is private to a document. Package activation never receives it.
  if (Object.hasOwn(values.request, "vocabulary") || Object.hasOwn(values.session, "vocabulary")) {
    throw new ApiError("invalid_parameter", "");
  }
  if ((r.profile_slug === "tcpp_cohere" || r.profile_slug === "tcpp_turn")
    && (values.route_id !== r.route_id || Object.keys(values.session).length || Object.keys(values.request).length)) {
    throw new ApiError("invalid_parameter", "");
  }
  if (r.profile_slug === "index_tail" && (Object.keys(values.session).length || Object.keys(values.request).length)
    || Object.hasOwn(values.session, "trim_tail_noise") || Object.hasOwn(values.request, "trim_tail_noise")) {
    const binding = resolveProfile([r], r, p, "tts");
    if (!binding || values.route_id !== r.route_id || (["session", "request"] as const).some(scope =>
      Object.entries(values[scope]).some(([key, value]) => !Object.hasOwn(binding.rules[scope], key)
        || !validValue(binding.rules[scope][key], value)))) throw new ApiError("invalid_parameter", "");
  }
  if (r.profile_slug === "sidon") {
    const duration = values.request.audio_chunk_duration_sec ?? 30;
    const overlap = values.request.audio_chunk_overlap_sec ?? 5;
    if (!resolveProfile([r], r, p, "ops") || values.route_id !== r.route_id || Object.keys(values.session).length
      || Object.entries(values.request).some(([key, value]) => !validValue(r.profile_params.request[key], value))
      || typeof duration !== "number" || typeof overlap !== "number" || Math.fround(overlap) >= Math.fround(duration)) {
      throw new ApiError("invalid_parameter", "");
    }
  }
  if (fluid(r) || dramaNv(r)) throw new ApiError("missing_release", "");
  if (isGradium(r)) {
    const invalidSession = Object.entries(values.session).some(([key, value]) =>
      key !== "voice_state_cache_slots" || typeof value !== "number" || !size(value));
    const invalidRequest = Object.entries(values.request).some(([key, value]) => {
      if (typeof value !== "number" || !Number.isSafeInteger(value)) return true;
      switch (key) {
        case "frames_after_eos": return value < -1;
        case "text_chunk_tokens": return value < 1;
        case "seed": return value < 0 || value > 4294967295;
        default: return true;
      }
    });
    if (invalidSession || invalidRequest) throw new ApiError("invalid_parameter", "");
    throw new ApiError("missing_release", "");
  }
  if (isVoxtream(r)) {
    if (values.route_id !== r.route_id || Object.keys(values.session).length
      || Object.entries(values.request).some(([key, value]) => {
        if (key === "normalize_reference") return typeof value !== "boolean";
        if (typeof value !== "number" || !Number.isFinite(value) || value < 0) return true;
        switch (key) {
          case "guidance_scale": case "acoustic_guidance_scale": case "mog_guidance_scale":
          case "speaking_rate": case "temperature": return false;
          case "duration_sec": return value > 300;
          case "top_p": return value > 1;
          case "top_k": return !size(value) || value < 1;
          case "seed": return !size(value) || value > 4294967295;
          default: return true;
        }
      })) throw new ApiError("invalid_parameter", "");
    throw new ApiError("missing_release", "");
  }
  if (r.profile_slug === "neutts" || r.family === "neutts_mini" || p.unitId === "neutts_mini_q8_0") {
    throw new ApiError("missing_release", "");
  }
  if (r.family === "zonos3_small" || r.profile_slug === "zonos_small") {
    const binding = resolveProfile([r], r, p, r.profile_stage);
    if (!binding || r.profile_slug !== "zonos_small" || values.route_id !== r.route_id) {
      throw new ApiError("unverified_route", "");
    }
    const request = values.request;
    if ((request.pauses && request.speaker_labels)
      || (request.language !== undefined && request.language !== "auto")
      || (request.target_language !== undefined && !/^[\p{L}][\p{L} -]*$/u.test(String(request.target_language)))
      || (["session", "request"] as const).some(scope => Object.entries(values[scope]).some(([key, value]) =>
        !Object.hasOwn(binding.rules[scope], key) || !validValue(binding.rules[scope][key], value)))) {
      throw new ApiError("invalid_parameter", "");
    }
  }
  if (thinker(r, p)) {
    if (Object.keys(values.session).length || Object.entries(values.request).some(([key, value]) =>
      !validThinkerField(key, value))) throw new ApiError("invalid_parameter", "");
    throw new ApiError("missing_release", "");
  }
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
