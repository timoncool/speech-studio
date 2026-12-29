import "./support/initialLanguage";
import { createElement } from "react";
import { expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import { ipaSelection, ipaClient } from "../src/lib/ipaAnnotations";
import IpaReadingText from "../src/components/speech/IpaReadingText";
import { label, startBridge } from "../src/lib/mcpBridge";

const text = "猫\r\n\u{1f600} да́ да́！";
const target = { pid: "book", block_id: "line", rev: 3, text };

it("maps the second stressed word and rejects split graphemes", () => {
  const value = text.replace("\r\n", "\n");
  expect(ipaSelection(text, value, 9, 12)).toEqual({ from: 9, to: 12, expected: "да́" });
  expect(() => ipaSelection(text, value, 9, 11)).toThrow();
  expect(() => ipaSelection(text, value, 3, 4)).toThrow();
  expect(() => ipaSelection(text, value + "!", 9, 12)).toThrow();
});

it("copies only exact base ranges and projects base labels", async () => {
  vi.stubGlobal("EventSource", undefined);
  try { startBridge(); } finally { vi.unstubAllGlobals(); }
  const bytes = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  const digest = Array.from(new Uint8Array(bytes), n => n.toString(16).padStart(2, "0")).join("");
  const source = { block_id: "line", digest, from: 9, to: 12, expected: "да́" };
  const view = await ipaClient(async () => ({
    pid: "book", block_id: "line", rev: 3, digest, writable: false, stale: [],
    entries: [{ id: "note", ipa: "<private>", source, stale: false }],
  })).get(target);
  const { container, rerender } = await mount(createElement(IpaReadingText, { target, view }));
  const root = container.firstElementChild!;
  expect(root.querySelector("rt")!.textContent).toBe("<private>");
  expect(root.querySelector("rt")!.getAttribute("aria-hidden")).toBe("true");
  expect(label(root)).toBe("猫 \u{1f600} да́ да́！");
  const range = document.createRange();
  function copy() {
    const selection = document.getSelection()!;
    selection.removeAllRanges();
    selection.addRange(range);
    const clipboardData = new DataTransfer();
    root.dispatchEvent(new ClipboardEvent("copy", { bubbles: true, cancelable: true, clipboardData }));
    selection.removeAllRanges();
    return clipboardData.getData("text/plain");
  }
  range.selectNodeContents(root);
  expect(copy()).toBe(text);
  range.setStart(root.firstChild!, 1);
  range.setEnd(root.querySelector("ruby")!.firstChild!, 1);
  expect(copy()).toBe("\r\n\u{1f600} да́ д");
  await rerender(createElement(IpaReadingText, { target: { ...target, text: text + "!" }, view }));
  expect(container.textContent).toBe(text + "!");
});

it("rejects empty and wrong generation responses", async () => {
  for (const reply of [null, {}, { ...target, rev: 2, entries: [], stale: [], writable: true }]) {
    await expect(ipaClient(async () => reply).get(target)).rejects.toThrow();
  }
});
