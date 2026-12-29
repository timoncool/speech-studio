import type { ActingSettings, ActingSnapshot } from "../../acting-editor";
import { runningProgress, useStore } from "../../store";

export function actingEditorUrl() {
  return new URL("./assets/acting-editor.js", document.baseURI).href;
}

// The desktop entry is separately preloaded, not part of the page's production import graph.
function editor(): Promise<typeof import("../../acting-editor")> {
  if (import.meta.env.DEV) return import("../../acting-editor");
  const entry = actingEditorUrl();
  return import(/* @vite-ignore */ entry);
}

// Leaving speech invalidates the bridge reply, but does not cancel its native PUT.
let writing: Promise<ActingSnapshot> | undefined;
let restarting = false;

export async function loadActing(signal: AbortSignal) {
  const bridge = await editor();
  while (writing) {
    await Promise.allSettled([writing]);
    signal.throwIfAborted();
  }
  signal.throwIfAborted();
  return bridge.readActing();
}

export async function updateActing(choice: ActingSettings, signal: AbortSignal) {
  const bridge = await editor();
  signal.throwIfAborted();
  if (writing || restarting) throw new Error("acting_busy");
  const request = bridge.saveActing(choice);
  writing = request;
  try {
    return await request;
  } finally {
    writing = undefined;
  }
}

type Owner = { flushStrict: () => Promise<void>; current: () => boolean };
const owners = new Set<Owner>();

export function registerActingEditor(owner: Owner) {
  owners.add(owner);
  return () => { owners.delete(owner); };
}

export async function requestRestart(signal: AbortSignal) {
  const [owner] = owners;
  const { fresh } = useStore.getState();
  const clean = () => {
    const state = useStore.getState();
    return !signal.aborted && !writing && owners.size === 1 && owners.has(owner)
      && state.fresh === fresh && state.stage === "ready" && state.mode === "speech"
      && state.detachedProgress.size === 0 && state.bridgeOutages.size === 0
      && !runningProgress(state.progress) && (!state.progress.job || state.progress.job.phase === "terminal")
      && owner.current() === true;
  };
  if (restarting || !owner || !clean()) throw new Error("acting_unavailable");
  restarting = true;
  try {
    await owner.flushStrict();
    const bridge = await editor();
    if (!clean()) throw new Error("acting_unavailable");
    const accepted = await bridge.restartActing(clean);
    if (!clean()) throw new Error("acting_unavailable");
    return accepted;
  } finally {
    restarting = false;
  }
}
