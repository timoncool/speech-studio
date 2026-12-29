import type { UnlinkBody, UnlinkTransport } from "../speech";

export type PerformanceIPC = {
  open(pid: string, editor: string, revision: number): Promise<unknown>;
  close(pid: string, editor: string): Promise<void>;
  unlink(pid: string, editor: string, bid: string, body: UnlinkBody): Promise<unknown>;
};

let connection: { ipc: PerformanceIPC; ready: () => boolean } | undefined;
let active: typeof connection;
const listeners = new Set<() => void>();

export function connectPerformance(ipc: PerformanceIPC, ready: () => boolean) {
  if (connection) throw new Error("acting_window_only");
  connection = { ipc, ready };
  refreshPerformance(ready());
}

export function refreshPerformance(ready: boolean) {
  if (!!active === ready || !connection) return;
  active = ready ? { ...connection } : undefined;
  for (const listener of listeners) listener();
}

export function subscribe(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export const currentWindow = () => active;

export function ownerFor(pid: string, window: NonNullable<typeof active>) {
  const editor = crypto.randomUUID();
  let closed = false;
  let opened = false;
  const current = () => !closed && active === window && window.ready();
  const release = async () => {
    if (!opened || active !== window || !window.ready()) return;
    opened = false;
    try {
      await window.ipc.close(pid, editor);
    } catch {
      console.error("acting_close_failed");
    }
  };
  return {
    current,
    async open(revision: number) {
      if (!current()) throw new Error("acting_window_only");
      const response = await window.ipc.open(pid, editor, revision);
      opened = true;
      if (!current()) {
        await release();
        throw new Error("acting_window_only");
      }
      return response;
    },
    close() {
      closed = true;
      void release();
    },
    unlink: (async (book, bid, body) => {
      if (!current() || !opened || book !== pid) throw new Error("acting_window_only");
      const { request_id, expected_revision, take, plan_id, recipe_hash, confirmed } = body;
      const result = await window.ipc.unlink(pid, editor, bid, {
        request_id, expected_revision, take, plan_id, recipe_hash, confirmed,
      });
      if (!current() || !result || typeof result !== "object" || Object.keys(result).length !== 3
        || !("unlinked" in result) || result.unlinked !== true || !("block_id" in result) || result.block_id !== bid
        || !("take" in result) || result.take !== take) throw new Error("acting_response");
      return { unlinked: true, block_id: bid, take };
    }) satisfies UnlinkTransport,
  };
}
