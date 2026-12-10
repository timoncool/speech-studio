/** Mounts a project hook the way its editor does, with act() around every step and fake timers as the only clock. */
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { vi } from "vitest";
import { useListenProject, useSpeechProject } from "../../src/lib/useSpeechProject";

type Speech = ReturnType<typeof useSpeechProject>;
type Listen = ReturnType<typeof useListenProject>;

/** Runs `work` inside act, so an effect or a state update it causes is applied before the test goes on. */
export async function act_<T>(work: () => T | Promise<T>): Promise<T> {
  let result!: T;
  await act(async () => { result = await work(); });
  return result;
}

/** Lets the queued microtasks run and any timer that is due at `ms` fire. Never waits: time is fake. */
export async function settle(ms = 0): Promise<void> {
  await act(async () => { await vi.advanceTimersByTimeAsync(ms); });
}

function mount<T>(hook: (pid: string) => T, pid: string) {
  const ref: { value: T | null } = { value: null };
  const root = createRoot(document.createElement("div"));
  function Probe() {
    ref.value = hook(pid);
    return null;
  }
  return {
    root,
    render: () => root.render(createElement(Probe)),
    get: (): T => {
      if (ref.value === null) throw new Error("the hook is not mounted yet");
      return ref.value;
    },
    unmount: () => act_(async () => { root.unmount(); }),
  };
}

/** A mounted Speech editor. */
export async function mountSpeech(pid: string) {
  const m = mount(useSpeechProject, pid);
  await act_(async () => { m.render(); });
  await settle();
  return {
    get: (): Speech => m.get(),
    /** The edits its buttons make, each applied and its debounce left to run only when the test advances the clock. */
    edit: (change: (project: NonNullable<Speech["project"]>) => void) => act_(async () => { m.get().edit((p) => { change(p); return p; }); }),
    unmount: m.unmount,
  };
}

/** A mounted Listening editor. */
export async function mountListen(pid: string) {
  const m = mount(useListenProject, pid);
  await act_(async () => { m.render(); });
  await settle();
  return {
    get: (): Listen => m.get(),
    edit: (change: (project: NonNullable<Listen["project"]>) => void) => act_(async () => { m.get().edit((p) => { change(p); return p; }); }),
    unmount: m.unmount,
  };
}

/** Runs a studio notice (a job or another window's save) inside act, then lets the hook react. */
export async function noticed(work: () => void): Promise<void> {
  await act_(async () => { work(); });
  await settle();
}
