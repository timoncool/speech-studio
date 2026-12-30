// @vitest-environment happy-dom
import { act, createElement as h } from "react";
import { expect, it, vi } from "vitest";
import ActingHelp, { MannerHost } from "../src/components/performance/ActingHelp";
import { ActingContext, type ActingEditor, type ActingScope } from "../src/lib/performance/editor";
import { mount } from "./support/mounted";
import { block, project } from "./support/factories";

vi.mock("react-i18next", async (importOriginal) => ({
  ...await importOriginal<typeof import("react-i18next")>(),
  useTranslation: () => ({ t: (key: string) => key }) }));

const book = project([block("one", "first"), block("two", "second")]);
const inherited: ActingScope = { role: "id", source: "inherit", actions: [], linkedTakes: [] };
const request = vi.fn(async () => ({ rev: 1, roles: [], styles: [], undo_operation: null }));
const editor: ActingEditor = {
  pid: "p", revision: 1, scopes: new Map([["one", inherited], ["two", inherited]]),
  style: { request, current: () => true, styles: [], refresh: vi.fn() },
};

function view(value: ActingEditor) {
  return h(ActingContext.Provider, { value }, h(MannerHost, { pid: "p", project: book },
    h("div", null, h(ActingHelp, { speaker: book.chapters[0].blocks[0].speaker, blockId: "one" }), h("button", null, "next"))));
}

it.each([
  ["noRole", { role: "other" }],
  ["noRole", { role: null }],
  ["off", { source: "off" as const }],
  ["stale", {}],
] as const)("keeps the %s reason readable and linked on a focusable button", async (reason, change) => {
  const scopes = new Map(editor.scopes);
  scopes.set("one", { ...inherited, ...change });
  const { container } = await mount(view({ ...editor, scopes, pid: reason === "stale" ? "other" : "p" }));
  const button = container.querySelector("button")!;
  button.focus();
  expect(document.activeElement).toBe(button);
  expect(button.getAttribute("aria-disabled")).toBe("true");
  expect(document.getElementById(button.getAttribute("aria-describedby")!)?.textContent).toBe("fk038." + reason);
  await act(async () => button.click());
  expect(document.querySelector('[role="dialog"]')).toBeNull();
});

it("restores nearby focus when the provider and opener disappear", async () => {
  const { container, rerender } = await mount(view(editor));
  await act(async () => container.querySelector("button")!.click());
  expect(document.querySelector('[role="dialog"]')).not.toBeNull();
  await rerender(view({ pid: "p", revision: 2, scopes: editor.scopes }));
  expect(document.querySelector('[role="dialog"]')).toBeNull();
  expect(container.querySelectorAll("button")).toHaveLength(1);
  expect(document.activeElement).toBe(container.querySelector("button"));
});
