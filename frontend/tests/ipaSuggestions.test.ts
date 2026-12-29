import "./support/initialLanguage";
import { act, createElement } from "react";
import { expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import IpaAnnotationsPanel from "../src/components/speech/IpaAnnotationsPanel";
import { ipaSelection, type AuthorIpaRequest } from "../src/lib/ipaAnnotations";
import { readPage } from "../src/lib/mcpBridge";
import i18n from "../src/lib/i18n";

const text = "\u{1F600}\r\nмука, мука";
const target = { pid: "book", block_id: "b", rev: 4, text };
const selection = ipaSelection(text, text.replace("\r", ""), 3, 13);
const range = { start: 3, end: 13, source: "мука, мука" };
const word = (start: number) => ({
  start, end: start + 4, source: "мука", class: "lexical_option", reason: "homograph",
  vowels: [{ start: start + 1, vowel: 0 }, { start: start + 3, vowel: 1 }],
  options: [{ origin: "lexical", vowel: 0, ipa: "ˈmukə" }, { origin: "lexical", vowel: 1, ipa: "muˈka" }],
});
const gap = { start: 7, end: 9, source: ", ", class: "gap", reason: null, vowels: [], options: [] };
const reply = { rev: 4, selection: range, pieces: [word(3), gap, word(9)] };

async function open(writable = true) {
  const hash = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  const digest = Array.from(new Uint8Array(hash), n => n.toString(16).padStart(2, "0")).join("");
  const request = vi.fn<AuthorIpaRequest>().mockResolvedValueOnce({ ...target, digest, writable, entries: [], stale: [] });
  const suggest = vi.fn().mockResolvedValue(reply);
  const onChanged = vi.fn();
  const { container } = await mount(createElement(IpaAnnotationsPanel, { target, selection, request, suggest, onChanged }));
  await vi.waitFor(async () => {
    await act(async () => {});
    if (writable) expect(container.querySelector("input")).not.toBeNull();
    else expect(container.textContent).toContain(i18n.t("ipaRead.locked"));
  });
  const start = container.querySelector<HTMLButtonElement>("section > div button");
  return { container, start, digest, request, suggest, onChanged };
}

const click = async (button: HTMLElement) => act(async () => button.click());

it("requests literal scalar ranges and confirms only the second reading once", async () => {
  const { container, start, digest, request, suggest, onChanged } = await open();
  expect(start).not.toBeNull();
  await click(start!);
  expect(suggest.mock.calls).toEqual([["book", "b", 4, { selection: range, choices: [] }]]);
  const radios = container.querySelectorAll<HTMLInputElement>("input[type=radio]");
  expect(radios).toHaveLength(4);
  expect(container.querySelector(":checked")).toBeNull();
  expect(readPage()).not.toContain("muˈka");
  const action = () => container.querySelector<HTMLButtonElement>("section > div fieldset button")!;
  expect(action().disabled).toBe(true);
  await click(radios[3]);
  request.mockResolvedValueOnce({ preview: true, rev: 4 }).mockResolvedValueOnce({ id: "new", rev: 5 });
  await click(action());
  const operation = { create: { source: { block_id: "b", digest, from: 9, to: 13, expected: "мука" }, ipa: "muˈka" } };
  expect(request.mock.calls[1]).toEqual(["book", "b", 4, { preview: operation }]);
  expect(onChanged).not.toHaveBeenCalled();
  await act(async () => { action().click(); action().click(); });
  expect(request.mock.calls.slice(2)).toEqual([["book", "b", 4, { change: operation }]]);
  expect(onChanged).toHaveBeenCalledWith(target, 5);
});

it("never offers suggestions for a locked block", async () => {
  const { start, suggest } = await open(false);
  expect(start).toBeNull();
  expect(suggest).not.toHaveBeenCalled();
});

it("keeps gaps, conflicts, protected and unknown readings distinct", async () => {
  const { container, start, suggest, request } = await open();
  suggest.mockResolvedValueOnce({ ...reply, pieces: [
    { ...word(3), class: "conflict", reason: "conflicting_readings", options: [] },
    gap, { ...word(9), class: "manual", reason: "unlisted_or_unsupported", options: [] },
  ] });
  await click(start!);
  expect(container.textContent).toContain(i18n.t("ipaSuggest.conflict"));
  expect(container.textContent).toContain(i18n.t("ipaSuggest.manual"));
  expect(container.textContent).toContain(", ");
  expect(container.querySelector("input[type=radio]")).toBeNull();
  await click(start!);
  suggest.mockResolvedValueOnce({ ...reply, pieces: [
    { ...word(3), class: "protected", reason: null, options: [], vowels: [] }, gap, word(9),
  ] });
  await click(start!);
  expect(container.textContent).toContain(i18n.t("ipaSuggest.protected"));
  expect(container.querySelectorAll("input[type=radio]")).toHaveLength(2);
  expect(request).toHaveBeenCalledTimes(1);
});

it("rejects overlapping pieces and stale source selections", async () => {
  expect(() => ipaSelection(text, "changed", 0, 2)).toThrow("stale_source");
  expect(() => ipaSelection(text, text.replace("\r", ""), 1, 2)).toThrow("ambiguous_range");
  const { container, start, suggest } = await open();
  suggest.mockResolvedValueOnce({ ...reply, pieces: [word(3), word(3), gap, word(9)] });
  await click(start!);
  expect(container.querySelector("[role=alert]")).not.toBeNull();
  expect(container.querySelector("input[type=radio]")).toBeNull();
});

it("keeps the latest zero-based vowel choice and returns focus on Escape without posting a note", async () => {
  const { container, start, suggest, request } = await open();
  await click(start!);
  const select = container.querySelectorAll("select")[1];
  let resolve!: (reply: unknown) => void;
  suggest.mockReturnValueOnce(new Promise(done => { resolve = done; }));
  async function choose(value: string) {
    await act(async () => {
      select.value = value;
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
  }
  await choose("1");
  suggest.mockResolvedValueOnce({ ...reply, pieces: [word(3), gap, {
    ...word(9), class: "proposal", reason: null, options: [{ origin: "author", vowel: 0, ipa: "chosen" }],
  }] });
  await choose("0");
  expect(suggest.mock.calls[2][3]).toEqual({ selection: range, choices: [{ start: 9, end: 13, source: "мука", vowel: 0 }] });
  await act(async () => resolve(reply));
  expect(container.textContent).toContain("chosen");
  select.focus();
  await act(async () => { select.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
  expect(document.activeElement).toBe(start);
  expect(container.querySelector("select")).toBeNull();
  expect(request).toHaveBeenCalledTimes(1);
});
