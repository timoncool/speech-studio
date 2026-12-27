import { afterEach, expect, it, vi } from "vitest";
import { useStore } from "../src/store";
import * as editor from "../src/acting-editor";

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key } }));

const current = { m1: false, m2: true };
const snapshot = { supported: true, current, pending: null, restart_required: false };

afterEach(() => {
  useStore.setState({ stage: "boot", mode: "speech" });
  window.history.replaceState(null, "", "/");
});

it("tracks synchronous departures from the application's store and page", () => {
  const departed = vi.fn();
  editor.onSpeechDeparture(departed);
  const { setStage, setMode } = useStore.getState();
  expect(editor.speechReady()).toBe(false);
  setStage("ready");
  expect(editor.speechReady()).toBe(true);
  setMode("talk");
  setMode("speech");
  expect(departed).toHaveBeenCalledTimes(1);
  setStage("offline");
  setStage("setup");
  expect(departed).toHaveBeenCalledTimes(2);
  setStage("ready");
  setMode("listening");
  expect(editor.speechReady()).toBe(false);
  setMode("speech");
  window.dispatchEvent(new Event("pagehide"));
  expect(departed).toHaveBeenCalledTimes(4);
  expect(editor.speechReady()).toBe(false);
  window.dispatchEvent(new Event("pageshow"));
});

it("requires a connection, passes only flags and rejects results from a previous visit", async () => {
  const { setStage, setMode } = useStore.getState();
  setStage("ready");
  await expect(editor.readActing()).rejects.toThrow("unavailable");
  await expect(editor.saveActing(current)).rejects.toThrow("unavailable");
  const pending = { m1: true, m2: false };
  const saved = { ...snapshot, pending, restart_required: true };
  const read = vi.fn(async () => snapshot);
  const save = vi.fn(async () => saved);
  const invoke = vi.fn();
  const api = { read, save, invoke };
  editor.connectActing(api);
  expect(Object.keys(editor).sort()).toEqual([
    "connectActing", "onSpeechDeparture", "readActing", "saveActing", "speechReady",
  ]);
  const invalid = { ...pending, command: "invoke" };
  await expect(editor.saveActing(invalid)).rejects.toThrow("Invalid");
  expect(save).not.toHaveBeenCalled();
  expect(invoke).not.toHaveBeenCalled();
  await expect(editor.readActing()).resolves.toEqual(snapshot);
  await expect(editor.saveActing(pending)).resolves.toEqual(saved);
  expect(save).toHaveBeenCalledWith(pending);
  const lateRead = editor.readActing();
  const lateSave = editor.saveActing(current);
  setMode("talk");
  const denied = editor.saveActing(current);
  setMode("speech");
  await expect(denied).rejects.toThrow("unavailable");
  await expect(lateRead).rejects.toThrow("departed");
  await expect(lateSave).rejects.toThrow("departed");
  expect(save).toHaveBeenCalledTimes(2);
});

it.each(["uninterrupted", "live", "stage", "page"])(
  "delivers deferred read and save outcomes only to the original session: %s",
  async transition => {
    vi.resetModules();
    const bridge = await import("../src/acting-editor");
    const { useStore: store } = await import("../src/store");
    store.setState({ stage: "ready", mode: "speech" });
    const { setMode, setStage } = store.getState();
    let resolve!: (value: editor.ActingSnapshot) => void;
    let reject!: (error: Error) => void;
    const success = new Promise<editor.ActingSnapshot>(done => { resolve = done; });
    const failure = new Promise<editor.ActingSnapshot>((_, fail) => { reject = fail; });
    bridge.connectActing({
      read: vi.fn(() => failure).mockReturnValueOnce(success),
      save: vi.fn(() => failure).mockReturnValueOnce(success),
    });
    const successes = [bridge.readActing(), bridge.saveActing(current)];
    const failures = [bridge.readActing(), bridge.saveActing(current)];
    if (transition === "live") {
      setMode("talk");
      setMode("speech");
    } else if (transition === "stage") {
      setStage("offline");
      setStage("ready");
    } else if (transition === "page") {
      window.dispatchEvent(new Event("pagehide"));
      window.dispatchEvent(new Event("pageshow"));
    }
    const error = new Error("adapter failed");
    resolve(snapshot);
    reject(error);
    if (transition === "uninterrupted") {
      for (const result of successes) await expect(result).resolves.toEqual(snapshot);
      for (const result of failures) await expect(result).rejects.toBe(error);
    } else {
      for (const result of [...successes, ...failures]) await expect(result).rejects.toThrow("departed");
    }
  },
);

it("never enables the widget even with a ready Speech store", async () => {
  window.history.replaceState(null, "", "/?widget");
  vi.resetModules();
  const widget = await import("../src/acting-editor");
  const { useStore: widgetStore } = await import("../src/store");
  widgetStore.setState({ stage: "ready", mode: "speech" });
  expect(widget.speechReady()).toBe(false);
  expect(() => widget.connectActing({ read: vi.fn(), save: vi.fn() })).toThrow();
});

it("builds the desktop ESM and the page with one shared store", async () => {
  const { build } = await import("vite");
  const result = await build({ build: { write: false }, logLevel: "error" });
  if (!("output" in result)) throw new Error("Expected one frontend bundle");
  const chunks = result.output.filter(item => item.type === "chunk");
  const bridge = chunks.find(chunk => chunk.fileName === "assets/acting-editor.js");
  const page = chunks.find(chunk => chunk.isEntry && chunk.name === "index");
  expect(result.output.some(item => item.fileName === "index.html")).toBe(true);
  expect(bridge?.exports.slice().sort()).toEqual(Object.keys(editor).sort());
  const stores = chunks.filter(chunk => chunk.moduleIds.some(id => /[/\\]src[/\\]store\.ts$/.test(id)));
  expect(stores).toHaveLength(1);
  const shared = stores[0].fileName;
  expect(shared).toMatch(/^assets\/.+-.+\.js$/);
  expect(page?.imports).toContain(shared);
  expect(bridge?.imports).toContain(shared);
}, 30000);
