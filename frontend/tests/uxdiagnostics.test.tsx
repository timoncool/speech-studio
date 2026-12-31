// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount, unmountAll } from "./support/mounted";
import DiagnosticsPanel from "../src/components/settings/DiagnosticsPanel";

vi.hoisted(() => {
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    if (url !== "/settings/ui-lang" || init.method !== "PUT") throw new Error(`Unexpected fetch: ${url}`);
    return new Response(null, { status: 204 });
  });
});

const requests = vi.hoisted(() => ({
  getCoded: vi.fn(), postCoded: vi.fn(), apiFetch: vi.fn(), BASE: "",
}));
vi.mock("../src/lib/api", () => requests);
vi.mock("../src/lib/voices", () => ({ errorText: (error: Error) => error.message }));
vi.mock("react-i18next", async importOriginal => ({
  ...await importOriginal<typeof import("react-i18next")>(),
  useTranslation: () => ({
    i18n: { language: "en" },
    t: (key: string, params?: { reason?: string }) => params?.reason ? key + ":" + params.reason : key,
  }),
}));

const diagnostics = { text: "local diagnostic text", report: { gpu: null } };

beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("__APP_VERSION__", "1.0.0");
  requests.getCoded.mockResolvedValue(diagnostics);
});

afterEach(async () => {
  await unmountAll();
  vi.restoreAllMocks();
  vi.resetAllMocks();
  vi.unstubAllGlobals();
});

function button(label: string) {
  return Array.from(document.querySelectorAll("button")).find(node => node.textContent === label)!;
}

it("loads on entry and separates refresh and clipboard failures while keeping the last data", async () => {
  let rejectLoad!: (error: Error) => void;
  requests.getCoded.mockReturnValueOnce(new Promise((_, reject) => { rejectLoad = reject; }));
  const write = vi.spyOn(navigator.clipboard, "writeText").mockRejectedValueOnce(new Error("denied")).mockResolvedValue(undefined);
  const { container } = await mount(<DiagnosticsPanel />);
  const refresh = container.querySelector<HTMLButtonElement>('button[aria-label="diag.refresh"]')!;
  expect(requests.getCoded).toHaveBeenCalledWith("/diagnostics");
  expect(refresh.disabled).toBe(true);
  expect(button("diag.copy").disabled).toBe(true);
  expect(button("diag.report").disabled).toBe(false);
  expect(container.textContent).toContain("uxdiagnostics.loading");
  await act(async () => rejectLoad(new Error("offline")));
  expect(container.querySelector('[role="alert"]')?.textContent).toBe("uxdiagnostics.loadError:offline");
  await act(async () => refresh.click());
  expect(container.querySelector("pre")?.textContent).toBe(diagnostics.text);
  expect(container.querySelector('[role="alert"]')).toBeNull();
  expect(write).not.toHaveBeenCalled();
  await act(async () => button("diag.copy").click());
  expect(write).toHaveBeenCalledWith(diagnostics.text);
  requests.getCoded.mockRejectedValueOnce(new Error("timeout"));
  await act(async () => refresh.click());
  expect(container.textContent).toContain("uxdiagnostics.copyError:denied");
  expect(container.textContent).toContain("uxdiagnostics.loadError:timeout");
  await act(async () => button("diag.copy").click());
  expect(container.textContent).toContain("prefs.copied");
  expect(container.querySelector('[role="alert"]')?.textContent).toBe("uxdiagnostics.loadError:timeout");
  expect(requests.postCoded).not.toHaveBeenCalled();
});

it("requires explicit archive and folder choices and restores focus on Escape", async () => {
  const { container } = await mount(<DiagnosticsPanel />);
  const help = container.querySelector("details")!;
  expect(help.open).toBe(false);
  expect(help.textContent).toContain("diag.hint");
  const more = button("uxdiagnostics.more");
  const actions = document.getElementById(more.getAttribute("aria-controls")!)!;
  expect(actions.hidden).toBe(true);
  act(() => more.click());
  expect(actions.hidden).toBe(false);
  expect(actions.contains(button("diag.pack"))).toBe(true);
  expect(actions.contains(button("diag.logs"))).toBe(true);
  expect(requests.postCoded).not.toHaveBeenCalled();
  const path = "C:/example/" + "x".repeat(100) + ".zip";
  requests.postCoded.mockRejectedValueOnce(new Error("disk full")).mockResolvedValueOnce({ path });
  await act(async () => button("diag.pack").click());
  expect(container.querySelector('[role="alert"]')?.textContent).toBe("disk full");
  await act(async () => button("diag.pack").click());
  expect(container.querySelector('[role="alert"]')).toBeNull();
  const logs = button("diag.logs");
  logs.focus();
  act(() => { logs.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
  expect(document.activeElement).toBe(more);
  expect(more.getAttribute("aria-expanded")).toBe("false");
  expect(button("diag.show").closest('[role="status"]')?.textContent).toContain(path);
  expect(button("diag.show").closest("[hidden]")).toBeNull();
  await act(async () => button("diag.show").click());
  act(() => more.click());
  await act(async () => logs.click());
  expect(requests.postCoded.mock.calls).toEqual([
    ["/diagnostics/report", {}], ["/diagnostics/report", {}],
    ["/diagnostics/report/reveal", { path }], ["/diagnostics/logs/reveal", {}],
  ]);
});

it("reopens the report draft without attaching diagnostics or sending anything", async () => {
  await mount(<DiagnosticsPanel />);
  const launcher = button("diag.report");
  launcher.focus();
  await act(async () => launcher.click());
  const draft = document.querySelector("textarea")!;
  expect(draft.value).toBe("");
  const setter = Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!;
  act(() => {
    setter.call(draft, "Playback stopped");
    draft.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", cancelable: true })); });
  expect(document.activeElement).toBe(launcher);
  await act(async () => launcher.click());
  expect(document.querySelector("textarea")?.value).toBe("Playback stopped");
  expect(document.querySelector("form")?.textContent).not.toContain(diagnostics.text);
  expect(requests.apiFetch).not.toHaveBeenCalled();
  expect(requests.postCoded).not.toHaveBeenCalled();
});
