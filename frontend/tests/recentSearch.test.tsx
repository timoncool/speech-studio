import { act, createElement } from "react";
import { beforeEach, expect, it, vi } from "vitest";
import ProjectsHome from "../src/components/speech/ProjectsHome";
import { mount } from "./support/mounted";

const recent = vi.hoisted(() => ({
  projects: null as { pid: string; name: string; mtime: number }[] | null,
  loadError: null as string | null,
  load: vi.fn(),
  removed: vi.fn(),
}));
vi.mock("../src/lib/useRecentProjects", () => ({ useRecentProjects: () => recent }));
vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key }, DUB_LANGS: [] }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }) }));
vi.mock("../src/lib/engines", () => ({ useEngines: () => [], isCloudEngine: () => false }));
vi.mock("../src/lib/api", () => ({ api: {}, ApiError: class extends Error {}, useSpeechChoice: () => ({ engine: "local", blocked: false }) }));
vi.mock("../src/components/FieldDictation", () => ({ default: () => null }));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/components/speech/BookImport", () => ({ default: () => null, FileBlockField: () => null }));
vi.mock("../src/components/speech/PodcastWriter", () => ({ default: () => null }));
vi.mock("../src/components/speech/QuickSpeak", () => ({ default: () => null, SpeechEngineSelect: () => null }));
vi.mock("../src/components/speech/DramaIpaCorpus", () => ({ default: () => null }));
vi.mock("../src/components/speech/RenderLibrary", () => ({ default: ({ find }: { find: string }) => createElement("output", null, find) }));

const cards = Array.from({ length: 6 }, (_, i) => ({ pid: String(i), name: `Проект ${i}`, mtime: 1 }));
const home = () => createElement(ProjectsHome, { onOpen: vi.fn() });
const panel = () => document.querySelector('section[aria-labelledby="recent-title"]')!;
const rows = () => [...panel().querySelectorAll("li button:first-child")].map(button => button.getAttribute("title"));
const input = () => panel().querySelector("input")!;
const click = (label: string) => act(async () => {
  [...panel().querySelectorAll("button")].find(button => button.textContent === label)!.click();
});
const edit = (value: string) => act(async () => {
  const field = input();
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(field, value);
  field.dispatchEvent(new Event("input", { bubbles: true }));
});

beforeEach(() => {
  recent.projects = cards;
  recent.loadError = null;
});

it("keeps a render query out of five recent projects and preserves both searches across tabs", async () => {
  recent.projects = cards.slice(0, 5);
  const { rerender } = await mount(home());
  await click("renders.title");
  await edit("Лодка");
  expect(panel().querySelector("output")?.textContent).toBe("Лодка");
  await click("speech.recent");
  expect(input()).toBeNull();
  expect(rows()).toEqual(recent.projects.map(card => card.name));

  recent.projects = cards;
  await rerender(home());
  expect(input().value).toBe("");
  await edit("  ПРОЕКТ 2 ");
  expect(rows()).toEqual(["Проект 2"]);
  await click("renders.title");
  expect(input().value).toBe("Лодка");
  await click("speech.recent");
  expect(input().value).toBe("  ПРОЕКТ 2 ");
  await edit("Лодка");
  expect(rows()).toHaveLength(0);
  expect(panel().textContent).toContain("renders.noneFound");
  expect(panel().textContent).not.toContain("speech.noProjects");
  await click("status.clear");
  expect(document.activeElement).toBe(input());
  expect(rows()).toEqual(cards.map(card => card.name));
});

it("keeps the active search clearable when a refresh removes the only match", async () => {
  const { rerender } = await mount(home());
  await edit("Проект 5");
  expect(rows()).toEqual(["Проект 5"]);
  recent.projects = cards.slice(0, 5);
  await rerender(home());
  expect(input().value).toBe("Проект 5");
  expect(panel().textContent).toContain("renders.noneFound");
  await click("status.clear");
  expect(rows()).toEqual(recent.projects.map(card => card.name));
  expect(document.activeElement?.textContent).toBe("speech.recent");
});

it("distinguishes loading, a failed request and an empty library from no matches", async () => {
  recent.projects = null;
  const { rerender } = await mount(home());
  expect(panel().querySelector(".animate-spin")).not.toBeNull();
  expect(panel().querySelector('[role="status"]')).toBeNull();
  recent.loadError = "offline";
  await rerender(home());
  expect(panel().querySelector('[role="alert"]')?.textContent).toContain("offline");
  expect(panel().querySelector(".animate-spin")).toBeNull();
  expect(panel().querySelector('[role="status"]')).toBeNull();
  recent.loadError = null;
  recent.projects = [];
  await rerender(home());
  expect(panel().querySelector('[role="status"]')?.textContent).toBe("speech.noProjects");
});
