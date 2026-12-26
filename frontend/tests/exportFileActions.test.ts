import { act, createElement, type ComponentType } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import ru from "../src/locales/ru.json";
import { BASE } from "../src/lib/api";
import { useEscapeLayer } from "../src/lib/escape";
import { LINKS } from "../src/lib/links";
import { speechApi } from "../src/lib/speech";

vi.mock("../src/lib/i18n", async () => {
  const { createInstance } = await import("i18next");
  const { initReactI18next } = await import("react-i18next");
  const i18n = createInstance();
  await i18n.use(initReactI18next).init({ lng: "ru", resources: { ru: { translation: ru } } });
  return { default: i18n, DUB_LANGS: [] };
});

const { default: FileActions } = await vi.importActual<{
  default: ComponentType<{ pid: string; file: string }>;
}>("../src/components/speech/FileActions");

const pid = "book1";
const chapter = "Глава 1. Начало #2.wav";
const save = vi.fn<typeof speechApi.saveExportAs>();
const reveal = vi.fn<typeof speechApi.revealExport>();
const read = vi.fn<typeof fetch>();
const canShare = vi.fn<(data: ShareData) => boolean>();
const share = vi.fn<(data: ShareData) => Promise<void>>();
const writeText = vi.fn<(text: string) => Promise<void>>();
let container: HTMLDivElement;
let root: Root;

function audio() {
  return new Response("audio bytes", { headers: { "Content-Type": "audio/wav" } });
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((accept, fail) => { resolve = accept; reject = fail; });
  return { promise, resolve, reject };
}

beforeEach(() => {
  vi.resetAllMocks();
  save.mockResolvedValue({ path: null });
  reveal.mockResolvedValue({ ok: true });
  vi.spyOn(speechApi, "saveExportAs").mockImplementation(save);
  vi.spyOn(speechApi, "revealExport").mockImplementation(reveal);
  read.mockImplementation(async () => audio());
  canShare.mockReturnValue(true);
  share.mockResolvedValue(undefined);
  writeText.mockResolvedValue(undefined);
  vi.stubGlobal("fetch", read);
  vi.stubGlobal("navigator", { canShare, share, clipboard: { writeText } });
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function render(project = pid, file = chapter) {
  act(() => root.render(createElement(FileActions, { pid: project, file })));
}

const saveButton = () => container.querySelector<HTMLButtonElement>("button[title]:not([aria-label])")!;
const revealButton = () => container.querySelector<HTMLButtonElement>(`button[aria-label="${ru.files.reveal}"]`)!;
const menuButton = () => container.querySelector<HTMLButtonElement>(`button[aria-label="${ru.share.title}"]`)!;
const alert = () => container.querySelector('[role="alert"]')?.textContent;
const status = () => container.querySelector('[role="status"]')?.textContent;

function openMenu() {
  act(() => menuButton().click());
  const items = container.querySelectorAll<HTMLButtonElement>('button[role="menuitem"]');
  expect(items).toHaveLength(2);
  return { send: items[0], copy: items[1] };
}

async function click(button: HTMLButtonElement, twice = false) {
  await act(async () => {
    button.click();
    if (twice) button.click();
  });
}

it("reveals, saves and sends only the chosen export, with independent calls and no implicit post", async () => {
  render();
  expect(container.querySelectorAll("button")).toHaveLength(3);
  await click(revealButton(), true);
  expect(reveal.mock.calls).toEqual([[pid, chapter]]);
  expect(save).not.toHaveBeenCalled();
  save.mockResolvedValueOnce({ path: "D:/out/chapter.wav" });
  await click(saveButton(), true);
  expect(container.textContent).toContain("D:/out/chapter.wav");
  await click(saveButton());
  expect(container.textContent).not.toContain("D:/out/chapter.wav");
  expect(status()).toBeUndefined();
  const { send } = openMenu();
  expect(read).not.toHaveBeenCalled();
  expect(share).not.toHaveBeenCalled();
  expect(canShare).not.toHaveBeenCalled();
  expect(send.textContent).toBe(ru.share.file);
  await click(send, true);
  expect(save.mock.calls).toEqual([[pid, chapter], [pid, chapter]]);
  expect(reveal).toHaveBeenCalledTimes(1);
  expect(read.mock.calls).toEqual([[`${BASE}/projects/${pid}/exports/${encodeURIComponent(chapter)}`]]);
  expect(share).toHaveBeenCalledTimes(1);
  const data = share.mock.calls[0][0];
  expect(canShare.mock.calls).toEqual([[data]]);
  expect(data).toEqual({ files: [expect.any(File)] });
  expect(data.files![0].name).toBe(chapter);
  expect(data.files![0].type).toBe("audio/wav");
  expect(await data.files![0].text()).toBe("audio bytes");
  expect(writeText).not.toHaveBeenCalled();
});

it.each(["share", "canShare"])("without navigator.%s only sending the file is unavailable", async (missing) => {
  vi.stubGlobal("navigator", { canShare, share, [missing]: undefined, clipboard: { writeText } });
  render();
  const { send, copy } = openMenu();
  expect(send.disabled).toBe(true);
  expect(send.textContent).toBe(ru.share.fileUnavailable);
  await click(send);
  const link = container.querySelector<HTMLAnchorElement>('a[role="menuitem"]')!;
  expect(new URL(link.href).searchParams.get("url")).toBe(LINKS.repo);
  expect(writeText).not.toHaveBeenCalled();
  await click(copy, true);
  expect(writeText.mock.calls).toEqual([[`${ru.share.text.replace("{{title}}", chapter)}\n${LINKS.repo}`]]);
  expect(status()).toBe(ru.share.copied);
  reveal.mockRejectedValueOnce(new Error("folder denied"));
  await click(revealButton());
  expect(status()).toBeUndefined();
  expect(alert()).toContain("folder denied");
  await click(saveButton());
  expect(alert()).toBeUndefined();
  expect(save.mock.calls).toEqual([[pid, chapter]]);
  expect(reveal.mock.calls).toEqual([[pid, chapter]]);
  expect(read).not.toHaveBeenCalled();
  expect(canShare).not.toHaveBeenCalled();
  expect(share).not.toHaveBeenCalled();
});

describe.each([
  { project: "book2", file: chapter },
  { project: pid, file: "Глава 2. Финал #3.wav" },
])("switch to $project / $file", ({ project, file }) => {
  it("drops the saved path, menu, errors and copied status without changing the parent", async () => {
    render();
    save.mockResolvedValueOnce({ path: "D:/old.wav" });
    await click(saveButton());
    openMenu();
    render(project, file);
    expect(container.querySelector('[role="menu"]')).toBeNull();
    expect(container.textContent).not.toContain("D:/old.wav");
    await click(openMenu().copy);
    expect(status()).toBe(ru.share.copied);
    render();
    expect(status()).toBeUndefined();
    save.mockRejectedValueOnce(new Error("save denied"));
    await click(saveButton());
    expect(alert()).toContain("save denied");
    render(project, file);
    expect(alert()).toBeUndefined();
  });

  it("allows new actions immediately and discards old desktop results and unread audio", async () => {
    const saving = deferred<{ path: string }>();
    const showing = deferred<{ ok: boolean }>();
    const reading = deferred<Response>();
    save.mockReturnValueOnce(saving.promise);
    reveal.mockReturnValueOnce(showing.promise);
    read.mockReturnValueOnce(reading.promise);
    render();
    await click(saveButton(), true);
    await click(revealButton(), true);
    await click(openMenu().send, true);
    render();
    expect(saveButton().disabled).toBe(true);
    expect(revealButton().disabled).toBe(true);
    expect(menuButton().disabled).toBe(true);
    expect(share).not.toHaveBeenCalled();
    render(project, file);
    await click(revealButton());
    await click(openMenu().send);
    save.mockResolvedValueOnce({ path: "D:/new.wav" });
    await click(saveButton());
    await act(async () => {
      saving.resolve({ path: "D:/old.wav" });
      showing.reject(new Error("old folder"));
      reading.resolve(audio());
    });
    expect(save.mock.calls).toEqual([[pid, chapter], [project, file]]);
    expect(reveal.mock.calls).toEqual(save.mock.calls);
    expect(read.mock.calls).toEqual([
      [`${BASE}/projects/${pid}/exports/${encodeURIComponent(chapter)}`],
      [`${BASE}/projects/${project}/exports/${encodeURIComponent(file)}`],
    ]);
    expect(canShare).toHaveBeenCalledTimes(1);
    expect(share).toHaveBeenCalledTimes(1);
    expect(share.mock.calls[0][0].files![0].name).toBe(file);
    expect(container.textContent).toContain("D:/new.wav");
    expect(container.textContent).not.toContain("D:/old.wav");
    expect(alert()).toBeUndefined();
  });
});

it("reports HTTP, file check and share failures, but dismissing the sheet is neutral", async () => {
  render();
  read.mockRejectedValueOnce(new Error("read failed"));
  await click(openMenu().send, true);
  expect(alert()).toContain("read failed");
  await click(revealButton());
  expect(alert()).toBeUndefined();
  read.mockResolvedValueOnce(new Response(null, { status: 404, statusText: "Not Found" }));
  await click(openMenu().send, true);
  expect(alert()).toContain("404 Not Found");
  expect(canShare).not.toHaveBeenCalled();
  canShare.mockReturnValueOnce(false);
  await click(openMenu().send, true);
  expect(alert()).toBe(ru.share.fileRefused);
  expect(share).not.toHaveBeenCalled();
  share.mockRejectedValueOnce(new DOMException("denied", "NotAllowedError"));
  await click(openMenu().send, true);
  expect(alert()).toContain("denied");
  share.mockRejectedValueOnce(new DOMException("cancelled", "AbortError"));
  await click(openMenu().send, true);
  expect(alert()).toBeUndefined();
  expect(status()).toBeUndefined();
  expect(read).toHaveBeenCalledTimes(5);
  expect(canShare).toHaveBeenCalledTimes(3);
  expect(share).toHaveBeenCalledTimes(2);
  expect(writeText).not.toHaveBeenCalled();
});

it("ignores a late rejection of the share sheet after switching projects", async () => {
  const sending = deferred<void>();
  share.mockReturnValueOnce(sending.promise);
  render();
  await click(openMenu().send);
  expect(share).toHaveBeenCalledTimes(1);
  render("book2");
  await click(openMenu().copy);
  await act(async () => sending.reject(new Error("old sheet")));
  expect(alert()).toBeUndefined();
  expect(status()).toBe(ru.share.copied);
});

it("gives Escape to the menu first and never sends after closing the dialog during a read", async () => {
  const close = vi.fn(() => root.render(null));
  function Dialog() {
    useEscapeLayer(close);
    return createElement(FileActions, { pid, file: chapter });
  }
  const escape = () => act(() => {
    document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  });
  act(() => root.render(createElement(Dialog)));
  openMenu();
  escape();
  expect(close).not.toHaveBeenCalled();
  expect(container.querySelector('[role="menu"]')).toBeNull();
  const reading = deferred<Response>();
  read.mockReturnValueOnce(reading.promise);
  await click(openMenu().send);
  expect(read).toHaveBeenCalledTimes(1);
  escape();
  expect(close).toHaveBeenCalledTimes(1);
  expect(container.childElementCount).toBe(0);
  await act(async () => reading.resolve(audio()));
  expect(canShare).not.toHaveBeenCalled();
  expect(share).not.toHaveBeenCalled();
});
