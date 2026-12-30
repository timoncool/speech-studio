import "./support/initialLanguage";
import { act, StrictMode } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ConfirmDialog from "../src/components/ConfirmDialog";
import HubPopup from "../src/components/HubPopup";
import VoiceTransfer from "../src/components/voices/VoiceTransfer";
import type { VoiceEntry } from "../src/lib/api";
import { coveringLayerOpen } from "../src/lib/escape";
import type { HubItem } from "../src/lib/studioHub";
import { mount } from "./support/mounted";

vi.mock("../src/lib/studioHub", async original => ({
  ...await original<typeof import("../src/lib/studioHub")>(),
  reportNotice: vi.fn(async () => undefined),
}));

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
});

afterEach(() => { vi.unstubAllGlobals(); });

const item: HubItem = {
  id: "notice", kind: "popup", date: null, priority: 1, eligible: true, dismissible: true,
  theme: null, ad: null, image: null, rules: { delay_s: 0, views: null },
  content: { en: { title: "News", body: "Details", buttons: [
    { action: "dismiss", style: "secondary", label: "Later" },
    { action: "dismiss", style: "primary", label: "OK" },
  ] } },
};

async function press(key: string, shiftKey = false, isComposing = false) {
  const event = new KeyboardEvent("keydown", { key, shiftKey, isComposing, bubbles: true, cancelable: true });
  await act(async () => { document.activeElement!.dispatchEvent(event); });
  expect(event.defaultPrevented).toBe(!isComposing);
}

it.each([true, false])("keeps Hub in control as a confirmation opens and changes (dismissible=%s)", async dismissible => {
  const dismiss = vi.fn();
  const cancel = vi.fn();
  const close = vi.fn();
  const ui = (name: string, hub: boolean, asking: boolean, danger = false) => (
    <StrictMode>
      <VoiceTransfer key={name} source={{ name, card: { lang: "en" } } as VoiceEntry} onClose={close} onKept={vi.fn()} />
      {asking && <ConfirmDialog title="Reset" message="Continue?" confirmLabel="Reset" danger={danger}
        onCancel={cancel} onConfirm={vi.fn()} />}
      {hub && <HubPopup item={{ ...item, dismissible }} onClose={dismiss} />}
    </StrictMode>
  );
  const { container, rerender, unmount } = await mount(ui("A", false, false));
  await rerender(ui("A", true, false));
  const actions = container.querySelectorAll<HTMLButtonElement>('[aria-labelledby="hub-notice"] button');
  const last = actions[actions.length - 1];
  await press("Tab", true);
  expect(document.activeElement).toBe(last);
  await rerender(ui("B", true, true));
  expect(document.activeElement).toBe(last);
  await rerender(ui("B", true, true, true));
  expect(document.activeElement).toBe(last);
  await press("Tab");
  expect(document.activeElement).toBe(actions[0]);
  await press("Tab", true);
  expect(document.activeElement).toBe(last);
  await press("Escape", false, true);
  expect(dismiss).not.toHaveBeenCalled();
  await press("Escape");
  expect(dismiss).toHaveBeenCalledTimes(dismissible ? 1 : 0);
  expect(cancel).not.toHaveBeenCalled();
  if (!dismissible) act(() => last.click());
  expect(dismiss).toHaveBeenCalledOnce();
  await rerender(ui("B", false, true, true));
  expect(document.activeElement).toBe(container.querySelector('[role="alertdialog"] button'));
  await press("Escape");
  expect(cancel).toHaveBeenCalledOnce();
  await rerender(ui("B", false, false));
  expect(document.activeElement).toBe(container.querySelector('[aria-labelledby="voice-transfer-title"] button'));
  expect(close).not.toHaveBeenCalled();
  await unmount();
  expect(coveringLayerOpen()).toBe(false);
});

it("keeps focus on Hub through a pending confirmation failure and returns to Cancel", async () => {
  let reject!: (error: Error) => void;
  const pending = new Promise<void>((_, fail) => { reject = fail; });
  const ui = (hub: boolean) => (
    <>
      <ConfirmDialog title="Save" message="Continue?" confirmLabel="Save" onCancel={vi.fn()} onConfirm={() => pending} />
      {hub && <HubPopup item={item} onClose={vi.fn()} />}
    </>
  );
  const { container, rerender } = await mount(ui(false));
  const panel = container.querySelector('[role="alertdialog"]')!;
  const [cancel, save] = panel.querySelectorAll("button");
  await act(async () => save.click());
  expect(document.activeElement).toBe(panel);
  await rerender(ui(true));
  const action = container.querySelector('[aria-labelledby="hub-notice"] button');
  expect(document.activeElement).toBe(action);
  await act(async () => reject(new Error("offline")));
  expect(panel.querySelector('[role="alert"]')?.textContent).toBe("offline");
  expect(document.activeElement).toBe(action);
  await rerender(ui(false));
  expect(document.activeElement).toBe(cancel);
});
