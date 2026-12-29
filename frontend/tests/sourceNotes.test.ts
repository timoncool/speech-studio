import "./support/initialLanguage";
import { act, createElement, type ComponentProps } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import SourceNotes, { ReviewNote } from "../src/components/SourceNotes";
import { mount } from "./support/mounted";
import { isObsoleteSnapshot, resetProjectRevisions } from "../src/lib/api";
import { speechApi } from "../src/lib/speech";
import { listenApi } from "../src/lib/listen";
import i18n from "../src/lib/i18n";
import { collectionKey } from "../src/lib/sourceNotes";

const text = "echo ".repeat(40) + "tail";
const block = (id: string) => ({
  id, text, active: 3, hidden: false, speaker: "x",
  takes: [{ n: 3, file: id + ".wav", key: id, created: 10, duration: 8, cut: [2, 6], text }],
});
const line = (id: string, start: number) => ({
  id, text: "same words", start, end: start + 2, speaker: "x", hidden: false, approx: false,
  words: ["same", "words"].map((word, i) => ({ text: word, start: start + i, end: start + i + 1, cut: false })),
});
function fixtures() {
  return {
    book: { kind: "speech", created: 1, chapters: [{ id: "chapter", blocks: [block("a"), block("b")] }],
      status: { a: { state: "ready" }, b: { state: "ready" } } },
    interview: { kind: "listening", created: 2, source: "test.wav", duration: 30, recognition_generation: 5,
      lines: [line("a", 1), line("b", 12)] },
  };
}
let data: ReturnType<typeof fixtures>;
let revision: number;
let workspace: string;
let delay: Promise<void> | undefined;
const requests: string[] = [];
beforeEach(() => {
  data = fixtures();
  resetProjectRevisions();
  revision = 7;
  workspace = "one";
  delay = undefined;
  requests.length = 0;
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = new URL(String(input), location.href).pathname;
    requests.push((init?.method || "GET") + " " + path);
    if (path === "/app/paths") return Response.json({ projects_dir: workspace });
    await delay;
    return Response.json(path === "/projects/book" ? data.book : data.interview, { headers: { "x-project-rev": String(revision) } });
  });
});
afterEach(() => {
  localStorage.clear();
  vi.restoreAllMocks();
  expect(requests.every(r => ["GET /app/paths", "GET /projects/book", "GET /listen/interview"].includes(r))).toBe(true);
});

async function settle(action: () => void) {
  await act(async () => {
    action();
    await new Promise(resolve => setTimeout(resolve, 30));
  });
}
async function click(label: string) {
  const button = Array.from(document.querySelectorAll("button")).find(b => b.textContent === label || b.ariaLabel === label || b.getAttribute("aria-label") === label);
  expect(button, label).toBeDefined();
  await settle(() => button!.click());
  await settle(() => {});
}
async function input(value: string, index = 0) {
  const field = document.querySelectorAll("input")[index];
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, value);
    field.dispatchEvent(new Event("input", { bubbles: true }));
  });
}
async function editor(book: boolean) {
  const project = book ? await speechApi.get("book") : await listenApi.get("interview");
  const reveal = vi.fn();
  const flushStrict = vi.fn(async () => {});
  const props: ComponentProps<typeof SourceNotes> = {
    project, pid: book ? "book" : "interview", reveal, flushStrict,
    current: () => !isObsoleteSnapshot(project),
    selection: { id: "b", from: book ? 0 : 1, to: book ? text.length : 2 },
  };
  const view = await mount(createElement(SourceNotes, props));
  return { ...view, props, reveal, flushStrict };
}
async function add() {
  await click(i18n.t("idea12.title"));
  await input("private");
  await click(i18n.t("idea12.add"));
  expect(document.querySelector("article")?.textContent).toContain("private");
}
it("reopens the exact take, never another identical block, including edits beyond the public prefix", async () => {
  const view = await editor(true);
  await add();
  expect(localStorage.getItem(await collectionKey())).not.toContain(text);
  await view.unmount();
  const { reveal } = await editor(true);
  await click(i18n.t("idea12.title"));
  await click(i18n.t("listen.play"));
  expect(reveal).toHaveBeenCalledWith(expect.objectContaining({ id: "b", start: 2, end: 6, take: 3 }), true);
  await click(i18n.t("idea12.title"));
  const second = data.book.chapters[0].blocks[1];
  second.text = text + "!";
  await click(i18n.t("listen.play"));
  expect(document.querySelector("[role=alert]")).toBeTruthy();
  second.text = text;
  second.takes[0].created++;
  await click(i18n.t("listen.play"));
  second.takes.length = 0;
  await click(i18n.t("idea12.open"));
  expect(reveal).toHaveBeenCalledTimes(1);
});
it("seeks the second line and rejects reused ASR IDs and a revision race", async () => {
  const { reveal } = await editor(false);
  await add();
  await click(i18n.t("listen.play"));
  expect(reveal).toHaveBeenCalledWith(expect.objectContaining({ id: "b", start: 13, end: 14, generation: 5 }), true);
  await click(i18n.t("idea12.title"));
  data.interview.recognition_generation++;
  await click(i18n.t("idea12.open"));
  expect(document.querySelector("[role=alert]")).toBeTruthy();
  data.interview.recognition_generation--;
  let release!: () => void;
  delay = new Promise(resolve => { release = resolve; });
  await click(i18n.t("listen.play"));
  revision++;
  await settle(release);
  expect(reveal).toHaveBeenCalledTimes(1);
});
it("keeps the current editor on strict save refusal and isolates local workspaces", async () => {
  const book = await editor(true);
  await add();
  await book.unmount();
  const view = await editor(false);
  view.flushStrict.mockRejectedValueOnce(new Error("refused"));
  await click(i18n.t("idea12.title"));
  await click(i18n.t("idea12.open"));
  expect(document.querySelector("[role=alert]")?.textContent).toBe(i18n.t("idea12.unsaved"));
  expect(view.reveal).not.toHaveBeenCalled();
  await click(i18n.t("idea12.rename"));
  await input("updated");
  await click(i18n.t("idea12.rename"));
  await input("private", 1);
  expect(document.querySelector("article")).toBeNull();
  await input("updated", 1);
  expect(document.querySelector("article")).toBeTruthy();
  await click(i18n.t("a11y.close"));
  workspace = "two";
  await click(i18n.t("idea12.title"));
  expect(document.querySelector("article")).toBeNull();
});
it("only confirms an exact structured suggestion after explicit review", async () => {
  await editor(false);
  const sourceNote = { pid: "interview", kind: "listening", id: "b", from: 1, to: 2, rev: 7, created: 2,
    generation: 5, take: null, start: 13, end: 14, quote: "words" };
  const suggestion = (quote: string) => createElement(ReviewNote, { text: JSON.stringify({ title: "idea", sourceNote: { ...sourceNote, quote } }) });
  const view = await mount(suggestion("wrong"));
  await click(i18n.t("idea12.review"));
  expect(document.querySelector("[role=alert]")).toBeTruthy();
  await click(i18n.t("a11y.close"));
  await view.rerender(suggestion("words"));
  await click(i18n.t("idea12.review"));
  const key = await collectionKey();
  expect(localStorage.getItem(key)).toBeNull();
  await click(i18n.t("idea12.confirm"));
  expect(localStorage.getItem(key)).toContain("assistant");
  await click(i18n.t("idea12.title"));
  await click(i18n.t("idea12.remove"));
  expect(localStorage.getItem(key)).toBeNull();
});
