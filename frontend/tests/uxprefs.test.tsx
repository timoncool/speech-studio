import { act } from "react";
import { expect, it, vi } from "vitest";
import { mount } from "./support/mounted";

vi.mock("../src/lib/livePlayback", () => ({ livePlaybackEnabled: () => false }));
vi.mock("../src/lib/voiceGate", () => ({ voiceGateApi: { get: async () => ({ autostart: false }) } }));
vi.mock("../src/components/settings/ActingModeSetting", () => ({ default: () => null }));
vi.mock("../src/components/settings/QualitySection", () => ({ default: () => null }));
vi.mock("../src/components/settings/VoiceGateSection", () => ({ default: () => null }));
vi.mock("../src/components/settings/AboutSection", () => ({ default: () => null }));
vi.mock("../src/components/settings/PrivacySection", () => ({ default: () => null, HubPrivacyChoices: () => null }));
vi.mock("../src/components/settings/ApiSection", () => ({ default: () => null }));

vi.stubGlobal("fetch", vi.fn(async (url: string) => {
  if (url !== "/settings/ui-lang") throw new Error(url);
  return Response.json({});
}));
const { default: i18n } = await import("../src/lib/i18n");
const { default: SettingsModal } = await import("../src/components/settings/SettingsModal");
vi.unstubAllGlobals();

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;
const panes = { models: null, network: null, cloud: null };

it("refocuses a direct setting and keeps focus on desktop navigation when replacing its pane", async () => {
  const onClose = vi.fn();
  const view = (request: number) => <SettingsModal panes={panes} target="interface:volume" request={request} onClose={onClose} />;
  const { container, rerender } = await mount(view(1));
  const volume = container.querySelectorAll("input[type=range]")[1];
  expect(document.activeElement).toBe(volume);
  const dialog = container.querySelector('[role="dialog"]')!;
  expect(document.getElementById(dialog.getAttribute("aria-describedby")!)?.textContent).toBe(i18n.t("prefs.sections.interfaceHint"));
  const pane = volume.closest(".overflow-y-auto")!;
  pane.scrollTop = 120;
  const shortcuts = Array.from(container.querySelectorAll("nav button"))
    .find(button => button.textContent === i18n.t("prefs.sections.shortcuts")) as HTMLButtonElement;
  await act(async () => shortcuts.click());
  expect(document.activeElement).toBe(shortcuts);
  expect(shortcuts.getAttribute("aria-current")).toBe("page");
  expect(pane.scrollTop).toBe(0);
  expect(pane.querySelector("li:last-child button")).not.toBeNull();
  expect(pane.nextElementSibling?.querySelector("button")?.textContent).toBe(i18n.t("prefs.done"));
  await rerender(view(2));
  expect(document.activeElement).toBe(container.querySelectorAll("input[type=range]")[1]);
  await rerender(<SettingsModal panes={panes} target="shortcuts" request={3} onClose={onClose} />);
  expect(document.activeElement).toBe(dialog.querySelector("h3"));
  expect(document.activeElement?.textContent).toBe(i18n.t("prefs.sections.shortcuts"));
  expect(onClose).not.toHaveBeenCalled();
});

it("targets a specific binding and consumes only the first Escape while recording", async () => {
  const onClose = vi.fn();
  const { container } = await mount(<SettingsModal panes={panes} target="shortcuts:redo" request={1} onClose={onClose} />);
  const change = container.querySelector<HTMLButtonElement>('button[aria-pressed]:focus')!;
  expect(change.getAttribute("aria-label")).toBe(i18n.t("hotkeys.change", { action: i18n.t("hotkeys.redo") }));
  const binding = change.textContent;
  act(() => change.click());
  expect(change.getAttribute("aria-pressed")).toBe("true");
  const escape = () => act(() => {
    change.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
  });
  escape();
  expect(onClose).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(change);
  expect(change.getAttribute("aria-pressed")).toBe("false");
  expect(change.textContent).toBe(binding);
  escape();
  expect(onClose).toHaveBeenCalledTimes(1);
});
