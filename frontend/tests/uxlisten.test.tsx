// @vitest-environment happy-dom
import "./support/initialLanguage";
import { act, StrictMode } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import ListeningHome from "../src/components/listening/ListeningHome";
import i18n from "../src/lib/i18n";
import * as person from "../src/lib/person";
import { followJob } from "../src/lib/followJob";

vi.mock("../src/lib/followJob", () => ({ followJob: vi.fn() }));

const language = i18n.language;
const requests: string[] = [];
let uploadResponse: Promise<Response>;
let quickResponse: Promise<Response>;
const writes: { path: string; body: unknown }[] = [];
const unexpected: string[] = [];
const folder = "D:/media/" + "long-name-".repeat(12);
const settings = { engine: "", lang: "auto" };
const watch = { config: { ...settings, folder: "", keep: false }, items: [], on: false };

beforeEach(() => {
  localStorage.clear();
  requests.length = 0;
  vi.mocked(followJob).mockReset().mockResolvedValue({ text: "Local transcript" });
  quickResponse = Promise.resolve(Response.json({ job_id: "job" }));
  uploadResponse = Promise.resolve(Response.json({ pid: "sample", project: { settings } }));
  writes.length = 0;
  unexpected.length = 0;
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", async (url: string, init: RequestInit = {}) => {
    const target = new URL(url, "http://localhost");
    const path = target.pathname;
    if (!["localhost", "127.0.0.1"].includes(target.hostname)) {
      unexpected.push(target.origin);
      throw new Error(target.origin);
    }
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
      case "/listen/sample": {
        if (init.method === "PUT") {
          expect(new Headers(init.headers).get("x-project-rev")).toBe("1");
          return Response.json(JSON.parse(String(init.body)), { headers: { "x-project-rev": "2" } });
        }
        return Response.json({ kind: "listening", duration: 12, settings, speakers: {}, lines: [], made: null },
          { headers: { "x-project-rev": "1" } });
      }
      case "/listen/quick/text": return quickResponse;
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
  const pending = new Promise<Response>(resolve => { finishUpload = resolve; });
  if (mode === "quick") quickResponse = pending;
  else uploadResponse = pending;
  const file = new File(["sample"], "sample.wav", { type: "audio/wav" });
  await act(async () => {
    Object.defineProperty(input, "files", { value: [file] });
    input.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect(pick.disabled).toBe(true);
  await click(pick);
  expect(activate).toHaveBeenCalledTimes(1);
  const path = mode === "quick" ? "/listen/quick/text" : "/listen/upload";
  expect(requests.slice(settled.length)).toEqual([`POST ${path}`]);
  expect(writes.map(call => call.path)).toEqual([path]);
  const form = writes[0].body as FormData;
  expect(form.get("file")).toMatchObject({ name: file.name, type: file.type, size: file.size });
  expect(await (form.get("file") as File).text()).toBe("sample");
  const project = { pid: "sample", project: { settings } };
  if (mode === "quick") {
    expect([...form.keys()]).toEqual(["settings", "file"]);
    expect(form.get("settings")).toBe(JSON.stringify(settings));
    await act(async () => finishUpload(Response.json({ job_id: "job" })));
    expect(followJob).toHaveBeenCalledExactlyOnceWith("job", "analyze");
    expect(container.querySelector('[role="dialog"]')?.textContent).toContain("Local transcript");
    const writeText = vi.spyOn(navigator.clipboard, "writeText").mockResolvedValue(undefined);
    await click(button(container, i18n.t("listen.copy")));
    expect(writeText).toHaveBeenCalledExactlyOnceWith("Local transcript");
    const create = vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:local");
    const revoke = vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => {});
    const download = vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(() => {});
    vi.useFakeTimers();
    try {
      await click(button(container, i18n.t("r34quickasr.download")));
      expect(download).toHaveBeenCalledTimes(1);
      expect(download.mock.contexts[0]).toMatchObject({ download: "sample.txt", href: "blob:local" });
      vi.advanceTimersByTime(1000);
      expect(revoke).toHaveBeenCalledExactlyOnceWith("blob:local");
    } finally {
      vi.useRealTimers();
    }
    expect(await (create.mock.calls[0][0] as Blob).text()).toBe("Local transcript");
    expect(requests.slice(settled.length)).toEqual(["POST /listen/quick/text"]);
    expect(open).not.toHaveBeenCalled();
    const editor = button(container, i18n.t("listen.quickOpen"));
    uploadResponse = new Promise(resolve => { finishUpload = resolve; });
    await click(editor);
    expect(editor.disabled).toBe(true);
    await click(editor);
    await act(async () => finishUpload(Response.json(project)));
    expect(requests.slice(settled.length)).toEqual([
      "POST /listen/quick/text", "POST /listen/upload", "GET /listen/sample", "PUT /listen/sample",
    ]);
    expect(writes.map(call => call.path)).toEqual(["/listen/quick/text", "/listen/upload", "/listen/sample"]);
    expect((writes[1].body as FormData).get("file")).toMatchObject({ name: file.name, size: file.size });
    expect(writes[2].body).toMatchObject({
      lines: [{ text: "Local transcript", timing: "none", words: [], start: 0, end: 12, approx: true }],
    });
    expect(followJob).toHaveBeenCalledTimes(1);
  } else {
    await act(async () => finishUpload(Response.json(project)));
    expect(followJob).not.toHaveBeenCalled();
    expect(writes.map(call => call.path)).toEqual(["/listen/upload"]);
  }
  expect(open).toHaveBeenCalledExactlyOnceWith("sample");
});

it.each(["failure", "malformed"])("creates no project on quick job %s", async reason => {
  const config = { ...settings, lang: "fr" };
  localStorage.setItem("listen.start", JSON.stringify(config));
  if (reason === "failure") vi.mocked(followJob).mockRejectedValueOnce(new Error("recognition failed"));
  else vi.mocked(followJob).mockResolvedValueOnce({ text: 42 });
  const open = vi.fn();
  const { container } = await mount(<ListeningHome onOpen={open} />);
  await click(button(container, i18n.t("listen.quickTitle")));
  const dialog = container.querySelector('[role="dialog"]')!;
  const pick = button(dialog, i18n.t("listen.quickPick"));
  const input = dialog.querySelector<HTMLInputElement>('input[type="file"]')!;
  const settled = requests.length;
  await click(pick);
  await act(async () => {
    Object.defineProperty(input, "files", { value: [new File(["sample"], "sample.wav")] });
    input.dispatchEvent(new Event("change", { bubbles: true }));
  });
  expect((writes[0].body as FormData).get("settings")).toBe(JSON.stringify(config));
  expect(requests.slice(settled)).toEqual(["POST /listen/quick/text"]);
  expect(followJob).toHaveBeenCalledExactlyOnceWith("job", "analyze");
  expect(dialog.querySelector('[role="alert"]')?.textContent).toContain(
    reason === "failure" ? "recognition failed" : i18n.t("r34quickasr.invalid"));
  expect(dialog.textContent).not.toContain(i18n.t("listen.quickOpen"));
  expect(pick.disabled).toBe(false);
  expect(open).not.toHaveBeenCalled();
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
  const baseline = requests.length;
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
  const localReads = new Set([
    "GET /url/tool", "GET /url/fetches", "GET /record/devices", "GET /listen/watch",
    "GET /listen/subtitle-rules", "GET /engine/capabilities", "GET /setup/status", "GET /setup/catalogue",
  ]);
  expect(requests.slice(baseline).filter(request => !localReads.has(request))).toEqual([]);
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
