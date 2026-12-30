import { useStore } from "./store";
export { transferReviewReady } from "./lib/transferReview";
import { bindDuplex, type DuplexInvoke } from "./lib/nativeDuplex";
import { connectPerformance, refreshPerformance, type PerformanceIPC } from "./lib/performance/transport";

export type ActingSettings = { m1: boolean; m2: boolean };
export type ActingSnapshot = {
  supported: ActingSettings;
  current: ActingSettings;
  pending: ActingSettings;
  restart_required: boolean;
};
export type ActingAdapter = Pick<PerformanceIPC,
  "stylePlan" | "audition" | "capture" | "batch" | "line" | "previewReading" | "commitReading" | "personal"> & {
  read(): Promise<ActingSnapshot>;
  save(settings: ActingSettings): Promise<ActingSnapshot>;
  open?(pid: string, editor: string, revision?: number, resume?: boolean): Promise<unknown>;
  close?(pid: string, editor: string): Promise<void>;
  unlink?(pid: string, editor: string, bid: string, action: unknown): Promise<unknown>;
  restart?(): Promise<boolean>;
};

const widget = new URLSearchParams(window.location.search).has("widget");
let hidden = false;
let generation = 0;
let adapter: ActingAdapter | undefined;
const departures = new Set<() => void>();

export function speechReady(): boolean {
  const { stage, mode } = useStore.getState();
  return !widget && !hidden && stage === "ready" && mode === "speech";
}

export function onSpeechDeparture(callback: () => void): void {
  departures.add(callback);
}

// Live and the project editor occupy different routes. Neither grant is
// transferable to the other, to Listening, or to the floating widget.
const duplexDepartures = new Set<() => void>();
export function duplexReady(): boolean {
  const { stage, mode } = useStore.getState();
  return !widget && !hidden && stage === "ready" && mode === "talk";
}
export function onDuplexDeparture(callback: () => void): void {
  duplexDepartures.add(callback);
}

export function connectDuplex(invoke: DuplexInvoke): void {
  if (widget || hidden) throw new Error("Invalid duplex connection");
  bindDuplex(invoke, duplexReady, onDuplexDeparture);
}

function depart() {
  generation++;
  for (const callback of departures) callback();
  refreshPerformance(false);
}

useStore.subscribe((_, previous) => {
  if (!widget && !hidden && previous.stage === "ready" && previous.mode === "talk" && !duplexReady()) {
    for (const close of duplexDepartures) close();
  }
  if (!widget && !hidden && previous.stage === "ready" && previous.mode === "speech" && !speechReady()) {
    depart();
  } else if (speechReady()) {
    refreshPerformance(true);
  }
});
window.addEventListener("pagehide", () => {
  const wasReady = speechReady();
  const wasLive = duplexReady();
  hidden = true;
  if (wasLive) for (const close of duplexDepartures) close();
  if (wasReady) depart();
});
window.addEventListener("pageshow", () => {
  hidden = false;
  refreshPerformance(speechReady());
});

export function connectActing(api: ActingAdapter): void {
  if (widget || hidden || adapter || typeof api?.read !== "function" || typeof api.save !== "function") {
    throw new Error("Invalid acting connection");
  }
  adapter = {
    read: api.read.bind(api), save: api.save.bind(api),
    open: api.open?.bind(api), close: api.close?.bind(api), unlink: api.unlink?.bind(api),
    restart: api.restart?.bind(api),
    batch: api.batch?.bind(api),
    personal: api.personal?.bind(api),
    previewReading: api.previewReading?.bind(api), commitReading: api.commitReading?.bind(api),
    line: api.line?.bind(api),
    stylePlan: api.stylePlan?.bind(api), audition: api.audition?.bind(api), capture: api.capture?.bind(api),
  };
  const { open, close, unlink, stylePlan, audition, capture, batch, line, personal, previewReading, commitReading } = adapter;
  if (open && close && unlink) connectPerformance({
    open, close, unlink, stylePlan, audition, capture, batch, line, personal, previewReading, commitReading,
  }, speechReady);
}

let restartCheck: (() => boolean) | undefined;

export function canRestartActing(): boolean {
  return speechReady() && restartCheck?.() === true;
}

export async function restartActing(clean: () => boolean): Promise<boolean> {
  if (!adapter?.restart || restartCheck || !speechReady()) throw new Error("acting_unavailable");
  const started = generation;
  restartCheck = () => started === generation && clean();
  try {
    if (!canRestartActing()) throw new Error("acting_unavailable");
    const accepted = await adapter.restart();
    if (typeof accepted !== "boolean") throw new Error("acting_response");
    return accepted;
  } finally {
    restartCheck = undefined;
  }
}

function settings(value: ActingSettings): ActingSettings {
  if (!value || typeof value !== "object") throw new TypeError("Invalid acting settings");
  const { m1, m2 } = value;
  if (typeof m1 !== "boolean" || typeof m2 !== "boolean" || Object.keys(value).length !== 2) {
    throw new TypeError("Invalid acting settings");
  }
  return { m1, m2 };
}

async function request(value?: ActingSettings): Promise<ActingSnapshot> {
  if (!adapter || !speechReady()) {
    const error = new Error("Acting settings unavailable");
    error.name = "ActingUnavailable";
    throw error;
  }
  const started = generation;
  function checkSession() {
    if (started !== generation || !speechReady()) throw new Error("Speech editor departed");
  }
  let snapshot: ActingSnapshot;
  try {
    snapshot = await (value ? adapter.save(value) : adapter.read());
  } catch (error) {
    checkSession();
    throw error;
  }
  checkSession();
  const { supported, current, pending, restart_required } = snapshot;
  if (typeof restart_required !== "boolean") {
    throw new TypeError("Invalid acting snapshot");
  }
  return {
    supported: settings(supported),
    current: settings(current),
    pending: settings(pending),
    restart_required,
  };
}

export function readActing(): Promise<ActingSnapshot> {
  return request();
}

export async function saveActing(value: ActingSettings): Promise<ActingSnapshot> {
  return request(settings(value));
}
