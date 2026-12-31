import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import BookImport from "../src/components/speech/BookImport";
import { speechApi, type BookPreview } from "../src/lib/speech";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key } }));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({
  i18n: { language: "en" },
  t: (key: string, values?: Record<string, unknown>) =>
    key === "book.summary" ? `${values?.n}/${values?.of}` : key,
}) }));

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.removeItem("speech.start.book.blockChars");
});

async function show(length: number) {
  const preview: BookPreview = {
    id: "sample", title: "Book", author: "", lang: "en", cover: false,
    names: [], removed: { notes: 0, links: 0 },
    chapters: Array.from({ length }, (_, i) => ({
      index: i + 1, title: "Chapter " + (i + 1), chars: 900, est_secs: 60, head: "Excerpt " + i, skip: null,
    })),
  };
  const read = vi.spyOn(speechApi, "bookChapter").mockImplementation(async (_, index) => ({
    title: String(index), text: "Full " + index,
  }));
  const submit = vi.spyOn(speechApi, "fromBook").mockResolvedValue({ project_id: "new" });
  const { container } = await mount(<BookImport preview={preview} onClose={vi.fn()} onCreated={vi.fn()} />);
  const create = [...container.querySelectorAll("button")].find(button => button.textContent === "book.create")!;
  return { container, read, submit, create };
}

async function click(element: HTMLElement) {
  await act(async () => { element.click(); });
}

function type(input: HTMLInputElement | HTMLTextAreaElement, value: string) {
  Object.getOwnPropertyDescriptor(Object.getPrototypeOf(input), "value")!.set!.call(input, value);
  act(() => { input.dispatchEvent(new Event("input", { bubbles: true })); });
}

it("previews a single chapter without a selection or fetch and sends only a valid manual block length", async () => {
  const { container, read, submit, create } = await show(1);
  expect(container.textContent).toContain("Excerpt 0");
  expect(create.disabled).toBe(false);
  expect(read).not.toHaveBeenCalled();
  await click([...container.querySelectorAll("button")].find(button => button.textContent === "book.editText")!);
  expect(read).toHaveBeenCalledOnce();
  expect(container.querySelector("textarea")!.value).toBe("Full 1");
  const manual = [...container.querySelectorAll("label")].find(label => label.textContent === "speech.blockTargetCustom")!;
  await click(manual.querySelector("input")!);
  const limit = container.querySelector<HTMLInputElement>('[aria-label="speech.blockTargetChars"]')!;
  expect(limit.value).toBe("400");
  type(limit, "0");
  expect(create.disabled).toBe(true);
  expect(container.querySelector('[role="alert"]')!.textContent).toBe("speech.blockTargetInvalid");
  type(limit, "720");
  await click(create);
  expect(submit.mock.calls[0][0]).toMatchObject({ block_chars: 720, chapters: [{ index: 1, text: "Full 1" }] });
});

it("keeps local edits across navigation and inclusion changes in a long contents list", async () => {
  const { container, read, submit, create } = await show(80);
  const list = container.querySelector("ol")!;
  const chapters = list.querySelectorAll<HTMLButtonElement>('button[aria-label="book.editText"]');
  const included = list.querySelectorAll<HTMLInputElement>('input[type="checkbox"]');
  const editor = () => container.querySelector("textarea")!;
  await click(included[79]);
  expect(read).not.toHaveBeenCalled();
  expect(container.textContent).toContain("79/80");
  await click(chapters[79]);
  expect(included[79].checked).toBe(false);
  expect(list.contains(editor())).toBe(false);
  expect(editor().value).toBe("Full 80");
  type(editor(), "Local edit");
  const title = container.querySelector<HTMLInputElement>('[aria-label="book.chapterTitle"]')!;
  type(title, "Renamed");
  await click(chapters[0]);
  expect(editor().value).toBe("Full 1");
  await click(included[79]);
  expect(container.textContent).toContain("80/80");
  expect(editor().value).toBe("Full 1");
  await click(chapters[79]);
  expect(editor().value).toBe("Local edit");
  expect(title.value).toBe("Renamed");
  expect(read).toHaveBeenCalledTimes(2);
  await click(included[0]);
  await click(create);
  const sent = submit.mock.calls[0][0].chapters;
  expect(sent).toHaveLength(79);
  expect(sent[0].index).toBe(2);
  expect(sent[78]).toEqual({ index: 80, title: "Renamed", text: "Local edit" });
});
