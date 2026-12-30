// @vitest-environment happy-dom
import { act, createElement } from "react";
import { afterAll, beforeAll, beforeEach, expect, it, vi } from "vitest";
import type { PerformanceIPC } from "../src/lib/performance/transport";
import type { Observation } from "../src/lib/directorReview";
import type { SpeechProject } from "../src/lib/speech";
import { block, project, take } from "./support/factories";
import { mount } from "./support/mounted";

const audition = vi.fn<NonNullable<PerformanceIPC["audition"]>>();
const fetcher = vi.fn<typeof fetch>();
let Panel: typeof import("../src/components/speech/DirectorReviewPanel").default;
let ActingContext: typeof import("../src/lib/performance/editor").ActingContext;
let useSession: typeof import("../src/lib/performance/session").useActingSession;
let i18n: typeof import("../src/lib/i18n").default;
let observation: Observation;
let revision: number;
let book: SpeechProject;
const text = "Северо-западный ветер";
const installed = {
  get revision() { return revision; }, get project() { return book; },
  current: () => true, sending: () => false,
};

function Studio({ refresh }: { refresh: SpeechProject }) {
  const session = useSession("book", installed);
  return createElement(ActingContext.Provider, { value: session?.context ?? null },
    createElement(Panel, {
      pid: "book", refresh, markers: null, pps: 16, onJump: vi.fn(), onClose: vi.fn(),
      textOf: id => id === "line" ? text : "Дальше",
    }));
}

class AudioStub {
  static players: AudioStub[] = [];
  constructor() { AudioStub.players.push(this); }
  readyState = 1;
  currentTime = 0;
  duration = 3.75;
  play = vi.fn(async () => {});
  pause = vi.fn();
  removeAttribute = vi.fn();
  load = vi.fn();
}

function wave() {
  const buffer = new ArrayBuffer(180044);
  const header = new DataView(buffer);
  [0x46464952, 180036, 0x45564157, 0x20746d66, 16, 65537, 24000, 48000, 1048578, 0x61746164, 180000]
    .forEach((value, index) => header.setUint32(index * 4, value, true));
  return buffer;
}

beforeAll(async () => {
  vi.stubGlobal("fetch", fetcher.mockImplementation(async () => Response.json({})));
  vi.stubGlobal("Audio", AudioStub);
  vi.stubGlobal("requestAnimationFrame", () => 1);
  vi.stubGlobal("cancelAnimationFrame", vi.fn());
  i18n = (await import("../src/lib/i18n")).default;
  await i18n.changeLanguage("en");
  Panel = (await import("../src/components/speech/DirectorReviewPanel")).default;
  ActingContext = (await import("../src/lib/performance/editor")).ActingContext;
  useSession = (await import("../src/lib/performance/session")).useActingSession;
  const { connectPerformance } = await import("../src/lib/performance/transport");
  connectPerformance({
    open: async (pid, _editor, rev) => ({ pid, rev, ttl_seconds: 600, m1: true, m2: false, capture: false,
      roles: ["actor"], blocks: [{ id: "line", role_id: "actor" }, { id: "next", role_id: null }] }),
    close: async () => {}, unlink: vi.fn(), stylePlan: vi.fn(), audition,
  }, () => true);
});
afterAll(() => { vi.unstubAllGlobals(); });

beforeEach(() => {
  AudioStub.players = [];
  revision = 7;
  book = project([block("line", text, [take(1)]), block("next", "Дальше", [take(2)])]);
  book.performance = { bindings: [{ blockId: "line", reading: { approved: true, selected: { id: "line", rev: 1 } },
    languagePlan: { speechLang: { effective: "ru" } } }] } as unknown as SpeechProject["performance"];
  book.reading_revisions = { "line@1": text };
  observation = {
    kind: "observation", fingerprint: "private-fingerprint", sample_rate: 24000, start: 0, end: 48000,
    previous: null, next: { id: "next", take: 2, speech_gap_samples: 7200, reason: null },
    melody: { span_st: 6.35, final_st_per_s: -2.17 },
    timing: { words: [[0, 4800], [9600, 14400], [31200, 48000]], pauses: [
      { between: [4800, 9600], quiet: [4800, 9600], reason: null, suspected_inside_word: true },
      { between: [14400, 31200], quiet: [14400, 31200], reason: null, suspected_inside_word: false },
    ] },
  };
  fetcher.mockClear().mockImplementation(async url => {
    if (String(url).endsWith("/director/review")) return Response.json({
      snapshot: "saved", revision: 7, signals: [], joins: [], coverage: { sample_rate: 24000, measured: 1, selected: 1 },
      blocks: [{ id: "line", start: 0, end: 48000, status: "ready", wpm: null, active_wpm: null, prosody: observation }],
    });
    return Response.json({ annotations: [], invalid_ids: [], revision: 7, baselines: [], engines: [], snapshot: "saved" });
  });
  audition.mockClear().mockImplementation(async (_, _editor, _rev, op, body) => {
    const { request_id, action } = body as { request_id: string; action: string };
    if (op === "audio") return wave();
    if (op !== "prosody") throw Error(op);
    if (action === "prepare") return { request_id, sides: ["a", "b"] };
    if (action === "reveal") return { original: "b", removed_samples: 8400, pause_index: 1, lead_in: 0, observation };
    if (action === "cancel") return null;
    throw Error(action);
  });
});

function button(label: string) {
  const found = [...document.querySelectorAll("button")].find(element => element.textContent === label);
  if (!found) throw Error(label + ": " + document.body.innerHTML);
  return found;
}
const click = async (label: string) => act(async () => button(label).click());
const escape = async () => act(async () => {
  window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
});
const compare = () => click(i18n.t("fk048.compare", { index: "2" }));
const play = () => click(i18n.t("directorCompareUi.playSide", { side: "A" }));

async function open() {
  const ui = await mount(createElement(Studio, { refresh: book }));
  await click(i18n.t("directorReviewUi.run"));
  const opener = button(i18n.t("fk048.open"));
  await act(async () => opener.click());
  return { ...ui, opener };
}

it("plays the full context, switches blind, reveals locally and returns focus", async () => {
  const { container, opener } = await open();
  expect(container.innerHTML).not.toContain("6.35");
  await compare();
  const dialog = container.querySelector("dialog")!;
  expect(dialog.innerHTML).not.toMatch(/6\.35|2\.17|3\.75|8400|31200|fingerprint|blob:|original/i);
  expect(audition.mock.calls[0][4]).toMatchObject({ action: "prepare", block_id: "line", pause_index: 1,
    snapshot: "saved", fingerprint: observation.fingerprint });
  expect(audition.mock.calls.every(call => call[2] === 7)).toBe(true);
  expect(AudioStub.players.every(player => !player.play.mock.calls.length)).toBe(true);
  await play();
  const [a, b] = AudioStub.players;
  expect(a.currentTime).toBe(0);
  a.currentTime = 3.5;
  await click(i18n.t("directorCompareUi.switchSide", { side: "B" }));
  expect(b.currentTime).toBe(3.5);
  b.pause.mockClear();
  await act(async () => {
    dialog.querySelector("input")!.dispatchEvent(new KeyboardEvent("keydown", { key: " ", bubbles: true }));
  });
  expect(b.pause).toHaveBeenCalled();
  await click(i18n.t("fk041.prefer", { side: "A" }));
  expect(dialog.textContent).toContain("6.35");
  expect(dialog.textContent).toContain("350");
  expect(dialog.textContent).toContain("Дальше");
  expect(dialog.textContent).toContain(i18n.t("fk048.compound"));
  expect(audition.mock.calls.map(call => call[4])).toEqual(["prepare","audio","audio","reveal","cancel"]
    .map(action => expect.objectContaining({ action, request_id: (audition.mock.calls[0][4] as {request_id:string}).request_id })));
  expect(fetcher.mock.calls.some(([url, options]) => options?.method === "PUT" || /decision|synth|candidate/.test(String(url)))).toBe(false);
  await escape();
  expect(document.activeElement).toBe(opener);
});

it("revokes on Escape and on replacement of a neighboring take, never reuses an ID", async () => {
  const ui = await open();
  await compare();
  await play();
  const first = AudioStub.players[0];
  first.pause.mockClear();
  await escape();
  expect(first.pause).toHaveBeenCalled();
  expect(audition.mock.calls.at(-1)?.[4]).toMatchObject({ action: "cancel" });
  await click(i18n.t("fk048.open"));
  await compare();
  await play();
  const next = structuredClone(book);
  next.chapters[0].blocks[1] = block("next", "Дальше", [take(3)]);
  await ui.rerender(createElement(Studio, { refresh: next }));
  expect(AudioStub.players[2].removeAttribute).toHaveBeenCalledWith("src");
  expect(document.querySelector("dialog")).toBeNull();
  expect(audition.mock.calls.at(-1)?.[4]).toMatchObject({ action: "cancel" });
  expect(audition.mock.calls[4][4]).not.toEqual(audition.mock.calls[0][4]);
});

it("discards a late preparation and revokes the newly registered pair", async () => {
  await open();
  let finish!: () => void;
  audition.mockImplementationOnce(async (_, _editor, _rev, _op, body) => new Promise(resolve => {
    finish = () => resolve({ request_id: (body as { request_id: string }).request_id, sides: ["a", "b"] });
  }));
  await compare();
  await click(i18n.t("common.cancel"));
  await act(async () => finish());
  expect(AudioStub.players).toHaveLength(0);
  expect(audition.mock.calls.slice(1).map(call => call[4])).toEqual([
    expect.objectContaining({ action: "cancel" }), expect.objectContaining({ action: "cancel" }),
  ]);
});

it("does not recreate players from late audio after dismissal", async () => {
  await open();
  const normal = audition.getMockImplementation()!;
  let finish!: () => void;
  audition.mockImplementationOnce(normal).mockImplementationOnce(() => new Promise(resolve => {
    finish = () => resolve(wave());
  }));
  await compare();
  await escape();
  await act(async () => finish());
  expect(audition.mock.calls.at(-1)?.[4]).toMatchObject({ action: "cancel" });
  expect(AudioStub.players).toHaveLength(0);
});

it("rejects a reveal bound to another observation", async () => {
  await open();
  await compare();
  await play();
  await click(i18n.t("directorCompareUi.playSide", { side: "B" }));
  observation.fingerprint = "replacement";
  await click(i18n.t("ab.tie"));
  expect(document.querySelector("dialog [role=alert]")).toBeTruthy();
  expect(document.querySelector("dialog")!.textContent).not.toContain("350");
  expect(audition.mock.calls.at(-1)?.[4]).toMatchObject({ action: "cancel" });
});

it.each(["clipped", "unconfirmed"])("offers no preview for %s audio or protected boundaries", async reason => {
  if (reason === "clipped") observation.reason = reason;
  else if (observation.timing && "pauses" in observation.timing) {
    observation.timing.pauses[1].quiet = null;
    observation.timing.pauses[1].reason = "boundary";
  }
  await open();
  expect(document.querySelector("dialog")!.textContent).not.toContain("Compare pause");
  expect(audition).not.toHaveBeenCalled();
});

it("retains the old panel on a stale revision", async () => {
  revision = 8;
  const ui = await mount(createElement(Studio, { refresh: book }));
  await click(i18n.t("directorReviewUi.run"));
  expect(ui.container.textContent).not.toContain(i18n.t("fk048.open"));
  expect(audition).not.toHaveBeenCalled();
});

it("keeps one local recognition and the missing check distinct after FK-041 reveal", async () => {
  const ids = ["00000000-0000-4000-8000-000000000001", "00000000-0000-4000-8000-000000000002"];
  const measured = { Ok: { control: 7.18, attempt: 6.25 } };
  audition.mockImplementation(async (_, _editor, rev, operation, raw) => {
    const body = raw as { candidate: { request_id: string }; request_id: string };
    switch (operation) {
      case "plan": return { ready: true, request_id: body.candidate.request_id, losses: [], constraints: [], budget: 2 };
      case "request": return { submitted: true, request_id: body.request_id };
      case "status": return { rev, status: "done", sides: ids };
      case "audio": return wave();
      case "recheck": return { control: ids[0], attempt: ids[1], preference: null, report: {
        authorizes_adoption: false, outcome: "listen", mismatches: [],
        checks: {
          control: { qc: "passed", listener: null, segments: [{ wer: 0 }] },
          attempt: { qc: "pending", listener: null, segments: [{ unavailable: "unverified" }] },
        },
        measurements: {
          active_per_s: { Err: { control: null, attempt: "unverified" } }, inner_fraction: measured,
          span_st: measured, final_st_per_s: measured, contrast_db: measured, focus_db: null,
          cosine: { Err: "unverified" },
        },
      } };
      default: throw Error(operation);
    }
  });
  await mount(createElement(Studio, { refresh: book }));
  await click(i18n.t("directorReviewUi.run"));
  await click(i18n.t("directorCompareUi.blindComparison"));
  await click(i18n.t("fk041.open"));
  await click(i18n.t("fk040.plan"));
  await click(i18n.t("fk041.start", { n: "2" }));
  const dialog = document.querySelector("dialog")!;
  expect(dialog.innerHTML).not.toMatch(/7\.18|6\.25|3\.75|00000000|1\.1/);
  await play();
  await click(i18n.t("directorCompareUi.playSide", { side: "B" }));
  await click(i18n.t("ab.tie"));
  expect(dialog.textContent).toContain("7.18");
  expect(dialog.textContent).toContain(i18n.t("fk041.wer", { value: "0%" }));
  expect(dialog.textContent).toContain(i18n.t("fk041.noText"));
  expect(audition.mock.calls.map(call => call[3])).toEqual(["plan", "request", "status", "audio", "audio", "recheck"]);
  await escape();
  expect(document.activeElement).toBe(button(i18n.t("directorCompareUi.blindComparison")));
});
