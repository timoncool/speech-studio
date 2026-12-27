import { useStore } from "./store";

export type ActingSettings = { m1: boolean; m2: boolean };
export type ActingSnapshot = {
  supported: ActingSettings;
  current: ActingSettings;
  pending: ActingSettings;
  restart_required: boolean;
};
export type ActingAdapter = {
  read(): Promise<ActingSnapshot>;
  save(settings: ActingSettings): Promise<ActingSnapshot>;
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

function depart() {
  generation++;
  for (const callback of departures) callback();
}

useStore.subscribe((_, previous) => {
  if (!widget && !hidden && previous.stage === "ready" && previous.mode === "speech" && !speechReady()) {
    depart();
  }
});
window.addEventListener("pagehide", () => {
  const wasReady = speechReady();
  hidden = true;
  if (wasReady) depart();
});
window.addEventListener("pageshow", () => { hidden = false; });

export function connectActing(api: ActingAdapter): void {
  if (widget || hidden || adapter || typeof api?.read !== "function" || typeof api.save !== "function") {
    throw new Error("Invalid acting connection");
  }
  adapter = { read: api.read.bind(api), save: api.save.bind(api) };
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
  if (!adapter || !speechReady()) throw new Error("Acting settings unavailable");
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
