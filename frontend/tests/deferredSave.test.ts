import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { deferredSave } from "../src/lib/deferredSave";

describe("a save put off until the changes stop", () => {
  beforeEach(() => {
    vi.useFakeTimers();
  });
  afterEach(() => {
    vi.useRealTimers();
  });

  it("waits for the last change and saves only that one", async () => {
    const save = deferredSave(600);
    const done: string[] = [];
    save.schedule(async () => { done.push("first"); });
    save.schedule(async () => { done.push("last"); });
    await vi.advanceTimersByTimeAsync(599);
    expect(done).toEqual([]);
    await vi.advanceTimersByTimeAsync(1);
    expect(done).toEqual(["last"]);
  });

  it("flush saves what waits and cancels its timer", async () => {
    const save = deferredSave(600);
    const done: string[] = [];
    save.schedule(async () => { done.push("kept"); });
    await save.flush();
    expect(done).toEqual(["kept"]);
    await vi.advanceTimersByTimeAsync(600);
    expect(done, "the timer does not save it twice").toEqual(["kept"]);
  });

  it("flush with nothing waiting saves nothing", async () => {
    const save = deferredSave(600);
    await expect(save.flush()).resolves.toBeUndefined();
  });

  it("flush waits for the save already running", async () => {
    const save = deferredSave(600);
    const done: string[] = [];
    let release!: () => void;
    save.schedule(async () => {
      done.push("started");
      await new Promise<void>((resolve) => { release = resolve; });
      done.push("finished");
    });
    await vi.advanceTimersByTimeAsync(600);
    expect(done).toEqual(["started"]);
    const flushing = save.flush();
    release();
    await flushing;
    expect(done).toEqual(["started", "finished"]);
  });

  it("saves one at a time: the next wait does not run over the running save", async () => {
    const save = deferredSave(100);
    const order: string[] = [];
    let release!: () => void;
    save.schedule(async () => {
      order.push("first started");
      await new Promise<void>((resolve) => { release = resolve; });
      order.push("first finished");
    });
    await vi.advanceTimersByTimeAsync(100);
    save.schedule(async () => { order.push("second"); });
    const flushing = save.flush();
    await vi.advanceTimersByTimeAsync(100);
    expect(order).toEqual(["first started"]);
    release();
    await flushing;
    expect(order).toEqual(["first started", "first finished", "second"]);
  });

  it("cancel forgets a wait that has not started", async () => {
    const save = deferredSave(600);
    const done: string[] = [];
    save.schedule(async () => { done.push("dropped"); });
    save.cancel();
    await vi.advanceTimersByTimeAsync(600);
    expect(done).toEqual([]);
    await expect(save.flush()).resolves.toBeUndefined();
  });

  it("flush passes a failed save to its caller", async () => {
    const save = deferredSave(600);
    save.schedule(async () => { throw new Error("disk full"); });
    await expect(save.flush()).rejects.toThrow("disk full");
  });

  it("keeps a failed save for the closing flush to retry", async () => {
    const save = deferredSave(100);
    let attempts = 0;
    save.schedule(async () => {
      attempts += 1;
      if (attempts === 1) throw new Error("disk full");
    });
    // the timer's save fails in the background: its task is not lost with the timer
    await vi.advanceTimersByTimeAsync(100);
    expect(attempts).toBe(1);
    await expect(save.flush()).resolves.toBeUndefined();
    expect(attempts, "the closing flush retried the failed save").toBe(2);
  });

  it("keeps reporting a failure that the closing flush repeats", async () => {
    const save = deferredSave(600);
    save.schedule(async () => { throw new Error("disk full"); });
    await expect(save.flush()).rejects.toThrow("disk full");
    await expect(save.flush(), "a failed save stays for the next attempt").rejects.toThrow("disk full");
  });

  it("does not revive a failed save that a foreign change canceled", async () => {
    const save = deferredSave(100);
    let attempts = 0;
    let release!: () => void;
    save.schedule(async () => {
      attempts += 1;
      await new Promise<void>((resolve) => { release = resolve; });
      throw new Error("project changed");
    });
    await vi.advanceTimersByTimeAsync(100);
    // the conflict handler cancels the stale snapshot and reads the project again: the rejected save must not wait
    save.cancel();
    let failed: unknown = null;
    const flushing = save.flush().catch((e: unknown) => { failed = e; });
    release();
    await flushing;
    expect(failed).toBeInstanceOf(Error);
    expect(attempts, "the canceled snapshot is not sent again").toBe(1);
  });

  it("runs a newer wait when the save it waited for fails", async () => {
    const save = deferredSave(100);
    const done: string[] = [];
    let release!: () => void;
    save.schedule(async () => {
      done.push("first started");
      await new Promise<void>((resolve) => { release = resolve; });
      throw new Error("disk full");
    });
    await vi.advanceTimersByTimeAsync(100);
    // an edit made while the failed save runs gets its own save: it must not be dropped with the failure it waited on
    save.schedule(async () => { done.push("second"); });
    const flushing = save.flush();
    await vi.advanceTimersByTimeAsync(100);
    release();
    await flushing;
    expect(done).toEqual(["first started", "second"]);
  });
});
