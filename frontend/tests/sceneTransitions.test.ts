import { act, createElement as h } from "react";
import { expect, it, vi } from "vitest";
import ActingHelp, { MannerHost } from "../src/components/performance/ActingHelp";
import { ActingContext, type ActingEditor } from "../src/lib/performance/editor";
import { connectPerformance, currentWindow, ownerFor } from "../src/lib/performance/transport";
import type { SceneRequest, Target } from "../src/lib/performance/sceneTransitions";
import type { SpeechProject } from "../src/lib/speech";
import { mount } from "./support/mounted";

vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }) }));
vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key } }));

const button = (label: string) => {
  const found = Array.from(document.querySelectorAll("button")).find(b => !b.closest("[hidden]") && b.textContent!.startsWith(label));
  if (!found) throw Error(label);
  return found;
};
const click = async (label: string) => act(async () => button(label).click());
async function choose(label: string, value: string) {
  const select = Array.from(document.querySelectorAll("select")).find(s => !s.closest("[hidden]")
    && (s.parentElement?.textContent?.startsWith(label) || s.getAttribute("aria-label") === label))!;
  await act(async () => {
    select.value = value;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

it("isolates same-title chapters and shared voices, discards late suggestions and checks apply and undo receipts", async () => {
  const chapters = ["c1", "c2"].map(id => ({ id, title: "Same", blocks: [
    { id: id + "a", speaker: "Alice", voice: "shared" }, { id: id + "b", speaker: "Bob", voice: "shared" },
  ] }));
  const project = { chapters } as unknown as SpeechProject;
  const state = { mood: null, style: null, step: null, origin: null };
  let revision = 7;
  let resolve!: (reply: unknown) => void;
  let unavailable = false;
  let badReceipt = true;
  let undo: { target: Target; undo_operation: string } | null = null;
  const writes: SceneRequest[] = [];
  const previews: Target[] = [];
  const plan = (target: Target) => ({ target, rev: revision, plan_id: "plan", losses: [],
    rows: [{ block: target.block, before: state, after: { ...state, mood: "calm", origin: "proposed" } }] });
  connectPerformance({
    open: async () => ({ pid: "book", rev: revision }),
    close: async () => {},
    unlink: async () => { throw Error("unexpected unlink"); },
    async stylePlan(pid, _, body) {
      expect(pid).toBe("book");
      expect(body.expected_revision).toBe(revision);
      if (!("action" in body)) throw Error("unexpected proposal request");
      if (body.action === "list") return { rev: revision, roles: ["a", "b"].map(character_id =>
        ({ character_id, default: null, moods: { calm: "s@1" } })), styles: [], undo_operation: null, scene_transitions: true };
      if (!("scene" in body.action)) throw Error("unexpected style mutation");
      const command = body.action.scene;
      if ("list" in command) {
        const { chapter, role } = command.list;
        return { rev: revision, chapter, role, chapters, undo: undo?.target.chapter === chapter ? undo : null,
          scenes: chapter ? [{ id: "scene", first: chapter + role, last: "hidden", reset: false, rows: [
            { block: chapter + role, state, reason: null }, { block: "locked", state, reason: "protected" },
            { block: "hidden", state: null, reason: "hidden" }, { block: "other", state, reason: null },
            { block: "manual", state, reason: "manual" },
          ] }] : [] };
      }
      if ("preview" in command) {
        const { target, mode } = command.preview;
        previews.push(target);
        if (mode === "suggest") return unavailable ? { rev: revision, target, plan_id: null, reason: "unavailable" }
          : new Promise(done => { resolve = done; });
        return plan(target);
      }
      writes.push(body as SceneRequest);
      if ("apply" in command) {
        if (!badReceipt) undo = { target: command.apply.target, undo_operation: "undo" };
        return { ...command.apply, rev: revision + (badReceipt ? 2 : 1), undone: false, undo_operation: "undo" };
      }
      return { ...command.undo, rev: revision + 1, undone: true, undo_operation: badReceipt ? "wrong" : "undo" };
    },
  }, () => true);
  const owner = ownerFor("book", currentWindow()!);
  const refresh = vi.fn();
  const render = async () => {
    await owner.open(revision);
    const editor: ActingEditor = { pid: "book", revision, style: owner.style(revision, [], () => true, refresh),
      scopes: new Map(chapters.flatMap(c => c.blocks.map(b => [b.id, {
        role: b.speaker === "Alice" ? "a" : "b", source: "inherit" as const, actions: [], linkedTakes: [],
      }] as const))) };
    return h(ActingContext.Provider, { value: editor }, h(MannerHost, { pid: "book", project },
      h(ActingHelp, { speaker: "Alice" }), h(ActingHelp, { speaker: "Bob" })));
  };
  const view = await mount(await render());
  const source = button("fk038.role");
  async function open() {
    await click("fk038.role");
    await click("fk039.title");
    await choose("speech.chapter", "c1");
  }
  await open();
  for (const id of ["locked", "hidden", "manual", "other"]) expect(button(id).disabled).toBe(true);
  await click("c1a");
  await click("manner.preview");
  expect(button("recast.apply")).toBeTruthy();
  await choose("fk039.title", "reset");
  expect(document.body.textContent).not.toContain("recast.apply");
  await click("manner.preview");
  await choose("speech.chapter", "c2");
  expect(document.body.textContent).not.toContain("recast.apply");
  await click("c2a");
  await click("fk039.suggest");
  expect(previews.map(p => p.block)).toEqual(["c1a", "c1a", "c2a"]);
  await click("common.cancel");
  await act(async () => resolve(plan(previews[2])));
  expect(document.activeElement).toBe(source);
  expect(writes).toHaveLength(0);
  await act(async () => view.container.querySelectorAll("button")[1].click());
  await click("fk039.title");
  await choose("speech.chapter", "c1");
  await click("c1b");
  await click("fk039.suggest");
  await act(async () => resolve(plan(previews[3])));
  expect(previews[3].role).toBe("b");
  expect(document.body.textContent).toContain("fk039.proposal");
  await click("common.cancel");
  expect(writes).toHaveLength(0);
  unavailable = true;
  for (const invalid of [true, false]) {
    badReceipt = invalid;
    await open();
    await click("c1a");
    await click("fk039.suggest");
    expect(document.body.textContent).toContain("fk039.unavailable");
    await click("manner.preview");
    await click("recast.apply");
    if (invalid) {
      expect(refresh).not.toHaveBeenCalled();
      await click("common.cancel");
    }
  }
  expect(refresh).toHaveBeenCalledWith(8);
  revision++;
  await view.rerender(await render());
  for (const invalid of [true, false]) {
    badReceipt = invalid;
    await open();
    await click("speech.undo");
    if (invalid) {
      expect(refresh).toHaveBeenCalledTimes(1);
      await click("common.cancel");
    }
  }
  expect(refresh.mock.calls).toEqual([[8], [9]]);
  expect(writes.map(w => w.expected_revision)).toEqual([7, 7, 8, 8]);
  owner.close();
});
