/* eslint-disable react-hooks/globals -- Probe captures the hook handle for the test like the other harnesses */
// @vitest-environment happy-dom
import "./support/initialLanguage";
import { act, createElement } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { resetProjectRevisions } from "../src/lib/api";
import { speechApi, type SpeechProject } from "../src/lib/speech";
import { useSpeechProject } from "../src/lib/useSpeechProject";
import { block, project, take } from "./support/factories";
import { mount } from "./support/mounted";

function deferred() {
  let resolve!: (response: Response) => void;
  const promise = new Promise<Response>(done => { resolve = done; });
  return { promise, resolve };
}
const before = project([block("a", "one"), block("b", "two")]);
const after = project([block("a", "one"), block("x", "one"), block("b", "two")]);
const reply = (value: unknown, revision: number) => Response.json(value, {
  headers: { "x-project-rev": String(revision) },
});
const success = () => reply({ ids: ["x"], project: after }, 2);

let hook: ReturnType<typeof useSpeechProject>;
function Probe({ pid }: { pid: string }) {
  hook = useSpeechProject(pid);
  return null;
}
let post: ReturnType<typeof deferred>;
let current: SpeechProject;
let revision: number;
let delayed: ReturnType<typeof deferred> | undefined;
let failSave: boolean;
let posts: number;
let puts: number;
const select = vi.fn();
const local = vi.fn(() => ["forbidden"]);
beforeEach(() => {
  resetProjectRevisions();
  post = deferred();
  current = before;
  revision = 1;
  delayed = undefined;
  failSave = false;
  posts = puts = 0;
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    if (url.endsWith("/duplicate-blocks")) {
      posts++;
      return post.promise;
    }
    if (url.endsWith("/projects/other")) return reply(project([block("z", "other")]), 1);
    if (init.method === "PUT") {
      puts++;
      if (failSave) return Response.json({ error: "invalid_request" }, { status: 400 });
      expect(new Headers(init.headers).get("x-project-rev")).toBe(String(revision));
      current = JSON.parse(String(init.body));
      revision++;
    }
    if (delayed) {
      const waiting = delayed;
      delayed = undefined;
      return waiting.promise;
    }
    return reply(current, revision);
  });
});
afterEach(() => { vi.clearAllMocks(); vi.unstubAllGlobals(); });

async function start(valid = () => true) {
  const view = await mount(createElement(Probe, { pid: "book" }));
  let pending!: Promise<void>;
  await act(async () => {
    pending = hook.duplicateSelected(["a"], valid, undefined, local, select);
  });
  expect(posts).toBe(1);
  return { pending, view };
}

it("merges later typing without stealing the new selection", async () => {
  let same = true;
  const { pending } = await start(() => same);
  same = false;
  await act(() => hook.edit(book => {
    book.chapters[0].blocks[1].text = "later";
    return book;
  }));
  await act(async () => {
    current = after;
    revision = 2;
    post.resolve(success());
    await pending;
    await hook.flushStrict();
  });
  expect(current.chapters[0].blocks.map(b => b.text)).toEqual(["one", "one", "later"]);
  expect(select).not.toHaveBeenCalled();
  expect([posts, puts]).toEqual([1, 1]);
  await act(async () => hook.undo());
  expect(hook.project?.chapters[0].blocks.map(b => b.text)).toEqual(["one", "one", "two"]);
  await act(async () => hook.undo());
  expect(select).toHaveBeenCalledWith(null);
  expect(current.chapters[0].blocks).toHaveLength(2);
});

it("ignores an old GET delivered after confirmation", async () => {
  const { pending } = await start();
  const old = delayed = deferred();
  const read = speechApi.get("book");
  await act(async () => {
    current = after;
    revision = 2;
    post.resolve(success());
    await pending;
    old.resolve(reply(before, 1));
    await read;
  });
  expect(hook.project).toEqual(after);
  expect(select).toHaveBeenCalledWith(["x"]);
  expect(puts).toBe(0);
});

it("rejects a delayed confirmation after a newer GET and reloads server takes", async () => {
  const { pending } = await start();
  const old = delayed = deferred();
  await act(async () => { post.resolve(success()); });
  current = structuredClone(after);
  current.chapters[0].blocks[0].takes = [take(3)];
  revision = 3;
  await speechApi.get("book");
  await act(async () => {
    old.resolve(reply(after, 2));
    await expect(pending).rejects.toThrow();
  });
  expect(hook.project).toEqual(current);
  expect(select).not.toHaveBeenCalled();
  expect([posts, puts]).toEqual([1, 0]);
});

it("does not install into a different pid", async () => {
  const { view, pending } = await start();
  await view.rerender(createElement(Probe, { pid: "other" }));
  await act(async () => {
    current = after;
    revision = 2;
    post.resolve(success());
    await expect(pending).rejects.toThrow();
  });
  expect(hook.project?.chapters[0].blocks[0].id).toBe("z");
  expect(select).not.toHaveBeenCalled();
});

it("stops before the POST when flushStrict fails", async () => {
  await mount(createElement(Probe, { pid: "book" }));
  failSave = true;
  await act(() => hook.edit(book => ({ ...book, name: "draft" })));
  await act(async () => {
    await expect(hook.duplicateSelected(["a"], () => true, undefined, local, select)).rejects.toThrow();
  });
  expect([posts, puts]).toEqual([0, 1]);
  expect(hook.project?.name).toBe("draft");
});

it.each([409, 422, 200])("rejects %i without retry or local copy", async status => {
  const { pending } = await start();
  await act(async () => {
    post.resolve(status === 200 ? reply({ ids: ["a"], project: after }, 2)
      : Response.json({ error: status === 409 ? "project_changed" : "invalid_selection" }, { status }));
    await expect(pending).rejects.toThrow();
  });
  expect(hook.project).toEqual(before);
  expect(local).not.toHaveBeenCalled();
  expect(select).not.toHaveBeenCalled();
  expect([posts, puts]).toEqual([1, 0]);
});
