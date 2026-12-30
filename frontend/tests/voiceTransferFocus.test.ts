import "./support/initialLanguage";
import { act, createElement, useRef, useState } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ConfirmDialog from "../src/components/ConfirmDialog";
import Hint from "../src/components/Hint";
import VoiceTransfer from "../src/components/voices/VoiceTransfer";
import HubPopup from "../src/components/HubPopup";
import type { HubItem } from "../src/lib/studioHub";
import type { VoiceEntry } from "../src/lib/api";
import { useEscapeLayer } from "../src/lib/escape";
import i18n from "../src/lib/i18n";
import { applyUiScale } from "../src/lib/uiScale";
import { mount } from "./support/mounted";

vi.mock("../src/lib/studioHub", async original => ({
  ...await original<typeof import("../src/lib/studioHub")>(),
  reportNotice: vi.fn(async () => undefined),
}));

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("innerWidth", 375);
  vi.stubGlobal("innerHeight", 440);
  vi.stubGlobal("fetch", vi.fn(() => { throw new Error("Unexpected request"); }));
  applyUiScale(150);
});

afterEach(() => {
  document.documentElement.style.zoom = "";
  vi.unstubAllGlobals();
});

async function press(key: string, shiftKey = false, repeat = false) {
  const event = new KeyboardEvent("keydown", { key, shiftKey, repeat, bubbles: true, cancelable: true });
  await act(async () => { document.activeElement!.dispatchEvent(event); });
  expect(event.defaultPrevented).toBe(true);
}

it.each([true, false])("keeps Hub above a replaced voice transfer dialog (dismissible=%s)", async dismissible => {
  const item: HubItem = {
    id: "overlay", kind: "popup", date: null, priority: 1, eligible: true, dismissible, theme: null,
    ad: null, image: null, rules: { delay_s: 0, views: null },
    content: { en: { title: "News", body: "Details", buttons: [{ action: "dismiss", style: "primary", label: "OK" }] } },
  };
  const close = vi.fn();
  const notice = vi.fn();
  const ui = (name: string, show: boolean) => createElement("main", null,
    createElement(VoiceTransfer, { key: name, source: { name, card: { lang: "en" } } as VoiceEntry, onClose: close, onKept: vi.fn() }),
    show && createElement(HubPopup, { key: "hub", item, onClose: notice }));
  const { container, rerender } = await mount(ui("first", false));
  await rerender(ui("first", true));
  const dialog = container.querySelector('[aria-labelledby="hub-overlay"]')!;
  const actions = dialog.querySelectorAll("button");
  expect(document.activeElement).toBe(actions[0]);
  await rerender(ui("second", true));
  expect(document.activeElement).toBe(actions[0]);
  await press("Tab", true);
  expect(document.activeElement).toBe(actions[actions.length - 1]);
  await press("Tab");
  expect(document.activeElement).toBe(actions[0]);
  await press("Escape");
  expect(notice).toHaveBeenCalledTimes(dismissible ? 1 : 0);
  expect(close).not.toHaveBeenCalled();
  if (!dismissible) act(() => actions[0].click());
  expect(notice).toHaveBeenCalledOnce();
  await rerender(ui("second", false));
  expect(document.activeElement).toBe(container.querySelector('[aria-labelledby="voice-transfer-title"] button'));
  await press("Escape");
  expect(close).toHaveBeenCalledOnce();
});

it("returns focus to the opener after replacing the active transfer session", async () => {
  function Library() {
    const [open, setOpen] = useState(false);
    const [name, setName] = useState("A");
    return createElement("main", null,
      createElement("button", { onClick: () => setOpen(true) }),
      createElement("button", { onClick: () => setName("B") }),
      open && createElement(VoiceTransfer, {
        source: { name, card: { lang: "en" } } as VoiceEntry,
        onClose: () => setOpen(false), onKept: vi.fn(),
      }));
  }
  const { container } = await mount(createElement(Library));
  const [open, replace] = container.querySelectorAll("button");
  act(() => { open.focus(); open.click(); });
  act(() => replace.click());
  expect(document.activeElement).toBe(container.querySelector('[role="dialog"] button'));
  await press("Escape");
  expect(document.activeElement).toBe(open);
});

it("wraps reset confirmation above transfer and keeps the edited draft on Escape", async () => {
  const onClose = vi.fn();
  const source = { name: "Demo", card: { lang: "en" } } as VoiceEntry;
  const { container } = await mount(createElement(VoiceTransfer, { source, onClose, onKept: vi.fn() }));
  const select = container.querySelector("select")!;
  act(() => {
    select.value = "fr";
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
  const reset = Array.from(container.querySelectorAll("button")).find(b => b.textContent === i18n.t("voices.resetTransfer"))!;
  act(() => { reset.focus(); reset.click(); });
  const [cancel, confirm] = Array.from(container.querySelectorAll('[role="alertdialog"] button'));
  expect(document.activeElement).toBe(cancel);
  await press("Tab", true);
  expect(document.activeElement).toBe(confirm);
  applyUiScale(100);
  await press("Tab");
  expect(document.activeElement).toBe(cancel);
  await press("Escape");
  expect(document.activeElement).toBe(reset);
  await press("Escape", false, true);
  expect(onClose).not.toHaveBeenCalled();
  expect(select.value).toBe("fr");
});

it.each(["disabled", "removed", "enabled"])("dismisses help first and restores focus with a %s source", async state => {
  const close = vi.fn();
  function Parent() {
    const ref = useRef<HTMLDivElement>(null);
    const [asking, setAsking] = useState(false);
    useEscapeLayer(close, true, true, ref);
    return createElement("div", { role: "dialog", ref },
      createElement("button", { id: "first" }),
      createElement(Hint, { text: "Help" }),
      createElement("button", {
        id: "source", onClick: () => setAsking(true),
      }),
      asking && createElement(ConfirmDialog, {
        title: "Reset", message: "Continue?", confirmLabel: "Reset", danger: true,
        onConfirm: vi.fn(), onCancel: () => setAsking(false),
      }));
  }
  const { container } = await mount(createElement(Parent));
  const hint = container.querySelector<HTMLElement>('[role="button"]')!;
  act(() => hint.focus());
  expect(document.querySelector('[role="tooltip"]')).not.toBeNull();
  await press("Escape");
  expect(document.querySelector('[role="tooltip"]')).toBeNull();
  expect(document.activeElement).toBe(hint);
  await press("Tab");
  const source = container.querySelector<HTMLButtonElement>("#source")!;
  expect(document.activeElement).toBe(source);
  act(() => source.click());
  if (state === "removed") source.remove();
  if (state === "disabled") source.disabled = true;
  await press("Escape");
  expect(document.activeElement).toBe(state === "enabled" ? source : container.querySelector("#first"));
  expect(close).not.toHaveBeenCalled();
});
