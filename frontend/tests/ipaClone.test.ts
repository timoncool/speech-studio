// @vitest-environment happy-dom
import "./support/initialLanguage";
import { act, createElement } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import { block, project, take } from "./support/factories";
import ProjectEditor, { type EditorModel } from "../src/components/speech/ProjectEditor";
import { api, resetProjectRevisions } from "../src/lib/api";
import { speechApi, type SpeechProject } from "../src/lib/speech";
import type { ActingEditor } from "../src/lib/performance/editor";

let model: EditorModel;
let annotated: boolean;
vi.mock("../src/lib/performance/session", () => ({
  useActingSession: (pid: string, installed?: { revision: number; project: SpeechProject }) => installed && ({
    context: {
      pid, revision: installed.revision,
      scopes: new Map(installed.project.chapters.flatMap(chapter => chapter.blocks.map(({ id }) => [
        id, { role: null, source: "inherit", linkedTakes: [], actions: [], reason: "unavailable_handler" },
      ] as const))),
      ipa: async (_pid, block_id, rev) => {
        const digest = "7692c3ad3540bb803c020b3aee66cd8887123234ea0c6e7143c0add73ff431ed";
        const note = { id: "private", source: { block_id, digest, from: 0, to: 3, expected: "one" }, ipa: "PRIVATE" };
        return { pid, rev, block_id, digest, writable: true,
          entries: annotated && block_id === "a" ? [{ ...note, stale: false }] : [],
          stale: block_id === "b" ? [{ ...note, id: "removed", stale: true }] : [] };
      },
    } satisfies ActingEditor,
  }),
}));
vi.mock("../src/lib/voices", async original => ({
  ...await original<typeof import("../src/lib/voices")>(), useVoices: () => ({ listing: null }),
}));
vi.mock("../src/lib/livePlayback", () => ({ useLivePlayback: () => null }));
vi.mock("../src/components/speech/EditorView", () => ({
  renderEditor: (current: EditorModel) => { model = current; return null; },
}));

const initial = project([], { chapters: [
  { id: "first", title: "", blocks: [block("a", "one", [take(1)], { note: "memo" })] },
  { id: "second", title: "", blocks: [block("b", "one"), block("c", "one")] },
] });
const posts: unknown[] = [];
const puts: string[] = [];
beforeEach(() => {
  resetProjectRevisions();
  annotated = true;
  posts.length = puts.length = 0;
  vi.spyOn(api, "jobs").mockResolvedValue({ jobs: [], project_job: null });
  vi.spyOn(speechApi, "engines").mockResolvedValue({ engines: [] });
  let book = structuredClone(initial);
  let revision = 1;
  vi.stubGlobal("fetch", vi.fn(async (url: string, init: RequestInit) => {
    const reply = (value: unknown) => Response.json(value, { headers: { "x-project-rev": String(revision) } });
    if (url.endsWith("/projects/book/duplicate-blocks")) {
      posts.push(JSON.parse(String(init.body)));
      book.chapters[0].blocks.push(block("x", "one"));
      book.chapters[1].blocks.splice(1, 0, block("y", "one"));
      revision++;
      return reply({ ids: ["x", "y"], project: book });
    }
    if (!url.endsWith("/projects/book")) throw Error(url);
    if (init.method === "PUT") {
      puts.push(String(init.body));
      book = JSON.parse(String(init.body));
      revision++;
    }
    return reply(book);
  }));
});
afterEach(() => { vi.restoreAllMocks(); vi.unstubAllGlobals(); });

async function choose() {
  await mount(createElement(ProjectEditor, { pid: "book", onBack: vi.fn() }));
  await act(() => model.setSelected(["b", "a"]));
  await act(() => model.actions(model.blocks[1]).menu(10, 10));
  await act(() => model.setFilterQuery("missing"));
  await act(async () => {
    const ids = model.menuIds();
    model.setMenu(null);
    await Promise.all([model.cloneChosen(ids), model.cloneChosen(ids)]);
  });
}

it("duplicates mixed chapters once and restores selection and anchor", async () => {
  await choose();
  expect(posts).toEqual([{ revision: 1, ids: ["a", "b"] }]);
  expect(puts).toHaveLength(0);
  expect(model.selected).toEqual(["x", "y"]);
  expect(model.filterQuery).toBe("");
  expect(model.blocks[1]).toMatchObject({ takes: [], active: null, note: "" });
  await act(async () => model.undo());
  expect(model.selected).toEqual(["b", "a"]);
  expect(model.canUndo).toBe(false);
  await act(() => model.actions(model.blocks[2]).select(true, false));
  expect(model.selected).toEqual(["b", "a", "c"]);
  await act(async () => model.redo());
  expect(model.selected).toEqual(["x", "y"]);
  await act(() => model.actions(model.blocks[4]).select(true, false));
  expect(model.selected).toEqual(["x", "y", "b", "c"]);
  expect(puts).toHaveLength(2);
  expect(puts.join("")).not.toMatch(/PRIVATE|ipa_annotations/);
  await act(() => model.actions(model.blocks[1]).setText("changed"));
  expect(model.blocks[0].text).toBe("one");
  await act(async () => model.flushStrict());
});

it("uses local undo for confirmed empty and stale notes", async () => {
  annotated = false;
  await choose();
  expect(posts).toEqual([]);
  expect(model.blocks).toHaveLength(5);
  await act(async () => model.undo());
  expect(model.blocks).toHaveLength(3);
});
