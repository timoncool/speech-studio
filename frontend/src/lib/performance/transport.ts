import type { UnlinkBody, UnlinkTransport } from "../speech";
import type { Commit, Draft } from "./readingEditor";

export type PerformanceIPC = {
  previewReading?(pid: string, editor: string, bid: string, draft: Draft): Promise<unknown>;
  commitReading?(pid: string, editor: string, bid: string, body: Commit): Promise<unknown>;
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
  let revisionAtOpen: number | undefined;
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
      revisionAtOpen = revision;
      if (!current()) {
        await release();
        throw new Error("acting_window_only");
      }
      return response;
    },
    async previewReading(bid: string, draft: Draft) {
      if (!current() || !opened || draft.expected_revision !== revisionAtOpen || !window.ipc.previewReading) throw Error("acting_forbidden");
      const reply = await window.ipc.previewReading(pid, editor, bid, draft);
      if (!current() || !opened || draft.expected_revision !== revisionAtOpen) throw Error("stale_source");
      return reply;
    },
    async commitReading(bid: string, body: Commit) {
      if (!current() || !opened || body.draft.expected_revision !== revisionAtOpen || !window.ipc.commitReading) throw Error("acting_forbidden");
      revisionAtOpen = undefined;
      return window.ipc.commitReading(pid, editor, bid, body);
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
