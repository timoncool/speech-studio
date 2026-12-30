// @vitest-environment happy-dom
import { act, createElement } from "react";
import { createRoot } from "react-dom/client";
import { afterAll, afterEach, beforeAll, expect, it, vi } from "vitest";
import { bundles } from "../src/locales/additions";
import pack from "../src/locales/additions/pr055.json";
import type { Block, SpeechProject } from "../src/lib/speech";

const languages = ["en", "ru", "zh", "es", "pt", "fr"] as const;
const fields = {
  waitingBoth: [], incompletePair: [], qualityFailed: [], sourceChanged: [], expiredPair: [],
  refreshPair: [], playbackFailed: [], voteFailed: [], pairFailed: [], linkedSource: [],
  actualTake: ["n", "take"], actualReference: ["name"], noReference: [], unavailableHistory: [],
  playVariant: ["n"], pauseVariant: ["n"],
} as const;
const values = { n: "17", take: "842", name: "Aria" };
const request = vi.fn<typeof fetch>();
let i18n: typeof import("../src/lib/i18n").default;
let EngineAB: typeof import("../src/components/speech/EngineAB").default;
let store: typeof import("../src/store").useStore;
let initial: string;
const htmlLang = document.documentElement.getAttribute("lang");

beforeAll(async () => {
  vi.stubGlobal("fetch", request.mockResolvedValue(new Response()));
  i18n = (await import("../src/lib/i18n")).default;
  initial = i18n.language;
  EngineAB = (await import("../src/components/speech/EngineAB")).default;
  store = (await import("../src/store")).useStore;
});
afterAll(async () => {
  request.mockResolvedValue(new Response());
  await i18n.changeLanguage(initial);
  if (htmlLang === null) document.documentElement.removeAttribute("lang");
  else document.documentElement.lang = htmlLang;
  vi.unstubAllGlobals();
});
afterEach(() => vi.restoreAllMocks());

function validate(resources: typeof pack) {
  for (const lang of languages) {
    const branch = resources[lang].enginePairUi;
    for (const field of Object.keys(fields) as (keyof typeof fields)[]) {
      const key = `enginePairUi.${field}` as const;
      const label = lang + ":" + key;
      const value = branch[field];
      expect(Object.hasOwn(branch, field), label).toBe(true);
      expect(value.trim(), label).not.toBe("");
      expect(value, label).not.toContain(field);
      expect([...value.matchAll(/{{(\w+)}}/g)].map(match => match[1]).sort(), label).toEqual(fields[field]);
      if (lang !== "en") expect(value, label).not.toBe(resources.en.enginePairUi[field]);
      expect(bundles[lang], label).toHaveProperty(key, value);
      expect(i18n.getResource(lang, "t", key), label).toBe(value);
      const expected = value.replace(/{{(\w+)}}/g, (_, name: keyof typeof values) => values[name]);
      expect(i18n.getFixedT(lang)(key, { ...values, returnDetails: true }), label)
        .toMatchObject({ usedLng: lang, usedNS: "t", res: expected });
    }
    expect(Object.keys(branch).sort()).toEqual(Object.keys(fields).sort());
  }
}

it("resolves all 96 messages locally with exact parameters", () => validate(pack));
it("detects missing resources, wrong interpolation and raw keys without fallback", () => {
  const local = structuredClone(pack);
  Reflect.deleteProperty(local.zh.enginePairUi, "waitingBoth");
  expect(() => validate(local)).toThrow("zh:enginePairUi.waitingBoth");
  const all = structuredClone(pack);
  for (const lang of languages) Reflect.deleteProperty(all[lang].enginePairUi, "waitingBoth");
  expect(() => validate(all)).toThrow("en:enginePairUi.waitingBoth");
  const wrong = structuredClone(pack);
  wrong.fr.enginePairUi.actualTake = wrong.fr.enginePairUi.actualTake.replace("{{take}}", "{{name}}");
  expect(() => validate(wrong)).toThrow("fr:enginePairUi.actualTake");
  const raw = structuredClone(pack);
  raw.ru.enginePairUi.waitingBoth = "enginePairUi.waitingBoth";
  expect(() => validate(raw)).toThrow("ru:enginePairUi.waitingBoth");
});

const engines = [
  { id: "first", name: "Quartz", presets: [{ id: "Guest", name: "Guest", gender: "female" }] },
  { id: "drama3", name: "Drama", presets: [] },
  { id: "google", name: "Cloud", presets: [] },
].map(engine => ({ ...engine, languages: ["en"], clone: "audio", needs_voice: true }));

async function openDialog(lang: typeof languages[number]) {
  const calls: unknown[] = [];
  const decisions: unknown[] = [];
  const state = { incomplete: false, stale: false, failed: false, linked: false, delay: Promise.resolve() };
  const onPick = vi.fn();
  const onReload = vi.fn();
  const rootNode = document.body.appendChild(document.createElement("div"));
  const root = createRoot(rootNode);
  const project = { settings: { lang: "en", engine: "first", one_voice: true, voice: "Project",
    params: {} },
    cast: {}, chapters: [{ blocks: [] }] } as unknown as SpeechProject;
  let block = { id: "line", text: "Hello", active: 3, speaker: "Ann", voice: "Block",
    own_ref: { file: "hidden.wav", text: "abc", whole: true }, takes: [],
    ab: [{ picked: 0, sides: [{ engine: "first", voice: null, take: 3 }] }] } as unknown as Block;
  const render = () => {
    project.chapters[0].blocks = [block];
    root.render(createElement(EngineAB, { pid: "book", project, block, onPick, onReload, onClose: vi.fn() }));
  };
  const input = [{ engine: "first", voice: "Guest" }, { engine: "drama3", voice: null }];
  const previous = store.getState().terminalJobs;
  request.mockImplementation(async (url, init) => {
    const path = new URL(String(url), location.href).pathname;
    if (path === "/settings/ui-lang") return new Response();
    if (path === "/engines") return Response.json({ engines });
    if (path === "/voices") return Response.json({ voices: [], broken: [] });
    if (path === "/projects/book/blocks/line/ab") {
      calls.push(JSON.parse(String(init?.body)));
      const job_id = crypto.randomUUID();
      const sides = input.map((side, index) => ({ engine: side.engine, take: index + 11,
        voice: side.voice ?? (state.linked ? "Project" : "ref:hidden.wav"), check: { passed: !state.failed } }));
      const takes = sides.map((side, index) => ({
        n: side.take, file: "line-" + side.take + ".flac", source: "ab", voice: side.voice, qc: side.check,
        matched_audio: index && state.linked ? "private-source" : undefined,
        comparison: { pair: job_id, index, side: { ...input[index], take: side.take } },
      }));
      onReload.mockImplementationOnce(() => {
        block = { ...block, takes: takes as Block["takes"] };
        render();
      });
      store.getState().recordTerminal(job_id, "done", { comparison_token: "engine-" + calls.length,
        takes: state.incomplete ? [11] : [11, 12], sides: state.incomplete ? sides.slice(0, 1) : sides });
      await state.delay;
      return Response.json({ job_id });
    }
    if (path === "/projects/book/director/compare/decision") {
      const body = JSON.parse(String(init?.body));
      decisions.push(body);
      if (state.stale) return Response.json({ error: "project_changed", detail: "private detail" }, { status: 409 });
      return Response.json({ changed: body.choice !== "tie", active: body.choice === "tie" ? 3 : 12 });
    }
    throw new Error(path);
  });
  await i18n.changeLanguage(lang);
  const t = i18n.getFixedT(lang);
  const button = (text: string) => {
    const node = [...rootNode.querySelectorAll("button")].find(b => b.textContent === text);
    expect(node, text).toBeDefined();
    return node!;
  };
  const click = async (node: HTMLElement) => act(async () => node.click());
  const update = async (change: Partial<Block>) => act(async () => {
    block = { ...block, ...change };
    render();
  });
  await update({});
  expect(rootNode.querySelectorAll("select")[0].options).toHaveLength(2);
  await click(rootNode.querySelector<HTMLElement>('[role="combobox"]')!);
  await click([...document.querySelectorAll<HTMLElement>('[role="option"]')].find(o => o.textContent?.includes("Guest"))!);
  return { state, calls, decisions, onPick, onReload, button, click, update, t, rootNode,
    close: async () => {
      await act(async () => root.unmount());
      rootNode.remove();
      store.setState({ terminalJobs: previous });
    } };
}

it.each(languages)("blind playback, stale reference and linked retry in %s", async lang => {
  const ui = await openDialog(lang);
  const { button, click, t, state, rootNode } = ui;
  const messages = pack[lang].enginePairUi;
  try {
    state.incomplete = true;
    await click(button(t("ab.make")));
    expect(ui.calls).toEqual([{ sides: [{ engine: "first", voice: "Guest" }, { engine: "drama3" }] }]);
    expect(rootNode.textContent).toContain(messages.incompletePair);
    expect(rootNode.textContent).not.toContain(t("ab.tie"));
    state.incomplete = false;
    vi.spyOn(Math, "random").mockReturnValue(0.9);
    await click(button(t("ab.make")));
    const first = button(t("ab.variant", { n: 1 }));
    expect(rootNode.innerHTML).not.toMatch(/Guest|Quartz|Drama|hidden.wav|Project|private-source/);
    expect(first.getAttribute("aria-label")).toBe(t("enginePairUi.playVariant", { n: 1 }));
    await click(first);
    expect(first.getAttribute("aria-label")).toBe(t("enginePairUi.pauseVariant", { n: 1 }));
    await click(button(t("ab.variant", { n: 2 })));
    expect(first.getAttribute("aria-label")).toBe(t("enginePairUi.playVariant", { n: 1 }));
    state.stale = true;
    await ui.update({ own_ref: { file: "hidden.wav", text: "xyz", whole: true } });
    await click(button(t("ab.better", { n: 1 })));
    expect(ui.decisions).toEqual([{ comparison_token: "engine-2", choice: "b" }]);
    expect(rootNode.textContent).toContain(messages.expiredPair);
    expect(rootNode.textContent).not.toContain("private detail");
    expect(rootNode.textContent).not.toContain(t("ab.tie"));
    state.stale = false;
    state.linked = true;
    await ui.update({ match_previous: { target: "line", source: "before", baseline_wpm: null } });
    await click(button(messages.refreshPair));
    const reveal = t("ab.reveal", { n: 1, engine: "Drama", voice: messages.linkedSource });
    const actual = t("enginePairUi.actualTake", { n: 1, take: 12 });
    expect(rootNode.textContent).not.toContain(reveal);
    expect(rootNode.textContent).not.toContain(actual);
    await click(button(t("ab.better", { n: 1 })));
    expect(ui.decisions[1]).toEqual({ comparison_token: "engine-3", choice: "b" });
    expect(rootNode.textContent).toContain(reveal);
    expect(rootNode.textContent).toContain(actual);
    expect(rootNode.textContent).not.toContain("private-source");
    expect(ui.onReload).toHaveBeenCalledTimes(5);
    expect(ui.onPick).not.toHaveBeenCalled();
  } finally { await ui.close(); }
});

it("rejects failed QC and confirms a tie once without a local edit", async () => {
  const ui = await openDialog("en");
  const { state, click, button, t } = ui;
  try {
    state.failed = true;
    await click(button(t("ab.make")));
    expect(ui.rootNode.textContent).toContain(pack.en.enginePairUi.qualityFailed);
    state.failed = false;
    await click(button(t("ab.make")));
    const tie = button(t("ab.tie"));
    await act(async () => { tie.click(); tie.click(); });
    expect(ui.decisions).toEqual([{ comparison_token: "engine-2", choice: "tie" }]);
    expect(ui.rootNode.textContent).toContain(t("ab.keptTie"));
    expect(ui.onPick).not.toHaveBeenCalled();
    expect(ui.onReload).toHaveBeenCalledTimes(3);
  } finally { await ui.close(); }
});

it("ignores a late job after switching blocks and returning", async () => {
  const ui = await openDialog("en");
  try {
    let release!: () => void;
    ui.state.delay = new Promise(resolve => { release = resolve; });
    const make = ui.button(ui.t("ab.make"));
    await act(async () => { make.click(); make.click(); });
    await ui.update({ id: "other" });
    await ui.update({ id: "line" });
    await act(async () => release());
    expect(ui.calls).toHaveLength(1);
    expect(ui.onReload).not.toHaveBeenCalled();
    expect(ui.rootNode.textContent).not.toContain(ui.t("ab.tie"));
  } finally { await ui.close(); }
});
