// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import { mount, unmountAll } from "./support/mounted";
import Hotkeys from "../src/components/shell/Hotkeys";
import TopBar from "../src/components/shell/TopBar";
import { setBinding } from "../src/lib/shortcuts";
import { setSimpleMode, simpleModeOn } from "../src/lib/simpleMode";
import { useStore } from "../src/store";
import i18n from "../src/lib/i18n";

vi.mock("../src/components/settings/SettingsModal", () => ({ default: () => null }));
vi.mock("../src/components/setup/ModelsSection", () => ({ default: () => null }));
vi.mock("../src/components/setup/PresetsSection", () => ({ default: () => null }));
vi.mock("../src/components/voices/VoiceLibrary", () => ({ default: () => null }));
vi.mock("../src/components/AssistantPanel", () => ({ default: () => null }));
vi.mock("../src/components/AgentPanel", () => ({ default: () => null }));
vi.mock("../src/components/ProxySection", () => ({ default: () => null }));
vi.mock("../src/components/WhatsNew", () => ({ default: () => null, AboutNews: () => null }));
vi.mock("../src/components/shell/MicIndicator", () => ({ default: () => null }));
vi.mock("../src/components/shell/EngineTable", () => ({ default: () => null }));
vi.mock("../src/components/voices/CloneWalkthrough", () => ({ default: () => null }));

const initial = useStore.getState();
afterEach(async () => {
  await unmountAll();
  useStore.setState(initial);
  localStorage.clear();
});

async function press(key: string, options: KeyboardEventInit = {}) {
  await act(async () => {
    document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", {
      bubbles: true, cancelable: true, key, ...options,
    }));
  });
}

async function shell() {
  useStore.setState({ stage: "ready", mode: "speech", loadJournal: async () => {} });
  const view = (project: boolean) => <>
    <TopBar />
    <main data-mcp-page={project ? "Speech: Example" : undefined} />
    <Hotkeys />
  </>;
  const { container, rerender } = await mount(view(false));
  const origin = container.querySelector<HTMLButtonElement>('[role="tab"]')!;
  origin.focus();
  return { container, origin, showProject: (open: boolean) => rerender(view(open)) };
}

it("uses changed bindings in the launcher, palette, help and shortcut list and returns focus", async () => {
  const { container, origin } = await shell();
  await act(async () => {
    setBinding("palette", "Ctrl+J");
    setBinding("help", "F6");
    setBinding("shortcuts", "F7");
  });
  expect(container.querySelector('button[title$="(Ctrl+J)"]')).not.toBeNull();
  await press("k", { ctrlKey: true });
  expect(container.querySelector('[role="dialog"]')).toBeNull();
  await press("j", { ctrlKey: true });
  const input = container.querySelector('[role="combobox"]')!;
  expect(document.activeElement).toBe(input);
  expect(container.querySelector('[role="listbox"]')!.textContent).toContain("F6");
  await press("ArrowDown");
  expect(input.getAttribute("aria-activedescendant")).toBe(container.querySelector('[aria-selected="true"][role="option"]')!.id);
  await press("Tab");
  expect(document.activeElement).toBe(input);
  await press("Escape");
  expect(document.activeElement).toBe(origin);
  for (const key of ["F6", "F7"]) {
    await press(key);
    const dialog = container.querySelector('[role="dialog"]')!;
    expect(dialog.contains(document.activeElement)).toBe(true);
    expect(dialog.textContent).toContain("Ctrl+J");
    expect(dialog.textContent).toContain("F7");
    await press("Escape");
    expect(document.activeElement).toBe(origin);
  }
});

it("keeps rare actions reachable in simple mode and runs the selected command only once", async () => {
  setSimpleMode(true);
  const { container } = await shell();
  const launcher = container.querySelector<HTMLButtonElement>('button[title$="(Ctrl+K)"]')!;
  launcher.focus();
  await act(async () => launcher.click());
  const options = [...container.querySelectorAll('[role="option"]')];
  const index = options.findIndex(option => option.textContent?.includes(i18n.t("simple.turnOff")));
  expect(index).toBeGreaterThanOrEqual(0);
  for (let step = 0; step < index; step++) await press("ArrowDown");
  await press("Enter", { isComposing: true });
  await press("Enter", { repeat: true });
  expect(simpleModeOn()).toBe(true);
  const changed = vi.fn();
  window.addEventListener("speech-simple-mode", changed);
  try {
    await press("Enter");
    expect(changed).toHaveBeenCalledTimes(1);
    expect(simpleModeOn()).toBe(false);
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    expect(document.activeElement).toBe(launcher);
  } finally {
    window.removeEventListener("speech-simple-mode", changed);
  }
});

it("offers New only in a project and ignores repeated or already handled presses", async () => {
  const { container, showProject } = await shell();
  const fresh = () => container.querySelector('button[title$="(Ctrl+N)"]');
  expect(fresh()).toBeNull();
  await press("n", { ctrlKey: true });
  expect(useStore.getState().fresh).toBe(initial.fresh);
  await showProject(true);
  expect(fresh()).not.toBeNull();
  document.addEventListener("keydown", event => event.preventDefault(), { once: true });
  await press("n", { ctrlKey: true });
  await press("n", { ctrlKey: true });
  await press("n", { ctrlKey: true, repeat: true });
  expect(useStore.getState().fresh).toBe(initial.fresh + 1);
  await showProject(false);
  expect(fresh()).toBeNull();
});

it("distinguishes unknown progress from a measured zero", async () => {
  const { container } = await shell();
  const progress = { ...initial.progress, stage: "working", msg: "Example" };
  await act(async () => useStore.setState({ progress: { ...progress, pct: null } }));
  const status = container.querySelector('[role="status"]')!;
  expect(status.textContent).toBe("Example");
  await act(async () => useStore.setState({ progress: { ...progress, pct: 0 } }));
  expect(status.textContent).toContain("0%");
});
