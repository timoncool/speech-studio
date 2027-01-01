// @vitest-environment happy-dom
import "./support/initialLanguage";
import { act, StrictMode } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import ListeningHome from "../src/components/listening/ListeningHome";
import i18n from "../src/lib/i18n";
import * as person from "../src/lib/person";

vi.mock("../src/lib/followJob", () => ({ followJob: vi.fn().mockResolvedValue(undefined) }));

const language = i18n.language;
const requests: string[] = [];
let uploadResponse: Promise<Response>;
const writes: { path: string; body: unknown }[] = [];
const unexpected: string[] = [];
const folder = "D:/media/" + "long-name-".repeat(12);
const settings = { engine: "", lang: "auto" };
const watch = { config: { ...settings, folder: "", keep: false }, items: [], on: false };

beforeEach(() => {
  localStorage.clear();
  requests.length = 0;
  uploadResponse = Promise.resolve(Response.json({ pid: "sample", project: { settings } }));
  writes.length = 0;
  unexpected.length = 0;
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", async (url: string, init: RequestInit = {}) => {
    const path = new URL(url, "http://localhost").pathname;
    requests.push(`${init.method ?? "GET"} ${path}`);
    if (init.method && init.method !== "GET") {
      writes.push({ path, body: typeof init.body === "string" ? JSON.parse(init.body) : init.body });
    }
    switch (path) {
      case "/settings/ui-lang": return Response.json({});
      case "/engine/capabilities": return Response.json({ asr_engines: ["parakeet"], engine_capabilities: { schema: 1, routes: [] } });
      case "/projects": return Response.json({ projects: [] });
      case "/url/tool": return Response.json({ installed: true });
      case "/url/fetches": return Response.json({ fetches: [] });
      case "/record/devices": return Response.json({ devices: ["mic"] });
      case "/setup/status": return Response.json({ active: null });
      case "/setup/catalogue": return Response.json({});
      case "/listen/subtitle-rules": return Response.json({ rules: [] });
      case "/listen/watch": return Response.json(watch);
      case "/listen/upload": return uploadResponse;
      case "/listen/sample/transcribe": return Response.json({ job_id: "job" });
      case "/listen/sample/export": return Response.json({ file: "sample.txt", text: "Local transcript" });
      case "/pick-folder": return Response.json({ dir: folder });
      case "/listen/record/start": return Response.json({ pid: "recording" });
      case "/listen/record/stop": return Response.json({ pid: "recording", project: { settings } });
      default:
        unexpected.push(path);
        throw new Error(path);
    }
  });
});

afterEach(async () => {
  if (i18n.language !== language) await act(async () => { await i18n.changeLanguage(language); });
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  localStorage.clear();
  expect(unexpected).toEqual([]);
});

function button(root: Element, label: string) {
  const found = [...root.querySelectorAll("button")].find(item => item.textContent === label);
  expect(found).toBeTruthy();
  return found!;
}

async function click(element: HTMLElement) {
  await act(async () => element.click());
}

function labelParts(control: HTMLButtonElement) {
  return control.getAttribute("aria-labelledby")!.split(" ").map(id => document.getElementById(id)?.textContent);
}

it.each(["quick", "editor"])("shows the %s outcome and submits a single file once", async mode => {
  const open = vi.fn();
  const { container } = await mount(<ListeningHome onOpen={open} />);
  const quick = button(container, i18n.t("listen.quickTitle"));
  expect(labelParts(quick)).toEqual([i18n.t("listen.quickTitle"), i18n.t("r34quickasr.text")]);
  if (mode === "quick") {
    await click(quick);
    const outside = [...container.querySelectorAll("button")].filter(item => !item.closest('[role="dialog"]'));
    expect(outside.map(item => item.textContent)).not.toContain(i18n.t("listen.pickFile"));
    expect(container.querySelector('[role="tabpanel"] input[type="file"]')).toBeNull();
    expect(container.querySelectorAll('input[type="file"]')).toHaveLength(1);
    expect(button(container.querySelector('[role="dialog"]')!, i18n.t("listen.quickPick")).disabled).toBe(false);
  }
  const pick = button(container, i18n.t(mode === "quick" ? "listen.quickPick" : "listen.pickFile"));
  if (mode === "quick") {
    expect(pick.getAttribute("aria-label")).toBe(`${i18n.t("listen.quickPick")} — ${i18n.t("r34quickasr.text")}`);
    expect(document.getElementById(pick.getAttribute("aria-describedby")!)?.textContent).toBe(i18n.t("r34quickasr.output"));
  } else {
    expect(labelParts(pick)).toEqual([i18n.t("listen.pickFile"), i18n.t("r34quickasr.project")]);
  }
  expect(pick.disabled).toBe(false);
  const input = container.querySelector<HTMLInputElement>('input[type="file"]')!;
  const activate = vi.spyOn(input, "click");
  const settled = requests.slice();
  pick.focus();
  await click(pick);
  expect(activate).toHaveBeenCalledTimes(1);
  expect(requests).toEqual(settled);
  expect(open).not.toHaveBeenCalled();
  let finishUpload!: (response: Response) => void;
  uploadResponse = new Promise(resolve => { finishUpload = resolve; });
  const file = new File(["sample"], "sample.wav", { type: "audio/wav" });
  await act(async () => {
    Object.defineProperty(input, "files", { value: [file] });
    input.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(pick.disabled).toBe(true);
  await click(pick);
  expect(activate).toHaveBeenCalledTimes(1);
  expect(writes.map(call => call.path)).toEqual(["/listen/upload"]);
  expect((writes[0].body as FormData).get("file")).toMatchObject({ name: file.name });
  await act(async () => finishUpload(Response.json({ pid: "sample", project: { settings } })));
  if (mode === "quick") {
    expect(writes.map(call => call.path)).toEqual(["/listen/upload", "/listen/sample/transcribe", "/listen/sample/export"]);
    expect(writes[2].body).toEqual({ format: "txt", speakers: true, times: true });
    expect(container.querySelector('[role="dialog"]')?.textContent).toContain("Local transcript");
    expect(open).not.toHaveBeenCalled();
    await click(button(container, i18n.t("listen.quickOpen")));
  } else {
    expect(writes.map(call => call.path)).toEqual(["/listen/upload"]);
  }
  expect(open).toHaveBeenCalledExactlyOnceWith("sample");
});

it.each(["quick", "editor"])("cancels the %s picker without requests when both labels are identical", async mode => {
  await i18n.changeLanguage("ru");
  expect(i18n.t("listen.quickPick")).toBe(i18n.t("listen.pickFile"));
  const open = vi.fn();
  const { container } = await mount(<ListeningHome onOpen={open} />);
  if (mode === "quick") await click(button(container, i18n.t("listen.quickTitle")));
  const scope = container.querySelector(mode === "quick" ? '[role="dialog"]' : '[role="tabpanel"]')!;
  const pick = button(scope, i18n.t("listen.pickFile"));
  const input = scope.querySelector<HTMLInputElement>('input[type="file"]')!;
  const activate = vi.spyOn(input, "click");
  const settled = requests.slice();
  pick.focus();
  await click(pick);
  expect(activate).toHaveBeenCalledTimes(1);
  await act(async () => { input.dispatchEvent(new Event("cancel", { bubbles: true })); });
  expect(document.activeElement).toBe(pick);
  expect(pick.disabled).toBe(false);
  expect(requests).toEqual(settled);
  expect(open).not.toHaveBeenCalled();
});

it.each([false, true])("cancels quick selection and returns focus without saving the draft language or submitting (StrictMode: %s)", async strict => {
  const saved = JSON.stringify({ ...settings, lang: "fr" });
  localStorage.setItem("listen.start", saved);
  const open = vi.fn();
  const home = <ListeningHome onOpen={open} />;
  const { container } = await mount(strict ? <StrictMode>{home}</StrictMode> : home);
  const quick = button(container, i18n.t("listen.quickTitle"));
  quick.focus();
  await click(quick);
  const dialog = container.querySelector('[role="dialog"]')!;
  expect(dialog.contains(document.activeElement)).toBe(true);
  expect(document.activeElement?.getAttribute("aria-label")).toBe(i18n.t("a11y.close"));
  const selector = 'select[aria-label="' + i18n.t("speech.lang") + '"]';
  const language = dialog.querySelector<HTMLSelectElement>(selector)!;
  expect(language.value).toBe("fr");
  await act(async () => {
    language.value = "ru";
    language.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(language.value).toBe("ru");
  const pick = button(dialog, i18n.t("listen.quickPick"));
  const input = dialog.querySelector<HTMLInputElement>('input[type="file"]')!;
  const activate = vi.spyOn(input, "click");
  const settled = requests.slice();
  pick.focus();
  await click(pick);
  expect(activate).toHaveBeenCalledTimes(1);
  await act(async () => { input.dispatchEvent(new Event("cancel", { bubbles: true })); });
  expect(document.activeElement).toBe(pick);
  expect(requests).toEqual(settled);
  await act(async () => {
    dialog.querySelector('input[type="file"]')!.dispatchEvent(new Event("change", { bubbles: true }));
    document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  });
  expect(container.querySelector('[role="dialog"]')).toBeNull();
  expect(document.activeElement).toBe(quick);
  expect(container.querySelector<HTMLSelectElement>(selector)!.value).toBe("fr");
  expect(localStorage.getItem("listen.start")).toBe(saved);
  expect(writes).toEqual([]);
  expect(open).not.toHaveBeenCalled();
});

it("keeps the URL and language through four tabs without probing, recording or choosing a paid engine", async () => {
  await i18n.changeLanguage("fr");
  const languageWrites = writes.slice();
  const { container } = await mount(<ListeningHome onOpen={vi.fn()} />);
  const tabs = container.querySelectorAll<HTMLButtonElement>('[role="tab"]');
  expect([...tabs].map(tab => tab.textContent)).toEqual([
    i18n.t("listen.source_file"), i18n.t("listen.source_link"), i18n.t("listen.source_mic"), i18n.t("listen.source_folder"),
  ]);
  expect(container.textContent).toContain(i18n.t("listen.noProjects"));
  expect(container.querySelector<HTMLSelectElement>(`select[aria-label="${i18n.t("listen.engine")}"]`)!.value).toBe("");
  const lang = container.querySelector<HTMLSelectElement>(`select[aria-label="${i18n.t("speech.lang")}"]`)!;
  await act(async () => {
    lang.value = "fr";
    lang.dispatchEvent(new Event("change", { bubbles: true }));
    tabs[0].dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowRight", bubbles: true }));
  });
  expect(document.activeElement).toBe(tabs[1]);
  expect(button(container, i18n.t("url.check")).disabled).toBe(true);
  const input = container.querySelector<HTMLInputElement>("form input")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "https://example.invalid/test");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await click(tabs[2]);
  await click(button(container, i18n.t("listen.micStart")));
  await click(tabs[3]);
  const initialized = requests.slice();
  await click(tabs[1]);
  expect(container.querySelector<HTMLInputElement>("form input")!.value).toBe("https://example.invalid/test");
  expect(button(container, i18n.t("url.check")).disabled).toBe(false);
  await click(tabs[0]);
  expect(lang.value).toBe("fr");
  await click(tabs[2]);
  await click(tabs[3]);
  await click(tabs[0]);
  expect(requests).toEqual(initialized);
  expect(writes).toEqual(languageWrites);
});

it("shows a missing model before expanding settings and blocks both file and mic", async () => {
  localStorage.setItem("listen.start", JSON.stringify({ ...settings, engine: "missing" }));
  const { container } = await mount(<ListeningHome onOpen={vi.fn()} />);
  expect(button(container, i18n.t("uxlisten.more")).getAttribute("aria-expanded")).toBe("false");
  expect(container.querySelector('[role="alert"]')?.textContent).toContain(i18n.t("modelAsr.missing"));
  expect(button(container, i18n.t("listen.pickFile")).disabled).toBe(true);
  await click(button(container, i18n.t("uxlisten.more")));
  await click(button(container, i18n.t("listen.source_mic")));
  expect(button(container, i18n.t("listen.micStart")).disabled).toBe(true);
  expect(button(container, i18n.t("uxlisten.less")).getAttribute("aria-expanded")).toBe("true");
  expect(writes).toEqual([]);
});

it("picking a folder does not start watching and the draft survives a source change", async () => {
  const { container } = await mount(<ListeningHome onOpen={vi.fn()} />);
  await click(button(container, i18n.t("listen.source_folder")));
  const start = button(container, i18n.t("listen.watchStart"));
  expect(start.disabled).toBe(true);
  const sourceName = i18n.t("r34folder.source", { pick: i18n.t("listen.watchPick") });
  const source = [...container.querySelectorAll("button")].find(item => item.getAttribute("aria-label") === sourceName);
  expect(source).toBeTruthy();
  await click(source!);
  await click(button(container, i18n.t("listen.source_file")));
  await click(button(container, i18n.t("listen.source_folder")));
  expect(container.textContent).toContain(folder);
  expect(container.querySelector<HTMLInputElement>('input[type="radio"]')!.checked).toBe(true);
  expect(writes.map(call => call.path)).toEqual(["/pick-folder"]);
  expect(start.disabled).toBe(false);
  await click(start);
  expect(writes[1]).toMatchObject({ path: "/listen/watch", body: { folder, keep: false } });
});

it("keeps stop available until the recording is explicitly saved", async () => {
  vi.spyOn(person, "byPerson").mockReturnValue(true);
  const open = vi.fn();
  const { container } = await mount(<ListeningHome onOpen={open} />);
  await click(button(container, i18n.t("listen.source_mic")));
  await click(button(container, i18n.t("listen.micStart")));
  const file = button(container, i18n.t("listen.source_file"));
  expect(file.disabled).toBe(true);
  await click(file);
  expect(writes.map(call => call.path)).toEqual(["/listen/record/start"]);
  expect(open).not.toHaveBeenCalled();
  await click(button(container, i18n.t("uxlisten.save")));
  expect(writes.map(call => call.path)).toEqual(["/listen/record/start", "/listen/record/stop"]);
  expect(open).toHaveBeenCalledWith("recording");
  expect(file.disabled).toBe(false);
});
