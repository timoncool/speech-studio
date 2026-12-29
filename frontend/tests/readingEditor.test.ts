// @vitest-environment happy-dom
import { act, createElement as h, createRef } from "react";
import { expect, it, vi } from "vitest";
import DeliveryDialog from "../src/components/speech/DeliveryDialog";
import { ActingContext, type ActingEditor } from "../src/lib/performance/editor";
import type { ReadingSession, Draft, Commit, checkReply } from "../src/lib/performance/readingEditor";
import { block } from "./support/factories";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: { language: "en" } }));
vi.mock("../src/lib/engines", () => ({ useEngines: () => [] }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string, args?: { reason?: string }) => args?.reason ?? key }) }));
vi.mock("../src/components/FieldDictation", () => ({ default: () => null }));
vi.mock("../src/components/speech/IpaDeliveryPreview", () => ({ default: () => null }));

async function click(key: string) {
  const button = Array.from(document.querySelectorAll("button")).find(item => item.textContent === key);
  expect(button, key).toBeDefined();
  await act(async () => button!.click());
}

const profile = { id: "ru", version: "1", rules: ["identity"], segmenter: "scalar", alignmentUnit: "word", metricUnit: "word", pronunciation: [] };
const token = "a".repeat(64);

async function open(text: string, language = "ru", stale = false) {
  const row = block("b", text, []);
  const patch = vi.fn();
  const lang = { selected: language, effective: language, source: "project" as const };
  const preview = vi.fn(async (bid: string, draft: Draft): Promise<unknown> => {
    if (!("select" in draft.action)) throw Error("unexpected");
    const choice = draft.action.select;
    return { block_id: bid, rev: 7, saved: false, annotation_only: true, m2: false, preview_id: token,
      reading: { original: choice.original, selected: choice.selected, approved: true, requiresTranslation: false, preparedDigest: choice.selected.digest },
      language_plan: choice.language_plan, selected_text: choice.text, engine_text: choice.text, map_version: "v1", engine_range: null };
  });
  const commit = vi.fn(async (_bid: string, body: Commit) => ({
    ...await preview.mock.results.at(-1)!.value as object, saved: true, rev: body.draft.expected_revision + 1,
    ...("clear" in body.draft.action ? { undo_operation: body.request_id } : {}),
  }));
  const reading: ReadingSession = { preview, commit, current: () => true, recipe: "one",
    targets: new Map([["b", { text, plan: { sourceLang: lang, speechLang: lang, textLang: lang, profile,
      segments: stale ? [{ from: 0, to: 3, expected: "кит", textLang: lang, speechLang: lang, profile }] : [] } }]]) };
  const context: ActingEditor & { reading: ReadingSession } = { pid: "p", revision: 7, reading,
    scopes: new Map([["b", { role: "role", linkedTakes: [], actions: [], source: "inherit" }]]) };
  const props = { pid: "p", block: row, index: 0, engine: "higgs", voice: null, lang: language, patch, close: vi.fn(),
    initial: { value: text.replaceAll("\r\n", "\n"), from: 0, to: 0 }, dialog: createRef<HTMLDialogElement>() };
  const render = () => h(ActingContext.Provider, { value: { ...context } }, h(DeliveryDialog, props));
  const view = await mount(render());
  await click("readingMode.open");
  return { preview, commit, patch, row, reading, context, refresh: () => view.rerender(render()) };
}

async function confirm() {
  for (const input of document.querySelectorAll<HTMLInputElement>('dialog input[type="checkbox"]')) await act(async () => input.click());
  await click("readingMode.preview");
}

it.each(["ru", "zh"])("saves %s once without patching the book", async lang => {
  const text = lang === "ru" ? "кот" : "中文";
  const editor = await open(text, lang);
  await confirm();
  await waitPreview();
  expect(editor.preview).toHaveBeenCalledTimes(1);
  await click("readingMode.save");
  expect(editor.commit).toHaveBeenCalledTimes(1);
  expect(editor.commit).toHaveBeenCalledWith("b", expect.objectContaining({ preview_id: token, confirmed: true,
    draft: { expected_revision: 7, action: { select: expect.objectContaining({ text, approved: true, language_confirmed: true }) } } }));
  expect(editor.patch).not.toHaveBeenCalled();
  expect(editor.row.text).toBe(text);
});

const hasSave = () => Array.from(document.querySelectorAll("button")).some(b => b.textContent === "readingMode.save");
async function waitPreview() {
  await vi.waitFor(async () => {
    await act(async () => { await new Promise(resolve => setTimeout(resolve, 5)); });
    expect(hasSave(), document.querySelector("[role=alert]")?.textContent).toBe(true);
  });
}
async function mark(start: number, end: number, language = "zh") {
  const area = document.querySelectorAll<HTMLTextAreaElement>("dialog textarea")[1];
  const select = document.querySelector<HTMLSelectElement>("dialog select")!;
  await act(async () => {
    select.value = language;
    select.dispatchEvent(new Event("change", { bubbles: true }));
    area.setSelectionRange(start, end);
  });
  await click("readingMode.add");
}

it("maps the second occurrence across CRLF and astral text; adjacent RU+ZH, overlap and inheritance", async () => {
  const editor = await open("猫\r\n𐐀猫кот");
  await mark(4, 5);
  await mark(5, 8, "ru");
  await mark(4, 6);
  expect(document.querySelector("[role=alert]")?.textContent).toBe("overlap");
  await confirm();
  await waitPreview();
  expect(editor.preview.mock.calls[0][1].action).toMatchObject({ select: { text: editor.row.text, language_plan: { segments: [
    { from: 4, to: 5, expected: "猫", speechLang: { effective: "zh" } },
    { from: 5, to: 8, expected: "кот", speechLang: { effective: "ru" } },
  ] } } });
  expect(document.querySelector("dialog")!.textContent).toContain("readingMode.annotation");
  await click("readingMode.inherit");
  expect(hasSave()).toBe(false);
  expect(editor.commit).not.toHaveBeenCalled();
});

it("rejects split stress and ZWJ before preview", async () => {
  const editor = await open("е\u0301👩‍💻");
  for (const [start, end] of [[0, 1], [2, 4]]) {
    await mark(start, end);
    expect(document.querySelector("[role=alert]")?.textContent).toBe("ambiguous_range");
  }
  expect(editor.preview).not.toHaveBeenCalled();
});

it.each(["42", "[pause 50]"])("surfaces MAP refusal for %s", async text => {
  const editor = await open(text);
  editor.preview.mockRejectedValueOnce(Error("reading_inapplicable"));
  await mark(0, 1);
  await confirm();
  await act(async () => { await vi.waitFor(() => expect(editor.preview).toHaveBeenCalled()); });
  expect(document.querySelector("[role=alert]")?.textContent).toBe("reading_inapplicable");
  expect(editor.preview).toHaveBeenCalledTimes(1);
  expect(hasSave()).toBe(false);
});

it("discards pending dictionary preview and retains ranges; Escape cancels", async () => {
  const editor = await open("кот猫");
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  const original = editor.preview.getMockImplementation()!;
  editor.preview.mockImplementationOnce(async (...args) => { await gate; return original(...args); });
  await mark(3, 4);
  await confirm();
  await vi.waitFor(() => expect(editor.preview).toHaveBeenCalledTimes(1));
  editor.reading.recipe = "dictionary-changed";
  await editor.refresh();
  await act(async () => { release(); await editor.preview.mock.results[0].value; });
  await confirm();
  await waitPreview();
  expect(editor.preview).toHaveBeenCalledTimes(2);
  expect(editor.preview.mock.calls[1][1].action).toMatchObject({ select: { language_plan: { segments: [{ expected: "猫" }] } } });
  await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
  expect(editor.commit).not.toHaveBeenCalled();
  expect(editor.patch).not.toHaveBeenCalled();
});

it("rejects protection acquired after preview", async () => {
  const editor = await open("кот");
  await confirm();
  await waitPreview();
  editor.row.pinned = 1;
  await editor.refresh();
  expect(hasSave()).toBe(false);
  expect(editor.commit).not.toHaveBeenCalled();
});

it("rejects stale expected before requesting MAP", async () => {
  const editor = await open("кот", "ru", true);
  await confirm();
  expect(editor.preview).not.toHaveBeenCalled();
  expect(document.querySelector("[role=alert]")?.textContent).toBe("stale_source");
});

it("clears and undoes by operation, restoring the exact revision without another select", async () => {
  const editor = await open("кот");
  await confirm();
  await waitPreview();
  const first = await editor.preview.mock.results[0].value as Awaited<ReturnType<typeof checkReply>>;
  if (!first.reading) throw Error("missing reading");
  const target = editor.reading.targets.get("b")!;
  target.reading = first.reading;
  await editor.refresh();
  editor.preview.mockResolvedValueOnce({ ...first, reading: null, language_plan: null, map_version: null });
  await click("readingMode.clear");
  await click("readingMode.save");
  const operation = editor.commit.mock.calls[0][1].request_id;
  expect(editor.commit.mock.calls[0][1].draft.action).toEqual({ clear: { selected: first.reading.selected } });
  editor.context.revision = 8;
  target.undo = { operation, reading: first.reading, text: target.text, plan: target.plan };
  delete target.reading;
  await editor.refresh();
  editor.preview.mockResolvedValueOnce({ ...first, rev: 8 });
  await click("readingMode.undo");
  await waitPreview();
  await click("readingMode.save");
  expect(editor.commit).toHaveBeenCalledTimes(2);
  expect(editor.commit.mock.calls[1][1].draft).toEqual({ expected_revision: 8, action: { undo: { operation } } });
  expect(editor.patch).not.toHaveBeenCalled();
});
