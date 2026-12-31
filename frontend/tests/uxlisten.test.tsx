// @vitest-environment happy-dom
import "./support/initialLanguage";
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import ListeningHome from "../src/components/listening/ListeningHome";
import i18n from "../src/lib/i18n";
import * as person from "../src/lib/person";

const language = i18n.language;
const writes: { path: string; body: unknown }[] = [];
const unexpected: string[] = [];
const folder = "D:/media/" + "long-name-".repeat(12);
const settings = { engine: "", lang: "auto" };
const watch = { config: { ...settings, folder: "", keep: false }, items: [], on: false };

beforeEach(() => {
  localStorage.clear();
  writes.length = 0;
  unexpected.length = 0;
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", async (url: string, init: RequestInit = {}) => {
    const path = new URL(url, "http://localhost").pathname;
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
  await click(tabs[1]);
  expect(container.querySelector<HTMLInputElement>("form input")!.value).toBe("https://example.invalid/test");
  expect(button(container, i18n.t("url.check")).disabled).toBe(false);
  await click(tabs[0]);
  expect(lang.value).toBe("fr");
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
  await click(button(container, i18n.t("listen.watchPick")));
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
