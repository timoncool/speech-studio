import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import SampleCapture from "../src/components/performance/SampleCapture";
import { ActingContext, type ActingScope } from "../src/lib/performance/editor";
import type { CaptureDriver } from "../src/lib/performance/transport";
import type { Block } from "../src/lib/speech";
import { mount } from "./support/mounted";

vi.mock("react-i18next", () => ({ useTranslation: () => ({
  i18n: { language: "en" },
  t: (key: string, args?: { target: string }) => args?.target || key,
}) }));
vi.mock("../src/lib/person", () => ({ byPerson: () => true, PERSON_ONLY: {} }));
vi.mock("../src/components/performance/LineReviewEditor", () => ({ default: () => null }));

afterEach(() => { vi.unstubAllGlobals(); });

const control = (name: string) => document.querySelector<HTMLButtonElement>(`[data-sample="${name}"]`)!;
async function click(name: string) {
  await act(async () => { control(name).click(); });
}
async function choose(name: string, value: string) {
  await act(async () => {
    const select = control(name);
    select.value = value;
    select.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

function recording() {
  return {
    cancel: vi.fn(async () => {}),
    stop: vi.fn(async () => 320),
    saveSample: vi.fn(async () => {}),
  };
}

async function open(lineAllowed = true) {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  const first = recording();
  const second = recording();
  const start = vi.fn<CaptureDriver["start"]>().mockResolvedValueOnce(first).mockResolvedValueOnce(second);
  const capture: CaptureDriver = {
    pid: "p", bid: "b", revision: 2, text: "Text", lineAllowed, lineText: "Approved line",
    lineEnabled: false, openLine: vi.fn(), start,
  };
  const scope: ActingScope = { capture, role: null, source: "inherit", linkedTakes: [], actions: [] };
  const block = { id: "b", text: "Text", active: 7, hidden: false } as Block;
  await mount(<ActingContext.Provider value={{ pid: "p", revision: 2, scopes: new Map([["b", scope]]) }}>
    <SampleCapture pid="p" block={block} lang="en" locked={false} />
  </ActingContext.Provider>);
  await click("open");
  return { first, second, start, block };
}

async function draft() {
  await click("permission");
  await click("start");
  await click("stop");
}

it("binds project consent to the chosen line and leaves the active take alone", async () => {
  const { first, start, block } = await open();
  await click("permission");
  await choose("purpose", "line");
  expect(control("start").disabled).toBe(true);
  expect(document.querySelector("[data-mcp-secret]")?.textContent).toBe("Approved line");
  await choose("storage", "project");
  await draft();
  expect(start.mock.calls[0][0]).toEqual({ purpose: "line", storage: "project", lang: "en" });
  expect(control("purpose").disabled).toBe(true);
  expect(control("save").disabled).toBe(true);
  expect(first.saveSample).not.toHaveBeenCalled();
  await click("confirm");
  await click("save");
  expect(first.saveSample.mock.calls).toEqual([[0, 320, true]]);
  expect(document.querySelector('[role="status"]')?.textContent).toBe("uxsample.line");
  expect(block.active).toBe(7);
});

it("discards a draft and requires fresh consent for a separate voice sample", async () => {
  const { first, second, start } = await open();
  await choose("purpose", "line");
  await draft();
  await click("confirm");
  await click("retry");
  expect(first.cancel).toHaveBeenCalledTimes(1);
  expect(control("start").disabled).toBe(true);
  await choose("purpose", "style");
  await draft();
  expect(start.mock.calls[1][0]).toEqual({ purpose: "style", storage: "session", lang: "en" });
  expect(start.mock.calls[1][1]).not.toBe(start.mock.calls[0][1]);
  expect(control("save").disabled).toBe(true);
  await click("confirm");
  await click("save");
  expect(second.saveSample.mock.calls).toEqual([[0, 320, true]]);
  expect(first.saveSample).not.toHaveBeenCalled();
  expect(document.querySelector('[role="status"]')?.textContent).toBe("uxsample.style");
});

it("offers no line control without permission and cancels the live recording on close", async () => {
  const { first, start } = await open(false);
  expect(control("purpose")).toBeNull();
  expect(document.querySelector('[role="dialog"]')?.textContent).toContain("uxsample.style");
  await click("permission");
  await click("start");
  await click("cancel");
  expect(start.mock.calls[0][1].aborted).toBe(true);
  expect(first.cancel).toHaveBeenCalledTimes(1);
  expect(first.saveSample).not.toHaveBeenCalled();
  expect(document.querySelector('[role="dialog"]')).toBeNull();
});
