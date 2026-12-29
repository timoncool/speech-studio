// @vitest-environment happy-dom
import { act, createElement } from "react";
import { expect, it, onTestFinished, vi } from "vitest";
import { speechApi } from "../src/lib/speech";
import type { ReadingSession } from "../src/lib/performance/readingEditor";
import BlockRow, { type BlockActions } from "../src/components/speech/BlockRow";
import { ActingContext } from "../src/lib/performance/editor";
import type { AuthorIpaRequest } from "../src/lib/ipaAnnotations";
import { readPage, startBridge } from "../src/lib/mcpBridge";
import { block, settings, take } from "./support/factories";
import { mount } from "./support/mounted";

vi.mock("../src/lib/api", () => ({ api: {}, BASE: "" }));
vi.mock("../src/lib/i18n", () => ({ default: { language: "en" } }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/components/speech/EngineSelect", () => ({ default: () => null }));
vi.mock("../src/components/speech/OwnParams", () => ({ default: () => null }));
vi.mock("../src/components/voices/RefTrim", () => ({ default: () => null }));
vi.mock("../src/lib/engines", () => ({ useEngines: () => [] }));

const text = "\u{1f600}\r\nко́т ко́т";
const value = text.replace("\r\n", "\n");
const note = () => document.querySelector<HTMLInputElement>("dialog input[data-mcp-secret]");
const source = () => document.querySelector<HTMLTextAreaElement>("dialog textarea")!;
const button = (key: string) => Array.from(document.querySelectorAll("button")).find(b => !b.disabled && (b.textContent === key || b.title === key));
const click = async (key: string) => {
  expect(button(key), key).toBeDefined();
  await act(async () => button(key)!.click());
};
async function enter(input: HTMLInputElement, next: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, next);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

async function open(stale = false, protectedBlock = false) {
  const bytes = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  const digest = Array.from(new Uint8Array(bytes), b => b.toString(16).padStart(2, "0")).join("");
  const range = { block_id: "a", digest, from: 8, to: 12, expected: "ко́т" };
  const entry = { source: range, stale, ipa: "private", id: "id" };
  const request = vi.fn<AuthorIpaRequest>(async (pid, block_id, rev, action) => {
    if (action) return "preview" in action ? { preview: true, rev } : { rev: rev + 1, id: "id" };
    return { pid, block_id, digest, rev, writable: true, entries: stale ? [] : [entry], stale: stale ? [entry] : [] };
  });
  const actions = { focus: vi.fn(), release: vi.fn(), patch: vi.fn(), synth: vi.fn(), setText: vi.fn() };
  const original = block("a", text, protectedBlock ? [take(1, { text })] : []);
  const lang = { selected: "ru", effective: "ru", source: "project" as const };
  const profile = { id: "ru", version: "1", rules: ["identity"], segmenter: "scalar", alignmentUnit: "word", metricUnit: "word", pronunciation: [] };
  const reading: ReadingSession = { preview: vi.fn(), commit: vi.fn(), current: () => true, recipe: "one",
    targets: new Map([["a", { text: "translation", plan: { sourceLang: lang, speechLang: lang, textLang: lang, profile, segments: [] } }]]) };
  const row = (revision: number, locked = protectedBlock) => createElement(ActingContext.Provider, {
    value: revision ? { pid: "p", revision, ipa: request, scopes: new Map(), ...{ reading } } : null,
  }, createElement(BlockRow, {
    pid: "p", block: locked ? { ...original, review: "approved" } : original, engine: "full", projectEngine: "full",
    projectLang: "ru", speakerEngine: null, voice: null, selected: false, selecting: false, open: true, side: null,
    stressing: false, doubts: [], index: 0, state: protectedBlock ? "ready" : "pending", rendering: false, playing: false,
    playingTake: null, simple: false, inheritedParams: settings().params, variants: null, tint: "blue", a: actions as unknown as BlockActions,
  }));
  const view = await mount(row(1));
  const area = view.container.querySelector("textarea")!;
  expect(area.value).toBe(value);
  area.setSelectionRange(8, 12);
  await click("speech.deliveryOpen");
  expect(document.querySelector("dialog section[aria-label='ipaRead.title']")).not.toBeNull();
  await vi.waitFor(() => expect(document.querySelector("dialog [role=status]")?.textContent).not.toBe("ipaRead.loading"));
  return { ...view, actions, request, row, range, area, original };
}

it("binds the second stressed occurrence before a take and copies only source", async () => {
  const { request, range, actions, area, original } = await open();
  expect(document.activeElement).toBe(source());
  expect([source().selectionStart, source().selectionEnd]).toEqual([8, 12]);
  expect(note()?.value).toBe("private");
  await enter(note()!, "draft");
  expect(readPage()).not.toMatch(/private|draft/);
  vi.stubGlobal("EventSource", undefined);
  try { startBridge(); } finally { vi.unstubAllGlobals(); }
  const span = document.querySelector("dialog span[data-mcp-pronunciation]")!;
  const selection = document.getSelection()!;
  await act(async () => selection.selectAllChildren(span));
  const clipboardData = new DataTransfer();
  span.dispatchEvent(new ClipboardEvent("copy", { bubbles: true, cancelable: true, clipboardData }));
  expect(clipboardData.getData("text/plain")).toBe(text);
  await act(async () => selection.removeAllRanges());
  await click("ipaRead.preview");
  const operation = { rebind: { id: "id", source: range, ipa: "draft" } };
  expect(request).toHaveBeenLastCalledWith("p", "a", 1, { preview: operation });
  await click("ipaRead.apply");
  expect(request.mock.calls.filter(call => call[3])).toEqual([["p", "a", 1, { preview: operation }], ["p", "a", 1, { change: operation }]]);
  await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
  expect(document.activeElement).toBe(button("speech.deliveryOpen"));
  expect(area.value).toBe(value);
  expect(original).toEqual(block("a", text));
  expect(actions.patch).not.toHaveBeenCalled();
  expect(actions.synth).not.toHaveBeenCalled();
  expect(actions.setText).not.toHaveBeenCalled();
});

it("requires manual rebind and retains both drafts through dictionary revision", async () => {
  const { request, row, rerender, container } = await open(true);
  const prepare = vi.spyOn(speechApi, "prepare");
  const save = vi.spyOn(speechApi, "saveProjectDictionary");
  onTestFinished(() => { prepare.mockRestore(); save.mockRestore(); });
  let prepared!: (result: Awaited<ReturnType<typeof speechApi.prepare>>) => void;
  prepare.mockReturnValue(new Promise(resolve => { prepared = resolve; }));
  let saved!: () => void;
  save.mockReturnValue(new Promise(resolve => { saved = () => resolve({ entries: [] }); }));
  const details = container.querySelector("details")!;
  await act(async () => {
    details.open = true;
    details.dispatchEvent(new Event("toggle"));
  });
  await vi.waitFor(() => expect(prepare).toHaveBeenCalledWith(text, "p", "a", "full"));
  expect(document.querySelector("dialog ruby")).toBeNull();
  await click("ipaRead.move");
  await enter(note()!, "draft");
  const direction = document.querySelector<HTMLInputElement>('dialog input[aria-label="speech.direction"]')!;
  await enter(direction, "soft");
  await click("ipaRead.preview");
  const writing = speechApi.saveProjectDictionary("p", [], 1);
  await act(async () => prepared({ stress_missing: false, stress_applied: false, prepared: {
    text, engine_text: "engine", steps: [], unknown: [], ignored_phonemes: [], broken: [],
    ignored: { accent: false, phonemes: false, stress: false, unknown_tags: [] },
  } }));
  expect(details.textContent).toContain("engine");
  expect(note()?.value).toBe("draft");
  await rerender(row(0));
  saved();
  await writing;
  await rerender(row(2));
  await vi.waitFor(() => expect(note()?.value).toBe("draft"));
  expect(direction.value).toBe("soft");
  expect(button("ipaRead.apply")).toBeUndefined();
  await click("ipaRead.move");
  await click("ipaRead.preview");
  expect(request.mock.calls.at(-1)).toMatchObject(["p", "a", 2, { preview: { rebind: { id: "id", ipa: "draft" } } }]);
  await click("ipaRead.cancel");
  expect(request.mock.calls.filter(call => call[3] && "change" in call[3])).toHaveLength(0);
});

it("discards late preview after protection changes", async () => {
  const { request, row, rerender } = await open();
  let finish!: (result: unknown) => void;
  request.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await click("ipaRead.preview");
  await rerender(row(1, true));
  await act(async () => finish({ rev: 1, preview: true }));
  expect(button("ipaRead.apply")).toBeUndefined();
  expect(note()).toBeNull();
  expect(request.mock.calls.filter(call => call[3])).toHaveLength(1);
});

it("reads approved takes without writing", async () => {
  const { request } = await open(false, true);
  expect(document.querySelector("dialog rt")?.textContent).toBe("private");
  expect(note()).toBeNull();
  expect(source().readOnly).toBe(true);
  expect(request.mock.calls.every(call => !call[3])).toBe(true);
});

it("reveals a hidden source before inserting at its selection", async () => {
  await open();
  const field = source();
  await click("readingMode.open");
  expect(button("[rate:1.25]")).toBeUndefined();
  expect(field.closest("[hidden]")).not.toBeNull();
  await click("speech.deliveryTitle");
  expect(document.activeElement).toBe(field);
  expect([field.selectionStart, field.selectionEnd]).toEqual([8, 12]);
  field.hidden = true;
  await click("[rate:1.25]");
  expect(field.value).toBe(value);
  expect(field.hidden).toBe(false);
  await click("[rate:1.25]");
  expect(field.value).toBe(value.slice(0, 8) + "[rate:1.25]ко́т[rate:1]");
});
