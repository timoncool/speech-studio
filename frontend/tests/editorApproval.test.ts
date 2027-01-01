import { act, createElement, type ComponentType } from "react";
import { afterAll, afterEach, beforeEach, expect, it, vi } from "vitest";
import { resetProjectRevisions } from "../src/lib/api";
import { PROJECT_CHANGED } from "../src/lib/mcpBridge";
import type { SpeechProject } from "../src/lib/speech";
import type { useSpeechProject } from "../src/lib/useSpeechProject";
import { block, project, take } from "./support/factories";
import { mount } from "./support/mounted";

const request = vi.hoisted(() => {
  const transport = vi.fn<(url: string, init: RequestInit) => Promise<Response>>();
  vi.stubGlobal("fetch", transport);
  return transport;
});
vi.mock("../src/lib/i18n", () => ({
  default: { t: (key: string) => key, language: "en" }, DUB_LANGS: [{ code: "en", name: "English" }],
}));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }) }));
vi.mock("../src/lib/livePlayback", () => ({ useLivePlayback: () => null }));
vi.mock("../src/lib/engines", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/engines")>(), useEngines: () => null,
}));
vi.mock("../src/lib/voices", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/voices")>(), useVoices: () => ({ listing: { voices: [] } }),
}));
vi.mock("../src/components/voices/RefTrim", () => ({ default: () => null }));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/components/speech/EngineSelect", () => ({ default: () => null }));

let editor: ReturnType<typeof useSpeechProject>;
vi.mock("../src/lib/useSpeechProject", async importOriginal => {
  const actual = await importOriginal<typeof import("../src/lib/useSpeechProject")>();
  return { ...actual, useSpeechProject(pid: string) {
    editor = actual.useSpeechProject(pid);
    return editor;
  } };
});

type Props = { pid: string; onBack: () => void };
const { default: ProjectEditor } = await vi.importActual<{ default: ComponentType<Props> }>(
  "../src/components/speech/ProjectEditor",
);

let server: SpeechProject;
let revision: number;
const blocks = () => editor.project!.chapters[0].blocks;
const first = () => blocks()[0];
const approved = { review: "approved", approved_take: 1, approved_take_inferred: false };
const cleared = { review: "", approved_take: null, approved_take_inferred: false };

beforeEach(async () => {
  vi.useFakeTimers();
  resetProjectRevisions();
  revision = 1;
  server = project([block("a", "one two", [take(1), take(2)]), block("b", "other", [take(4)]), block("c", "empty")]);
  request.mockImplementation(async (url, init) => {
    if (url.endsWith("/jobs?pid=p")) return Response.json({ jobs: [], project_job: null });
    if (!url.endsWith("/projects/p")) throw new Error("Unexpected request: " + url);
    if (init.method === "PUT") {
      server = JSON.parse(String(init.body));
      revision++;
    }
    return Response.json(server, { headers: { "x-project-rev": String(revision) } });
  });
  await mount(createElement(ProjectEditor, { pid: "p", onBack: vi.fn() }));
  expect(request.mock.calls.some(([, init]) => init.method === "PUT")).toBe(false);
});

afterEach(() => {
  vi.useRealTimers();
  request.mockClear();
});
afterAll(() => { vi.unstubAllGlobals(); });

function button(key: string, selector = "button") {
  const found = [...document.querySelectorAll<HTMLButtonElement>(selector)].find(
    item => item.getAttribute("aria-label") === key || item.textContent.trim() === key);
  if (!found) throw new Error("Missing action: " + key);
  return found;
}

const click = (key: string, selector?: string) => act(async () => { button(key, selector).click(); });
const save = () => act(async () => { await editor.flushStrict(); });
const reload = () => act(async () => { await editor.reload(); });
async function menu(key: string) {
  await act(async () => {
    document.querySelector('[data-mcp-row^="block 1 "]')!.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true }));
  });
  await click(key, '[role="menuitem"]');
}

it("waits for the refreshed project before validating the two comparison takes", async () => {
  let deliver!: (response: Response) => void;
  request.mockReturnValueOnce(new Promise<Response>(resolve => { deliver = resolve; }));
  server.chapters[0].blocks[0].takes.push(take(5), take(6));
  let done = false;
  await act(async () => {
    const refreshed = Promise.resolve(editor.reload()).then(() => { done = true; });
    await Promise.resolve();
    expect(done).toBe(false);
    deliver(Response.json(server, { headers: { "x-project-rev": String(++revision) } }));
    await refreshed;
  });
  expect(done).toBe(true);
  expect(first().takes.slice(-2)).toEqual([take(5), take(6)]);
});

it("keeps a row approval through a competing job, reload and undo of a later edit", async () => {
  await click("speech.blockPanel");
  await click("review.approved");
  expect(first()).toMatchObject(approved);
  server.chapters[0].blocks[0].takes.push(take(3));
  server.chapters[0].blocks[0].active = 3;
  revision++;
  await act(async () => {
    window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "project", pid: "p", by: "agent", job: true } }));
    await editor.flushStrict();
  });
  await reload();
  expect(first()).toMatchObject({ ...approved, active: 1, takes: [take(1), take(2), take(3)] });
  await menu("speech.menuFix");
  expect(first()).toMatchObject({ ...cleared, review: "fix" });
  await click("speech.undo");
  expect(first()).toMatchObject({ ...approved, active: 1, takes: [take(1), take(2), take(3)] });
  await click("speech.redo");
  expect(first()).toMatchObject({ ...cleared, review: "fix" });
});

it("approves only voiced selections in one undo step", async () => {
  for (const box of document.querySelectorAll<HTMLInputElement>('input[aria-label="speech.selectBlock"]')) {
    await act(async () => box.click());
  }
  await click("review.approveSelected");
  expect(blocks().map(b => b.approved_take)).toEqual([1, 4, undefined]);
  expect(blocks()[2].review).toBeUndefined();
  await click("speech.undo");
  expect(blocks().every(b => !b.review && b.approved_take == null)).toBe(true);
  await click("speech.redo");
  expect(blocks()[1]).toMatchObject({ ...approved, approved_take: 4 });
});

it("switches takes during QC and requires a fresh decision compatible with the pin", async () => {
  await menu("review.approveSelected");
  await click("speech.blockPanel");
  await click("speech.pinTake");
  await save();
  server.chapters[0].blocks[0].takes[1].qc = { text_checked: true, wer: 0, words: 1, inserted: 0, deleted: 0,
    substituted: 0, heard: "one", passed: true, similarity: null, similar: null, issues: [] };
  revision++;
  await act(async () => {
    const select = document.querySelector<HTMLSelectElement>('select[aria-label="speech.takes"]')!;
    select.value = "2";
    select.dispatchEvent(new Event("change", { bubbles: true }));
    window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "project", pid: "p", by: "agent", job: true } }));
    await editor.flushStrict();
  });
  expect(first()).toMatchObject({ ...cleared, active: 2, pinned: 1 });
  expect(first().takes[1].qc?.passed).toBe(true);
  await click("review.approved");
  expect(first().review).toBe("");
  await click("speech.pinTake");
  await click("review.approved");
  await save();
  await reload();
  expect(first()).toMatchObject({ ...approved, active: 2, pinned: 2, approved_take: 2 });
});

it.each([{ active: 2 }, { pinned: 1 }, { id: "changed" }, { takes: [take(1, { file: "other.wav" })] }])(
  "does not approve a snapshot changed before React publishes it: %o", async change => {
    await click("speech.blockPanel");
    await act(async () => {
      editor.edit(p => {
        Object.assign(p.chapters[0].blocks[0], change);
        return p;
      });
      button("review.approved").click();
    });
    expect(first().review).not.toBe("approved");
    expect(first().approved_take).toBeUndefined();
  });

it("keeps review on the original only when duplicating, fixing, splitting and merging", async () => {
  await click("speech.blockPanel");
  await click("review.approved");
  await save();
  await menu("speech.cloneBlock");
  expect(first()).toMatchObject(approved);
  expect(blocks()[1].approved_take).toBeUndefined();
  await click("speech.undo");
  await click("review.fix");
  const text = document.querySelector<HTMLTextAreaElement>('textarea[aria-label="speech.blockText"]')!;
  text.setSelectionRange(3, 3);
  await click("speech.split");
  expect(first()).toMatchObject({ ...cleared, review: "fix", text: "one", takes: [take(1), take(2)] });
  const tail = blocks()[1];
  expect(tail).toMatchObject({ text: "two", active: null, pinned: null, takes: [] });
  expect(tail.review).toBeUndefined();
  expect(tail.approved_take).toBeUndefined();
  expect(tail.approved_take_inferred).toBeUndefined();
  await click("speech.mergeNext");
  expect(first()).toMatchObject({ ...cleared, review: "fix", text: "one two", active: 1 });
});
