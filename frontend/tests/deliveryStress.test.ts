// @vitest-environment happy-dom
import "./support/initialLanguage";
import { act, createElement, createRef } from "react";
import { expect, it, vi } from "vitest";
import DeliveryDialog from "../src/components/speech/DeliveryDialog";
import { ActingContext } from "../src/lib/performance/editor";
import { pronunciationLease } from "../src/lib/performance/transport";
import { block, project, take } from "./support/factories";
import { mount } from "./support/mounted";

vi.mock("../src/lib/performance/transport", () => ({ pronunciationLease: vi.fn() }));
vi.mock("../src/lib/engines", () => ({ useEngines: () => [] }));
vi.mock("../src/components/speech/TagPalette", () => ({ default: () => null }));
vi.mock("../src/components/performance/ActingHelp", () => ({ default: () => null }));
vi.mock("react-i18next", async original => ({
  ...await original<typeof import("react-i18next")>(),
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }),
}));

const source = "😀\r\nёлка ёлка за́мок за́мок";
const start = Array.from(source).length - 6;
const occurrence = { start, end: start + 6, literal: "за́мок" };
const base = { source, rev: 7, block_id: "b", take: 1, reason: null };
const words = [start - 7, start].map(offset => ({ ...occurrence, start: offset, end: offset + 6,
  vowels: [offset + 1, offset + 4], reason: null }));
const engine_text = "ёлка елка замок зам+ок";
const preview = { ...base, method: "supertonic", preview_token: "secret", engine_text };

async function editor(text = source, accepted = false, initial = text.replaceAll("\r\n", "\n")) {
  const book = project([block("b", text, [take(1, { text, engine: text === source ? "supertonic:int8" : "drama3", source: accepted ? "stress" : "synth" })])]);
  const stress = vi.fn();
  const reload = vi.fn();
  const patch = vi.fn();
  const close = vi.fn();
  const installed = { project: book, revision: 7, current: () => true };
  vi.mocked(pronunciationLease).mockReturnValue({ ...installed, pid: "p", stress, pronunciation: vi.fn() });
  const dialog = createRef<HTMLDialogElement>();
  const view = (revision: number, locked = false) => createElement(ActingContext.Provider, {
    value: { pid: "p", revision, scopes: new Map([["b", { role: null, source: "off" as const, linkedTakes: [], actions: [] }]]) },
  }, createElement(DeliveryDialog, {
    pid: "p", block: book.chapters[0].blocks[0], engine: text === source ? "supertonic" : "drama",
    voice: "voice", lang: text === source ? "ru" : "zh", index: 0, locked,
    initial: { value: initial, from: initial.length - Math.min(6, initial.length), to: initial.length },
    dialog, patch, close, stressEditor: { installed, reload },
  }));
  const { rerender } = await mount(view(7));
  const root = dialog.current!;
  const button = (key: string) => Array.from(root.querySelectorAll("button")).find(b => b.textContent === key)!;
  const click = async (key: string) => act(async () => button(key).click());
  return { root, stress, reload, patch, close, button, click, book,
    change: (revision: number, locked?: boolean) => rerender(view(revision, locked)) };
}

it("uses the selected scalar occurrence, recovers a lost render response and adopts only explicitly", async () => {
  const { stress, root, button, click, reload, patch, book } = await editor();
  const original = structuredClone(book);
  stress.mockResolvedValueOnce({ ...base, words }).mockResolvedValueOnce(preview)
    .mockRejectedValueOnce(Error("lost")).mockResolvedValueOnce({ status: "ready", candidate: { engine_text } })
    .mockResolvedValueOnce({ audio: "YQ==" }).mockResolvedValueOnce({ status: "adopted", take: 2 });
  expect(stress).not.toHaveBeenCalled();
  await click("stressPanel.open");
  await act(async () => root.querySelector<HTMLButtonElement>('button[data-start][aria-current="true"]')!.click());
  await click("о (" + (start + 4) + ")");
  await click("stressTrial.preview");
  expect(stress).toHaveBeenLastCalledWith("p", "b", 7, "preview", { take: 1, selection: { ...occurrence, vowel: 1 } });
  expect(root.textContent).not.toContain("secret");
  await act(async () => {
    const render = button("stressTrial.render");
    render.click();
    render.click();
  });
  expect(stress.mock.calls.map(call => call[3])).toEqual(["words", "preview", "render", "status", "audio"]);
  expect(root.querySelectorAll("audio")).toHaveLength(2);
  expect(reload).not.toHaveBeenCalled();
  await click("stressTrial.adopt");
  expect(reload).toHaveBeenCalledOnce();
  expect(patch).not.toHaveBeenCalled();
  expect(book).toEqual(original);
});

it("disables protected and unsaved sources", async () => {
  const { change, button, stress } = await editor();
  await change(7, true);
  expect(button("stressPanel.open").disabled).toBe(true);
  expect(stress).not.toHaveBeenCalled();
  const draft = await editor(source, false, "draft");
  expect(draft.button("stressPanel.open").disabled).toBe(true);
});

it("cancels the issued token and drops a late preview after a revision change", async () => {
  const { stress, root, click, change, reload } = await editor();
  let resolve!: (reply: unknown) => void;
  stress.mockResolvedValueOnce({ ...base, words }).mockResolvedValueOnce(preview)
    .mockResolvedValueOnce({ status: "cancelled" }).mockReturnValueOnce(new Promise(done => { resolve = done; }));
  await click("stressPanel.open");
  await act(async () => root.querySelectorAll<HTMLButtonElement>("button[data-start]")[1].click());
  await click("о (" + (start + 4) + ")");
  await click("stressTrial.preview");
  await click("stressTrial.cancel");
  expect(stress).toHaveBeenLastCalledWith("p", "b", 7, "cancel", { preview_token: "secret" });
  await click("а (" + (start + 1) + ")");
  await click("stressTrial.preview");
  await change(8);
  await act(async () => resolve(preview));
  expect(root.textContent).not.toContain("stressTrial.render");
  expect(reload).not.toHaveBeenCalled();
});

async function requestPreview({ root, click }: Awaited<ReturnType<typeof editor>>) {
  await click("stressPanel.open");
  await act(async () => root.querySelectorAll<HTMLButtonElement>("button[data-start]")[1].click());
  await click("о (" + (start + 4) + ")");
  await click("stressTrial.preview");
}

it.each(["panel", "dialog", "take", "draft"])("discards a pending preview after changing %s", async kind => {
  const view = await editor();
  const { root, click, stress, book, patch, reload, change } = view;
  let resolve!: (reply: unknown) => void;
  stress.mockResolvedValueOnce({ ...base, words }).mockReturnValueOnce(new Promise(done => { resolve = done; }));
  await requestPreview(view);
  expect(stress).toHaveBeenLastCalledWith("p", "b", 7, "preview", { take: 1, selection: { ...occurrence, vowel: 1 } });
  if (kind === "panel") {
    await click("stressPanel.open");
    stress.mockResolvedValueOnce({ ...base, words }).mockResolvedValueOnce({
      ...preview, preview_token: "new", engine_text: "new input",
    });
    await requestPreview(view);
  } else if (kind === "dialog") {
    await click("common.cancel");
    expect(root.open).toBe(false);
  } else if (kind === "take") {
    const current = book.chapters[0].blocks[0];
    current.takes.push(take(2, { text: source }));
    current.active = 2;
    await change(7);
  } else {
    const field = root.querySelector("textarea")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(field, "draft");
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
  }
  const original = structuredClone(book);
  await act(async () => resolve(preview));
  expect(root.textContent).not.toContain(engine_text);
  expect(root.querySelector("audio")).toBeNull();
  if (kind === "panel") {
    expect(root.textContent).toContain("new input");
    stress.mockResolvedValueOnce({ status: "cancelled" });
    await click("stressTrial.cancel");
    expect(stress).toHaveBeenLastCalledWith("p", "b", 7, "cancel", { preview_token: "new" });
  } else expect(root.textContent).not.toContain("stressTrial.render");
  expect(stress.mock.calls.map(call => call[3])).toEqual(kind === "panel"
    ? ["words", "preview", "words", "preview", "cancel"] : ["words", "preview"]);
  expect(patch).not.toHaveBeenCalled();
  expect(reload).not.toHaveBeenCalled();
  expect(book).toEqual(original);
  expect(book.chapters[0].blocks[0].text).toBe(source);
});

it("cancels once, releases both players immediately and retries with a fresh token", async () => {
  const view = await editor();
  const { root, click, button, stress, book, patch, reload } = view;
  const original = structuredClone(book);
  let finish!: (reply: unknown) => void;
  stress.mockResolvedValueOnce({ ...base, words }).mockResolvedValueOnce(preview)
    .mockResolvedValueOnce({ status: "ready", candidate: { engine_text } }).mockResolvedValueOnce({ audio: "YQ==" })
    .mockReturnValueOnce(new Promise(done => { finish = done; }))
    .mockResolvedValueOnce({ ...preview, preview_token: "second" }).mockResolvedValueOnce({ status: "cancelled" });
  await requestPreview(view);
  await click("stressTrial.render");
  const players = Array.from(root.querySelectorAll("audio"));
  expect(players).toHaveLength(2);
  const pauses = players.map(player => vi.spyOn(player, "pause"));
  const adopt = button("stressTrial.adopt");
  await act(async () => {
    const cancel = button("stressTrial.cancel");
    cancel.click();
    cancel.click();
    adopt.click();
  });
  expect(stress).toHaveBeenLastCalledWith("p", "b", 7, "cancel", { preview_token: "secret" });
  for (const pause of pauses) expect(pause).toHaveBeenCalled();
  for (const player of players) expect(player.hasAttribute("src")).toBe(false);
  expect(root.querySelector("audio")).toBeNull();
  await act(async () => finish({ status: "cancelled" }));
  await click("stressTrial.preview");
  await act(async () => adopt.click());
  await click("common.cancel");
  expect(stress).toHaveBeenLastCalledWith("p", "b", 7, "cancel", { preview_token: "second" });
  expect(stress.mock.calls.map(call => call[3])).toEqual(["words", "preview", "render", "audio", "cancel", "preview", "cancel"]);
  expect(patch).not.toHaveBeenCalled();
  expect(reload).not.toHaveBeenCalled();
  expect(book).toEqual(original);
});

it.each(["lease", "take"])("rejects playback and actions after losing the %s before rerender", async kind => {
  const view = await editor();
  const { root, button, stress, book, patch, reload, click } = view;
  stress.mockResolvedValueOnce({ ...base, words }).mockResolvedValueOnce(preview)
    .mockResolvedValueOnce({ status: "ready", candidate: { engine_text } }).mockResolvedValueOnce({ audio: "YQ==" });
  await requestPreview(view);
  await click("stressTrial.render");
  const next = vi.fn();
  if (kind === "lease") vi.mocked(pronunciationLease).mockReturnValue({ ...pronunciationLease()!, stress: next });
  else {
    const current = book.chapters[0].blocks[0];
    current.takes.push(take(2, { text: source }));
    current.active = 2;
  }
  const original = structuredClone(book);
  const player = root.querySelectorAll("audio")[1];
  const pause = vi.spyOn(player, "pause");
  await act(async () => {
    player.dispatchEvent(new Event("play"));
    expect(pause).toHaveBeenCalled();
    button("stressTrial.adopt").click();
    button("stressTrial.cancel").click();
  });
  expect(player.hasAttribute("src")).toBe(false);
  expect(stress.mock.calls.map(call => call[3])).toEqual(["words", "preview", "render", "audio"]);
  expect(next).not.toHaveBeenCalled();
  expect(patch).not.toHaveBeenCalled();
  expect(reload).not.toHaveBeenCalled();
  expect(book).toEqual(original);
});

it("opens a private pinyin receipt and reloads only after explicit assessment", async () => {
  const { stress, root, click, reload } = await editor("银行 行走", true);
  const receipt = { pid: "p", bid: "b", take: 1, start: 3, end: 4, literal: "行",
    requested_pinyin: "hang2", lexical_hint: "xing2", assessment: null };
  stress.mockResolvedValueOnce({ rev: 7, pinyin_receipt: receipt }).mockResolvedValueOnce({
    rev: 8, pinyin_receipt: { ...receipt, assessment: { kind: "uncertain" } },
  });
  await click("stressPanel.open");
  expect(root.querySelector("[data-person-only][data-mcp-pronunciation]")?.textContent).toContain("hang2");
  expect(reload).not.toHaveBeenCalled();
  await click("stressTrial.unsure");
  expect(stress).toHaveBeenLastCalledWith("p", "b", 7, "pinyin-assess", { take: 1, assessment: "uncertain" });
  expect(reload).toHaveBeenCalledOnce();
});
