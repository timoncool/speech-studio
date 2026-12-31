import { act, createElement } from "react";
import { afterAll, beforeAll, expect, it, vi } from "vitest";
import BridgeHost from "../src/components/BridgeHost";
import { usePublishEditor } from "../src/lib/editorBridge";
import { connectPerformance, currentWindow, ownerFor, textDigest } from "../src/lib/performance/transport";
import { PRONUNCIATION_REVIEW, readPage, startBridge } from "../src/lib/mcpBridge";
import { speechApi } from "../src/lib/speech";
import * as person from "../src/lib/person";
import { mount } from "./support/mounted";
import { block, project, take } from "./support/factories";

vi.mock("../src/lib/api", () => ({
  BASE: "", WINDOW_ID: "main", api: {}, dictionarySnapshotRev: (snapshot: { rev: string }) => snapshot.rev,
  resetProjectRevisions: vi.fn(),
}));
vi.mock("../src/lib/openProject", () => ({ requestOpen: vi.fn() }));
vi.mock("../src/lib/sfx", () => ({ playSfx: vi.fn() }));
vi.mock("../src/store", () => {
  const getState = () => ({ mode: "speech", stage: "ready", pushActivity: vi.fn() });
  const select = (selector: (state: ReturnType<typeof getState>) => unknown) => selector(getState());
  return { MODES: ["speech"], useStore: Object.assign(select, { getState }) };
});
vi.mock("react-i18next", async original => ({
  ...await original<typeof import("react-i18next")>(),
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }),
}));

const open = vi.fn();
const post = vi.fn(async () => new Response(null, { status: 204 }));
let send: (event: { data: string }) => Promise<void>;
let disconnect: () => void;
const emit = (data: object) => act(async () => send({ data: JSON.stringify(data) }));
const signal = (window = 3) => emit({ window, id: "wake", command: PRONUNCIATION_REVIEW, args: {} });
const originalError = console.error;
const originalWarn = console.warn;
const old = "a".repeat(64);
const fresh = "b".repeat(64);
const dictionary = vi.fn();
const marker = "private-listener";
const intent = { kind: "ipa", start: 2, end: 3, literal: "я" };
const row = { request_id: "abcdef12-1234-4123-8123-123456789abc", display_code: "1234abcd", intent, status: "pending" };

beforeAll(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", post);
  vi.spyOn(document, "hasFocus").mockReturnValue(true);
  vi.spyOn(speechApi, "dictionary").mockImplementation(dictionary);
  vi.spyOn(Element.prototype, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 10, 10));
  vi.stubGlobal("EventSource", class {
    set onmessage(value: typeof send) { send = value; }
    set onerror(value: typeof disconnect) { disconnect = value; }
    close() {}
  });
  startBridge();
  connectPerformance({ open, close: vi.fn(), unlink: vi.fn() }, () => true);
});
afterAll(() => {
  console.error = originalError;
  console.warn = originalWarn;
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function setup(request = row, text = "я я") {
  await emit({ window: 3 });
  dictionary.mockReset().mockResolvedValue({ rev: old, entries: [marker] });
  const owner = ownerFor("p", currentWindow()!);
  const source = project([block("b", text, [take(3, { voice: "Ada" })])]);
  const digest = await textDigest(text);
  const ipa = vi.fn(async () => ({ pid: "p", block_id: "b", rev: 4, digest, writable: true, entries: [], stale: [] }));
  const selection = { start: 2, end: 3, source: "я" };
  const suggest = vi.fn(async () => ({ rev: 4, selection, pieces: [{ ...selection, class: "proposal", vowels: [],
    options: [{ ipa: marker, origin: "author" }] }] }));
  const stress = vi.fn();
  let status = "pending";
  const pronunciation = vi.fn(async (_pid: string, _bid: string, _rev: number, action: string): Promise<unknown> => {
    if (action === "pending") return { pending: [request] };
    if (action === "allow") { status = "allowed"; throw Error(marker); }
    if (action === "revoke") status = "revoked";
    if (action === "reject") status = "rejected";
    return { ...request, status };
  });
  open.mockResolvedValue({ pid: "p", rev: 4, pronunciation, stress, ipa, suggest, localHints: true });
  await owner.open(4);
  owner.reading(source, 4, new Map(), "", () => true, vi.fn());
  function Editor() {
    usePublishEditor({ kind: "speech", pid: "p", state: () => ({ selected: ["b"], base_rev: 4 }),
      select: () => true, player: { state: () => ({}), set: vi.fn(), pause: vi.fn(), play: vi.fn(), seek: vi.fn() } });
    return createElement(BridgeHost);
  }
  const { container } = await mount(createElement(Editor));
  const click = async (action: string) => {
    const label = action === "close" ? "common.cancel" : "fk059." + action;
    const button = Array.from(container.querySelectorAll("button")).find(item => item.textContent === label);
    expect(button).toBeDefined();
    await act(async () => {
      button!.click();
      await new Promise(resolve => setTimeout(resolve, 20));
    });
    await vi.waitFor(() => expect(container.querySelector("fieldset")?.disabled).not.toBe(true));
  };
  return { container, click, pronunciation, suggest, stress, setStatus: (value: string) => { status = value; },
    actions: () => pronunciation.mock.calls.map(call => call[3]) };
}

it("isolates two windows, checks the second occurrence, restores lost allow and revokes on dictionary replacement", async () => {
  const draft = document.body.appendChild(document.createElement("textarea"));
  draft.value = "unsaved";
  draft.focus();
  const { actions, click, suggest, pronunciation, container } = await setup();
  await signal(9);
  expect(actions()).toEqual(["pending"]);
  await signal();
  expect(actions()).toEqual(["pending", "owner-status"]);
  expect(container.textContent).toContain(row.display_code);
  await click("inspect");
  expect(suggest).not.toHaveBeenCalled();
  await emit({ window: 3, command: "click", id: "fake", args: { text: "fk059.inspect" } });
  expect(suggest).not.toHaveBeenCalled();
  const trusted = vi.spyOn(person, "byPerson").mockReturnValue(true);
  try {
    await click("inspect");
    expect(container.textContent).toContain(marker);
    expect(readPage()).not.toContain(marker);
    expect(container.querySelector("input")!.checked).toBe(false);
    const dialog = container.querySelector("section")!;
    document.getSelection()!.selectAllChildren(dialog);
    const clipboardData = new DataTransfer();
    dialog.dispatchEvent(new ClipboardEvent("copy", { clipboardData, bubbles: true, cancelable: true }));
    expect(clipboardData.getData("text/plain")).not.toContain(marker);
    document.getSelection()!.removeAllRanges();
    await click("allow");
    expect(container.textContent).toContain("fk059.allowed");
    expect(pronunciation).toHaveBeenCalledWith("p", "b", 4, "allow",
      { request_id: row.request_id, intent, include_local_stress_hints: false });
    await signal();
    expect(actions().filter(action => action === "allow")).toHaveLength(1);
    await emit({ changed: "dictionary", by: "window:other", rev: old });
    expect(dictionary).toHaveBeenCalledTimes(1);
    dictionary.mockResolvedValue({ rev: fresh, entries: [marker] });
    await emit({ changed: "dictionary", by: "window:other", rev: fresh });
    expect(dictionary).toHaveBeenCalledTimes(2);
    expect(actions().at(-1)).toBe("revoke");
    expect(container.querySelector("section")).toBeNull();
    expect(draft.value).toBe("unsaved");
    expect(document.activeElement).toBe(draft);
    expect(JSON.stringify(post.mock.calls)).not.toContain(marker);
  } finally { trusted.mockRestore(); draft.remove(); }
});

it.each(["expired", "revoked"])("handles %s before opening without preview", async status => {
  const panel = await setup();
  panel.setStatus(status);
  await signal();
  expect(panel.container.textContent).toContain("fk059." + status);
  expect(panel.suggest).not.toHaveBeenCalled();
});

it("refuses a preview for the first occurrence of the same literal", async () => {
  const panel = await setup();
  panel.suggest.mockResolvedValueOnce({ rev: 4, selection: { start: 0, end: 1, source: "я" }, pieces: [] });
  const trusted = vi.spyOn(person, "byPerson").mockReturnValue(true);
  try {
    await panel.click("inspect");
    expect(panel.container.textContent).toContain("fk059.stale");
    expect(panel.actions()).toEqual(["pending"]);
  } finally { trusted.mockRestore(); }
});

it("refuses a changed source and never renders the private trial", async () => {
  const trial = { kind: "stress", start: 0, end: 5, literal: "замок", take: 3, vowel: 1 };
  const panel = await setup({ ...row, intent: trial, ...{ preview: { voice: "Ada", engine_text: marker } } }, trial.literal);
  panel.stress.mockResolvedValue({ rev: 4, block_id: "b", take: 3, source: "other", reason: null });
  const trusted = vi.spyOn(person, "byPerson").mockReturnValue(true);
  try {
    await panel.click("inspect");
    expect(panel.container.textContent).toContain("fk059.stale");
    expect(panel.stress.mock.calls.map(call => call[3])).toEqual(["words"]);
  } finally { trusted.mockRestore(); }
});

it.each([
  { kind: "stress", literal: "замок", vowel: 1, vowels: [1, 3], wire: "замо́к" },
  { kind: "mandarin", literal: "行", pinyin: "hang2", wire: "<|phoneme_start|>hang2<|phoneme_end|>" },
])("rechecks the exact $kind trial and revokes without rendering or adopting", async sample => {
  const { literal, kind, wire } = sample;
  const word = { start: 0, end: literal.length, literal };
  const zh = kind === "mandarin";
  const choice = zh ? { pinyin: sample.pinyin } : { vowel: sample.vowel };
  const trial = { ...word, kind, take: 3, ...choice };
  const panel = await setup({ ...row, intent: trial, ...{ preview: { voice: "Ada", engine_text: wire } } }, literal);
  const base = { rev: 4, source: literal, block_id: "b", reason: null, take: 3 };
  panel.stress.mockImplementation(async (_pid, _bid, _rev, operation, body) => {
    if (operation === "words") return { ...base, method: zh ? "zh-pinyin/1" : undefined,
      words: [{ ...word, vowels: sample.vowels, reason: null, lexical_hint: null }] };
    expect(body.selection).toEqual({ ...word, ...choice });
    return { ...base, method: zh ? "zh-pinyin/1" : "supertonic", engine_text: wire, preview_token: marker, lexical_hint: null };
  });
  const trusted = vi.spyOn(person, "byPerson").mockReturnValue(true);
  try {
    await panel.click("inspect");
    await panel.click("allow");
    await panel.click("revoke");
    expect(panel.container.textContent).toContain("fk059.revoked");
    expect(panel.stress.mock.calls.map(call => call[3])).toEqual(["words", "preview", "words", "preview"]);
  } finally { trusted.mockRestore(); }
});

it("keeps rejection separate from a new request", async () => {
  const panel = await setup();
  const trusted = vi.spyOn(person, "byPerson").mockReturnValue(true);
  try {
    await panel.click("reject");
    expect(panel.container.textContent).toContain("fk059.rejected");
    await panel.click("close");
    panel.pronunciation.mockResolvedValueOnce({ pending: [row, { ...row, display_code: "abcd4321", request_id: crypto.randomUUID() }] });
    await signal();
    expect(panel.container.textContent).toContain("abcd4321");
    expect(panel.actions()).toEqual(["pending", "reject", "pending"]);
  } finally { trusted.mockRestore(); }
});

it("clears before reconnect and discards late status", async () => {
  const panel = await setup();
  let resolve!: (value: unknown) => void;
  panel.pronunciation.mockImplementationOnce(() => new Promise(done => { resolve = done; }));
  await signal();
  await act(async () => disconnect());
  expect(panel.container.textContent).toBe("");
  await act(async () => resolve({ ...row, status: "allowed" }));
  expect(panel.container.textContent).toBe("");
});
