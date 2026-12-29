import StyleUndoNotice from "../src/components/performance/StyleUndoNotice";
import { act, createElement } from "react";
import { expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import { ActingContext } from "../src/lib/performance/editor";
import type { StyleRequest } from "../src/lib/performance/roleStyles";

vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }) }));
vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);

it("rechecks undo after reopening and refuses another revision", async () => {
  const request = vi.fn(async ({ action }: StyleRequest) => action === "list"
    ? { rev: 2, roles: [], styles: [], undo_operation: "op" } : { rev: 3, undone: true });
  const refresh = vi.fn();
  const view = (revision: number) => createElement(ActingContext.Provider, {
    value: { pid: "book", revision, scopes: new Map(), style: { request, current: () => true, refresh, styles: [] } },
  }, createElement(StyleUndoNotice));
  const first = await mount(view(2));
  expect(first.container.querySelector("button")?.disabled).toBe(true);
  await first.unmount();
  const { container, rerender } = await mount(view(2));
  await act(async () => container.querySelector("input")!.click());
  await act(async () => container.querySelector("button")!.click());
  expect(request.mock.calls[2][0]).toMatchObject({ expected_revision: 2, action: { undo: { undo_operation: "op", confirmed: true } } });
  expect(refresh).toHaveBeenCalledWith(3);
  await rerender(view(3));
  expect(container.querySelector("button")).toBeNull();
  expect(container.querySelector('[role="alert"]')).not.toBeNull();
});
