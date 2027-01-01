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
vi.mock("../src/components/voices/VoiceRecorder", () => ({
  default: ({ onRecorded }: { onRecorded: (name: string) => void }) =>
    createElement("button", { id: "save-recording", onClick: () => onRecorded("Reader") }, "Save"),
}));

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
].map(engine => ({ ...engine, languages: ["en"], clone: "audio", needs_voice: true,
  continuation: false, ref_text_required: false }));
const recording = { name: "Reader", audio: "wav", size: 100, transcript: null, card: { kind: "clone" } };

async function openDialog(lang: typeof languages[number], setup?: {
  catalog?: typeof engines;
  settings?: Partial<SpeechProject["settings"]>;
  block?: Partial<Block>;
  previous?: Block;
  voices?: (typeof recording)[];
}) {
  const calls: unknown[] = [];
  const decisions: unknown[] = [];
  const state = { incomplete: false, stale: false, failed: false, linked: false, delay: Promise.resolve() };
  const onPick = vi.fn();
  const onClose = vi.fn();
  const onReload = vi.fn();
  const rootNode = document.body.appendChild(document.createElement("div"));
  const root = createRoot(rootNode);
  const project = { settings: { lang: "en", engine: "first", one_voice: true, voice: "Project",
    params: {}, ...setup?.settings },
    cast: {}, chapters: [{ blocks: [] }] } as unknown as SpeechProject;
  let block = { id: "line", text: "Hello", active: 3, speaker: "Ann", voice: "Block",
    own_ref: { file: "hidden.wav", text: "abc", whole: true }, takes: [],
    ab: [{ picked: 0, sides: [{ engine: "first", voice: null, take: 3 }] }], ...setup?.block } as unknown as Block;
  const render = () => {
    project.chapters[0].blocks = setup?.previous ? [setup.previous, block] : [block];
    root.render(createElement(EngineAB, { pid: "book", project, block, onPick, onReload, onClose }));
  };
  const input = [{ engine: "first", voice: "Guest" }, { engine: "drama3", voice: null }];
  const previous = store.getState().terminalJobs;
  request.mockImplementation(async (url, init) => {
    const path = new URL(String(url), location.href).pathname;
    if (path === "/settings/ui-lang") return new Response();
    if (path === "/engines") return Response.json({ engines: setup?.catalog ?? engines });
    if (path === "/voices") return Response.json({ voices: setup?.voices === undefined ? [] : setup.voices, broken: [] });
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
  if (!setup) {
    expect(rootNode.querySelectorAll("select")[0].options).toHaveLength(2);
    await click(rootNode.querySelector<HTMLElement>('[role="combobox"]')!);
    await click([...document.querySelectorAll<HTMLElement>('[role="option"]')].find(o => o.textContent?.includes("Guest"))!);
  }
  return { state, calls, decisions, onPick, onReload, onClose, button, click, update, t, rootNode, project,
    close: async () => {
      await act(async () => root.unmount());
      rootNode.remove();
      store.setState({ terminalJobs: previous });
    } };
}

it("disables both empty selectors without offering a field action", async () => {
  const ui = await openDialog("en", { catalog: [] });
  try {
    const { rootNode, t } = ui;
    const selects = [...rootNode.querySelectorAll("select")];
    expect(selects).toHaveLength(2);
    selects.forEach((select, index) => {
      expect(select.disabled).toBe(true);
      expect(select.options[select.selectedIndex].textContent).toBe(t("r34blind.noChoice"));
      expect(select.getAttribute("aria-label")).toBe(t("ab.engineN", { n: index + 1 }));
    });
    expect(rootNode.querySelectorAll('[role="alert"]')).toHaveLength(1);
    expect(rootNode.querySelector('[role="alert"]')?.textContent).toBe(t("appleSetup.unavailable"));
    expect(rootNode.querySelector('[role="combobox"]')).toBeNull();
    expect(ui.button(t("ab.make")).disabled).toBe(true);
    expect(ui.calls).toHaveLength(0);
  } finally { await ui.close(); }
});

it.each([null, "Guest"])("links the first unmet voice requirement with inherited voice %s", async voice => {
  const first = voice ? engines[0] : { ...engines[0], presets: [] };
  const ui = await openDialog("ru", { catalog: [first, engines[1]], settings: { voice }, block: { own_ref: null } });
  try {
    const { rootNode, t } = ui;
    const n = voice ? 2 : 1;
    const controls = rootNode.querySelectorAll<HTMLElement>('[role="combobox"]');
    const alerts = rootNode.querySelectorAll('[role="alert"]');
    expect(alerts).toHaveLength(1);
    expect(alerts[0].textContent).toBe(t("ab.needsVoice", { engine: voice ? "Drama" : "Quartz" }));
    expect(controls[n - 1].getAttribute("aria-label")).toBe(t("ab.voiceN", { n }));
    expect(controls[n - 1].getAttribute("aria-describedby")).toBe(alerts[0].id);
    expect(controls[2 - n].getAttribute("aria-describedby")).not.toBe(alerts[0].id);
    await ui.click(ui.button(t("r34blind.voice", { n })));
    expect(document.activeElement).toBe(controls[n - 1]);
    expect(ui.button(t("ab.make")).disabled).toBe(true);
    expect(ui.calls).toHaveLength(0);
  } finally { await ui.close(); }
});

it("blocks a missing inherited library recording on both clone engines before submitting", async () => {
  const ui = await openDialog("en", { catalog: engines.slice(0, 2).map(e => ({ ...e, presets: [] })),
    settings: { voice: "Absent" }, block: { own_ref: null } });
  try {
    const { rootNode, t } = ui;
    expect([...rootNode.querySelectorAll("select")].map(select => select.value)).toEqual(["first", "drama3"]);
    expect([...rootNode.querySelectorAll('[role="alert"]')].map(alert => alert.textContent))
      .toEqual([t("r34blind.missing")]);
    await ui.click(ui.button(t("r34blind.voice", { n: 1 })));
    expect(document.activeElement).toBe(rootNode.querySelector('[role="combobox"]'));
    const make = ui.button(t("ab.make"));
    expect(make.disabled).toBe(true);
    await ui.click(make);
    expect(ui.calls).toHaveLength(0);
  } finally { await ui.close(); }
});

it("lets the server transcribe an unprofiled library recording", async () => {
  const ui = await openDialog("en", { catalog: engines.slice(0, 2).map(e => ({ ...e, ref_text_required: true })),
    settings: { voice: "Reader" }, voices: [recording], block: { own_ref: null } });
  try {
    expect(ui.rootNode.querySelector('[role="alert"]')).toBeNull();
    expect(ui.calls).toHaveLength(0);
    await ui.click(ui.button(ui.t("ab.make")));
    expect(ui.calls).toEqual([{ sides: [{ engine: "first" }, { engine: "drama3" }] }]);
  } finally { await ui.close(); }
});

it.each([0.5, 2])("uses only eligible previous takes before checking library audio: %s seconds", async duration => {
  const previous = { id: "before", text: "Earlier", active: 1,
    takes: [{ n: 1, file: "previous.flac", source: "render", duration }] } as unknown as Block;
  const ui = await openDialog("en", { catalog: engines.slice(0, 2).map(e => ({ ...e, continuation: true, presets: [] })),
    settings: { voice: "Absent", continuation: true }, previous, block: { own_ref: null } });
  try {
    const make = ui.button(ui.t("ab.make"));
    expect(make.disabled).toBe(duration === 0.5);
    expect(ui.calls).toHaveLength(0);
    await ui.click(make);
    expect(ui.calls).toHaveLength(duration === 0.5 ? 0 : 1);
  } finally { await ui.close(); }
});

it("refreshes the comparison's own listing when the picker saves a recording", async () => {
  const { api } = await import("../src/lib/api");
  vi.spyOn(api, "capabilities").mockResolvedValue({} as Awaited<ReturnType<typeof api.capabilities>>);
  const voices: (typeof recording)[] = [];
  const ui = await openDialog("en", { voices, settings: { voice: null }, block: { own_ref: null } });
  try {
    const { rootNode, t } = ui;
    expect(ui.button(t("ab.make")).disabled).toBe(true);
    await ui.click(rootNode.querySelectorAll<HTMLElement>('[role="combobox"]')[1]);
    await ui.click([...document.querySelectorAll<HTMLElement>('[role="option"]')]
      .find(option => option.textContent?.includes(t("speech.recordVoice")))!);
    voices.push(recording);
    await ui.click(document.querySelector<HTMLElement>("#save-recording")!);
    expect(rootNode.querySelector('[role="alert"]')).toBeNull();
    expect(ui.calls).toHaveLength(0);
    await ui.click(ui.button(t("ab.make")));
    expect(ui.calls).toEqual([{ sides: [{ engine: "first", voice: "Guest" }, { engine: "drama3", voice: "Reader" }] }]);
  } finally { await ui.close(); }
});

it.each([
  { ready: false, duration: 5, alternative: false },
  { ready: true, duration: 1, alternative: false },
  { ready: true, duration: 5, alternative: true },
])("offers a different generated voice only with CAM and a usable WAV: %o", async ({ ready, duration, alternative }) => {
  const { MAT3 } = await import("../src/lib/speech");
  vi.spyOn(await import("../src/lib/engines"), "useMatCam").mockReturnValue({ ready });
  const sample = { ...recording, card: { ...recording.card, duration_s: duration } };
  const engine = { ...engines[1], id: MAT3, languages: ["ru"], clone: "timbre", unavailable: null,
    streaming: true, seed_modes: ["fixed"], needs_voice: false };
  const ui = await openDialog("en", { catalog: [engine, { ...engines[0], languages: ["ru"] }],
    settings: { engine: MAT3, lang: "ru", voice: null }, block: { own_ref: null }, voices: [sample] });
  try {
    const { rootNode, t } = ui;
    const second = rootNode.querySelectorAll("select")[1];
    await act(async () => {
      second.value = MAT3;
      second.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(rootNode.querySelector('[role="alert"]')?.textContent).toBe(t("ab.same"));
    const control = alternative ? rootNode.querySelectorAll('[role="combobox"]')[1] : second;
    expect(control.getAttribute("aria-describedby")).toBe(rootNode.querySelector('[role="alert"]')?.id);
    await ui.click(ui.button(t(alternative ? "r34blind.voice" : "r34blind.engine", { n: 2 })));
    expect(document.activeElement).toBe(control);
    expect(ui.calls).toHaveLength(0);
  } finally { await ui.close(); }
});

it("offers a different engine when the inherited and only preset are identical", async () => {
  const ui = await openDialog("en", { catalog: [{ ...engines[0], clone: "none" },
    { ...engines[1], clone: "none", presets: [{ id: "Host", name: "Host", gender: "male" }] }],
    settings: { voice: "Guest" }, block: { own_ref: null } });
  try {
    const { rootNode, t } = ui;
    const second = rootNode.querySelectorAll("select")[1];
    await act(async () => {
      second.value = "first";
      second.dispatchEvent(new Event("change", { bubbles: true }));
    });
    const alert = rootNode.querySelector('[role="alert"]')!;
    expect(alert.textContent).toBe(t("ab.same"));
    expect(second.getAttribute("aria-describedby")).toBe(alert.id);
    await ui.click(ui.button(t("r34blind.engine", { n: 2 })));
    expect(document.activeElement).toBe(second);
    await act(async () => {
      second.value = "drama3";
      second.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(ui.button(t("ab.make")).disabled).toBe(false);
    expect(ui.calls).toHaveLength(0);
  } finally { await ui.close(); }
});

it.each(["editable", "disabled", "missing"])("links a profile conflict to the language if editable, otherwise the engine: %s", async state => {
  const supported = state === "editable";
  const { api } = await import("../src/lib/api");
  const routes = await import("../src/lib/modelRoutes");
  const { Renderer } = await import("../src/components/profiles/neutts");
  const route_id = "draft";
  const rules = { session: {}, request: { language: { type: "string", enum: ["en", "fr"] },
    voice_id: { type: "string", enum: ["Reader"] } } } as const;
  vi.spyOn(routes, "neuDraft").mockReturnValue({ Renderer, stage: "tts", route_id, release_id: null,
    rules: structuredClone(rules) } as unknown as import("../src/lib/modelRoutes").DraftBinding);
  vi.spyOn(api, "setupStatus").mockResolvedValue({ engine_capabilities: { schema: 1, routes: state === "missing" ? [] : [
    { route_id, model: "draft", engine: "audio.cpp", task: "tts", profile_stage: "tts", mode: "offline",
      packages: [], languages: supported ? ["en", "fr"] : ["fr"], selectable: false },
  ] } } as unknown as import("../src/lib/api").SetupStatus);
  const params = { model_profile: { route_id, session: {}, request: { language: "fr" } } } as unknown as SpeechProject["settings"]["params"];
  const ui = await openDialog("en", { catalog: [{ ...engines[1], id: "audio8" }, engines[0]],
    settings: { one_voice: false, engine: "audio8", params } });
  try {
    const { rootNode, t } = ui;
    const language = [...rootNode.querySelectorAll("select")].find(select => select.value === "fr")!;
    if (state === "missing") expect(language).toBeUndefined();
    else expect(language.disabled).toBe(!supported);
    const alert = rootNode.querySelector('[role="alert"]')!;
    expect(alert.textContent).toBe(t("engineLanguage.conflict"));
    if (!supported) {
      const engine = rootNode.querySelector("select")!;
      expect(engine.getAttribute("aria-describedby")).toBe(alert.id);
      await ui.click(ui.button(t("r34blind.engine", { n: 1 })));
      expect(document.activeElement).toBe(engine);
      expect(ui.calls).toHaveLength(0);
      return;
    }
    await vi.waitFor(() => expect(language.getAttribute("aria-describedby")).toBe(alert.id));
    await ui.click(ui.button(t("r34blind.profile", { n: 1 })));
    expect(document.activeElement).toBe(language);
    await act(async () => {
      language.value = "en";
      language.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(language.hasAttribute("aria-describedby")).toBe(false);
    expect(rootNode.querySelector('[role="alert"]')?.textContent).toBe(t("appleSetup.choose"));
    expect(ui.calls).toHaveLength(0);
  } finally { await ui.close(); }
});

it("shows one actionable recording requirement, not two invalid copies", async () => {
  const ui = await openDialog("en", { catalog: [engines[1]], settings: { engine: "drama3", voice: null },
    block: { own_ref: null } });
  try {
    const { rootNode, t } = ui;
    expect([...rootNode.querySelectorAll("select")].map(node => node.value)).toEqual(["drama3", ""]);
    expect([...rootNode.querySelectorAll('[role="alert"]')].map(node => node.textContent))
      .toEqual([t("ab.needsVoice", { engine: "Drama" })]);
    expect(rootNode.textContent).not.toContain(t("ab.same"));
    expect(ui.button(t("ab.make")).disabled).toBe(true);
    expect(ui.calls).toHaveLength(0);
  } finally { await ui.close(); }
});

it("does not count the inherited preset twice; accepts a manual alternative", async () => {
  const ui = await openDialog("en", { catalog: [engines[0]], settings: { voice: "Guest" }, block: { own_ref: null } });
  try {
    const { rootNode, t } = ui;
    const second = rootNode.querySelectorAll("select")[1];
    expect(second.value).toBe("");
    expect(second.options[second.selectedIndex].textContent).toBe(t("appleSetup.choose"));
    expect(second.getAttribute("aria-describedby")).toBe(rootNode.querySelector('[role="alert"]')?.id);
    await ui.click(ui.button(t("r34blind.engine", { n: 2 })));
    expect(document.activeElement).toBe(second);
    expect(ui.button(t("ab.make")).disabled).toBe(true);
    await act(async () => {
      second.value = "first";
      second.dispatchEvent(new Event("change", { bubbles: true }));
    });
    expect(rootNode.querySelector('[role="alert"]')?.textContent).toBe(t("ab.same"));
    expect(second.hasAttribute("aria-describedby")).toBe(false);
    expect(rootNode.querySelectorAll('[role="combobox"]')[1].getAttribute("aria-describedby"))
      .toBe(rootNode.querySelector('[role="alert"]')?.id);
    expect(ui.button(t("ab.make")).disabled).toBe(true);
    await ui.update({ own_ref: { file: "sample.wav", text: "sample", whole: false } });
    await ui.click(rootNode.querySelectorAll<HTMLElement>('[role="combobox"]')[1]);
    await ui.click([...document.querySelectorAll<HTMLElement>('[role="option"]')].find(o => o.textContent?.includes("Guest"))!);
    expect(ui.button(t("ab.make")).disabled).toBe(false);
    expect(rootNode.querySelector('[role="alert"]')).toBeNull();
    expect(ui.project.settings.voice).toBe("Guest");
    expect(ui.calls).toHaveLength(0);
  } finally { await ui.close(); }
});

it("uses two different presets when the only local engine cannot inherit", async () => {
  const ui = await openDialog("en", { catalog: [{ ...engines[0], clone: "none",
    presets: [...engines[0].presets, { id: "Host", name: "Host", gender: "male" }] }, engines[2]],
    settings: { engine: "missing", voice: null }, block: { own_ref: null } });
  try {
    expect([...ui.rootNode.querySelectorAll("select")].map(node => node.value)).toEqual(["first", "first"]);
    expect(ui.button(ui.t("ab.make")).disabled).toBe(false);
    expect(ui.calls).toHaveLength(0);
    await ui.click(ui.button(ui.t("ab.make")));
    expect(ui.calls).toEqual([{ sides: [{ engine: "first", voice: "Guest" }, { engine: "first", voice: "Host" }] }]);
  } finally { await ui.close(); }
});

it("uses the block language and preserves a compatible current engine first", async () => {
  const ui = await openDialog("en", { settings: { engine: "drama3", lang: "fr" }, block: { lang: "en" } });
  try {
    const selected = () => [...ui.rootNode.querySelectorAll("select")].map(node => node.value);
    expect(selected()).toEqual(["drama3", "first"]);
    expect(ui.button(ui.t("ab.make")).disabled).toBe(false);
    await ui.update({ lang: "es" });
    expect(selected()).toEqual(["", ""]);
    expect(ui.rootNode.querySelector('[role="alert"]')?.textContent)
      .toBe(ui.t("engineLanguage.unsupported", { engine: "Quartz, Drama", lang: "es" }));
    expect(ui.button(ui.t("ab.make")).disabled).toBe(true);
    expect(ui.calls).toHaveLength(0);
  } finally { await ui.close(); }
});

it("does not invent an alternative or override a one-voice profile", async () => {
  const params = { model_profile: { route_id: "test", session: {}, request: {} } } as SpeechProject["settings"]["params"];
  const ui = await openDialog("en", { settings: { params } });
  try {
    expect(ui.rootNode.querySelectorAll("select")[1].value).toBe("");
    expect([...ui.rootNode.querySelectorAll('[role="alert"]')].map(node => node.textContent))
      .toEqual([ui.t("modelSpeech.unsupported")]);
    expect(ui.project.settings.params.model_profile?.route_id).toBe("test");
    expect(ui.button(ui.t("ab.make")).disabled).toBe(true);
    expect(ui.calls).toHaveLength(0);
  } finally { await ui.close(); }
});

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

it("closes a blind pair without a vote or a take edit", async () => {
  const ui = await openDialog("en");
  try {
    expect(ui.calls).toHaveLength(0);
    await ui.click(ui.button(ui.t("ab.make")));
    expect(ui.calls).toHaveLength(1);
    expect(ui.rootNode.textContent).toContain(ui.t("ab.tie"));
    expect(ui.rootNode.textContent).not.toMatch(/Quartz|Drama|Guest/);
    await act(async () => {
      document.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
    });
    expect(ui.onClose).toHaveBeenCalledOnce();
    expect(ui.decisions).toHaveLength(0);
    expect(ui.onPick).not.toHaveBeenCalled();
    expect(ui.project.chapters[0].blocks[0].active).toBe(3);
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
