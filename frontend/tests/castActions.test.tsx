import { act, createElement, useState } from "react";
import { describe, expect, it, vi } from "vitest";
import CastActions from "../src/components/speech/CastActions";
import { addRole, cloneProject, projectSpeakers, renameRole } from "../src/lib/blockEdits";
import { block, project, settings, take } from "./support/factories";
import { mount } from "./support/mounted";
import type { SpeechProject } from "../src/lib/speech";

vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));
vi.mock("../src/lib/i18n", () => ({ default: { language: "en" } }));
vi.mock("../src/lib/api", () => ({ BASE: "", ApiError: class extends Error {} }));
vi.mock("../src/lib/engines", () => ({ isCloudEngine: () => false }));

function fixture() {
  return project([], {
    chapters: [
      { id: "one", title: "", blocks: [block("a", "one", [take(1)], { speaker: "Reader", active: 1, review: "approved" })] },
      { id: "two", title: "", blocks: [block("b", "two", [take(2)], { speaker: "Reader" }), block("c", "three", [], { speaker: "Other" })] },
    ],
    cast: { Reader: "voice", Other: "other" }, cast_engines: { Reader: "higgs" },
    cast_params: { Reader: settings().params }, cast_fx: { Reader: "phone" },
    characters: { Reader: { gender: "female" }, Other: {} },
    performance: { schema: 1, characters: [{ id: "r", speaker: "Reader", traits: [], moods: {}, locks: [], overrides: {}, calibrations: [] }] },
  });
}

describe("role changes", () => {
  it("moves every role map and profile across all chapters without changing recordings or the original snapshot", () => {
    const before = fixture();
    const original = structuredClone(before);
    const draft = cloneProject(before);
    expect(renameRole(draft, "Reader", "Narrator")).toBe(true);
    expect(before).toEqual(original);
    expect(draft.chapters.map(c => c.blocks.map(b => b.speaker))).toEqual([["Narrator"], ["Narrator", "Other"]]);
    for (const map of [draft.cast, draft.cast_engines, draft.cast_params, draft.cast_fx, draft.characters]) {
      expect(Object.hasOwn(map!, "Reader")).toBe(false);
      expect(Object.hasOwn(map!, "Narrator")).toBe(true);
    }
    expect(draft.cast.Other).toBe("other");
    expect(draft.performance?.characters?.[0].speaker).toBe("Narrator");
    expect(draft.chapters[0].blocks[0].takes).toEqual(original.chapters[0].blocks[0].takes);
    expect(draft.chapters[0].blocks[0].review).toBe("approved");
    expect(draft.chapters[1].blocks[1].takes).toEqual(original.chapters[1].blocks[1].takes);
  });
  it("rejects collisions and blank names without partial mutations, and creates a role in an empty project", () => {
    const book = fixture(); const saved = structuredClone(book);
    for (const name of ["Other", "", "__proto__"]) expect(renameRole(book, "Reader", name)).toBe(false);
    expect(book).toEqual(saved);
    const empty = project([], { chapters: [] });
    expect(addRole(empty, "New")).toBe(true);
    expect(addRole(empty, "New")).toBe(false);
    expect(projectSpeakers(empty)).toEqual(["New"]);
    expect(empty.chapters).toEqual([]);
  });
  it("adds and renames from the cast UI, reports conflicts, and supports separate undo snapshots", async () => {
    let latest = fixture(); const history: SpeechProject[] = [];
    function Demo() {
      const [book, setBook] = useState(latest);
      const edit = (fn: (p: SpeechProject) => SpeechProject, separate?: boolean) => {
        expect(separate).toBe(true); history.push(structuredClone(latest)); latest = fn(cloneProject(latest)); setBook(latest);
      };
      return createElement("div", null,
        createElement(CastActions, { project: book, edit }),
        createElement(CastActions, { project: book, edit, role: "Reader" }),
        createElement("button", { onClick: () => { latest = history.pop()!; setBook(latest); } }, "undo"));
    }
    const { container } = await mount(createElement(Demo));
    const button = (label: string) => Array.from(container.querySelectorAll("button")).find(b => b.textContent === label)!;
    const enter = async (value: string) => {
      const input = container.querySelector<HTMLInputElement>("input")!;
      await act(async () => { Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value); input.dispatchEvent(new Event("input", { bubbles: true })); });
    };
    await act(async () => button("castActions.renameRole").click());
    await enter("Other"); await act(async () => button("castActions.save").click());
    expect(container.querySelector('[role="alert"]')?.textContent).toBe("castActions.invalidName");
    expect(history).toHaveLength(0);
    await enter("Narrator"); await act(async () => button("castActions.save").click());
    expect(latest.chapters[0].blocks[0].speaker).toBe("Narrator");
    await act(async () => button("undo").click());
    expect(latest).toEqual(fixture());
    await act(async () => button("castActions.addRole").click());
    await enter("New"); await act(async () => button("castActions.save").click());
    expect(projectSpeakers(latest)).toContain("New");
    await act(async () => button("undo").click());
    expect(latest).toEqual(fixture());
  });
});

it("does not submit a role name during IME composition and returns focus on cancellation", async () => {
  vi.useFakeTimers();
  const book = project([]);
  const edit = vi.fn();
  const { container } = await mount(createElement(CastActions, { project: book, edit }));
  const launch = container.querySelector<HTMLButtonElement>('button[data-cast-action]')!;
  await act(async () => { launch.focus(); launch.click(); });
  const input = container.querySelector("input")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "角色");
    input.dispatchEvent(new Event("input", { bubbles: true }));
    input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", isComposing: true, bubbles: true, cancelable: true }));
  });
  expect(edit).not.toHaveBeenCalled();
  const cancel = Array.from(container.querySelectorAll("button")).find(b => b.textContent === "castActions.cancel")!;
  await act(async () => { cancel.click(); await vi.advanceTimersByTimeAsync(20); });
  expect(document.activeElement).toBe(container.querySelector('button[data-cast-action]'));
  vi.useRealTimers();
});
