import { act } from "react";
import { expect, it, vi } from "vitest";
import { mount } from "./support/mounted";

vi.mock("../src/lib/livePlayback", () => ({ livePlaybackEnabled: () => false }));
vi.mock("../src/lib/voiceGate", () => ({ voiceGateApi: { get: async () => ({ autostart: false }) } }));
vi.mock("../src/components/settings/ActingModeSetting", () => ({ default: () => null }));
const api = vi.hoisted(() => ({ capabilities: vi.fn(), setSelection: vi.fn() }));
vi.mock("../src/lib/api", () => ({ api }));
vi.mock("../src/components/settings/DiagnosticsPanel", () => ({ default: () => null }));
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
  const volume = container.querySelector('[data-settings-part=volume] input[type=range]')!;
  expect(document.activeElement).toBe(volume);
  const dialog = container.querySelector('[role="dialog"]')!;
  expect(document.getElementById(dialog.getAttribute("aria-describedby")!)?.textContent).toBe(i18n.t("prefs.sections.soundHint"));
  const pane = volume.closest(".overflow-y-auto")!;
  pane.scrollTop = 120;
  const shortcuts = Array.from(container.querySelectorAll("nav button"))
    .find(button => button.textContent === i18n.t("prefs.sections.shortcuts")) as HTMLButtonElement;
  await act(async () => shortcuts.click());
  expect(document.activeElement).toBe(shortcuts);
  expect(shortcuts.getAttribute("aria-current")).toBe("page");
  expect(pane.scrollTop).toBe(0);
  expect(pane.querySelector("li:last-child button")).not.toBeNull();
  expect(pane.nextElementSibling?.querySelector("button")?.textContent).toBe(i18n.t("r34prefs.close"));
  await rerender(view(2));
  expect(document.activeElement).toBe(container.querySelector('[data-settings-part=volume] input[type=range]')!);
  await rerender(<SettingsModal panes={panes} target="shortcuts" request={3} onClose={onClose} />);
  expect(document.activeElement).toBe(dialog.querySelector("h3"));
  expect(document.activeElement?.textContent).toBe(i18n.t("prefs.sections.shortcuts"));
  expect(onClose).not.toHaveBeenCalled();
});

it("opens memory and diagnostics via quality and reflects only saved retention changes", async () => {
  const selection = { tts_idle_unload_min: "15", tts_keep_loaded: "0", bench: "1" };
  api.capabilities.mockResolvedValue({ selection });
  api.setSelection.mockReset()
    .mockRejectedValueOnce(new Error("write denied"))
    .mockResolvedValueOnce({ ...selection, tts_keep_loaded: "1" })
    .mockResolvedValueOnce(selection);
  const onClose = vi.fn();
  const { container } = await mount(<SettingsModal panes={panes} target="quality" request={1} onClose={onClose} />);
  const dialog = container.querySelector('[role="dialog"]')!;
  expect(document.getElementById(dialog.getAttribute("aria-labelledby")!)?.textContent).toBe(i18n.t("r34prefs.title"));
  expect(document.getElementById(dialog.getAttribute("aria-describedby")!)?.textContent).toBe(i18n.t("r34prefs.hint"));
  expect(dialog.querySelector('nav [aria-current="page"]')?.textContent).toBe(i18n.t("r34prefs.title"));
  expect(dialog.textContent).toContain(i18n.t("prefs.diagnostics"));
  const status = dialog.querySelector('[role="status"]')!;
  expect(status.textContent).toContain(i18n.t("uxresources.auto"));
  expect(status.textContent).not.toContain(i18n.t("r34prefs.retention"));
  const details = dialog.querySelector("details")!;
  expect(details.open).toBe(false);
  expect(details.querySelector("summary")?.textContent).toBe(i18n.t("uxresources.manual"));
  details.open = true;
  expect(details.open).toBe(true);
  expect(api.setSelection).not.toHaveBeenCalled();
  const keep = details.querySelector<HTMLButtonElement>('[role="switch"]')!;
  expect(document.getElementById(keep.getAttribute("aria-labelledby")!)?.textContent).toBe(i18n.t("prefs.keepTts"));
  await act(async () => keep.click());
  expect(dialog.querySelector('[role="alert"]')?.textContent).toContain("write denied");
  expect(keep.getAttribute("aria-checked")).toBe("false");
  expect(status.textContent).toContain(i18n.t("uxresources.auto"));
  await act(async () => keep.click());
  expect(dialog.querySelector('[role="alert"]')).toBeNull();
  expect(keep.getAttribute("aria-checked")).toBe("true");
  expect(status.textContent).toContain(i18n.t("uxresources.manual"));
  details.open = false;
  expect(details.open).toBe(false);
  expect(status.textContent).toContain(i18n.t("r34prefs.retention"));
  const auto = Array.from(dialog.querySelectorAll("button")).find(button => button.textContent === i18n.t("uxresources.useAuto"))!;
  await act(async () => auto.click());
  expect(status.textContent).toContain(i18n.t("uxresources.auto"));
  expect(status.textContent).not.toContain(i18n.t("r34prefs.retention"));
  expect(api.setSelection.mock.calls).toEqual([
    ["tts_keep_loaded", "1"], ["tts_keep_loaded", "1"], ["tts_keep_loaded", "0"],
  ]);
  expect(onClose).not.toHaveBeenCalled();
});

it("focuses the cloud key and requests closure without submitting or changing settings", async () => {
  api.setSelection.mockClear();
  const onClose = vi.fn();
  const verify = vi.fn();
  const cloud = <form data-settings-part="key" onSubmit={event => { event.preventDefault(); verify(); }}>
    <input defaultValue="draft" /><button type="submit" onClick={verify} />
  </form>;
  const { container } = await mount(<SettingsModal panes={{ ...panes, cloud }} target="cloud:key" request={1} onClose={onClose} />);
  const input = container.querySelector("input")!;
  expect(document.activeElement).toBe(input);
  const close = input.closest(".overflow-y-auto")!.nextElementSibling!.querySelector("button")!;
  expect(close.textContent).toBe(i18n.t("r34prefs.close"));
  expect(close.type).toBe("button");
  await act(async () => { close.focus(); close.click(); });
  expect(onClose).toHaveBeenCalledTimes(1);
  expect(input.value).toBe("draft");
  act(() => { close.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })); });
  expect(onClose).toHaveBeenCalledTimes(2);
  expect(verify).not.toHaveBeenCalled();
  expect(api.setSelection).not.toHaveBeenCalled();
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
