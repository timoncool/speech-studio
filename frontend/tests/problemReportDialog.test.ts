import { act, createElement, type ComponentType } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { coveringLayerOpen, useEscapeLayer } from "../src/lib/escape";

const apiFetch = vi.hoisted(() => vi.fn());
vi.mock("../src/lib/api", () => ({ apiFetch, BASE: "" }));
vi.mock("../src/lib/links", () => ({ issueReportUrl: () => "#fallback" }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key }) }));

type DialogModule = { default: ComponentType<{ open: boolean; onClose: () => void }> };
const { default: Dialog } = await vi.importActual<DialogModule>("../src/components/settings/ProblemReportDialog.tsx");

const parentClose = vi.fn();
const onClose = vi.fn();
let root: Root;
let container: HTMLElement;

function Parent({ open }: { open: boolean }) {
  useEscapeLayer(parentClose, true, false);
  return createElement(Dialog, { open, onClose });
}

async function render(open: boolean) {
  await act(async () => { root.render(createElement(Parent, { open })); });
}

beforeEach(async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("__APP_VERSION__", "1.0.0");
  apiFetch.mockReset();
  parentClose.mockClear();
  onClose.mockClear();
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
  await render(false);
});

afterEach(async () => {
  await act(async () => { root.unmount(); });
  container.remove();
  vi.unstubAllGlobals();
});

function escape() {
  window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", cancelable: true }));
}

function fill(...values: string[]) {
  const fields = container.querySelectorAll("textarea");
  expect(fields.length).toBe(values.length);
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
  act(() => {
    values.forEach((value, index) => {
      setter.call(fields[index], value);
      fields[index].dispatchEvent(new Event("input", { bubbles: true }));
    });
  });
}

function submit() {
  container.querySelector("form")!.dispatchEvent(new Event("submit", { bubbles: true, cancelable: true }));
}

it("leaves Escape to the parent only while hidden", async () => {
  expect(coveringLayerOpen()).toBe(false);
  escape();
  expect(parentClose).toHaveBeenCalledTimes(1);
  expect(onClose).not.toHaveBeenCalled();
  await render(true);
  expect(coveringLayerOpen()).toBe(true);
  escape();
  expect(onClose).toHaveBeenCalledTimes(1);
  expect(parentClose).toHaveBeenCalledTimes(1);
  await render(false);
  expect(coveringLayerOpen()).toBe(false);
  escape();
  expect(parentClose).toHaveBeenCalledTimes(2);
  expect(onClose).toHaveBeenCalledTimes(1);
});

it("keeps a refused draft through cancellation and starts fresh after success", async () => {
  apiFetch.mockResolvedValueOnce(Response.json({ error: "report_refused" }, { status: 400 }))
    .mockResolvedValueOnce(Response.json({ number: 42, url: "https://example.invalid/42" }))
    .mockResolvedValueOnce(Response.json({ number: 43, url: "https://example.invalid/43" }));
  await render(true);
  act(() => container.querySelectorAll<HTMLButtonElement>('[role="radio"]')[1].click());
  const draft = ["  Add a shortcut  ", "Press F2", "Rename"];
  fill(...draft);
  await act(async () => submit());
  expect(container.querySelector('[role="alert"]')?.textContent).toBe("report.error.refused");
  const cancel = Array.from(container.querySelectorAll("button")).find(button => button.textContent === "common.cancel");
  act(() => cancel!.click());
  expect(onClose).toHaveBeenCalledTimes(1);
  await render(false);
  await render(true);
  expect(container.querySelector('[aria-checked="true"]')?.textContent).toBe("report.kind.idea");
  expect(Array.from(container.querySelectorAll("textarea"), field => field.value)).toEqual(draft);
  await act(async () => submit());
  const link = container.querySelector("a")!;
  expect(link.textContent).toBe("#42");
  expect(link.href).toBe("https://example.invalid/42");
  link.addEventListener("click", event => event.preventDefault());
  act(() => {
    link.click();
    container.querySelector("h2")!.click();
  });
  expect(onClose).toHaveBeenCalledTimes(1);
  act(() => container.querySelector<HTMLButtonElement>('button[aria-label="a11y.close"]')!.click());
  expect(onClose).toHaveBeenCalledTimes(2);
  await render(false);
  await render(true);
  expect(container.querySelector('[aria-checked="true"]')?.textContent).toBe("report.kind.bug");
  expect(Array.from(container.querySelectorAll("textarea"), field => field.value)).toEqual(["", "", ""]);
  expect(container.querySelector('[role="alert"], a[href="https://example.invalid/42"]')).toBeNull();
  fill("Playback stops", "", "");
  await act(async () => submit());
  expect(container.querySelector("a")?.textContent).toBe("#43");
  expect(container.querySelector("a")?.href).toBe("https://example.invalid/43");
  const first = { kind: "idea", what: "Add a shortcut", steps: "Press F2", expected: "Rename" };
  expect(apiFetch.mock.calls.map(([, init]) => JSON.parse(init.body))).toEqual([
    first, first, { kind: "bug", what: "Playback stops" },
  ]);
});

it.each(["done", "background", "Escape"])("blocks actions while pending, then closes once via %s", async action => {
  let resolve!: (response: Response) => void;
  apiFetch.mockReturnValueOnce(new Promise<Response>(finish => { resolve = finish; }));
  await render(true);
  fill("Playback stops", "", "");
  act(() => {
    submit();
    submit();
  });
  const background = container.firstElementChild as HTMLElement;
  act(() => {
    submit();
    container.querySelectorAll("button").forEach(button => button.click());
    background.click();
    escape();
  });
  expect(apiFetch).toHaveBeenCalledTimes(1);
  expect(onClose).not.toHaveBeenCalled();
  expect(parentClose).not.toHaveBeenCalled();
  await act(async () => { resolve(Response.json({ number: 42, url: "https://example.invalid/42" })); });
  expect(container.querySelector("a")?.textContent).toBe("#42");
  act(() => {
    if (action === "Escape") escape();
    else if (action === "background") background.click();
    else container.querySelector<HTMLButtonElement>("button:not([aria-label])")!.click();
  });
  expect(onClose).toHaveBeenCalledTimes(1);
  expect(parentClose).not.toHaveBeenCalled();
});
