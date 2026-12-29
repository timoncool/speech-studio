import "./support/initialLanguage";
import { act, createElement } from "react";
import { expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import IpaAnnotationsPanel from "../src/components/speech/IpaAnnotationsPanel";
import { ipaSelection, type AuthorIpaRequest } from "../src/lib/ipaAnnotations";
import { readPage } from "../src/lib/mcpBridge";
import i18n from "../src/lib/i18n";
import { OPEN_SETTINGS_EVENT } from "../src/lib/settingsNav";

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

async function open(writable = true, text = target.text) {
  const hash = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text));
  const digest = Array.from(new Uint8Array(hash), n => n.toString(16).padStart(2, "0")).join("");
  const request = vi.fn<AuthorIpaRequest>().mockResolvedValueOnce({ ...target, digest, writable, entries: [], stale: [] });
  const suggest = vi.fn().mockResolvedValue(reply);
  const onChanged = vi.fn();
  const render = (current = { ...target, text }) => createElement(IpaAnnotationsPanel, {
    target: current, selection: { ...selection, expected: Array.from(current.text).slice(3).join("") }, request, suggest, onChanged,
  });
  const { container, rerender } = await mount(render());
  await vi.waitFor(async () => {
    await act(async () => {});
    if (writable) expect(container.querySelector("input")).not.toBeNull();
    else expect(container.textContent).toContain(i18n.t("ipaRead.locked"));
  });
  const start = container.querySelector<HTMLButtonElement>("section > div button");
  return { container, start, digest, request, suggest, onChanged, rerender, render };
}

const click = async (button: HTMLElement) => act(async () => button.click());

const sources = ["uccharan_stress_ru", "ruaccent_homographs", "ruaccent_yo_homographs"].map(id => ({
  id, version: "1.2.2", license: "MIT", status: "verified", reason: null,
}));

it("keeps ё and stress conflicts on the second occurrence and only saves its explicit preview", async () => {
  const { container, request, suggest, digest } = await open(true, text.replaceAll("мука", "села"));
  const first = { ...word(3), source: "села", options: [{ origin: "lexical", vowel: 0, ipa: "first" }] };
  const second = { ...word(9), source: "села", local_stress_conflict: true, local_stress_hints: [
    { id: sources[0].id, vowel: 1, yo: [] }, { id: sources[2].id, vowel: 0, yo: [0] },
  ], options: [{ origin: "lexical", vowel: 1, ipa: "second" }] };
  suggest.mockResolvedValueOnce({ rev: 4, selection: { ...range, source: "села, села" }, pieces: [first, gap, second],
    local_stress_sources: [sources[0], { ...sources[1], status: "unavailable", reason: "invalid_size" }, sources[2]] });
  await click(container.querySelector<HTMLInputElement>("input[type=checkbox]")!);
  expect(container.textContent).toContain(i18n.t("ipaLocal.invalid"));
  const rows = container.querySelectorAll("fieldset div");
  expect(rows[0].querySelector("ul")).toBeNull();
  expect(rows[1].textContent).toContain(i18n.t("ipaLocal.conflict"));
  expect(rows[1].textContent).toContain(i18n.t("ipaLocal.stress", { position: "2" }));
  expect(rows[1].textContent).toContain(i18n.t("ipaLocal.yo", { positions: "1" }));
  expect(rows[1].textContent).toContain(i18n.t("ipaLocal.ruaccent_yo_homographs"));
  expect(container.querySelector("input[type=radio]:checked")).toBeNull();
  expect(Array.from(container.querySelectorAll("select"), select => select.value)).toEqual(["", ""]);
  await click(rows[1].querySelector("input")!);
  const action = container.querySelector<HTMLButtonElement>("section > div fieldset button")!;
  request.mockResolvedValueOnce({ preview: true, rev: 4 }).mockResolvedValueOnce({ id: "new", rev: 5 });
  await click(action);
  const operation = { create: { source: { block_id: "b", digest, from: 9, to: 13, expected: "села" }, ipa: "second" } };
  expect(request.mock.calls.slice(1)).toEqual([["book", "b", 4, { preview: operation }]]);
  await click(action);
  expect(request.mock.calls.slice(2)).toEqual([["book", "b", 4, { change: operation }]]);
});

it("keeps manual IPA across unavailable storage and a visit to model settings", async () => {
  const { container, suggest, request } = await open();
  const manual = container.querySelector("input")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(manual, "draft");
    manual.dispatchEvent(new Event("input", { bubbles: true }));
  });
  suggest.mockResolvedValueOnce({ ...reply, local_stress_sources: sources.map(s => ({
    ...s, status: "unavailable", reason: "input_unavailable",
  })) });
  await click(container.querySelector<HTMLInputElement>("input[type=checkbox]")!);
  expect(Array.from(container.querySelectorAll("li")).filter(row => row.textContent?.includes(i18n.t("ipaLocal.disk")))).toHaveLength(3);
  const settings = vi.fn();
  window.addEventListener(OPEN_SETTINGS_EVENT, settings, { once: true });
  await click(Array.from(container.querySelectorAll("button")).find(b => b.textContent === i18n.t("ipaLocal.models"))!);
  expect(settings.mock.calls[0][0].detail).toBe("models");
  expect(suggest).toHaveBeenCalledTimes(1);
  expect(manual.value).toBe("draft");
  request.mockResolvedValueOnce({ preview: true, rev: 4 });
  await click(container.querySelector<HTMLButtonElement>("section > fieldset button")!);
  expect(request.mock.calls[1][3]).toMatchObject({ preview: { create: { ipa: "draft" } } });
});

it.each([
  ["request_expired", "deadline", "ipaLocal.timeout"],
  ["request_expired", "selection", "ipaLocal.cancelled"],
  ["storage_changed", "models", "ipaLocal.disk"],
  ["unsupported_language", "block", "ipaLocal.unsupported"],
] as const)("reports %s/%s independently of the manual editor", async (code, detail, key) => {
  const { container, suggest } = await open();
  suggest.mockRejectedValueOnce({ code, detail });
  await click(container.querySelector<HTMLInputElement>("input[type=checkbox]")!);
  expect(container.querySelector("[role=alert]")?.textContent).toBe(i18n.t(key));
  expect(container.querySelector<HTMLInputElement>("section > fieldset input")?.disabled).toBe(false);
  expect(container.querySelector<HTMLFieldSetElement>("section > fieldset")?.disabled).toBe(false);
});

it("rejects a hint attached to a protected occurrence", async () => {
  const { container, suggest, request } = await open();
  suggest.mockResolvedValueOnce({ ...reply, local_stress_sources: sources, pieces: [
    { ...word(3), class: "protected", options: [], vowels: [],
      local_stress_hints: [{ id: sources[0].id, vowel: 1, yo: [] }] }, gap, word(9),
  ] });
  await click(container.querySelector<HTMLInputElement>("input[type=checkbox]")!);
  expect(container.querySelector("[role=alert]")?.textContent).toBe(i18n.t("ipaRead.error"));
  expect(container.querySelector("input[type=radio]")).toBeNull();
  expect(request).toHaveBeenCalledTimes(1);
});

it("forgets local access after closing and ignores late results on reopen", async () => {
  const { container, start, suggest } = await open();
  let resolve!: (value: unknown) => void;
  suggest.mockReturnValueOnce(new Promise(done => { resolve = done; }));
  const toggle = container.querySelector<HTMLInputElement>("input[type=checkbox]")!;
  await click(toggle);
  await click(start!);
  expect(toggle.checked).toBe(false);
  await click(start!);
  await act(async () => resolve({ ...reply, local_stress_sources: sources }));
  expect(container.textContent).not.toContain("MIT");
  expect(suggest.mock.calls[1][3]).toEqual({ selection: range, choices: [] });
});

it.each([{ rev: 5 }, { pid: "another" }, { block_id: "other" }])("drops consent on snapshot change %o", async change => {
  const { container, suggest, request, digest, render, rerender } = await open();
  let resolve!: (value: unknown) => void;
  suggest.mockReturnValueOnce(new Promise(done => { resolve = done; }));
  await click(container.querySelector<HTMLInputElement>("input[type=checkbox]")!);
  const next = { ...target, ...change };
  request.mockResolvedValueOnce({ ...next, digest, writable: true, entries: [], stale: [] });
  await rerender(render(next));
  await act(async () => resolve({ ...reply, local_stress_sources: sources }));
  await vi.waitFor(() => expect(container.querySelector<HTMLInputElement>("input[type=checkbox]")?.checked).toBe(false));
  expect(container.textContent).not.toContain("MIT");
  expect(suggest).toHaveBeenCalledTimes(1);
});

it("discards local choices and a pending dictionary response on opt-out", async () => {
  const { container, start, suggest, request } = await open();
  expect(suggest).not.toHaveBeenCalled();
  await click(start!);
  const toggle = container.querySelector<HTMLInputElement>("input[type=checkbox]")!;
  expect(toggle).not.toBeNull();
  expect(toggle.checked).toBe(false);
  await click(container.querySelector<HTMLInputElement>("input[type=radio]")!);
  let resolve!: (value: unknown) => void;
  suggest.mockReturnValueOnce(new Promise(done => { resolve = done; }));
  await click(toggle);
  expect(suggest.mock.calls[1]).toEqual(["book", "b", 4, { selection: range, choices: [], include_local_stress_hints: true }]);
  await click(toggle);
  expect(suggest.mock.calls[2]).toEqual(suggest.mock.calls[0]);
  await act(async () => resolve({ ...reply, local_stress_sources: sources }));
  expect(container.textContent).not.toContain("MIT");
  expect(container.querySelector("input:checked")).toBeNull();
  expect(request).toHaveBeenCalledTimes(1);
});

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
