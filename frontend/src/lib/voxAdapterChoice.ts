import { useCallback, useSyncExternalStore } from "react";
import { ApiError, getCoded } from "./api";
import type { SpeechParams, VoxChoice } from "./speech";
import type { Adapter } from "./voxTrainingRuns";
import type { VoxProfile } from "./voxTraining";

export type VoxParent = { source: "project" | "role"; choice: VoxChoice };
export function voxParent(project: SpeechParams | undefined, role?: SpeechParams): VoxParent {
  const choice = role?.voxcpm_adapter;
  return choice && choice.mode !== "inherit"
    ? { source: "role", choice }
    : { source: "project", choice: project?.voxcpm_adapter ?? { mode: "off" } };
}

type Catalog = {
  active_loader: { id: string; profile_id: string } | null;
  adapters: Adapter[];
};
type Library = { versions: Adapter[]; loader?: string; scalable: boolean } | "failed" | "denied" | null;

async function read(signal: AbortSignal): Promise<Library> {
  const { voxStatus } = await import("./voxTraining");
  const [status, catalog] = await Promise.all([
    voxStatus(signal), getCoded<Catalog>("/voices/voxcpm/adapters", signal),
  ]);
  const { adapters, active_loader: loader } = catalog;
  if (!Array.isArray(adapters) || new Set(adapters.map(a => a.adapter_id)).size !== adapters.length
    || adapters.some(a => typeof a.adapter_id !== "string" || !/^[\w-]{1,128}$/.test(a.adapter_id))) return "failed";
  const profiles = status.profiles.filter(p => p.profile_id === loader?.profile_id);
  const profile: VoxProfile & { loader?: string } = profiles[0];
  if (!loader?.profile_id || !["voxr", "audio.cpp"].includes(loader.id)
    || profiles.length !== 1 || profile.loader !== loader.id || profile.can_render !== true) {
    return { versions: [], scalable: false };
  }
  return {
    loader: loader.id,
    versions: adapters.filter(a => a.profile_id === profile.profile_id && a.can_render === true),
    scalable: loader.id === "audio.cpp" && profile.can_scale === true,
  };
}

type Entry = { listeners: Set<() => void>; controller: AbortController; value: Library };
const entries = new Map<string, Entry>();

function refresh(entry: Entry) {
  entry.controller.abort();
  entry.controller = new AbortController();
  const { signal } = entry.controller;
  function publish(value: Library) {
    if (signal.aborted) return;
    entry.value = value;
    for (const notify of entry.listeners) notify();
  }
  publish(null);
  void read(signal).then(publish, error => publish(error instanceof ApiError && ["http_403", "forbidden"].includes(error.code) ? "denied" : "failed"));
}

export function useVoxLibrary(pid: string) {
  const subscribe = useCallback((notify: () => void) => {
    let entry = entries.get(pid);
    if (!entry) {
      entry = { listeners: new Set(), controller: new AbortController(), value: null };
      entries.set(pid, entry);
      refresh(entry);
    }
    entry.listeners.add(notify);
    return () => {
      entry.listeners.delete(notify);
      if (!entry.listeners.size) {
        entry.controller.abort();
        entries.delete(pid);
      }
    };
  }, [pid]);
  const library = useSyncExternalStore(subscribe, () => entries.get(pid)?.value ?? null);
  return { library, reload: () => refresh(entries.get(pid)!) };
}
