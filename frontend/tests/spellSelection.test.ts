import "./support/initialLanguage";
import { settings } from "./support/factories";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ProjectEditor, { type EditorModel } from "../src/components/speech/ProjectEditor";
import * as view from "../src/components/speech/EditorView";
import { ApiError } from "../src/lib/api";
import { PROJECT_CHANGED } from "../src/lib/mcpBridge";
import { emptyBlock } from "../src/lib/blockEdits";
import { speechApi } from "../src/lib/speech";
import i18n from "../src/lib/i18n";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const spell = vi.hoisted(() => vi.fn<(ids: readonly string[], locale: string) => Promise<number | null>>());
vi.mock("../src/lib/useSpeechProject", async importOriginal => {
  const actual = await importOriginal<typeof import("../src/lib/useSpeechProject")>();
  return { ...actual, useSpeechProject(pid: string) {
    const editor = actual.useSpeechProject(pid);
    return { ...editor, spellSelected: spell.getMockImplementation() ? spell : editor.spellSelected };
  } };
});
vi.mock("../src/lib/speech", async importOriginal => {
  const original = await importOriginal<typeof import("../src/lib/speech")>();
  return { ...original, speechApi: { ...original.speechApi, get: vi.fn(), put: vi.fn(), synth: vi.fn(), queue: vi.fn(async () => ({ queue: [] })) } };
});
vi.mock("../src/lib/voices", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/voices")>(), useVoices: () => ({ listing: null }),
}));
vi.mock("../src/lib/engines", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/engines")>(), useEngines: () => null,
}));

let root: Root;
let host: HTMLElement;
let model: EditorModel;
const mount = (pid: string) => act(async () => { root.render(createElement(ProjectEditor, { pid, onBack: vi.fn() })); });
const select = (...ids: string[]) => act(async () => { model.setSelected(ids); });
const button = () => Array.from(host.querySelectorAll("button")).find(item => item.textContent === "Spell out numbers");
const status = () => Array.from(host.querySelectorAll('[role="status"]'))
  .filter(node => !node.closest('[role="toolbar"]'))
  .map(node => node.textContent).join("");
async function start() {
  let resolve!: (n: number | null) => void;
  spell.mockImplementationOnce(() => new Promise(done => { resolve = done; }));
  const action = button()!;
  await act(async () => { action.click(); action.click(); });
  expect(action.disabled).toBe(true);
  expect(action.getAttribute("aria-busy")).toBe("true");
  return (n: number | null) => act(async () => { resolve(n); });
}

beforeEach(async () => {
  vi.stubGlobal("__APP_VERSION__", "0.0.0");
  vi.stubGlobal("fetch", vi.fn(async () => Response.json({}, { status: 503 })));
  spell.mockReset().mockRejectedValue(new Error("Unexpected conversion"));
  vi.mocked(speechApi.put).mockReset().mockImplementation(async (_, project) => project);
  await i18n.changeLanguage("en-GB");
  vi.mocked(speechApi.get).mockImplementation(async () => ({
    kind: "speech", version: 1, name: "Book", created: 1, dictionary: [], cast: {},
    settings: settings({ lang: "ru", engine: "higgs" }),
    chapters: [{ id: "c", title: "", blocks: [
      emptyBlock("a", "A", "1"), emptyBlock("b", "B", "2"), emptyBlock("empty", "C", " "),
    ] }],
  }));
  const render = view.renderEditor;
  vi.spyOn(view, "renderEditor").mockImplementation(value => { model = value; return render(value); });
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
  await mount("A");
});

afterEach(async () => {
  await act(async () => { root.unmount(); });
  host.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  expect(speechApi.synth).not.toHaveBeenCalled();
});

it("shows a keyboard button only for a selection and counts actual changes", async () => {
  expect(button()).toBeUndefined();
  await select("empty");
  expect(button()?.disabled).toBe(true);
  await select("b", "a");
  expect(button()?.disabled).toBe(false);
  expect(button()?.tabIndex).toBe(0);
  const finish = await start();
  expect(spell).toHaveBeenCalledExactlyOnceWith(["b", "a"], "en-GB");
  await finish(1);
  expect(host.querySelector('[role="toolbar"] [role="status"]')?.textContent).toBe("Selected: 2");
  expect(status()).toBe("Blocks with numbers converted to words: 1");
  expect(button()?.disabled).toBe(false);
  await (await start())(0);
  expect(status()).toBe("No blocks were changed.");
  await (await start())(null);
  expect(status()).toBe("");
});

it("disables conversion for the visible selection until a project refresh finishes", async () => {
  await select("a");
  const fresh = structuredClone(model.project!);
  let finish!: () => void;
  vi.mocked(speechApi.get).mockImplementationOnce(() => new Promise(resolve => { finish = () => resolve(fresh); }));
  await act(async () => {
    window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, {
      detail: { changed: "project", pid: "A", by: "agent" },
    }));
  });
  expect(button()?.disabled).toBe(true);
  await act(async () => { button()!.click(); });
  expect(spell).not.toHaveBeenCalled();
  await act(async () => { finish(); });
  expect(button()?.disabled).toBe(false);
});

it("allows ordinary typing but disables conversion until a merged save is acknowledged", async () => {
  await select("a");
  await act(async () => {
    model.edit(project => {
      project.chapters[0].blocks[1].text = "typed";
      return project;
    });
  });
  expect(button()?.disabled).toBe(false);
  let acknowledge!: () => void;
  vi.mocked(speechApi.put)
    .mockRejectedValueOnce(new ApiError("project_changed", "revision"))
    .mockImplementationOnce((_, sent) => new Promise(resolve => { acknowledge = () => resolve(sent); }));
  let saving!: Promise<void>;
  await act(async () => { saving = model.flushStrict(); });
  expect(speechApi.put).toHaveBeenCalledTimes(2);
  expect(button()?.disabled).toBe(true);
  await act(async () => { button()!.click(); });
  expect(spell).not.toHaveBeenCalled();
  await act(async () => { acknowledge(); await saving; });
  expect(button()?.disabled).toBe(false);
});

it("disables conversion for ambiguous IDs but allows a unique block in the same selection", async () => {
  await act(async () => {
    model.edit(project => {
      project.chapters.push({ id: "other", title: "", blocks: [emptyBlock("a", "A", "3")] });
      return project;
    });
  });
  await select("a");
  expect(button()?.disabled).toBe(true);
  await act(async () => { button()!.click(); });
  expect(spell).not.toHaveBeenCalled();
  await select("a", "b");
  expect(button()?.disabled).toBe(false);
  await act(async () => { model.undo(); });
});

it("cancels on a different selection and does not unlock a newer request", async () => {
  await select("a");
  const first = await start();
  await select("b");
  const second = await start();
  await first(1);
  expect(status()).toBe("");
  expect(button()?.disabled).toBe(true);
  await second(0);
  expect(status()).toBe("No blocks were changed.");
  await select();
  expect(button()).toBeUndefined();
});

it("does not report an old project result", async () => {
  await select("a");
  const finish = await start();
  await mount("B");
  await finish(1);
  expect(status()).toBe("");
  await select("b");
  expect(button()?.disabled).toBe(false);
});

it("cancels the actual writer on deselection and undoes a complete retry in one step", async () => {
  spell.mockReset();
  let resolve!: (answer: { blocks: string[] }) => void;
  const post = vi.spyOn(speechApi, "spellNumerals").mockImplementationOnce(() => new Promise(done => { resolve = done; }));
  await select("a", "b");
  await act(async () => { button()!.click(); });
  await select("a");
  await act(async () => { resolve({ blocks: ["one", "two"] }); });
  expect(model.canUndo).toBe(false);
  expect(speechApi.put).not.toHaveBeenCalled();
  await select("a", "b");
  post.mockResolvedValueOnce({ blocks: ["one", "two"] });
  await act(async () => { button()!.click(); });
  expect(model.blocks.slice(0, 2).map(block => block.text)).toEqual(["one", "two"]);
  await act(async () => { model.undo(); });
  expect(model.blocks.slice(0, 2).map(block => block.text)).toEqual(["1", "2"]);
  expect(model.canUndo).toBe(false);
});

it("shows the current error and allows retry without synthesis", async () => {
  await select("a");
  spell.mockRejectedValueOnce(new Error("conversion failed"));
  await act(async () => { button()!.click(); });
  expect(host.textContent).toContain("conversion failed");
  expect(button()?.disabled).toBe(false);
  await (await start())(1);
  expect(host.textContent).not.toContain("conversion failed");
  expect(status()).toBe("Blocks with numbers converted to words: 1");
});
