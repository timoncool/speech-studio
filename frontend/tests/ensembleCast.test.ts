import { act, createElement } from "react";
import { afterEach, expect, it, vi } from "vitest";
import type {} from "../src/locales/additions/idea01";
import EnsembleCast from "../src/components/speech/EnsembleCast";
import { planAudition, type Audition } from "../src/lib/ensembleCast";
import { resetProjectRevisions } from "../src/lib/api";
import { followJob } from "../src/lib/followJob";
import { useSpeechProject } from "../src/lib/useSpeechProject";
import { block, project, take } from "./support/factories";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key }, DUB_LANGS: [] }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "ru" } }) }));
vi.mock("../src/lib/followJob", () => ({ followJob: vi.fn() }));

afterEach(() => {
  vi.unstubAllGlobals();
  vi.resetAllMocks();
  resetProjectRevisions();
});

async function setup() {
  const book = project([
    block("n", "Замок", [], { speaker: "Рассказчик" }),
    block("a", "Закрой замок", [take(1)], { speaker: "Анна", review: "approved", approved_take: 1 }),
    block("b", "Jean", [], { speaker: "Борис" }),
  ], { cast: { Анна: "old", Борис: "same" } });
  book.chapters.push({ id: "d", title: "II", blocks: [
    block("c", "Да", [], { speaker: "Вера" }),
    block("r", "Нет", [], { speaker: "Анна", own_ref: { file: "ref", text: "нет", whole: true } }),
    block("v", "Тут", [], { speaker: "Анна", voice: "manual" }),
  ] });
  const calls: (Audition & { stage: string; plan_id?: string })[] = [];
  const jobs = new Map<string, unknown>();
  const cancel = vi.fn();
  const control = { revision: 1, conflict: false, wait: Promise.resolve(), failure: false, unavailable: false };
  vi.stubGlobal("fetch", vi.fn(async (url: string, init: RequestInit) => {
    const path = new URL(url).pathname;
    if (path === "/projects/book") return Response.json(init.body ? JSON.parse(String(init.body)) : book,
      { headers: { "x-project-rev": String(control.revision) } });
    if (path === "/voices") return Response.json({ voices: [{ name: "new", card: { lang: "ru" } }] });
    if (path.endsWith("/review")) return Response.json({ snapshot: "snap", revision: control.revision });
    if (path.endsWith("/cancel")) {
      cancel(path);
      return Response.json({ status: "cancelled" });
    }
    if (!path.endsWith("/candidates")) throw new Error(path);
    const body = JSON.parse(String(init.body));
    const input: typeof calls[number] = body.audition;
    calls.push(input);
    await control.wait;
    if (control.conflict) return Response.json({ error: "snapshot_changed" }, { status: 409 });
    const plan_id = input.cast.Анна ? "B" : "A";
    const scenes = input.scenes.map(scene => ({
      chapter_id: scene.chapter_id,
      items: scene.block_ids.map(block_id => ({
        block_id, hit: false, voice: input.cast.Анна || null, file: plan_id + block_id + ".flac",
        reason: control.unavailable ? "paid_engine" : undefined,
      })),
    }));
    const result = { plan_id, scenes, missing: scenes.flatMap(scene => scene.items).length, paid: false };
    if (input.stage === "plan") return Response.json(result);
    jobs.set(plan_id, result);
    return Response.json({ job_id: plan_id });
  }));
  vi.mocked(followJob).mockImplementation(async id => jobs.get(id));
  const sounds: Sound[] = [];
  class Sound {
    onended: (() => void) | null = null;
    pause = vi.fn();
    play = vi.fn(async () => {});
    src: string;
    constructor(src: string) { this.src = src; sounds.push(this); }
  }
  vi.stubGlobal("Audio", Sound);
  let editor!: ReturnType<typeof useSpeechProject>;
  const edits = vi.fn();
  function Editor() {
    editor = useSpeechProject("book");
    return editor.project && createElement(EnsembleCast, {
      pid: "book", project: editor.project, engines: null, isCurrent: editor.isDiagnosticCurrent,
      edit: change => { edits(); editor.edit(change); },
      flushStrict: async () => {
        if (control.failure) throw new Error("save failed");
        await editor.flushStrict();
      },
      onError: message => { throw new Error(message); },
    });
  }
  const ui = await mount(createElement(Editor));
  const find = (key: string) => Array.from(ui.container.querySelectorAll("button")).find(b => b.textContent?.includes(key));
  const click = async (key: string) => act(async () => find(key)!.click());
  await click("idea01.title");
  const boxes = ui.container.querySelectorAll("input");
  await act(async () => boxes.forEach(box => box.click()));
  const choose = async (value: string) => act(async () => {
    const picker = ui.container.querySelectorAll("select")[1];
    picker.value = value;
    picker.dispatchEvent(new Event("change", { bubbles: true }));
  });
  await choose("new");
  return { ...ui, book, calls, control, sounds, edits, cancel, find, click, choose, editor: () => editor };
}

it("plans two scenes, renders only the changed line again, stops A/B and applies once with editor undo", async () => {
  const ui = await setup();
  expect(ui.calls).toHaveLength(0);
  await ui.click("idea01.plan");
  expect(ui.calls).toEqual([
    { stage: "plan", cast: {}, scenes: [{ chapter_id: "c", block_ids: ["n", "a", "b"] }, { chapter_id: "d", block_ids: ["c", "r", "v"] }] },
    { stage: "plan", cast: { Анна: "new" }, scenes: [{ chapter_id: "c", block_ids: ["a"] }] },
  ]);
  expect(followJob).not.toHaveBeenCalled();
  await ui.click("idea01.render");
  expect(ui.calls.slice(2)).toEqual(ui.calls.slice(0, 2).map((input, i) => ({ ...input, stage: "render", plan_id: i ? "B" : "A" })));
  await ui.click("idea01.original");
  await act(async () => ui.sounds[0].onended!());
  await ui.click("speech.stop");
  expect(ui.sounds[1].pause).toHaveBeenCalled();
  expect(ui.sounds[1].onended).toBeNull();
  await ui.click("idea01.draft");
  await act(async () => ui.sounds[2].onended!());
  expect(ui.sounds.map(sound => sound.src.split("/").pop())).toEqual(["An.flac", "Aa.flac", "An.flac", "Ba.flac"]);
  expect(ui.editor().project).toEqual(ui.book);
  const apply = ui.find("idea01.apply")!;
  await act(async () => { apply.click(); apply.click(); });
  expect(ui.edits).toHaveBeenCalledTimes(1);
  expect(ui.editor().project).toEqual({ ...ui.book, cast: { Анна: "new", Борис: "same" } });
  await act(async () => ui.editor().undo());
  expect(ui.editor().project).toEqual(ui.book);
  expect(document.activeElement).toBe(ui.find("idea01.title"));
});

it("discards a late plan after a new voice choice and closes without writing", async () => {
  const ui = await setup();
  let release!: () => void;
  ui.control.wait = new Promise(resolve => { release = resolve; });
  await ui.click("idea01.plan");
  expect(ui.calls).toHaveLength(1);
  await ui.choose("");
  await act(async () => release());
  expect(ui.find("idea01.render")).toBeUndefined();
  await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
  expect(ui.container.querySelector("dialog")).toBeNull();
  expect(ui.edits).not.toHaveBeenCalled();
  expect(ui.editor().project).toEqual(ui.book);
});

it("surfaces save failure, 409 and paid engines without rendering", async () => {
  const ui = await setup();
  ui.control.failure = true;
  await ui.click("idea01.plan");
  expect(ui.container.textContent).toContain("save failed");
  expect(ui.calls).toHaveLength(0);
  ui.control.failure = false;
  ui.control.conflict = true;
  await ui.click("idea01.plan");
  expect(ui.container.textContent).toContain("idea01.stale");
  ui.control.conflict = false;
  ui.control.unavailable = true;
  await ui.click("idea01.plan");
  expect(ui.find("idea01.render")!.disabled).toBe(true);
  expect(followJob).not.toHaveBeenCalled();
});

it("cancels and detaches the running job on exit", async () => {
  const ui = await setup();
  vi.mocked(followJob).mockImplementationOnce((_id, _kind, options) => new Promise((_resolve, reject) => {
    options!.signal!.addEventListener("abort", () => reject(new Error("aborted")));
  }));
  await ui.click("idea01.plan");
  await ui.click("idea01.render");
  await ui.click("common.cancel");
  expect(vi.mocked(followJob).mock.calls[0][2]!.signal!.aborted).toBe(true);
  expect(ui.cancel).toHaveBeenCalledExactlyOnceWith("/jobs/A/cancel");
  expect(ui.edits).not.toHaveBeenCalled();
});

it("rejects an obsolete revision on confirmation", async () => {
  const ui = await setup();
  await ui.click("idea01.plan");
  await ui.click("idea01.render");
  ui.control.revision++;
  await ui.click("idea01.apply");
  expect(ui.container.textContent).toContain("idea01.stale");
  expect(ui.edits).not.toHaveBeenCalled();
});

it("restricts preview text to selected blocks", async () => {
  const ui = await setup();
  const input = { cast: {}, scenes: [{ chapter_id: "c", block_ids: ["n"] }] };
  await expect(planAudition("book", "snap", { ...input, preview_text: { a: "Test" } })).rejects.toThrow();
  expect(ui.calls).toHaveLength(0);
  await planAudition("book", "snap", { ...input, preview_text: { n: "Test" } });
  expect(ui.calls[0].preview_text).toEqual({ n: "Test" });
});
