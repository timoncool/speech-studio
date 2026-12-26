// @vitest-environment happy-dom
import { act, createElement } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ProjectEditor from "../src/components/speech/ProjectEditor";
import { api, resetProjectRevisions } from "../src/lib/api";
import { PROJECT_CHANGED } from "../src/lib/mcpBridge";
import { speechApi, type SpeechProject } from "../src/lib/speech";
import { block, project, take } from "./support/factories";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: { language: "en", t: (key: string) => key } }));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }),
}));
vi.mock("../src/lib/livePlayback", () => ({ useLivePlayback: vi.fn() }));
vi.mock("../src/lib/followJob", () => ({ followJob: vi.fn(async () => undefined) }));
vi.mock("../src/lib/editorBridge", () => ({ usePublishEditor: vi.fn() }));
vi.mock("../src/lib/engines", async (original) => ({
  ...await original<typeof import("../src/lib/engines")>(), useEngines: () => [],
}));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/components/voices/RefTrim", () => ({ default: () => null }));
vi.mock("../src/lib/voices", async (original) => ({
  ...await original<typeof import("../src/lib/voices")>(), useVoices: () => ({ listing: null }),
}));

const request = vi.fn<(url: string, init: RequestInit) => Promise<Response>>();
const audio = vi.fn();
function book(heard: string, n = 1) {
  const current = take(n, { qc: {
    text_checked: true, passed: true, similar: null, similarity: null, issues: [], wer: 0.05,
    words: 20, inserted: 0, deleted: 0, substituted: 1, heard,
    off: [{ op: "substituted", expected: "one", heard }],
  } });
  return project([block("a", "one", [current]), block("b", "other")], {
    status: { a: { state: "ready", key: current.key }, b: { state: "pending", key: "b" } },
  });
}
const reply = (body: SpeechProject, rev: number) => Response.json(body, { headers: { "x-project-rev": String(rev) } });
function delay() {
  let finish!: (response: Response) => void;
  request.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  return (body: SpeechProject, rev: number) => act(async () => { finish(reply(body, rev)); });
}
const advance = (ms: number) => act(async () => { await vi.advanceTimersByTimeAsync(ms); });
const editor = (pid: string) => createElement(ProjectEditor, { pid, onBack: vi.fn() });
const button = (key: string) => [...document.querySelectorAll("button")].find(b => b.textContent === key)!;
async function click(key: string) {
  const target = button(key);
  expect(target, key).toBeTruthy();
  expect(target.disabled).toBe(false);
  await act(async () => { target.click(); });
}
const panel = () => document.getElementById(button("quality.recognitionAdvisory").getAttribute("aria-controls")!)!;
const unavailable = () => {
  expect(panel().textContent).toContain("quality.recognitionAdvisoryUnavailable");
  expect(panel().textContent).not.toContain("→");
  expect(panel().querySelector("button")).toBeNull();
};
function input(selector: string, value: string) {
  const field = document.querySelector<HTMLInputElement | HTMLTextAreaElement>(selector)!;
  act(() => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), "value")!.set!.call(field, value);
    field.dispatchEvent(new Event("input", { bubbles: true }));
  });
}
function notice(reconnect = false) {
  return act(async () => {
    if (reconnect) resetProjectRevisions();
    const detail = reconnect ? { changed: "everything" } : { changed: "project", pid: "book", by: "agent" };
    window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail }));
  });
}
async function open() {
  await advance(700);
  await click("quality.passedOf");
  await click("quality.recognitionAdvisory");
}
async function start(initial = book("old")) {
  request.mockResolvedValueOnce(reply(initial, 0));
  const view = await mount(editor("book"));
  await open();
  expect(panel().textContent).toContain("one → old");
  return view;
}

beforeEach(() => {
  vi.useFakeTimers();
  resetProjectRevisions();
  request.mockReset().mockRejectedValue(new Error("Unexpected request"));
  vi.stubGlobal("fetch", request);
  vi.stubGlobal("Audio", audio.mockClear());
  vi.stubGlobal("__APP_VERSION__", "0.0.0");
  vi.spyOn(api, "jobs").mockResolvedValue({ jobs: [], project_job: null });
  vi.spyOn(speechApi, "queue").mockResolvedValue({ queue: [] });
  vi.spyOn(speechApi, "takeUrl").mockImplementation((_pid, file) => file);
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "unexpected" });
  vi.spyOn(speechApi, "quality").mockResolvedValue({
    total: 2, ready: 2, checked: 1, passed: 1, failed: 0, unchecked: ["b"], worst: [], light: "green", green: 1, amber: 0.8,
  });
});
afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("reveals a filtered row without writing or playing and keeps only live selection on reload", async () => {
  const initial = book("old");
  initial.chapters[0].blocks.push(...Array.from({ length: 18 }, (_, i) => block(String(i), "other")));
  request.mockResolvedValueOnce(reply(initial, 0));
  await mount(editor("book"));
  input('[aria-label="speech.filterSearch"]', "other");
  expect(document.getElementById("block-a")).toBeNull();
  await open();
  await click("quality.recognitionAdvisoryJump");
  const selected = (id: string) => document.querySelector<HTMLInputElement>(`#block-${id} [aria-label="speech.selectBlock"]`)!;
  expect(selected("a").checked).toBe(true);
  expect(button("quality.recognitionAdvisory")).toBeUndefined();
  await advance(700);
  expect(request).toHaveBeenCalledTimes(1);
  expect(audio).not.toHaveBeenCalled();
  expect(speechApi.synth).not.toHaveBeenCalled();
  act(() => selected("b").click());
  request.mockResolvedValueOnce(reply(book("updated", 2), 1));
  await notice();
  expect(selected("a").checked).toBe(true);
  await open();
  expect(panel().textContent).toContain("one → updated");
  request.mockResolvedValueOnce(reply(project([block("b", "other")], { status: {} }), 2));
  await notice();
  expect(panel().textContent).not.toContain("updated");
  expect(document.getElementById("block-a")).toBeNull();
  expect(selected("b").checked).toBe(true);
  expect(request).toHaveBeenCalledTimes(3);
});

it("waits for the project after recheck, ignores the late pre-reconnect read and detaches listeners", async () => {
  const add = vi.spyOn(window, "addEventListener");
  const remove = vi.spyOn(window, "removeEventListener");
  const view = await start();
  vi.spyOn(speechApi, "check").mockResolvedValue({ job_id: "check" });
  const late = delay();
  await click("quality.check");
  unavailable();
  await act(async () => { document.querySelector<HTMLButtonElement>('[aria-labelledby="quality-title"] [aria-label="a11y.close"]')!.click(); });
  await click("quality.passedOf");
  await click("quality.recognitionAdvisory");
  unavailable();
  const fresh = delay();
  await notice(true);
  unavailable();
  await fresh(book("fresh", 2), 0);
  await late(book("late"), 10);
  expect(panel().textContent).toContain("one → fresh");
  expect(panel().textContent).not.toMatch(/late|old/);
  expect(request).toHaveBeenCalledTimes(3);
  await view.unmount();
  const subscriptions = add.mock.calls.filter(([type]) => type === PROJECT_CHANGED);
  expect(subscriptions.length).toBeGreaterThan(0);
  for (const [, listener] of subscriptions) {
    expect(remove.mock.calls.some(([type, fn]) => type === PROJECT_CHANGED && fn === listener)).toBe(true);
  }
  await notice();
  expect(request).toHaveBeenCalledTimes(3);
});

it("keeps newer typing across a delayed PUT, reconnect and merge until the new write is acknowledged", async () => {
  await start();
  const late = delay();
  const field = "#block-b textarea";
  input(field, "draft");
  await advance(700);
  unavailable();
  await advance(499);
  expect(request).toHaveBeenCalledTimes(1);
  await advance(1);
  expect(request.mock.calls[1][1].method).toBe("PUT");
  await notice(true);
  input(field, "newest");
  await advance(700);
  unavailable();
  request.mockResolvedValueOnce(reply(book("fresh", 2), 3));
  const saved = delay();
  await late(book("late"), 9);
  unavailable();
  expect(document.querySelector<HTMLTextAreaElement>(field)!.value).toBe("newest");
  const write = request.mock.calls[3][1];
  expect(write.method).toBe("PUT");
  expect(new Headers(write.headers).get("x-project-rev")).toBe("3");
  expect(JSON.parse(String(write.body)).chapters[0].blocks[1].text).toBe("newest");
  const accepted = book("fresh", 2);
  accepted.chapters[0].blocks[1].text = "newest";
  await saved(accepted, 4);
  expect(panel().textContent).toContain("one → fresh");
  expect(request).toHaveBeenCalledTimes(4);
});

it("withholds recommendations after a failed write and refuses to open on a failed strict retry", async () => {
  await start();
  request.mockRejectedValue(new Error("offline"));
  input('[aria-label="speech.name"]', "local");
  unavailable();
  await advance(500);
  unavailable();
  await act(async () => { document.querySelector<HTMLButtonElement>('[aria-labelledby="quality-title"] [aria-label="a11y.close"]')!.click(); });
  await click("quality.passedOf");
  expect(button("quality.recognitionAdvisory")).toBeUndefined();
  expect(request).toHaveBeenCalledTimes(3);
});

it("keeps both conflict candidates hidden through another 409 until the server choice is installed", async () => {
  await start();
  const collision = () => Response.json({ error: "project_changed" }, { status: 409 });
  request.mockResolvedValueOnce(collision()).mockResolvedValueOnce(reply({ ...book("first"), name: "server" }, 1));
  input('[aria-label="speech.name"]', "local");
  await advance(500);
  unavailable();
  await click("speech.conflictLocal");
  let rejectWrite!: (response: Response) => void;
  request.mockReturnValueOnce(new Promise(resolve => { rejectWrite = resolve; }));
  request.mockResolvedValueOnce(reply({ ...book("second", 2), name: "server2" }, 2));
  await click("speech.conflictLocal");
  unavailable();
  await act(async () => { rejectWrite(collision()); });
  unavailable();
  await click("speech.conflictServer");
  unavailable();
  await click("speech.conflictServer");
  expect(panel().textContent).toContain("one → second");
  expect(panel().textContent).not.toMatch(/first|old/);
  expect(request).toHaveBeenCalledTimes(5);
});

it("does not carry the report or late answers to another book with the same IDs", async () => {
  const view = await start();
  const late = delay();
  await notice();
  unavailable();
  request.mockResolvedValueOnce(reply(book("otherbook", 2), 0));
  await view.rerender(editor("other"));
  expect(button("quality.recognitionAdvisory")).toBeUndefined();
  await open();
  await late(book("late"), 1);
  expect(panel().textContent).toContain("one → otherbook");
  expect(panel().textContent).not.toMatch(/old|late/);
  expect(request).toHaveBeenCalledTimes(3);
});

it("does not use failed playback rows or another reader's revision as confirmation", async () => {
  const initial = book("old");
  const failed = book("failedword", 2).chapters[0].blocks[0];
  failed.id = "failed";
  failed.takes[0].qc!.passed = false;
  initial.chapters[0].blocks.push(failed);
  initial.status!.failed = { state: "failed", key: "k2" };
  await start(initial);
  expect(panel().textContent).not.toContain("failedword");
  request.mockResolvedValueOnce(reply(book("elsewhere"), 0));
  await speechApi.get("book");
  await click("quality.recognitionAdvisoryJump");
  await click("quality.recognitionAdvisory");
  await click("quality.recognitionAdvisory");
  unavailable();
  expect(request).toHaveBeenCalledTimes(2);
});
