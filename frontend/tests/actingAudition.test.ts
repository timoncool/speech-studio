import { act, createElement } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import { block as makeBlock, project as makeProject, settings, take } from "./support/factories";
import StyleEditor from "../src/components/performance/StyleEditor";
import { ActingContext } from "../src/lib/performance/editor";
import { useActingSession } from "../src/lib/performance/session";
import { connectPerformance, refreshPerformance, type PerformanceIPC } from "../src/lib/performance/transport";
import { speechApi, type SpeechProject } from "../src/lib/speech";

vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }) }));
vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key, language: "en" } }));

const send = vi.fn<NonNullable<PerformanceIPC["audition"]>>();
const ipc: PerformanceIPC = {
  open: async (pid, _, rev) => ({
    pid, rev, ttl_seconds: 600, m1: true, m2: false, capture: false,
    blocks: [{ id: "b", role_id: "actor" }], roles: ["actor"],
  }),
  close: async () => {},
  unlink: async () => { throw Error("unexpected unlink"); },
  stylePlan: async (_, __, body) => ({
    rev: body.expected_revision, roles: [{ character_id: "actor", default: null, moods: {} }], styles: [], undo_operation: null,
  }),
  audition: send,
};
connectPerformance(ipc, () => true);

const original = take(1, { file: "old.flac", key: "old", created: 5, text: "Hello" });
const project = makeProject([makeBlock("b", "Hello", [original], { speaker: "actor" })], {
  settings: settings({ lang: "en" }), reading_revisions: { "b@1": "Hello" },
  performance: { bindings: [{ blockId: "b", mode: "inherit", reading: { approved: true, selected: { id: "b", rev: 1 } },
    languagePlan: { speechLang: { effective: "en" } } }] } as SpeechProject["performance"],
});
const block = project.chapters[0].blocks[0];
const installed = { project, revision: 4, current: () => true, sending: () => false };
const close = vi.fn();
function Editor({ pid, snapshot = installed }: { pid: string; snapshot?: typeof installed }) {
  const session = useActingSession(pid, snapshot);
  return session && createElement(ActingContext.Provider, { value: session.context }, createElement(StyleEditor, {
    target: { character_id: "actor", target: { block: { block_id: "b" } } }, onClose: close,
  }));
}

function wav() {
  const data = new DataView(new ArrayBuffer(44 + 48000));
  data.setUint32(0, 0x52494646);
  data.setUint32(4, 48036, true);
  data.setUint32(8, 0x57415645);
  data.setUint32(12, 0x666d7420);
  data.setUint32(16, 16, true);
  data.setUint16(20, 1, true);
  data.setUint16(22, 1, true);
  data.setUint32(24, 24000, true);
  data.setUint32(28, 48000, true);
  data.setUint16(32, 2, true);
  data.setUint16(34, 16, true);
  data.setUint32(36, 0x64617461);
  data.setUint32(40, 48000, true);
  return data.buffer;
}

let audio: HTMLAudioElement;
let request: string;
const done = { status: "done", rev: 5, take: 2 };
const confirmation = crypto.randomUUID();
beforeEach(() => {
  refreshPerformance(true);
  close.mockClear();
  send.mockReset().mockImplementation(async (_, __, ___, operation, body) => {
    if (operation === "plan") {
      request = (body as { candidate: { request_id: string } }).candidate.request_id;
      return { ready: true, request_id: request, losses: ["pace", "direction"], constraints: ["words"],
        render_key: "render", target_key: "target" };
    }
    if (operation === "request") return { submitted: true, request_id: request };
    if (operation === "status") return done;
    if (operation === "audio") return wav();
    if (operation === "recheck") return { confirmation };
    if (operation === "accept") return { accepted: true };
    throw Error(operation);
  });
  vi.spyOn(speechApi, "peek").mockImplementation(async () => makeProject([{ ...block, takes: [original, take(2, {
    key: "render", source: "managed", duration: 1, text: block.text,
    qc: { passed: true, text_checked: true, heard: block.text, wer: 0, words: 1, inserted: 0, deleted: 0,
      substituted: 0, similarity: null, similar: null, issues: [] },
  })] }], {
    settings: project.settings, reading_revisions: project.reading_revisions,
    performance: { ...project.performance, takes: [{ blockId: "b", take: 2, planId: request, renderKey: "render", targetKey: "target",
      recipeHash: "hash", qc: "passed" }] } as SpeechProject["performance"],
    _managed_takes: [{ block_id: "b", take: 2, plan_id: request, recipe_hash: "hash", managed: true }],
  }));
  vi.stubGlobal("Audio", class {
    currentTime = 1;
    constructor() { audio = this as unknown as HTMLAudioElement; }
    pause = vi.fn();
    play = async () => {};
  });
  vi.stubGlobal("URL", class extends URL {
    static createObjectURL = () => "blob:test";
    static revokeObjectURL = vi.fn();
  });
});
afterEach(() => { vi.restoreAllMocks(); vi.unstubAllGlobals(); });

const buttons = (name: string) => Array.from(document.querySelectorAll("button")).filter(b => b.textContent === name);
async function click(name: string, index = 0) {
  const button = buttons(name)[index];
  expect(button?.matches(":disabled"), name).toBe(false);
  await act(async () => button.click());
}
async function review() {
  const view = await mount(createElement(Editor, { pid: "book" }));
  await click("fk040.title");
  await click("fk040.plan");
  expect(view.container.textContent).toContain("pace, direction");
  expect(buttons("fk040.start")[0].disabled).toBe(true);
  await act(async () => view.container.querySelector<HTMLInputElement>('section input[type="checkbox"]')!.click());
  expect(send.mock.calls.map(call => call[3])).toEqual(["plan"]);
  return view;
}
async function listen() {
  await click("speech.play", 1);
  expect(buttons("fk040.check")[0].disabled).toBe(true);
  await act(async () => { audio.onended!(new Event("ended")); });
}

it("restores a lost submission by status and consumes one fresh confirmation only on separate acceptance", async () => {
  await review();
  send.mockRejectedValueOnce(Error("lost"));
  await click("fk040.start");
  expect(send.mock.calls[1].slice(2)).toEqual([4, "request", { request_id: request, accepted_losses: ["pace", "direction"] }]);
  expect(send.mock.calls[2].slice(2)).toEqual([4, "status", { request_id: request }]);
  await click("speech.play");
  await click("speech.stopPlaying");
  await listen();
  expect(buttons("fk040.accept")[0].disabled).toBe(true);
  await click("fk040.check");
  expect(block.active).toBe(1);
  expect(send.mock.calls.map(c => c[3])).toEqual(["plan", "request", "status", "audio", "recheck"]);
  const accept = buttons("fk040.accept")[0];
  await act(async () => { accept.click(); accept.click(); });
  expect(send.mock.calls.slice(5).map(c => c.slice(2))).toEqual([[5, "accept", { request_id: request, confirmation }]]);
  expect(close).toHaveBeenCalledTimes(1);
});

it("retries status without spending another request and stops polling on cancellation", async () => {
  await review();
  send.mockResolvedValueOnce({ submitted: true, request_id: request }).mockRejectedValueOnce(Error("lost"));
  await click("fk040.start");
  send.mockResolvedValueOnce({ status: "running", rev: 4, take: null });
  await click("fk040.status");
  send.mockResolvedValueOnce({ status: "cancelled", rev: 4, take: null });
  await click("fk040.cancel");
  expect(send.mock.calls.map(c => c[3])).toEqual(["plan", "request", "status", "status", "cancel"]);
  expect(document.body.textContent).toContain("fk040.cancelled");
  expect(buttons("fk040.accept")).toHaveLength(0);
});

it("retains the ticket, not the approval, when the publication notice installs the next revision", async () => {
  const view = await review();
  await click("fk040.start");
  await listen();
  await click("fk040.check");
  const fresh = await speechApi.peek("book");
  const snapshot = { ...installed, revision: 5, project: fresh };
  await view.rerender(createElement(Editor, { pid: "book", snapshot }));
  await click("fk040.title");
  await click("fk040.status");
  expect(send.mock.calls.at(-1)?.slice(2)).toEqual([4, "status", { request_id: request }]);
  expect(buttons("fk040.accept")[0].disabled).toBe(true);
  expect(buttons("fk040.check")[0].disabled).toBe(true);
  expect(send.mock.calls.some(call => call[3] === "accept")).toBe(false);
  await listen();
  const renewed = crypto.randomUUID();
  send.mockResolvedValueOnce({ confirmation: renewed });
  await click("fk040.check");
  await click("fk040.accept");
  expect(send.mock.calls.at(-1)?.slice(2)).toEqual([5, "accept", { request_id: request, confirmation: renewed }]);
});

it.each(["tab", "project", "window", "blur"])("drops delayed recheck after changing %s", async change => {
  const view = await review();
  await click("fk040.start");
  await listen();
  let resolve!: (value: unknown) => void;
  send.mockReturnValueOnce(new Promise(res => { resolve = res; }));
  await click("fk040.check");
  if (change === "tab") await click("fk040.title");
  if (change === "project") await view.rerender(createElement(Editor, { pid: "other" }));
  if (change === "window") await act(async () => refreshPerformance(false));
  if (change === "blur") await act(async () => { window.dispatchEvent(new Event("blur")); });
  await act(async () => resolve({ confirmation }));
  expect(buttons("fk040.accept").some(b => !b.disabled)).toBe(false);
  expect(close).not.toHaveBeenCalled();
});

it.each(["unavailable", "stale_source", "request_conflict", "passed"])("does not turn %s into approval", async reason => {
  await review();
  await click("fk040.start");
  await listen();
  await click("fk040.check");
  if (reason === "passed") send.mockResolvedValueOnce({ passed: true });
  else send.mockRejectedValueOnce(Error(reason));
  await click("fk040.check");
  expect(buttons("fk040.accept")[0].disabled).toBe(true);
  expect(document.querySelector('[role="alert"]')).toBeTruthy();
  expect(block.active).toBe(1);
});

it.each(["decoder", "partial"])("rejects %s audio without checking or accepting", async reason => {
  await review();
  await click("fk040.start");
  if (reason === "decoder") send.mockRejectedValueOnce(Error("unavailable"));
  else send.mockResolvedValueOnce(wav().slice(0, 64));
  await click("speech.play", 1);
  expect(buttons("fk040.check")[0].disabled).toBe(true);
  expect(buttons("fk040.accept")[0].disabled).toBe(true);
  expect(document.querySelector('[role="alert"]')).toBeTruthy();
});

it("shows a published take after late cancellation without allowing acceptance", async () => {
  await review();
  send.mockResolvedValueOnce({ submitted: true, request_id: request })
    .mockResolvedValueOnce({ status: "running", rev: 4, take: null });
  await click("fk040.start");
  send.mockRejectedValueOnce(Error("request_conflict"));
  await click("fk040.cancel");
  expect(buttons("speech.play")).toHaveLength(2);
  expect(buttons("fk040.accept")).toHaveLength(0);
  expect(send.mock.calls.slice(-2).map(c => c[3])).toEqual(["cancel", "status"]);
  expect(block.active).toBe(1);
});

it("shows no approval for an unchecked candidate even with a passed flag", async () => {
  await review();
  const fresh = await speechApi.peek("book");
  fresh.chapters[0].blocks[0].takes[1].qc!.text_checked = false;
  vi.mocked(speechApi.peek).mockResolvedValueOnce(fresh);
  await click("fk040.start");
  expect(buttons("speech.play")).toHaveLength(2);
  expect(buttons("fk040.check")).toHaveLength(0);
  expect(buttons("fk040.accept")).toHaveLength(0);
  expect(document.querySelector('[role="alert"]')).toBeTruthy();
});

it("consumes the local permission even if the final server inspection rejects the source", async () => {
  await review();
  await click("fk040.start");
  await listen();
  await click("fk040.check");
  send.mockRejectedValueOnce(Error("request_conflict"));
  await click("fk040.accept");
  expect(buttons("fk040.accept")[0].disabled).toBe(true);
  expect(block.active).toBe(1);
  expect(close).not.toHaveBeenCalled();
});
