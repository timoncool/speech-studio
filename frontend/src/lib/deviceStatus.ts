import { useEffect, useState, useSyncExternalStore } from "react";
import type { TFunction } from "i18next";
import { api, SELECTION_CHANGED, type HwSnapshot } from "./api";

export type Device = {
  kind: "cpu" | "gpu" | "mixed";
  memory: "system" | "shared" | "dedicated" | "unknown";
  totalBytes: number | null;
  freeBytes: number | null;
  usedBytes: number | null;
  processBytes: number | null;
};

type Assignment = {
  model?: string;
  task: "tts" | "clon" | "asr" | "diar" | "voice-gate" | "wake-word" | "unknown";
  route?: string;
  running?: number | null;
  planned?: number | null;
  pending?: number | null;
  automatic?: boolean;
};
type Snapshot = HwSnapshot & { devices?: Device[]; assignments?: Assignment[] };
type Mapping = { kinds: Device["kind"][]; assignments: Assignment[] };

let mapping: Mapping | null = null;
const listeners = new Set<() => void>();
function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export function useAssignments() {
  return useSyncExternalStore(subscribe, () => mapping);
}

function publish(snapshot: Snapshot | null) {
  const next = snapshot?.devices && snapshot.assignments
    ? { kinds: snapshot.devices.map(d => d.kind), assignments: snapshot.assignments } : null;
  if (JSON.stringify(mapping) === JSON.stringify(next)) return;
  mapping = next;
  listeners.forEach(listener => listener());
}

export function useMonitor() {
  const [snapshot, setSnapshot] = useState<Snapshot | null>(null);
  useEffect(() => {
    let epoch = 0;
    let timer: number;
    function update(value: Snapshot | null) {
      publish(value);
      setSnapshot(value);
    }
    async function poll(version: number) {
      try {
        const value = await api.hwSnapshot();
        if (version === epoch) update(value);
      } catch {
        if (version === epoch) update(null);
      }
      if (version === epoch) timer = window.setTimeout(() => poll(version), 1000);
    }
    function reset() {
      epoch++;
      window.clearTimeout(timer);
      update(null);
      if (!document.hidden) void poll(epoch);
    }
    if (!document.hidden) void poll(epoch);
    document.addEventListener("visibilitychange", reset);
    window.addEventListener(SELECTION_CHANGED, reset);
    return () => {
      epoch++;
      window.clearTimeout(timer);
      publish(null);
      document.removeEventListener("visibilitychange", reset);
      window.removeEventListener(SELECTION_CHANGED, reset);
    };
  }, []);
  return snapshot;
}

export function deviceLabel(kinds: Mapping["kinds"], index: number | null, t: TFunction, lang: string) {
  if (index == null || !Number.isInteger(index) || !kinds[index]) return t("queue84.unknown");
  if (kinds[index] === "cpu") return t("deviceStatus.cpu");
  if (kinds[index] === "mixed") return t("deviceStatus.mixed");
  return t("deviceStatus.card", { number: index.toLocaleString(lang) });
}

export function assignmentText(row: Assignment, kinds: Mapping["kinds"], t: TFunction, lang: string) {
  const label = (index: number | null) => deviceLabel(kinds, index, t, lang);
  const parts = [];
  if (row.running !== undefined) parts.push(t("up08.running") + ": " + label(row.running));
  if (row.planned !== undefined) parts.push(t("modelSettings.planned") + ": " + label(row.planned));
  if (row.pending !== undefined) parts.push(t("deviceTargets.pending") + ": " +
    (row.automatic ? t("settings.auto") : label(row.pending)));
  return parts.join(" · ");
}

export function validBytes(value: number | null, total: number | null): value is number {
  return total !== null && Number.isSafeInteger(total) && total > 0 &&
    value !== null && Number.isSafeInteger(value) && value >= 0 && value <= total;
}
