import { useCallback, useEffect, useRef, useState } from "react";
import i18n from "./i18n";
import type { EngineCaps } from "./speech";
import { autoSpeechChoice, speechSupported } from "./autoSpeechChoice";
import type en from "../locales/en.json";
// Speech Studio API client. dev: Vite (5173) -> speech-server (8797, SPEECH_STUDIO_PORT). desktop/portable: the
// server serves the SPA itself, so calls are same-origin (""). VITE_API overrides both.
export const BASE = (import.meta.env.VITE_API as string | undefined) ?? (import.meta.env.DEV ? "http://127.0.0.1:8797" : "");

/** This window's mark: the studio tells the changes the window made itself apart from an agent's or another window's. */
export const WINDOW_ID = crypto.randomUUID();

// Ревизия копии проекта в окне и ревизия словаря проекта — разные снимки: ответ словаря не может поднять ревизию
// проекта, чей снимок ещё старый, иначе PUT проекта обойдёт проверку и затрёт чужое сохранение.
type Revision = { order: number; rev: number };
const revisions = new Map<string, Revision>();
const listenRevisions = new Map<string, Revision>();
const LISTEN_ROUTE = /^\/listen\/(?!(?:watch|upload)$)([A-Za-z0-9]{1,40})$/;
const dictionaryRevisions = new Map<string, Revision>();
let globalDictionaryRevision: { order: number; rev: string } | undefined;
const REV_HEADER = "x-project-rev";
const DICTIONARY_HEADER = "x-dictionary-rev";
const DICTIONARY_TOKEN = /^[0-9a-f]{64}$/;
const PROJECT_ROUTE = /^\/projects\/([A-Za-z0-9]{1,40})(?:\/(dictionary|text))?$/;
let generation = 0;
let requestOrder = 0;
type SnapshotRequest = {
  listening: boolean;
  pid: string | null; dictionary: boolean; generation: number; order: number;
  method: string; base: number | undefined;
};
const requests = new WeakMap<Response, SnapshotRequest>();
type Snapshot = SnapshotRequest & { rev: number | string };
const snapshots = new WeakMap<object, Snapshot>();
const dictionarySources = new WeakMap<unknown[], Snapshot>();

export function resetProjectRevisions(): void {
  generation++;
  revisions.clear();
  listenRevisions.clear();
  dictionaryRevisions.clear();
  globalDictionaryRevision = undefined;
}

/** The revision the window's copy of a project is at, as far as it knows. */
export function projectRev(pid: string): number | undefined {
  return revisions.get(pid)?.rev;
}

function snapshotOf(value: unknown): Snapshot | undefined {
  return value !== null && typeof value === "object" ? snapshots.get(value) : undefined;
}

/** A late answer still has its own revision, but a revision from a previous service session is unusable. */
export function snapshotRev(value: unknown): number | undefined {
  const snapshot = snapshotOf(value);
  return snapshot?.generation === generation && typeof snapshot.rev === "number" ? snapshot.rev : undefined;
}

export function dictionarySnapshotRev(value: unknown): string | number | undefined {
  const snapshot = snapshotOf(value);
  return snapshot?.dictionary && snapshot.generation === generation ? snapshot.rev : undefined;
}

export function isObsoleteSnapshot(value: unknown): boolean {
  const snapshot = snapshotOf(value);
  if (!snapshot) return false;
  if (snapshot.generation !== generation) return true;
  if (snapshot.pid === null) return globalDictionaryRevision !== undefined && snapshot.order < globalDictionaryRevision.order;
  const current = (snapshot.listening ? listenRevisions : snapshot.dictionary ? dictionaryRevisions : revisions).get(snapshot.pid);
  return current !== undefined && (snapshot.order < current.order || (typeof snapshot.rev === "number" && snapshot.rev < current.rev));
}

function parseRevision(raw: string | null): number | undefined {
  if (raw === null || !/^[0-9]+$/.test(raw)) return undefined;
  const rev = Number(raw);
  return Number.isSafeInteger(rev) ? rev : undefined;
}

function recordSnapshot(value: object, request: SnapshotRequest, rev: string | number, entries?: unknown[]): boolean {
  const snapshot = { ...request, rev };
  snapshots.set(value, snapshot);
  if (entries) dictionarySources.set(entries, snapshot);
  return !isObsoleteSnapshot(value);
}

export function recognitionGeneration(project: unknown): number {
  if (!project || typeof project !== "object" || !("kind" in project) || project.kind !== "listening") {
    throw new ApiError("invalid_response", "kind");
  }
  if (!("recognition_generation" in project)) return 0;
  const value = project.recognition_generation;
  if (typeof value !== "number" || !Number.isSafeInteger(value) || value < 0) {
    throw new ApiError("invalid_response", "recognition_generation");
  }
  return value;
}

export async function putListening<T extends object>(pid: string, project: T, base?: number): Promise<T> {
  recognitionGeneration(project);
  const path = `/listen/${pid}`;
  const source = snapshotOf(project);
  if (!LISTEN_ROUTE.test(path) || (source && (!source.listening || source.pid !== pid || source.generation !== generation))) {
    throw new ApiError("invalid_revision", REV_HEADER);
  }
  const revision = base === undefined ? source?.rev ?? listenRevisions.get(pid)?.rev : base;
  if (typeof revision !== "number" || !Number.isSafeInteger(revision) || revision < 0) {
    throw new ApiError("invalid_revision", REV_HEADER);
  }
  return sendCoded("PUT", path, project, { [REV_HEADER]: String(revision) });
}

async function decodeJson<T>(response: Response): Promise<T> {
  if (response.headers?.get("content-type")?.includes("text/html")) throw new TypeError(i18n.t("status.backendOffline"));
  const value: T = await response.json();
  const request = requests.get(response);
  if (!request) return value;
  if (request.listening) recognitionGeneration(value);
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    if (request.dictionary) throw new ApiError("invalid_response", "entries");
    return value;
  }
  const { pid, dictionary, method, base, order } = request;
  const header = pid === null ? DICTIONARY_HEADER : REV_HEADER;
  const raw = response.headers.get(header);
  let entries: unknown[] | undefined;
  if (dictionary) {
    const partial = "more" in value || "next" in value || "total" in value;
    if (("kind" in value && value.kind === "speech") || !("entries" in value) || !Array.isArray(value.entries)) {
      throw new ApiError("invalid_response", "entries");
    }
    if (partial) {
      if (method === "GET") return value;
      throw new ApiError("invalid_response", "entries");
    }
    entries = value.entries;
  }
  if (pid === null) {
    if (raw === null || !DICTIONARY_TOKEN.test(raw)) throw new ApiError("invalid_revision", header);
    if (recordSnapshot(value, request, raw, entries)) globalDictionaryRevision = { order, rev: raw };
    return value;
  }
  if (raw === null && !request.listening && !dictionary && !("kind" in value && value.kind === "speech")) return value;
  const rev = parseRevision(raw);
  if (rev === undefined) throw new ApiError("invalid_revision", header);
  if (!recordSnapshot(value, request, rev, entries)) return value;
  if (request.listening) {
    listenRevisions.set(pid, { order, rev });
    return value;
  }
  const copies = dictionary ? dictionaryRevisions : revisions;
  copies.set(pid, { order, rev });

  // PUT checks its actual base. A text replacement has no precondition, so a gap could hide a foreign save.
  const confirmed = method === "PUT" || (method === "POST" && base !== undefined && rev === base + 1);
  if (confirmed && base !== undefined && rev > base) {
    const other = dictionary ? revisions : dictionaryRevisions;
    const peer = other.get(pid);
    if (peer?.rev === base && peer.order < order) other.set(pid, { order, rev });
  }
  return value;
}

/**
 * Every request of this module goes through here instead of the global fetch: it carries the window's mark,
 * a whole-project PUT carries the revision its state was taken at - the one it names itself, or the latest the
 * window knows (the studio refuses it when someone else saved the project after that revision) - and the
 * revision an answer shows is remembered, per snapshot: the project's copy and the dictionary's copy apart.
 */
export function apiFetch(input: string, init: RequestInit = {}): Promise<Response> {
  return fetch(input, init);
}
function fetch(input: string, init: RequestInit = {}, projectPatch = false): Promise<Response> {
  const headers = new Headers(init.headers);
  headers.set("x-speech-window", WINDOW_ID);
  const url = new URL(input, window.location.href);
  const route = PROJECT_ROUTE.exec(url.pathname);
  const method = init.method?.toUpperCase() ?? "GET";
  const listen = method === "GET" || method === "PUT" ? LISTEN_ROUTE.exec(url.pathname) : null;
  const globalDictionary = url.pathname === "/dictionary";
  const dictionary = globalDictionary || route?.[2] === "dictionary";
  const documentMethod = route?.[2] === "text" ? method === "POST" : method === "GET" || method === "PUT" || projectPatch;
  const explicit = url.searchParams.getAll("rev");
  const pid = listen?.[1] ?? route?.[1] ?? null;
  if (dictionary && method === "PUT") {
    const header = pid === null ? DICTIONARY_HEADER : REV_HEADER;
    const current = pid === null ? globalDictionaryRevision : dictionaryRevisions.get(pid);
    if (!current || url.searchParams.size !== 0) return Promise.reject(new ApiError("invalid_revision", header));
    if (!headers.has(header)) headers.set(header, String(current.rev));
  }
  if ((!route && !globalDictionary && !listen) || !documentMethod || (dictionary && url.searchParams.size !== 0)) {
    return globalThis.fetch(input, { ...init, headers });
  }
  const known = pid === null ? undefined : (listen ? listenRevisions : dictionary ? dictionaryRevisions : revisions).get(pid)?.rev;
  let base = known;
  if (method === "PUT" && pid !== null) {
    const header = headers.get(REV_HEADER);
    if (header !== null) explicit.push(header);
    if (explicit.length) {
      base = explicit.length === 1 ? parseRevision(explicit[0]) : undefined;
    } else if (known !== undefined) {
      headers.set(REV_HEADER, String(known));
    }
  }
  const request = { pid, dictionary, listening: !!listen, generation, order: ++requestOrder, method, base };
  return globalThis.fetch(input, { ...init, headers }).then(response => {
    if (response.ok) requests.set(response, request);
    return response;
  });
}

export type SubStyle = {
  color: string; outline: string; italic: boolean; bold: boolean; uppercase: boolean;
  font?: string | null; scene_color?: string | null; scene_flat: boolean;
  n_lines?: number | null; align: string; size_px?: number | null; outline_w?: number | null; shadow_dir?: number | null;
};
// Укладка перевода в слот (вычисляет сервер): прогноз по темпу голоса и отчёт последнего рендера этого текста.
export type FitVerdict = "fits" | "tight" | "impossible";
export type FitRendered = { needed: number; cap: number; eff_cap: number; raw: number; slot: number; dur: number | null; over: boolean };
export type Fit = {
  est: number; slot: number; ratio: number; verdict: FitVerdict; calibrated: boolean; cps: number; cap: number;
  eff_cap: number; over: boolean; rendered: FitRendered | null;
};
// История дублей фразы: сводка у реплики и полный список (GET /segments/{id}/takes).
export type TakesSummary = { count: number; active: number | null; pinned: number | null };
export type TakeSource = "synth" | "multitake" | "qc" | "shorten";
export type Take = {
  n: number; text: string; text_matches: boolean; dur: number; qc: number | null; source: TakeSource;
  voice: string; reference: string; params: string; created: number; file: string;
};
export type Takes = { id: string; active: number | null; pinned: number | null; takes: Take[] };
export type ShortenResult = {
  shortened: { id: string; from: string; to: string }[]; rejected: { id: string; reason: string }[];
  failed: { id: string; error: string }[]; unpinned: string[];
};
export type Segment = {
  id: string; start: number; end: number; speaker?: string | null;
  src_text: string; tgt_text: string; voice?: string | null; dirty: boolean; hidden?: boolean; keep_original?: boolean;
  fit?: Fit | null; takes?: TakesSummary | null; shortened?: { from: string; to: string } | null;
  // что услышит озвучка, если отличается от tgt_text (без тегов звуков, с произношением глоссария); почему фраза не озвучивается
  tts_text?: string; tts_skip?: TtsSkip;
};
// Двуязычные субтитры (subs.mode = bilingual): порядок строк и вид второй строки (null — как у основной).
export type Bilingual = {
  order: "translation_top" | "original_top";
  secondary: { size_pct: number; color: string | null; opacity: number | null };
};
export type TtsSkip = "sound_only" | "no_words";
// Запись глоссария: перевод или keep (не переводить), произношение для озвучки, как ASR ошибается в термине.
export type GlossaryEntry = {
  term: string; translation: string; keep: boolean; pronunciation: string; asr_fix: string[]; note: string;
  source: "manual" | "auto" | "series"; lang: string;
};
export type ProjectGlossary = { entries: GlossaryEntry[]; tgt_lang: string; casting_ref: string; stale: boolean };
// Тело PUT глоссария: весь список или TSV; merge — влить в имеющиеся (присланное главнее).
export type GlossaryPut = { entries: GlossaryEntry[]; merge?: boolean } | { tsv: string; merge?: boolean; lang?: string };
export type BlurBox = { x: number; y: number; w: number; h: number; t0: number; t1: number; hidden?: boolean; fill?: string | null };
export type Title = {
  text: string; tgt: string; bbox?: number[] | null; color?: string | null; bg?: string | null;
  font?: string | null; italic: boolean; align: string; start: number; end: number;
  lh?: number | null; solid: boolean; bold: boolean; size_px?: number | null; outline?: string | null;
  outline_w?: number | null; shadow_dir?: number | null; uppercase?: boolean;
};
export type Project = {
  meta: { video: string; duration: number; width: number; height: number; fps: number; src_codec: string };
  mode: string; tgt_lang: string;
  audio: { keep_music: boolean; voice: { mode: string; name?: string | null }; rewrite?: string | null; gain_db?: number; loudness_normalize?: boolean; voiceover_gain_db?: number; translate_style?: string; keep_original_track?: boolean; container?: string };
  segments: Segment[];
  subs: { mode: string; burn?: boolean; bilingual: Bilingual };
  captions: {
    sub_style?: SubStyle | null; sub_y?: number | null; overrides: { seg_id: string; text?: string | null }[];
    titles: Title[]; brands: unknown[]; blur_boxes: BlurBox[]; preset: Record<string, unknown>;
  };
  render: { burn_cq: number; blur_sigma: number; blur: boolean; codec: string };
  work_dir?: string | null;
  /** Исходное имя файла (name.txt); meta.video — внутреннее source.*. */
  source_name?: string;
};
// Вид, состояние и код ошибки джобы проекта: ровно ключи jobs.kind/state/error локалей (подписи в окне).
export type JobKind = keyof typeof en.jobs.kind;
export type JobState = keyof typeof en.jobs.state;
export type JobErrorCode = keyof typeof en.jobs.error;
export type JobErrorInfo = { code: JobErrorCode; text: string };
export type ProjectSummary = {
  pid: string; video: string; tgt_lang: string; mode: string;
  width: number; height: number; duration: number; segments: number;
  audio_only: boolean; mtime: number; done: boolean;
  // последняя джоба проекта (job.json): прерванную/упавшую можно продолжить с места остановки
  job_kind: JobKind | null; job_state: JobState | null; job_stage: string | null; job_error: JobErrorInfo | null;
};
// Снапшот джобы из очереди сервера (GET /jobs, GET /jobs/{id}).
export type JobSnapshot = {
  started_at?: number | null; created_at?: number | null;
  id: string; kind: JobKind; pid: string | null;
  status: "queued" | "running" | "done" | "error" | "cancelled";
  stage: string | null; msg: string | null; pct: number | null; position?: number | null;
  result?: unknown; error?: string;
};
// job.json проекта: последняя джоба с аргументами для «Продолжить».
export type ProjectJob = {
  kind: JobKind; args: Record<string, unknown>; state: JobState; stage: string;
  error: JobErrorInfo | null; job_id: string; resumes: number; started_at: number; updated_at: number;
};
// Джоба отменена пользователем — не ошибка, а отдельный исход (watchJob отклоняется этим классом).
export class JobCancelledError extends Error {
  constructor() { super("job cancelled"); this.name = "JobCancelledError"; }
}
export class JobStreamError extends Error {}
// 409 при постановке: по проекту уже идёт джоба того же класса (или любая — для resume/удаления).
export class JobConflictError extends Error {
  readonly jobId: string;
  readonly kind: JobKind;
  constructor(jobId: string, kind: JobKind) {
    super(i18n.t("jobs.busy", { kind: i18n.t(`jobs.kind.${kind}`) }));
    this.name = "JobConflictError";
    this.jobId = jobId;
    this.kind = kind;
  }
}
// Итог анализа: настройки стартового флоу, применённые сервером в конце анализа (голоса из библиотеки).
export type VoiceSlotsOutcome = { assigned: number } | { error: "missing_voices"; names: string[] } | { error: "no_vocals" };
export type AnalyzeResult = { project_id: string; output: string; post: { voice_slots?: VoiceSlotsOutcome } };
// Настройки, которые сервер кладёт на проект в конце анализа (и повторяет при «Продолжить»).
export type AnalyzePost = { voGain?: number; subBlur?: boolean; keepOriginal?: { container: string }; voiceSlots?: { male: string[]; female: string[] } };
const analyzePostQuery = (p: AnalyzePost): string =>
  (p.voGain != null ? `&vo_gain=${p.voGain}` : "")
  + (p.subBlur != null ? `&sub_blur=${p.subBlur ? 1 : 0}` : "")
  + (p.keepOriginal ? `&keep_original=1&container=${encodeURIComponent(p.keepOriginal.container)}` : "")
  + (p.voiceSlots ? `&voice_slots=${encodeURIComponent(JSON.stringify(p.voiceSlots))}` : "");
// Подключённый к MCP-серверу агент: последний вызов и сколько секунд назад. window_open появится с мостом окна.
export type McpStatus = { agent_connected: boolean; agent_last_call: string | null; agent_seconds_ago: number | null; agent_calls: number; agent_name?: string | null; window_open?: boolean };
export type ModelStack = { asr: string; llm: string; vision: string; tts: string };
// Выбор active.json: строковые слоты + флаги секретов. Ключ OpenRouter и пароль прокси сервер не отдаёт.
export type Selection = { [slot: string]: string | boolean | undefined; or_key_set?: boolean; proxy_password_set?: boolean };
// Строковый слот выбора (флаги и отсутствующие слоты -> undefined).
export const slot = (sel: Selection | undefined, key: string): string | undefined => {
  const v = sel?.[key];
  return typeof v === "string" ? v : undefined;
};
export type EngineRoute = {
  profile_stage?: string; profile_slug?: string; running?: boolean; usable?: boolean; generation?: string | null;
  route_id: string; model: string; task: string; family: string; mode: string;
  selectable: boolean; selection_reason?: string; planned_backend?: string;
  requestedTargetId?: string; plannedTargetId?: string; packageReason?: string;
  packages: { installed: boolean; selected: boolean; restartRequired?: boolean }[];
};

export type Capabilities = {
  engine_capabilities?: { schema: number; routes: EngineRoute[]; reason?: string };
  device: string; tts_quant: string; asr_model: string; asr_label: string; ffmpeg: boolean;
  languages: string[]; voice_modes: string[]; models?: ModelStack; llm_provider?: LlmProviderKind; tts_provider?: "local" | "openrouter" | "google";
  // Выбор ASR-движка (active.json): parakeet | nemotron | gigaam | whisper | tinyasr.
  selection?: Selection;
  asr_engines?: string[];
  // Видимые лимиты RAM (настройки): prefill-батч Gemma + длина реф-клипа клона.
  llama_ubatches?: string[]; higgs_ref_secs_opts?: string[];
};
export type JobEvent = {
  type: JobSnapshot["status"] | "progress"; kind?: JobKind; stage?: string; pct?: number; msg?: string; result?: unknown; error?: string;
  component?: string; downloaded?: number; total?: number; parts?: { component: string; pct: number }[];
  phase?: string; speed_bps?: number; speed_mbps?: number; waiting_s?: number;
  position?: number; resumed?: boolean; block?: string;
  ignored?: Partial<import("./speech").Prepared["ignored"]> | null;
  started_at?: number | null; created_at?: number | null;
};

export function jobEvent(snapshot: JobSnapshot): JobEvent {
  const { status, stage, msg, pct, position, started_at, created_at, result, error } = snapshot;
  return { type: status, ...(status === "error" ? { kind: snapshot.kind } : {}), stage: stage ?? undefined, msg: msg ?? undefined, pct: pct ?? undefined,
    position: position ?? undefined, started_at, created_at, result, error };
}

// Кастинг персонажей (#115): бэк детектит лица (SCRFD)+эмбеддинги (LVFace)+active-speaker (LR-ASD),
// кластеризует в персонажей. GET отдаёт список; POST сохраняет имя/заметку о речи/голос дубляжа.
// speaker_ids — какие диаризованные спикеры слились в этого персонажа; sample_frame_url — кадр-аватар.
export type Character = {
  id: string; name: string; gender: string; voice: string | null;
  speech_note: string;   // манера речи/характер (уходит в translate_style); round-trip чтобы Apply не стирал перенесённое
  speaker_ids: string[]; sample_frame_url: string | null; line_count: number;   // null -> нет кадра (закадровый), фронт рисует инициал
  voice_sample_url: string | null;   // проигрываемый wav образца голоса (null -> нет образца, кнопки ▶ нет)
};

// «Первый запуск»: статус внешних компонентов (модели/движки/системные библиотеки) + автозакачка.
export type DramaRuntime = {
  state: "missing" | "confirmed" | "outdated" | "incompatible" | "busy";
  currentVersion: string | null;
  expectedVersion: string | null;
  reason: string | null;
  canRepair: boolean | null;
  repairId: string | null;
  ruIpa: boolean;
  zhPinyin: boolean;
};
export type SetupComponent = {
  source?: string;
  dramaRuntime?: DramaRuntime | null;
  id: string; name: string; purpose: string;
  requirement: "required" | "recommended" | "optional";
  delivery: "download" | "bundled" | "external";
  size: number; installed: boolean; bytesOnDisk: number;
  spaceNeeded: number;   // место на томе моделей под докачку (остаток + распаковка архивов)
  missing: string[]; detail?: string | null; externalUrl?: string | null; vram?: number; fitsVram?: boolean | null; takenFrom?: string | null;
};
// Фоновая закачка (мимо GPU-очереди): её состояние приходит в /setup/status.active, опрос вместо SSE.
export type DownloadStatus = "downloading" | "completed" | "paused" | "interrupted" | "failed" | "queued" | "cancelled";
export type DownloadPhase = "" | "waiting" | "verify" | "download" | "extract";
export type DownloadJob = {
  subscribers?: number;
  subscription?: "joined" | "paused" | "cancelled" | "other";
  requirement?: string | null;
  id: string; ids: string[]; status: DownloadStatus; phase: DownloadPhase;
  downloaded: number; total: number; speedBps: number; waitingS: number;
  parts: { id: string; done: number; total: number }[];
  errorCode?: string | null; error?: string | null; startedAt: number; updatedAt: number;
};
export type QueueJob = DownloadJob & { attempt: number; position: number | null };
export type QueueAction = "pause" | "cancel" | "resume" | "retry";
// Видеокарта против требований CUDA 13 (драйвер 580+, compute capability 7.5+).
export type GpuReason = "no_nvidia" | "no_device" | "cuda_init" | "driver_old" | "gpu_old" | "gpu_missing";
export type GpuCard = { index: number; name: string; memoryMb: number };
export type GpuReport = {
  nvidia: boolean; name?: string | null; driverVersion?: string | null; cudaDriver?: string | null;
  compute?: string | null; cuda13Ok: boolean; cudaBuild?: "cuda13" | "cuda12" | null; reason?: GpuReason | null; minDriver: number; minCompute: string;
  pciBusId?: string | null; cards: GpuCard[]; chosen?: number | null;
};
export type SetupStatus = {
  inventory?: Record<string,{gated?:boolean;engine:string;family:string;title:string;description?:string;category:string;languages:string[];source:string}>;
  listing?: {revision:number;items:Record<string, {section?:string;family?:string;variant_group?:string;featured?:boolean;release_date?:string;published_at?:string;languages?:string[];title?:Record<string,string>;purpose?:Record<string,string>;hidden?:boolean}>};
  yoBackups?: { userPath: string; folder: string; count: number | null } | { unavailable: true };
  requirements?: import("./requirements").Requirement[];
  components: SetupComponent[]; ready: boolean;
  /** The required components this release replaces on a computer that has their earlier version, with the reason. */
  updates: { id: string; name: string; reason: string }[];
  downloadPending: number; driverOk: boolean; llamaBuild: string; llamaNote: string | null;
  modelsDir: string; freeBytes: number | null; gpu: GpuReport; active: DownloadJob | null;
  queue?: { revision: number; items: QueueJob[] };
};
export type ImportResult = { imported: string[]; files: number; errors: string[]; status: SetupStatus };

// Отказ маршрутов закачки/удаления: код для текста в UI + подробность для журнала.
export class SetupError extends Error {
  code: string;
  detail: string;
  constructor(code: string, detail: string) {
    super(detail || code);
    this.code = code;
    this.detail = detail;
  }
}

export type VoiceGender = "" | "female" | "male";
export type VoiceAge = "" | "child" | "teen" | "adult" | "senior";
export type VoiceConsent = "" | "own" | "permitted" | "public";
export type VoiceCard = {
  gender: VoiceGender; age: VoiceAge; lang: string; tags: string[]; source: string; consent: VoiceConsent;
  favorite: boolean; kind: "clone" | "preset" | "design"; transcript_auto: boolean; cleaned: boolean;
  /** The voice this one is a variant of (the same character angry or whispering) and the variant's name; empty — its own. */
  variant_of: string; variant: string;
  /** What the voice may be used for: an SPDX id or the terms in words. */
  license: string;
  /** A long reference gives each new take its next good piece. */
  rotate: boolean;
  /** The name its source gives the voice (the cloud catalogue's), shown instead of the file's; empty — the file's. */
  display?: string;
  /** Who the voice is, as its source describes it. */
  description?: string;
  /** The speaker's year of birth and the recording's length in seconds, as its source gives them. */
  birth_year?: number | null;
  duration_s?: number | null;
  /** The reference's loudness, LUFS; absent until measured. */
  lufs?: number;
};
export type VoiceEntry = { name: string; audio: string; size: number; transcript: string | null; photo: string | null; original: boolean;
  revision?: string; audio_revision?: string;
  /** Its reference is measured quiet: its clones would come out quiet. */
  quiet?: boolean; card: VoiceCard };
export type RefIssue = "long_pause" | "noisy" | "clipped" | "short";
export type RefCandidate = { start: number; end: number; duration: number; max_pause: number; snr_db: number; clipping: number; text: string; score: number; issues: RefIssue[] };
export type ReferenceModel = { id: string; label: string };
export type ReferenceReceipt = ReferenceModel & { language: string };
export type TransferReferenceRequest = {
  name: string; source: "current" | "original"; span: { start: number; end: number }; lang: string; draft?: string;
};
export type TransferBinding = { reference_id: string; generation: string };
export type SeedVCRequest = {
  release_id: string; targetId: string | null; plannedTargetId: string | null; revision: string | null;
  options: {
    route: "v2_vc"; seed: number; num_inference_steps: number;
    intelligibility_guidance_scale: number; similarity_guidance_scale: number;
  };
};
export type RvcRequest = Omit<SeedVCRequest, "options"> & {
  options: {
    voice_id: "default" | "manthos" | "chocola" | "fraise";
    pitch_extractor: "rmvpe"; semitone_shift: number; retrieval_blend: number; unvoiced_protection: number;
  };
};
export type ConversionRequest = {
  meanvc2?: Omit<SeedVCRequest, "options"> & { seed: number };
  rvc?: RvcRequest;
  seed_vc?: SeedVCRequest;
  mode: "conversion"; source: string; source_revision: string; span?: { start: number; end: number };
  target: string; target_revision: string; method: string; generation: string;
};
export type TransferChoice = TransferBinding & {
  engine: string; mode: "timbre" | "ref_text"; automatic_stress: boolean; seed?: number;
};
export type TransferReveal = {
  ids: [string, string];
  modes: [TransferChoice["mode"], TransferChoice["mode"]];
  comparable: boolean;
  wespeaker?: { id: string; score: number }[];
};
export type TransferReference = TransferBinding & Omit<TransferReferenceRequest, "draft"> & {
  rate: number; draft: string | null; max_samples: number; expires_in_s: number;
  modes: { engine: string; mode: "timbre" | "ref_text"; max_samples: number }[];
};
export type ReferenceOptions = { language: string | null; models: ReferenceModel[]; preferred: string | null };
export type ReferencePieces = {
  name: string; max_len: number; duration: number; candidates: RefCandidate[];
  source: "current" | "original"; revision: string; target_revision?: string; audio_revision: string; asr?: ReferenceReceipt;
};
type ReferenceApply = { source: ReferencePieces["source"]; expected_revision: string; keep_as?: string }
  & ({ job_id: string; index: number } | { job_id?: never; index?: never });
export type VoiceListing = { voices: VoiceEntry[]; broken: { name: string; error: string }[] };
export type VoiceCatalogSnapshot = {
  revision?: string;
  fallback_reason?: "revision_unavailable" | null;
  voices: {
    name: string;
    file?: string;
    displayName?: string;
    gender?: string | null;
    age_group?: string | null;
    language?: string | null;
    description?: string | null;
    duration_s?: number | null;
    birth_year?: number | null;
    url: string;
    txt_size?: number | null;
  }[];
};
export type HwSnapshot = {
  gpuName: string; totalVram: number; usedVram: number; freeVram: number;
  gpuUtilization: number; temperature: number; powerDraw: number; powerLimit: number;
  processRam: number; totalRam: number; usedRam: number; message: string;
};

async function j<T>(r: Response): Promise<T> {
  if (r.status === 409) {
    const body = await r.text();
    const conflict = parseConflict(body);
    if (conflict) throw new JobConflictError(conflict.job_id, conflict.kind);
    throw new Error(`409 ${body}`);
  }
  if (!r.ok) throw new Error(`${r.status} ${await r.text()}`);
  return decodeJson<T>(r);
}
function parseConflict(body: string): { job_id: string; kind: JobKind } | null {
  if (!body.startsWith("{")) return null;
  const v = JSON.parse(body) as { error?: string; job_id?: string; kind?: JobKind };
  return (v.error === "job_conflict" || v.error === "project_busy") && v.job_id && v.kind ? { job_id: v.job_id, kind: v.kind } : null;
}

// serialize mutating PATCHes: each returns the full Project, so overlapping requests would race to setProject
// (last response wins) and could clobber an un-persisted edit. Chaining keeps them ordered; PATCH itself is a
// cheap JSON write (the heavy re-render rides the preview <img>, which the GPU worker serializes separately).
let _patchChain: Promise<unknown> = Promise.resolve();
// Общий заголовок JSON-POST/PATCH + сериализация правок в одну очередь (putProject/patch не гонятся).
const JSON_HEADERS = { "Content-Type": "application/json" };
function _chain<T>(run: () => Promise<T>): Promise<T> {
  _patchChain = _patchChain.then(run, run);
  return _patchChain as Promise<T>;
}
/** Resolves once the window's queued edits of projects have been answered. */
export const editsSettled = (): Promise<void> => _patchChain.then(() => undefined, () => undefined);

// Общие обёртки: GET/POST c JSON-телом -> j<T>. Убирают повтор fetch+headers+JSON.stringify.
const getJson = <T>(path: string): Promise<T> => fetch(`${BASE}${path}`).then(j<T>);
/** A read the window makes by itself to keep a screen current (statuses, levels, hardware, queues): the hub counts it
 * as no feature, so a feature count means a person or an agent asked for it. */
const POLLED = { "x-hub-skip": "1" };
const getPolled = <T>(path: string): Promise<T> => fetch(`${BASE}${path}`, { headers: POLLED }).then(j<T>);
const postJson = <T>(path: string, body: unknown): Promise<T> =>
  fetch(`${BASE}${path}`, { method: "POST", headers: JSON_HEADERS, body: JSON.stringify(body) }).then(j<T>);
// POST маршрутов /setup/*: отказ приходит {code, detail} -> SetupError (тело не JSON — код по HTTP-статусу).
async function setupPost<T>(path: string, body: unknown, target?: string): Promise<T> {
  const headers = target ? { ...JSON_HEADERS, "X-Setup-Target": target } : JSON_HEADERS;
  const r = await fetch(`${BASE}${path}`, { method: "POST", headers, body: JSON.stringify(body) });
  if (r.ok) return r.json() as Promise<T>;
  const text = await r.text();
  const parsed = ((): { code?: string; detail?: string } => { try { return JSON.parse(text); } catch { return {}; } })();
  throw new SetupError(parsed.code ?? `http_${r.status}`, parsed.detail ?? text);
}

// Ошибка ручки с кодом ({error, detail}): текст для окна выбирается по коду через t().
export class ApiError extends Error {
  code: string;
  detail: string;
  args: Record<string, unknown>;
  constructor(code: string, detail: string, args: Record<string, unknown> = {}) {
    super(detail ? `${code}: ${detail}` : code);
    this.code = code;
    this.detail = detail;
    this.args = args;
  }
}
export async function coded<T>(r: Response): Promise<T> {
  if (r.ok) return decodeJson<T>(r);
  const text = await r.text();
  let body: { error?: unknown; detail?: unknown; args?: unknown } | null;
  try { body = JSON.parse(text) as { error?: unknown; detail?: unknown; args?: unknown }; } catch { body = null; }
  if (body && typeof body.error === "string") {
    const args = body.args && typeof body.args === "object" && !Array.isArray(body.args) ? (body.args as Record<string, unknown>) : {};
    throw new ApiError(body.error, typeof body.detail === "string" ? body.detail : "", args);
  }
  throw new ApiError(`http_${r.status}`, text);
}
type QueueRemoval = (n: number | undefined, started: number) => void;
const queueRemovals = new Set<{ pid: string; removed: QueueRemoval }>();
const queueDeletions = new Map<string, Set<Promise<unknown>>>();
export function onQueueRemoved(pid: string, removed: QueueRemoval) {
  const listener = { pid, removed };
  queueRemovals.add(listener);
  return () => { queueRemovals.delete(listener); };
}

export const sendCoded = <T>(method: "POST" | "PUT" | "DELETE", path: string, body?: unknown, headers?: Record<string, string>): Promise<T> => {
  // Capture the queue visible at DELETE start. Its follow-up GET can fail or see reused numbers.
  const removal = method === "DELETE" && /^\/projects\/([^/]+)\/queue(?:\/(\d+))?$/.exec(path);
  const listeners = removal && [...queueRemovals].filter(listener => listener.pid === removal[1]);
  const started = listeners && listeners.length ? jobProgressVersion() : 0;
  const request = fetch(`${BASE}${path}`, body === undefined
    ? { method, ...(headers ? { headers } : {}), ...(removal ? { signal: AbortSignal.timeout(10000) } : {}) }
    : { method, headers: { ...JSON_HEADERS, ...headers }, body: JSON.stringify(body) }).then(coded<T>);
  if (!removal || !listeners) return request;
  const confirmed = request.then(result => {
    for (const listener of listeners) listener.removed(removal[2] == null ? undefined : Number(removal[2]), started);
    return result;
  });
  // Both DELETE routes can be followed by an indistinguishable replacement item.
  const queuePath = `/projects/${removal[1]}/queue`;
  const pending = queueDeletions.get(queuePath) ?? new Set<Promise<unknown>>();
  queueDeletions.set(queuePath, pending);
  pending.add(confirmed);
  return confirmed.finally(() => {
    pending.delete(confirmed);
    if (!pending.size) queueDeletions.delete(queuePath);
  });
};

export async function putDictionary<T>(pid: string | null, entries: T[], base?: string | number): Promise<{ entries: T[] }> {
  if (!Array.isArray(entries)) throw new ApiError("invalid_request", "entries");
  const header = pid === null ? DICTIONARY_HEADER : REV_HEADER;
  // A conflict read must not rebase the original array. Edited copies can name their base explicitly.
  const source = dictionarySources.get(entries);
  if (base === undefined && source) {
    if (source.pid !== pid || source.generation !== generation) throw new ApiError("invalid_revision", header);
    base = source.rev;
  }
  if (base !== undefined) {
    const valid = pid === null
      ? typeof base === "string" && DICTIONARY_TOKEN.test(base)
      : typeof base === "number" && Number.isSafeInteger(base) && base >= 0;
    if (!valid) throw new ApiError("invalid_revision", header);
  }
  const path = pid === null ? "/dictionary" : `/projects/${pid}/dictionary`;
  if (pid !== null && !PROJECT_ROUTE.test(path)) throw new ApiError("invalid_revision", header);
  return sendCoded("PUT", path, { entries }, base === undefined ? undefined : { [header]: String(base) });
}

export const getCoded = <T>(path: string, signal?: AbortSignal): Promise<T> =>
  fetch(`${BASE}${path}`, { signal }).then(coded<T>);
// speechApi.queue returns the poll promise directly. Bind cancellation to that particular
// request rather than to the pid, which can have several independent readers.
const queueRequests = new WeakMap<Promise<unknown>, AbortController>();
const queueTickets = new WeakMap<object, number>();
export function queueResponseTicket(queue: unknown[]) {
  return queueTickets.get(queue);
}
export function bindQueueSignal<T>(request: Promise<T>, signal: AbortSignal): Promise<T> {
  const controller = queueRequests.get(request);
  if (!controller) return request;
  const cancel = () => controller.abort(signal.reason);
  if (signal.aborted) cancel();
  else signal.addEventListener("abort", cancel, { once: true });
  return request.finally(() => signal.removeEventListener("abort", cancel));
}

/** `getCoded` for a read the window makes by itself (see `POLLED`). */
export function getCodedPolled<T>(path: string): Promise<T> {
  const url = `${BASE}${path}`;
  if (!/^\/projects\/[^/]+\/queue$/.test(path)) return fetch(url, { headers: POLLED }).then(coded<T>);
  const controller = new AbortController();
  const signal = AbortSignal.any([controller.signal, AbortSignal.timeout(5000)]);
  const request = (async () => {
    while (queueDeletions.has(path)) {
      signal.throwIfAborted();
      await Promise.allSettled(queueDeletions.get(path)!);
    }
    signal.throwIfAborted();
    const ticket = jobProgressVersion();
    const answer = await fetch(url, { headers: POLLED, signal }).then(coded<T>);
    if (answer && typeof answer === "object" && "queue" in answer && Array.isArray(answer.queue)) {
      queueTickets.set(answer.queue, ticket);
    }
    return answer;
  })();
  queueRequests.set(request, controller);
  return request;
}
export const postCoded = <T>(path: string, body: unknown): Promise<T> =>
  fetch(`${BASE}${path}`, { method: "POST", headers: JSON_HEADERS, body: JSON.stringify(body) }).then(coded<T>);

/** A line of the journal: an agent's change (verb, kind, target) or a message the window showed (text). */
export type JournalLine = { id: number; at: number; source: "agent" | "studio"; tone: "work" | "done" | "error" | "agent"; verb: string; kind: string; target: string; text: string };
export const journalApi = {
  read: () => getCoded<JournalLine[]>("/journal"),
  write: (tone: JournalLine["tone"], text: string) => postCoded<JournalLine>("/journal", { source: "studio", tone, text }),
  clear: async (): Promise<void> => {
    const r = await fetch(`${BASE}/journal`, { method: "DELETE" });
    if (!r.ok) throw new ApiError(`http_${r.status}`, await r.text());
  },
};

// Видео по ссылке (yt-dlp): проба, загрузка в новый проект мимо очереди джоб, сам инструмент.
export type UrlQuality = "best" | "1080" | "720" | "480" | "audio";
export type UrlTrack = { lang: string; name: string | null; formats: string[] };
export type UrlProbe = {
  url: string; title: string; duration: number | null; uploader: string | null; extractor: string | null;
  thumbnail: string | null; thumbnail_data: string | null; thumbnail_error: string | null;
  max_height: number | null; has_video: boolean; has_audio: boolean; qualities: UrlQuality[];
  subtitles: UrlTrack[]; auto_subtitles: UrlTrack[]; expected_bytes: number | null; tool_version: string;
};
export type UrlFetchStatus = "downloading" | "completed" | "failed" | "cancelled" | "interrupted";
export type UrlFetch = {
  id: string; url: string; quality: UrlQuality; subsLang: string | null; cookies: boolean;
  status: UrlFetchStatus; phase: string; title: string | null; duration: number | null;
  downloaded: number; total: number | null; speedBps: number; etaS: number | null;
  pid: string | null; subsImported: boolean; warning: string | null; warningDetail: string | null;
  errorCode: string | null; error: string | null; hint: string | null; toolVersion: string | null;
  startedAt: number; updatedAt: number;
};
export type UrlTool = {
  installed: boolean; version: string; pinnedVersion: string; updated: boolean; latest: string | null;
  checkedAt: number; updateAvailable: boolean; updating: boolean; lastError: string | null; lastErrorCode: string | null;
};
export const urlApi = {
  // cookiesText — содержимое cookies.txt: окно выбирает файл, а путь к нему браузер не отдаёт.
  probe: (url: string, cookiesText: string | null) => postCoded<UrlProbe>("/url/probe", { url, cookies_text: cookiesText }),
  start: (req: { url: string; quality: UrlQuality; subs_lang: string | null; cookies_text: string | null }) => postCoded<{ fetch: UrlFetch }>("/projects/from_url", req),
  list: () => getCoded<{ fetches: UrlFetch[] }>("/url/fetches"),
  get: (id: string) => getCodedPolled<UrlFetch>(`/url/fetches/${encodeURIComponent(id)}`),
  cancel: (id: string) => postCoded<{ fetch: UrlFetch }>(`/url/fetches/${encodeURIComponent(id)}/cancel`, {}),
  resume: (id: string) => postCoded<{ fetch: UrlFetch }>(`/url/fetches/${encodeURIComponent(id)}/resume`, {}),
  forget: (id: string) => sendCoded<{ ok: boolean }>("DELETE", `/url/fetches/${encodeURIComponent(id)}`),
  tool: () => getCodedPolled<UrlTool>("/url/tool"),
  updateTool: () => postCoded<{ started: boolean; tool: UrlTool }>("/url/tool/update", {}),
};

export type OpenRouterSettings = { configured: boolean; source: "environment" | "local_store" | null; environment_variable: string };
// Прокси: режим (как в Windows / свой / без прокси), тип для адреса без схемы, адрес без пароля и problem —
// почему сохранённый свой адрес не читается.
export type ProxyMode = "system" | "custom" | "off";
export type ProxyKind = "http" | "https" | "socks5" | "socks4";
export type ProxySettings = { mode: ProxyMode; kind: ProxyKind; on: boolean; url: string; password_set: boolean; problem: string | null };
export type ProxyProbe = { ok: boolean; hf?: boolean; openrouter?: boolean; hf_error?: string | null; openrouter_error?: string | null; error?: string };
// Источник загрузки huggingface.co: official (huggingface.co) или mirror (hf-mirror.com, без VPN из Китая).
export type HfSettings = OpenRouterSettings & { mirror_active: boolean; mirror_allowed: boolean };
export type HfMirror = "official" | "mirror";
export type HfMirrorState = { hf_mirror: HfMirror; applied: boolean };
// Модель каталога OpenRouter: цены — строки USD за единицу (токен), как у OpenRouter.
export type OrPricing = { prompt?: string; completion?: string; image?: string; audio?: string; request?: string };
export type OrModel = { id: string; name: string; context_length?: number | null; pricing?: OrPricing | null; input_modalities?: string[]; voices?: string[] };
export type OrModelKind = "llm" | "vision" | "tts" | "asr";
export type OrCatalog = { refreshed_at: number; total: number; counts: Record<OrModelKind, number> };
// Провайдер перевода/vision: своя Gemma, локальный OpenAI-совместимый сервер, OpenRouter или подключённый агент. Сервер отдаёт
// действующий провайдер в llm_provider/vision_provider, даже если он выбран прежними флагами or_*_on.
export type LlmProviderKind = "local" | "server" | "openrouter" | "agent";
export const llmProviderOf = (sel: Selection | undefined, stage: "llm" | "vision"): LlmProviderKind => {
  const v = slot(sel, stage === "llm" ? "llm_provider" : "vision_provider");
  return v === "server" || v === "openrouter" || v === "agent" ? v : "local";
};

/** Fired after the server took a new engine, model or device choice. */
export const SELECTION_CHANGED = "speech:selection-changed";
export function useSpeechChoice(engines: EngineCaps[] | null, isCloud: (id: string) => boolean, key: string, lang = "auto") {
  const inventory = usePresetInventory();
  const { mac, data, error, loading } = inventory;
  const { load } = inventory;
  useEffect(() => {
    window.addEventListener(SELECTION_CHANGED, load);
    return () => window.removeEventListener(SELECTION_CHANGED, load);
  }, [load]);
  const [saved, setSaved] = useState(() => {
    try { return { id: localStorage.getItem(key), error: null as string | null }; }
    catch (e) { return { id: null, error: String(e) }; }
  });
  const [picked, setPicked] = useState<string | null>(null);
  const hardware = data?.hardware;
  const engine = picked ?? (mac ? saved.id ?? "" : autoSpeechChoice(engines, hardware, isCloud, lang));
  const selected = engines?.find(item => item.id === engine);
  const supported = (option: Pick<EngineCaps, "id">) => {
    const item = engines?.find(candidate => candidate.id === option.id);
    return !!item && speechSupported(item, hardware, isCloud, lang);
  };
  const confirmed = !!selected && supported(selected);
  const blocked = loading || !!error || !confirmed ||
    (mac ? hardware?.ffmpeg_available !== true : hardware?.ffmpeg_available === false);
  // Quick hides unavailable rows. Keep a disabled selected row so the browser never displays the first cloud provider instead.
  let options: Pick<EngineCaps, "id" | "name" | "unavailable">[] | null = engines;
  if (!mac && !confirmed) {
    const name = engine ? `${selected?.name ?? engine} · ${i18n.t("appleSetup.unavailable")}`
      : hardware?.ffmpeg_available === false ? i18n.t("appleSetup.media")
      : engines && hardware ? i18n.t("uxautovoice.none") : i18n.t("appleSetup.choose");
    options = [{ id: engine, name, unavailable: null }];
    if (engines) options.push(...engines.filter(item => item.id !== engine));
  }
  const choose = (id: string) => {
    if (loading || error || !supported({ id })) return false;
    if (mac) {
      try {
        localStorage.setItem(key, id);
        setSaved({ id, error: null });
      } catch (e) {
        setSaved({ id, error: String(e) });
      }
    }
    setPicked(id);
    return true;
  };
  return { ...inventory, engines: options, engine, supported, confirmed, blocked, choose, storageError: mac && saved.error };
}

export type HardwarePresets = {
  presets: {
    id: string; title: string; subtitle: string;
    availability?: { state: "ready" | "unconfirmed" | "unavailable"; reason: string | null; tts: string | null; llm: string | null };
  }[];
  hardware: {
    gpuName: string; totalVramGb: number; totalRamGb: number; hasGpu: boolean; recommended: string; reason: string;
    platform?: string; ffmpeg_available?: boolean; ready_tts?: string[];
  };
  current: string;
};

export function usePresetInventory() {
  const [data, setData] = useState<HardwarePresets | null>(null);
  const [loading, setLoading] = useState(true);
  const [error, setError] = useState<string | null>(null);
  const generation = useRef(0);
  const fetchInventory = useCallback(() => {
    const request = ++generation.current;
    return api.hwPresets().then((next) => {
      if (request !== generation.current) return;
      setData(next);
      return next;
    }).catch((e: unknown) => {
      if (request === generation.current) setError(String(e));
      return undefined;
    }).finally(() => {
      if (request === generation.current) setLoading(false);
    });
  }, []);
  const load = useCallback(() => {
    setLoading(true);
    setError(null);
    return fetchInventory();
  }, [fetchInventory]);
  useEffect(() => {
    void fetchInventory();
    return () => { generation.current++; };
  }, [fetchInventory]);
  return { data, loading, error, load, mac: data?.hardware.platform === "macos-arm64" };
}
const selectionChanged = <T,>(answer: T): T => {
  window.dispatchEvent(new Event(SELECTION_CHANGED));
  return answer;
};

export type JobCheckpoint = { replay?: JobEvent; version: number; firstPass: boolean; interrupted?: boolean };
type JobListener = {
  checkpoint?: JobCheckpoint;
  receive: (event: JobEvent, version: number, displayOnly?: boolean, projection?: JobEvent) => void;
  fail: (error: unknown) => void;
  connection: (problem: JobStreamError | null) => void;
};
// The status bar needs read ordering and clock corrections, neither of which is a new public job event.
type JobCallback = ((event: JobEvent) => void) & { ordered?: JobListener["receive"]; checkpoint?: JobCheckpoint };
const streams = new Map<string, ReturnType<typeof openJobStream>>();
export { i18n as jobI18n };

let progressVersion = 0;

/** Order foreground changes, discovery and stream reads even in the same millisecond. */
export function jobProgressVersion(): number {
  return ++progressVersion;
}

export function jobFailure(error?: string, kind?: JobKind): Error {
  if (error !== "voice_source_changed") return new Error(error ?? i18n.t("common.streamLost"));
  const conflict = new ApiError(error, "");
  conflict.message = i18n.t(kind === "analyze" ? "voices.piecesChanged" : "voices.editConflict");
  return conflict;
}

function validPercentage(value: number): boolean {
  return Number.isFinite(value) && value >= 0 && value <= 100;
}

function validProgressFields(value: JobSnapshot | JobEvent): boolean {
  return (value.stage == null || typeof value.stage === "string") && (value.msg == null || typeof value.msg === "string") &&
    (value.pct == null || validPercentage(value.pct)) && (value.error == null || typeof value.error === "string") &&
    (value.position == null || (Number.isSafeInteger(value.position) && value.position >= 0)) &&
    (value.started_at == null || Number.isFinite(value.started_at)) &&
    (value.created_at == null || Number.isFinite(value.created_at));
}

function validJobEvent(event: JobEvent): boolean {
  if (!event || !["queued", "running", "progress", "done", "error", "cancelled"].includes(event.type) ||
      !validProgressFields(event)) return false;
  const { ignored, parts } = event;
  return (event.block == null || typeof event.block === "string") &&
    (event.component == null || typeof event.component === "string") &&
    (event.downloaded == null || Number.isFinite(event.downloaded)) &&
    (event.total == null || Number.isFinite(event.total)) &&
    (event.resumed == null || typeof event.resumed === "boolean") &&
    (parts == null || (Array.isArray(parts) && parts.every(part =>
      typeof part?.component === "string" && validPercentage(part.pct)))) &&
    (ignored == null || (typeof ignored === "object" && !Array.isArray(ignored) &&
      [ignored.stress, ignored.accent, ignored.phonemes].every(flag => flag == null || typeof flag === "boolean") &&
      (ignored.unknown_tags == null || (Array.isArray(ignored.unknown_tags) && ignored.unknown_tags.every(tag => typeof tag === "string")))));
}

export function validJobSnapshot(value: JobSnapshot): boolean {
  return !!value && typeof value.id === "string" && value.id.length > 0 &&
    ["queued", "running", "done", "error", "cancelled"].includes(value.status) && validProgressFields(value);
}

export function reconcileJobProgress(snapshot: JobSnapshot, started: number): boolean {
  const stream = streams.get(snapshot.id);
  if (!stream) return false;
  return stream.reconcile(snapshot, started);
}

function openJobStream(jobId: string) {
  let es: EventSource | undefined;
  let connectionProblem: JobStreamError | null = null;
  const listeners = new Set<JobListener>();
  const poll = new AbortController();
  let lastEvent = Date.now();
  let sequence = 0;
  let connection = 0;
  let sourceGeneration = 0;
  let checking = false;
  let pendingCheck = false;
  let failures = 0;
  let replay: JobEvent | undefined;
  let version = 0;
  let firstPass = true;
  let interrupted = false;

  function disconnect() {
    if (es) {
      es.onmessage = null;
      es.onopen = null;
      es.onerror = null;
      es.close();
      es = undefined;
    }
  }
  function close() {
    if (poll.signal.aborted) return;
    streams.delete(jobId);
    disconnect();
    poll.abort();
    window.clearInterval(timer);
  }
  function fail(error: unknown) {
    close();
    for (const listener of listeners) {
      if (listener.checkpoint) Object.assign(listener.checkpoint, { replay: structuredClone(replay), version, firstPass, interrupted: true });
      listener.fail(error);
    }
  }
  function progressReplay(event: JobEvent): JobEvent {
    if (!replay || event.type === "queued" || replay.type === "queued" ||
        (event.stage && event.stage !== replay.stage)) return event;
    const type = event.pct == null && replay.pct != null ? replay.type : event.type;
    return { ...event, type, stage: event.stage || replay.stage, pct: event.pct ?? replay.pct, msg: event.msg || replay.msg };
  }
  function receive(event: JobEvent, ticket: number, projection?: JobEvent) {
    failures = 0;
    if (event.type === "done" || event.type === "cancelled" || event.type === "error") close();
    else if (event.stage !== "speech_block_done" && (event.type !== "queued" || !replay || replay.type === "queued")) {
      version = ticket;
      const next = projection ?? progressReplay(event);
      if (replay && replay.type !== "queued") {
        if ((replay.stage && next.stage && replay.stage !== next.stage) ||
            (replay.pct != null && next.pct != null && next.pct < replay.pct)) firstPass = false;
        replay = { ...next, stage: next.stage || replay.stage,
          started_at: firstPass ? next.started_at ?? replay.started_at : undefined };
      } else replay = next;
    }
    // Raw snapshot consumers need a complete projection. Followers journal only supplied text.
    for (const listener of [...listeners]) {
      if (listeners.has(listener)) listener.receive(event, ticket, false, projection);
    }
  }
  function refreshDisplay() {
    if (!replay) return;
    for (const listener of [...listeners]) {
      if (listeners.has(listener)) listener.receive(replay, version, true);
    }
  }
  function correctTiming(event: JobEvent) {
    if (!replay || replay.type === "queued" || !firstPass || (event.stage && event.stage !== replay.stage)) return;
    const start = event.started_at;
    if (start == null || !Number.isSafeInteger(start) || start <= 0 || start > Date.now()) return;
    if (replay.started_at != null && Number.isSafeInteger(replay.started_at) &&
        replay.started_at > 0 && replay.started_at <= Date.now()) return;
    replay = { ...replay, started_at: start };
    return true;
  }
  function livePayload(event: JobEvent) {
    // Display fields are compared after inheritance; clocks are reconciled separately.
    const payload = { ...event, stage: undefined, msg: undefined, pct: undefined,
      position: undefined, started_at: undefined, created_at: undefined };
    return JSON.stringify(payload, (_, value) => {
      if (!value || typeof value !== "object" || Array.isArray(value)) return value;
      return Object.fromEntries(Object.keys(value).sort().map(key => [key, value[key]]));
    });
  }
  function retainUnchanged(event: JobEvent, ticket: number, live = false) {
    if (!replay || (replay.type === "queued") !== (event.type === "queued")) return false;
    if (live && livePayload(event) !== livePayload(replay)) return false;
    const next = progressReplay(event);
    if ((replay.stage || "") !== (next.stage || "") || (replay.msg || "") !== (next.msg || "") ||
        (replay.pct ?? null) !== (next.pct ?? null) || (replay.position ?? null) !== (event.position ?? null)) return false;
    failures = 0;
    version = ticket;
    if (event.type === "queued") replay = { ...replay, created_at: event.created_at ?? replay.created_at };
    else correctTiming(event);
    refreshDisplay();
    return true;
  }
  function reconcile(snapshot: JobSnapshot, started: number, fallback = false) {
    if (!validJobSnapshot(snapshot) || snapshot.id !== jobId) {
      throw new ApiError("invalid_response", "job");
    }
    const event = jobEvent(snapshot);
    if (event.type === "done" || event.type === "error" || event.type === "cancelled") {
      markInterrupted();
      receive(event, started);
      return true;
    }
    const queued = event.type === "queued";
    if (version > started) {
      // A live percentage supersedes the read, not the original stage's server clock.
      if (!queued && correctTiming(event)) refreshDisplay();
      return false;
    }
    if (queued && replay && replay.type !== "queued") return false;
    // A queued snapshot may precede the very first SSE message. That message can
    // already be terminal, without the intervening running transition.
    if (queued) markInterrupted();
    failures = 0;
    if (event.stage === "speech_block_done") return false;
    version = started;
    if (retainUnchanged(event, started)) return false;
    if (queued) {
      receive(event, started);
    } else {
      const meaningful = !!event.stage || !!event.msg || event.pct != null;
      if (replay?.type === "queued" || (!replay && (fallback || !meaningful))) receive(event, started);
      if (!poll.signal.aborted && version === started && meaningful) {
        receive({ ...event, type: "progress" }, started, { ...progressReplay(event), type: "progress" });
      } else if (!meaningful && correctTiming(event)) refreshDisplay();
    }
    return true;
  }
  async function checkStatus(replacement = false) {
    if (checking || poll.signal.aborted) return;
    checking = true;
    const started = sequence;
    const source = connection;
    const physical = sourceGeneration;
    const ticket = jobProgressVersion();
    // Recheck once across a reopen. Only real newer evidence can invalidate that
    // replacement read; a silent socket isn't proof of a healthy service.
    const superseded = () => poll.signal.aborted || started !== sequence || version > ticket;
    const stale = () => superseded() || physical !== sourceGeneration || (!replacement && source !== connection);
    const deadline = AbortSignal.timeout(5_000);
    try {
      const r = await fetch(`${BASE}/jobs/${jobId}`, { signal: AbortSignal.any([poll.signal, deadline]) });
      if (stale()) return;
      if (r.status === 404 && source === connection) {
        fail(new JobStreamError(i18n.t("common.streamLost")));
        return;
      }
      // A proxy response is not a job error. Never pass its body to the activity journal.
      if (!r.ok) throw new ApiError(`http_${r.status}`, "");
      const snap = await j<JobSnapshot>(r);
      if (stale()) return;
      // Only the single-job endpoint identifies a compact voice conflict without an id.
      if (snap?.id === undefined && snap?.status === "error" && snap.error === "voice_source_changed" &&
          (snap.kind === "analyze" || snap.kind === "voice_transcript" || snap.kind === "voice_clean")) {
        snap.id = jobId;
      }
      reconcile(snap, ticket, true);
      pendingCheck = false;
    } catch (e) {
      // A deadline measures silence across sockets, not a response from an obsolete socket.
      const timedOut = deadline.aborted || (e instanceof Error && e.name === "TimeoutError");
      if ((timedOut ? !superseded() : !stale()) && ++failures >= 3) {
        const detail = e instanceof Error && !(e instanceof SyntaxError) && !(e instanceof ApiError) ? e.message : "";
        fail(new JobStreamError(i18n.t("common.streamLost") + (detail ? `: ${detail}` : "")));
      }
    } finally {
      checking = false;
      if (pendingCheck && !poll.signal.aborted) {
        pendingCheck = false;
        void checkStatus(true);
      }
    }
  }
  const timer = window.setInterval(() => {
    if (!es) connect();
    if (Date.now() - lastEvent >= 5_000) void checkStatus();
  }, 5_000);
  function onMessage(m: MessageEvent) {
    if (poll.signal.aborted) return;
    pendingCheck = false;
    sequence++;
    lastEvent = Date.now();
    try {
      const event = JSON.parse(m.data) as JobEvent;
      if (!validJobEvent(event)) {
        throw new ApiError("invalid_response", "job event");
      }
      const ticket = jobProgressVersion();
      if (event.stage !== "speech_block_done" && retainUnchanged(event, ticket, true)) return;
      receive(event, ticket);
    } catch (error) {
      const detail = error instanceof SyntaxError ? "" : `: ${error instanceof Error ? error.message : String(error)}`;
      fail(new JobStreamError(i18n.t("common.streamLost") + detail));
    }
  }
  function markInterrupted() {
    interrupted = true;
    for (const listener of listeners) {
      if (listener.checkpoint) listener.checkpoint.interrupted = true;
    }
  }
  function newConnection() {
    connection++;
    // Coalesce a replacement read rather than losing every poll to the reconnect interval.
    pendingCheck = checking;
  }
  function connect() {
    try {
      const source = new EventSource(`${BASE}/jobs/${jobId}/events`);
      sourceGeneration++;
      // A GET started by the previous source cannot settle the replacement, even before its first message.
      newConnection();
      es = source;
      source.onmessage = event => { if (es === source) onMessage(event); };
      source.onerror = () => {
        if (es !== source) return;
        markInterrupted();
        // CONNECTING retries automatically; CLOSED needs a new source on the next tick.
        if (source.readyState === 2) disconnect();
        else source.onopen = () => { if (es === source) newConnection(); };
        if (checking) pendingCheck = true;
        else void checkStatus();
      };
      connectionProblem = null;
    } catch (error) {
      markInterrupted();
      connectionProblem = new JobStreamError(`${i18n.t("common.streamLost")}: ${error instanceof Error ? error.message : String(error)}`);
    }
    for (const listener of listeners) listener.connection(connectionProblem);
  }
  connect();
  return {
    reconcile,
    add(listener: JobListener) {
      // The logical subscription can outlive the EventSource and its polling timer.
      const saved = listener.checkpoint;
      if (saved && interrupted) saved.interrupted = true;
      if (saved?.replay && (!replay || saved.version > version)) {
        replay = structuredClone(saved.replay);
        version = saved.version;
        firstPass = saved.firstPass;
      }
      listeners.add(listener);
      if (connectionProblem) listener.connection(connectionProblem);
      if (replay && listeners.has(listener)) listener.receive(replay, version);
    },
    remove(listener: JobListener) {
      listeners.delete(listener);
      if (!listeners.size) close();
    },
  };
}

let detailedReaders = 0;
export function requestSetupDetails() {
  detailedReaders++;
  return () => { detailedReaders--; };
}

export type DictionaryAction = { id: string; version: string; sha256: string }
  | { id: string; attempt: number; action: "cancel" };

declare global {
  interface Window {
    __SPEECH_DICTIONARIES__?: (action: DictionaryAction | null) => Promise<unknown>;
  }
}

export const api = {
  dictionaryRequest(action: DictionaryAction | null) {
    if (!window.__SPEECH_DICTIONARIES__) return Promise.reject("acting_unavailable");
    return window.__SPEECH_DICTIONARIES__(action);
  },
  capabilities: () => getJson<Capabilities>("/engine/capabilities"),
  setupReadiness: (inventory=false) => fetch(`${BASE}/setup/status?startup=${inventory ? 2 : 1}`,
    { headers: POLLED, signal: AbortSignal.timeout(100_000) }).then(j<Pick<SetupStatus, "ready"> & {components?:SetupComponent[]; units?:string[]; changed?:string[]; revision?:number; updating?:boolean; retired?:{path:string;size:number}[]}>),
  setupStatus: async (poll?: SetupStatus) => {
    const active = poll?.active;
    if (poll?.queue && active && (active.status === "downloading" || active.status === "paused")) {
      const delta = await fetch(`${BASE}/setup/status?progress=1`,
        { headers: POLLED, signal: AbortSignal.timeout(10_000) }).then(j<Pick<SetupStatus, "active" | "queue">>);
      // Pausing doesn't publish files. A full inventory here can time out
      // while we are checking partial downloads and leave Pause stuck on screen.
      const current = poll.queue.items.findLast(item => item.id === active.id && item.status === active.status);
      if (current && delta.active?.id === current.id &&
          (delta.active.status === "downloading" || delta.active.status === "paused") &&
          delta.queue?.items.some(item => item.id === current.id &&
            (item.attempt === current.attempt || (current.status === "paused" && item.attempt === current.attempt + 1)) &&
            item.status === delta.active?.status)) {
        return { ...poll, active: delta.active, queue: delta.queue };
      }
    }
    // Unlike the in-memory queue, an inventory validates on-disk chunks
    // before crediting them as resumable. Allow the same time as a transfer scan.
    return fetch(`${BASE}${detailedReaders ? "/setup/status" : "/setup/status?summary=1"}`,
      { headers: POLLED, signal: AbortSignal.timeout(100_000) }).then(j<SetupStatus>);
  },
  retireVerified: (retire:string[]) => setupPost<{freedBytes:number}>("/setup/download",{retire}),
  setupDownload: (ids: string[]) => setupPost<{ download: DownloadJob }>("/setup/download", { ids }),
  setupRequirement: (requirement: string, target?: string) => setupPost<{ download: DownloadJob }>("/setup/download", { requirement }, target),
  resumeRequirement: (resume: string) => setupPost<{ download: DownloadJob }>("/setup/download", { resume }),
  setupCancel: () => setupPost<{ paused: boolean }>("/setup/cancel", {}),   // пауза: скачанное остаётся, «Продолжить» докачивает
  setupQueueAction: (job: QueueJob, action: QueueAction) => setupPost<{ download: DownloadJob }>(
    action === "pause" || action === "cancel" ? "/setup/cancel" : "/setup/download",
    { id: job.id, attempt: job.attempt, action },
  ),
  setupRemove: (ids: string[]) => setupPost<{ removed: string[]; freedBytes: number; errors: string[]; status: SetupStatus }>("/setup/remove", { ids }),
  setupOpenModels: () => setupPost<{ path: string }>("/setup/open-models", {}),
  hwSnapshot: () => getPolled<HwSnapshot>("/hw/snapshot"),
  setupBrowse: (id?: string) => setupPost<ImportResult & { picked: boolean }>("/setup/browse", id ? { id } : {}),
  fonts: () => getJson<{ fonts: Record<string, string> }>("/fonts"),
  setOpts: (edit: Partial<ModelStack>) =>
    fetch(`${BASE}/engine/opts`, { method: "PATCH", headers: JSON_HEADERS, body: JSON.stringify(edit) }).then(j<{ models: ModelStack }>),
  // Сделать вариант модели (квант) активным: id компонента настроек -> пишет models/active.json на бэке.
  selectModel: (id: string) => postJson<Selection>("/engine/select", { id }).then(selectionChanged),
  // Прямая установка слота выбора (движок/модель/квант ASR) без скачивания: {key,value} -> active.json.
  setSelection: (key: string, value: string) => postJson<Selection>("/engine/select", { key, value }).then(selectionChanged),
  // Облачные модели (OpenRouter): проверка ключа + фильтрованный каталог по модальности (llm/vision/tts).
  openrouterVerify: (key: string) => postJson<{ ok: boolean; data?: { label?: string; limit?: number; usage?: number }; error?: unknown }>("/engine/openrouter/verify", { key }),
  // Ключ OpenRouter: сервер отдаёт только «задан ли» и источник; PUT сначала проверяет ключ в OpenRouter.
  openrouterSettings: () => getJson<OpenRouterSettings>("/engine/openrouter/settings"),
  hfSettings: () => getJson<HfSettings>("/engine/huggingface/settings"),
  saveHfKey: (api_key: string) => sendCoded<HfSettings>("PUT", "/engine/huggingface/settings", { api_key }),
  allowHfMirror: (mirror_allowed: boolean) => sendCoded<HfSettings>("PUT", "/engine/huggingface/settings", { mirror_allowed }),
  deleteHfKey: () => sendCoded<HfSettings>("DELETE", "/engine/huggingface/settings"),
  googleSettings: () => getJson<OpenRouterSettings>("/engine/google/settings"),
  saveGoogleKey: (apiKey: string) => sendCoded<OpenRouterSettings>("PUT", "/engine/google/settings", { api_key: apiKey }),
  deleteGoogleKey: () => sendCoded<OpenRouterSettings>("DELETE", "/engine/google/settings"),
  googleModels: () => getJson<{models: {name:string;displayName?:string;supportedGenerationMethods?:string[]}[]}>("/engine/google/models"),
  saveOpenrouterKey: (apiKey: string) => sendCoded<OpenRouterSettings>("PUT", "/engine/openrouter/settings", { api_key: apiKey }),
  deleteOpenrouterKey: () => sendCoded<OpenRouterSettings>("DELETE", "/engine/openrouter/settings"),
  // Прокси: адрес без пароля + флаг. password: нет поля — оставить сохранённый, null — удалить, строка — заменить.
  proxySettings: () => getJson<ProxySettings>("/engine/proxy/settings"),
  saveProxy: (form: { mode?: ProxyMode; kind?: ProxyKind; url?: string; password?: string | null }) => sendCoded<ProxySettings>("PUT", "/engine/proxy/settings", form),
  // Источник загрузки huggingface.co: PUT /settings/hf-mirror {source}.HF_ENDPOINT всегда перекрывает сохранённое.
  hfMirror: async ():Promise<HfMirrorState> => {
    const { mirror_active } = await getJson<HfSettings>("/engine/huggingface/settings");
    return { hf_mirror: mirror_active ? "mirror" : "official", applied: true };
  },
  setHfMirror: (source: HfMirror) => sendCoded<HfMirrorState>("PUT", "/settings/hf-mirror", { source }),
  // Каталог OpenRouter (кэш на сервере, ключ не нужен): модели стадии, сводка, обновление из сети.
  openrouterModels: (kind: OrModelKind) => getJson<{ models: OrModel[]; refreshed_at: number }>(`/engine/openrouter/models?kind=${kind}`),
  openrouterCatalog: () => getJson<OrCatalog>("/engine/openrouter/catalog"),
  refreshOpenrouterCatalog: () => postJson<OrCatalog>("/engine/openrouter/catalog/refresh", {}),
  // Локальный OpenAI-совместимый сервер: модели по адресу (через сервер студии) и ключ (только «задан ли»).
  // Ключ принадлежит адресу, для которого его сохранили: на другой адрес сервер студии его не отправит.
  serverModels: (url: string) => getCoded<{ models: string[] }>(`/engine/server/models?url=${encodeURIComponent(url)}`),
  serverKey: (url: string) => getJson<{ configured: boolean }>(`/engine/server/key?url=${encodeURIComponent(url)}`),
  saveServerKey: (apiKey: string, url: string) => sendCoded<{ configured: boolean }>("PUT", "/engine/server/key", { api_key: apiKey, url }),
  deleteServerKey: (url: string) => sendCoded<{ configured: boolean }>("DELETE", `/engine/server/key?url=${encodeURIComponent(url)}`),
  // Голоса TTS-модели с полом/возрастом/русским (встроенный справочник) — для дропдауна + автокастинга.
  openrouterVoices: (model: string) => getJson<{ voices: { name: string; gender: string; age: string; ru: boolean }[]; supportsRussian: boolean | null }>(`/engine/openrouter/voices?model=${encodeURIComponent(model)}`),
  // Прокси: проверить связность до HF (закачка моделей) и OpenRouter при таком режиме/адресе — до сохранения.
  proxyTest: (form: { mode: ProxyMode; kind: ProxyKind; url: string; password?: string }) => postJson<ProxyProbe>("/engine/proxy/test", form),
  // Пресеты железа: список + детект GPU/VRAM + рекомендация; применение пишет кванты/облако в active.json.
  hwPresets: () => getJson<HardwarePresets>("/engine/presets"),
  applyPreset: (id: string) => postJson<{ ok: boolean; id: string; applied: { key: string; value: string }[] }>("/engine/preset", { id }).then(selectionChanged),
  voices: () => getCoded<VoiceListing>("/voices"),
  // Дефолты запуска дубляжа (форма стартового экрана) хранит сервис: одни на все окна и агента.
  launchDefaults: () => getJson<LaunchDefaultsState>("/settings/launch"),
  saveLaunchDefaults: (patch: Partial<LaunchDefaults>) =>
    fetch(`${BASE}/settings/launch`, { method: "PATCH", headers: JSON_HEADERS, body: JSON.stringify(patch) }).then(j<LaunchDefaultsState>),
  appPaths: () => getJson<AppPaths>("/app/paths"),
  // Отвечает ли сервис вообще: любой HTTP-ответ — да; false — только сетевая ошибка (на порту никого).
  serverReachable: () => fetch(`${BASE}/health`, { cache: "no-store" }).then(() => true, (e: unknown) => {
    if (e instanceof TypeError) return false;
    throw e;
  }),
  recordDevices: () => getJson<{ devices: string[] }>("/record/devices"),
  recordLevel: () => getPolled<{ level: number }>("/record/level"),
  recordStart: (name: string, device?: string) => postJson<{ ok: true; name: string; session_id: string } | { ok: false; error?: string }>("/record/start", { name, device }),
  recordStop: (opts: { session_id: string; clean?: boolean; transcribe: boolean }) => postCoded<VoiceListing & { name: string; job_id: string | null; level_problem?: string | null; processing_problem?: string | null }>("/record/stop", opts),
  voicesDownloadPack: () => fetch(`${BASE}/voices/download-pack`, { method: "POST" }).then(j<{ job_id: string }>),
  voicesCatalog: () => getCoded<VoiceCatalogSnapshot>("/voices/catalog"),
  voicesGet: (name: string, revision?: string) =>
    postJson<{ ok: boolean; voices?: VoiceEntry[]; error?: string }>("/voices/get", { name, revision }),
  voiceSampleUrl: (name: string, original = false, rev: number | string = 0) => `${BASE}/voices/sample?name=${encodeURIComponent(name)}${original ? "&original=1" : ""}&rev=${encodeURIComponent(rev)}`,
  voicePhotoUrl: (name: string, rev: number) => `${BASE}/voices/photo?name=${encodeURIComponent(name)}&rev=${rev}`,
  voicesRename: (from: string, to: string) => postCoded<VoiceListing>("/voices/rename", { from, to }),
  voicesDelete: (name: string) => postCoded<VoiceListing>("/voices/delete", { name }),
  voicesDeleteMany: (names: string[]) => postCoded<VoiceListing & { deleted: string[] }>("/voices/delete", { names }),
  voiceSetCard: (name: string, card: Partial<VoiceCard>, expected_revision?: string) => postCoded<{ voice: VoiceEntry }>("/voices/card", { name, card, expected_revision }),
  voiceSetTranscript: (name: string, text: string, expected_revision?: string) => postCoded<{ voice: VoiceEntry }>("/voices/transcript", { name, text, expected_revision }),
  voiceAsrOptions: (name: string, signal?: AbortSignal) =>
    fetch(`${BASE}/voices/asr-options?name=${encodeURIComponent(name)}`, { signal }).then(coded<ReferenceOptions>),
  voiceTranscribe: (name: string, asr?: string) => postCoded<{ job_id: string }>("/voices/transcribe", { name, asr }),
  voiceClean: (name: string) => postCoded<{ job_id: string }>("/voices/clean", { name }),
  voiceDenoise: (name: string, db: number) => postCoded<{ job_id: string }>("/voices/denoise", { name, db }),
  voiceDesign: (description: string, sample: string, lang: string, count: number) => postCoded<{ job_id: string }>("/voices/design", { description, sample, lang, count }),
  voiceDesignSampleUrl: (id: string, k: number) => `${BASE}/voices/design/sample?id=${encodeURIComponent(id)}&k=${k}`,
  voiceDesignKeep: (body: { id: string; k: number; name: string; description: string; sample: string; lang: string }) => postCoded<{ voice: VoiceEntry }>("/voices/design/keep", body),
  voiceTransfer: (...args: [source: string, lang: string, text: string, choice?: TransferChoice] | [ConversionRequest]) => {
    const [source, lang, text, choice] = args;
    return postCoded<{ job_id: string }>("/voices/transfer",
      typeof source === "string" ? { source, lang, text, ...choice } : source);
  },
  voiceTransferSampleUrl: (id: string) => `${BASE}/voices/transfer/sample?id=${encodeURIComponent(id)}`,
  voiceTransferReference: (body: TransferReferenceRequest) => postCoded<TransferReference>("/voices/transfer/reference", body),
  voiceTransferReveal: async (ids: TransferReveal["ids"], signal: AbortSignal): Promise<TransferReveal> => {
    const [first, second] = ids;
    if (!first.trim() || !second.trim() || first === second) throw new ApiError("invalid_request", "ids");
    const result = await fetch(`${BASE}/voices/transfer/reveal`, {
      method: "POST", headers: JSON_HEADERS, body: JSON.stringify({ ids }), signal, cache: "no-store",
    }).then(coded<TransferReveal>);
    const scores = result?.wespeaker;
    if (!Array.isArray(result?.ids) || result.ids.length !== 2 || result.ids[0] !== first || result.ids[1] !== second ||
        !Array.isArray(result.modes) || result.modes.length !== 2 ||
        !result.modes.every(mode => mode === "timbre" || mode === "ref_text") ||
        typeof result.comparable !== "boolean" ||
        (scores !== undefined && (!Array.isArray(scores) || scores.length > 2 ||
          !scores.every(item => ids.includes(item?.id) && Number.isFinite(item.score)) ||
          new Set(scores.map(item => item.id)).size !== scores.length))) {
      throw new ApiError("invalid_response", "reveal");
    }
    return result;
  },
  voiceTransferAudio: async (id: string, kind: "reference" | "sample", signal: AbortSignal): Promise<Blob> => {
    const url = kind === "reference"
      ? `${BASE}/voices/transfer/reference?reference_id=${encodeURIComponent(id)}`
      : api.voiceTransferSampleUrl(id);
    const response = await apiFetch(url, { signal, cache: "no-store" });
    if (!response.ok) return coded<never>(response);
    return response.blob();
  },
  voiceTransferKeep: (id: string, name: string, link?: { variant_of: string; variant: string }, binding?: TransferBinding) =>
    postCoded<{ voice: VoiceEntry }>("/voices/transfer/keep", { id, name, ...link, ...binding }),
  voiceRestore: (name: string) => postCoded<{ voice: VoiceEntry }>("/voices/restore", { name }),
  /** The reference's loudness; `measure` only measures it, otherwise it is brought to -20 LUFS (the original kept). */
  voiceLevel: (name: string, measure: boolean) => postCoded<{ name: string; lufs: number; quiet: boolean }>("/voices/level", { name, measure }),
  voiceRefCandidates: (name: string, source?: "current" | "original" | "auto") =>
    postCoded<ReferencePieces>("/voices/ref-candidates", { name, source }),
  voiceRefSelect: (name: string, source: "current" | "original" | "auto", asr?: string) =>
    postCoded<{ job_id: string }>("/voices/ref-select", { name, source, asr }),
  voiceRefApply: (name: string, start: number, end: number, opts?: ReferenceApply | { expected_voice_revision: string }) => {
    const body = { name, start, end };
    if (!opts) return postCoded<{ voice: VoiceEntry }>("/voices/ref-apply", body);
    if ("expected_voice_revision" in opts) {
      const { expected_voice_revision } = opts;
      if (!expected_voice_revision) throw new ApiError("voice_source_changed", "");
      return postCoded<{ voice: VoiceEntry }>("/voices/ref-apply", { ...body, expected_voice_revision });
    }
    const { source, expected_revision, keep_as, job_id, index } = opts;
    if ((job_id !== undefined || index !== undefined) && (!job_id?.trim() || index === undefined || !Number.isSafeInteger(index) || index < 0)) {
      throw new ApiError("invalid_request", "job_id/index");
    }
    return postCoded<{ voice: VoiceEntry }>("/voices/ref-apply", { ...body, source, expected_revision, keep_as, job_id, index });
  },
  voiceImport: (files: File[], opts: { name?: string; clean: boolean; transcribe: boolean }) => {
    const form = new FormData();
    if (opts.name) form.append("name", opts.name);
    form.append("clean", opts.clean ? "1" : "0");
    form.append("transcribe", opts.transcribe ? "1" : "0");
    for (const f of files) form.append("file", f, f.name);
    return fetch(`${BASE}/voices/import`, { method: "POST", body: form }).then(coded<{ names: string[]; jobs: ({ job_id: string } | { error: unknown })[] }>);
  },
  voicePhoto: (name: string, file: File) => {
    const form = new FormData();
    form.append("name", name);
    form.append("file", file, file.name);
    return fetch(`${BASE}/voices/photo`, { method: "POST", body: form }).then(coded<{ voice: VoiceEntry }>);
  },
  voicesExport: async (names: string[]): Promise<Blob> => {
    const r = await fetch(`${BASE}/voices/export`, { method: "POST", headers: JSON_HEADERS, body: JSON.stringify({ names }) });
    if (!r.ok) return coded<never>(r);
    return r.blob();
  },
  voicesImportZip: (file: File) => {
    const form = new FormData();
    form.append("file", file, file.name);
    return fetch(`${BASE}/voices/import-zip`, { method: "POST", body: form }).then(coded<{ added: string[]; already: string[] }>);
  },
  speakerVoice: (pid: string, speaker: string, name: string) => sendCoded<{ ok: boolean; name: string; voices: string[] }>("POST", `/projects/${pid}/speaker-voice`, { speaker, name }),
  // Слоты голосов из библиотеки (#114): раздать голоса по спикерам по полу/приоритету. Пустые списки -> клон.
  voiceSlots: (pid: string, slots: { male: string[]; female: string[] }) =>
    postJson<{ ok: boolean; speakers: Record<string, { voice: string | null; gender: string | null; f0: number | null }> }>(`/projects/${pid}/voice-slots`, slots),
  presets: () => getJson<{ presets: Record<string, Record<string, unknown>>; reveals: string[] }>("/presets"),
  createProject: (file: File, subs?: File | null) => {
    const fd = new FormData(); fd.append("file", file);
    if (subs) fd.append("subs", subs);   // готовые субтитры (SRT/ASS) -> analyze возьмёт текст+тайминг вместо ASR
    return fetch(`${BASE}/projects`, { method: "POST", body: fd }).then(j<{ project_id: string; imported_subs?: boolean }>);
  },
  analyze: (pid: string, tgt_lang: string, mode = "auto", src_lang = "auto", subs = "auto", rewrite = "", burn = true, detect = true, importTranslated = false, translateStyle = "", casting = false, castingRef = "", contentType = "auto", alignSubs = false, post: AnalyzePost = {}, speakerCount = 0) =>
    fetch(`${BASE}/projects/${pid}/analyze?tgt_lang=${tgt_lang}&mode=${mode}&src_lang=${src_lang}&subs=${subs}&rewrite=${encodeURIComponent(rewrite)}&burn=${burn ? 1 : 0}&detect=${detect ? 1 : 0}&import_translated=${importTranslated ? 1 : 0}&translate_style=${encodeURIComponent(translateStyle)}&casting=${casting ? 1 : 0}&casting_ref=${encodeURIComponent(castingRef)}&content_type=${encodeURIComponent(contentType)}&align_subs=${alignSubs ? 1 : 0}&speaker_count=${speakerCount}${analyzePostQuery(post)}`, { method: "POST" }).then(j<{ job_id: string }>),
  // Кастинг персонажей (#115): список найденных персонажей (аватар+пол+голос+реплики) / сохранение правок.
  casting: (pid: string) => getJson<{ characters: Character[] }>(`/projects/${pid}/casting`),
  castingAvatarUrl: (pid: string, id: string) => `${BASE}/projects/${pid}/casting/avatar?id=${encodeURIComponent(id)}`,
  castingVoiceUrl: (pid: string, id: string) => `${BASE}/projects/${pid}/casting/voice?id=${encodeURIComponent(id)}`,   // wav образца голоса персонажа (<audio>/new Audio)
  setCasting: (pid: string, characters: { id: string; name: string; speech_note: string; dub_voice: string | null }[]) =>
    postJson<{ ok: boolean; characters: Character[] }>(`/projects/${pid}/casting`, { characters }),
  // Библиотека кастингов (#115): сохранить текущий кастинг проекта как именованный профиль и применить его
  // к другому ролику через analyze(..., casting_ref=<slug>). Профили переживают проекты (общая база актёров).
  castingLibrary: () => getJson<{ casts: { slug: string; name: string; char_count: number }[] }>("/casting/library"),
  saveCastingToLibrary: (pid: string, name: string) => postJson<{ slug: string }>(`/projects/${pid}/casting/library`, { name }),
  deleteCastingLibrary: (slug: string) => fetch(`${BASE}/casting/library/${encodeURIComponent(slug)}`, { method: "DELETE" }).then(j<{ ok: boolean }>),
  castingLibraryAvatarUrl: (slug: string, id: string) => `${BASE}/casting/library/${encodeURIComponent(slug)}/avatar?id=${encodeURIComponent(id)}`,
  // Глоссарий проекта и профиля сериала (библиотека кастингов); «Собрать из текста» — джоба с кандидатами в итоге.
  glossary: (pid: string) => getJson<ProjectGlossary>(`/projects/${pid}/glossary`),
  glossaryTsv: (pid: string) => fetch(`${BASE}/projects/${pid}/glossary?format=tsv`).then(async (r) => { if (!r.ok) throw new Error(`${r.status} ${await r.text()}`); return r.text(); }),
  saveGlossary: (pid: string, body: GlossaryPut) => sendCoded<ProjectGlossary>("PUT", `/projects/${pid}/glossary`, body),
  extractGlossary: (pid: string) => postJson<{ job_id: string }>(`/projects/${pid}/glossary/extract`, {}),
  seriesGlossary: (slug: string) => getJson<{ slug: string; entries: GlossaryEntry[] }>(`/casting/library/${encodeURIComponent(slug)}/glossary`),
  saveSeriesGlossary: (slug: string, body: GlossaryPut) =>
    sendCoded<{ slug: string; entries: GlossaryEntry[] }>("PUT", `/casting/library/${encodeURIComponent(slug)}/glossary`, body),
  listProjects: () => getJson<{ projects: ProjectListing[] }>("/projects"),   // недавние/сохранённые проекты для экрана «Открыть»
  getProject: (pid: string) => getJson<Project>(`/projects/${pid}`),
  deleteProject: (pid: string) => fetch(`${BASE}/projects/${pid}`, { method: "DELETE" }).then(j<{ ok: boolean }>),   // удалить проект (стирает workspace/<pid>) — кнопка в «Недавних»
  // undo/redo: та же очередь, что у patch(). base — ревизия, на которой снят снимок (без неё — последняя известная
  // окну). Если после неё проект сохранял кто-то, кроме этого окна, сервер его не перезапишет: ApiError project_changed.
  putProject: (pid: string, project: Project, base?: number) =>
    _chain(() => fetch(`${BASE}/projects/${pid}`, {
      method: "PUT", headers: base === undefined ? JSON_HEADERS : { ...JSON_HEADERS, [REV_HEADER]: String(base) }, body: JSON.stringify(project),
    }).then(coded<Project>)),
  patch: (pid: string, edit: Record<string, unknown>) =>   // run after the previous patch settles (ok or failed)
    _chain(() => fetch(`${BASE}/projects/${pid}`, { method: "PATCH", headers: JSON_HEADERS, body: JSON.stringify(edit) }, true).then(j<Project>)),
  alignProject: (pid: string) => fetch(`${BASE}/projects/${pid}/align`, { method: "POST" }).then(j<{ job_id: string; project_id: string }>),
  render: (pid: string) => fetch(`${BASE}/projects/${pid}/render`, { method: "POST" }).then(j<{ job_id: string }>),
  // Экспорт-уровень мультиязыка: клон отредактированного проекта на язык lang (наследует раскладку/стиль/
  // блюр/титры + клон голоса), ре-перевод текста + рендер одним джобом. -> новый project_id + job_id.
  exportLang: (pid: string, lang: string) => fetch(`${BASE}/projects/${pid}/export-lang?lang=${encodeURIComponent(lang)}`, { method: "POST" }).then(j<{ job_id: string; project_id: string }>),
  // #122: смена режима из транскрипта — перевод готовых сегментов на lang + смена режима, БЕЗ повторного ASR.
  retranslate: (pid: string, lang: string, mode: string) => fetch(`${BASE}/projects/${pid}/retranslate?lang=${encodeURIComponent(lang)}&mode=${encodeURIComponent(mode)}`, { method: "POST" }).then(j<{ job_id: string; project_id: string }>),
  dubAudio: (pid: string) => fetch(`${BASE}/projects/${pid}/dub-audio`, { method: "POST" }).then(j<{ job_id: string }>),   // сгенерить только озвучку (без сборки видео) — слушать дуб в редакторе
  // Сократить перевод реплик под слот (джоба shorten): названные строки или все, что не влезают.
  shorten: (pid: string, target: { ids: string[] } | { all_over: true }) => postJson<{ job_id: string }>(`/projects/${pid}/shorten`, target),
  takes: (pid: string, id: string) => getJson<Takes>(`/projects/${pid}/segments/${encodeURIComponent(id)}/takes`),
  takeAudioUrl: (pid: string, id: string, n: number) => `${BASE}/projects/${pid}/segments/${encodeURIComponent(id)}/takes/${n}/audio`,
  remix: (pid: string, instruction: string) =>
    fetch(`${BASE}/projects/${pid}/remix?instruction=${encodeURIComponent(instruction)}`, { method: "POST" }).then(j<{ job_id: string }>),
  previewUrl: (pid: string, t: number, rev = 0, lowres = false) => `${BASE}/projects/${pid}/preview?t=${t}&rev=${rev}${lowres ? "&lr=1" : ""}`,   // lr=1 при плее -> низкое разрешение на больших видео (быстрее)
  originalUrl: (pid: string, t: number) => `${BASE}/projects/${pid}/original?t=${t}`,
  waveform: (pid: string) => getJson<{ peaks: number[] }>(`/projects/${pid}/waveform`),
  outputUrl: (pid: string) => `${BASE}/projects/${pid}/output`,
  openOutput: (pid: string) => fetch(`${BASE}/projects/${pid}/open`, { method: "POST" }).then(j<{ ok: boolean }>),   // открыть output.mp4 в системном плеере (нативный webview не открывает target=_blank)
  reveal: (pid: string, name: string) => postJson<{ ok: boolean }>(`/projects/${pid}/reveal`, { name }),   // показать файл в проводнике с выделением
  saveText: (pid: string, name: string, text: string) => postJson<{ ok: boolean; path: string }>(`/projects/${pid}/save-text`, { name, text }),   // записать SRT/TXT в каталог проекта + reveal (webview не качает blob)
  pickFolder: () => postJson<{ dir: string | null }>("/pick-folder", {}),   // нативный диалог выбора папки (batch-экспорт в одну папку)
  saveOutput: (pid: string, dir: string, name: string) => postJson<{ ok: boolean; path?: string }>(`/projects/${pid}/save-output`, { dir, name }),   // копия готового output в dir под именем оригинала
  dubUrl: (pid: string, rev = 0) => `${BASE}/projects/${pid}/dub?rev=${rev}`,   // playable dubbed video (frames + dub audio)
  // Джобы: активные и недавние по проекту (+ его job.json), снапшот, отмена, продолжение с места остановки.
  jobs: (pid: string, signal?: AbortSignal) => fetch(`${BASE}/jobs?pid=${encodeURIComponent(pid)}`, { signal })
    .then(j<{ jobs: JobSnapshot[]; project_job: ProjectJob | null }>).then(answer => {
      if (!Array.isArray(answer?.jobs) || !answer.jobs.every(validJobSnapshot)) throw new ApiError("invalid_response", "jobs");
      return answer;
    }),
  job: (jobId: string) => getJson<JobSnapshot>(`/jobs/${jobId}`),
  // Long-poll: снапшот при завершении джобы или через `secs` (≤55); null — джобы уже нет в истории.
  waitJob: (jobId: string, secs: number) => fetch(`${BASE}/jobs/${jobId}?wait=${secs}`).then((r) => (r.status === 404 ? null : j<JobSnapshot>(r))),
  cancelJob: (jobId: string) => fetch(`${BASE}/jobs/${jobId}/cancel`, { method: "POST", signal: AbortSignal.timeout(10_000) }).then(coded<{ id: string; status: "cancelling" | "cancelled" }>),
  resumeProject: (pid: string) => fetch(`${BASE}/projects/${pid}/resume`, { method: "POST" }).then(j<{ job_id: string; kind: string; project_id: string }>),
  // MCP-сервер студии: адрес для подключения агента и его статус для раздела настроек «Агент (MCP)».
  mcpUrl: () => `${BASE || window.location.origin}/mcp`,
  mcpStatus: () => getPolled<McpStatus>("/mcp/status"),
  // SSE job progress -> onEvent per message; resolves on done, rejects on error
  // signal: the watcher went away (unmount, project switch) — the stream closes, the promise rejects with AbortError.
  watchJob: (jobId: string, onEvent: JobCallback, signal?: AbortSignal, onConnection?: JobListener["connection"]) =>
    new Promise<unknown>((resolve, reject) => {
      if (signal?.aborted) { reject(new DOMException("aborted", "AbortError")); return; }
      const stream = streams.get(jobId) ?? openJobStream(jobId);
      streams.set(jobId, stream);
      let finished = false;
      const finish = (settle: () => void) => {
        if (finished) return;
        finished = true;
        stream.remove(listener);
        signal?.removeEventListener("abort", abort);
        settle();
      };
      const abort = () => finish(() => reject(new DOMException("aborted", "AbortError")));
      const receive: JobListener["receive"] = (event, version, displayOnly, projection) => {
        try {
          if (onEvent.ordered) onEvent.ordered(structuredClone(event), version, displayOnly);
          else if (!displayOnly) onEvent(structuredClone(projection ?? event));
        } catch (e) {
          finish(() => reject(e));
          return;
        }
        if (event.type === "done") finish(() => resolve(structuredClone(event.result)));
        else if (event.type === "error") finish(() => reject(jobFailure(event.error, event.kind)));
        else if (event.type === "cancelled") finish(() => reject(new JobCancelledError()));
      };
      const listener: JobListener = {
        checkpoint: onEvent.checkpoint,
        receive, fail: error => finish(() => reject(error)),
        connection: problem => {
          try { onConnection?.(problem); } catch (error) { finish(() => reject(error)); }
        },
      };
      signal?.addEventListener("abort", abort, { once: true });
      stream.add(listener);
    }),
};

// created — рождение каталога проекта (секунды эпохи); null, если ФС его не хранит.
export type ProjectListing = ProjectSummary & { created: number | null };
export type LaunchDefaults = {
  audio: "nodub" | "dub" | "voiceover" | "transcribe";
  subs: "none" | "transcribe" | "translate" | "bilingual";
  burn: boolean; detect_text: boolean;
  src_lang: string; tgt_lang: string | null;   // tgt_lang null — язык интерфейса окна
  speaker_count: number;
  casting: boolean; casting_ref: string; content_type: "auto" | "real" | "anime";
  vo_gain_db: number;
  tr_style: "" | "technical" | "literary" | "casual" | "custom"; tr_style_custom: string;
  sub_blur: boolean; keep_orig: boolean; container: "mp4" | "mkv";
  voice_src: "clone" | "library"; voice_slots_m: string[]; voice_slots_f: string[];
};
export type LaunchDefaultsState = { defaults: LaunchDefaults; saved: boolean };
export type AppPaths = { data_dir: string; projects_dir: string; models_dir: string };
