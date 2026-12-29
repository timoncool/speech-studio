// @vitest-environment happy-dom
import { act, createElement } from "react";
import { afterEach, expect, it, vi } from "vitest";
import type { VoiceEntry } from "../src/lib/api";
import type { TransferDrafts } from "../src/components/voices/transferDraft";
import { mount } from "./support/mounted";

vi.mock("../src/lib/sfx", () => ({ playSfx: vi.fn() }));

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function setup() {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", async (url: string) => {
    const path = new URL(url, location.href).pathname;
    if (path === "/settings/ui-lang" || path === "/journal") return Response.json({});
    throw new Error(path);
  });
  const { api, journalApi } = await import("../src/lib/api");
  const { default: VoiceTransfer } = await import("../src/components/voices/VoiceTransfer");
  const { default: i18n } = await import("../src/lib/i18n");
  const { useStore } = await import("../src/store");
  const drafts: TransferDrafts = new Map();
  const onClose = vi.fn();
  const screen = (name = "A") => createElement(VoiceTransfer, {
    source: { name, revision: "1", card: { lang: "zh", variant_of: "" } } as VoiceEntry,
    drafts, onClose, onKept: vi.fn(),
  });
  const view = await mount(screen());
  const { container } = view;
  const click = (text: string) => act(async () => {
    [...container.querySelectorAll("button")].reverse().find(button => button.textContent === text)!.click();
  });
  const escape = () => act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
  await act(async () => {
    const field = container.querySelector("textarea")!;
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(field, "edited");
    field.dispatchEvent(new Event("input", { bubbles: true }));
  });
  const start = vi.spyOn(api, "voiceTransfer");
  const watch = vi.spyOn(api, "watchJob");
  const audio = vi.spyOn(api, "voiceTransferAudio").mockResolvedValue(new Blob(["wave"]));
  const journal = vi.spyOn(journalApi, "write");
  return { ...view, screen, click, escape, drafts, onClose, start, watch, audio, journal, useStore, t: i18n.t.bind(i18n) };
}

it("follows late admission once without adopting it on reopen", async () => {
  const { start, watch, audio, click, escape, onClose, screen, rerender, container, t, journal } = await setup();
  let admit!: (value: { job_id: string }) => void;
  start.mockImplementationOnce(() => new Promise(resolve => { admit = resolve; })).mockResolvedValueOnce({ job_id: "new" });
  watch.mockResolvedValueOnce({ id: "current" }).mockResolvedValueOnce({ id: "stale" });
  await click(t("voices.transferGenerate"));
  await escape();
  expect(onClose).toHaveBeenCalledOnce();
  await rerender(null);
  await rerender(screen("B"));
  await click(t("voices.transferGenerate"));
  await rerender(screen());
  await act(async () => admit({ job_id: "old" }));
  expect(watch.mock.calls.map(([id]) => id)).toEqual(["new", "old"]);
  expect(journal.mock.calls.map(([tone]) => tone)).toEqual(["done", "done"]);
  expect(audio).toHaveBeenCalledOnce();
  expect(container.querySelector("textarea")!.value).toBe("edited");
  expect(container.querySelector("audio")).toBeNull();
});

it("keeps the preview but reports a failed journal separately", async () => {
  const { start, watch, journal, click, container, t, useStore } = await setup();
  start.mockResolvedValue({ job_id: "write" });
  watch.mockResolvedValue({ id: "sample" });
  journal.mockRejectedValue(new Error("disk full"));
  await click(t("voices.transferGenerate"));
  expect(container.querySelector("audio")).not.toBeNull();
  expect(container.querySelector('[role="alert"]')?.textContent).toContain("disk full");
  expect(useStore.getState().progress.stage).toBe("error");
  expect(journal).toHaveBeenCalledOnce();
});

it("reports both failures after unmount without resurrecting a reset draft", async () => {
  const { start, watch, journal, click, rerender, screen, drafts, t, useStore } = await setup();
  let fail!: (error: Error) => void;
  start.mockResolvedValue({ job_id: "detached" });
  watch.mockImplementation(() => new Promise((_, reject) => { fail = reject; }));
  journal.mockRejectedValue(new Error("offline"));
  await click(t("voices.transferGenerate"));
  await rerender(null);
  await rerender(screen());
  await click(t("voices.resetTransfer"));
  await click(t("voices.resetTransfer"));
  await act(async () => fail(new Error("engine failed")));
  expect(watch).toHaveBeenCalledOnce();
  expect(journal).toHaveBeenCalledWith("error", expect.stringContaining("engine failed"));
  expect(useStore.getState().progress.msg).toContain("offline");
  expect(drafts.size).toBe(0);
});

it("protects edits from backdrop clicks and traps Tab in reset confirmation", async () => {
  const { container, click, escape, onClose, t } = await setup();
  await act(async () => (container.firstElementChild as HTMLElement).click());
  expect(onClose).not.toHaveBeenCalled();
  await click(t("voices.resetTransfer"));
  const buttons = container.querySelectorAll<HTMLButtonElement>('[role="alertdialog"] button');
  buttons[1].focus();
  buttons[1].dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true }));
  expect(document.activeElement).toBe(buttons[0]);
  await escape();
  expect(document.activeElement?.textContent).toBe(t("voices.resetTransfer"));
  expect(onClose).not.toHaveBeenCalled();
});
