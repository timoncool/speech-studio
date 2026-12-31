import "./support/initialLanguage";
import { act, createElement } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { mount, unmountAll } from "./support/mounted";
import ListenEditor from "../src/components/listening/ListenEditor";
import i18n from "../src/lib/i18n";
import { api, resetProjectRevisions } from "../src/lib/api";
import { PROJECT_CHANGED } from "../src/lib/mcpBridge";
import { applyTerms, compareTerms } from "../src/lib/compareAsr";
import type { useListenProject } from "../src/lib/useSpeechProject";
import { clock, listenApi, tokensOf, VAD_DEFAULTS, type ListenLine, type ListenProject } from "../src/lib/listen";

function line(id: string, start: number, words: string[], speaker = "0"): ListenLine {
  return { id, start, end: start + words.length, words: words.map((text, i) => ({
    text, start: start + i, end: start + i + 1, cut: false,
  })), text: words.join(" "), speaker, approx: false, flag: null, evidence: null, hidden: false };
}

function project(): ListenProject {
  return {
    kind: "listening", version: 1, name: "Test", created: 2, duration: 4, source: "a.wav", origin: "a",
    settings: { engine: "whisper", lang: "ru", cloud_model: "", speakers: 0, separate: false, filter: false,
      prompt: "", denoise: false, denoise_db: 18, vad: VAD_DEFAULTS },
    recognition_generation: 3, speakers: { "0": "Anna", "1": "Tom" }, reference: "", fixes: [],
    made: { at: 1, by: "test", lang: "ru", separated: false, hidden: 0 },
    lines: [line("first", 0, ["Смирнова,", "hello"]), line("second", 2, ["there!", "outside"], "1")],
  };
}

const range = { rev: 8, recognition_generation: 3, engine: "whisper", lang: "ru", start: 0, end: 3 } as const;
const answer = { ...range, rev: 8, project_id: "p", speakers: { "0": "Unknown" },
  lines: [line("second", 0, ["Смирнов,", "hi", "friend!"])] };
const transport = vi.fn<(url: string, init: RequestInit) => Promise<Response>>();
let saved: ListenProject;
let revision: number;
let writes: ListenProject[];
const reply = () => Response.json(saved, { headers: { "x-project-rev": String(revision) } });

beforeEach(async () => {
  vi.stubGlobal("__APP_VERSION__", "0.3.5");
  vi.spyOn(listenApi, "audioUrl").mockReturnValue("data:audio/wav;base64,UklGRg==");
  resetProjectRevisions();
  saved = project();
  revision = 8;
  writes = [];
  vi.stubGlobal("fetch", transport.mockReset().mockImplementation(async (url, init) => {
    if (url.endsWith("/settings/ui-lang")) return Response.json({});
    if (url.endsWith("/transcribe")) return Response.json({ job_id: "job" });
    if (init.method === "PUT") {
      expect(new Headers(init.headers).get("x-project-rev")).toBe(String(revision));
      saved = JSON.parse(String(init.body));
      writes.push(saved);
      revision++;
    }
    return reply();
  }));
  await i18n.changeLanguage("en");
  vi.spyOn(api, "watchJob").mockResolvedValue(answer);
});
afterEach(async () => {
  await unmountAll();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

const button = (root: HTMLElement, label: string) => Array.from(root.querySelectorAll("button"))
  .find(node => node.textContent === label || node.getAttribute("aria-label") === label)!;
const click = async (node: HTMLElement) => act(async () => node.click());
const posts = () => transport.mock.calls.filter(([url]) => url.endsWith("/transcribe"));

async function open() {
  const view = (pid: string) => createElement(ListenEditor, { pid, onOpen: vi.fn(), onBack: vi.fn() });
  const mounted = await mount(view("p"));
  const root = mounted.container;
  expect(button(root, i18n.t("idea07.title"))).toBeUndefined();
  for (const index of [0, 2]) {
    const token = root.querySelector<HTMLElement>('[data-token="' + index + '"]')!;
    vi.spyOn(document, "elementFromPoint").mockReturnValue(token);
    await act(async () => {
      token.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, button: 0, shiftKey: index === 2 }));
    });
  }
  await click(button(root, i18n.t("idea07.title")));
  const dialog = root.querySelector("dialog")!;
  const run = () => click(button(dialog, i18n.t("idea07.run")));
  const choose = () => click(dialog.querySelectorAll<HTMLInputElement>('input[type="checkbox"]')[1]);
  const apply = () => click(button(dialog, i18n.t("idea07.apply", { n: "1" })));
  return { ...mounted, view, root, dialog, run, choose, apply };
}

it("compares a bilingual merge, saves just one checked term, then undoes in one step", async () => {
  const { root, dialog, run, choose, apply } = await open();
  await act(async () => { await i18n.changeLanguage("ru"); });
  expect(dialog.textContent).toContain("Сравнить распознавание выделения");
  await run();
  expect(posts()).toHaveLength(1);
  expect(posts()[0][0]).toMatch(/\/listen\/p\/transcribe$/);
  expect(posts()[0][1].method).toBe("POST");
  expect(JSON.parse(String(posts()[0][1].body))).toEqual({ mode: "range_preview", ...range });
  expect(api.watchJob).toHaveBeenCalledWith("job", expect.any(Function));
  for (const text of ["Смирнова,", "Смирнов,", "hello", "hi", "Tom", "Смена говорящего"]) expect(dialog.textContent).toContain(text);
  expect(dialog.textContent).not.toContain("outside");
  await choose();
  vi.useFakeTimers();
  await apply();
  await act(async () => { await vi.advanceTimersByTimeAsync(600); });
  const expected = project();
  expected.lines[0] = line("first", 0, ["Смирнова,", "hi"]);
  expect(writes).toEqual([expected]);
  await click(button(root, i18n.t("speech.undo")));
  expect(writes).toEqual([expected, project()]);
});

it.each(["pid", "source", "generation", "settings"])("retires reviews and pending jobs across a %s round trip", async scenario => {
  const { default: CompareAsr } = await import("../src/components/listening/CompareAsr");
  const base = await listenApi.get("p");
  const other = structuredClone(base);
  if (scenario === "source") other.source = "b.wav";
  if (scenario === "generation") other.recognition_generation = 4;
  if (scenario === "settings") other.settings.lang = "fr";
  const listeners = new Set<() => void>();
  const subscribe = (listener: () => void) => {
    listeners.add(listener);
    return () => { listeners.delete(listener); };
  };
  const edit = vi.fn();
  const view = (project: ListenProject) => createElement(CompareAsr, {
    pid: project === other && scenario === "pid" ? "q" : "p",
    editor: { project, edit, flushStrict: async () => {}, isDiagnosticCurrent: () => true,
      diagnosticActivity: { subscribe } } as unknown as ReturnType<typeof useListenProject>,
    selection: { anchor: 0, focus: 2 }, hidden: new Set<string>(), editedLines: new Set<string>(),
    onClose: vi.fn(), onApplied: vi.fn(),
  });
  const { container, rerender, unmount } = await mount(view(base));
  const run = () => click(button(container, i18n.t("idea07.run")));
  await run();
  expect(listeners.size).toBe(1);
  await click(container.querySelector<HTMLInputElement>('input[type="checkbox"]')!);
  const corrected = structuredClone(base);
  corrected.lines[0] = line("first", 0, ["Smith,", "hello"]);
  await rerender(view(corrected));
  expect(container.textContent).toContain("Smith,");
  expect(container.textContent).toContain("Смирнов,");
  expect(button(container, i18n.t("idea07.apply", { n: "1" })).disabled).toBe(true);
  expect(document.activeElement).toBe(container.querySelector('[role="alert"]'));
  async function roundTrip() {
    await rerender(view(other));
    expect(listeners.size).toBe(0);
    expect(container.textContent).not.toContain("Смирнов,");
    await rerender(view(base));
    expect(container.querySelector('input[type="checkbox"]')).toBeNull();
  }
  await roundTrip();
  let finish!: (value: typeof answer) => void;
  vi.mocked(api.watchJob).mockReturnValueOnce(new Promise<typeof answer>(resolve => { finish = resolve; }));
  await run();
  await roundTrip();
  await act(async () => finish(answer));
  expect(container.textContent).not.toContain("Смирнов,");
  expect(edit).not.toHaveBeenCalled();
  await run();
  expect(listeners.size).toBe(1);
  await unmount();
  expect(listeners.size).toBe(0);
});

it("discards the preview on close and reopen", async () => {
  const { dialog, run, choose, unmount } = await open();
  await run();
  await choose();
  await click(button(dialog, i18n.t("idea07.keep")));
  await unmount();
  expect((await open()).dialog.textContent).not.toContain("Смирнов,");
  expect(writes).toEqual([]);
});

it("does not start before strict save succeeds", async () => {
  const { root, run, dialog } = await open();
  const input = root.querySelector("input")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, "draft");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  transport.mockRejectedValue(new Error("offline"));
  await run();
  expect(dialog.querySelector('[role="alert"]')?.textContent).toContain("offline");
  expect(posts()).toHaveLength(0);
});

it("uses the acknowledged revision and keeps a later local correction visible beside a late answer", async () => {
  let finish!: (value: typeof answer) => void;
  vi.mocked(api.watchJob).mockReturnValueOnce(new Promise<typeof answer>(resolve => { finish = resolve; }));
  const { root, run, dialog } = await open();
  async function correct(text: string) {
    const row = root.querySelector<HTMLElement>('[data-line="0"]')!;
    await click(button(row, `${i18n.t("listen.editLine")}: Anna · ${clock(0)}`));
    const field = row.querySelector("textarea")!;
    await act(async () => {
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(field, text);
      field.dispatchEvent(new Event("input", { bubbles: true }));
    });
    await act(async () => {
      field.dispatchEvent(new FocusEvent("focusout", { bubbles: true }));
    });
  }
  await correct("Smith, hello");
  await run();
  expect(writes[0].lines[0].text).toBe("Smith, hello");
  expect(JSON.parse(String(posts()[0][1].body)).rev).toBe(9);
  await correct("Smyth, hello");
  await act(async () => finish({ ...answer, rev: 9 }));
  expect(dialog.textContent).toContain("Smith,");
  expect(dialog.textContent).toContain("Smyth,");
  expect(dialog.textContent).toContain("Смирнов,");
  expect(dialog.textContent).toContain(i18n.t("idea07.manual"));
  expect(dialog.querySelector<HTMLInputElement>('input[type="checkbox"]')?.disabled).toBe(true);
});

it.each(["edit", "project", "generation"])("handles a delayed result after %s", async scenario => {
  let finish!: (value: typeof answer) => void;
  vi.mocked(api.watchJob).mockReturnValueOnce(new Promise<typeof answer>(resolve => { finish = resolve; }));
  const { root, dialog, run, view, rerender } = await open();
  await run();
  if (scenario === "project") await rerender(view("q"));
  else {
    saved.lines[0] = line("first", 0, ["Петрова,", "hello"]);
    revision++;
    if (scenario === "generation") saved.recognition_generation = 4;
    await act(async () => {
      window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "project", pid: "p", job: true } }));
    });
  }
  await act(async () => finish(answer));
  if (scenario === "project") expect(root.querySelector("dialog")).toBeNull();
  else {
    expect(dialog.querySelector('[role="alert"]')).toBeTruthy();
    if (scenario === "edit") {
      expect(dialog.textContent).toContain("Смирнов,");
      expect(dialog.textContent).toContain("Петрова,");
      expect(dialog.querySelector<HTMLInputElement>('input[type="checkbox"]')?.disabled).toBe(true);
    } else {
      expect(dialog.textContent).not.toContain("Смирнов,");
      expect(dialog.textContent).not.toContain("Петрова,");
    }
  }
  expect(writes).toEqual([]);
});

it.each(["manual", "source", "generation", "route", "pid", "revision", "cancel"])("checks read-only conflict after %s", async scenario => {
  const { dialog, run } = await open();
  vi.mocked(api.watchJob).mockImplementationOnce(async () => {
    saved.lines[0] = line("first", 0, ["Смирнова-Иванова,", "hello"]);
    revision++;
    if (scenario === "source") saved.source = "other.wav";
    if (scenario === "generation") saved.recognition_generation = 4;
    if (scenario === "route") saved.settings.lang = "en";
    if (scenario === "cancel") throw new Error("cancelled");
    return { conflict: "project_changed", current_rev: scenario === "revision" ? 10 : 9,
      candidate: { ...answer, project_id: scenario === "pid" ? "q" : "p" } };
  });
  await run();
  expect(dialog.querySelector('[role="alert"]')).toBeTruthy();
  if (scenario === "manual") {
    expect(dialog.textContent).toContain(i18n.t("idea07.stale"));
    expect(dialog.textContent).toContain("Смирнова-Иванова,");
    expect(dialog.textContent).toContain("Смирнов,");
    expect(dialog.querySelector<HTMLInputElement>('input[type="checkbox"]')?.disabled).toBe(true);
    expect(button(dialog, i18n.t("idea07.apply", { n: "0" })).disabled).toBe(true);
  } else {
    expect(dialog.textContent).not.toContain("Смирнова-Иванова,");
    expect(dialog.textContent).not.toContain("Смирнов,");
  }
  expect(posts()).toHaveLength(1);
  expect(writes).toEqual([]);
});

it("rechecks the exact server revision even without a change notice", async () => {
  const { run, choose, apply, dialog } = await open();
  await run();
  await choose();
  revision++;
  saved.lines[0] = line("first", 0, ["Петрова,", "hello"]);
  await apply();
  expect(dialog.textContent).toContain("Петрова,");
  expect(dialog.textContent).toContain("Смирнов,");
  expect(writes).toEqual([]);
});

it("confirms one word with untimed punctuation and restores the original project on undo", async () => {
  saved.lines[0] = { ...line("first", 0, ["Привет", "друг"]), text: "Привет, друг!" };
  const original = structuredClone(saved);
  vi.mocked(api.watchJob).mockResolvedValueOnce({ ...answer, lines: [line("a", 0, ["Здравствуй,", "мир", "friend"])] });
  const { root, dialog, run, apply } = await open();
  await run();
  await click(dialog.querySelector<HTMLInputElement>('input[type="checkbox"]')!);
  vi.useFakeTimers();
  await apply();
  await act(async () => { await vi.advanceTimersByTimeAsync(600); });
  const expected = structuredClone(original);
  expected.lines[0].words[0].text = "Здравствуй";
  expected.lines[0].text = "Здравствуй, друг!";
  expect(writes).toEqual([expected]);
  await click(button(root, i18n.t("speech.undo")));
  expect(writes).toEqual([expected, original]);
});

it("keeps exact outer and internal separators around several accepted words", () => {
  const base = project();
  base.lines[0] = { ...line("first", 0, ["你", "好", "world"]), text: "  «你好！»\r\n🙂  world…\t" };
  const rows = compareTerms(base, tokensOf(base.lines).slice(0, 3), new Set(),
    { ...answer, lines: [line("a", 0, ["您", "坏", "friend"])] });
  const result = applyTerms(base.lines, rows, new Set([0, 2]));
  expect(result[0].text).toBe("  «您好！»\r\n🙂  friend…\t");
  expect(result[0].words[1]).toEqual(base.lines[0].words[1]);
  expect(result[1]).toBe(base.lines[1]);
});

it("removes and inserts a word without losing the neighboring comma or tail", () => {
  const base = project();
  base.lines = [{ ...line("first", 0, ["Hello", "dear", "friend"]), text: "“Hello, dear friend!”" }];
  const shorter = { ...base.lines[0], words: base.lines[0].words.filter((_, index) => index !== 1),
    text: "“Hello, friend!”" };
  const rows = compareTerms(base, tokensOf(base.lines), new Set(), { ...answer, lines: [shorter] });
  const result = applyTerms(base.lines, rows, new Set([1]));
  expect(result).toEqual([{ ...shorter, approx: true }]);
  const reverse = compareTerms({ ...base, lines: result }, tokensOf(result), new Set(), { ...answer, lines: base.lines });
  expect(applyTerms(result, reverse, new Set([1]))).toEqual([{ ...base.lines[0], approx: true }]);
});

it("does not accept ambiguous preview positions or relocate words across lines", () => {
  const base = project();
  base.lines = [line("a", 0, ["ice"]), line("b", 1, ["cream"])];
  const joined = line("c", 0, ["icecream"]);
  joined.words[0].end = joined.end = 2;
  const rows = compareTerms(base, tokensOf(base.lines), new Set(), { ...answer, lines: [joined] });
  expect(rows[0].blocked).toBe(true);
  const ambiguous = { ...joined, text: "icecream icecream" };
  base.lines = [line("d", 0, ["gelato"])];
  const uncertain = compareTerms(base, tokensOf(base.lines), new Set(), { ...answer, lines: [ambiguous] });
  expect(uncertain[0].blocked).toBe(true);
  expect(applyTerms(base.lines, uncertain, new Set([0]))).toEqual(base.lines);
});

it("matches split and joined terms across different segmentation and protects cuts", () => {
  const base = project();
  base.lines = [line("a", 0, ["ice", "cream", "cannot", "tail"])];
  base.lines[0].words[3].cut = true;
  const next = line("b", 0, ["icecream", "can", "not", "end"]);
  next.words = next.words.map((word, i) => ({ ...word, start: [0, 2, 2.5, 3][i], end: [2, 2.5, 3, 4][i] }));
  const rows = compareTerms(base, tokensOf(base.lines), new Set(), { ...answer, end: 4, lines: [next] });
  expect(rows.map(row => [row.original.length, row.repeat.length, row.blocked])).toEqual([[2, 1, false], [1, 2, false], [1, 1, true]]);
  const result = applyTerms(base.lines, rows, new Set([0, 1, 2]));
  expect(result[0].text).toBe("icecream can not tail");
  expect(result[0].words[0]).toMatchObject({ start: 0, end: 2 });
  expect(result[0].words[3]).toEqual(base.lines[0].words[3]);
});

it("preserves adjacent Han, punctuation, marked words and hidden speakers", () => {
  const base = project();
  base.lines[0] = { ...line("first", 0, ["你", "好", "！"]), text: "你好！" };
  base.speaker_marks = [{ line_id: "first", word_index: 1 }];
  const preview = { ...answer, lines: [line("a", 0, ["您", "坏", "！"])] };
  const selected = tokensOf(base.lines).slice(0, 2);
  const rows = compareTerms(base, selected, new Set(), preview);
  expect(applyTerms(base.lines, rows, new Set([0, 1]))[0].text).toBe("您好！");
  expect(compareTerms(base, selected, new Set(["0"]), preview).every(row => row.blocked)).toBe(true);
});
