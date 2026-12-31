import { act, createElement, type ComponentProps } from "react";
import { describe, expect, it, onTestFinished, vi } from "vitest";
import BlockRow, { type BlockActions } from "../src/components/speech/BlockRow";
import { insertBlock } from "../src/lib/blockEdits";
import type { Block } from "../src/lib/speech";
import { block, project, settings, take } from "./support/factories";
import { mount } from "./support/mounted";

// BlockDictation imports voices. Do not bootstrap i18n or PUT settings in a row test.
vi.mock("../src/lib/i18n", () => ({
  default: { language: "en", t: (key: string) => key },
  DUB_LANGS: [{ code: "ru", name: "Русский" }],
}));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock("../src/lib/api", () => ({ api: {}, BASE: "" }));
vi.mock("../src/lib/engines", () => ({ useEngines: () => [] }));
vi.mock("../src/components/speech/PrepareView", () => ({ default: () => null }));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/components/speech/EngineSelect", () => ({ default: () => null }));

function actions(): BlockActions {
  return {
    setText: vi.fn(), setExpression: vi.fn(), patch: vi.fn(), split: vi.fn(), mergeNext: vi.fn(), insertAfter: vi.fn(),
    move: vi.fn(), remove: vi.fn(), synth: vi.fn(), cancel: vi.fn(), play: vi.fn(), ab: vi.fn(),
    playFrom: vi.fn(), select: vi.fn(), stress: vi.fn(), pick: vi.fn(), panel: vi.fn(),
    focus: vi.fn(), release: vi.fn(), ownRef: vi.fn<BlockActions["ownRef"]>(), compare: vi.fn(), fragment: vi.fn(), menu: vi.fn(),
  };
}

function row(value: Block, a: BlockActions, options: Partial<ComponentProps<typeof BlockRow>>) {
  return createElement(BlockRow, {
    key: value.id, pid: "p", block: value, index: 0, a, simple: true, open: false, side: null,
    engine: "higgs", projectEngine: "higgs", projectLang: "ru", speakerEngine: null, voice: null,
    selected: false, selecting: false, stressing: false, doubts: [], state: "pending", rendering: false,
    playing: false, playingTake: null, inheritedParams: settings().params, variants: null, tint: "blue",
    ...options,
  });
}

const addSelector = 'button[aria-label="speech.insertAfter"]';
const speakerSelector = 'input[aria-label="speech.speaker"]';

describe("speaker and insertion in the block row", () => {
  it.each([true, false])("offers both controls without opening settings (simple: %s)", async (simple) => {
    const a = actions();
    const submit = vi.fn();
    const { container } = await mount(createElement("form", { onSubmit: submit },
      row(block("a", "one", [take(1)]), a, { simple, state: "ready" })));
    expect(container.querySelector('[aria-label="speech.blockPanel"]')!.getAttribute("aria-expanded")).toBe("false");
    const speaker = container.querySelector<HTMLInputElement>(speakerSelector)!;
    expect(speaker.closest("label")!.textContent).toBe("speech.speaker");
    expect(speaker.tabIndex).toBe(0);
    await act(async () => speaker.focus());
    expect(document.activeElement).toBe(speaker);
    expect(container.querySelectorAll(addSelector)).toHaveLength(1);
    const add = container.querySelector<HTMLButtonElement>(addSelector)!;
    expect(add.type).toBe("button");
    expect(add.tabIndex).toBe(0);
    expect(add.textContent).toBe("speech.insertAfter");
    await act(async () => add.focus());
    expect(document.activeElement).toBe(add);
    expect(document.body.querySelector('[role="tooltip"]')!.textContent).toBe("speech.insertAfter");
    await act(async () => {
      add.querySelector("svg")!.dispatchEvent(new MouseEvent("click", { bubbles: true, cancelable: true }));
    });
    expect(a.insertAfter).toHaveBeenCalledTimes(1);
    expect(a.select).not.toHaveBeenCalled();
    expect(a.play).not.toHaveBeenCalled();
    expect(a.panel).not.toHaveBeenCalled();
    expect(submit).not.toHaveBeenCalled();
  });

  it("keeps the focused action through a panel move, then offers it only in the side panel", async () => {
    const side = document.body.appendChild(document.createElement("aside"));
    onTestFinished(() => side.remove());
    const a = actions();
    const value = block("a", "one", [], { direction: "Quietly" });
    const { container, rerender } = await mount(row(value, a, { side }));
    const add = container.querySelector<HTMLButtonElement>(addSelector)!;
    await act(async () => add.focus());
    expect(a.focus).toHaveBeenCalledTimes(1);
    await rerender(row(value, a, { open: true, side }));
    expect(document.activeElement).toBe(add);
    expect(side.querySelector(addSelector)).toBeNull();
    await act(async () => add.click());
    expect(a.insertAfter).toHaveBeenCalledTimes(1);
    const direction = side.querySelector<HTMLInputElement>('input[placeholder="speech.directionHint"]')!;
    expect(direction.closest("label")!.textContent).toContain("speech.direction");
    expect(direction.value).toBe("Quietly");
    await act(async () => direction.focus());
    expect(a.release).not.toHaveBeenCalled();
    expect(container.querySelector(addSelector)).toBeNull();
    await act(async () => side.querySelector<HTMLButtonElement>(addSelector)!.click());
    expect(a.insertAfter).toHaveBeenCalledTimes(2);
    expect(a.select).not.toHaveBeenCalled();
    await rerender(row(value, a, { open: true }));
    expect(container.querySelectorAll(addSelector)).toHaveLength(1);
    expect(side.querySelector(addSelector)).toBeNull();
  });

  it("offers the entire role list without clearing the current role and assigns a keyboard-selected role", async () => {
    const a = actions();
    const { container } = await mount(row(block("a", "text", [], { speaker: "Narrator" }), a,
      { speakers: ["Narrator", "Anna", "Boris"] }));
    const input = container.querySelector<HTMLInputElement>(speakerSelector)!;
    const select = container.querySelector<HTMLSelectElement>('select[aria-label="castActions.chooseRole"]')!;
    expect(input.value).toBe("Narrator");
    expect(Array.from(select.options, option => option.value)).toEqual([""]);
    await act(async () => select.focus());
    expect(Array.from(select.options, option => option.value)).toEqual(["", "Narrator", "Anna", "Boris"]);
    expect(document.activeElement).toBe(select);
    await act(async () => { select.value = "Boris"; select.dispatchEvent(new Event("change", { bubbles: true })); });
    expect(a.patch).toHaveBeenCalledExactlyOnceWith({ speaker: "Boris" });
    expect(input.value).toBe("Narrator"); // The controlled parent owns the edit.
  });

  it("edits just the speaker on each inserted line, reusing or extending the shared suggestions", async () => {
    const first = block("a", "one", [take(1)], {
      speaker: "", direction: "Quietly", voice: "Solo", review: "approved",
      own_ref: { file: "clip.wav", text: "one", whole: true },
    });
    const book = project([first], { cast: { Лия: "Solo" } });
    const lines = book.chapters[0].blocks;
    const patch = vi.fn((line: Block, change: Partial<Block>) => Object.assign(line, change));
    const insert = vi.fn((id: string) => insertBlock(book, id, "below", `new-${lines.length}`));
    const editor = () => createElement("div", null,
      createElement("datalist", { id: "speech-speakers" },
        [...new Set(lines.map(line => line.speaker).filter(Boolean))].map(name =>
          createElement("option", { key: name, value: name }))),
      lines.map((line, index) => row(line, {
        ...actions(), patch: change => patch(line, change), insertAfter: () => insert(line.id),
      }, { index, simple: false })));
    const { container, rerender } = await mount(editor());
    async function assign(id: string, name: string) {
      const input = container.querySelector<HTMLInputElement>(`#block-${id} ${speakerSelector}`)!;
      expect(input.hasAttribute("list")).toBe(false);
      await act(async () => {
        input.focus();
        Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, name);
        input.dispatchEvent(new Event("input", { bubbles: true }));
      });
      await rerender(editor());
      expect(input.value).toBe(name);
      expect(patch).toHaveBeenLastCalledWith(expect.objectContaining({ id }), { speaker: name });
    }
    async function addAfterFirst() {
      await act(async () => container.querySelector<HTMLButtonElement>(`#block-a ${addSelector}`)!.click());
      await rerender(editor());
    }
    await assign("a", "Рассказчик");
    await addAfterFirst();
    await assign("new-1", "Лия");
    await addAfterFirst();
    await assign("new-2", "高橋");
    expect(insert).toHaveBeenCalledTimes(2);
    expect(lines.map(line => [line.id, line.speaker])).toEqual([
      ["a", "Рассказчик"], ["new-2", "高橋"], ["new-1", "Лия"],
    ]);
    expect(container.querySelectorAll("#speech-speakers")).toHaveLength(1);
    const known = container.querySelector<HTMLOptionElement>('#speech-speakers option[value="Лия"]')!;
    const neighbours = structuredClone(lines.slice(1));
    await assign("a", known.value);
    await assign("a", "Новая роль");
    expect(patch).toHaveBeenCalledTimes(5);
    expect(lines[0]).toEqual({ ...first, speaker: "Новая роль" });
    expect(lines.slice(1)).toEqual(neighbours);
    expect(book.cast).toEqual({ Лия: "Solo" });
  });
});
