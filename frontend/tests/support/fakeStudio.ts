import type { speechApi, SpeechProject } from "../../src/lib/speech";

type StudioApi = Pick<typeof speechApi, "get" | "put">;
type Call =
  | { method: "get"; pid: string }
  | { method: "put"; pid: string; project: SpeechProject; base?: number };

export function createFakeStudio(initial: Record<string, SpeechProject>) {
  const projects = new Map(Object.entries(initial).map(([pid, value]) => [pid, structuredClone(value)]));
  const calls: Call[] = [];
  const delays: { method: keyof StudioApi; pid: string; promise: Promise<void> }[] = [];

  function deferNext(method: keyof StudioApi, pid: string) {
    let resolve!: () => void;
    let reject!: (error: unknown) => void;
    const promise = new Promise<void>((res, rej) => {
      resolve = res;
      reject = rej;
    });
    delays.push({ method, pid, promise });
    return { resolve, reject };
  }

  function request(call: Call) {
    calls.push(call);
    const current = projects.get(call.pid);
    if (!current) throw new Error(`Unknown project: ${call.pid}`);
    const index = delays.findIndex(delay => delay.method === call.method && delay.pid === call.pid);
    const delay = index === -1 ? undefined : delays.splice(index, 1)[0].promise;
    return { current, delay };
  }

  const speechApi: StudioApi = {
    async get(pid) {
      const { current, delay } = request({ method: "get", pid });
      if (delay) await delay;
      return structuredClone(current);
    },
    async put(pid, project, base) {
      const saved = structuredClone(project);
      const { current, delay } = request({ method: "put", pid, project: structuredClone(saved), base });
      if (delay) await delay;
      // Status belongs to the server, not to the editable PUT body.
      if (current.status === undefined) delete saved.status;
      else saved.status = current.status;
      projects.set(pid, saved);
      return structuredClone(saved);
    },
  };

  return { speechApi, calls, deferNext };
}
