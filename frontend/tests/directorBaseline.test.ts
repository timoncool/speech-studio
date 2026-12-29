import { act, createElement } from "react";
import { afterAll, beforeAll, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import { bundles } from "../src/locales/additions";
import pack from "../src/locales/additions/pr052.json";

const languages = ["en", "ru", "zh", "es", "pt", "fr"] as const;
const fields = [
  "heading", "snapshotName", "createSnapshot", "replaceSnapshot", "confirmReplace", "compareSnapshot",
  "currentSnapshot", "outdatedSnapshot", "sourceRange", "currentRange", "added", "removed", "moved",
  "changed", "unchanged", "tempoDelta", "missingAudio", "changedAudio", "metricUnavailable", "jumpToRange",
  "savingSnapshot", "conflict", "reloadSnapshots", "compareFailed", "saveFailed",
] as const;
const params: Partial<Record<typeof fields[number], string[]>> = {
  confirmReplace: ["chapter", "name"], sourceRange: ["end", "start"], currentRange: ["end", "start"], tempoDelta: ["percent"],
};
const probes = { chapter: "Chapter-X", name: "Test-Y", start: "123", end: "567", percent: "+89%" };
const http = vi.fn<typeof fetch>();
let i18n: typeof import("../src/lib/i18n").default;
let Component: typeof import("../src/components/speech/DirectorChapterBaseline").default;
let original: string;
const htmlLang = document.documentElement.getAttribute("lang");

beforeAll(async () => {
  vi.stubGlobal("fetch", (url: string, init: RequestInit) =>
    url === "/settings/ui-lang" ? Promise.resolve(new Response()) : http(url, init));
  i18n = (await import("../src/lib/i18n")).default;
  original = i18n.language;
  Component = (await import("../src/components/speech/DirectorChapterBaseline")).default;
});

afterAll(async () => {
  await i18n.changeLanguage(original);
  if (htmlLang === null) document.documentElement.removeAttribute("lang");
  else document.documentElement.lang = htmlLang;
  vi.unstubAllGlobals();
});

function validate(data: typeof pack) {
  for (const lang of languages) {
    const tree = data[lang].directorBaselineUi;
    for (const field of fields) {
      const key = `directorBaselineUi.${field}` as const;
      const label = lang + ":" + key;
      expect(Object.hasOwn(tree, field), label).toBe(true);
      const value = tree[field];
      expect(value.trim(), label).not.toBe("");
      expect(value, label).not.toContain(key);
      expect(value, label).not.toBe(field);
      const names = [...value.matchAll(/{{(\w+)}}/g)].map(match => match[1]).sort();
      expect(names, label).toEqual(params[field] || []);
    }
    expect(Object.keys(tree).sort()).toEqual([...fields].sort());
  }
}

it("resolves every local message and its parameters through the application", () => {
  validate(pack);
  for (const lang of languages) for (const field of fields) {
    const key = `directorBaselineUi.${field}` as const;
    const value = pack[lang].directorBaselineUi[field];
    expect(bundles[lang]).toHaveProperty(key, value);
    expect(i18n.getResource(lang, "t", key)).toBe(value);
    const expected = value.replace(/{{(\w+)}}/g, (_, name: keyof typeof probes) => probes[name]);
    expect(i18n.getFixedT(lang)(key, { ...probes, returnDetails: true })).toMatchObject({
      usedLng: lang, usedNS: "t", res: expected,
    });
  }
});

it("detects missing local and global keys, wrong parameters and raw keys", () => {
  const local = structuredClone(pack);
  Reflect.deleteProperty(local.zh.directorBaselineUi, "heading");
  expect(() => validate(local)).toThrow("zh:directorBaselineUi.heading");
  const global = structuredClone(pack);
  for (const lang of languages) Reflect.deleteProperty(global[lang].directorBaselineUi, "heading");
  expect(() => validate(global)).toThrow("en:directorBaselineUi.heading");
  const wrong = structuredClone(pack);
  wrong.fr.directorBaselineUi.sourceRange = "{{start}}–{{other}}";
  expect(() => validate(wrong)).toThrow("fr:directorBaselineUi.sourceRange");
  const raw = structuredClone(pack);
  raw.ru.directorBaselineUi.heading = "directorBaselineUi.heading";
  expect(() => validate(raw)).toThrow("ru:directorBaselineUi.heading");
});

const name = "Cut 7";
const path = "/projects/p/director/baselines";
const header = (chapter: string, revision = 2) => ({
  chapter, id: chapter.repeat(32), name, baseline_revision: revision, snapshot: "s1",
});
const catalog = (chapter: string) => ({ snapshot: "s2", revision: 3, baselines: [header(chapter)] });
const side = (index: number, source = "available", wpm = 120) => ({ index, source, wpm });
const compare = (blocks: object[], moves: object[] = []) => Response.json({
  snapshot: "s2", revision: 3, baseline: header("a"), sample_rate: 24000, blocks, moves,
});

async function setup(lang: typeof languages[number]) {
  await i18n.changeLanguage(lang);
  const labels = pack[lang].directorBaselineUi;
  const onJump = vi.fn();
  const ui = (id: string, refresh: unknown) => createElement(Component, {
    key: id, pid: "p", chapter: { id, title: id.toUpperCase(), blocks: [] }, refresh, onJump,
  });
  const view = await mount(ui("a", 1));
  const button = (label: string) => {
    const found = [...view.container.querySelectorAll("button")].find(node => node.textContent === label);
    expect(found, label).toBeDefined();
    return found!;
  };
  const click = async (label: string) => act(async () => button(label).click());
  const input = view.container.querySelector("input")!;
  expect(input.getAttribute("aria-label")).toBe(labels.snapshotName);
  expect(view.container.querySelector("section")?.getAttribute("aria-label")).toBe(labels.heading);
  const type = async () => act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, name);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  return { ...view, ui, button, click, labels, input, type, onJump };
}

it.each(languages)("creates, reopens, compares and explicitly replaces only the selected chapter in %s", async lang => {
  http.mockReset().mockResolvedValueOnce(Response.json({ snapshot: "s1", revision: 1, baselines: [] }));
  const { container, rerender, ui, labels, click, type, onJump, button } = await setup(lang);
  await type();
  http.mockResolvedValueOnce(Response.json({ revision: 2, baseline: header("a") }));
  await act(async () => {
    button(labels.createSnapshot).click();
    button(labels.createSnapshot).click();
  });
  expect(http).toHaveBeenCalledTimes(2);
  expect(http.mock.calls[1][0]).toMatch(/\/director\/baselines$/);
  expect(http.mock.calls[1][1]?.method).toBe("POST");
  expect(JSON.parse(String(http.mock.calls[1][1]?.body))).toEqual({ name, chapter: "a", snapshot: "s1", revision: 1 });
  expect(container.textContent).toContain(labels.currentSnapshot);
  http.mockResolvedValueOnce(Response.json(catalog("b"))).mockResolvedValueOnce(Response.json(catalog("a")));
  await rerender(ui("b", 2));
  await rerender(ui("a", 3));
  expect(http.mock.calls[3][0]).toContain(path + "?chapter=a");
  expect(container.querySelector("select")?.getAttribute("aria-label")).toBe(labels.heading);
  expect(container.textContent).toContain(labels.outdatedSnapshot);
  const inserted = { id: "new", kind: "added", moved: false, before: null, after: side(0) };
  http.mockResolvedValueOnce(compare([inserted, {
    id: "old", kind: "unchanged", moved: false, before: side(0), after: side(1, "available", 150),
  }]));
  await click(labels.compareSnapshot);
  expect(http.mock.calls[4][0]).toContain(path + "/" + header("a").id + "/compare");
  expect(JSON.parse(String(http.mock.calls[4][1]?.body))).toEqual({ chapter: "a", snapshot: "s2" });
  expect(container.textContent).toContain(labels.added);
  expect(container.textContent).not.toContain(labels.moved);
  expect(container.textContent).toContain(labels.tempoDelta.split("{{")[0]);
  http.mockResolvedValueOnce(compare([
    inserted, { id: "dest", kind: "moved", moved: true, before: side(2, "missing"), after: side(1) },
    { id: "gone", kind: "removed", moved: false, before: side(3, "changed"), after: null },
  ], [{ before: [2, 3], after: [1, 2] }]));
  await click(labels.compareSnapshot);
  for (const value of [labels.missingAudio, labels.changedAudio, labels.removed, labels.moved,
    labels.sourceRange.replace("{{start}}", "3").replace("{{end}}", "3"),
    labels.currentRange.replace("{{start}}", "2").replace("{{end}}", "2")]) {
    expect(container.textContent).toContain(value);
  }
  expect(container.textContent).not.toContain(labels.tempoDelta.split("{{")[0]);
  await click(labels.jumpToRange);
  expect(onJump).toHaveBeenCalledWith("dest");
  http.mockResolvedValueOnce(Response.json(catalog("b")));
  await rerender(ui("b", 4));
  await click(labels.replaceSnapshot);
  expect(http).toHaveBeenCalledTimes(7);
  http.mockResolvedValueOnce(Response.json({ revision: 4, baseline: { ...header("b", 4), snapshot: "s2" } }));
  await click(labels.confirmReplace.replace("{{name}}", name).replace("{{chapter}}", "B"));
  expect(http.mock.calls[7][0]).toContain(path + "/" + header("b").id);
  expect(http.mock.calls[7][1]?.method).toBe("PUT");
  expect(JSON.parse(String(http.mock.calls[7][1]?.body))).toEqual({
    name, chapter: "b", snapshot: "s2", revision: 3, baseline_revision: 2,
  });
});

it("retains the draft on conflict, waits for explicit reload and discards late comparisons", async () => {
  http.mockReset().mockResolvedValueOnce(Response.json(catalog("a")));
  const { container, input, type, click, labels, button, ui, rerender } = await setup("ru");
  await type();
  http.mockResolvedValueOnce(Response.json({ error: "project_changed" }, { status: 409 }));
  await click(labels.createSnapshot);
  expect(http.mock.calls[1][1]?.method).toBe("POST");
  expect(container.textContent).toContain(labels.conflict);
  expect(input.value).toBe(name);
  expect(button(labels.createSnapshot).disabled).toBe(true);
  expect(http).toHaveBeenCalledTimes(2);
  let resolve!: (response: Response) => void;
  http.mockReturnValueOnce(new Promise(done => { resolve = done; }));
  await click(labels.reloadSnapshots);
  expect(button(labels.createSnapshot).disabled).toBe(true);
  await act(async () => resolve(Response.json(catalog("a"))));
  expect(input.value).toBe(name);
  http.mockReturnValueOnce(new Promise(done => { resolve = done; }));
  await click(labels.compareSnapshot);
  await rerender(ui("a", undefined));
  expect(button(labels.createSnapshot).disabled).toBe(true);
  http.mockResolvedValueOnce(Response.json(catalog("b")));
  await rerender(ui("b", 4));
  await act(async () => resolve(compare([{ id: "stale", kind: "removed", before: side(0), after: null }])));
  expect(container.textContent).not.toContain(labels.removed);
  expect(container.querySelector("select")?.value).toBe(header("b").id);
});
