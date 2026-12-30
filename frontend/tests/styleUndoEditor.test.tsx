import { act } from "react";
import { expect, it, vi } from "vitest";
import StyleEditor from "../src/components/performance/StyleEditor";
import { ActingContext } from "../src/lib/performance/editor";
import type { StyleRequest } from "../src/lib/performance/roleStyles";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: { language: "en" }, DUB_LANGS: [] }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }) }));
vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);

function setup(operation: string | null = "op") {
  const undo = vi.fn(async (): Promise<unknown> => ({ rev: 8, undone: true }));
  const request = vi.fn(async ({ action, expected_revision }: StyleRequest) => action === "list"
    ? { rev: expected_revision, roles: ["a", "b"].map(character_id => ({ character_id, default: null, moods: {} })),
      styles: [], undo_operation: operation }
    : undo());
  const refresh = vi.fn();
  const current = vi.fn(() => true);
  const style = { request, refresh, current, styles: [] };
  const close = vi.fn();
  const view = (revision = 2, character_id = "a", provider = style) =>
    <ActingContext.Provider value={{ pid: "book", revision, scopes: new Map(), style: provider }}>
      <StyleEditor target={{ character_id, target: "default" }} onClose={close} />
    </ActingContext.Provider>;
  return { view, close, request, refresh, current, style, undo };
}

function button(container: HTMLElement, key = "speech.undo") {
  return Array.from(container.querySelectorAll("button")).find(item => item.textContent === key);
}

async function confirmUndo(container: HTMLElement) {
  const label = Array.from(container.querySelectorAll("label")).find(item => item.textContent === "manner.undo");
  await act(async () => label!.querySelector("input")!.click());
}

it("uses one catalog per opening and locks duplicate undo and dismissal until refresh", async () => {
  const { view, request, refresh, close, undo } = setup();
  let finish!: () => void;
  undo.mockImplementationOnce(() => new Promise(resolve => {
    finish = () => resolve({ rev: 8, undone: true });
  }));
  const first = await mount(view());
  await confirmUndo(first.container);
  await first.unmount();
  const { container } = await mount(view());
  expect(request.mock.calls.map(([body]) => body.action)).toEqual(["list", "list"]);
  expect(button(container)?.disabled).toBe(true);
  await confirmUndo(container);
  expect(undo).not.toHaveBeenCalled();
  const submit = button(container)!;
  await act(async () => {
    submit.click();
    submit.click();
    button(container, "common.cancel")!.click();
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
  });
  expect(close).not.toHaveBeenCalled();
  expect(request).toHaveBeenCalledTimes(3);
  expect(request.mock.calls[2][0]).toEqual({ request_id: expect.any(String), expected_revision: 2,
    action: { undo: { undo_operation: "op", confirmed: true } } });
  await act(async () => finish());
  expect(refresh).toHaveBeenCalledExactlyOnceWith(8);
  expect(close).toHaveBeenCalledTimes(1);
});

it("omits undo when the loaded catalog has no operation", async () => {
  const { view, request } = setup(null);
  const { container } = await mount(view());
  expect(button(container, "manner.preview")).toBeDefined();
  expect(button(container)).toBeUndefined();
  expect(request).toHaveBeenCalledTimes(1);
});

it("drops confirmation across revision, role and provider changes", async () => {
  const { view, style, undo } = setup();
  const { container, rerender } = await mount(view());
  for (const next of [view(3), view(3, "b"), view(3, "b", { ...style })]) {
    await confirmUndo(container);
    expect(button(container)?.disabled).toBe(false);
    await rerender(next);
    expect(button(container)?.disabled).toBe(true);
  }
  expect(undo).not.toHaveBeenCalled();
});

it.each(["stale", "rejected"])("reports %s undo without refreshing and unlocks dismissal", async reason => {
  const { view, current, undo, close, refresh } = setup();
  const { container } = await mount(view());
  await confirmUndo(container);
  if (reason === "stale") current.mockReturnValue(false);
  else undo.mockRejectedValueOnce(Error("conflict"));
  await act(async () => button(container)!.click());
  expect(undo).toHaveBeenCalledTimes(reason === "stale" ? 0 : 1);
  expect(container.querySelector('[role="alert"]')?.textContent).toBe("manner.failed");
  expect(refresh).not.toHaveBeenCalled();
  expect(close).not.toHaveBeenCalled();
  await act(async () => button(container, "common.cancel")!.click());
  expect(close).toHaveBeenCalledTimes(1);
});
