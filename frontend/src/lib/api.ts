import i18n from "./i18n";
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
export type Capabilities = {
  device: string; tts_quant: string; asr_model: string; asr_label: string; ffmpeg: boolean;
  languages: string[]; voice_modes: string[]; models?: ModelStack; llm_provider?: LlmProviderKind; tts_provider?: "local" | "openrouter" | "google";
  // Выбор ASR-движка (active.json): parakeet | nemotron | gigaam | whisper (CrisperWhisper).
  selection?: Selection;
  asr_engines?: string[];
  // Видимые лимиты RAM (настройки): prefill-батч Gemma + длина реф-клипа клона.
  llama_ubatches?: string[]; higgs_ref_secs_opts?: string[];
};
export type JobEvent = { type: "queued" | "running" | "progress" | "done" | "error" | "cancelled"; kind?: JobKind; stage?: string; pct?: number; msg?: string; result?: unknown; error?: string; component?: string; downloaded?: number; total?: number; parts?: { component: string; pct: number }[]; position?: number; resumed?: boolean };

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
export type SetupComponent = {
  id: string; name: string; purpose: string;
  requirement: "required" | "recommended" | "optional";
  delivery: "download" | "bundled" | "external";
  size: number; installed: boolean; bytesOnDisk: number;
  spaceNeeded: number;   // место на томе моделей под докачку (остаток + распаковка архивов)
  missing: string[]; detail?: string | null; externalUrl?: string | null; vram?: number; fitsVram?: boolean | null; takenFrom?: string | null;
};
// Фоновая закачка (мимо GPU-очереди): её состояние приходит в /setup/status.active, опрос вместо SSE.
export type DownloadStatus = "downloading" | "completed" | "paused" | "interrupted" | "failed";
export type DownloadPhase = "" | "waiting" | "verify" | "download" | "extract";
export type DownloadJob = {
  id: string; ids: string[]; status: DownloadStatus; phase: DownloadPhase;
  downloaded: number; total: number; speedBps: number; waitingS: number;
  parts: { id: string; done: number; total: number }[];
  errorCode?: string | null; error?: string | null; startedAt: number; updatedAt: number;
};
// Видеокарта против требований CUDA 13 (драйвер 580+, compute capability 7.5+).
export type GpuReason = "no_nvidia" | "no_device" | "cuda_init" | "driver_old" | "gpu_old" | "gpu_missing";
export type GpuCard = { index: number; name: string; memoryMb: number };
export type GpuReport = {
  nvidia: boolean; name?: string | null; driverVersion?: string | null; cudaDriver?: string | null;
  compute?: string | null; cuda13Ok: boolean; cudaBuild?: "cuda13" | "cuda12" | null; reason?: GpuReason | null; minDriver: number; minCompute: string;
  pciBusId?: string | null; cards: GpuCard[]; chosen?: number | null;
};
export type SetupStatus = {
  components: SetupComponent[]; ready: boolean;
  /** The required components this release replaces on a computer that has their earlier version, with the reason. */
  updates: { id: string; name: string; reason: string }[];
  downloadPending: number; driverOk: boolean; llamaBuild: string; llamaNote: string | null;
  modelsDir: string; freeBytes: number | null; gpu: GpuReport; active: DownloadJob | null;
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
async function setupPost<T>(path: string, body: unknown): Promise<T> {
  const r = await fetch(`${BASE}${path}`, { method: "POST", headers: JSON_HEADERS, body: JSON.stringify(body) });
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
export const sendCoded = <T>(method: "POST" | "PUT" | "DELETE", path: string, body?: unknown, headers?: Record<string, string>): Promise<T> =>
  fetch(`${BASE}${path}`, body === undefined
    ? { method, ...(headers ? { headers } : {}) }
    : { method, headers: { ...JSON_HEADERS, ...headers }, body: JSON.stringify(body) }).then(coded<T>);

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

export const getCoded = <T>(path: string): Promise<T> => fetch(`${BASE}${path}`).then(coded<T>);
/** `getCoded` for a read the window makes by itself (see `POLLED`). */
export const getCodedPolled = <T>(path: string): Promise<T> => fetch(`${BASE}${path}`, { headers: POLLED }).then(coded<T>);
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
const selectionChanged = <T,>(answer: T): T => {
  window.dispatchEvent(new Event(SELECTION_CHANGED));
  return answer;
};

export const api = {
  capabilities: () => getJson<Capabilities>("/engine/capabilities"),
  setupStatus: () => getPolled<SetupStatus>("/setup/status"),
  setupDownload: (ids: string[]) => setupPost<{ download: DownloadJob }>("/setup/download", { ids }),
  setupCancel: () => setupPost<{ paused: boolean }>("/setup/cancel", {}),   // пауза: скачанное остаётся, «Продолжить» докачивает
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
  hfMirror: () => getJson<HfMirrorState>("/settings/hf-mirror"),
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
  hwPresets: () => getJson<{ presets: { id: string; title: string; subtitle: string }[]; hardware: { gpuName: string; totalVramGb: number; totalRamGb: number; hasGpu: boolean; recommended: string; reason: string }; current: string }>("/engine/presets"),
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
  recordStart: (name: string, device?: string) => postJson<{ ok: boolean; name?: string; error?: string }>("/record/start", { name, device }),
  recordStop: (opts: { clean: boolean; transcribe: boolean }) => postCoded<VoiceListing & { name: string; job_id: string | null; level_problem?: string | null; processing_problem?: string | null }>("/record/stop", opts),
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
  voiceTransfer: (source: string, lang: string, text: string) => postCoded<{ job_id: string }>("/voices/transfer", { source, lang, text }),
  voiceTransferSampleUrl: (id: string) => `${BASE}/voices/transfer/sample?id=${encodeURIComponent(id)}`,
  voiceTransferKeep: (id: string, name: string) => postCoded<{ voice: VoiceEntry }>("/voices/transfer/keep", { id, name }),
  voiceRestore: (name: string) => postCoded<{ voice: VoiceEntry }>("/voices/restore", { name }),
  /** The reference's loudness; `measure` only measures it, otherwise it is brought to -20 LUFS (the original kept). */
  voiceLevel: (name: string, measure: boolean) => postCoded<{ name: string; lufs: number; quiet: boolean }>("/voices/level", { name, measure }),
  voiceRefCandidates: (name: string, source?: "current" | "original" | "auto") =>
    postCoded<ReferencePieces>("/voices/ref-candidates", { name, source }),
  voiceRefSelect: (name: string, source: "current" | "original" | "auto", asr?: string) =>
    postCoded<{ job_id: string }>("/voices/ref-select", { name, source, asr }),
  voiceRefApply: (name: string, start: number, end: number, opts?: ReferenceApply) => {
    const body = { name, start, end };
    if (!opts) return postCoded<{ voice: VoiceEntry }>("/voices/ref-apply", body);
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
  jobs: (pid: string) => getJson<{ jobs: JobSnapshot[]; project_job: ProjectJob | null }>(`/jobs?pid=${encodeURIComponent(pid)}`),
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
  watchJob: (jobId: string, onEvent: (e: JobEvent) => void, signal?: AbortSignal) =>
    new Promise<unknown>((resolve, reject) => {
      if (signal?.aborted) { reject(new DOMException("aborted", "AbortError")); return; }
      const es = new EventSource(`${BASE}/jobs/${jobId}/events`);
      const poll = new AbortController();
      let lastEvent = Date.now();
      let checking = false;
      let failures = 0;
      const finish = (settle: () => void) => {
        if (poll.signal.aborted) return;
        es.close();
        poll.abort();
        window.clearInterval(timer);
        signal?.removeEventListener("abort", abort);
        settle();
      };
      const abort = () => finish(() => reject(new DOMException("aborted", "AbortError")));
      const receive = (event: JobEvent) => {
        if (poll.signal.aborted) return;
        try { onEvent(event); } catch (e) {
          finish(() => reject(e instanceof Error ? e : new Error(String(e))));
          return;
        }
        if (event.type === "done") finish(() => resolve(event.result));
        else if (event.type === "error") finish(() => {
          if (event.error === "voice_source_changed") {
            // followJob journals the message; the editor needs the code for its own recovery.
            const conflict = new ApiError(event.error, "");
            conflict.message = i18n.t(event.kind === "analyze" ? "voices.piecesChanged" : "voices.editConflict");
            reject(conflict);
          } else reject(new Error(event.error ?? i18n.t("common.streamLost")));
        });
        else if (event.type === "cancelled") finish(() => reject(new JobCancelledError()));
      };
      const checkStatus = async () => {
        if (checking || poll.signal.aborted) return;
        checking = true;
        try {
          const r = await fetch(`${BASE}/jobs/${jobId}`, { signal: AbortSignal.any([poll.signal, AbortSignal.timeout(5_000)]) });
          if (poll.signal.aborted) return;
          if (r.status === 404) {
            finish(() => reject(new Error(i18n.t("common.streamLost"))));
            return;
          }
          const snap = await j<JobSnapshot>(r);
          if (poll.signal.aborted) return;
          failures = 0;
          if (snap.status === "done" || snap.status === "cancelled" || snap.status === "error") {
            receive({ type: snap.status, kind: snap.kind, result: snap.result, error: snap.error });
          }
        } catch (e) {
          if (!poll.signal.aborted && ++failures >= 3) {
            finish(() => reject(new Error(`${i18n.t("common.streamLost")}: ${e instanceof Error ? e.message : String(e)}`)));
          }
        } finally {
          checking = false;
        }
      };
      const timer = window.setInterval(() => {
        if (Date.now() - lastEvent >= 5_000) void checkStatus();
      }, 5_000);
      signal?.addEventListener("abort", abort, { once: true });
      es.onmessage = (m) => {
        try {
          lastEvent = Date.now();
          failures = 0;
          receive(JSON.parse(m.data) as JobEvent);
        } catch (err) { finish(() => reject(err instanceof Error ? err : new Error(String(err)))); }
      };
      es.onerror = () => { void checkStatus(); };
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
