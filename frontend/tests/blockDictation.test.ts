import { act, createElement as h, createRef } from "react";
import { afterEach, expect, it, vi } from "vitest";
import BlockDictation, { DictateButton } from "../src/components/speech/BlockDictation";
import Combobox from "../src/components/Combobox";
import * as person from "../src/lib/person";
import { block, project } from "./support/factories";
import type { SpeechProject } from "../src/lib/speech";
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
  const original = block("a", "Я\r\n\u{1f600} cat здесь");
  const writer = project([original]);
  const history = { undo: [] as SpeechProject[], redo: [project([original])] };
  const edit = vi.fn((change: (snapshot: SpeechProject) => SpeechProject) => {
    history.undo.push(structuredClone(writer));
    history.redo.length = 0;
    change(writer);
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
  const render = (current = original, visible = true, pid = "p") =>
    h(BlockDictation, { key: pid, pid, blocks: [current], flushStrict, edit, locate, isCurrent },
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
  expect(ui.result().value).toBe("only words");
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
    expect(document.activeElement).toBe(ui.button("cancel"));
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
  expect(document.activeElement).toBe(ui.button("cancel"));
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
