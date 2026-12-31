import { create } from "zustand";
import { jobProgressVersion, journalApi, type JobCheckpoint, type JobKind, type JournalLine } from "./lib/api";

export type Stage = "boot" | "offline" | "setup" | "ready";
export type Mode = "speech" | "listening" | "talk";
export const MODES: readonly Mode[] = ["speech", "listening", "talk"];
// строка журнала «что делает приложение»; agent — действие агента по MCP; verb/noun/target — изменение агента, словами окна
export type Activity = { t: number; text: string; kind: "work" | "done" | "error" | "agent"; verb?: string; noun?: string; target?: string };

const MODE_KEY = "speech-studio:mode";

function savedMode(): Mode {
  try {
    const m = new URLSearchParams(location.search).get("mode") ?? localStorage.getItem(MODE_KEY);
    return m === "listening" || m === "talk" ? m : "speech";
  } catch {
    return "speech";
  }
}

type ProgressJob = { id: string; phase: "queued" | "running" | "terminal"; start?: number | null; placeholder?: boolean; ticket?: number };
type Progress = { stage: string; msg: string; pct: number | null; since: number; eta: number | null; etaAt?: number; job?: ProgressJob };

export function runningProgress(progress: Progress): boolean {
  if (progress.job) return progress.job.phase === "running";
  return (progress.pct !== null || !!progress.stage) && progress.stage !== "done" && progress.stage !== "error";
}

type TerminalStatus = "done" | "cancelled" | "error";
type TerminalOutcome = { status: TerminalStatus; result?: unknown; error?: string; kind?: JobKind };

type State = {
  stage: Stage;
  mode: Mode;
  fresh: number;                     // растёт на каждое «Новое»: открытый режим начинает с чистого листа
  progress: Progress;
  progressTicket: number;
  detachedProgress: ReadonlyMap<string, Progress>;
  detachJob: (id: string) => void;
  terminalJobs: ReadonlyMap<string, TerminalOutcome>;
  bridgeOutages: ReadonlyMap<string, JobCheckpoint>;
  markBridgeOutage: (id: string, checkpoint: JobCheckpoint | null) => void;
  recordTerminal: (id: string, status: TerminalStatus, result?: unknown, error?: string, kind?: JobKind) => void;
  activities: Activity[];            // журнал «что делает приложение» — статус-строка в шапке + разворот в лог; хранится сервером
  speechEngine: string | null;       // имя движка открытого проекта Speech: его и показывает подвал
  setSpeechEngine: (engine: string | null) => void;
  /** The window over the page that names the hub's section for notices: settings, news or a library. */
  overlay: "settings" | "news" | "library" | null;
  setOverlay: (overlay: "settings" | "news" | "library" | null) => void;
  setStage: (s: Stage) => void;
  setMode: (m: Mode) => void;
  startFresh: () => void;
  setProgress: (stage: string, msg: string, pct?: number | null, job?: ProgressJob, restoring?: boolean, displayOnly?: boolean) => void;
  pushActivity: (text: string, kind?: Activity["kind"], distinct?: boolean) => void;
  loadJournal: () => Promise<void>;
  clearJournal: () => Promise<void>;
};

const KEPT = 500;

function rememberRunning(saved: ReadonlyMap<string, Progress>, progress: Progress) {
  if (progress.job?.phase !== "running") return saved;
  const next = new Map(saved);
  if (next.size >= KEPT) next.delete(next.keys().next().value!);
  next.set(progress.job.id, progress);
  return next;
}

function withActivity(list: Activity[], text: string, kind: Activity["kind"], distinct = false): Activity[] | null {
  const clean = text.trim();
  if (!clean) return null;
  const last = list[list.length - 1];
  if (!distinct && last && last.text === clean && last.kind === kind) return null;
  return [...list, { t: Date.now(), text: clean, kind }].slice(-KEPT);
}

const fromLine = (l: JournalLine): Activity => ({ t: l.at, text: l.text, kind: l.tone, ...(l.source === "agent" ? { verb: l.verb, noun: l.kind, target: l.target } : {}) });

function keep(text: string, kind: Activity["kind"]): void {
  journalApi.write(kind, text.trim()).catch((problem: unknown) => console.error("[ERROR] the journal did not take a line:", problem));
}

export const useStore = create<State>((set) => ({
  stage: "boot",
  mode: savedMode(),
  fresh: 0,
  progress: { stage: "", msg: "", pct: null, since: 0, eta: null },
  progressTicket: 0,
  detachedProgress: new Map<string, Progress>(),
  detachJob: id => set(state => {
    const { progress } = state;
    if (progress.job?.id !== id) return state;
    const idle = { stage: "", msg: "", pct: null, since: 0, eta: null };
    return { detachedProgress: rememberRunning(state.detachedProgress, progress), progress: idle };
  }),
  terminalJobs: new Map<string, TerminalOutcome>(),
  bridgeOutages: new Map<string, JobCheckpoint>(),
  markBridgeOutage: (id, checkpoint) => set(state => {
    const bridgeOutages = new Map(state.bridgeOutages);
    bridgeOutages.delete(id);
    if (checkpoint) {
      if (bridgeOutages.size >= KEPT) bridgeOutages.delete(bridgeOutages.keys().next().value!);
      bridgeOutages.set(id, { ...checkpoint });
    }
    return { bridgeOutages };
  }),
  recordTerminal: (id, status, result, error, kind) => set(state => {
    if (state.terminalJobs.has(id)) return state;
    const terminalJobs = new Map(state.terminalJobs);
    if (terminalJobs.size >= KEPT) terminalJobs.delete(terminalJobs.keys().next().value!);
    terminalJobs.set(id, { status, result, error, kind });
    const bridgeOutages = new Map(state.bridgeOutages);
    bridgeOutages.delete(id);
    return { terminalJobs, bridgeOutages };
  }),
  activities: [],
  speechEngine: null,
  setSpeechEngine: (speechEngine) => set({ speechEngine }),
  overlay: null,
  setOverlay: (overlay) => set({ overlay }),
  setStage: (stage) => set({ stage }),
  setMode: (mode) => {
    try { localStorage.setItem(MODE_KEY, mode); } catch { /* the mode is only remembered where storage works */ }
    set({ mode });
  },
  startFresh: () => set((s) => ({ fresh: s.fresh + 1 })),
  setProgress: (stage, msg, pct = null, job, restoring = false, displayOnly = false) => set((s) => {
    const ticket = job?.ticket || jobProgressVersion();
    // A read remains valid for its own subscribers even if a newer job took the foreground.
    const hidden = job?.phase === "running" && job.id !== s.progress.job?.id &&
      (displayOnly || ticket < s.progressTicket) && runningProgress(s.progress);
    const saved = job?.phase === "running" ? s.detachedProgress.get(job.id) : undefined;
    const previous = saved ?? s.progress;
    const same = job && job.id === previous.job?.id;
    if (job?.phase === "queued" && (runningProgress(s.progress) ||
        (!same && s.progress.job?.phase === "queued" && ticket < s.progressTicket))) return s;
    if (pct !== null && (!Number.isFinite(pct) || pct < 0 || pct > 100)) pct = null;
    const continuing = job && same && previous.job?.phase === job.phase;
    if (continuing && !stage) stage = previous.stage;
    const restarted = stage !== previous.stage || (job ? !continuing || (pct !== null && pct < (previous.pct ?? 0))
      : !!previous.job || (pct ?? 0) < (previous.pct ?? 0));
    if (job && !restarted && pct === null) pct = previous.pct;
    const now = Date.now();
    let since = restarted ? now : previous.since;
    const start = job?.start;
    const validStart = start && Number.isSafeInteger(start) && start > 0 && start <= now ? start : undefined;
    if (job) {
      // A job timestamp can seed the first stage, never a later one.
      const resetClock = restarted && !previous.job?.placeholder;
      const origin = continuing ? (resetClock ? now : previous.job?.start ?? validStart) : validStart;
      if (origin) since = Math.min(since, origin);
      job = { ...job, start: origin };
      if (!restarted && since === previous.since && pct === previous.pct && (!msg || msg === previous.msg) &&
          previous === s.progress && origin === previous.job?.start && job.placeholder === previous.job?.placeholder) {
        return ticket > s.progressTicket ? { progressTicket: ticket } : s;
      }
    }
    const spent = (now - since) / 1000;
    const sameSample = job && !restarted && previous.since === since && previous.pct === pct;
    const eta = sameSample ? previous.eta
      : pct != null && pct >= 3 && pct < 99 && spent >= 5 ? Math.round((spent * (100 - pct)) / pct) : null;
    const inheritMessage = job ? continuing && stage === previous.stage : !previous.job;
    const etaAt = eta == null ? undefined : sameSample ? previous.etaAt : now;
    const progress = { stage, msg: msg || (inheritMessage ? previous.msg : ""), pct, since, eta, etaAt, job };
    if (hidden) return { detachedProgress: rememberRunning(s.detachedProgress, progress) };
    const kind: Activity["kind"] = stage === "error" ? "error" : stage === "done" ? "done" : "work";
    const terminal = job?.phase === "terminal";
    const replay = job && !restarted && pct === previous.pct && msg === previous.msg;
    const activities = replay || restoring ? null : withActivity(s.activities, msg || "", kind, terminal);
    if (activities) keep(msg, kind);
    const background = terminal && !same && (runningProgress(s.progress) || s.progress.job?.phase === "queued");
    let detachedProgress = s.detachedProgress;
    if (job && (saved || (terminal && detachedProgress.has(job.id)))) {
      const remaining = new Map(detachedProgress);
      remaining.delete(job.id);
      detachedProgress = remaining;
    }
    if (!background && job?.id !== s.progress.job?.id) {
      detachedProgress = rememberRunning(detachedProgress, s.progress);
    }
    return {
      progress: background ? s.progress : progress,
      progressTicket: background ? s.progressTicket : Math.max(ticket, s.progressTicket),
      detachedProgress,
      activities: activities ?? s.activities,
    };
  }),
  pushActivity: (text, kind = "work", distinct = false) => set((s) => {
    const activities = withActivity(s.activities, text || "", kind, distinct);
    if (activities) keep(text, kind);
    return activities ? { activities } : {};
  }),
  loadJournal: async () => {
    const lines = await journalApi.read();
    set({ activities: lines.map(fromLine) });
  },
  clearJournal: async () => {
    await journalApi.clear();
    set({ activities: [] });
  },
}));
