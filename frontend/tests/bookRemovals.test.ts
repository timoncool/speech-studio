import { act, createElement } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import BookImport from "../src/components/speech/BookImport";
import { speechApi, type BookPreview, type BookRemoval } from "../src/lib/speech";
import { renderRemovals } from "../src/lib/bookRemovals";
import { mount } from "./support/mounted";

vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string, values?: Record<string, unknown>) => key === "book.removed" ? `${values?.notes}/${values?.links}` : key, i18n: { language: "en" } }) }));
vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key } }));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));

const clean = "Глава 1. 😀 E=mc² перевод";
const offset = Array.from("Глава 1. 😀 E=mc²").length;
const items: BookRemoval[] = [
  { id: "a", kind: "note", offset, order: 0, text: "[1]", before: "E=mc²", after: " перевод" },
  { id: "b", kind: "note", offset, order: 1, text: " Полезный перевод.", before: "E=mc²", after: " перевод" },
  { id: "c", kind: "link", offset, order: 2, text: " https://example.invalid", before: "E=mc²", after: " перевод" },
];
const preview = (id: string): BookPreview => ({
  id, title: "Book", author: "Author", lang: "en", cover: false,
  chapters: [0, 1].map(index => ({ index, title: `Chapter ${index}`, chars: 10, est_secs: 10, head: "head", skip: null })),
  removed: { notes: 2, links: 1 }, names: [{ name: "Anna", count: 3 }],
});

afterEach(() => { vi.restoreAllMocks(); vi.unstubAllGlobals(); });

function button(container: HTMLElement, text: string, at = 0) {
  const found = [...container.querySelectorAll("button")].filter(item => (item.getAttribute("aria-label") || item.textContent) === text);
  expect(found[at], text).toBeDefined();
  return found[at];
}
async function click(element: HTMLElement) { await act(async () => { element.click(); }); }

describe("book removals", () => {
  it("orders equal code-point offsets without duplicating restored text", () => {
    const expected = "Глава 1. 😀 E=mc²[1] Полезный перевод. перевод";
    expect(renderRemovals(clean, items, ["b", "a"])).toBe(expected);
    expect(renderRemovals(clean, items, [])).toBe(clean);
    expect(renderRemovals(clean, items, ["a", "b"])).toBe(expected);
    expect(() => renderRemovals(clean, [...items, items[0]], [])).toThrow();
  });

  it("keeps the visible chapter, dry run and apply in sync and confines choices to the chapter", async () => {
    const fetch = vi.fn(() => { throw new Error("Unexpected network request"); });
    vi.stubGlobal("fetch", fetch);
    const read = vi.spyOn(speechApi, "bookChapter").mockImplementation(async (_id, index) => ({ title: "Chapter", text: index ? "Other" : clean, removals: index ? [] : items }));
    const submit = vi.spyOn(speechApi, "fromBook").mockResolvedValue({ project_id: "p", stats: { kept: 2, added: 1, dropped: 0, dropped_voiced: 0 } });
    const created = vi.fn();
    const { container } = await mount(createElement(BookImport, { preview: preview("first"), into: "p", onClose: vi.fn(), onCreated: created }));
    await click(button(container, "idea04.details"));
    expect(read).toHaveBeenCalledOnce();
    expect(container.querySelector("a")).toBeNull();
    const checks = [...container.querySelectorAll<HTMLInputElement>('section input[type="checkbox"]')];
    await click(checks[0]);
    await click(checks[1]);
    await click(button(container, "book.editText"));
    const editor = container.querySelector<HTMLTextAreaElement>("textarea")!;
    const restored = "Глава 1. 😀 E=mc²[1] Полезный перевод. перевод";
    expect(editor.value).toBe(restored);
    expect(container.textContent).toContain("0/1");
    await click(button(container, "idea04.details", 1));
    expect(read).toHaveBeenCalledTimes(2);
    expect(container.textContent).toContain("idea04.empty");
    await click(button(container, "book.rebuild"));
    expect(submit).toHaveBeenCalledOnce();
    expect(submit.mock.calls[0][0]).toMatchObject({ id: "first", into: "p", dry_run: true, names: ["Anna"], chapters: [{ index: 0, text: restored }, { index: 1, text: "Other" }] });
    expect(container.textContent).toContain("book.rebuildCounts");
    await click(button(container, "idea04.details"));
    await click(button(container, "idea04.restoreType"));
    expect(container.textContent).not.toContain("book.rebuildCounts");
    await click(button(container, "idea04.removeType", 1));
    await click(button(container, "book.rebuild"));
    expect(submit).toHaveBeenCalledTimes(2);
    expect(submit.mock.calls[1][0].chapters).toEqual(submit.mock.calls[0][0].chapters);
    await click(button(container, "book.rebuildApply"));
    expect(submit).toHaveBeenCalledTimes(3);
    expect(submit.mock.calls[2][0]).toMatchObject({ dry_run: false, chapters: submit.mock.calls[0][0].chapters, names: ["Anna"] });
    expect(created).toHaveBeenCalledWith("p");
    expect(fetch).not.toHaveBeenCalled();
  });

  it("keeps edits and ignores a late answer from another book", async () => {
    let resolve!: (value: { title: string; text: string; removals: BookRemoval[] }) => void;
    const delayed = new Promise<{ title: string; text: string; removals: BookRemoval[] }>(done => { resolve = done; });
    const read = vi.spyOn(speechApi, "bookChapter").mockReturnValueOnce(delayed).mockResolvedValueOnce({ title: "new", text: clean, removals: items });
    const props = (id: string) => ({ preview: preview(id), onClose: vi.fn(), onCreated: vi.fn() });
    const view = await mount(createElement(BookImport, props("old")));
    await click(button(view.container, "idea04.details"));
    const signal = read.mock.calls[0][2]!;
    await view.rerender(createElement(BookImport, props("new")));
    expect(signal.aborted).toBe(true);
    await act(async () => { resolve({ title: "old", text: "stale", removals: items }); });
    await click(button(view.container, "idea04.details"));
    await click(button(view.container, "book.editText"));
    const editor = view.container.querySelector<HTMLTextAreaElement>("textarea")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(editor, `${clean}!`);
      editor.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(editor.value).toBe(`${clean}!`);
    expect(view.container.textContent).toContain("idea04.edited");
    expect(view.container.querySelector<HTMLInputElement>('section input')!.disabled).toBe(true);
    expect(view.container.textContent).not.toContain("stale");
  });
});
