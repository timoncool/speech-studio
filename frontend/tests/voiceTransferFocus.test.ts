import { createElement as h, Fragment } from "react";
import { createRoot } from "react-dom/client";
import { expect, it, vi } from "vitest";
import HubPopup from "../src/components/HubPopup";
import type { HubItem } from "../src/lib/studioHub";
import TransferDialog from "../src/components/voices/TransferDialog";
import VoiceTransfer from "../src/components/voices/VoiceTransfer";
import type { VoiceEntry } from "../src/lib/api";
import { act_ } from "./support/mount";

it("keeps keyboard focus in the transfer dialog and restores the invoking card", async () => {
  const outer = document.createElement("section");
  const invoke = document.createElement("button");
  const host = document.createElement("div");
  outer.append(invoke, host);
  document.body.append(outer);
  invoke.focus();
  const root = createRoot(host);
  const visible = (node: HTMLButtonElement | null) => {
    if (node) Object.defineProperty(node, "getClientRects", { configurable: true, value: () => [new DOMRect(0, 0, 20, 10)] });
  };
  try {
    await act_(() => root.render(h(TransferDialog, { children: [
      h("button", { key: "close", ref: visible }, "Close"),
      h("button", { key: "generate", ref: visible }, "Generate"),
    ] })));
    const [first, last] = host.querySelectorAll("button");
    expect(invoke.inert).toBe(true);
    expect(document.activeElement).toBe(first);
    const reverse = new KeyboardEvent("keydown", { key: "Tab", shiftKey: true, bubbles: true, cancelable: true });
    first.dispatchEvent(reverse);
    expect(reverse.defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(last);
    const forward = new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true });
    last.dispatchEvent(forward);
    expect(forward.defaultPrevented).toBe(true);
    expect(document.activeElement).toBe(first);
  } finally {
    await act_(() => root.unmount());
    expect(invoke.inert).toBe(false);
    expect(document.activeElement).toBe(invoke);
    outer.remove();
  }
});

it("allows a Hub popup above transfer to own focus and restores transfer when it closes", async () => {
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const report = vi.spyOn(globalThis, "fetch").mockResolvedValue(new Response('{"ok":true}'));
  const item: HubItem = {
    id: "test", kind: "popup", priority: 1, date: null, eligible: true, dismissible: false,
    theme: null, image: null, ad: null, rules: { delay_s: 0, views: null },
    content: { en: { title: "Notice", body: "", buttons: [{ label: "Continue", action: "dismiss", style: "primary" }] } }
  };
  const render = (show: boolean) => root.render(h(Fragment, null,
    h(TransferDialog, { key: "transfer", children: h("button", { ref: node => {
      if (node) Object.defineProperty(node, "getClientRects", { configurable: true, value: () => [new DOMRect(0, 0, 20, 10)] });
    } }, "Transfer") }),
    show ? h(HubPopup, { key: "hub", item, onClose: () => render(false) }) : null));
  try {
    await act_(() => render(false));
    const transfer = host.querySelector<HTMLElement>('[role="dialog"]')!;
    expect(document.activeElement).toBe(transfer.querySelector("button"));
    await act_(() => render(true));
    const hub = host.querySelector<HTMLElement>('[aria-labelledby="hub-test"]')!;
    expect(transfer.parentElement!.inert).toBe(true);
    expect(hub.contains(document.activeElement)).toBe(true);
    await act_(() => hub.querySelector("button")!.click());
    expect(transfer.parentElement!.inert).toBe(false);
    expect(document.activeElement).toBe(transfer.querySelector("button"));
  } finally {
    await act_(() => root.unmount());
    report.mockRestore();
    host.remove();
  }
});

it("keeps Hub above a replaced transfer session, including Escape", async () => {
  const host = document.createElement("div");
  document.body.append(host);
  const root = createRoot(host);
  const report = vi.spyOn(globalThis, "fetch").mockResolvedValue(new Response('{"ok":true}'));
  const source = { name: "Sample", card: { lang: "fr" }, audio_revision: "v1" } as VoiceEntry;
  const item: HubItem = {
    id: "replace", kind: "popup", priority: 1, date: null, eligible: true, dismissible: true,
    theme: null, image: null, ad: null, rules: { delay_s: 0, views: null },
    content: { en: { title: "Notice", body: "", buttons: [] } }
  };
  const onClose = vi.fn();
  const render = (revision: string, show: boolean) => root.render(h(Fragment, null,
    h(VoiceTransfer, { key: "transfer", source: { ...source, audio_revision: revision }, onClose: vi.fn(), onKept: vi.fn() }),
    show ? h(HubPopup, { key: "hub", item, onClose }) : null));
  try {
    await act_(() => render("v1", false));
    const transfer = host.querySelector<HTMLElement>('[role="dialog"]')!;
    await act_(() => render("v1", true));
    const hub = host.querySelector<HTMLElement>('[aria-labelledby="hub-replace"]')!;
    await act_(() => render("v2", true));
    expect(host.querySelector('[aria-labelledby="voice-transfer-title"]')).toBe(transfer);
    expect(transfer.parentElement!.inert).toBe(true);
    expect(hub.parentElement!.inert).toBe(false);
    expect(hub.contains(document.activeElement)).toBe(true);
    await act_(() => window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })));
    expect(onClose).toHaveBeenCalledOnce();
    await act_(() => render("v2", false));
    expect(transfer.parentElement!.inert).toBe(false);
    expect(transfer.contains(document.activeElement)).toBe(true);
  } finally {
    await act_(() => root.unmount());
    report.mockRestore();
    host.remove();
  }
});
