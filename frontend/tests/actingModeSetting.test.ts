import { act, createElement } from "react";
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { ActingSnapshot } from "../src/acting-editor";
import { mount } from "./support/mounted";

const transport = vi.fn(async (url: string) => {
  if (url === "/settings/ui-lang") return Response.json({});
  if (url.endsWith("/voice-gate")) return Response.json({ autostart: false });
  throw new Error("Unexpected request");
});
vi.stubGlobal("fetch", transport);
const { default: InterfaceSection } = await import("../src/components/settings/InterfaceSection");
const { useStore } = await import("../src/store");
const bridge = await import("../src/acting-editor");
const { actingEditorUrl } = await import("../src/lib/performance/actingSettings");
const { default: i18n } = await import("../src/lib/i18n");
const { PROJECT_KEY, openProjectId } = await import("../src/lib/openProject");
await i18n.changeLanguage("en");

const off = { m1: false, m2: false };
const on = { m1: true, m2: false };
const initial = { supported: on, current: off, pending: off, restart_required: false };
const saved = { ...initial, pending: on, restart_required: true };
const read = vi.fn<() => Promise<ActingSnapshot>>();
const save = vi.fn<(value: typeof off) => Promise<ActingSnapshot>>();
const restart = vi.fn<() => Promise<boolean>>();

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return { promise, resolve };
}

beforeEach(() => {
  useStore.setState({ stage: "ready", mode: "speech" });
  read.mockReset().mockResolvedValue(initial);
  save.mockReset().mockResolvedValue(saved);
  restart.mockReset().mockResolvedValue(true);
  transport.mockClear();
});
afterAll(() => { vi.unstubAllGlobals(); });

async function open() {
  const view = await mount(createElement(InterfaceSection));
  const panel = () => view.container.querySelector<HTMLElement>('[data-settings-part="acting"]');
  const switches = () => Array.from(panel()!.querySelectorAll<HTMLButtonElement>('[role="switch"]'));
  const retry = () => panel()!.querySelector<HTMLButtonElement>('[role=alert] button')!;
  const button = () => panel()?.querySelector<HTMLButtonElement>('[data-restart]');
  return { ...view, panel, switches, retry, button };
}

it.each(["/", "/portable/studio/", "/portable/studio/index.html?mode=speech#settings"])(
  "resolves the production editor alongside the frontend at %s",
  path => {
    const previous = window.location.href;
    try {
      window.history.replaceState(null, "", path);
      const preload = document.createElement("link");
      preload.rel = "modulepreload";
      preload.href = "./assets/acting-editor.js";
      expect(actingEditorUrl()).toBe(preload.href);
    } finally {
      window.history.replaceState(null, "", previous);
    }
  },
);

it("web cannot write", async () => {
  expect((await open()).panel()).toBeNull();
  expect(transport.mock.calls.every(([url]) => url.endsWith("/voice-gate"))).toBe(true);
});

describe("desktop", () => {
  beforeAll(() => { bridge.connectActing({ read, save, restart }); });

  it("M1 only, explicit restart", async () => {
    const view = await open();
    expect(read).toHaveBeenCalledTimes(1);
    expect(save).not.toHaveBeenCalled();
    const [first, second] = view.switches();
    expect(second.disabled).toBe(true);
    second.click();
    first.focus();
    await act(async () => first.click());
    expect(save.mock.calls).toEqual([[on]]);
    expect(first.getAttribute("aria-checked")).toBe("true");
    expect(document.activeElement).toBe(first);
    expect(view.button()).toBeTruthy();
    expect(restart).not.toHaveBeenCalled();
    save.mockResolvedValueOnce(initial);
    await act(async () => first.click());
    expect(save.mock.calls).toEqual([[on], [off]]);
    expect(view.button()).toBeNull();
  });

  it("Live cannot write", async () => {
    useStore.setState({ mode: "talk" });
    expect((await open()).panel()).toBeNull();
    expect(read).not.toHaveBeenCalled();
    expect(save).not.toHaveBeenCalled();
  });

  it.each(["acting_window_only", "404"])("read refused: %s", async cause => {
    read.mockRejectedValueOnce(cause);
    const view = await open();
    expect(view.switches()).toHaveLength(0);
    expect(view.panel()!.textContent).not.toContain(cause);
    await act(async () => view.retry().click());
    expect(view.switches()[0].disabled).toBe(false);
    expect(save).not.toHaveBeenCalled();
  });

  it("denied PUT locks edits until successful read", async () => {
    save.mockRejectedValueOnce(new Error("acting_window_only"));
    const view = await open();
    const [first] = view.switches();
    await act(async () => first.click());
    expect(first.disabled).toBe(true);
    read.mockRejectedValueOnce("acting_unavailable");
    await act(async () => view.retry().click());
    expect(first.disabled).toBe(true);
    await act(async () => view.retry().click());
    expect(first.disabled).toBe(false);
    expect(save).toHaveBeenCalledTimes(1);
    expect(read).toHaveBeenCalledTimes(3);
  });

  it("retry without leaks or duplicate mouse and keyboard actions", async () => {
    save.mockRejectedValueOnce("sensitive-detail").mockRejectedValueOnce("acting_write");
    const view = await open();
    const [first] = view.switches();
    const click = (button: HTMLButtonElement, detail: number) => act(async () => {
      button.dispatchEvent(new MouseEvent("click", { bubbles: true, detail }));
    });
    await click(first, 1);
    expect(first.getAttribute("aria-checked")).toBe("false");
    expect(view.panel()!.textContent).not.toContain("sensitive-detail");
    await click(view.retry(), 1);
    await click(view.retry(), 2);
    expect(save.mock.calls).toEqual([[on], [on]]);
    await click(view.retry(), 0);
    expect(first.getAttribute("aria-checked")).toBe("true");
    expect(view.retry()).toBeNull();
    expect(transport.mock.calls.every(([url]) => url.endsWith("/voice-gate"))).toBe(true);
    save.mockResolvedValueOnce(initial);
    await click(first, 1);
    await click(first, 2);
    const held = new KeyboardEvent("keydown", { key: "Enter", repeat: true, bubbles: true, cancelable: true });
    expect(first.dispatchEvent(held)).toBe(false);
    expect(save.mock.calls).toEqual([[on], [on], [on], [off]]);
  });

  it("late reads after close and departure cannot replace a save", async () => {
    const closed = deferred<ActingSnapshot>();
    const previous = deferred<ActingSnapshot>();
    read.mockReturnValueOnce(closed.promise).mockReturnValueOnce(previous.promise);
    const old = await open();
    expect(old.container.querySelector('section[aria-busy="true"] [role="status"]')).not.toBeNull();
    await old.unmount();
    const view = await open();
    await act(async () => {
      useStore.setState({ mode: "talk" });
      useStore.setState({ mode: "speech" });
    });
    expect(read).toHaveBeenCalledTimes(3);
    await act(async () => view.switches()[0].click());
    await act(async () => { previous.resolve(initial); closed.resolve(initial); });
    expect(view.switches()[0].getAttribute("aria-checked")).toBe("true");
  });

  it.each(["offline", "talk"])("return after %s waits for native save", async leave => {
    const pending = deferred<ActingSnapshot>();
    save.mockReturnValueOnce(pending.promise);
    const view = await open();
    const [first] = view.switches();
    await act(async () => { first.click(); first.click(); });
    expect(first.disabled).toBe(true);
    expect(first.getAttribute("aria-checked")).toBe("false");
    await act(async () => {
      useStore.setState(leave === "talk" ? { mode: "talk" } : { stage: "offline" });
      useStore.setState({ mode: "speech", stage: "ready" });
    });
    expect(read).toHaveBeenCalledTimes(1);
    expect(view.panel()).toBeNull();
    if (leave === "talk") read.mockResolvedValueOnce(saved);
    await act(async () => pending.resolve(saved));
    expect(read).toHaveBeenCalledTimes(2);
    expect(view.switches()[0].getAttribute("aria-checked")).toBe(String(leave === "talk"));
    expect(save.mock.calls).toEqual([[on]]);
  });

  it("interface:acting focuses after load and Escape closes without saving", async () => {
    const { default: SettingsModal } = await import("../src/components/settings/SettingsModal");
    const pending = deferred<ActingSnapshot>();
    read.mockReturnValueOnce(pending.promise);
    const closed = vi.fn();
    const view = await mount(createElement(SettingsModal, {
      target: "interface:acting", request: 1, panes: { models: null, cloud: null, network: null }, onClose: closed,
    }));
    const selector = '[data-settings-part="acting"] [role="switch"]';
    expect(view.container.querySelector(selector)).toBeNull();
    await act(async () => pending.resolve(initial));
    const first = view.container.querySelector(selector)!;
    await vi.waitFor(() => expect(document.activeElement === first).toBe(true));
    await act(async () => {
      first.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    });
    expect(closed).toHaveBeenCalledTimes(1);
    expect(save).not.toHaveBeenCalled();
  });

  it("keyboard focus and long labels in six locales", async () => {
    read.mockResolvedValueOnce(saved);
    const view = await open();
    view.container.style.width = "240px";
    const [first] = view.switches();
    first.focus();
    const labels = new Set();
    for (const lang of ["pt", "es", "fr", "ru", "zh", "en"]) {
      await act(async () => { await i18n.changeLanguage(lang); });
      expect(view.panel()!.classList.contains("wrap-anywhere")).toBe(true);
      expect(document.getElementById(first.getAttribute("aria-labelledby")!)!.textContent).toContain("M1");
      expect(document.getElementById(first.getAttribute("aria-describedby")!)!.textContent).toBeTruthy();
      expect(document.activeElement).toBe(first);
      expect(view.panel()!.textContent).not.toContain("fk033Prefs");
      labels.add(view.button()!.textContent);
    }
    expect(labels.size).toBe(6);
  });

  async function book() {
    const { ActingRestartGuard } = await import("../src/components/speech/EditorView");
    const flushStrict = vi.fn(async () => {});
    const model = {
      pid: "Book1", project: {}, flushStrict, isDiagnosticCurrent: () => true, diagnosticActivity: { isBusy: () => false },
      error: null, conflict: null, saving: false, dirty: 0, job: null, stoppingJob: null, jobError: null, synthQueue: [],
      playing: null, currentBook: null, fragment: null, comparing: null, stressing: null, asking: null, enriched: null,
      unlinkDialog: null, recast: null, pendingAutoplay: false, castOpen: false, searching: false,
      exporting: false, casting: false, picking: false, splitting: false, enriching: false, spelling: false, dictionary: false,
      textDialog: false, timelineOpen: false, musicOpen: false, history: false, quality: false, linting: false, settings: false,
    };
    const guard = (changes: object) => createElement(ActingRestartGuard, {
      model: { ...model, ...changes } as unknown as import("../src/components/speech/ProjectEditor").EditorModel,
    });
    const view = await mount(guard({}));
    return { flushStrict, change: (changes: object) => view.rerender(guard(changes)) };
  }

  it("unknown owner blocks restart", async () => {
    read.mockResolvedValueOnce(saved);
    const view = await open();
    await act(async () => view.button()!.click());
    expect(restart).not.toHaveBeenCalled();
    expect(view.panel()!.querySelector('[role=alert]')).toBeTruthy();
    expect(bridge.canRestartActing()).toBe(false);
  });

  it("restart permission denied locks edits until recheck", async () => {
    await book();
    read.mockResolvedValueOnce(saved);
    restart.mockRejectedValueOnce(new Error("acting_window_only"));
    const view = await open();
    await act(async () => view.button()!.click());
    expect(view.button()!.disabled).toBe(true);
    expect(view.switches()[0].disabled).toBe(true);
    expect(view.panel()!.textContent).not.toContain("acting_window_only");
    await act(async () => view.retry().click());
    expect(view.button()).toBeNull();
    expect(restart).toHaveBeenCalledTimes(1);
    expect(save).not.toHaveBeenCalled();
  });

  it("closing settings during flush cancels the restart request", async () => {
    const editor = await book();
    const pending = deferred<void>();
    editor.flushStrict.mockReturnValueOnce(pending.promise);
    read.mockResolvedValueOnce(saved);
    const view = await open();
    await act(async () => view.button()!.click());
    await view.unmount();
    await act(async () => pending.resolve());
    expect(restart).not.toHaveBeenCalled();
  });

  it("restart checks dirty data, active work and project change across flush", async () => {
    const editor = await book();
    read.mockResolvedValueOnce(saved);
    const view = await open();
    for (const change of [{ dirty: 1 }, { saving: true }, { job: {} }, { dirty: undefined }, { isDiagnosticCurrent: () => false }]) {
      await editor.change(change);
      await act(async () => view.button()!.click());
    }
    expect(editor.flushStrict).not.toHaveBeenCalled();
    for (const change of [{ dirty: 1 }, { job: {} }, { pid: "Book2" }]) {
      await editor.change({});
      const pending = deferred<void>();
      editor.flushStrict.mockReturnValueOnce(pending.promise);
      await act(async () => view.button()!.click());
      await editor.change(change);
      await act(async () => pending.resolve());
      expect(view.panel()!.querySelector('[role=alert]')).toBeTruthy();
    }
    expect(editor.flushStrict).toHaveBeenCalledTimes(3);
    expect(restart).not.toHaveBeenCalled();
  });

  it("native check revalidates during confirmation", async () => {
    const editor = await book();
    const pending = deferred<boolean>();
    restart.mockReturnValueOnce(pending.promise);
    read.mockResolvedValueOnce(saved);
    const view = await open();
    await act(async () => view.button()!.click());
    expect(bridge.canRestartActing()).toBe(true);
    await editor.change({ saving: true });
    expect(bridge.canRestartActing()).toBe(false);
    await act(async () => pending.resolve(false));
  });

  it("restart denied, cancelled, retried once; next start keeps book", async () => {
    const editor = await book();
    localStorage.setItem(PROJECT_KEY.speech, "Book1");
    try {
      const view = await open();
      await act(async () => view.switches()[0].click());
      expect(view.panel()!.textContent).toContain("Now: off");
      expect(editor.flushStrict).not.toHaveBeenCalled();
      editor.flushStrict.mockRejectedValueOnce(new Error("private"));
      await act(async () => view.button()!.click());
      expect(restart).not.toHaveBeenCalled();
      restart.mockRejectedValueOnce("private").mockResolvedValueOnce(false);
      await act(async () => view.button()!.click());
      expect(view.panel()!.textContent).not.toContain("private");
      expect(view.panel()!.querySelector('[role=alert]')).toBeTruthy();
      await act(async () => view.button()!.click());
      expect(view.panel()!.textContent).toContain("Restart cancelled");
      expect(view.panel()!.querySelector('[role=alert]')).toBeNull();
      const button = view.button()!;
      await act(async () => { button.click(); button.click(); });
      expect(button.disabled).toBe(true);
      expect(view.panel()!.textContent).toContain("Restart requested");
      expect(editor.flushStrict).toHaveBeenCalledTimes(4);
      expect(restart).toHaveBeenCalledTimes(3);
      expect(bridge.canRestartActing()).toBe(false);
      expect(openProjectId("speech")).toBe("Book1");
      await view.unmount();
      read.mockResolvedValueOnce({ ...initial, current: on, pending: on });
      const next = await open();
      expect(next.panel()!.textContent).toContain("Now: on");
      expect(next.button()).toBeNull();
      expect(openProjectId("speech")).toBe("Book1");
    } finally {
      localStorage.removeItem(PROJECT_KEY.speech);
    }
  });
});
