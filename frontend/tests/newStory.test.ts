// @vitest-environment happy-dom
import { act, createElement } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ProjectEditor, { type EditorModel } from "../src/components/speech/ProjectEditor";
import { api, resetProjectRevisions } from "../src/lib/api";
import { PROJECT_CHANGED } from "../src/lib/mcpBridge";
import { emptyBlock, newStory } from "../src/lib/blockEdits";
import { speechApi, type SpeechProject } from "../src/lib/speech";
import { followJob } from "../src/lib/followJob";
import { askCloneTerms } from "../src/lib/cloudConsent";
import { block, project, settings, take } from "./support/factories";
import { mount, unmountAll } from "./support/mounted";

let model: EditorModel;
vi.mock("../src/components/speech/EditorView", async original => {
  const view = await original<typeof import("../src/components/speech/EditorView")>();
  return { ...view, renderEditor(value: EditorModel) {
    model = value;
    return view.renderEditor(value);
  } };
});
vi.mock("../src/lib/i18n", () => ({
  default: { language: "en", t: (key: string) => key }, DUB_LANGS: [],
}));
vi.mock("react-i18next", () => {
  const translation = { t: (key: string) => key, i18n: { language: "en" } };
  return { useTranslation: () => translation };
});
vi.mock("../src/lib/cloudConsent", async original => ({
  ...await original<typeof import("../src/lib/cloudConsent")>(), askDirector: async () => true, askCloneTerms: vi.fn(),
}));
vi.mock("../src/lib/followJob", async original => ({
  ...await original<typeof import("../src/lib/followJob")>(), followJob: vi.fn(),
}));
vi.mock("../src/lib/livePlayback", () => ({ useLivePlayback: vi.fn() }));
vi.mock("../src/lib/editorBridge", () => ({ usePublishEditor: vi.fn() }));
vi.mock("../src/lib/engines", async (original) => ({
  ...await original<typeof import("../src/lib/engines")>(), useEngines: () => [],
}));
vi.mock("../src/lib/voices", async (original) => ({
  ...await original<typeof import("../src/lib/voices")>(), useVoices: () => ({ listing: null }),
}));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/components/voices/RefTrim", () => ({ default: () => null }));
vi.mock("../src/components/speech/QualityReport", () => ({ QualityButton: () => null }));
vi.mock("@dnd-kit/sortable", async (original) => ({
  ...await original<typeof import("@dnd-kit/sortable")>(), useSortable: () => ({ transform: null }),
}));

function book() {
  return project([], {
    settings: settings({ timeline: true, lang_voices: { en: "Solo" } }),
    book: { title: "Book", author: "Author", cover: "cover.jpg" },
    chapters: [
      { id: "one", title: "Part I", blocks: [
        block("a", "Hi", [take(1), take(2, { source: "own", cut: [0, 1] })], {
          active: 2, pinned: 2, review: "approved", approved_take: 2, start: 1, end: 4,
          own_ref: { file: "ref.wav", text: "Hi", whole: false }, note: "note", marker: "amber",
        }),
        block("b", "Hello", [], { speaker: "李", lang: "en", voice: "Private", hidden: true }),
      ] },
      { id: "two", title: "Part II", blocks: [
        block("c", "Text", [], { speaker: "İpek" }), block("d", "More"),
      ] },
    ],
    cast: { Анна: "Solo", İpek: "Solo", Лия: "Other" }, cast_params: { Анна: settings().params },
    cast_fx: { Анна: "phone" }, cast_engines: { Анна: "higgs" }, characters: { Лия: {} },
    status: { a: { state: "ready", key: "k2" } },
    tracks: [{ id: "track", name: "Music", gain_db: 0, muted: false,
      clips: [{ id: "media", file: "music.wav", label: "clip", start: 2, duration: 4, cut: null }] }],
  });
}

it("keeps independent settings and media, without inheriting cue, review or take data", () => {
  const original = book();
  const before = structuredClone(original);
  let id = 0;
  const fresh = newStory(original, "Narrator", () => String(++id));
  expect(fresh.chapters).toStrictEqual([{ id: "1", title: "", blocks: [
    emptyBlock("2", "Анна"), emptyBlock("3", "李"), emptyBlock("4", "İpek"), emptyBlock("5", "Лия"),
  ] }]);
  fresh.tracks![0].clips[0].start++;
  fresh.cast_params!.Анна.seed++;
  expect(original).toStrictEqual(before);
  expect(() => newStory(original, "Narrator", () => "a")).toThrow();
  expect(newStory(project([]), "Narrator", () => String(++id)).chapters[0].blocks)
    .toEqual([emptyBlock("7", "Narrator")]);
});

let server: SpeechProject;
let revision: number;
const writes: SpeechProject[] = [];
const bases: string[] = [];
let intercept: (() => Promise<Response>) | undefined;
const reply = () => Response.json(server, { headers: { "x-project-rev": String(revision) } });
const ui = (pid = "a") => createElement(ProjectEditor, { pid, onBack: vi.fn() });

beforeEach(() => {
  vi.useFakeTimers();
  vi.stubGlobal("__APP_VERSION__", "0.0.0");
  resetProjectRevisions();
  server = book();
  revision = 7;
  writes.length = bases.length = 0;
  intercept = undefined;
  vi.spyOn(api, "jobs").mockResolvedValue({ jobs: [], project_job: null });
  vi.stubGlobal("fetch", vi.fn(async (url: string, init?: RequestInit) => {
    if (!/\/projects\/[ab]$/.test(url)) throw new Error(String(url));
    if (init?.method === "PUT") {
      bases.push(new Headers(init.headers).get("x-project-rev")!);
      const body = JSON.parse(String(init.body));
      writes.push(body);
      if (intercept) return intercept();
      server = { ...body, dictionary: [] };
      revision++;
    }
    return reply();
  }));
});

afterEach(async () => {
  await unmountAll();
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  resetProjectRevisions();
});

function button(label: string) {
  const element = Array.from(document.querySelectorAll("button")).find(b => b.textContent === label);
  if (!element) throw new Error(label);
  return element;
}

function open() {
  act(() => document.querySelector<HTMLButtonElement>('[aria-label="nav.editorMore"]')!.click());
  act(() => button("pr036reset.title").click());
  expect(document.querySelector('[role="alertdialog"]')?.textContent, model.jobError ?? "confirmation").toContain("pr036reset.message");
}

const confirm = () => act(async () => { button("pr036reset.confirm").click(); });
const typeLine = (text: string) => act(() => model.edit(p => {
  p.chapters[0].blocks[0].text = text;
  return p;
}));

it("isolates both typing bursts, confirms once and replays the same cast with current revisions", async () => {
  await mount(ui());
  const original = book();
  act(() => { model.setFilterQuery("More"); model.setSelected(["d"]); });
  typeLine("Before");
  open();
  const submit = button("pr036reset.confirm");
  await act(async () => { submit.click(); submit.click(); });
  expect(writes).toHaveLength(2);
  const fresh = writes[1];
  const [chapter] = fresh.chapters;
  const ids = [chapter.id, ...chapter.blocks.map(b => b.id)];
  expect(new Set([...ids, "a", "b", "c", "d", "one", "two"]).size).toBe(11);
  const expected = newStory(original, "Narrator", () => ids.shift()!);
  Reflect.deleteProperty(expected, "dictionary");
  expect(fresh).toEqual(expected);
  expect(model.selected).toEqual([]);
  expect(model.filterQuery).toBe("");
  expect(model.note).toBe("pr036reset.next");
  expect(document.getElementById("block-" + chapter.blocks[0].id)?.querySelector("textarea")).toBeTruthy();
  typeLine("After");
  await act(async () => { await model.flushStrict(); });
  expect(writes[2].chapters[0].blocks[0].text).toBe("After");
  await act(async () => model.undo());
  expect(writes[3]).toEqual(fresh);
  await act(async () => model.undo());
  original.chapters[0].blocks[0].text = "Before";
  expect(writes[4]).toMatchObject({ name: original.name, book: original.book, chapters: original.chapters });
  await act(async () => model.undo());
  expect(writes[5].chapters[0].blocks[0].text).toBe("Hi");
  await act(async () => model.redo());
  await act(async () => model.redo());
  expect(writes[7]).toEqual(fresh);
  expect(bases).toEqual(["7", "8", "9", "10", "11", "12", "13", "14"]);
  expect(writes.every(body => !Object.hasOwn(body, "dictionary"))).toBe(true);
});

it("cancels by button and Escape without touching history or saving", async () => {
  await mount(ui());
  open();
  act(() => button("common.cancel").click());
  await act(async () => { await vi.advanceTimersByTimeAsync(20); });
  expect(document.activeElement?.getAttribute("aria-label")).toBe("nav.editorMore");
  open();
  act(() => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
  expect(model.storyDialog).toBeNull();
  expect(model.project).toEqual(book());
  expect(model.canUndo).toBe(false);
  expect(writes).toEqual([]);
});

it("waits for acknowledgement and retains reassigned voices on reopening without importing", async () => {
  const upload = vi.spyOn(speechApi, "setOwnRef");
  const view = await mount(ui());
  act(() => model.setCast("李", "Reassigned"));
  await act(async () => model.flushStrict());
  let finish!: (answer: Response) => void;
  intercept = () => new Promise(resolve => { finish = resolve; });
  open();
  await confirm();
  expect(model.saving).toBe(true);
  expect(model.note).toBeNull();
  server = { ...writes[1], dictionary: [] };
  revision++;
  await act(async () => { finish(reply()); });
  expect(model.note).toBe("pr036reset.next");
  await view.unmount();
  await mount(ui());
  expect(model.project?.cast).toEqual({ ...book().cast, 李: "Reassigned" });
  expect(model.blocks.map(b => b.speaker)).toEqual(["Анна", "李", "İpek", "Лия"]);
  expect(upload).not.toHaveBeenCalled();
});

it("invalidates consent even when a recording reservation ends before confirmation", async () => {
  await mount(ui());
  open();
  const consent = model.storyDialog!;
  let deny!: (accepted: boolean) => void;
  vi.mocked(askCloneTerms).mockImplementationOnce(() => new Promise(resolve => { deny = resolve; }));
  await act(async () => {
    void model.actions(model.blocks[2]).ownRef(new File(["audio"], "clip.wav"), false, false);
  });
  expect(model.storyBlocked).toBe(true);
  await act(async () => { deny(false); });
  expect(model.storyBlocked).toBe(false);
  await act(async () => consent.confirm());
  expect(model.jobError).toBeTruthy();
  expect(model.project).toEqual(book());
  expect(writes).toEqual([]);
});

it("stops if the preceding flush fails", async () => {
  await mount(ui());
  typeLine("unsaved");
  intercept = async () => { throw new Error("offline"); };
  open();
  await confirm();
  expect(writes).toHaveLength(1);
  expect(model.blocks[0].text).toBe("unsaved");
  expect(model.error).toBeTruthy();
  expect(model.note).toBeNull();
});

it.each([409, 500])("keeps the draft for an explicit recovery choice after %i", async status => {
  await mount(ui());
  intercept = async () => {
    if (status === 409) { server.name = "Remote"; revision++; }
    return Response.json({}, { status });
  };
  open();
  await confirm();
  expect(model.conflict?.canUseServer, model.jobError ?? "recovery").toBe(true);
  expect(model.project?.name).toBe("");
  expect(model.note).toBeNull();
  await act(async () => model.resolveConflict("server"));
  expect(model.project).toEqual(server);
  expect(writes).toHaveLength(1);
});

it("rejects consent after a foreign edit and a queued restart", async () => {
  await mount(ui());
  open();
  server.name = "Remote";
  revision++;
  await act(async () => {
    window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "project", pid: "a" } }));
  });
  await confirm();
  expect(model.project?.name).toBe("Remote");
  expect(model.jobError).toBeTruthy();
  open();
  vi.spyOn(speechApi, "synth").mockRejectedValue(new Error("busy"));
  await act(async () => {
    model.actions(model.blocks[2]).restart!();
    await model.storyDialog!.confirm();
  });
  expect(model.project?.name).toBe("Remote");
  expect(writes).toEqual([]);
});

it("does not carry consent through A-B-A or unmount", async () => {
  const view = await mount(ui());
  open();
  const first = model.storyDialog!;
  await view.rerender(ui("b"));
  await view.rerender(ui());
  await act(async () => first.confirm());
  expect(model.project).toEqual(book());
  open();
  const second = model.storyDialog!;
  await view.unmount();
  await second.confirm();
  expect(writes).toEqual([]);
});

it("ignores a late director response and allows another run after entering a line", async () => {
  const view = await mount(ui());
  vi.spyOn(speechApi, "extend").mockResolvedValue({ job_id: "write" });
  const lines = [{ speaker: "Анна", text: "Continuation", direction: "" }];
  let finish!: (answer: { lines: typeof lines }) => void;
  vi.mocked(followJob).mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  act(() => model.setAsking({ mode: "extend", error: null }));
  await act(async () => { void model.direct("request", 1); });
  expect(model.enriching).toBe(true);
  await view.rerender(ui("b"));
  await view.rerender(ui());
  open();
  await confirm();
  await act(async () => { finish({ lines }); });
  expect(model.blocks.map(b => b.text)).toEqual(["", "", "", ""]);
  expect(speechApi.extend).toHaveBeenCalledTimes(1);
  typeLine("Start");
  vi.mocked(followJob).mockResolvedValueOnce({ lines });
  act(() => model.setAsking({ mode: "extend", error: null }));
  await act(async () => model.direct("request", 1));
  expect(model.blocks.at(-1)?.text).toBe("Continuation");
  expect(speechApi.extend).toHaveBeenCalledTimes(2);
});
