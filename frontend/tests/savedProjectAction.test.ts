import { expect, it, vi } from "vitest";
import { savedProjectAction } from "../src/lib/savedProjectAction";
import { ApiError } from "../src/lib/api";

vi.hoisted(() => vi.stubGlobal("fetch", vi.fn(async () => Response.json({}))));

function deferred() {
  let resolve!: () => void;
  let reject!: (reason: Error) => void;
  const promise = new Promise<void>((success, fail) => { resolve = success; reject = fail; });
  return { promise, resolve, reject };
}

it.each(["back", "tracks", "book", "compare", "fragment", "quality", "lint", "replace"] as const)(
  "%s waits for the final acknowledgement, reports failure and permits one retry",
  async key => {
    const failed = deferred();
    const retry = deferred();
    const flushStrict = vi.fn().mockReturnValueOnce(failed.promise).mockReturnValueOnce(retry.promise);
    const report = vi.fn();
    const action = vi.fn();
    const run = savedProjectAction(flushStrict, report);
    const attempt = run(key, action);
    void run(key, action);
    expect(flushStrict).toHaveBeenCalledOnce();
    expect(action).not.toHaveBeenCalled();
    failed.reject(new Error("last save failed"));
    await attempt;
    expect(report).toHaveBeenLastCalledWith("last save failed");
    expect(action).not.toHaveBeenCalled();
    const next = run(key, action);
    void run(key, action);
    expect(action).not.toHaveBeenCalled();
    retry.resolve();
    await next;
    expect(flushStrict).toHaveBeenCalledTimes(2);
    expect(action).toHaveBeenCalledOnce();
    expect(report).toHaveBeenLastCalledWith(null);
  },
);

it("also holds the lock through the upload and presents the import failure", async () => {
  const upload = deferred();
  const action = vi.fn().mockReturnValueOnce(upload.promise);
  const report = vi.fn();
  const flushStrict = vi.fn(async () => {});
  const run = savedProjectAction(flushStrict, report);
  const attempt = run("tracks", action);
  await Promise.resolve();
  expect(action).toHaveBeenCalledOnce();
  void run("tracks", action);
  upload.reject(new ApiError("invalid_request", "bad file"));
  await attempt;
  expect(flushStrict).toHaveBeenCalledOnce();
  expect(report).toHaveBeenLastCalledWith("bad file");
  await run("tracks", action);
  expect(action).toHaveBeenCalledTimes(2);
});
