import { createElement as h } from "react";
import { createRoot } from "react-dom/client";
import { expect, it } from "vitest";
import TransferDialog from "../src/components/voices/TransferDialog";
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
