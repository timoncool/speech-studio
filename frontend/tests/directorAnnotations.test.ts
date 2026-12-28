// @vitest-environment happy-dom
import { act, createElement } from "react";
import { afterAll, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import { bundles, LANGS } from "../src/locales/additions";
import pr051 from "../src/locales/additions/pr051.json";
import type { DirectorAnnotation, ReviewDecisionSignal } from "../src/lib/directorAnnotations";
import type { Block, SpeechProject } from "../src/lib/speech";

const keys = [
  "heading",
  "startBlock",
  "endBlock",
  "kind",
  "targetTempo",
  "pauseMs",
  "note",
  "referenceBlock",
  "referenceTake",
  "addMark",
  "editMark",
  "removeMark",
  "saveMark",
  "decision",
  "keepSignal",
  "requestChange",
  "pendingDecision",
  "remark",
  "saveDecision",
  "invalidOrder",
  "differentChapters",
  "adjacentOnly",
  "rangeChanged",
  "revisionConflict",
  "reloadMarks",
  "retrySave",
  "saveFailed",
  "saved",
  "rangeLabel",
] as const;

function requiredParams(key: (typeof keys)[number]): string[] {
  return key === "rangeLabel" ? ["start", "end"] : [];
}

function validate(data: typeof pr051) {
  expect(Object.keys(data).sort()).toEqual([...LANGS].sort());
  for (const lang of LANGS) {
    expect(Object.keys(data[lang]), lang).toEqual(["directorMarksUi"]);
    const messages = data[lang].directorMarksUi;
    for (const key of keys) {
      if (!Object.hasOwn(messages, key)) throw new Error(`${lang}:directorMarksUi.${key}`);
    }
    expect(Object.keys(messages).sort(), lang).toEqual([...keys].sort());
    for (const key of keys) {
      const label = `${lang}:directorMarksUi.${key}`;
      const value = messages[key];
      expect(typeof value, label).toBe("string");
      expect(value.trim(), label).not.toBe("");
      expect(value, label).not.toBe(key);
      expect(value, label).not.toContain("directorMarksUi.");
      const actual = [...value.matchAll(/{{(\w+)}}/g)].map(match => match[1]).sort();
      expect(actual, label).toEqual(requiredParams(key).sort());
      if (lang !== "en") expect(value, label).not.toBe(pr051.en.directorMarksUi[key]);
      if (lang === "ru") expect(value, label).toMatch(/[А-Яа-яЁё]/);
    }
  }
}

type Call = {
  method: string;
  path: string;
  search: URLSearchParams;
  body: unknown;
};
type Handler = (call: Call) => Response | Promise<Response>;

let i18n: typeof import("../src/lib/i18n").default;
let DirectorReviewAnnotations: typeof import("../src/components/speech/DirectorReviewAnnotations").default;
let DirectorReviewPanel: typeof import("../src/components/speech/DirectorReviewPanel").default;
let initialLanguage: string;
let htmlLang: string | null;
let savedStorage: [string, string][];
const request = vi.fn<typeof fetch>();
let handler: Handler = () => { throw new Error("unexpected request"); };

beforeAll(async () => {
  htmlLang = document.documentElement.getAttribute("lang");
  savedStorage = Array.from({ length: localStorage.length }, (_, index) => {
    const key = localStorage.key(index)!;
    return [key, localStorage.getItem(key)!];
  });
  request.mockResolvedValue(Response.json({}));
  vi.stubGlobal("fetch", request);
  i18n = (await import("../src/lib/i18n")).default;
  initialLanguage = i18n.language;
  DirectorReviewAnnotations = (await import("../src/components/speech/DirectorReviewAnnotations")).default;
  DirectorReviewPanel = (await import("../src/components/speech/DirectorReviewPanel")).default;
});

beforeEach(() => {
  handler = () => { throw new Error("unexpected request"); };
  request.mockReset();
  request.mockImplementation(async (input, init) => {
    const url = new URL(String(input), "http://localhost");
    if (url.pathname === "/settings/ui-lang") return Response.json({});
    let body: unknown = undefined;
    if (typeof init?.body === "string") body = JSON.parse(init.body);
    return handler({
      method: (init?.method ?? "GET").toUpperCase(),
      path: url.pathname,
      search: url.searchParams,
      body,
    });
  });
});

afterAll(async () => {
  request.mockReset();
  request.mockResolvedValue(Response.json({}));
  await i18n.changeLanguage(initialLanguage);
  if (htmlLang === null) document.documentElement.removeAttribute("lang");
  else document.documentElement.lang = htmlLang;
  localStorage.clear();
  for (const [key, value] of savedStorage) localStorage.setItem(key, value);
  vi.unstubAllGlobals();
});

function bodyRecord(value: unknown): Record<string, unknown> {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    throw new Error("expected a JSON object");
  }
  return value as Record<string, unknown>;
}

function byAria(root: ParentNode, name: string): HTMLElement {
  const found = Array.from(root.querySelectorAll<HTMLElement>("[aria-label]"))
    .find(element => element.getAttribute("aria-label") === name);
  if (!found) throw new Error(`Missing control: ${name}`);
  return found;
}

function buttonsByName(root: ParentNode, name: string): HTMLButtonElement[] {
  return Array.from(root.querySelectorAll<HTMLButtonElement>("button"))
    .filter(element => (element.getAttribute("aria-label") || element.textContent || "").trim() === name);
}

function buttonByName(root: ParentNode, name: string): HTMLButtonElement {
  const found = buttonsByName(root, name);
  if (!found.length) throw new Error(`Missing button: ${name}`);
  return found[0];
}

function field(root: ParentNode, name: string): HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement {
  const element = byAria(root, name);
  if (element instanceof HTMLInputElement || element instanceof HTMLSelectElement
      || element instanceof HTMLTextAreaElement) {
    return element;
  }
  throw new Error(`Not a form control: ${name}`);
}

function groupFor(root: ParentNode, fingerprint: string): HTMLElement {
  const element = root.querySelector<HTMLElement>(`[data-fingerprint="${fingerprint}"]`);
  if (!element) throw new Error(`Missing signal: ${fingerprint}`);
  return element;
}

async function setValue(control: HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement, value: string) {
  await act(async () => {
    const prototype = control instanceof HTMLSelectElement ? HTMLSelectElement.prototype
      : control instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
    const setter = Object.getOwnPropertyDescriptor(prototype, "value")?.set;
    if (!setter) throw new Error("value setter unavailable");
    setter.call(control, value);
    control.dispatchEvent(new Event(control instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
  });
}

async function click(element: HTMLElement) {
  await act(async () => { element.click(); });
}

async function until(check: () => void) {
  await act(async () => {
    await vi.waitFor(check, { timeout: 2000 });
  });
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(complete => { resolve = complete; });
  return { promise, resolve };
}

function makeBlock(id: string, text: string): Block {
  return {
    id,
    speaker: "narrator",
    voice: null,
    text,
    direction: "",
    pause_ms: null,
    hidden: false,
    takes: [],
    active: null,
    pinned: null,
    error: null,
    note: "",
    marker: "",
    start: null,
    end: null,
  };
}

function projectFixture(prefix: string): SpeechProject {
  return {
    kind: "speech",
    version: 1,
    name: "Book",
    created: 1,
    settings: {
      lang: "en",
      engine: "parakeet",
      params: {
        temperature: 0.7, top_k: 50, top_p: 0.9, seed_mode: "fixed", seed: 1,
        max_tokens: 0, steps: 1, speed: 1,
      },
      voice: null,
      pause_same_ms: 0,
      pause_switch_ms: 0,
      loudness: "off",
      qc: { asr_check: false, strictness: "normal", takes: 1, similarity: false },
      auto_stress: false,
      normalize: false,
      normalize_off: [],
      timeline: false,
      max_stretch: 1,
      lead_into_silence: false,
      room_tone: false,
      breaths: false,
      continuation: false,
      tidy_pauses: false,
      level_pieces: false,
      cloud_model: "",
      cloud_voice: "",
      cloud_values: {},
    },
    cast: {},
    chapters: [
      {
        id: "ch1",
        title: "Chapter one",
        blocks: [
          makeBlock("b1", `${prefix} one`),
          makeBlock("b2", `${prefix} two`),
          makeBlock("b3", `${prefix} three`),
        ],
      },
      {
        id: "ch2",
        title: "Chapter two",
        blocks: [makeBlock("b4", `${prefix} four`)],
      },
    ],
    dictionary: [],
  };
}

function textOfProject(project: SpeechProject): (id: string) => string {
  return (id: string) => {
    for (const chapter of project.chapters) {
      const block = chapter.blocks.find(item => item.id === id);
      if (block) return block.text;
    }
    return "";
  };
}

function annotationFixture(overrides: Partial<DirectorAnnotation> = {}): DirectorAnnotation {
  return {
    id: "a1",
    chapter: "ch1",
    start_id: "b1",
    end_id: "b2",
    plan: { kind: "tempo", target_wpm: 120 },
    ...overrides,
  };
}

function signalFixture(fingerprint: string, overrides: Partial<ReviewDecisionSignal> = {}): ReviewDecisionSignal {
  return {
    id: "b1",
    kind: "next",
    delta_pct: 30,
    fingerprint,
    decision: null,
    ...overrides,
  };
}

function marksProps(
  project: SpeechProject,
  overrides: {
    pid?: string;
    signals?: ReviewDecisionSignal[];
    snapshot?: string | null;
    revision?: number | null;
  } = {},
) {
  return {
    pid: overrides.pid === undefined ? "p" : overrides.pid,
    project,
    textOf: textOfProject(project),
    snapshot: overrides.snapshot === undefined ? "snap" : overrides.snapshot,
    revision: overrides.revision === undefined ? 10 : overrides.revision,
    signals: overrides.signals ? overrides.signals : [],
  };
}

function panelReport() {
  const comparison = { id: null, delta_pct: null, reason: "no_reference" };
  return {
    snapshot: "snap-panel",
    revision: 20,
    coverage: { selected: 1, audible: 1, measured: 1, words: 2, sample_rate: 24000, threshold_pct: 20 },
    blocks: [{
      id: "b1",
      status: "ready",
      start: 0,
      end: 24000,
      wpm: 120,
      active_wpm: 130,
      reason: null,
      comparisons: { previous: comparison, next: comparison, approved: comparison },
    }],
    joins: [],
    signals: [{ id: "b1", kind: "next", delta_pct: 30, fingerprint: "panel-fp" }],
  };
}

describe("director mark translations", () => {
  it("defines every independent key and interpolation in all six languages", () => {
    validate(pr051);
  });

  it("resolves every key from the real bundles and i18n with distinct interpolation values", () => {
    for (const lang of LANGS) {
      const t = i18n.getFixedT(lang, "t");
      for (const key of keys) {
        const path = `directorMarksUi.${key}`;
        const value = pr051[lang].directorMarksUi[key];
        expect(bundles[lang], `${lang}:${path}`).toHaveProperty(path, value);
        expect(i18n.getResource(lang, "t", path), `${lang}:${path}`).toBe(value);
        const start = `begin-${lang}`;
        const end = `finish-${lang}`;
        const args = key === "rangeLabel" ? { start, end } : {};
        const expected = key === "rangeLabel"
          ? value.replace("{{start}}", start).replace("{{end}}", end)
          : value;
        if (key === "rangeLabel") {
          expect(start).not.toBe(end);
          expect(expected).toContain(start);
          expect(expected).toContain(end);
        }
        const translate = t as unknown as (key: string, options?: Record<string, unknown>) => unknown;
        expect(translate(path, { ...args, returnDetails: true }), `${lang}:${path}`).toMatchObject({
          usedLng: lang,
          usedNS: "t",
          res: expected,
        });
      }
    }
  });

  it("detects local omissions, global omissions, changed parameters and raw keys on copies", () => {
    const local = structuredClone(pr051);
    Reflect.deleteProperty(local.zh.directorMarksUi, "heading");
    expect(() => validate(local)).toThrow("zh:directorMarksUi.heading");

    const global = structuredClone(pr051);
    for (const lang of LANGS) Reflect.deleteProperty(global[lang].directorMarksUi, "heading");
    expect(() => validate(global)).toThrow("en:directorMarksUi.heading");

    const wrong = structuredClone(pr051);
    Reflect.set(wrong.fr.directorMarksUi, "rangeLabel", "Plage : {{start}}");
    expect(() => validate(wrong)).toThrow("fr:directorMarksUi.rangeLabel");

    const raw = structuredClone(pr051);
    Reflect.set(raw.ru.directorMarksUi, "heading", "directorMarksUi.heading");
    expect(() => validate(raw)).toThrow("ru:directorMarksUi.heading");
  });
});

describe("mounted director mark controls", () => {
  it.each(LANGS)("exposes localized labels, names and conflict actions in %s", async lang => {
    await i18n.changeLanguage(lang);
    request.mockClear();
    const t = i18n.getFixedT(lang, "t");
    const project = projectFixture("First");
    const existing = annotationFixture();
    let writes = 0;
    handler = ({ method, path }) => {
      if (method === "GET" && path.endsWith("/projects/p/director/annotations")) {
        return Response.json({ revision: 5, annotations: [existing], invalid_ids: [] });
      }
      if (method === "POST" && path.endsWith("/projects/p/director/annotations")) {
        writes += 1;
        return Response.json({ error: "project_changed", detail: "stale" }, { status: 409 });
      }
      throw new Error(`${method} ${path}`);
    };
    const ui = await mount(createElement(DirectorReviewAnnotations, marksProps(project, {
      signals: [signalFixture("f1")],
    })));
    await until(() => {
      expect(ui.container.textContent).toContain(t("directorMarksUi.rangeLabel", {
        start: "First one",
        end: "First two",
      }));
    });
    expect(ui.container.textContent).toContain(t("directorMarksUi.heading"));
    expect(byAria(ui.container, t("speech.chapter")).tagName).toBe("SELECT");
    expect(byAria(ui.container, t("directorMarksUi.startBlock")).tagName).toBe("SELECT");
    expect(byAria(ui.container, t("directorMarksUi.endBlock")).tagName).toBe("SELECT");
    expect(byAria(ui.container, t("directorMarksUi.kind")).tagName).toBe("SELECT");
    expect(byAria(ui.container, t("directorMarksUi.note")).tagName).toBe("TEXTAREA");
    expect(buttonByName(ui.container, t("directorMarksUi.addMark"))).toBeTruthy();
    expect(buttonByName(ui.container, t("directorMarksUi.editMark"))).toBeTruthy();
    expect(buttonByName(ui.container, t("directorMarksUi.removeMark"))).toBeTruthy();
    expect(buttonByName(ui.container, t("directorMarksUi.saveMark"))).toBeTruthy();
    expect(new Set([
      t("directorMarksUi.addMark"),
      t("directorMarksUi.saveMark"),
      t("directorMarksUi.removeMark"),
    ]).size).toBe(3);

    const signalGroup = groupFor(ui.container, "f1");
    expect(byAria(signalGroup, t("directorMarksUi.decision")).tagName).toBe("SELECT");
    expect(byAria(signalGroup, t("directorMarksUi.remark")).tagName).toBe("TEXTAREA");
    expect(buttonByName(signalGroup, t("directorMarksUi.saveDecision"))).toBeTruthy();
    expect(Array.from((field(signalGroup, t("directorMarksUi.decision")) as HTMLSelectElement).options)
      .map(option => option.textContent)).toEqual([
        t("directorMarksUi.keepSignal"),
        t("directorMarksUi.requestChange"),
        t("directorMarksUi.pendingDecision"),
      ]);

    await click(buttonByName(ui.container, t("directorMarksUi.editMark")));
    expect(field(ui.container, t("directorMarksUi.targetTempo"))).toBeTruthy();
    await setValue(field(ui.container, t("directorMarksUi.kind")), "pause");
    expect(field(ui.container, t("directorMarksUi.pauseMs"))).toBeTruthy();
    await setValue(field(ui.container, t("directorMarksUi.kind")), "note");
    expect(field(ui.container, t("directorMarksUi.note"))).toBeTruthy();
    await setValue(field(ui.container, t("directorMarksUi.kind")), "reference");
    expect(field(ui.container, t("directorMarksUi.referenceBlock"))).toBeTruthy();
    expect(field(ui.container, t("directorMarksUi.referenceTake"))).toBeTruthy();
    await setValue(field(ui.container, t("directorMarksUi.kind")), "tempo");

    await click(buttonByName(ui.container, t("directorMarksUi.saveMark")));
    await until(() => expect(ui.container.textContent).toContain(t("directorMarksUi.revisionConflict")));
    expect(writes).toBe(1);
    expect(buttonByName(ui.container, t("directorMarksUi.reloadMarks"))).toBeTruthy();
    expect(buttonByName(ui.container, t("directorMarksUi.retrySave"))).toBeTruthy();
    expect(t("directorMarksUi.reloadMarks")).not.toBe(t("directorMarksUi.retrySave"));
  });

  it("creates, edits and deletes a mark before audio without touching QC or approval", async () => {
    await i18n.changeLanguage("en");
    request.mockClear();
    const t = i18n.getFixedT("en", "t");
    const project = projectFixture("First");
    const stored: Record<string, unknown>[] = [];
    const postBodies: Record<string, unknown>[] = [];
    let revision = 5;
    handler = ({ method, path, body }) => {
      if (method === "GET" && path.endsWith("/projects/p/director/annotations")) {
        return Response.json({ revision, annotations: stored, invalid_ids: [] });
      }
      if (method === "POST" && path.endsWith("/projects/p/director/annotations")) {
        const record = bodyRecord(body);
        postBodies.push(record);
        const id = typeof record.id === "string" ? record.id : "a/1";
        const annotation = {
          id,
          chapter: record.chapter,
          start_id: record.start_id,
          end_id: record.end_id,
          plan: record.plan,
        };
        const index = stored.findIndex(item => item.id === id);
        if (index >= 0) stored.splice(index, 1, annotation);
        else stored.push(annotation);
        revision += 1;
        return Response.json({ annotation, revision });
      }
      if (method === "DELETE" && path.endsWith("/projects/p/director/annotations/a%2F1")) {
        const index = stored.findIndex(item => item.id === "a/1");
        if (index >= 0) stored.splice(index, 1);
        revision += 1;
        return Response.json({ id: "a/1", revision });
      }
      throw new Error(`${method} ${path}`);
    };
    const ui = await mount(createElement(DirectorReviewPanel, {
      pid: "p",
      refresh: project,
      textOf: textOfProject(project),
      onJump: () => {},
      onClose: () => {},
      markers: null,
      pps: 1,
    }));
    await until(() => expect((field(ui.container, t("speech.chapter")) as HTMLSelectElement).disabled).toBe(false));

    await setValue(field(ui.container, t("speech.chapter")), "ch1");
    await setValue(field(ui.container, t("directorMarksUi.startBlock")), "b1");
    await setValue(field(ui.container, t("directorMarksUi.endBlock")), "b3");
    await setValue(field(ui.container, t("directorMarksUi.kind")), "note");
    await setValue(field(ui.container, t("directorMarksUi.note")), "Warm read");
    await click(buttonByName(ui.container, t("directorMarksUi.saveMark")));
    await until(() => {
      expect(ui.container.querySelector('[data-annotation-id="a/1"]')).not.toBeNull();
      expect(ui.container.textContent).toContain(t("directorMarksUi.rangeLabel", {
        start: "First one",
        end: "First three",
      }));
    });
    expect(postBodies[0]).toEqual({
      revision: 5,
      chapter: "ch1",
      start_id: "b1",
      end_id: "b3",
      plan: { kind: "note", text: "Warm read" },
    });

    await click(buttonByName(ui.container, t("directorMarksUi.editMark")));
    expect((field(ui.container, t("directorMarksUi.note")) as HTMLTextAreaElement).value).toBe("Warm read");
    await setValue(field(ui.container, t("directorMarksUi.endBlock")), "b2");
    await setValue(field(ui.container, t("directorMarksUi.note")), "Warmer read");
    await click(buttonByName(ui.container, t("directorMarksUi.saveMark")));
    await until(() => {
      expect(ui.container.textContent).toContain(t("directorMarksUi.rangeLabel", {
        start: "First one",
        end: "First two",
      }));
    });
    expect(postBodies[1]).toEqual({
      revision: 6,
      id: "a/1",
      chapter: "ch1",
      start_id: "b1",
      end_id: "b2",
      plan: { kind: "note", text: "Warmer read" },
    });

    await click(buttonByName(ui.container, t("directorMarksUi.removeMark")));
    await until(() => expect(ui.container.querySelector('[data-annotation-id="a/1"]')).toBeNull());
    const deleteCall = request.mock.calls.find(([input, init]) => {
      const url = new URL(String(input), "http://localhost");
      return (init?.method ?? "GET").toUpperCase() === "DELETE"
        && url.pathname.endsWith("/projects/p/director/annotations/a%2F1");
    });
    expect(deleteCall).toBeTruthy();
    const deleteUrl = new URL(String(deleteCall![0]), "http://localhost");
    expect(deleteUrl.searchParams.get("revision")).toBe("7");

    for (const [input, init] of request.mock.calls) {
      const url = new URL(String(input), "http://localhost");
      const method = (init?.method ?? "GET").toUpperCase();
      for (const part of ["/takes", "/timeline", "/preview", "/media", "/blocks/", "/quality", "/check", "/approve"]) {
        expect(url.pathname).not.toContain(part);
      }
      if (method === "GET" || url.pathname === "/settings/ui-lang") continue;
      expect(["POST", "DELETE"]).toContain(method);
      expect(url.pathname).toMatch(/\/projects\/p\/director\/annotations(?:\/|$)/);
    }
  });

  it("sends reference, tempo and pause plans with empty optional data omitted", async () => {
    await i18n.changeLanguage("en");
    request.mockClear();
    const t = i18n.getFixedT("en", "t");
    const project = projectFixture("First");
    const postBodies: Record<string, unknown>[] = [];
    const stored: Record<string, unknown>[] = [];
    let revision = 4;
    handler = ({ method, path, body }) => {
      if (method === "GET" && path.endsWith("/projects/p/director/annotations")) {
        return Response.json({ revision, annotations: stored, invalid_ids: [] });
      }
      if (method === "POST" && path.endsWith("/projects/p/director/annotations")) {
        const record = bodyRecord(body);
        postBodies.push(record);
        const annotation = {
          id: "r1",
          chapter: record.chapter,
          start_id: record.start_id,
          end_id: record.end_id,
          plan: record.plan,
        };
        stored.splice(0, stored.length, annotation);
        revision += 1;
        return Response.json({ annotation, revision });
      }
      throw new Error(`${method} ${path}`);
    };
    const ui = await mount(createElement(DirectorReviewAnnotations, marksProps(project)));
    await until(() => expect((field(ui.container, t("speech.chapter")) as HTMLSelectElement).disabled).toBe(false));
    await setValue(field(ui.container, t("speech.chapter")), "ch1");
    await setValue(field(ui.container, t("directorMarksUi.startBlock")), "b1");
    await setValue(field(ui.container, t("directorMarksUi.endBlock")), "b2");
    await setValue(field(ui.container, t("directorMarksUi.kind")), "reference");
    await setValue(field(ui.container, t("directorMarksUi.referenceBlock")), "b4");
    await click(buttonByName(ui.container, t("directorMarksUi.saveMark")));
    await until(() => expect(ui.container.querySelector('[data-annotation-id="r1"]')).not.toBeNull());
    expect(postBodies[0]).toEqual({
      revision: 4,
      chapter: "ch1",
      start_id: "b1",
      end_id: "b2",
      plan: { kind: "reference", block_id: "b4" },
    });
    expect(Object.hasOwn(bodyRecord(postBodies[0].plan), "take")).toBe(false);

    await click(buttonByName(ui.container, t("directorMarksUi.editMark")));
    await setValue(field(ui.container, t("directorMarksUi.kind")), "tempo");
    await setValue(field(ui.container, t("directorMarksUi.targetTempo")), "135");
    await click(buttonByName(ui.container, t("directorMarksUi.saveMark")));
    await until(() => expect(postBodies).toHaveLength(2));
    expect(postBodies[1]).toEqual({
      revision: 5,
      id: "r1",
      chapter: "ch1",
      start_id: "b1",
      end_id: "b2",
      plan: { kind: "tempo", target_wpm: 135 },
    });

    await click(buttonByName(ui.container, t("directorMarksUi.editMark")));
    await setValue(field(ui.container, t("directorMarksUi.kind")), "pause");
    await setValue(field(ui.container, t("directorMarksUi.pauseMs")), "350");
    await click(buttonByName(ui.container, t("directorMarksUi.saveMark")));
    await until(() => expect(postBodies).toHaveLength(3));
    expect(postBodies[2]).toEqual({
      revision: 6,
      id: "r1",
      chapter: "ch1",
      start_id: "b1",
      end_id: "b2",
      plan: { kind: "pause", pause_ms: 350 },
    });
  });

  it("refuses reversed, cross-chapter and non-adjacent pause ranges without sending a write", async () => {
    await i18n.changeLanguage("en");
    request.mockClear();
    const t = i18n.getFixedT("en", "t");
    const project = projectFixture("First");
    handler = ({ method, path }) => {
      if (method === "GET" && path.endsWith("/projects/p/director/annotations")) {
        return Response.json({ revision: 5, annotations: [], invalid_ids: [] });
      }
      throw new Error(`${method} ${path}`);
    };
    const ui = await mount(createElement(DirectorReviewAnnotations, marksProps(project)));
    await until(() => expect((field(ui.container, t("speech.chapter")) as HTMLSelectElement).disabled).toBe(false));

    await setValue(field(ui.container, t("speech.chapter")), "ch1");
    await setValue(field(ui.container, t("directorMarksUi.startBlock")), "b1");
    await setValue(field(ui.container, t("directorMarksUi.endBlock")), "b3");
    await setValue(field(ui.container, t("directorMarksUi.kind")), "pause");
    await until(() => expect(ui.container.textContent).toContain(t("directorMarksUi.adjacentOnly")));
    expect(buttonByName(ui.container, t("directorMarksUi.saveMark")).disabled).toBe(true);

    await setValue(field(ui.container, t("directorMarksUi.startBlock")), "b3");
    await setValue(field(ui.container, t("directorMarksUi.endBlock")), "b1");
    await until(() => expect(ui.container.textContent).toContain(t("directorMarksUi.invalidOrder")));
    expect(buttonByName(ui.container, t("directorMarksUi.saveMark")).disabled).toBe(true);

    await setValue(field(ui.container, t("speech.chapter")), "ch2");
    await until(() => expect(ui.container.textContent).toContain(t("directorMarksUi.differentChapters")));
    expect(buttonByName(ui.container, t("directorMarksUi.saveMark")).disabled).toBe(true);

    await setValue(field(ui.container, t("speech.chapter")), "ch1");
    await setValue(field(ui.container, t("directorMarksUi.startBlock")), "b1");
    await setValue(field(ui.container, t("directorMarksUi.endBlock")), "b2");
    await until(() => expect(buttonByName(ui.container, t("directorMarksUi.saveMark")).disabled).toBe(false));
    expect(ui.container.textContent).not.toContain(t("directorMarksUi.adjacentOnly"));

    const writes = request.mock.calls.filter(([input, init]) => {
      const method = (init?.method ?? "GET").toUpperCase();
      return method !== "GET" && new URL(String(input), "http://localhost").pathname !== "/settings/ui-lang";
    });
    expect(writes).toEqual([]);
  });

  it("keeps the form on conflicts and network errors, then reloads and retries explicitly", async () => {
    await i18n.changeLanguage("en");
    request.mockClear();
    const t = i18n.getFixedT("en", "t");
    const project = projectFixture("First");
    const stored: Record<string, unknown>[] = [];
    const postBodies: Record<string, unknown>[] = [];
    let gets = 0;
    handler = ({ method, path, body }) => {
      if (method === "GET" && path.endsWith("/projects/p/director/annotations")) {
        gets += 1;
        return Response.json({ revision: gets === 1 ? 5 : 7, annotations: stored, invalid_ids: [] });
      }
      if (method === "POST" && path.endsWith("/projects/p/director/annotations")) {
        const record = bodyRecord(body);
        postBodies.push(record);
        if (postBodies.length === 1) {
          return Response.json({ error: "project_changed", detail: "stale" }, { status: 409 });
        }
        if (postBodies.length === 2) throw new TypeError("offline");
        const annotation = {
          id: "a1",
          chapter: record.chapter,
          start_id: record.start_id,
          end_id: record.end_id,
          plan: record.plan,
        };
        stored.push(annotation);
        return Response.json({ annotation, revision: 8 });
      }
      throw new Error(`${method} ${path}`);
    };
    const ui = await mount(createElement(DirectorReviewAnnotations, marksProps(project)));
    await until(() => expect((field(ui.container, t("speech.chapter")) as HTMLSelectElement).disabled).toBe(false));

    await setValue(field(ui.container, t("speech.chapter")), "ch1");
    await setValue(field(ui.container, t("directorMarksUi.startBlock")), "b1");
    await setValue(field(ui.container, t("directorMarksUi.endBlock")), "b2");
    await setValue(field(ui.container, t("directorMarksUi.kind")), "note");
    await setValue(field(ui.container, t("directorMarksUi.note")), "Draft note");
    await click(buttonByName(ui.container, t("directorMarksUi.saveMark")));
    await until(() => expect(ui.container.textContent).toContain(t("directorMarksUi.revisionConflict")));
    expect((field(ui.container, t("directorMarksUi.note")) as HTMLTextAreaElement).value).toBe("Draft note");
    expect(postBodies).toHaveLength(1);
    expect(buttonByName(ui.container, t("directorMarksUi.reloadMarks"))).toBeTruthy();
    expect(buttonByName(ui.container, t("directorMarksUi.retrySave"))).toBeTruthy();

    await act(async () => { await Promise.resolve(); });
    expect(postBodies).toHaveLength(1);

    await click(buttonByName(ui.container, t("directorMarksUi.reloadMarks")));
    await until(() => expect(gets).toBe(2));
    await until(() => expect((field(ui.container, t("speech.chapter")) as HTMLSelectElement).disabled).toBe(false));
    expect((field(ui.container, t("directorMarksUi.note")) as HTMLTextAreaElement).value).toBe("Draft note");
    expect(postBodies).toHaveLength(1);

    await click(buttonByName(ui.container, t("directorMarksUi.retrySave")));
    await until(() => expect(ui.container.textContent).toContain(t("directorMarksUi.saveFailed")));
    expect((field(ui.container, t("directorMarksUi.note")) as HTMLTextAreaElement).value).toBe("Draft note");
    expect(postBodies).toHaveLength(2);

    await click(buttonByName(ui.container, t("directorMarksUi.retrySave")));
    await until(() => expect(ui.container.querySelector('[data-annotation-id="a1"]')).not.toBeNull());
    expect((field(ui.container, t("directorMarksUi.note")) as HTMLTextAreaElement).value).toBe("Draft note");
    expect(postBodies.map(body => body.revision)).toEqual([5, 7, 7]);
  });

  it("uses a mark write revision for later marks without carrying it onto the old report", async () => {
    await i18n.changeLanguage("en");
    request.mockClear();
    const t = i18n.getFixedT("en", "t");
    const project = projectFixture("First");
    const decisionBodies: Record<string, unknown>[] = [];
    let revision = 10;
    const stored: Record<string, unknown>[] = [];
    handler = ({ method, path, body }) => {
      if (method === "GET" && path.endsWith("/projects/p/director/annotations")) {
        return Response.json({ revision, annotations: stored, invalid_ids: [] });
      }
      if (method === "POST" && path.endsWith("/projects/p/director/annotations")) {
        const record = bodyRecord(body);
        const annotation = {
          id: "a1",
          chapter: record.chapter,
          start_id: record.start_id,
          end_id: record.end_id,
          plan: record.plan,
        };
        stored.splice(0, stored.length, annotation);
        revision += 1;
        return Response.json({ annotation, revision });
      }
      if (method === "POST" && path.endsWith("/projects/p/director/decisions")) {
        const record = bodyRecord(body);
        decisionBodies.push(record);
        return Response.json({
          fingerprint: record.fingerprint,
          decision: record.decision,
          remark: record.remark,
          revision: 13,
        });
      }
      throw new Error(`${method} ${path}`);
    };
    const signal = signalFixture("f1");
    const ui = await mount(createElement(DirectorReviewAnnotations, marksProps(project, {
      snapshot: "snap-a",
      revision: 10,
      signals: [signal],
    })));
    await until(() => expect((field(ui.container, t("speech.chapter")) as HTMLSelectElement).disabled).toBe(false));
    await setValue(field(ui.container, t("speech.chapter")), "ch1");
    await setValue(field(ui.container, t("directorMarksUi.startBlock")), "b1");
    await setValue(field(ui.container, t("directorMarksUi.endBlock")), "b2");
    await setValue(field(ui.container, t("directorMarksUi.kind")), "note");
    await setValue(field(ui.container, t("directorMarksUi.note")), "A mark");
    await click(buttonByName(ui.container, t("directorMarksUi.saveMark")));
    await until(() => expect(ui.container.querySelector('[data-annotation-id="a1"]')).not.toBeNull());
    const group = groupFor(ui.container, "f1");
    expect(ui.container.textContent).toContain(t("directorMarksUi.revisionConflict"));
    expect(buttonByName(group, t("directorMarksUi.saveDecision")).disabled).toBe(true);
    expect(decisionBodies).toEqual([]);

    await ui.rerender(createElement(DirectorReviewAnnotations, marksProps(project, {
      snapshot: "snap-b",
      revision: 12,
      signals: [signal],
    })));
    await until(() => expect(buttonByName(group, t("directorMarksUi.saveDecision")).disabled).toBe(false));
    await setValue(field(group, t("directorMarksUi.decision")), "accept");
    await click(buttonByName(group, t("directorMarksUi.saveDecision")));
    await until(() => expect(decisionBodies).toHaveLength(1));
    expect(decisionBodies[0]).toEqual({
      revision: 12,
      snapshot: "snap-b",
      fingerprint: "f1",
      decision: "accept",
      remark: null,
    });
  });

  it("saves a signal decision with its comment only after the server answers", async () => {
    await i18n.changeLanguage("en");
    request.mockClear();
    const t = i18n.getFixedT("en", "t");
    const project = projectFixture("First");
    const pending = deferred<Response>();
    const decisionBodies: Record<string, unknown>[] = [];
    handler = ({ method, path, body }) => {
      if (method === "GET" && path.endsWith("/projects/p/director/annotations")) {
        return Response.json({ revision: 20, annotations: [], invalid_ids: [] });
      }
      if (method === "POST" && path.endsWith("/projects/p/director/decisions")) {
        decisionBodies.push(bodyRecord(body));
        return pending.promise;
      }
      throw new Error(`${method} ${path}`);
    };
    const ui = await mount(createElement(DirectorReviewAnnotations, marksProps(project, {
      snapshot: "snap-20",
      revision: 20,
      signals: [signalFixture("f1")],
    })));
    await until(() => expect((field(ui.container, t("speech.chapter")) as HTMLSelectElement).disabled).toBe(false));
    const group = groupFor(ui.container, "f1");
    await setValue(field(group, t("directorMarksUi.decision")), "accept");
    await setValue(field(group, t("directorMarksUi.remark")), "Keep this take");
    await click(buttonByName(group, t("directorMarksUi.saveDecision")));
    expect(decisionBodies).toEqual([{
      revision: 20,
      snapshot: "snap-20",
      fingerprint: "f1",
      decision: "accept",
      remark: "Keep this take",
    }]);
    expect(group.querySelector('[role="status"]')).toBeNull();
    expect((field(group, t("directorMarksUi.decision")) as HTMLSelectElement).value).toBe("accept");
    expect((field(group, t("directorMarksUi.remark")) as HTMLTextAreaElement).value).toBe("Keep this take");

    await act(async () => {
      pending.resolve(Response.json({
        fingerprint: "f1",
        decision: "accept",
        remark: "Keep this take",
        revision: 21,
      }));
      await pending.promise;
    });
    await until(() => expect(group.querySelector('[role="status"]')?.textContent).toBe(t("directorMarksUi.saved")));
    expect((field(group, t("directorMarksUi.decision")) as HTMLSelectElement).value).toBe("accept");
    expect((field(group, t("directorMarksUi.remark")) as HTMLTextAreaElement).value).toBe("Keep this take");

    for (const [input, init] of request.mock.calls) {
      const url = new URL(String(input), "http://localhost");
      const method = (init?.method ?? "GET").toUpperCase();
      if (method === "GET" || url.pathname === "/settings/ui-lang") continue;
      expect(method).toBe("POST");
      expect(url.pathname).toMatch(/\/projects\/p\/director\/(?:annotations|decisions)$/);
    }
  });

  it("keeps an unsaved decision draft through a conflict and uses a fresh report revision", async () => {
    await i18n.changeLanguage("en");
    request.mockClear();
    const t = i18n.getFixedT("en", "t");
    const project = projectFixture("First");
    const decisionBodies: Record<string, unknown>[] = [];
    handler = ({ method, path, body }) => {
      if (method === "GET" && path.endsWith("/projects/p/director/annotations")) {
        return Response.json({ revision: 10, annotations: [], invalid_ids: [] });
      }
      if (method === "POST" && path.endsWith("/projects/p/director/decisions")) {
        const record = bodyRecord(body);
        decisionBodies.push(record);
        if (decisionBodies.length === 1) {
          return Response.json({ error: "project_changed", detail: "stale" }, { status: 409 });
        }
        return Response.json({
          fingerprint: record.fingerprint,
          decision: record.decision,
          remark: record.remark,
          revision: 13,
        });
      }
      throw new Error(`${method} ${path}`);
    };
    const signal = signalFixture("f1");
    const ui = await mount(createElement(DirectorReviewAnnotations, marksProps(project, {
      snapshot: "snap-old",
      revision: 10,
      signals: [signal],
    })));
    await until(() => expect((field(ui.container, t("speech.chapter")) as HTMLSelectElement).disabled).toBe(false));
    const group = groupFor(ui.container, "f1");
    await setValue(field(group, t("directorMarksUi.decision")), "fix");
    await setValue(field(group, t("directorMarksUi.remark")), "Fix and keep");
    await click(buttonByName(group, t("directorMarksUi.saveDecision")));
    await until(() => expect(group.textContent).toContain(t("directorMarksUi.revisionConflict")));
    expect(group.querySelector('[role="status"]')).toBeNull();
    expect(buttonsByName(group, t("directorMarksUi.reloadMarks"))).toHaveLength(1);
    expect(buttonsByName(group, t("directorMarksUi.retrySave"))).toHaveLength(1);
    expect((field(group, t("directorMarksUi.decision")) as HTMLSelectElement).value).toBe("fix");
    expect((field(group, t("directorMarksUi.remark")) as HTMLTextAreaElement).value).toBe("Fix and keep");
    expect(decisionBodies).toEqual([{
      revision: 10,
      snapshot: "snap-old",
      fingerprint: "f1",
      decision: "fix",
      remark: "Fix and keep",
    }]);

    await ui.rerender(createElement(DirectorReviewAnnotations, marksProps(project, {
      snapshot: "snap-new",
      revision: 12,
      signals: [signal],
    })));
    await until(() => expect(group.textContent).not.toContain(t("directorMarksUi.revisionConflict")));
    expect((field(group, t("directorMarksUi.decision")) as HTMLSelectElement).value).toBe("fix");
    expect((field(group, t("directorMarksUi.remark")) as HTMLTextAreaElement).value).toBe("Fix and keep");

    await click(buttonByName(group, t("directorMarksUi.saveDecision")));
    await until(() => expect(group.querySelector('[role="status"]')?.textContent)
      .toBe(t("directorMarksUi.saved")));
    expect(decisionBodies[1]).toEqual({
      revision: 12,
      snapshot: "snap-new",
      fingerprint: "f1",
      decision: "fix",
      remark: "Fix and keep",
    });
  });

  it("keeps two same-block decisions independent and restores only the matching fingerprint", async () => {
    await i18n.changeLanguage("en");
    request.mockClear();
    const t = i18n.getFixedT("en", "t");
    const project = projectFixture("First");
    const decisionBodies: Record<string, unknown>[] = [];
    handler = ({ method, path, body }) => {
      if (method === "GET" && path.endsWith("/projects/p/director/annotations")) {
        return Response.json({ revision: 10, annotations: [], invalid_ids: [] });
      }
      if (method === "POST" && path.endsWith("/projects/p/director/decisions")) {
        const record = bodyRecord(body);
        decisionBodies.push(record);
        return Response.json({
          fingerprint: record.fingerprint,
          decision: record.decision,
          remark: record.remark,
          revision: 10 + decisionBodies.length,
        });
      }
      throw new Error(`${method} ${path}`);
    };
    const first = signalFixture("f1", { kind: "previous", delta_pct: -25 });
    const second = signalFixture("f2", { kind: "next", delta_pct: 30 });
    const ui = await mount(createElement(DirectorReviewAnnotations, marksProps(project, {
      snapshot: "snap-a",
      revision: 10,
      signals: [first, second],
    })));
    await until(() => expect((field(ui.container, t("speech.chapter")) as HTMLSelectElement).disabled).toBe(false));

    const firstGroup = groupFor(ui.container, "f1");
    const secondGroup = groupFor(ui.container, "f2");
    await setValue(field(firstGroup, t("directorMarksUi.decision")), "accept");
    await setValue(field(firstGroup, t("directorMarksUi.remark")), "First note");
    await setValue(field(secondGroup, t("directorMarksUi.decision")), "fix");
    await setValue(field(secondGroup, t("directorMarksUi.remark")), "Second note");

    await click(buttonByName(firstGroup, t("directorMarksUi.saveDecision")));
    await until(() => expect(firstGroup.querySelector('[role="status"]')?.textContent).toBe(t("directorMarksUi.saved")));
    expect(secondGroup.querySelector('[role="status"]')).toBeNull();
    expect((field(secondGroup, t("directorMarksUi.decision")) as HTMLSelectElement).value).toBe("fix");
    expect((field(secondGroup, t("directorMarksUi.remark")) as HTMLTextAreaElement).value).toBe("Second note");

    await click(buttonByName(secondGroup, t("directorMarksUi.saveDecision")));
    await until(() => expect(secondGroup.querySelector('[role="status"]')?.textContent).toBe(t("directorMarksUi.saved")));
    expect(decisionBodies).toEqual([
      { revision: 10, snapshot: "snap-a", fingerprint: "f1", decision: "accept", remark: "First note" },
      { revision: 11, snapshot: "snap-a", fingerprint: "f2", decision: "fix", remark: "Second note" },
    ]);

    await ui.rerender(createElement(DirectorReviewAnnotations, marksProps(project, {
      snapshot: "snap-a",
      revision: 10,
      signals: [second],
    })));
    await until(() => expect(groupFor(ui.container, "f2").querySelector('[role="status"]')?.textContent)
      .toBe(t("directorMarksUi.saved")));
    expect(ui.container.querySelector('[data-fingerprint="f1"]')).toBeNull();

    const changed = signalFixture("f3", { kind: "next", delta_pct: 35 });
    await ui.rerender(createElement(DirectorReviewAnnotations, marksProps(project, {
      snapshot: "snap-b",
      revision: 12,
      signals: [changed],
    })));
    await until(() => expect(ui.container.querySelector('[data-fingerprint="f3"]')).not.toBeNull());
    const changedGroup = groupFor(ui.container, "f3");
    expect((field(changedGroup, t("directorMarksUi.decision")) as HTMLSelectElement).value).toBe("dismiss");
    expect((field(changedGroup, t("directorMarksUi.remark")) as HTMLTextAreaElement).value).toBe("");
    expect(changedGroup.querySelector('[role="status"]')).toBeNull();
    expect(changedGroup.textContent).toContain("First one");

    await ui.rerender(createElement(DirectorReviewAnnotations, marksProps(project, {
      snapshot: "snap-b",
      revision: 12,
      signals: [first],
    })));
    await until(() => expect(ui.container.querySelector('[data-fingerprint="f1"]')).not.toBeNull());
    const restored = groupFor(ui.container, "f1");
    expect((field(restored, t("directorMarksUi.decision")) as HTMLSelectElement).value).toBe("accept");
    expect((field(restored, t("directorMarksUi.remark")) as HTMLTextAreaElement).value).toBe("First note");
    expect(restored.querySelector('[role="status"]')?.textContent).toBe(t("directorMarksUi.saved"));
  });

  it("ignores a stale save response after switching to another project", async () => {
    await i18n.changeLanguage("en");
    request.mockClear();
    const t = i18n.getFixedT("en", "t");
    const firstProject = projectFixture("First");
    const secondProject = projectFixture("Second");
    const pending = deferred<Response>();
    const secondMark = annotationFixture({
      id: "p2mark",
      plan: { kind: "note", text: "Second project mark" },
    });
    handler = ({ method, path }) => {
      if (method === "GET" && path.endsWith("/projects/p1/director/annotations")) {
        return Response.json({ revision: 1, annotations: [], invalid_ids: [] });
      }
      if (method === "POST" && path.endsWith("/projects/p1/director/annotations")) {
        return pending.promise;
      }
      if (method === "GET" && path.endsWith("/projects/p2/director/annotations")) {
        return Response.json({ revision: 3, annotations: [secondMark], invalid_ids: [] });
      }
      throw new Error(`${method} ${path}`);
    };
    const ui = await mount(createElement(DirectorReviewAnnotations, marksProps(firstProject, {
      pid: "p1",
      snapshot: null,
      revision: null,
    })));
    await until(() => expect((field(ui.container, t("speech.chapter")) as HTMLSelectElement).disabled).toBe(false));
    await setValue(field(ui.container, t("speech.chapter")), "ch1");
    await setValue(field(ui.container, t("directorMarksUi.startBlock")), "b1");
    await setValue(field(ui.container, t("directorMarksUi.endBlock")), "b2");
    await setValue(field(ui.container, t("directorMarksUi.kind")), "note");
    await setValue(field(ui.container, t("directorMarksUi.note")), "Stale save");
    await click(buttonByName(ui.container, t("directorMarksUi.saveMark")));

    await ui.rerender(createElement(DirectorReviewAnnotations, marksProps(secondProject, {
      pid: "p2",
      snapshot: null,
      revision: null,
    })));
    await until(() => expect(ui.container.textContent).toContain(t("directorMarksUi.rangeLabel", {
      start: "Second one",
      end: "Second two",
    })));
    await act(async () => {
      pending.resolve(Response.json({
        annotation: {
          id: "p1mark",
          chapter: "ch1",
          start_id: "b1",
          end_id: "b2",
          plan: { kind: "note", text: "Stale save" },
        },
        revision: 2,
      }));
      await pending.promise;
    });
    expect(ui.container.querySelector('[data-annotation-id="p1mark"]')).toBeNull();
    expect(ui.container.textContent).not.toContain("Stale save");
    expect(ui.container.querySelector('[data-annotation-id="p2mark"]')).not.toBeNull();
  });

  it("passes reviewed 050 signals and their snapshot/revision into the mounted panel decisions", async () => {
    await i18n.changeLanguage("en");
    request.mockClear();
    const t = i18n.getFixedT("en", "t");
    const project = projectFixture("First");
    const decisionBodies: Record<string, unknown>[] = [];
    handler = ({ method, path, body }) => {
      if (method === "GET" && path.endsWith("/projects/p/director/annotations")) {
        return Response.json({ revision: 20, annotations: [], invalid_ids: [] });
      }
      if (method === "POST" && path.endsWith("/projects/p/director/review")) {
        return Response.json(panelReport());
      }
      if (method === "POST" && path.endsWith("/projects/p/director/decisions")) {
        const record = bodyRecord(body);
        decisionBodies.push(record);
        return Response.json({
          fingerprint: record.fingerprint,
          decision: record.decision,
          remark: record.remark,
          revision: 21,
        });
      }
      throw new Error(`${method} ${path}`);
    };
    const ui = await mount(createElement(DirectorReviewPanel, {
      pid: "p",
      refresh: project,
      textOf: textOfProject(project),
      onJump: () => {},
      onClose: () => {},
      markers: null,
      pps: 1,
    }));
    await until(() => expect((field(ui.container, t("speech.chapter")) as HTMLSelectElement).disabled).toBe(false));
    await click(buttonByName(ui.container, t("directorReviewUi.run")));
    await until(() => expect(ui.container.querySelector('[data-fingerprint="panel-fp"]')).not.toBeNull());
    const group = groupFor(ui.container, "panel-fp");
    await setValue(field(group, t("directorMarksUi.decision")), "fix");
    await setValue(field(group, t("directorMarksUi.remark")), "Needs a fix");
    await click(buttonByName(group, t("directorMarksUi.saveDecision")));
    await until(() => expect(group.querySelector('[role="status"]')?.textContent)
      .toBe(t("directorMarksUi.saved")));
    expect(decisionBodies).toEqual([{
      revision: 20,
      snapshot: "snap-panel",
      fingerprint: "panel-fp",
      decision: "fix",
      remark: "Needs a fix",
    }]);
    for (const [input, init] of request.mock.calls) {
      const url = new URL(String(input), "http://localhost");
      const method = (init?.method ?? "GET").toUpperCase();
      if (method === "GET" || url.pathname === "/settings/ui-lang") continue;
      expect(url.pathname).not.toContain("/blocks/");
      expect(url.pathname).not.toContain("/qc");
      expect(url.pathname).not.toContain("/approve");
      if (url.pathname.startsWith("/projects/p") && !url.pathname.includes("/director/")) {
        expect(method).not.toBe("PUT");
        expect(method).not.toBe("PATCH");
      }
    }
  });
});
