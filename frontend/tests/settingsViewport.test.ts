import { act, createElement, useState, type ComponentType, type ReactNode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setUiScale } from "../src/lib/uiScale";

vi.stubGlobal("fetch", vi.fn(async (url: string) => {
  if (url !== "/settings/ui-lang") throw new Error(url);
  return Response.json({});
}));
const { default: i18n, LANGS } = await import("../src/lib/i18n");
vi.unstubAllGlobals();

vi.mock("../src/lib/theme", () => ({ THEMES: ["dark"], savedTheme: () => "dark" }));
vi.mock("../src/lib/voiceGate", () => ({ voiceGateApi: { get: async () => ({ autostart: false }) } }));
vi.mock("../src/lib/simpleMode", () => ({ useSimpleMode: () => false }));
vi.mock("../src/lib/livePlayback", () => ({ livePlaybackEnabled: () => false }));
vi.mock("../src/lib/sfx", () => ({ sfxEnabled: () => false }));
vi.mock("../src/lib/masterVolume", () => ({ masterVolume: () => 0.75, MASTER_VOLUME_EVENT: "volume" }));
vi.mock("../src/components/settings/QualitySection", () => ({ default: () => null }));
vi.mock("../src/components/settings/VoiceGateSection", () => ({ default: () => null }));
vi.mock("../src/components/settings/AboutSection", () => ({ default: () => null }));
vi.mock("../src/components/settings/PrivacySection", () => ({ default: () => null }));
vi.mock("../src/components/settings/ApiSection", () => ({ default: () => null }));

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

type Props = {
  target: string;
  request: number;
  panes: { models: ReactNode; cloud: ReactNode; network: ReactNode; agent?: ReactNode };
  onClose: () => void;
};
const { default: SettingsModal } = await vi.importActual<{ default: ComponentType<Props> }>(
  "../src/components/settings/SettingsModal",
);

function expectClasses(element: Element, ...classes: string[]) {
  expect(Array.from(element.classList)).toEqual(expect.arrayContaining(classes));
}

it("shows themed download progress and a labelled cloud switch without mandatory motion", async () => {
  const id = "silero-vad";
  vi.stubGlobal("__APP_VERSION__", "0.0.0");
  const selection = { tts_provider: "openrouter", or_tts_autocast: "1" };
  vi.stubGlobal("fetch", vi.fn(async (input: string, init?: RequestInit) => {
    const path = new URL(input, location.href).pathname;
    if (path === "/engine/capabilities") return Response.json({ selection });
    if (path === "/engine/openrouter/models") return Response.json({ models: [], refreshed_at: 1 });
    if (path === "/engine/select") {
      const { key, value } = JSON.parse(String(init?.body));
      if (key !== "or_tts_autocast") throw new Error(key);
      selection.or_tts_autocast = value;
      return Response.json(selection);
    }
    if (path === "/setup/catalogue") return Response.json({ revision: 1, status: "current", can_rollback: false });
    if (path !== "/setup/status") throw new Error(path);
    return Response.json({
      components: [{ id, name: "Silero", installed: false, delivery: "download", size: 1024, bytesOnDisk: 0 }],
      ready: true, updates: [], downloadPending: 0, gpu: { cards: [], reason: "no_nvidia" },
      active: { id: "job", ids: [id], status: "downloading", phase: "download", downloaded: 512, total: 1024,
        speedBps: 0, waitingS: 0, parts: [{ id, done: 512, total: 1024 }], startedAt: 1, updatedAt: 1 },
    });
  }));
  const container = document.body.appendChild(document.createElement("div"));
  const root = createRoot(container);
  try {
    const { default: ModelsSection } = await import("../src/components/setup/ModelsSection");
    await act(async () => { root.render(createElement(ModelsSection)); });
    const track = container.querySelector('[data-model="silero-vad"] [role="progressbar"]')!;
    expect(track?.getAttribute("aria-label")).toBe("Silero");
    expect(track.getAttribute("aria-valuenow")).toBe("50");
    expectClasses(track, "bg-[var(--color-border)]");
    expectClasses(track.firstElementChild!, "bg-[var(--color-accent)]", "motion-reduce:transition-none");
    const toggle = Array.from(container.querySelectorAll<HTMLButtonElement>('[role="switch"]'))
      .find(button => document.getElementById(button.getAttribute("aria-labelledby")!)?.textContent === i18n.t("cloud.autocast"));
    expect(toggle?.getAttribute("aria-checked")).toBe("true");
    expect(document.getElementById(toggle!.getAttribute("aria-describedby")!)?.textContent).toBe(i18n.t("cloud.autocastHint"));
    expectClasses(toggle!.firstElementChild!, "bg-[var(--color-on-accent)]", "motion-reduce:transition-none");
    toggle!.focus();
    expect(document.activeElement).toBe(toggle);
    await act(async () => { toggle!.click(); });
    expect(selection.or_tts_autocast).toBe("0");
    expect(toggle!.getAttribute("aria-checked")).toBe("false");
    expectClasses(toggle!.firstElementChild!, "bg-[var(--color-muted)]", "motion-reduce:transition-none");
    expect(document.activeElement).toBe(toggle);
  } finally {
    act(() => root.unmount());
    container.remove();
    vi.unstubAllGlobals();
  }
});

describe("general settings in a zoomed window", () => {
  let container: HTMLElement;
  let root: Root;
  let dialog: HTMLElement;
  let previousScale: string | null;
  let previousZoom: string;
  const onClose = vi.fn();
  const panes = {
    models: "models",
    cloud: createElement("div", { "data-settings-part": "key" }, createElement("input")),
    network: "network",
  };

  async function render(target: string, request: number) {
    await act(async () => { root.render(createElement(SettingsModal, { target, request, panes, onClose })); });
  }

  beforeEach(async () => {
    onClose.mockClear();
    previousScale = localStorage.getItem("speech-studio:uiScale");
    previousZoom = document.documentElement.style.zoom;
    setUiScale(100);
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    await render("interface", 1);
    dialog = container.querySelector<HTMLElement>('[role="dialog"]')!;
  });

  afterEach(() => {
    act(() => { root.unmount(); });
    container.remove();
    if (previousScale === null) localStorage.removeItem("speech-studio:uiScale");
    else localStorage.setItem("speech-studio:uiScale", previousScale);
    document.documentElement.style.zoom = previousZoom;
  });

  it("sizes against the fixed backdrop and lets the entire column scroll at short heights", () => {
    expectClasses(dialog.parentElement!, "fixed", "inset-0", "flex", "items-center", "justify-center");
    expectClasses(dialog, "[container-type:size]", "min-w-0", "min-h-0", "w-[94%]", "max-w-[900px]", "h-[88%]", "max-h-[760px]");
    expect(dialog.outerHTML).not.toMatch(/\d(?:vw|vh)/);
    expect(document.getElementById(dialog.getAttribute("aria-labelledby")!)!.textContent).toBe(i18n.t("prefs.sections.interface"));
    const close = dialog.querySelector(`[aria-label="${i18n.t("prefs.close")}"]`)!;
    expectClasses(close, "shrink-0");
    const body = dialog.querySelector("input[type=range]")!.closest(".overflow-y-auto")!;
    expectClasses(body, "min-w-0", "min-h-0", "flex-1", "[@container(max-height:360px)]:flex-none");
    const column = body.parentElement!;
    expectClasses(column, "overflow-y-auto", "min-h-0", "min-w-0", "overscroll-contain");
    expect(column.firstElementChild!.contains(close)).toBe(true);
    expect(body.nextElementSibling!.querySelector("button")!.textContent).toBe(i18n.t("prefs.done"));
    expectClasses(body.nextElementSibling!, "shrink-0");
    const lastShortcut = body.querySelector("li:last-child")!;
    expectClasses(lastShortcut, "grid", "grid-cols-[minmax(0,1fr)_auto]");
    const [change, reset] = lastShortcut.querySelectorAll("button");
    const action = lastShortcut.firstElementChild!.textContent;
    expectClasses(change, "min-w-0", "wrap-anywhere");
    expect(change.getAttribute("aria-label")).toBe(i18n.t("hotkeys.change", { action }));
    expect(reset.getAttribute("aria-label")).toBe(i18n.t("hotkeys.reset", { keys: change.textContent }));
  });

  it("gives controls a full row when narrow and reserves space for both percentages", expectControlLayout);

  it.each(LANGS)("keeps labelled controls and both percentages at maximum scale in %s", async (language) => {
    const previous = i18n.language;
    vi.stubGlobal("fetch", vi.fn(async () => Response.json({})));
    try {
      await act(async () => { await i18n.changeLanguage(language); });
      act(() => { setUiScale(150); });
      const navigation = dialog.querySelector<HTMLSelectElement>('select:not([id])')!;
      expect(navigation.value).toBe("interface");
      expect(navigation.closest("label")!.textContent).toContain(i18n.t("prefs.title"));
      expect(Array.from(navigation.options, option => option.textContent)).toEqual(
        (["models", "cloud", "quality", "network", "interface", "voicegate", "api", "privacy", "about"] as const)
          .map(id => i18n.t(`prefs.sections.${id}`)));
      const select = dialog.querySelector<HTMLSelectElement>("select[id]")!;
      expect(select.value).toBe(language);
      select.focus();
      const arrow = new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true, cancelable: true });
      act(() => { select.dispatchEvent(arrow); });
      expect(arrow.defaultPrevented).toBe(false);
      expect(document.activeElement).toBe(select);
      expect(onClose).not.toHaveBeenCalled();
      expect(dialog.querySelector<HTMLInputElement>("input[type=range]")!.value).toBe("150");
      expect(document.documentElement.style.zoom).toBe("1.5");
      expectControlLayout();
      act(() => { select.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
      expect(onClose).toHaveBeenCalledTimes(1);
    } finally {
      await act(async () => { await i18n.changeLanguage(previous); });
      vi.unstubAllGlobals();
    }
  });

  function expectControlLayout() {
    const labels = Array.from(dialog.querySelectorAll<HTMLLabelElement>("label[for]"));
    expect(labels).toHaveLength(4);
    for (const label of labels) {
      const row = label.parentElement!;
      expectClasses(row, "grid", "grid-cols-[auto_minmax(0,1fr)]", "@[420px]:grid-cols-[auto_minmax(0,1fr)_auto]");
      const control = row.querySelector<HTMLInputElement | HTMLSelectElement>("select, input")!;
      expect(control.id).toBe(label.htmlFor);
      if (control instanceof HTMLSelectElement) {
        expectClasses(control, "col-span-full", "min-w-0", "max-w-full");
      } else {
        expect(control.type).toBe("range");
        expectClasses(control.parentElement!, "col-span-full", "min-w-0", "flex");
        expectClasses(control, "min-w-0", "flex-1");
        expectClasses(control.nextElementSibling!, "shrink-0", "whitespace-nowrap");
        expect(control.nextElementSibling!.textContent).toBe(control.value + "%");
      }
    }
  }

  it("updates the focused slider and adjacent value in place across scale changes", () => {
    const slider = dialog.querySelector<HTMLInputElement>('input[type="range"]')!;
    slider.focus();
    for (const scale of [90, 120, 150, 100]) {
      act(() => { setUiScale(scale); });
      expect(document.activeElement).toBe(slider);
      expect(dialog.querySelector("input[type=range]")).toBe(slider);
      expect(slider.value).toBe(String(scale));
      expect(slider.nextElementSibling!.textContent).toBe(scale + "%");
    }
    expect(onClose).not.toHaveBeenCalled();
  });

  it("keeps desktop navigation and compact selector synchronized, and refocuses a repeated section:part request", async () => {
    const sidebar = dialog.querySelector("nav")!;
    const sections = dialog.querySelector<HTMLSelectElement>('select:not([id])')!;
    expectClasses(sidebar, "hidden", "@[680px]:flex", "overflow-y-auto");
    expectClasses(sections.closest("label")!, "@[680px]:hidden");
    expectClasses(sections, "focus-visible:outline-2", "focus-visible:outline-[var(--color-accent)]");
    expect(sections.closest("label")!.textContent).toContain(i18n.t("prefs.title"));
    expect(sections.value).toBe("interface");
    expect(sidebar.querySelector('[aria-current="page"]')?.textContent).toBe(i18n.t("prefs.sections.interface"));
    const names = Array.from(sections.options, option => option.value);
    expect(names).toEqual(["models", "cloud", "quality", "network", "interface", "voicegate", "api", "privacy", "about"]);
    sections.focus();
    await act(async () => { sections.value = "about"; sections.dispatchEvent(new Event("change", { bubbles: true })); });
    expect(document.activeElement).toBe(sections);
    expect(sidebar.querySelector('[aria-current="page"]')?.textContent).toBe(i18n.t("prefs.sections.about"));
    await act(async () => { sections.value = "models"; sections.dispatchEvent(new Event("change", { bubbles: true })); });
    expect(document.activeElement).toBe(sections);
    expect(sidebar.querySelector('[aria-current="page"]')?.textContent).toBe(i18n.t("prefs.sections.models"));
    await render("cloud:key", 2);
    expect(sections.value).toBe("cloud");
    const input = dialog.querySelector('[data-settings-part="key"] input')!;
    expect(document.activeElement).toBe(input);
    sections.focus();
    await render("cloud:key", 3);
    expect(document.activeElement).toBe(input);
    expect(onClose).not.toHaveBeenCalled();
  });

  it("keeps keyboard focus on the cloud key in a short window and closes once on Escape", async () => {
    const height = window.innerHeight;
    try {
      window.innerHeight = 320;
      await render("cloud:key", 2);
      const input = dialog.querySelector<HTMLInputElement>('[data-settings-part="key"] input')!;
      expect(document.activeElement).toBe(input);
      act(() => { setUiScale(150); });
      expect(document.documentElement.style.zoom).toBe("1.5");
      expect(document.activeElement).toBe(input);
      const navigation = dialog.querySelector<HTMLSelectElement>('select:not([id])')!;
      navigation.focus();
      expect(document.activeElement).toBe(navigation);
      await render("cloud:key", 3);
      expect(document.activeElement).toBe(input);
      const press = (key: string) => act(() => {
        input.dispatchEvent(new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true }));
      });
      press("a");
      expect(document.activeElement).toBe(input);
      expect(onClose).not.toHaveBeenCalled();
      press("Escape");
      expect(onClose).toHaveBeenCalledTimes(1);
    } finally {
      window.innerHeight = height;
    }
  });

  it("closes on X, Done, Escape or backdrop, but not an inside click", () => {
    dialog.querySelector("h3")!.click();
    expect(onClose).not.toHaveBeenCalled();
    dialog.querySelector<HTMLButtonElement>(`[aria-label="${i18n.t("prefs.close")}"]`)!.click();
    expect(onClose).toHaveBeenCalledTimes(1);
    Array.from(dialog.querySelectorAll("button")).find((button) => button.textContent === i18n.t("prefs.done"))!.click();
    expect(onClose).toHaveBeenCalledTimes(2);
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
    expect(onClose).toHaveBeenCalledTimes(3);
    dialog.parentElement!.click();
    expect(onClose).toHaveBeenCalledTimes(4);
  });
});


it("traps Tab within settings and restores the launcher on Escape", async () => {
  const container = document.body.appendChild(document.createElement("div"));
  const root = createRoot(container);
  function Fixture() {
    const [open, setOpen] = useState(false);
    return createElement("div", null,
      createElement("button", { onClick: () => setOpen(true) }, "launch"),
      open && createElement(SettingsModal, { target: "models", request: 1,
        panes: { models: "models", cloud: "cloud", network: "network", agent: "agent" }, onClose: () => setOpen(false) }));
  }
  try {
    await act(async () => root.render(createElement(Fixture)));
    const launcher = container.querySelector("button")!;
    launcher.focus();
    await act(async () => launcher.click());
    const dialog = container.querySelector<HTMLElement>('[role="dialog"]')!;
    const sections = dialog.querySelector<HTMLSelectElement>('select:not([id])')!;
    expect(Array.from(sections.options, option => option.value)).toContain("agent");
    sections.focus();
    act(() => { sections.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true })); });
    expect(dialog.contains(document.activeElement)).toBe(true);
    act(() => { document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })); });
    await act(async () => { await Promise.resolve(); });
    expect(container.querySelector('[role="dialog"]')).toBeNull();
    expect(document.activeElement).toBe(launcher);
  } finally {
    await act(async () => root.unmount());
    container.remove();
  }
});
