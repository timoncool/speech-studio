// @vitest-environment happy-dom
import { act, useRef, useState } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ExpressionLibrary from "../src/components/speech/ExpressionLibrary";
import { expressions } from "../src/lib/expressionLibrary";
import type { EngineCaps } from "../src/lib/speech";
import { mount } from "./support/mounted";

vi.mock("../src/lib/api", () => ({}));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

const storageKey = "speech.expressionFavorites";
const drama: EngineCaps = {
  id: "drama3", name: "Drama", tag_format: "[{value}]", sentence_tags: [], glued_tags: [],
  tags: [["emotion", ["fear"]], ["scope", ["whisper"]]],
  languages: [], params: [], seed_modes: [], direction: false, direction_presets_only: false,
  clone: "", continuation: false, streaming: false, deterministic_seed: false, max_chars: 1000,
  reads: { stress: false, yo: false, phonemes: false, accent: false },
  presets: [], needs_voice: false, ref_text_required: false, ref_max_secs: null, unavailable: null,
};
const higgs: EngineCaps = {
  ...drama, id: "higgs", name: "Higgs", tag_format: "<|{category}:{value}|>",
  tags: [["emotion", ["fear"]]], sentence_tags: ["emotion"],
};
const [fear, whisper] = expressions(drama);
const other = expressions(higgs)[0].key;

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("localStorage", window.localStorage);
  localStorage.removeItem(storageKey);
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function Row({ caps = drama, locked = false }: { caps?: EngineCaps; locked?: boolean }) {
  const area = useRef<HTMLTextAreaElement>(null);
  const [value, setValue] = useState("Say hello");
  return <section>
    <textarea ref={area} value={value} readOnly />
    <ExpressionLibrary caps={caps} area={area} value={value} commit={setValue} locked={locked} />
  </section>;
}

function panel(row: HTMLElement) {
  row.querySelector("details")!.open = true;
  return {
    star: () => row.querySelector<HTMLButtonElement>("button[aria-pressed]")!,
    filter: row.querySelector<HTMLInputElement>("input[type=checkbox]")!,
    search: row.querySelector<HTMLInputElement>("input[type=search]")!,
    input: row.querySelector("textarea")!,
    alert: () => row.querySelector('[role="alert"]')?.textContent,
    wrap: () => Array.from(row.querySelectorAll("button")).find(button => button.textContent === "expression.wrap"),
  };
}

async function click(element: HTMLElement) {
  await act(() => element.click());
}

async function search(input: HTMLInputElement, query: string) {
  await act(() => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, query);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

it("shares changes across rows and preserves other engines on reopening", async () => {
  localStorage.setItem(storageKey, JSON.stringify([other]));
  const rows = await mount(<><Row /><Row /></>);
  const [first, second] = Array.from(rows.container.querySelectorAll("section"), panel);
  await click(second.filter);
  expect(second.star()).toBeNull();
  await click(first.star());
  expect(second.star().getAttribute("aria-pressed")).toBe("true");
  await click(second.filter);
  await search(second.search, "whisper");
  await click(second.star());
  expect(localStorage.getItem(storageKey)).toBe(JSON.stringify([other, fear.key, whisper.key]));
  await click(first.star());
  await rows.unmount();
  const reopened = await mount(<Row />);
  const row = panel(reopened.container);
  await click(row.filter);
  expect(row.wrap()).toBeDefined();
  expect(localStorage.getItem(storageKey)).toBe(JSON.stringify([other, whisper.key]));
});

it.each(["{", "null", "{}", '"fear"', JSON.stringify([fear.key, 5])])(
  "rejects invalid favourites %s without overwriting them", async raw => {
    localStorage.setItem(storageKey, raw);
    const { container } = await mount(<Row />);
    const row = panel(container);
    expect(row.alert()).toBe("prefs.loadFailed");
    expect(row.star().getAttribute("aria-pressed")).toBe("false");
    await click(row.star());
    await click(row.filter);
    expect(row.star().getAttribute("aria-pressed")).toBe("true");
    expect(localStorage.getItem(storageKey)).toBe(raw);
  },
);

it.each(["getItem", "setItem"] as const)("keeps local stars and editing available when %s throws", async method => {
  const raw = JSON.stringify([other]);
  localStorage.setItem(storageKey, raw);
  const failure = vi.spyOn(localStorage, method).mockImplementation(() => { throw new Error(method); });
  const { container } = await mount(<><Row /><Row /></>);
  const [first, second] = Array.from(container.querySelectorAll("section"), panel);
  await search(first.search, "whisper");
  await click(first.star());
  await click(second.filter);
  expect(second.alert()).toBe(method === "getItem" ? "prefs.loadFailed" : "prefs.saveFailed");
  expect(second.star().getAttribute("aria-pressed")).toBe("true");
  second.input.setSelectionRange(4, 9);
  await click(second.wrap()!);
  expect(second.input.value).toBe("Say <whisper>hello</whisper>");
  expect(second.input.value.slice(second.input.selectionStart, second.input.selectionEnd)).toBe("hello");
  failure.mockRestore();
  expect(localStorage.getItem(storageKey)).toBe(raw);
});

it("restricts search and selection edits to compatible unlocked rows", async () => {
  const { container } = await mount(<><Row caps={higgs} /><Row locked /></>);
  const [unsupported, locked] = Array.from(container.querySelectorAll("section"), panel);
  await search(unsupported.search, "whisper");
  expect(unsupported.wrap()).toBeUndefined();
  expect(unsupported.star()).toBeNull();
  await search(locked.search, "whisper");
  locked.input.setSelectionRange(4, 9);
  expect(locked.wrap()!.disabled).toBe(true);
  await click(locked.wrap()!);
  expect(locked.input.value).toBe("Say hello");
});
