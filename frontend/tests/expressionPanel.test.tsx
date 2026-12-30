// @vitest-environment happy-dom
import { act, useRef, useState } from "react";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import ExpressionLibrary from "../src/components/speech/ExpressionLibrary";
import { expressions } from "../src/lib/expressionLibrary";
import type { EngineCaps } from "../src/lib/speech";
import { mount } from "./support/mounted";
import { createInstance } from "i18next";
import { I18nextProvider } from "react-i18next";
import { bundles, LANGS } from "../src/locales/additions";

vi.mock("../src/lib/api", () => ({}));
const i18n = createInstance();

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

beforeAll(async () => {
  await i18n.init({
    lng: "cimode", fallbackLng: false, interpolation: { escapeValue: false },
    resources: Object.fromEntries(LANGS.map(lang => [lang, { translation: bundles[lang] }])),
  });
});

beforeEach(async () => {
  await i18n.changeLanguage("cimode");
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
    <I18nextProvider i18n={i18n}>
      <ExpressionLibrary caps={caps} area={area} value={value} commit={setValue} locked={locked} />
    </I18nextProvider>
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

it.each(LANGS)("explains and finds sentence emotions in %s", async lang => {
  await i18n.changeLanguage(lang);
  const caps: EngineCaps = { ...higgs, tags: [["emotion", ["fear", "anger"]]] };
  const { container } = await mount(<Row caps={caps} />);
  const row = panel(container);
  const description = () => container.querySelector("strong")?.textContent;
  expect(description()).toBe(i18n.t("expressionMeaning.fear"));
  expect(container.textContent).toContain("<|emotion:fear|>" + i18n.t("expressionSample.fear"));
  await click(row.star());
  const anger = i18n.t("expressionMeaning.anger");
  expect(anger).not.toBe(description());
  await search(row.search, anger);
  expect(description()).toBe(anger);
  await search(row.search, i18n.t("tags.anger"));
  expect(description()).toBe(anger);
  await search(row.search, "");
  await click(row.filter);
  expect(description()).toBe(i18n.t("expressionMeaning.fear"));
  const insert = Array.from(container.querySelectorAll("button")).find(button =>
    button.textContent === i18n.t("expression.sentenceStart"));
  await click(insert!);
  expect(row.input.value).toBe("<|emotion:fear|>Say hello");
  expect(row.input.dataset.expressionUndo).toBe("true");
  expect(document.activeElement).toBe(row.input);
});

it("resets filters across engines without inventing effects for extensions or tagless voices", async () => {
  await i18n.changeLanguage("ru");
  const { container, rerender } = await mount(<Row caps={higgs} />);
  await search(panel(container).search, "дрожью");
  expect(container.textContent).toContain("Напряжённый голос");
  await rerender(<Row caps={{ ...drama, tags: [["scope", ["whisper"]]] }} />);
  expect(panel(container).search.value).toBe("");
  expect(container.textContent).toContain("<whisper>Кто там?</whisper>");
  expect(container.textContent).not.toContain("<|emotion:");
  await rerender(<Row caps={{ ...drama, tags: [["event", ["unknown"]]] }} />);
  expect(container.querySelector("strong")).toBeNull();
  expect(container.textContent).toContain("[unknown]");
  await rerender(<Row caps={{ ...drama, tags: [] }} />);
  expect(container.querySelector("select")).toBeNull();
  expect(container.textContent).toContain(i18n.t("tags.none", { engine: drama.name }));
});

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
