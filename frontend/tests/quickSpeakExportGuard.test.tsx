import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import QuickSpeak from "../src/components/speech/QuickSpeak";
import { speechApi } from "../src/lib/speech";
import { followJob } from "../src/lib/followJob";

vi.mock("../src/lib/followJob", () => ({ followJob: vi.fn() }));
vi.mock("../src/lib/engines", () => ({ useEngines: () => [], isCloudEngine: () => false, refreshEngines: vi.fn(), subscribeEngines: () => () => {} }));
vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key }, DUB_LANGS: [] }));
vi.mock("../src/lib/api", () => ({ ApiError: class extends Error {}, useSpeechChoice: () => ({ engine: "local", blocked: false, data: null, choose: () => true, supported: () => true }) }));
vi.mock("../src/lib/mcpBridge", () => ({ SETTINGS_CHANGED: "settings", useChanged: () => {} }));
vi.mock("../src/lib/cloudConsent", () => ({ askCloud: vi.fn(), CLOUD_ENGINE_NAMES: {} }));
vi.mock("../src/lib/escape", () => ({ useEscapeLayer: () => {} }));
vi.mock("../src/components/FieldDictation", () => ({ default: () => null }));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/components/speech/FileActions", () => ({ default: () => null }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string, data?: Record<string, unknown>) => data ? `${key}:${JSON.stringify(data)}` : key }) }));

let host: HTMLElement;
let root: Root;
const open = vi.fn();
const project = { chapters: [{ blocks: [{ id: "b1" }] }], status: {} };
beforeEach(() => {
  vi.clearAllMocks();
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  vi.spyOn(speechApi, "create").mockResolvedValue({ project_id: "pid", project } as never);
  vi.spyOn(speechApi, "synth").mockResolvedValue({ job_id: "synth" });
  vi.spyOn(speechApi, "exportCheck").mockResolvedValue({ problems: [] });
  vi.spyOn(speechApi, "export").mockResolvedValue({ job_id: "export" });
  vi.spyOn(speechApi, "exportUrl").mockReturnValue("/file.wav");
  vi.mocked(followJob).mockResolvedValue({ file: "file.wav" });
});
afterEach(() => { act(() => root.unmount()); host.remove(); vi.restoreAllMocks(); });
const render = () => act(async () => root.render(createElement(QuickSpeak, { onOpen: open, onClose: vi.fn() })));
const speak = async () => {
  await act(async () => {
    const area = host.querySelector("textarea")!;
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(area, "hello");
    area.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => [...host.querySelectorAll("button")].find((b) => b.textContent?.includes("quick.speak"))!.click());
};

it("retries a busy synthesis without retyping, then skips synthesis for the ready project", async () => {
  vi.mocked(speechApi.synth).mockRejectedValueOnce(new Error("queue busy"));
  await render(); await speak();
  await vi.waitFor(() => expect(host.textContent).toContain("queue busy"));
  expect(speechApi.exportCheck).not.toHaveBeenCalled();
  expect(host.querySelector("textarea")!.value).toBe("hello");
  vi.mocked(speechApi.create).mockResolvedValueOnce({
    project_id: "pid", project: { ...project, status: { b1: { state: "ready" } } },
  } as never);
  await act(async () => [...host.querySelectorAll("button")].find(b => b.textContent === "quick.speak")!.click());
  await vi.waitFor(() => expect(host.querySelector("audio")).not.toBeNull());
  expect(vi.mocked(speechApi.create).mock.calls[1]).toEqual(vi.mocked(speechApi.create).mock.calls[0]);
  expect(speechApi.synth).toHaveBeenCalledTimes(1);
  expect(speechApi.exportCheck).toHaveBeenCalledWith("pid");
  expect(speechApi.export).toHaveBeenCalledWith("pid", "wav");
  expect(host.textContent).not.toContain("queue busy");
});

it("does not check or export when synthesis reports failed blocks and offers project repair", async () => {
  vi.mocked(followJob).mockResolvedValueOnce({ failed: [{ error: "private text must not leak" }] });
  await render(); await speak();
  expect(speechApi.exportCheck).not.toHaveBeenCalled();
  expect(speechApi.export).not.toHaveBeenCalled();
  expect(host.textContent).toContain("projectExportGuard.synthFailed");
  await act(async () => [...host.querySelectorAll("button")].find((b) => b.textContent === "quick.openProject")!.click());
  expect(open).toHaveBeenCalledWith("pid");
  expect(host.textContent).not.toContain("private text must not leak");
});

it("blocks an unsafe fresh preflight and exports only after a clean preflight", async () => {
  vi.spyOn(speechApi, "exportCheck").mockResolvedValueOnce({ problems: [{ block: "b1", state: "stale" }] }).mockResolvedValueOnce({ problems: [] });
  await render(); await speak();
  expect(speechApi.exportCheck).toHaveBeenCalledWith("pid");
  expect(speechApi.export).not.toHaveBeenCalled();
  expect(host.textContent).toContain("projectExportGuard.blocked");
  await speak();
  expect(speechApi.synth).toHaveBeenCalledTimes(2);
  expect(speechApi.export).toHaveBeenCalledTimes(1);
  expect(host.querySelector("audio")).not.toBeNull();
});

it("keeps the project accessible instead of rendering a broken player when the export has no file", async () => {
  vi.mocked(followJob).mockResolvedValueOnce({ failed: [] }).mockResolvedValueOnce({});
  await render(); await speak();
  expect(host.textContent).toContain("projectExportGuard.exportFailed");
  expect(host.querySelector("audio")).toBeNull();
  await act(async () => [...host.querySelectorAll("button")].find((b) => b.textContent === "quick.openProject")!.click());
  expect(open).toHaveBeenCalledWith("pid");
});

it("does not export when the preflight request fails and leaves the project openable", async () => {
  vi.spyOn(speechApi, "exportCheck").mockRejectedValueOnce(new Error("preflight unavailable"));
  await render(); await speak();
  expect(speechApi.exportCheck).toHaveBeenCalledWith("pid");
  expect(speechApi.export).not.toHaveBeenCalled();
  expect(host.textContent).toContain("projectExportGuard.checkFailed");
  await act(async () => [...host.querySelectorAll("button")].find((b) => b.textContent === "quick.openProject")!.click());
  expect(open).toHaveBeenCalledWith("pid");
});
