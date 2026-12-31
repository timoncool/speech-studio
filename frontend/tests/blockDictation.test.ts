import { act, createElement as h, createRef } from "react";
import { afterEach, expect, it, vi } from "vitest";
import BlockDictation, { DictateButton } from "../src/components/speech/BlockDictation";
import Combobox from "../src/components/Combobox";
import * as person from "../src/lib/person";
import { block, project } from "./support/factories";
import type { SpeechProject } from "../src/lib/speech";
import { OPEN_SETTINGS_EVENT } from "../src/lib/settingsNav";
import { ApiError } from "../src/lib/api";
import { tinyAsrPackFailure } from "../src/lib/blockDictation";
import packLanguages from "../src/lib/tinyAsrPackLanguages.json";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key } }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

const reply = (body: unknown) => new Response(JSON.stringify(body), { headers: { "Content-Type": "application/json" } });

function deferredResponse() {
  let resolve!: (value: Response) => void;
  const promise = new Promise<Response>(done => { resolve = done; });
  return { promise, resolve };
}

async function editor(start = 5, end = 8) {
  vi.useFakeTimers();
  const area = createRef<HTMLTextAreaElement>();
  const panel = createRef<HTMLDivElement>();
  const editorBack = createRef<HTMLButtonElement>();
  const original = block("a", "Я\r\n\u{1f600} cat здесь");
  const writer = project([original]);
  const history = { undo: [] as SpeechProject[], redo: [project([original])] };
  const listeners = new Set<() => void>();
  const subscribe = (listener: () => void) => {
    listeners.add(listener);
    return () => { listeners.delete(listener); };
  };
  const undo = vi.fn(() => {
    history.redo.push(structuredClone(writer));
    Object.assign(writer.chapters[0].blocks[0], history.undo.pop()!.chapters[0].blocks[0]);
    listeners.forEach(listener => listener());
  });
  const edit = vi.fn((change: (snapshot: SpeechProject) => SpeechProject) => {
    history.undo.push(structuredClone(writer));
    history.redo.length = 0;
    change(writer);
    listeners.forEach(listener => listener());
    if (area.current) area.current.value = writer.chapters[0].blocks[0].text.replace(/\r\n/g, "\n");
  });
  const isCurrent = vi.fn(() => true);
  const locate = (snapshot: SpeechProject, id: string): [number, number] | null => {
    const index = snapshot.chapters[0].blocks.findIndex(item => item.id === id);
    return index < 0 ? null : [0, index];
  };
  const flushStrict = vi.fn(async (): Promise<void> => {});
  const calls: Record<string, unknown>[] = [];
  const network = vi.fn(async (url: string, init: RequestInit) => {
    if (!url.endsWith("/record/dictation") || init.method !== "POST") throw new Error(url);
    const body = JSON.parse(String(init.body));
    calls.push(body);
    switch (body.op) {
      case "start": return reply({ session: "token" });
      case "draft": return reply({ text: "мой co", final: false });
      case "finish": return reply({ text: "мой codec", final: true });
      case "cancel": return reply({ ok: true });
      default: throw new Error(body.op);
    }
  });
  vi.stubGlobal("fetch", network);
  const render = (current = writer.chapters[0].blocks[0], visible = true, pid = "p", selected = ["a"]) =>
    h(BlockDictation, { key: pid, pid, blocks: [current, block("b", "other")], selected, flushStrict, edit, locate, isCurrent,
      undo, canUndo: true, subscribe, editorBack },
      h("button", { ref: editorBack, id: "back" }),
      visible && h("li", null,
        h("textarea", { ref: area, defaultValue: current.text }),
        h(DictateButton, { pid, block: current, area, panel })),
      h("div", { ref: panel, tabIndex: 0 },
        h(Combobox, { value: "one", label: "voice", noResults: "empty", onChange: vi.fn(),
          options: [{ value: "one", label: "One" }] })),
      h("button", { id: "other" }));
  const view = await mount(render());
  const { container } = view;
  const input = area.current!;
  input.value = "Я\n\u{1f600} cat здесь";
  input.focus();
  input.setSelectionRange(start, end);
  await act(async () => container.querySelector<HTMLButtonElement>("li button")!.click());
  const button = (name: string) => Array.from(container.querySelectorAll("dialog button"))
    .find(item => item.textContent === "idea15." + name) as HTMLButtonElement;
  const click = (name: string) => act(async () => button(name).click());
  const choose = async () => {
    const language = container.querySelector("select")!;
    await act(async () => {
      language.value = "ru";
      language.dispatchEvent(new Event("change", { bubbles: true }));
    });
  };
  const begin = async () => {
    await choose();
    vi.spyOn(person, "byPerson").mockReturnValue(true);
    await click("start");
  };
  const result = () => container.querySelector<HTMLTextAreaElement>("dialog textarea")!;
  const tick = () => act(async () => { await vi.advanceTimersByTimeAsync(1500); });
  return { ...view, original, input, panel, render, calls, network, writer, edit, history, isCurrent, flushStrict, button, click, choose, begin, result, tick };
}

it("requires explicit language and rejects synthetic ui_click even with a selected language", async () => {
  const ui = await editor();
  expect(ui.button("start").disabled).toBe(true);
  expect(ui.button("start").hasAttribute("data-person-only")).toBe(true);
  await ui.choose();
  await ui.click("start");
  expect(ui.network).not.toHaveBeenCalled();
});

it("keeps exact TinyASR languages and only catalog package IDs", () => {
  for (const [unit, codes] of Object.entries(packLanguages)) {
    for (const language of codes) {
      const packages = [unit, language, unit, "tinyasr-unknown", "https://example.org", "../" + unit, "constructor"];
      expect(tinyAsrPackFailure(new ApiError("dictation_tinyasr_pack", "", { language, packages })))
        .toEqual({ language, packages: [unit] });
    }
  }
});

it.each(["fr ", " ru", "zh-hant", "ar-Unknown", "ru/../../x", "tinyasr-zh", "https://example.org"])(
  "rejects invalid TinyASR language %s", language => {
    expect(tinyAsrPackFailure(new ApiError("dictation_tinyasr_pack", "", { language }))?.language).toBe("");
  });

it("shows TinyASR package choices and links to language settings without applying a draft", async () => {
  const ui = await editor();
  ui.network.mockResolvedValueOnce(new Response(JSON.stringify({ error: "dictation_tinyasr_pack", args: { language: "ru",
    packages: ["tinyasr-en-ru-uk", "tinyasr-en-ru-uk"] } }), { status: 409 }));
  await ui.begin();
  const alert = ui.container.querySelector('[role="alert"]')!;
  expect(alert.textContent).toContain("dictationTinyAsr.choose");
  expect(alert.textContent).toContain("ru");
  expect(alert.textContent).toContain("tinyasr-en-ru-uk");
  expect(ui.input.value).toBe("Я\n\u{1f600} cat здесь");
  expect(ui.edit).not.toHaveBeenCalled();
  expect(ui.network).toHaveBeenCalledTimes(1);
  expect(JSON.parse(String(ui.network.mock.calls[0][1].body))).toEqual({ op: "start", lang: "ru", names: [] });
  const opened = vi.fn();
  window.addEventListener(OPEN_SETTINGS_EVENT, opened, { once: true });
  await act(async () => ui.container.querySelector<HTMLButtonElement>('[role="alert"] button')!.click());
  expect((opened.mock.calls[0][0] as CustomEvent<string>).detail).toBe("models:tinyasr/ru");
});

it.each([[5, 8, "Я\r\n\u{1f600} мой codec здесь"], [5, 5, "Я\r\n\u{1f600} мой codeccat здесь"]] as const)(
  "applies only the confirmed scalar range %i..%i, preserving literal line endings", async (from, to, expected) => {
    const ui = await editor(from, to);
    await ui.begin();
    await ui.tick();
    expect(ui.result().value).toBe("мой co");
    expect(ui.result().hasAttribute("data-mcp-secret")).toBe(true);
    await act(async () => ui.panel.current!.focus());
    expect(ui.calls).toEqual([{ op: "start", lang: "ru", names: [] }, { op: "draft", session: "token" }]);
    await ui.click("finish");
    expect(ui.result().value).toBe("мой codec");
    expect(ui.result().readOnly).toBe(false);
    expect(ui.result().hasAttribute("data-mcp-secret")).toBe(true);
    expect(ui.edit).not.toHaveBeenCalled();
    await ui.click("apply");
    expect(ui.edit).toHaveBeenCalledTimes(1);
    expect(ui.writer.chapters[0].blocks[0].text).toBe(expected);
    expect(ui.flushStrict).toHaveBeenCalledTimes(2);
    const [before, after] = ui.flushStrict.mock.invocationCallOrder;
    expect(ui.edit.mock.invocationCallOrder[0]).toBeGreaterThan(before);
    expect(ui.edit.mock.invocationCallOrder[0]).toBeLessThan(after);
    expect(ui.network).toHaveBeenCalledTimes(3);
    expect(document.activeElement).toBe(ui.input);
  });

it("rejects an offset inside a surrogate before recording", async () => {
  const ui = await editor(3, 3);
  expect(ui.container.querySelector('[role="alert"]')).toBeTruthy();
  expect(ui.network).not.toHaveBeenCalled();
});

it("ignores a draft arriving after the final syllable", async () => {
  const ui = await editor();
  await ui.begin();
  const late = deferredResponse();
  ui.network.mockReturnValueOnce(late.promise);
  await ui.tick();
  await ui.click("finish");
  await act(async () => late.resolve(reply({ text: "мой co", final: false })));
  expect(ui.result().value).toBe("мой codec");
});

it("finishes before the server's idle lease expires during a stalled draft", async () => {
  const ui = await editor();
  await ui.begin();
  const slow = deferredResponse();
  ui.network.mockReturnValueOnce(slow.promise);
  await ui.tick();
  await act(async () => { await vi.advanceTimersByTimeAsync(13500); });
  expect(ui.network).toHaveBeenCalledTimes(3);
  expect(ui.calls.at(-1)).toEqual({ op: "finish", session: "token" });
  await act(async () => slow.resolve(reply({ text: "partial", final: false })));
  expect(ui.result().value).toBe("мой codec");
  expect(ui.edit).not.toHaveBeenCalled();
});

it("renews promptly after a slow draft and clears the old idle deadline", async () => {
  const ui = await editor();
  await ui.begin();
  const slow = deferredResponse();
  ui.network.mockReturnValueOnce(slow.promise);
  await ui.tick();
  await act(async () => { await vi.advanceTimersByTimeAsync(11000); });
  await act(async () => slow.resolve(reply({ text: "partial", final: false })));
  await act(async () => { await vi.advanceTimersByTimeAsync(1100); });
  expect(ui.calls.map(call => call.op)).toEqual(["start", "draft"]);
  await ui.click("finish");
  expect(ui.calls.at(-1)?.op).toBe("finish");
});

it("keeps undo and redo intact when confirming the original words", async () => {
  const ui = await editor();
  await ui.begin();
  ui.network.mockResolvedValueOnce(reply({ text: "cat", final: true }));
  await ui.click("finish");
  expect(ui.result().value).toBe("cat");
  await ui.click("apply");
  expect(ui.container.querySelector("dialog")).toBeNull();
  expect(ui.flushStrict).not.toHaveBeenCalled();
  expect(ui.edit).not.toHaveBeenCalled();
  expect(ui.history.undo).toHaveLength(0);
  expect(ui.history.redo).toHaveLength(1);
  expect(ui.writer.chapters[0].blocks[0].text).toBe(ui.original.text);
});

it("checks the writer's merged text even before React renders it", async () => {
  const ui = await editor();
  await ui.begin();
  await ui.click("finish");
  const target = ui.writer.chapters[0].blocks[0];
  ui.flushStrict.mockImplementationOnce(async () => {
    target.text = "external edit";
    ui.isCurrent.mockReturnValue(false);
  });
  await ui.click("apply");
  expect(target.text).toBe("external edit");
  expect(ui.edit).not.toHaveBeenCalled();
  expect(ui.history.undo).toHaveLength(0);
  expect(ui.history.redo).toHaveLength(1);
  expect(ui.flushStrict).toHaveBeenCalledTimes(1);
  expect(ui.result().value).toBe("мой codec");
  expect(ui.button("apply").disabled).toBe(true);
});

it("keeps recording when the same panel's portaled voice option is picked", async () => {
  const ui = await editor();
  await ui.begin();
  const combo = ui.panel.current!.querySelector<HTMLInputElement>('[role="combobox"]')!;
  await act(async () => combo.focus());
  const option = document.body.querySelector<HTMLElement>('[role="option"]')!;
  expect(ui.panel.current!.contains(option)).toBe(false);
  await act(async () => {
    option.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true }));
    option.click();
  });
  expect(ui.calls.map(call => call.op)).toEqual(["start"]);
  await ui.click("finish");
  expect(ui.button("apply").disabled).toBe(false);
});

it.each([false, true])("distinguishes the committed replacement from external changes during save: external=%s", async external => {
  const ui = await editor();
  await ui.begin();
  await ui.click("finish");
  let saved!: () => void;
  const saving = new Promise<void>(resolve => { saved = resolve; });
  ui.flushStrict.mockResolvedValueOnce(undefined).mockReturnValueOnce(saving);
  await act(async () => ui.button("apply").focus());
  await ui.click("apply");
  expect(document.activeElement).toBe(ui.result());
  expect(ui.result().readOnly).toBe(true);
  const replacement = ui.writer.chapters[0].blocks[0];
  await ui.rerender(ui.render(replacement));
  await act(async () => {
    ui.input.value = replacement.text.replace(/\r\n/g, "\n");
    ui.input.setSelectionRange(ui.input.value.length, ui.input.value.length);
    ui.input.dispatchEvent(new Event("selectionchange"));
  });
  expect(ui.container.querySelector('[role="alert"]')).toBeNull();
  if (external) {
    await ui.rerender(ui.render({ ...replacement, text: "external" }));
    expect(ui.container.querySelector('[role="alert"]')?.textContent).toBe("idea15.changed");
  }
  await act(async () => saved());
  if (external) {
    expect(document.activeElement).not.toBe(ui.input);
    expect(ui.result().value).toBe("мой codec");
    expect(ui.button("apply").disabled).toBe(true);
  }
  else expect(document.activeElement).toBe(ui.input);
});

it("retries the failed final save without editing twice or adding history", async () => {
  const ui = await editor();
  await ui.begin();
  await ui.click("finish");
  ui.flushStrict.mockResolvedValueOnce(undefined).mockRejectedValueOnce(new Error("offline"));
  await ui.click("apply");
  expect(ui.container.textContent).toContain("offline");
  expect(ui.result().value).toBe("мой codec");
  expect(ui.button("retrySave").disabled).toBe(false);
  await ui.click("retrySave");
  expect(ui.flushStrict).toHaveBeenCalledTimes(3);
  expect(ui.edit).toHaveBeenCalledTimes(1);
  expect(ui.history.undo).toHaveLength(1);
  expect(ui.container.querySelector("dialog")).toBeNull();
});

it("replaces the unsaved correction rather than inserting a revised phrase twice", async () => {
  const ui = await editor();
  await ui.begin();
  await ui.click("finish");
  ui.flushStrict.mockResolvedValueOnce(undefined).mockRejectedValueOnce(new Error("offline"));
  await ui.click("apply");
  const writes: string[] = [];
  ui.flushStrict.mockImplementation(async () => { writes.push(ui.writer.chapters[0].blocks[0].text); });
  await act(async () => {
    const field = ui.result();
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(field, "revised");
    field.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await ui.click("apply");
  expect(ui.writer.chapters[0].blocks[0].text).toBe(ui.original.text.replace("cat", "revised"));
  expect(writes).toEqual([ui.original.text.replace("cat", "revised")]);
  expect(ui.history.undo).toHaveLength(1);
  expect(ui.history.undo[0].chapters[0].blocks[0].text).toBe(ui.original.text);
  expect(ui.container.querySelector("dialog")).toBeNull();
});

it("does not undo a newer writer edit when revising a failed correction", async () => {
  const ui = await editor();
  await ui.begin();
  await ui.click("finish");
  ui.flushStrict.mockResolvedValueOnce(undefined).mockRejectedValueOnce(new Error("offline"));
  await ui.click("apply");
  ui.edit(snapshot => {
    snapshot.name = "new title";
    return snapshot;
  });
  await act(async () => {
    const field = ui.result();
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(field, "revised");
    field.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await ui.click("apply");
  expect(ui.result().value).toBe("revised");
  expect(ui.button("apply").disabled).toBe(true);
  expect(ui.writer.name).toBe("new title");
  expect(ui.history.undo).toHaveLength(2);
  expect(ui.flushStrict).toHaveBeenCalledTimes(2);
});

it.each(["virtualized", "changed"])("protects Delete when focused Apply is disabled: %s", async reason => {
  const ui = await editor();
  await ui.begin();
  await ui.click("finish");
  await act(async () => ui.button("apply").focus());
  expect(document.activeElement).toBe(ui.button("apply"));
  await ui.rerender(reason === "virtualized" ? ui.render(ui.original, false) :
    ui.render({ ...ui.original, text: "changed" }));
  expect(ui.button("apply").disabled).toBe(true);
  expect(document.activeElement).toBe(ui.result());
  const shortcut = vi.fn();
  window.addEventListener("keydown", shortcut);
  try {
    document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "Delete", bubbles: true }));
    expect(shortcut).not.toHaveBeenCalled();
  } finally {
    window.removeEventListener("keydown", shortcut);
  }
});

it("retains the dictated result when undo restores the source during the final save", async () => {
  const ui = await editor();
  await ui.begin();
  await ui.click("finish");
  const saving = deferredResponse();
  ui.flushStrict.mockResolvedValueOnce(undefined).mockReturnValueOnce(saving.promise.then(() => undefined));
  await ui.click("apply");
  expect(ui.flushStrict).toHaveBeenCalledTimes(2);
  ui.input.value = ui.original.text.replace(/\r\n/g, "\n");
  ui.input.setSelectionRange(5, 8);
  await ui.rerender(ui.render(ui.original));
  await act(async () => saving.resolve(reply({})));
  expect(ui.result().value).toBe("мой codec");
  expect(ui.container.querySelector('[role="alert"]')?.textContent).toBe("idea15.changed");
  expect(ui.edit).toHaveBeenCalledTimes(1);
});

it("does not return focus to the abandoned row when closing a retained proposal", async () => {
  const ui = await editor();
  await ui.begin();
  await act(async () => ui.container.querySelector<HTMLButtonElement>("#other")!.focus());
  const close = ui.container.querySelector<HTMLButtonElement>("dialog button:last-child")!;
  await act(async () => {
    close.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true }));
    close.focus();
    close.click();
  });
  expect(ui.container.querySelector("dialog")).toBeNull();
  expect(document.activeElement).not.toBe(ui.input);
  expect(document.activeElement).toBe(ui.container.querySelector("#back"));
});

it.each(["cancel", "apply"])("keeps Delete inside the dialog while %s is pending", async operation => {
  const ui = await editor();
  await ui.begin();
  const late = deferredResponse();
  if (operation === "apply") {
    await ui.click("finish");
    ui.flushStrict.mockReturnValueOnce(late.promise.then(() => undefined));
  } else ui.network.mockReturnValueOnce(late.promise);
  await act(async () => ui.button(operation).focus());
  await ui.click(operation);
  expect(document.activeElement).toBe(ui.result());
  const shortcut = vi.fn();
  window.addEventListener("keydown", shortcut);
  try {
    document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "Delete", bubbles: true }));
    expect(shortcut).not.toHaveBeenCalled();
  } finally {
    window.removeEventListener("keydown", shortcut);
    await act(async () => late.resolve(reply({ ok: true })));
  }
});

it("does not return focus to the old row after a slow save", async () => {
  const ui = await editor();
  await ui.begin();
  await ui.click("finish");
  let saved!: () => void;
  const saving = new Promise<void>(resolve => { saved = resolve; });
  ui.flushStrict.mockResolvedValueOnce(undefined).mockReturnValueOnce(saving);
  await ui.click("apply");
  expect(ui.flushStrict).toHaveBeenCalledTimes(2);
  const other = ui.container.querySelector<HTMLButtonElement>("#other")!;
  await act(async () => other.focus());
  await act(async () => saved());
  expect(document.activeElement).toBe(other);
  expect(ui.container.querySelector("dialog")).toBeNull();
});

it("leaves Escape to the new control during finish and retained review", async () => {
  const ui = await editor();
  await ui.begin();
  const late = deferredResponse();
  ui.network.mockReturnValueOnce(late.promise);
  const other = ui.container.querySelector<HTMLButtonElement>("#other")!;
  const handler = vi.fn();
  other.addEventListener("keydown", handler);
  await act(async () => other.focus());
  const escape = () => act(async () => {
    other.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  });
  await escape();
  expect(ui.network).toHaveBeenCalledTimes(2);
  await act(async () => late.resolve(reply({ text: "retained", final: true })));
  await escape();
  expect(handler).toHaveBeenCalledTimes(2);
  expect(ui.result().value).toBe("retained");
  await act(async () => ui.result().focus());
  await act(async () => {
    ui.result().dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  });
  expect(ui.container.querySelector("dialog")).toBeNull();
});

it.each(["error", "empty", "empty first"])("retains an outstanding draft on blur when finish returns %s", async outcome => {
  const ui = await editor();
  await ui.begin();
  const draft = deferredResponse();
  const finish = deferredResponse();
  ui.network.mockReturnValueOnce(draft.promise).mockReturnValueOnce(finish.promise);
  await ui.tick();
  await act(async () => { window.dispatchEvent(new Event("blur")); });
  const deliver = () => act(async () => draft.resolve(reply({ text: "only words", final: false })));
  if (outcome !== "empty first") await deliver();
  await act(async () => finish.resolve(outcome === "error"
    ? new Response(JSON.stringify({ error: "dictation_asr" }), { status: 503 })
    : reply({ text: "", final: true })));
  if (outcome === "empty first") await deliver();
  expect(ui.result().value).toBe(outcome === "empty first" ? "" : "only words");
  await ui.tick();
  expect(ui.network).toHaveBeenCalledTimes(outcome === "error" ? 4 : 3);
  expect(ui.edit).not.toHaveBeenCalled();
});

it("discards outstanding drafts after explicit cancellation", async () => {
  const ui = await editor();
  await ui.begin();
  const draft = deferredResponse();
  ui.network.mockReturnValueOnce(draft.promise);
  await ui.tick();
  await ui.click("cancel");
  await act(async () => draft.resolve(reply({ text: "discard", final: false })));
  expect(ui.result().value).toBe("");
});

it("does not replace a draft recognition failure when cleanup finds the session closed", async () => {
  const ui = await editor();
  await ui.begin();
  ui.network.mockResolvedValueOnce(new Response(JSON.stringify({ error: "dictation_asr" }), { status: 503 }))
    .mockResolvedValueOnce(new Response(JSON.stringify({ error: "dictation_session" }), { status: 409 }));
  await ui.tick();
  expect(ui.network.mock.calls[2][1].body).toContain("cancel");
  expect(ui.container.querySelector('[role="alert"]')?.textContent).toBe("idea15.dictation_asr");
});

it("isolates editor shortcuts on the language selector and recording buttons", async () => {
  const ui = await editor();
  const shortcut = vi.fn();
  window.addEventListener("keydown", shortcut);
  try {
    const pressDelete = () => document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "Delete", bubbles: true }));
    expect(document.activeElement).toBe(ui.container.querySelector("select"));
    pressDelete();
    await ui.begin();
    expect(document.activeElement).toBe(ui.button("finish"));
    await act(async () => ui.button("cancel").focus());
    pressDelete();
    expect(shortcut).not.toHaveBeenCalled();
  } finally {
    window.removeEventListener("keydown", shortcut);
    await ui.unmount();
  }
  expect(ui.calls.at(-1)).toEqual({ op: "cancel", session: "token" });
});

it.each(["blur", "switch", "virtualize", "edit"])("keeps late final for manual review after %s", async reason => {
  const ui = await editor();
  await ui.begin();
  await ui.tick();
  const late = deferredResponse();
  ui.network.mockReturnValueOnce(late.promise);
  await ui.click("finish");
  if (reason === "virtualize") await ui.rerender(ui.render(ui.original, false));
  if (reason === "edit") await ui.rerender(ui.render({ ...ui.original, text: "новый" }));
  if (reason === "switch") await act(async () => ui.container.querySelector<HTMLButtonElement>("#other")!.focus());
  if (reason === "blur") await act(async () => {
    window.dispatchEvent(new Event("blur"));
    window.dispatchEvent(new Event("focus"));
  });
  await act(async () => late.resolve(reply({ text: "мой codec", final: true })));
  expect(ui.result().value).toBe("мой codec");
  expect(ui.button("apply").disabled).toBe(true);
  expect(ui.edit).not.toHaveBeenCalled();
});

it("keeps a retained proposal below the editor's z-50 and z-60 dialogs", async () => {
  const ui = await editor();
  await ui.begin();
  await act(async () => ui.container.querySelector<HTMLButtonElement>("#other")!.focus());
  const dialog = ui.container.querySelector("dialog")!;
  expect(dialog.classList.contains("z-40")).toBe(true);
  expect(ui.result().value).toBe("мой codec");
});

it.each(["finishing", "review"])("keeps Escape active without refocusing after virtualization during %s", async phase => {
  const ui = await editor();
  await ui.begin();
  const control = ui.button("cancel");
  await act(async () => control.focus());
  expect(document.activeElement).toBe(control);
  const late = deferredResponse();
  ui.network.mockReturnValueOnce(late.promise);
  await ui.rerender(ui.render(ui.original, false));
  await ui.tick();
  expect(ui.input.isConnected).toBe(false);
  if (phase === "review") await act(async () => late.resolve(reply({ text: "retained", final: true })));
  expect(document.activeElement).toBe(control);
  await act(async () => {
    control.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  });
  if (phase === "finishing") {
    expect(ui.calls.at(-1)).toEqual({ op: "cancel", session: "token" });
    await act(async () => late.resolve(reply({ text: "late", final: true })));
    expect(ui.container.querySelector('[role="status"]')?.textContent).toBe("idea15.cancelled");
  } else {
    expect(ui.container.querySelector("dialog")).toBeNull();
  }
  expect(ui.edit).not.toHaveBeenCalled();
});

it("keeps Escape active after refocusing a virtualized proposal through later mutations", async () => {
  const ui = await editor();
  await ui.begin();
  const late = deferredResponse();
  ui.network.mockReturnValueOnce(late.promise);
  await ui.rerender(ui.render(ui.original, false));
  await ui.tick();
  await act(async () => ui.result().focus());
  await act(async () => late.resolve(reply({ text: "retained", final: true })));
  await act(async () => {
    ui.container.querySelector("#other")!.append(document.createElement("span"));
    await vi.advanceTimersByTimeAsync(10);
  });
  expect(document.activeElement).toBe(ui.result());
  expect(ui.result().value).toBe("retained");
  await act(async () => {
    ui.result().dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  });
  expect(ui.container.querySelector("dialog")).toBeNull();
  expect(document.activeElement).toBe(ui.container.querySelector("#back"));
});

it("protects Delete and restores Escape on window return after Finish loses focus", async () => {
  const ui = await editor();
  await ui.begin();
  expect(document.activeElement).toBe(ui.button("finish"));
  await act(async () => { window.dispatchEvent(new Event("blur")); });
  expect(ui.calls.map(call => call.op)).toEqual(["start", "finish"]);
  await act(async () => { window.dispatchEvent(new Event("focus")); });
  expect(document.activeElement).toBe(ui.result());
  expect(ui.button("apply").disabled).toBe(true);
  const shortcut = vi.fn();
  window.addEventListener("keydown", shortcut);
  try {
    document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "Delete", bubbles: true }));
    expect(shortcut).not.toHaveBeenCalled();
    await act(async () => {
      document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    expect(ui.container.querySelector("dialog")).toBeNull();
    expect(document.activeElement).not.toBe(ui.input);
    expect(document.activeElement).toBe(ui.container.querySelector("#back"));
  } finally {
    window.removeEventListener("keydown", shortcut);
  }
});

it("stops on focus loss and retains the last draft when finish fails", async () => {
  const ui = await editor();
  await ui.begin();
  await ui.tick();
  ui.network.mockRejectedValueOnce(new Error("offline"));
  await act(async () => { window.dispatchEvent(new Event("blur")); });
  expect(ui.network.mock.calls[2][1].body).toContain("finish");
  expect(ui.calls.at(-1)).toEqual({ op: "cancel", session: "token" });
  expect(ui.container.textContent).toContain("offline");
  expect(ui.result().value).toBe("мой co");
  expect(ui.edit).not.toHaveBeenCalled();
});

it.each([[0, 2, "select"], [4, 4, "selectionchange"]] as const)(
  "invalidates confirmation after changing the original range to %i..%i", async (start, end, event) => {
    const ui = await editor();
    await ui.begin();
    await ui.click("finish");
    await act(async () => {
      ui.input.focus();
      ui.input.setSelectionRange(start, end);
      ui.input.dispatchEvent(new Event(event));
    });
    expect(ui.button("apply").disabled).toBe(true);
    await act(async () => ui.input.setSelectionRange(5, 8));
    await ui.click("apply");
    expect(ui.edit).not.toHaveBeenCalled();
    expect(ui.result().value).toBe("мой codec");
  });

it("keeps Escape active after a programmatic selection change in the source", async () => {
  const ui = await editor();
  await ui.begin();
  await ui.click("finish");
  expect(document.activeElement).toBe(ui.result());
  await act(async () => {
    ui.input.setSelectionRange(0, 0);
    ui.input.dispatchEvent(new Event("selectionchange"));
  });
  expect(ui.button("apply").disabled).toBe(true);
  expect(document.activeElement).toBe(ui.result());
  await act(async () => {
    ui.result().dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  });
  expect(ui.container.querySelector("dialog")).toBeNull();
  expect(ui.edit).not.toHaveBeenCalled();
});

it("focuses Finish before Cancel in the forward tab order", async () => {
  const ui = await editor();
  await ui.begin();
  const finish = ui.button("finish");
  expect(document.activeElement).toBe(finish);
  expect(finish.nextElementSibling).toBe(ui.button("cancel"));
  await ui.click("finish");
  expect(ui.button("apply").disabled).toBe(false);
});

it("finishes recording when the source caret moves", async () => {
  const ui = await editor(5, 5);
  await ui.begin();
  await act(async () => {
    ui.input.setSelectionRange(0, 0);
    ui.input.dispatchEvent(new Event("selectionchange"));
  });
  expect(ui.calls.map(call => call.op)).toEqual(["start", "finish"]);
  expect(ui.button("apply").disabled).toBe(true);
});

it.each([true, false])("waits for cancel acknowledgement before allowing dismissal, ok=%s", async ok => {
  const ui = await editor();
  await ui.begin();
  await ui.tick();
  const late = deferredResponse();
  ui.network.mockReturnValueOnce(late.promise);
  await ui.click("cancel");
  const status = ui.container.querySelector('[role="status"]')!;
  expect(status.textContent).toBe("idea15.cancelling");
  expect(ui.container.querySelector<HTMLButtonElement>("dialog button")!.disabled).toBe(true);
  await act(async () => {
    document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  });
  expect(ui.result().readOnly).toBe(true);
  expect(ui.network).toHaveBeenCalledTimes(3);
  await act(async () => late.resolve(ok ? reply({ ok }) :
    new Response(JSON.stringify({ error: "record_failed" }), { status: 500 })));
  expect(status.textContent).toBe(ok ? "idea15.cancelled" : "idea15.failed");
  if (!ok) expect(ui.container.querySelector('[role="alert"]')?.textContent).toBe("idea15.record_failed");
  expect(ui.result().value).toBe("мой co");
  expect(ui.container.querySelector<HTMLButtonElement>("dialog button")!.disabled).toBe(false);
});

it.each(["recording", "finishing"])("restores an editable draft after pagehide during %s", async phase => {
  const ui = await editor();
  await ui.begin();
  await ui.tick();
  const late = deferredResponse();
  if (phase === "finishing") {
    ui.network.mockReturnValueOnce(late.promise);
    await ui.click("finish");
  }
  await act(async () => { window.dispatchEvent(new Event("pagehide")); });
  await act(async () => {
    window.dispatchEvent(new Event("pageshow"));
    late.resolve(reply({ text: "late", final: true }));
  });
  expect(ui.calls.filter(call => call.op === "cancel")).toEqual([{ op: "cancel", session: "token" }]);
  expect(ui.container.querySelector('[role="status"]')?.textContent).toBe("idea15.cancelled");
  expect(ui.result().readOnly).toBe(false);
  expect(ui.result().value).toBe("мой co");
  expect(ui.edit).not.toHaveBeenCalled();
});

it("stops on an editor selection switch without DOM focus movement, even after switching back", async () => {
  const ui = await editor();
  await ui.begin();
  await ui.rerender(ui.render(ui.original, true, "p", ["a"]));
  expect(ui.calls.map(call => call.op)).toEqual(["start"]);
  await act(async () => ui.button("cancel").focus());
  const focused = document.activeElement;
  await ui.rerender(ui.render(ui.original, true, "p", ["b"]));
  expect(document.activeElement).toBe(focused);
  expect(ui.input.isConnected).toBe(true);
  expect(ui.calls.map(call => call.op)).toEqual(["start", "finish"]);
  await ui.rerender(ui.render());
  expect(ui.result().value).toBe("мой codec");
  expect(ui.button("apply").disabled).toBe(true);
  await ui.click("apply");
  expect(ui.edit).not.toHaveBeenCalled();
});

it("unlocks the retained draft on cancel timeout and ignores a late acknowledgement", async () => {
  const ui = await editor();
  await ui.begin();
  await ui.tick();
  const late = deferredResponse();
  ui.network.mockReturnValueOnce(late.promise);
  await ui.click("cancel");
  expect(ui.result().readOnly).toBe(true);
  await act(async () => { await vi.advanceTimersByTimeAsync(16000); });
  expect(ui.network.mock.calls[2][1].signal?.aborted).toBe(true);
  expect(ui.result().readOnly).toBe(false);
  expect(ui.result().value).toBe("мой co");
  await act(async () => late.resolve(reply({ ok: true })));
  expect(ui.container.querySelector('[role="alert"]')?.textContent).toBe("idea15.cancel_timeout");
  await act(async () => ui.container.querySelector<HTMLButtonElement>("dialog button")!.click());
  expect(ui.container.querySelector("dialog")).toBeNull();
  expect(ui.container.querySelector("li button")).not.toBeNull();
  expect(ui.network).toHaveBeenCalledTimes(3);
});

it("still cancels a delayed start after the cancellation deadline", async () => {
  const ui = await editor();
  const late = deferredResponse();
  ui.network.mockReturnValueOnce(late.promise);
  await ui.begin();
  await ui.click("cancel");
  await act(async () => { await vi.advanceTimersByTimeAsync(16000); });
  expect(ui.container.querySelector('[role="alert"]')?.textContent).toBe("idea15.cancel_timeout");
  await ui.unmount();
  await act(async () => late.resolve(reply({ session: "late" })));
  expect(ui.calls).toEqual([{ op: "cancel", session: "late" }]);
  expect(ui.network.mock.calls[1][1].signal?.aborted).toBe(false);
});

it("cancels only once, keeping the draft until dismissal", async () => {
  const ui = await editor();
  await ui.begin();
  await ui.tick();
  await ui.click("cancel");
  expect(ui.result().value).toBe("мой co");
  await ui.unmount();
  expect(ui.calls.map(call => call.op)).toEqual(["start", "draft", "cancel"]);
  expect(ui.edit).not.toHaveBeenCalled();
});

it("handles Escape at window capture even after the start button disappears", async () => {
  const ui = await editor();
  await ui.begin();
  expect(document.activeElement).toBe(ui.button("finish"));
  await act(async () => {
    document.body.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  });
  expect(ui.calls.map(call => call.op)).toEqual(["start", "cancel"]);
  expect(document.activeElement).toBe(ui.result());
});

it("can abandon a stalled finish without losing the draft to a late response", async () => {
  const ui = await editor();
  await ui.begin();
  await ui.tick();
  const late = deferredResponse();
  ui.network.mockReturnValueOnce(late.promise);
  await ui.click("finish");
  await ui.click("cancel");
  expect(ui.network.mock.calls[2][1].signal?.aborted).toBe(true);
  await act(async () => late.resolve(reply({ text: "late", final: true })));
  expect(ui.result().value).toBe("мой co");
  await ui.unmount();
  expect(ui.calls.map(call => call.op)).toEqual(["start", "draft", "cancel"]);
});

it("keeps the proposal if the preceding edit cannot be saved", async () => {
  const ui = await editor();
  await ui.begin();
  await ui.click("finish");
  ui.flushStrict.mockRejectedValueOnce(new Error("conflict"));
  await ui.click("apply");
  expect(ui.result().value).toBe("мой codec");
  expect(ui.container.textContent).toContain("conflict");
  expect(ui.edit).not.toHaveBeenCalled();
});

it.each(["invalid_dictation", "dictation_asr", "dictation_session", "record_busy", "record_failed", "mic_only_person"])(
  "translates %s instead of rendering the server code", async code => {
    const ui = await editor();
    ui.network.mockResolvedValueOnce(new Response(JSON.stringify({ error: code }), { status: 400 }));
    await ui.begin();
    expect(ui.container.querySelector('[role="alert"]')?.textContent).toBe("idea15." + code);
  });

it("cancels a pending start once on project change without transferring the proposal", async () => {
  const ui = await editor();
  const late = deferredResponse();
  ui.network.mockReturnValueOnce(late.promise);
  await ui.begin();
  await ui.rerender(ui.render(ui.original, true, "other"));
  await act(async () => late.resolve(reply({ session: "late" })));
  expect(ui.calls).toEqual([{ op: "cancel", session: "late" }]);
  expect(ui.container.querySelector("dialog")).toBeNull();
});

it("displays server segments while recording, revises the tail, then lets the person edit and apply once", async () => {
  const ui = await editor();
  ui.network.mockResolvedValueOnce(reply({ session: "token", stream: true }))
    .mockResolvedValueOnce(reply({ text: "грало радість", committed: "грало ", open: "раді", tail: "сть", final: false }))
    .mockResolvedValueOnce(reply({ text: "грало радіо", committed: "грало ", open: "радіо", tail: "", final: false }))
    .mockResolvedValueOnce(reply({ text: "грало радіо", final: true }));
  await ui.begin();
  await act(async () => { await vi.advanceTimersByTimeAsync(180); });
  let preview = document.querySelector<HTMLElement>('[aria-label="dictationPreview.label"]')!;
  expect(preview.textContent).toBe("грало радість");
  expect(preview.children[1].textContent).toBe("раді");
  expect(preview.children[2].textContent).toBe("сть");
  expect(ui.writer.chapters[0].blocks[0].text).toBe(ui.original.text);
  await act(async () => { await vi.advanceTimersByTimeAsync(180); });
  preview = document.querySelector<HTMLElement>('[aria-label="dictationPreview.label"]')!;
  expect(preview.textContent).toBe("грало радіо");
  await ui.click("finish");
  expect(document.querySelector('[aria-label="dictationPreview.label"]')).toBeNull();
  expect(ui.result().readOnly).toBe(false);
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(ui.result(), "грало радіо!");
    ui.result().dispatchEvent(new Event("input", { bubbles: true }));
  });
  await ui.click("apply");
  expect(ui.edit).toHaveBeenCalledTimes(1);
  expect(ui.writer.chapters[0].blocks[0].text).toContain("грало радіо!");
});
