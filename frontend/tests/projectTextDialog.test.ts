import { act, createElement, useEffect, useState } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterAll, afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import ProjectTextDialog from "../src/components/speech/ProjectTextDialog";
import { ApiError } from "../src/lib/api";
import { emptyBlock } from "../src/lib/blockEdits";
import { speechApi, type SpeechProject } from "../src/lib/speech";
import { useSpeechProject } from "../src/lib/useSpeechProject";

const network = vi.hoisted(() => {
  const fail = vi.fn(() => { throw new Error("Unexpected project request"); });
  vi.stubGlobal("fetch", fail);
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  return fail;
});
vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key } }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock("../src/lib/speech", async (original) => {
  const speech = await original<typeof import("../src/lib/speech")>();
  return { ...speech, speechApi: { ...speech.speechApi, get: vi.fn(), put: vi.fn(), replaceText: vi.fn() } };
});

type Body = Parameters<typeof speechApi.replaceText>[1];
const onReplace = vi.fn<(body: Body) => Promise<void>>();
const onClose = vi.fn();
let root: Root;
let container: HTMLElement;
beforeEach(() => {
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  onReplace.mockReset().mockResolvedValue(undefined);
  onClose.mockReset();
});
afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  expect(network).not.toHaveBeenCalled();
  vi.clearAllMocks();
});
afterAll(() => vi.unstubAllGlobals());

const render = (blocked = false, key = "form") => act(async () => {
  root.render(createElement(ProjectTextDialog, { key, blocked, hasBlocks: true, onClose, onReplace }));
});
const draft = () => container.querySelector("textarea")!;
const name = () => container.querySelector<HTMLInputElement>('input[aria-label="speech.textReplaceName"]')!;
const mode = () => container.querySelector("select")!;
const button = (label: string, role = "dialog") => Array.from(
  container.querySelectorAll<HTMLButtonElement>('[role="' + role + '"] button'),
).find(node => node.textContent === label)!;
const click = (label: string, role?: string) => act(async () => button(label, role).click());
const submit = "speech.textReplaceDo";
const clear = "speech.clearProject";
async function accept(label = submit) {
  await click(label);
  await click(label, "alertdialog");
}
const type = (field: HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement, value: string) => act(async () => {
  Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), "value")!.set!.call(field, value);
  field.dispatchEvent(new Event(field instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
});
const pick = (...files: File[]) => act(async () => {
  const input = container.querySelector<HTMLInputElement>('input[type="file"]')!;
  Object.defineProperty(input, "files", { configurable: true, value: files });
  input.dispatchEvent(new Event("change", { bubbles: true }));
});
function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((done, fail) => { resolve = done; reject = fail; });
  return { promise, resolve, reject };
}

const voices = ["Аня", "Борис", "Вера", "Глеб", "Дина", "Ева", "Жан", "Зоя", "Ира"];
const lines = voices.map((speaker, i) => speaker + ":  <whisper>Да!</whisper> [pause " + (110 + i) + "ms]");
const pasted = "  # I\n" + lines.join("\n") + "\n   \n---\nКонец.  ";
const first = "  # I\r\n" + lines.join("\r\n") + "\r\n \t\r\n";
const second = "---\r  \rКонец.  ";

describe("text replacement confirmation", () => {
  it.each(["paragraphs", "lines", "blank"])("keeps the %s contract without an empty name or files", async split => {
    await render();
    expect(button(submit).disabled).toBe(true);
    await type(draft(), "  text \n \n  ");
    await type(name(), "  ");
    await type(mode(), split);
    await accept();
    expect(onReplace.mock.calls).toStrictEqual([[{ text: "  text \n \n  ", split }]]);
  });

  it("preserves pasted chapter markers, nine actors and whitespace across cancel and switching back from files", async () => {
    await render();
    await type(draft(), pasted);
    await type(mode(), "markers");
    await type(name(), "  Книга  ");
    await click(submit);
    await click("common.cancel", "alertdialog");
    await pick();
    expect(onReplace).not.toHaveBeenCalled();
    expect(onClose).not.toHaveBeenCalled();
    await pick(new File([first], "one.txt"));
    expect(Array.from(mode().options, option => option.value)).toEqual(["paragraphs", "blank", "lines"]);
    expect(mode().value).toBe("paragraphs");
    await type(mode(), "blank");
    await click("speech.way_text");
    expect(mode().value).toBe("markers");
    expect(draft().value).toBe(pasted);
    expect(name().value).toBe("  Книга  ");
    await accept();
    expect(onReplace.mock.calls).toStrictEqual([[{ text: pasted, split: "markers", name: "Книга" }]]);
  });

  it("only an explicit confirmed clear omits a selected book and the new name", async () => {
    await render();
    await type(name(), "New");
    await type(draft(), pasted);
    await type(mode(), "markers");
    await click(clear);
    await click("common.cancel", "alertdialog");
    expect(onReplace).not.toHaveBeenCalled();
    await pick(new File([first], "one.md"));
    await type(mode(), "lines");
    onReplace.mockRejectedValueOnce(new Error("save failure"));
    await accept(clear);
    expect(onReplace.mock.calls).toStrictEqual([[{ text: "", split: "lines" }]]);
    expect(container.textContent).toContain("one.md");
    expect(name().value).toBe("New");
    await click("speech.way_text");
    expect(draft().value).toBe(pasted);
    await accept(clear);
    expect(onReplace.mock.calls[1]).toStrictEqual([{ text: "", split: "paragraphs" }]);
  });

  it("reads both files before allowing confirmation, keeps their order and retains the entire draft on rejection", async () => {
    await render();
    await type(name(), "  Nine ");
    const slow = deferred<string>();
    const file = new File([], "one.txt");
    vi.spyOn(file, "text").mockReturnValue(slow.promise);
    await pick(file, new File([second], "two.md"));
    expect(button(submit).disabled).toBe(true);
    expect(button(clear).disabled).toBe(true);
    expect(onReplace).not.toHaveBeenCalled();
    await act(async () => slow.resolve(first));
    await type(mode(), "lines");
    const request = deferred<void>();
    onReplace.mockReturnValueOnce(request.promise);
    await click(submit);
    await act(async () => {
      const confirmButton = button(submit, "alertdialog");
      confirmButton.click();
      confirmButton.click();
    });
    const expected = { text: "", split: "lines", name: "Nine",
      files: [{ name: "one.txt", text: first }, { name: "two.md", text: second }] };
    expect(onReplace.mock.calls).toStrictEqual([[expected]]);
    expect(button("a11y.close").disabled).toBe(true);
    await act(async () => request.reject(new Error("refused")));
    expect(container.querySelector('[role="alert"]')?.textContent).toBe("refused");
    expect(name().value).toBe("  Nine ");
    expect(mode().value).toBe("lines");
    expect(onClose).not.toHaveBeenCalled();
    await accept();
    expect(onReplace.mock.calls).toStrictEqual([[expected], [expected]]);
  });

  it("never sends a partial batch after a failed read and retries the same selection", async () => {
    await render();
    const bad = new File([second], "second.md");
    vi.spyOn(bad, "text").mockRejectedValueOnce(new Error("read failure"));
    await pick(new File([first], "first.txt"), bad);
    expect(container.querySelector('[role="alert"]')?.textContent).toBe("read failure");
    expect(button(submit).disabled).toBe(true);
    expect(onReplace).not.toHaveBeenCalled();
    await click("url.retry");
    await accept();
    expect(onReplace.mock.calls).toStrictEqual([[{ text: "", split: "paragraphs",
      files: [{ name: "first.txt", text: first }, { name: "second.md", text: second }] }]]);
  });

  it.each(["empty.md", "book.epub", "book.pdf", "video.srt"])("rejects an empty or unsupported %s without clearing", async file => {
    await render();
    await pick(new File([first], "first.txt"), new File([file === "empty.md" ? " \r\n " : second], file));
    expect(button(submit).disabled).toBe(true);
    expect(container.querySelector('[role="alert"]')).not.toBeNull();
    expect(onReplace).not.toHaveBeenCalled();
  });

  it.each(["cancel", "empty", "reselect", "close"])("discards late reads after %s", async action => {
    await render();
    const pending = deferred<string>();
    const old = new File([], "old.txt");
    vi.spyOn(old, "text").mockReturnValue(pending.promise);
    await pick(old);
    if (action === "close") {
      await click("a11y.close");
      expect(onClose).toHaveBeenCalledOnce();
      await render(false, "new");
    } else if (action === "cancel") {
      await act(async () => {
        container.querySelector('input[type="file"]')!.dispatchEvent(new Event("cancel"));
      });
    } else if (action === "empty") {
      await pick();
    } else {
      await pick(new File([second], "new.md"));
    }
    await act(async () => pending.resolve(first));
    expect(container.textContent).not.toContain("old.txt");
    expect(onReplace).not.toHaveBeenCalled();
    if (action === "reselect") {
      await accept();
      expect(onReplace.mock.calls).toStrictEqual([[{ text: "", split: "paragraphs", files: [{ name: "new.md", text: second }] }]]);
    } else expect(button(submit).disabled).toBe(true);
  });

  it("cancels a stale confirmation while blocked, not the draft", async () => {
    await render();
    await type(draft(), pasted);
    await click(submit);
    await render(true);
    expect(container.querySelector("[inert]")).not.toBeNull();
    expect(container.querySelector('[role="alertdialog"]')).toBeNull();
    await render();
    expect(draft().value).toBe(pasted);
    expect(onReplace).not.toHaveBeenCalled();
  });
});

let editor: ReturnType<typeof useSpeechProject>;
function WriterDialog() {
  const [open, setOpen] = useState(true);
  const current = useSpeechProject("book");
  useEffect(() => { editor = current; });
  if (!open || !current.project) return null;
  return createElement(ProjectTextDialog, {
    blocked: !!current.conflict, hasBlocks: true, onClose,
    onReplace: async body => {
      await current.replace(() => speechApi.replaceText("book", body));
      setOpen(false);
    },
  });
}

describe("replacement through the editor writer", () => {
  beforeEach(async () => {
    const original: SpeechProject = {
      kind: "speech", version: 1, name: "Book", created: 1, cast: {}, dictionary: [],
      chapters: [{ id: "c", title: "I", blocks: [emptyBlock("old", "Narrator", "Before")] }],
      settings: {
        lang: "ru", engine: "higgs", voice: null, timeline: false, normalize_off: [], cloud_values: {},
        pause_same_ms: 300, pause_switch_ms: 600, loudness: "video", auto_stress: true, normalize: true,
        max_stretch: 1.2, lead_into_silence: true, room_tone: false, breaths: false, continuation: false,
        tidy_pauses: true, level_pieces: true, cloud_model: "", cloud_voice: "",
        qc: { asr_check: false, strictness: "normal", takes: 1, similarity: false },
        params: { temperature: 1, top_k: 50, top_p: 0.95, seed_mode: "random", seed: 42, max_tokens: 0, steps: 8, speed: 1 },
      },
    };
    vi.mocked(speechApi.get).mockResolvedValue(original);
    await act(async () => root.render(createElement(WriterDialog)));
    await type(draft(), pasted);
    await type(name(), "  New  ");
    await type(mode(), "markers");
  });

  it("waits for pending edits, refuses a failed save and closes only on an acknowledged replacement", async () => {
    await act(async () => editor.edit(p => ({ ...p, name: "draft" })));
    vi.mocked(speechApi.put).mockRejectedValueOnce(new ApiError("invalid_request", "save refused"))
      .mockImplementationOnce(async (_, p) => p);
    await accept();
    expect(speechApi.replaceText).not.toHaveBeenCalled();
    expect(container.querySelector('[role="alert"]')?.textContent).toBe("save refused");
    expect(draft().value).toBe(pasted);
    expect(name().value).toBe("  New  ");
    expect(mode().value).toBe("markers");
    const answer = deferred<SpeechProject>();
    vi.mocked(speechApi.replaceText).mockReturnValueOnce(answer.promise);
    await accept();
    expect(speechApi.replaceText).toHaveBeenCalledExactlyOnceWith("book", { text: pasted, split: "markers", name: "New" });
    expect(draft().value).toBe(pasted);
    const chapters = [
      { id: "first", title: "I", blocks: voices.map((speaker, index) => ({
        ...emptyBlock("b" + index, speaker, lines[index]), pause_ms: 110 + index,
      })) },
      { id: "second", title: "", blocks: [emptyBlock("last", "Narrator", "Конец.")] },
    ];
    await act(async () => answer.resolve({ ...editor.project!, name: "New", chapters }));
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    expect(editor.project?.chapters).toStrictEqual(chapters);
    expect(editor.canUndo).toBe(false);
  });

  it("does not repeat an ambiguous POST or lose the draft behind the conflict", async () => {
    vi.mocked(speechApi.replaceText).mockRejectedValueOnce(new Error("no acknowledgement"));
    await accept();
    expect(editor.conflict?.kind).toBe("unknownWrite");
    expect(container.querySelector("[inert]")).not.toBeNull();
    expect(draft().value).toBe(pasted);
    expect(name().value).toBe("  New  ");
    expect(mode().value).toBe("markers");
    expect(speechApi.replaceText).toHaveBeenCalledTimes(1);
    expect(onClose).not.toHaveBeenCalled();
  });
});
