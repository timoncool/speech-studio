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
});
