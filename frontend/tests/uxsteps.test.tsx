// @vitest-environment happy-dom
import { act } from "react";
import { afterAll, afterEach, beforeEach, expect, it, vi } from "vitest";
import ProjectEditor from "../src/components/speech/ProjectEditor";
import { api } from "../src/lib/api";
import { openEditor } from "../src/lib/editorBridge";
import i18n from "../src/lib/i18n";
import { setSimpleMode } from "../src/lib/simpleMode";
import { speechApi } from "../src/lib/speech";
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
  localStorage.removeItem("speech-simple-mode");
  vi.restoreAllMocks();
});

afterAll(() => vi.unstubAllGlobals());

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
