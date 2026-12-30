// @vitest-environment happy-dom
import { act } from "react";
import { expect, it, vi } from "vitest";
import ActingHelp, { MannerHost } from "../src/components/performance/ActingHelp";
import { ActingContext, type ActingEditor } from "../src/lib/performance/editor";
import type { StyleRequest } from "../src/lib/performance/roleStyles";
import { block, project } from "./support/factories";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: { language: "en" }, DUB_LANGS: [] }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }) }));
vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);

function fixture() {
  const book = project([block("one", "Hello", [], { speaker: "A" }), block("two", "Hello", [], { speaker: "B" })],
    { cast: { A: "shared", B: "shared" } });
  const refresh = vi.fn();
  const current = vi.fn(() => true);
  const request = vi.fn(async ({ action, expected_revision: rev }: StyleRequest) => {
    if (action === "list") return {
      rev, styles: [], undo_operation: rev === 3 ? "change" : null,
      roles: ["first", "second"].map(character_id => ({ character_id, default: null, moods: {} })),
    };
    if ("create_role" in action) return { rev: rev + 1, character_id: "first" };
    if ("undo" in action) return { rev: rev + 1, undone: true };
    throw Error("unexpected_action");
  });
  function view(revision: number) {
    const editor: ActingEditor = {
      pid: "book", revision, style: { current, refresh, request, styles: [] },
      scopes: new Map([
        ["one", { role: revision >= 2 ? "first" : null, source: "inherit", actions: [], linkedTakes: [] }],
        ["two", { role: revision >= 3 ? "second" : null, source: "inherit", actions: [], linkedTakes: [] }],
      ]),
    };
    return <ActingContext.Provider value={editor}>
      <MannerHost pid="book" project={book}>
        <ActingHelp speaker="A" />
        <ActingHelp speaker="B" blockId="two" />
      </MannerHost>
    </ActingContext.Provider>;
  }
  return { book, request, refresh, current, view };
}

function buttons(key: string) {
  return Array.from(document.querySelectorAll("button")).filter(button => button.textContent === key);
}

it("requires confirmation, waits for discovery, and opens the saved role rather than the shared voice", async () => {
  const { view, request, refresh } = fixture();
  const { container, rerender } = await mount(view(1));
  expect(container.textContent).toContain("fk038.noRole");
  expect(request.mock.calls.map(([body]) => body.action)).toEqual(["list"]);
  const create = buttons("firstActingRole.create")[0];
  expect(create.disabled).toBe(true);
  await act(async () => container.querySelector("input")!.click());
  await act(async () => { create.click(); create.click(); });
  expect(request).toHaveBeenCalledTimes(2);
  expect(request.mock.calls[1][0]).toEqual({ request_id: expect.any(String), expected_revision: 1,
    action: { create_role: { block_id: "one", speaker: "A", confirmed: true } } });
  expect(refresh).toHaveBeenCalledExactlyOnceWith(2);
  expect(buttons("fk038.role")[0].getAttribute("aria-disabled")).toBe("true");
  await rerender(view(2));
  expect(buttons("firstActingRole.create")).toHaveLength(1);
  const opener = buttons("fk038.role")[0];
  await act(async () => opener.click());
  expect(document.querySelector('[role="dialog"] h2')?.textContent).toContain("first");
  await act(async () => buttons("common.cancel")[0].click());
  expect(document.activeElement).toBe(opener);
});

it("keeps a single confirmed undo available after closing the other role's dialog", async () => {
  const { view, request, refresh } = fixture();
  const { container } = await mount(view(3));
  expect(buttons("speech.undo")).toHaveLength(1);
  await act(async () => buttons("fk038.block")[0].click());
  expect(document.querySelector('[role="dialog"] h2')?.textContent).toContain("second");
  expect(buttons("speech.undo")).toHaveLength(1);
  await act(async () => buttons("common.cancel")[0].click());
  expect(buttons("speech.undo")).toHaveLength(1);
  expect(buttons("speech.undo")[0].disabled).toBe(true);
  await act(async () => container.querySelector("input")!.click());
  await act(async () => buttons("speech.undo")[0].click());
  expect(request.mock.calls.at(-1)![0].action).toEqual({ undo: { undo_operation: "change", confirmed: true } });
  expect(refresh).toHaveBeenCalledExactlyOnceWith(4);
});

it("does not offer a hidden, empty or unassigned source", async () => {
  const { book, view } = fixture();
  book.chapters[0].blocks[0].hidden = true;
  book.chapters[0].blocks[1].text = " ";
  const { rerender } = await mount(view(1));
  expect(buttons("firstActingRole.create")).toHaveLength(0);
  book.chapters[0].blocks[0].hidden = false;
  delete book.cast.A;
  await rerender(view(1));
  expect(buttons("firstActingRole.create")).toHaveLength(0);
});

it("refuses stale creation and reports the failure without refreshing", async () => {
  const { view, current, request, refresh } = fixture();
  const { container } = await mount(view(1));
  await act(async () => container.querySelector("input")!.click());
  current.mockReturnValue(false);
  await act(async () => buttons("firstActingRole.create")[0].click());
  expect(container.querySelector('[role="alert"]')?.textContent).toBe("firstActingRole.failed");
  expect(request).toHaveBeenCalledTimes(1);
  expect(refresh).not.toHaveBeenCalled();
});
