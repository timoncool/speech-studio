import { act } from "react";
import { expect, it, vi } from "vitest";
import StyleEditor from "../src/components/performance/StyleEditor";
import { ActingContext } from "../src/lib/performance/editor";
import type { StyleRequest } from "../src/lib/performance/roleStyles";
import translations from "../src/locales/additions/styleAxes.json";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: { language: "ru" }, DUB_LANGS: [] }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({
  i18n: { language: "ru" },
  t: (key: string) => key.startsWith("styleAxes.")
    ? translations.ru.styleAxes[key.slice(10) as keyof typeof translations.ru.styleAxes] : key,
}) }));
vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);

async function setup() {
  const features = Object.fromEntries(Object.entries({ contrast_db: 4, span_st: 2, final_st_per_s: -1.5 })
    .map(([key, low]) => [key, { low, high: low, confidence: 1, origin: "proposed" as const, observations: ["private"] }]));
  const request = vi.fn(async ({ action }: StyleRequest): Promise<unknown> => {
    if (action === "list") return {
      rev: 2, undo_operation: null, roles: [{ character_id: "a", default: null, moods: { internal_id: "s@2" } }],
      styles: [{ style_rev: "s@2", name: "Soft", axes: Object.keys(features), sample_lang: "ru" }],
    };
    if (!("preview" in action)) throw Error("unexpected write");
    return { rev: 2, proposal: action.preview, plan_id: "p", losses: ["span_st"], diagnostics: {}, frozen: [],
      scope: { changed: ["one"], skipped: ["two"], protected: ["three"], constraints: [], reasons: {}, languages: {}, sources: {} } };
  });
  const style = { request, refresh: vi.fn(), current: () => true, styles: [{
    id: "s", rev: 2, name: "Soft", purpose: "style" as const, analyzerVersion: "1", sampleLang: "ru", features,
  }] };
  const target = { character_id: "a", target: { mood: { mood_id: "internal_id", name: "Спокойно" } } };
  const { container } = await mount(<ActingContext.Provider value={{ pid: "book", revision: 2, scopes: new Map(), style }}>
    <StyleEditor target={target} onClose={vi.fn()} />
  </ActingContext.Provider>);
  const preview = container.querySelector("button")!;
  const inputs = () => container.querySelectorAll<HTMLInputElement>('[inputmode="decimal"]');
  return { container, request, preview, inputs, features, target };
}

async function typeValue(input: HTMLInputElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

it("labels available axes and edits a private copy without rounding or coercing missing values", async () => {
  const { container, request, preview, inputs, features, target } = await setup();
  expect(container.textContent).toContain("Спокойно");
  const selects = container.querySelectorAll("select");
  for (const select of [selects[1], selects[0]]) {
    await act(async () => {
      select.selectedIndex = 1;
      select.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(container.textContent).not.toMatch(/internal_id|contrast_db|span_st|final_st_per_s|private/);
    for (const label of ["дБ", "полутоны", "полутоны в секунду", "минус — понижается", "s@2"]) {
      expect(container.textContent).toContain(label);
    }
  }
  const [dynamics, range, ending] = inputs();
  expect(ending.value).toBe("-1,5");
  for (const field of [dynamics, range, ending]) {
    for (const value of ["", "-", "1,2.3", "1e999", ...(field === ending ? [] : ["-2"])]) {
      await typeValue(field, value);
      expect(field.value).toBe(value);
      expect(field.getAttribute("aria-invalid")).toBe("true");
      expect(container.querySelector('[role="alert"]')).not.toBeNull();
      expect(preview.disabled).toBe(true);
    }
    await typeValue(field, field === ending ? "-0,125" : "1.2345678901234567");
  }
  expect(request).toHaveBeenCalledOnce();
  await act(async () => preview.click());
  expect(request.mock.calls[1][0].action).toEqual({ preview: { ...target, style_rev: "s@2",
    change: { copy: { name: "Soft", axes: { contrast_db: 1.2345678901234567, span_st: 1.2345678901234567, final_st_per_s: -0.125 } } } } });
  expect(features.final_st_per_s.low).toBe(-1.5);
  expect(container.textContent).not.toContain("span_st");
});

it("invalidates both confirmations and ignores late previews even for incomplete input", async () => {
  const { container, request, preview, inputs } = await setup();
  await act(async () => preview.click());
  const boxes = () => container.querySelectorAll<HTMLInputElement>('[type="checkbox"]');
  await act(async () => { boxes()[0].click(); boxes()[1].click(); });
  expect(container.querySelectorAll("button")[1].disabled).toBe(false);
  await typeValue(inputs()[2], "-");
  expect(boxes()).toHaveLength(0);
  await typeValue(inputs()[2], "-2");
  const late = Promise.withResolvers<unknown>();
  request.mockReturnValueOnce(late.promise);
  await act(async () => preview.click());
  await typeValue(inputs()[2], "");
  await act(async () => late.resolve(await request.mock.results[1].value));
  expect(boxes()).toHaveLength(0);
  expect(preview.disabled).toBe(true);
});
