// @vitest-environment happy-dom
import { act } from "react";
import { afterAll, afterEach, beforeEach, expect, it, vi } from "vitest";
import ProjectEditor from "../src/components/speech/ProjectEditor";
import { api } from "../src/lib/api";
import { openEditor } from "../src/lib/editorBridge";
import i18n from "../src/lib/i18n";
import { setSimpleMode } from "../src/lib/simpleMode";
import { speechApi } from "../src/lib/speech";
import type {} from "../src/locales/additions/r34stages";
import { block, project } from "./support/factories";
import { mount, unmountAll } from "./support/mounted";

vi.hoisted(() => {
  vi.stubGlobal("fetch", async (url: string) => {
    if (url === "/settings/ui-lang") return new Response();
    throw new Error(`Unexpected request: ${url}`);
  });
});

vi.mock("../src/lib/speech", async (importOriginal) => {
  const speech = await importOriginal<typeof import("../src/lib/speech")>();
  return { ...speech, speechApi: { ...speech.speechApi, get: vi.fn(), put: vi.fn() } };
});

beforeEach(() => {
  vi.stubGlobal("__APP_VERSION__", "0.7.0");
  vi.spyOn(api, "jobs").mockResolvedValue({ jobs: [], project_job: null });
  vi.spyOn(api, "voices").mockResolvedValue({ voices: [], broken: [] });
  vi.spyOn(speechApi, "engines").mockResolvedValue({ engines: [] });
  vi.mocked(speechApi.put).mockImplementation(async (_, book) => structuredClone(book));
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "unexpected" });
});

afterEach(async () => {
  await unmountAll();
  vi.useRealTimers();
  localStorage.removeItem("speech-simple-mode");
  vi.restoreAllMocks();
});

afterAll(() => vi.unstubAllGlobals());

function wideEditor() {
  const media = window.matchMedia.bind(window);
  vi.spyOn(window, "matchMedia").mockImplementation(query => {
    const result = media(query);
    if (query === "(min-width: 1280px)") Object.defineProperty(result, "matches", { value: true });
    return result;
  });
}

it("returns to the original panel after an empty review without deleting or voicing the selection", async () => {
  wideEditor();
  vi.useFakeTimers({ toFake: ["requestAnimationFrame", "cancelAnimationFrame"] });
  setSimpleMode(false);
  vi.mocked(speechApi.get).mockResolvedValue(project([
    block("a", "First", [], { review: "fix" }), block("b", "Middle", [], { review: "fix" }),
    block("c", "Last", [], { review: "fix" }),
  ]));
  const { container } = await mount(<ProjectEditor pid="stages" onBack={vi.fn()} />);
  const row = container.querySelector<HTMLElement>("#block-b")!;
  const panel = container.querySelector<HTMLElement>(`aside[aria-label="${i18n.t("speech.blockPanel")}"]`)!;
  act(() => row.click());
  act(() => row.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("speech.blockPanel")}"]`)!.click());
  const close = `button[aria-label="${i18n.t("a11y.close")}"]`;
  expect(panel.querySelector(close)).not.toBeNull();
  const review = container.querySelector<HTMLButtonElement>('[data-book-stage="review"]')!;
  act(() => { review.focus(); review.click(); });
  expect(container.querySelector("#block-b")).toBeNull();
  expect(panel.querySelector(close)).toBeNull();
  expect(panel.querySelector('[role="status"]')?.textContent).toBe(i18n.t("r34stages.filtered"));
  expect(container.querySelector(`[role="toolbar"][aria-label="${i18n.t("speech.selection")}"]`)).toBeNull();
  act(() => { review.dispatchEvent(new KeyboardEvent("keydown", { key: "Delete", bubbles: true, cancelable: true })); });
  expect(openEditor()!.state().selected).toEqual(["b"]);
  const back = panel.querySelector("button")!;
  expect(back.textContent).toBe(i18n.t("r34stages.return"));
  act(() => { back.focus(); back.click(); });
  act(() => { vi.advanceTimersByTime(32); });
  expect(document.activeElement).toBe(container.querySelector("#block-b textarea"));
  expect(panel.querySelector(close)).not.toBeNull();
  expect(openEditor()!.state().selected).toEqual(["b"]);
  expect(openEditor()!.state().blocks).toMatchObject([
    { id: "a", text: "First" }, { id: "b", text: "Middle" }, { id: "c", text: "Last" },
  ]);
  expect(speechApi.synth).not.toHaveBeenCalled();
});

it.each([false, true])("keeps the tools in the header or the narrow menu without duplicates (simple=%s)", async simple => {
  setSimpleMode(simple);
  vi.mocked(speechApi.get).mockResolvedValue(project([block("a", "Text")]));
  const { container } = await mount(<ProjectEditor pid="tools" onBack={vi.fn()} />);
  const tools = container.querySelector(`[role="group"][aria-label="${i18n.t("r34stages.tools")}"]`)!;
  const labels = [i18n.t("search.open"), i18n.t("timeline.open"), i18n.t("speech.dictionary")];
  const buttons = [...tools.querySelectorAll("button")];
  expect(buttons.map(button => button.textContent)).toEqual(simple ? labels.slice(0, 1) : labels);
  expect(buttons.every(button => button.getAttribute("aria-label"))).toBe(true);
  act(() => buttons[0].click());
  expect(buttons[0].getAttribute("aria-pressed")).toBe("true");
  act(() => buttons[0].click());
  act(() => container.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("nav.editorMore")}"]`)!.click());
  const items = [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')];
  for (const label of labels) {
    const matching = items.filter(item => item.textContent === label);
    expect(matching).toHaveLength(1);
    expect(matching[0].classList.contains("md:hidden")).toBe(!simple || label === labels[0]);
  }
  expect(speechApi.synth).not.toHaveBeenCalled();
});

it("keeps a matching panel and the group position while scrolling and editing a long list", async () => {
  wideEditor();
  setSimpleMode(false);
  const observed = new Map<Element, (visible: boolean) => void>();
  const Observer = globalThis.IntersectionObserver;
  vi.spyOn(globalThis, "IntersectionObserver").mockImplementation(class extends Observer {
    private readonly notifyRows: IntersectionObserverCallback;
    constructor(notifyRows: IntersectionObserverCallback, options?: IntersectionObserverInit) {
      super(notifyRows, options);
      this.notifyRows = notifyRows;
    }
    override observe(target: Element) {
      observed.set(target, isIntersecting => this.notifyRows([{ target, isIntersecting } as IntersectionObserverEntry], this));
    }
    override unobserve(target: Element) {
      observed.delete(target);
    }
  });
  vi.mocked(speechApi.get).mockResolvedValue(project(Array.from({ length: 220 }, (_, i) => block(String(i), "Line " + i))));
  const { container } = await mount(<ProjectEditor pid="long" onBack={vi.fn()} />);
  const intersect = (id: string, visible: boolean) => {
    const target = container.querySelector(`#block-${id}`)!;
    expect(observed.has(target)).toBe(true);
    act(() => observed.get(target)!(visible));
  };
  intersect("1", true);
  const row = container.querySelector<HTMLElement>("#block-1")!;
  act(() => row.click());
  act(() => row.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("speech.blockPanel")}"]`)!.click());
  const filter = container.querySelector<HTMLInputElement>(`input[aria-label="${i18n.t("speech.filterSearch")}"]`)!;
  const panel = container.querySelector(`aside[aria-label="${i18n.t("speech.blockPanel")}"]`)!;
  const close = panel.querySelector(`button[aria-label="${i18n.t("a11y.close")}"]`)!;
  expect(close).not.toBeNull();
  const editor = row.querySelector("textarea")!;
  act(() => editor.focus());
  for (const query of ["Line 10", "Line 1"]) {
    act(() => {
      Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(filter, query);
      filter.dispatchEvent(new Event("input", { bubbles: true }));
    });
    expect(container.querySelector("#block-2")).toBeNull();
    expect(container.querySelector("#block-1 textarea")).toBe(editor);
    expect(document.activeElement).toBe(editor);
    expect(close.isConnected).toBe(true);
  }
  act(() => editor.blur());
  const scroll = container.querySelector<HTMLElement>("[data-block-scroll]")!;
  const reveal = vi.spyOn(HTMLElement.prototype, "scrollIntoView");
  act(() => { scroll.scrollTop = 3500; scroll.dispatchEvent(new Event("scroll")); });
  intersect("1", false);
  intersect("10", true);
  expect(close.isConnected).toBe(true);
  expect(container.querySelector("#block-1 textarea")).not.toBeNull();
  expect(container.querySelector("#block-10 textarea")).not.toBeNull();
  act(() => container.querySelector<HTMLInputElement>(`#block-10 input[aria-label="${i18n.t("speech.selectBlock")}"]`)!.click());
  const bar = container.querySelector(`[role="toolbar"][aria-label="${i18n.t("speech.selection")}"]`)!;
  act(() => [...bar.querySelectorAll("button")].find(button => button.textContent === i18n.t("speech.hideShow"))!.click());
  expect(openEditor()!.state().blocks).toEqual(expect.arrayContaining([
    expect.objectContaining({ id: "1", hidden: true }), expect.objectContaining({ id: "10", hidden: true }),
  ]));
  expect(scroll.scrollTop).toBe(3500);
  expect(reveal).not.toHaveBeenCalled();
  expect(speechApi.synth).not.toHaveBeenCalled();
});

it("opens export directly from a short project without running the suggested voice steps", async () => {
  setSimpleMode(true);
  vi.mocked(speechApi.get).mockResolvedValue(project([block("a", "One line")]));
  vi.spyOn(speechApi, "exportCheck").mockResolvedValue({ problems: [] });
  const { container } = await mount(<ProjectEditor pid="short" onBack={vi.fn()} />);
  const nav = container.querySelector(`nav[aria-label="${i18n.t("simple.steps")}"]`)!;
  const steps = [...nav.querySelectorAll("button")];
  expect(steps).toHaveLength(4);
  expect(steps[0].textContent).toContain(i18n.t("prefs.done"));
  expect(steps[1].getAttribute("aria-current")).toBe("step");
  expect(document.getElementById(steps[1].getAttribute("aria-describedby")!)?.textContent)
    .toBe(i18n.t("simple.next_voices"));
  expect(steps.every(step => !step.disabled && step.tabIndex === 0)).toBe(true);
  expect(steps[3].textContent).toContain(i18n.t("simple.step_export"));
  await act(async () => { steps[3].focus(); steps[3].click(); });
  expect(document.querySelector('[role="dialog"][aria-labelledby="ex-title"]')).not.toBeNull();
  expect(speechApi.exportCheck).toHaveBeenCalledTimes(1);
  expect(speechApi.synth).not.toHaveBeenCalled();
});

it("scopes a group edit to nonadjacent rows, undoes it and restores focus on clear", async () => {
  vi.mocked(speechApi.get).mockResolvedValue(project([
    block("a", "First"), block("b", "Middle"), block("c", "Last"),
  ]));
  const { container } = await mount(<ProjectEditor pid="group" onBack={vi.fn()} />);
  const checkbox = (id: string) => container.querySelector<HTMLInputElement>(
    `#block-${id} input[aria-label="${i18n.t("speech.selectBlock")}"]`)!;
  for (const id of ["a", "c"]) act(() => checkbox(id).click());
  const bar = container.querySelector(`[role="toolbar"][aria-label="${i18n.t("speech.selection")}"]`)!;
  const actions = bar.querySelector('[role="group"]')!;
  expect(document.getElementById(actions.getAttribute("aria-describedby")!)?.textContent)
    .toBe(i18n.t("speech.selectedCount", { n: 2 }));
  const visibility = [...actions.querySelectorAll("button")].find(b => b.textContent === i18n.t("speech.hideShow"))!;
  act(() => visibility.click());
  expect(openEditor()!.state().blocks).toMatchObject([{ hidden: true }, { hidden: false }, { hidden: true }]);
  const undo = container.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("speech.undo")}"]`)!;
  act(() => undo.click());
  expect(openEditor()!.state().blocks).toMatchObject([{ hidden: false }, { hidden: false }, { hidden: false }]);
  expect(openEditor()!.state().selected).toEqual(["a", "c"]);
  const clear = bar.querySelector<HTMLButtonElement>(`button[aria-label="${i18n.t("speech.selectNone")}"]`)!;
  act(() => { clear.focus(); clear.click(); });
  expect(bar.isConnected).toBe(false);
  expect(openEditor()!.state().selected).toEqual([]);
  expect(document.activeElement).toBe(checkbox("a"));
});
