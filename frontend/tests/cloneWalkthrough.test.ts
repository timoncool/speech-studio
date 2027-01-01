import { act, createElement, type ComponentType } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import pack from "../src/locales/additions/fk072.json";
import workspace from "../src/locales/additions/uxvoices.json";

const mock = vi.hoisted(() => ({
  voices: vi.fn(), voiceSampleUrl: vi.fn(() => "/sample"), voiceAsrOptions: vi.fn(),
  voiceRefSelect: vi.fn(), voiceRefApply: vi.fn(), voiceImport: vi.fn(), voiceSetTranscript: vi.fn(),
  askCloneTerms: vi.fn(), followJob: vi.fn(), stopPreview: vi.fn(), cancelJob: vi.fn(),
}));
vi.mock("../src/lib/api", () => ({ api: mock }));
vi.mock("../src/lib/voices", () => ({ voiceLabel: (v: { name: string }) => v.name, errorText: (e: Error) => e.message }));
vi.mock("../src/lib/cloudConsent", () => mock);
vi.mock("../src/lib/followJob", () => mock);
vi.mock("../src/lib/voicePreview", () => mock);
vi.mock("../src/lib/engines", () => ({ useEngines: () => [], CLOUD_ENGINES: [], isCloudEngine: () => false }));
vi.mock("../src/lib/deviceStatus", () => ({ useAssignments: () => null }));
vi.mock("../src/lib/deviceTargets", () => ({}));
vi.mock("../src/lib/settingsNav", () => ({}));
vi.mock("../src/store", () => ({ useStore: () => null }));
vi.mock("../src/components/shell/VoiceTransferArticle", () => ({ default: () => null }));
vi.mock("react-i18next", async () => {
  const { bundles } = await import("../src/locales/additions");
  const i18n = (await import("i18next")).createInstance();
  await i18n.init({ lng: "en", resources: { en: { translation: bundles.en } } });
  return { useTranslation: () => ({ i18n, t: i18n.t }) };
});
const { default: Guide } = await vi.importActual<{ default: ComponentType<{ onSaved: () => void }> }>("../src/components/voices/CloneWalkthrough");
const { default: Help } = await vi.importActual<{ default: ComponentType<{ onClose: () => void }> }>("../src/components/shell/HelpModal");

const labels = { ...pack.en.cloneGuide, title: workspace.en.uxvoices.sample };
const voices = ["Alpha", "Beta"].map(name => ({
  name, revision: name, audio_revision: name, card: { consent: "own", kind: "clone" }, transcript: name,
}));
const saved = vi.fn();
const network = vi.fn();
const mic = vi.fn();
let host: HTMLDivElement;
let root: Root;
beforeEach(() => {
  vi.resetAllMocks();
  vi.stubGlobal("fetch", network);
  Object.defineProperty(navigator, "mediaDevices", { configurable: true, value: { getUserMedia: mic } });
  vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {});
  vi.spyOn(HTMLMediaElement.prototype, "load").mockImplementation(() => {});
  mock.voices.mockResolvedValue({ voices });
  mock.voiceAsrOptions.mockResolvedValue({ models: [{ id: "local" }] });
  mock.voiceRefSelect.mockResolvedValue({ job_id: "job" });
  mock.cancelJob.mockResolvedValue({ status: "cancelled" });
  mock.askCloneTerms.mockResolvedValue(true);
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
});
afterEach(() => {
  act(() => root.unmount());
  host.remove();
  Reflect.deleteProperty(navigator, "mediaDevices");
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  expect(network).not.toHaveBeenCalled();
  expect(mic).not.toHaveBeenCalled();
});
const button = (text: string) => Array.from(document.querySelectorAll("button")).find(b => b.textContent?.includes(text))!;
const click = async (element: HTMLElement) => { await act(async () => element.click()); };
const check = (index: number) => click(document.querySelectorAll<HTMLInputElement>('[type="checkbox"]')[index]);
const edit = (selector: string, value: string) => {
  const field = document.querySelector<HTMLInputElement>(selector)!;
  act(() => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), "value")!.set!.call(field, value);
    field.dispatchEvent(new Event(selector === "select" ? "change" : "input", { bubbles: true }));
  });
};
async function start() {
  act(() => root.render(createElement(Guide, { onSaved: saved })));
  await click(button(labels.title));
  edit("select", "Alpha");
  await check(0);
}

it("opens from Help, releases the file preview, restores focus and resumes manual input after refusal", async () => {
  const revoke = vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => {});
  vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:preview");
  const close = vi.fn();
  act(() => root.render(createElement(Help, { onClose: close })));
  expect(host.textContent).not.toContain("ses klonlamayı");
  const engineTab = host.querySelectorAll<HTMLButtonElement>("nav button")[1];
  await click(engineTab);
  expect(engineTab.getAttribute("aria-current")).toBe("page");
  const trigger = button(labels.title);
  await click(trigger);
  const input = document.querySelector<HTMLInputElement>('input[type="file"]')!;
  Object.defineProperty(input, "files", { value: [new File(["sample"], "sample.wav")] });
  act(() => { input.dispatchEvent(new Event("change", { bubbles: true })); });
  const player = document.querySelector("audio")!;
  edit("textarea", "manual");
  edit("input:not([type])", "New");
  await check(0);
  await check(1);
  mock.askCloneTerms.mockResolvedValueOnce(false);
  await click(button(labels.save));
  expect(mock.voiceImport).not.toHaveBeenCalled();
  expect(mock.voiceRefSelect).not.toHaveBeenCalled();
  act(() => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
  expect(player.pause).toHaveBeenCalled();
  expect(revoke).toHaveBeenCalledWith("blob:preview");
  expect(close).not.toHaveBeenCalled();
  expect(document.activeElement).toBe(trigger);
  await click(trigger);
  expect(document.querySelector("textarea")!.value).toBe("manual");
  await check(0);
  await check(1);
  mock.voiceImport.mockResolvedValue({ names: ["New"] });
  mock.voices.mockResolvedValue({ voices: [{ name: "New", revision: "new" }] });
  mock.voiceSetTranscript.mockRejectedValueOnce(new Error("retry"));
  await click(button(labels.save));
  expect(document.querySelector('[role="alert"]')?.textContent).toBe("retry");
  await click(button(labels.retry));
  expect(mock.voiceImport).toHaveBeenCalledTimes(1);
  expect(mock.voiceSetTranscript).toHaveBeenLastCalledWith("New", "manual", "new");
});

it("keeps manual edits after ASR failure and ignores a late result for a different recording", async () => {
  await start();
  edit("textarea", "edit");
  mock.followJob.mockRejectedValueOnce(new Error("offline"));
  await click(button("Recognize and find clips"));
  expect(document.querySelector('[role="alert"]')?.textContent).toBe("offline");
  expect(document.querySelector("textarea")!.value).toBe("edit");
  let resolve!: (value: unknown) => void;
  mock.followJob.mockReturnValueOnce(new Promise(done => { resolve = done; }));
  await click(button("Recognize and find clips"));
  edit("select", "Beta");
  expect(mock.cancelJob).toHaveBeenCalledWith("job");
  await act(async () => resolve({ ...voices[0], target_revision: "Alpha", source: "current", candidates: [{ text: "late" }] }));
  expect(document.querySelector("textarea")!.value).toBe("Beta");
  expect(document.body.textContent).not.toContain("late");
  expect(mock.voiceImport).not.toHaveBeenCalled();
  expect(mock.voiceRefApply).not.toHaveBeenCalled();
});

it("reviews a local candidate before explicitly saving a separate variant once", async () => {
  await start();
  mock.followJob.mockResolvedValue({ ...voices[0], target_revision: "Alpha", source: "current",
    candidates: [{ start: 1, end: 4, text: "candidate" }] });
  await click(button("Recognize and find clips"));
  await click(button("candidate"));
  expect(document.querySelector("audio")!.src).toContain("#t=1,4");
  edit("textarea", "corrected");
  edit("input:not([type])", "New");
  expect(button(labels.save).disabled).toBe(true);
  expect(mock.voiceRefApply).not.toHaveBeenCalled();
  await check(1);
  mock.voiceRefApply.mockResolvedValue({ voice: { name: "New", revision: "new" } });
  await act(async () => {
    button(labels.save).click();
    button(labels.save).click();
  });
  expect(mock.voiceRefApply).toHaveBeenCalledTimes(1);
  expect(mock.voiceRefApply).toHaveBeenCalledWith("Alpha", 1, 4, expect.objectContaining({ keep_as: "New", job_id: "job", index: 0 }));
  expect(mock.voiceSetTranscript).toHaveBeenCalledWith("New", "corrected", "new");
  expect(saved).toHaveBeenCalledTimes(1);
});
