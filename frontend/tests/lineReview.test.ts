import "./support/initialLanguage";
import { act, createElement } from "react";
import { describe, expect, it, vi } from "vitest";
import SampleCapture from "../src/components/performance/SampleCapture";
import { ActingContext, type ActingScope } from "../src/lib/performance/editor";
import { connectPerformance, currentWindow, ownerFor, textDigest } from "../src/lib/performance/transport";
import { useActingSession } from "../src/lib/performance/session";
import type { Block, SpeechProject } from "../src/lib/speech";
import { mount } from "./support/mounted";

const ticket = "12345678-1234-1234-1234-123456789abc";
const capture = vi.fn(async (_pid: string, _editor: string, _revision: number, action: string, body: Record<string, unknown>) => {
  if (action === "start") return { ticket };
  if (action === "stop") return { frames: 100, sample_rate: 16000 };
  if (action === "confirm") return { sample_id: ticket, storage: body.storage };
  if (action === "cancel") return { cancelled: true };
  throw Error(action);
});
vi.mock("../src/lib/person", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/person")>(), byPerson: () => true,
}));
const line = vi.fn<(...args: unknown[]) => Promise<unknown>>();
let enabled = false;
connectPerformance({
  open: async (pid, _editor, rev) => ({ pid, rev, capture: true, lineEnabled: enabled, ttl_seconds: 600,
    m1: true, m2: false, roles: [], blocks: [{ id: "line", role_id: null }] }),
  close: async () => {},
  unlink: async () => { throw Error("unexpected_unlink"); },
  capture,
  line,
}, () => true);

describe("confirmed line capture", () => {
  it.each([["ru", "Да, да"], ["zh", "是，是"]])("binds %s to its exact reading and revokes it with the owner", async (lang, text) => {
    const owner = ownerFor("book", currentWindow()!);
    await owner.open(3);
    const driver = owner.capture("line", null, 3, text, undefined, () => true)!;
    expect(driver.lineEnabled).toBe(false);
    await expect(driver.openLine()).rejects.toThrow("acting_forbidden");
    const recording = await driver.start({ purpose: "line", storage: "session", lang }, new AbortController().signal);
    await recording.stop();
    await recording.saveSample(1, 99, true);
    expect(driver.lineEnabled).toBe(true);
    expect(driver.line).toBeNull();
    expect(await driver.openLine()).toMatchObject({ from: 1, to: 99, reading: { id: "line", rev: 1 } });
    owner.close();
    expect(driver.lineEnabled).toBe(false);
    await expect(driver.openLine()).rejects.toThrow("acting_forbidden");
  });

  it("does not expose capture when the current scope has no driver", async () => {
    const scope: ActingScope = { role: null, source: "inherit", linkedTakes: [], actions: [],
      line: null, lineReason: "line_contract_missing" };
    const block = { id: "line", text: "Да, да", hidden: false, active: null } as Block;
    const view = await mount(createElement(ActingContext.Provider, {
      value: { pid: "book", revision: 3, scopes: new Map([["line", scope]]) },
    }, createElement(SampleCapture, { pid: "book", block, lang: "ru", locked: false })));
    expect(view.container.querySelector('[data-sample="open"]')).toBeNull();
    expect(view.container.textContent).toBeTruthy();
  });
});

async function screen(lang: string, text: string, access = true, enter = access) {
  enabled = access;
  line.mockReset();
  const block = { id: "line", text, hidden: false, active: 8, voice: "v", takes: [] } as unknown as Block;
  const project = { chapters: [{ blocks: [block] }] } as SpeechProject;
  const before = structuredClone(project);
  const installed = { project, revision: 3, current: () => true, sending: () => false };
  let scope: ActingScope | undefined;
  function Editor() {
    const session = useActingSession("book", installed);
    scope = session?.context.scopes.get("line");
    return createElement(ActingContext.Provider, { value: session?.context ?? null },
      createElement(SampleCapture, { pid: "book", block, lang, locked: false }));
  }
  const view = await mount(createElement(Editor));
  const control = (name: string) => view.container.querySelector<HTMLButtonElement>('[data-line="' + name + '"]');
  const click = async (name: string) => act(async () => { control(name)!.click(); });
  expect(control("open")).toBeNull();
  const capture = scope!.capture!;
  const recording = await capture.start({ purpose: "line", storage: "session", lang }, new AbortController().signal);
  await recording.stop();
  await recording.saveSample(1, 99, true);
  const sample = await capture.openLine();
  await view.rerender(createElement(Editor));
  if (enter) {
    await vi.waitFor(() => expect(control("open")).toBeTruthy());
    await click("open");
    expect(control("check")!.disabled).toBe(true);
    await click("reading");
    expect(control("check")!.disabled).toBe(true);
    await click("language");
  }
  const length = lang === "zh" ? 1 : 2;
  const units = [0, text.length - length].map((start, i) => ({
    source: [start, start + length], transcript: [start, start + length],
    frames: i ? [60, 90] : [5, 40], speechLang: lang,
  }));
  const reply = {
    review_id: crypto.randomUUID(), units, groups: structuredClone(units), transcript: text,
    canEditTranscript: true, anchors: [], context: {
      projectId: "book", blockId: "line", languagePlanRev: 3, sampleId: ticket, sampleRev: 1,
      original: sample.reading, selected: sample.reading, preparedDigest: sample.reading.digest,
      languagePlanDigest: "a".repeat(64), transcriptRev: 1, transcriptDigest: sample.reading.digest,
      audio: { hash: "b".repeat(64), format: "pcm_s16le_mono", from: 1, to: 99, sampleRate: 16000 },
    },
  };
  return { ...view, control, click, scope, reply, project, before };
}

describe("private line review", () => {
  it("does not infer a private bridge from discovery", async () => {
    const ipc = currentWindow()!.ipc;
    const request = ipc.line;
    delete ipc.line;
    try {
      const { scope, control } = await screen("ru", "Да, да", true, false);
      expect(scope!.capture!.lineEnabled).toBe(true);
      expect(scope).toMatchObject({ line: null, lineReason: "line_contract_missing" });
      expect(control("open")).toBeNull();
    } finally {
      ipc.line = request;
    }
  });

  it("keeps the entry closed without the explicit grant", async () => {
    const { scope, control } = await screen("ru", "Да, да", false);
    expect(scope).toMatchObject({ line: null, lineReason: "line_contract_missing" });
    expect(control("open")).toBeNull();
    expect(line).not.toHaveBeenCalled();
  });

  it.each([["ru", "Да, да"], ["zh", "是，是"]])("checks %s repeat and comma by position, not word", async (lang, text) => {
    const { control, click, container, reply, project, before } = await screen(lang, text);
    line.mockResolvedValueOnce(reply);
    await click("check");
    await vi.waitFor(() => expect(control("group")).toBeTruthy());
    expect(line.mock.calls[0].slice(2)).toEqual([3, "line", "analyze", expect.objectContaining({
      language: lang, reading: reply.context.selected, pronunciation_confirmed: true,
    })]);
    await click("group");
    await click("pause");
    await act(async () => { container.querySelectorAll<HTMLButtonElement>('[data-line="group"]')[1].click(); });
    await click("focus");
    expect(line).toHaveBeenCalledTimes(1);
    line.mockRejectedValueOnce(Error("invalid_frames"));
    await click("listen");
    expect(line.mock.calls[1].slice(4)).toEqual(["listen", expect.objectContaining({ frames: [60, 90] })]);
    expect(container.querySelector('[role="alert"]')).toBeTruthy();
    const anchors = [{ after: reply.units[0].source[1], frame: 50 }];
    const next = { ...reply, review_id: crypto.randomUUID(), anchors };
    line.mockResolvedValueOnce(next);
    await click("check");
    expect(line.mock.calls[2].slice(4)).toEqual(["recheck", expect.objectContaining({
      review_id: reply.review_id, anchors, units: reply.units,
      focus: { focus: { from: reply.units[1].source[0], to: text.length, expected: text.slice(reply.units[1].source[0]) }, frame: 60 },
    })]);
    await vi.waitFor(() => expect(control("listen")!.disabled).toBe(true));
    await click("group");
    expect((control("focus") as unknown as HTMLInputElement).checked).toBe(false);
    const draft = container.querySelector("textarea")!;
    const change = async (value: string) => act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(draft, value);
      draft.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await change("Нет");
    await click("check");
    expect(line).toHaveBeenCalledTimes(3);
    const formatted = text + " ";
    await change(formatted);
    line.mockResolvedValueOnce({ ...reply, review_id: crypto.randomUUID(), transcript: formatted,
      context: { ...reply.context, transcriptRev: 2, transcriptDigest: await textDigest(formatted) } });
    await click("check");
    expect(line.mock.calls[3][5]).toEqual({ request_id: expect.any(String), review_id: next.review_id,
      units: reply.units, anchors: [], transcript: formatted, pronunciation_confirmed: true });
    await vi.waitFor(() => expect(control("listen")!.disabled).toBe(true));
    expect(project).toEqual(before);
  });

  it.each(["language", "frames", "project"])("rejects mismatched %s", async kind => {
    const { click, reply, control, container } = await screen("ru", "Да, да");
    if (kind === "language") reply.units[0].speechLang = "zh";
    if (kind === "frames") reply.groups[0].frames[0]++;
    if (kind === "project") reply.context.projectId = "another";
    line.mockResolvedValueOnce(reply);
    await click("check");
    await vi.waitFor(() => expect(container.querySelector('[role="alert"]')).toBeTruthy());
    expect(control("group")).toBeNull();
  });

  it("drops late evidence on departure", async () => {
    const { click, reply, scope, rerender, control } = await screen("zh", "是，是");
    let finish!: (value: unknown) => void;
    line.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    await click("check");
    await rerender(null);
    expect(scope!.capture!.lineEnabled).toBe(false);
    await act(async () => finish(reply));
    expect(control("group")).toBeNull();
  });
});
