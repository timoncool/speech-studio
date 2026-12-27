import "./support/initialLanguage";
import { act, createElement, useLayoutEffect } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { emptyBlock, patchReviewedBlock } from "../src/lib/blockEdits";
import { speechApi, type Block, type SpeechProject, type Take } from "../src/lib/speech";
import { useSpeechProject } from "../src/lib/useSpeechProject";
import { PROJECT_CHANGED } from "../src/lib/mcpBridge";
import { ApiError } from "../src/lib/api";

vi.mock("../src/lib/speech", async importOriginal => {
  const original = await importOriginal<typeof import("../src/lib/speech")>();
  return { ...original, speechApi: { ...original.speechApi, get: vi.fn(), put: vi.fn() } };
});

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

function project(): SpeechProject {
  return {
    kind: "speech", version: 1, name: "Book", created: 1, dictionary: [],
    settings: { lang: "ru", engine: "higgs", normalize_off: [], qc: {}, params: {}, cloud_values: {} } as SpeechProject["settings"],
    cast: { B: "voice" }, cast_engines: { B: "fish" },
    chapters: [{ id: "c", title: "", blocks: [
      emptyBlock("a", "A", "1"), { ...emptyBlock("b", "B", "2"), lang: "en" },
      { ...emptyBlock("c", "C", "3"), engine: "qwen" },
      { ...emptyBlock("d", "D", "4"), hidden: true }, emptyBlock("e", "E", " "),
    ] }],
  };
}

let root: Root | null;
let editor: ReturnType<typeof useSpeechProject>;
function Probe({ pid }: { pid: string }) {
  const value = useSpeechProject(pid);
  useLayoutEffect(() => { editor = value; });
  return null;
}
const mount = (pid = "A") => act(async () => { root!.render(createElement(Probe, { pid })); });
const rows = () => editor.project!.chapters[0].blocks;
const texts = () => rows().map(block => block.text);
const edit = (change: (blocks: Block[], p: SpeechProject) => void) => act(async () => {
  editor.edit(p => { change(p.chapters[0].blocks, p); return p; });
});

function request(ids = ["c", "a", "b"]) {
  let resolve!: (blocks: (string | null)[]) => void;
  let reject!: (error: Error) => void;
  vi.spyOn(speechApi, "spellNumerals").mockImplementationOnce(() => new Promise((yes, no) => {
    resolve = blocks => yes({ blocks });
    reject = no;
  }));
  const result = editor.spellSelected(ids, "en-GB");
  return {
    result, reject,
    finish: (expected: number | null, blocks = ["one", "two", "three"]) => act(async () => {
      resolve(blocks);
      expect(await result).toBe(expected);
    }),
    resolve,
  };
}

beforeEach(async () => {
  vi.mocked(speechApi.get).mockReset().mockImplementation(async () => project());
  vi.mocked(speechApi.put).mockReset().mockImplementation(async (_, p) => p);
  root = createRoot(document.createElement("div"));
  await mount();
  expect(editor.project).not.toBeNull();
});
afterEach(async () => {
  await act(async () => { root?.unmount(); });
  vi.restoreAllMocks();
});

it("posts only the ordered language, text and engine with the regional locale", async () => {
  const fetch = vi.spyOn(globalThis, "fetch").mockResolvedValue(Response.json({ blocks: ["1", null, "3"] }));
  expect(await editor.spellSelected(["c", "d", "b", "e", "a", "a"], "en-GB")).toBe(0);
  expect(fetch).toHaveBeenCalledTimes(1);
  const [url, init] = fetch.mock.calls[0];
  expect(String(url)).toMatch(/\/text\/spell-numerals$/);
  expect(init?.method).toBe("POST");
  expect(JSON.parse(String(init?.body))).toEqual({ locale: "en-GB", blocks: [
    { text: "1", lang: "ru", engine: "higgs" }, { text: "2", lang: "en", engine: "fish" },
    { text: "3", lang: "ru", engine: "qwen" },
  ] });
  expect(editor.canUndo).toBe(false);
  expect(speechApi.put).not.toHaveBeenCalled();
});

it("keeps inherited language when the save omits an empty override", async () => {
  await edit(blocks => { blocks[1].lang = ""; });
  const pending = request(["b"]);
  expect(speechApi.spellNumerals).toHaveBeenCalledWith({
    locale: "en-GB", blocks: [{ text: "2", lang: "ru", engine: "fish" }],
  });
  vi.mocked(speechApi.put).mockImplementationOnce(async (_, sent) => {
    const saved = structuredClone(sent);
    delete saved.chapters[0].blocks[1].lang;
    return saved;
  });
  await act(async () => { await editor.flushStrict(); });
  expect(rows()[1].lang).toBeUndefined();
  await pending.finish(1, ["два"]);
  expect(rows()[1].text).toBe("два");
});

it("refuses both completion and start until the merged PUT is installed", async () => {
  await edit(blocks => { blocks[0].text = "11"; });
  const pending = request(["b"]);
  let acknowledge!: () => void;
  vi.mocked(speechApi.put)
    .mockRejectedValueOnce(new ApiError("project_changed", "revision"))
    .mockImplementationOnce((_, sent) => new Promise(resolve => { acknowledge = () => resolve(sent); }));
  let saving!: Promise<void>;
  await act(async () => { saving = editor.flushStrict(); });
  expect(speechApi.put).toHaveBeenCalledTimes(2);
  await pending.finish(null, ["two"]);
  expect(await editor.spellSelected(["b"], "en-GB")).toBeNull();
  expect(speechApi.spellNumerals).toHaveBeenCalledTimes(1);
  await act(async () => { acknowledge(); await saving; });
  expect(rows()[1].text).toBe("2");
  await request(["b"]).finish(1, ["two"]);
  expect(editor.canUndo).toBe(true);
  await act(async () => { editor.undo(); });
  expect(texts().slice(0, 2)).toEqual(["11", "2"]);
});

it("isolates a reordered mixed batch from typing on both sides", async () => {
  const original = editor.project;
  const pending = request();
  await edit(blocks => { blocks[1].text = "typed"; blocks.reverse(); });
  await pending.finish(2);
  expect(texts()).toEqual([" ", "4", "three", "typed", "one"]);
  expect(original).toEqual(project());
  await edit(blocks => { blocks[3].text = "later"; });
  await act(async () => { editor.undo(); });
  expect(texts()[3]).toBe("typed");
  await act(async () => { editor.undo(); });
  expect(texts()).toEqual([" ", "4", "3", "typed", "1"]);
  await act(async () => { editor.redo(); });
  expect(texts()).toEqual([" ", "4", "three", "typed", "one"]);
});

it("compares inherited defaults and cloud settings only where they affect conversion", async () => {
  await edit(blocks => {
    blocks[1].engine = "higgs";
    blocks[1].voice = "local";
    blocks[2].lang = "en";
    blocks[2].engine = "google";
  });
  const pending = request();
  await edit((_, p) => {
    p.settings.lang = "fr";
    p.settings.cloud_model = "other";
    p.settings.cloud_voice = "new";
  });
  await pending.finish(1);
  expect(texts().slice(0, 3)).toEqual(["1", "two", "3"]);
});

it("skips changed cast, explicit voice and removed blocks", async () => {
  const pending = request();
  await edit((blocks, p) => { p.cast.B = "other"; blocks[0].voice = "new"; blocks.splice(2, 1); });
  await pending.finish(0);
  expect(texts()).toEqual(["1", "2", "4", " "]);
});

it("skips ambiguous, hidden and changed language blocks", async () => {
  const pending = request();
  await edit(blocks => { blocks.push({ ...blocks[0] }); blocks[1].hidden = true; blocks[2].lang = "fr"; });
  await pending.finish(0);
  expect(texts()).toEqual(["1", "2", "3", "4", " ", "1"]);
});

it("keeps current approvals without reviving the approval of a previous take", async () => {
  await edit(blocks => {
    for (const block of blocks.slice(0, 2)) {
      block.takes = [1, 2].map(n => ({ n, file: String(n), key: String(n), created: n } as Take));
      block.active = 1;
      patchReviewedBlock(block, { review: "approved" });
    }
  });
  const pending = request();
  await edit(blocks => patchReviewedBlock(blocks[1], { active: 2 }));
  await pending.finish(3);
  expect(rows()[0]).toMatchObject({ text: "one", review: "approved", approved_take: 1, approved_take_inferred: false });
  expect(rows()[1]).toMatchObject({ text: "two", active: 2, review: "", approved_take: null, approved_take_inferred: false });
});

it("checks the current approval against the active and pinned takes when applying text", async () => {
  const pending = request();
  await edit(blocks => {
    for (const block of blocks.slice(0, 3)) {
      block.takes = [1, 2].map(n => ({ n, file: String(n), key: String(n), created: n } as Take));
      block.active = 2;
      block.review = "approved";
      block.approved_take = 2;
      block.approved_take_inferred = true;
    }
    blocks[0].approved_take = 1;
    blocks[1].pinned = 1;
  });
  await pending.finish(3);
  expect(rows()[0]).toMatchObject({ text: "one", active: 2, review: "", approved_take: null, approved_take_inferred: false });
  expect(rows()[1]).toMatchObject({ text: "two", pinned: 1, review: "", approved_take: null, approved_take_inferred: false });
  expect(rows()[2]).toMatchObject({ text: "three", review: "approved", approved_take: 2, approved_take_inferred: true });
});

it("does not send empty selections or save no-ops", async () => {
  const spell = vi.spyOn(speechApi, "spellNumerals");
  expect(await editor.spellSelected([], "ru")).toBe(0);
  expect(await editor.spellSelected(["d", "e"], "ru")).toBe(0);
  expect(spell).not.toHaveBeenCalled();
  await request().finish(0, [null, "2", "3"]);
  await editor.flushStrict();
  expect(editor.canUndo).toBe(false);
  expect(speechApi.put).not.toHaveBeenCalled();
});

it.each([{ blocks: ["one"] }, { blocks: ["one", " ", null] }, { blocks: ["one", 1, null] }])(
  "rejects malformed batches atomically: %j", async response => {
    vi.spyOn(speechApi, "spellNumerals").mockResolvedValue(response as { blocks: (string | null)[] });
    await expect(editor.spellSelected(["a", "b", "c"], "ru")).rejects.toMatchObject({ code: "invalid_response" });
    expect(texts()).toEqual(["1", "2", "3", "4", " "]);
    expect(editor.canUndo).toBe(false);
    expect(speechApi.put).not.toHaveBeenCalled();
  },
);

it("ignores a superseded request and an error after A to B to A", async () => {
  const first = request();
  const second = request();
  await first.finish(null);
  await mount("B");
  await mount();
  second.reject(new Error("old"));
  expect(await second.result).toBeNull();
  expect(editor.canUndo).toBe(false);
});

it("ignores completion after unmount", async () => {
  const pending = request();
  await act(async () => { root!.unmount(); root = null; });
  await pending.finish(null);
  expect(speechApi.put).not.toHaveBeenCalled();
});

it("invalidates on replace, install and deletion", async () => {
  const first = request();
  await act(async () => { await editor.replace(async () => project()); });
  await first.finish(null);
  const second = request();
  await act(async () => { editor.install(project()); });
  await second.finish(null);
  const third = request();
  await act(async () => {
    window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "project", pid: "A", deleted: true } }));
  });
  await third.finish(null);
  expect(speechApi.put).not.toHaveBeenCalled();
});

it("invalidates pending operations on undo and redo", async () => {
  await edit(blocks => { blocks[0].text = "new"; });
  const first = request();
  await act(async () => { editor.undo(); });
  await first.finish(null);
  const second = request();
  await act(async () => { editor.redo(); });
  await second.finish(null);
});
