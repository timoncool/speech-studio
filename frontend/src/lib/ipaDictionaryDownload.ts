import { api, type DictionaryAction, type QueueJob, type SetupStatus } from "./api";
import { queueItems, validateQueue } from "./setupQueue";

const sources = {
  "ipa-stress-ru": "uccharan_stress_ru",
  "ipa-ruaccent-homographs": "ruaccent_homographs",
  "ipa-ruaccent-yo-homographs": "ruaccent_yo_homographs",
} as const;
type Id = keyof typeof sources;
type Pin = { id: Id; version: string; sha256: string };
export type Dictionary = Pin & {
  source: typeof sources[Id];
  size: number;
  terms: string;
  license: string;
  attribution?: string;
  installed: boolean | null;
  reason: string | null;
};
type Attempt = QueueJob & { resumeTarget?: string; stopping?: boolean; pin?: Pin };
export type Snapshot = { revision: number; rows: Dictionary[]; jobs: Attempt[] };

function validPin(pin: Pin) {
  return pin && Object.hasOwn(sources, pin.id) && typeof pin.version === "string" &&
    /^[a-zA-Z0-9._-]{1,128}$/.test(pin.version) && typeof pin.sha256 === "string" && /^[a-f0-9]{64}$/.test(pin.sha256);
}

export function samePin(left: Pin, right: Pin) {
  return left.id === right.id && left.version === right.version && left.sha256 === right.sha256;
}

function attempt(job: Attempt): Attempt {
  if (!job.resumeTarget?.startsWith("ipa:")) return job;
  const pin: Pin = JSON.parse(job.resumeTarget.slice(4));
  if (!validPin(pin)) throw new Error("invalid_response");
  const stopping = ["pausing", "cancelling"].includes(job.phase);
  return { ...job, error: null, phase: stopping ? "" : job.phase, stopping, pin };
}

export function live(job?: QueueJob) {
  return job?.status === "queued" || job?.status === "downloading";
}

export function selected(snapshot: Snapshot, row: Dictionary) {
  const matches = snapshot.jobs.filter(job => job.pin?.id === row.id);
  return matches.find(live) ?? matches.at(-1);
}

// A remounted panel must wait for the in-flight IPC even when its caller has departed.
let pending: Promise<unknown> | null = null;

export async function readDictionaries(): Promise<Snapshot> {
  if (pending) await pending;
  const value = await api.dictionaryRequest(null) as SetupStatus & { ipaDictionaries?: Dictionary[] };
  const dictionaries = value?.ipaDictionaries;
  if (!Array.isArray(dictionaries) || !value.queue) throw "acting_unavailable";
  if (dictionaries.length !== 3) throw new Error("invalid_response");
  const rows = (Object.keys(sources) as Id[]).map(id => {
    const row = dictionaries.find(item => item.id === id);
    const stress = id === "ipa-stress-ru";
    const terms = stress
      ? "https://github.com/alexeydott/uccharan/blob/115092916e32e6c039ed80592dc710311d0654f0/DATA_LICENSES.md"
      : "https://github.com/alexeydott/uccharan/blob/ef1bd1f75824c6073b7e65e200464e51a1fb8e65/data/ruaccent-dictionaries/LICENSE.ruaccent";
    if (!row || !validPin(row) || row.source !== sources[id] || row.terms !== terms ||
        (row.attribution !== undefined && (typeof row.attribution !== "string" || row.attribution.length > 256)) ||
        row.license !== (stress ? "CC-BY-SA-4.0" : "MIT") || !Number.isSafeInteger(row.size) || row.size <= 0 ||
        !(row.installed === null ? typeof row.reason === "string" && row.reason : typeof row.installed === "boolean" && row.reason === null)) {
      throw new Error("invalid_response");
    }
    return row;
  });
  const queue = { ...value.queue, items: value.queue.items.map(attempt) };
  const status = { ...value, queue, active: value.active === null ? null : attempt(value.active as QueueJob) };
  validateQueue(status);
  const jobs = (queueItems(status) as Attempt[]).filter(job => job.pin);
  return { revision: queue.revision, rows, jobs };
}

export async function sendDictionary(action: DictionaryAction) {
  if (pending) throw "busy";
  const request = api.dictionaryRequest(action);
  pending = request;
  try {
    const value = await request as { download: Attempt };
    const job = attempt(value.download);
    if (!job.pin || !job.id || !Number.isSafeInteger(job.attempt) || job.attempt < 1 ||
        ("action" in action ? job.id !== action.id || job.attempt !== action.attempt : !samePin(job.pin, action as Pin))) {
      throw new Error("invalid_response");
    }
    return job;
  } finally {
    pending = null;
  }
}
