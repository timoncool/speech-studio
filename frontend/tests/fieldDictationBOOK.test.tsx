import { act } from "react";
import { afterEach, expect, it, onTestFinished, vi } from "vitest";
import { mount } from "./support/mounted";
import * as person from "../src/lib/person";
import { speechApi, type BookPreview } from "../src/lib/speech";
import BookImport from "../src/components/speech/BookImport";
import ProjectsHome from "../src/components/speech/ProjectsHome";
import ProjectTextDialog from "../src/components/speech/ProjectTextDialog";
import PodcastWriter from "../src/components/speech/PodcastWriter";
import QuickSpeak from "../src/components/speech/QuickSpeak";

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key } }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "ru" } }) }));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/lib/engines", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/engines")>(),
  useEngines: () => ({}), subscribeEngines: () => () => {},
}));
vi.mock("../src/lib/api", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/api")>(),
  useSpeechChoice: () => ({ engine: "", load: vi.fn() }),
}));

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const click = (button: HTMLButtonElement) => act(async () => button.click());
const reply = (body: unknown) => new Response(JSON.stringify(body), {
  headers: { "Content-Type": "application/json" },
});

function microphone() {
  const supported = Object.getOwnPropertyDescriptor(document, "queryCommandSupported");
  const command = Object.getOwnPropertyDescriptor(document, "execCommand");
  const insert = vi.fn((name: string, _show: boolean, phrase: string) => {
    const input = document.activeElement;
    if (name !== "insertText" || !(input instanceof HTMLTextAreaElement)) return false;
    input.setRangeText(phrase, input.selectionStart, input.selectionEnd, "end");
    input.dispatchEvent(new Event("input", { bubbles: true }));
    return true;
  });
  Object.defineProperty(document, "queryCommandSupported", { configurable: true, value: (name: string) => name === "insertText" });
  Object.defineProperty(document, "execCommand", { configurable: true, value: insert });
  onTestFinished(() => {
    if (supported) Object.defineProperty(document, "queryCommandSupported", supported);
    else Reflect.deleteProperty(document, "queryCommandSupported");
    if (command) Object.defineProperty(document, "execCommand", command);
    else Reflect.deleteProperty(document, "execCommand");
  });
  vi.spyOn(person, "byPerson").mockReturnValue(true);
  const network = vi.fn(async (url: string, init: RequestInit) => {
    if (!url.endsWith("/record/dictation")) throw new Error(url);
    switch (JSON.parse(String(init.body)).op) {
      case "start": return reply({ session: "local" });
      case "finish": return reply({ text: "слово", final: true });
      case "cancel": return reply({ ok: true });
      default: throw new Error(String(init.body));
    }
  });
  vi.stubGlobal("fetch", network);
  return { network, insert };
}

it.each(["home", "replace", "quick", "podcast"])("edits %s without submitting or generating", async form => {
  const { network, insert } = microphone();
  const submit = vi.fn();
  vi.spyOn(speechApi, "list").mockResolvedValue({ projects: [] });
  const { container } = await mount(
    form === "home" ? <ProjectsHome onOpen={submit} /> :
    form === "replace" ? <ProjectTextDialog hasBlocks onClose={submit} onReplace={submit} /> :
    form === "quick" ? <QuickSpeak onClose={submit} onOpen={submit} /> :
    <PodcastWriter onClose={submit} onCreated={submit} />
  );
  const input = container.querySelector("textarea")!;
  const buttons = container.querySelectorAll<HTMLButtonElement>("button[data-person-only]");
  expect(buttons).toHaveLength(1);
  expect(buttons[0].getAttribute("aria-label")).toBe("fieldDictation.start");
  input.focus();
  await click(buttons[0]);
  expect(buttons[0].getAttribute("aria-label")).toBe("fieldDictation.finish");
  await click(buttons[0]);
  expect(input.value).toBe("слово");
  expect(insert).toHaveBeenCalledTimes(1);
  expect(document.activeElement).toBe(input);
  expect(network).toHaveBeenCalledTimes(2);
  expect(submit).not.toHaveBeenCalled();
});

it("cancels a late finish on chapter switch and submits only the intended chapter edit", async () => {
  const { network, insert } = microphone();
  const preview: BookPreview = {
    id: "book", title: "Book", author: "", lang: "ru", cover: false, names: [], removed: { notes: 0, links: 0 },
    chapters: [0, 1].map(index => ({ index, title: String(index), chars: 10, est_secs: 2, head: "", skip: null })),
  };
  const original = "A\r\n\u{1f600}old!";
  vi.spyOn(speechApi, "bookChapter").mockResolvedValue({ title: "", text: original });
  const create = vi.spyOn(speechApi, "fromBook").mockResolvedValue({ project_id: "p" });
  const { container } = await mount(<BookImport preview={preview} onClose={vi.fn()} onCreated={vi.fn()} />);
  const chapters = container.querySelectorAll<HTMLButtonElement>('button[aria-label="book.editText"]');
  const toggle = () => click(container.querySelector<HTMLButtonElement>('button[aria-label="fieldDictation.start"],button[aria-label="fieldDictation.finish"]')!);
  const area = () => container.querySelector("textarea")!;
  await click(chapters[0]);
  area().focus();
  await toggle();
  let finish!: (response: Response) => void;
  network.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await toggle();
  await click(chapters[1]);
  await act(async () => finish(reply({ text: "late", final: true })));
  expect(network.mock.calls.map(([, init]) => JSON.parse(String(init.body)).op)).toEqual(["start", "finish", "cancel"]);
  expect(area().value).toBe("A\n\u{1f600}old!");
  expect(insert).not.toHaveBeenCalled();
  area().focus();
  area().setSelectionRange(4, 7);
  await toggle();
  await toggle();
  expect(area().value).toBe("A\n\u{1f600}слово!");
  expect(insert).toHaveBeenCalledTimes(1);
  expect(create).not.toHaveBeenCalled();
  await click(Array.from(container.querySelectorAll("button")).find(button => button.textContent === "book.create")!);
  expect(create.mock.calls[0][0].chapters.map(chapter => chapter.text)).toEqual([original, original.replace("old", "слово")]);
});
