import StyleEditor from "../src/components/performance/StyleEditor";
import { act, createElement } from "react";
import { expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import { ActingContext } from "../src/lib/performance/editor";
import type { StyleRequest } from "../src/lib/performance/roleStyles";

vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }), initReactI18next: { type: "3rdParty", init: () => {} } }));
vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);

function fixture() {
  const refresh = vi.fn();
  const onClose = vi.fn();
  let refuse = true;
  const request = vi.fn(async ({ action }: StyleRequest): Promise<unknown> => {
    if (action === "list") return {
      rev: 2, roles: ["a", "b"].map(character_id => ({ character_id, default: "s@1", moods: {} })),
      styles: [{ style_rev: "s@1", axes: ["pace"], name: "slow", sample_lang: "en" }], undo_operation: null,
    };
    if ("preview" in action) return {
      rev: 2, proposal: action.preview, plan_id: "plan", losses: ["loss"], diagnostics: {}, frozen: [],
      scope: { changed: ["one"], skipped: ["two"], protected: ["locked"], reasons: {}, languages: {}, sources: {}, constraints: [] },
    };
    if (refuse) {
      refuse = false;
      throw Error("stale_plan");
    }
    return { rev: 3, undone: false };
  });
  const value = { pid: "book", revision: 2, scopes: new Map(), style: {
    request, refresh, current: () => true, styles: [{
      id: "s", rev: 1, name: "slow", purpose: "style" as const, analyzerVersion: "1", sampleLang: "en",
      features: { pace: { low: 1, high: 1, origin: "user" as const, observations: [], confidence: 0 } },
    }],
  } };
  const view = (character_id: string) => createElement(ActingContext.Provider, { value },
    createElement(StyleEditor, { target: { character_id, target: "default" }, onClose }));
  return { view, request, refresh, onClose };
}

it("previews without writing, confirms losses separately and retries a rejected apply once", async () => {
  const { view, request, refresh } = fixture();
  const { container } = await mount(view("a"));
  const preview = () => act(async () => container.querySelector("button")!.click());
  const confirm = async () => {
    await preview();
    expect(container.textContent).toContain("locked");
    const boxes = container.querySelectorAll<HTMLInputElement>('[type="checkbox"]');
    await act(async () => boxes[0].click());
    const apply = container.querySelectorAll("button")[1];
    expect(apply.disabled).toBe(true);
    await act(async () => boxes[1].click());
    return apply;
  };
  const apply = await confirm();
  expect(request).toHaveBeenCalledTimes(2);
  await act(async () => { apply.click(); apply.click(); });
  expect(request).toHaveBeenCalledTimes(3);
  expect(container.querySelector('[role="alert"]')).not.toBeNull();
  expect(container.querySelector("input")?.value).toBe("slow");
  const retry = await confirm();
  await act(async () => retry.click());
  expect(request.mock.calls[4][0].action).toEqual({ apply: { confirmed: true, plan_id: "plan", changed: ["one"], losses: ["loss"] } });
  expect(refresh).toHaveBeenCalledWith(3);
});

it("discards a late preview after switching roles and closes with Escape without writing", async () => {
  const { view, request, onClose } = fixture();
  const { container, rerender } = await mount(view("a"));
  const pending = Promise.withResolvers<unknown>();
  request.mockReturnValueOnce(pending.promise);
  await act(async () => container.querySelector("button")!.click());
  await rerender(view("b"));
  await act(async () => pending.resolve({ rev: 2, proposal: { character_id: "a" } }));
  expect(container.querySelector('[role="alert"]')).toBeNull();
  expect(container.querySelector('[type="checkbox"]')).toBeNull();
  await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
  expect(onClose).toHaveBeenCalledOnce();
  expect(request).toHaveBeenCalledTimes(3);
});
