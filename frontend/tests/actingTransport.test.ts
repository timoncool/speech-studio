/* eslint-disable react-hooks/globals */
import "./support/initialLanguage";
import { act, createElement, useContext } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { connectActing } from "../src/acting-editor";
import { useStore } from "../src/store";
import { resetProjectRevisions } from "../src/lib/api";
import { useSpeechProject } from "../src/lib/useSpeechProject";
import { useActingSession } from "../src/lib/performance/session";
import { ActingContext } from "../src/lib/performance/editor";
import { mount } from "./support/mounted";
import { project, block, take } from "./support/factories";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const bridge = { read: vi.fn(), save: vi.fn(), open: vi.fn(), close: vi.fn(), unlink: vi.fn() };
connectActing(bridge);
const state = { block_id: "a", take: 1, managed: true, plan_id: "plan", recipe_hash: "private" };
const book = project([block("a", "private line", [take(1)]), block("b", "neighbor")], { _managed_takes: [state] });
const discovery = { pid: "p", rev: 1, ttl_seconds: 600, m1: true, m2: false, capture: false,
  roles: ["role"], blocks: [{ id: "a", role_id: "role" }, { id: "b", role_id: null }] };
let writer: ReturnType<typeof useSpeechProject>;
let session: ReturnType<typeof useActingSession>;

function Probe() {
  const context = useContext(ActingContext);
  return context ? JSON.stringify(context.scopes.get("a")) : null;
}

function Editor() {
  writer = useSpeechProject("p");
  session = useActingSession("p", writer.installed);
  return createElement(ActingContext.Provider, { value: session?.context ?? null }, createElement(Probe));
}

beforeEach(() => {
  vi.resetAllMocks();
  resetProjectRevisions();
  useStore.setState({ stage: "ready", mode: "speech" });
  bridge.open.mockResolvedValue(discovery);
  bridge.close.mockResolvedValue(undefined);
  vi.stubGlobal("fetch", vi.fn(async (url, init) => {
    expect(String(url)).toMatch(/\/projects\/p$/);
    expect(JSON.stringify(init)).not.toMatch(/acting|private/);
    return Response.json(book, { headers: { "x-project-rev": "1" } });
  }));
});
afterEach(() => { vi.unstubAllGlobals(); });

it("isolates late discovery from a second mounted editor", async () => {
  let finish!: (response: typeof discovery) => void;
  bridge.open.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  const first = await mount(createElement(Editor));
  expect(first.container.textContent).toBe("");
  const second = await mount(createElement(Editor));
  const [one, two] = bridge.open.mock.calls;
  expect(one[1]).not.toBe(two[1]);
  await first.unmount();
  await act(async () => { finish(discovery); });
  expect(bridge.close.mock.calls).toEqual([["p", one[1]]]);
  expect(second.container.textContent).toContain("role");
  expect(second.container.textContent).not.toMatch(/private|flac/);
  expect(bridge.read).not.toHaveBeenCalled();
});

it("invalidates a saved callback immediately on a neighbor edit and during PUT", async () => {
  const view = await mount(createElement(Editor));
  const original = session!;
  const previous = writer;
  let finish!: (response: Response) => void;
  vi.mocked(fetch).mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  let saving!: Promise<void>;
  await act(async () => {
    writer.edit(draft => {
      draft.chapters[0].blocks[1].text = "changed";
      return draft;
    });
    await expect(previous.unlinkManaged(state, "request", original.unlink)).rejects.toThrow();
    saving = writer.flushStrict();
  });
  expect(view.container.textContent).toBe("");
  expect(bridge.unlink).not.toHaveBeenCalled();
  await act(async () => {
    finish(Response.json({}, { status: 500 }));
    await expect(saving).rejects.toThrow();
  });
  expect(session).toBeUndefined();
  expect(bridge.open).toHaveBeenCalledTimes(1);
});
