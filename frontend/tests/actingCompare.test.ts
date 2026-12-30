// @vitest-environment happy-dom
import { act, createElement } from "react";
import { afterAll, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import type { SpeechProject } from "../src/lib/speech";
import type { PerformanceIPC } from "../src/lib/performance/transport";

const ids = ["00000000-0000-4000-8000-000000000001", "00000000-0000-4000-8000-000000000002"];
const audition = vi.fn<NonNullable<PerformanceIPC["audition"]>>();
const request = vi.fn<typeof fetch>();
let i18n: typeof import("../src/lib/i18n").default;
let Compare: typeof import("../src/components/speech/DirectorCompare").default;
let useSession: typeof import("../src/lib/performance/session").useActingSession;
let context: typeof import("../src/lib/performance/editor").ActingContext;
let review: typeof import("../src/lib/directorReview");
const block = { id: "line", text: "line", active: null, takes: [] };
const project = {
  settings: { engine: "test" }, chapters: [{ id: "c", blocks: [block] }],
  performance: { bindings: [{ blockId: "line", reading: { approved: true, selected: { id: "line", rev: 1 } },
    languagePlan: { speechLang: { effective: "en" } } }] },
  reading_revisions: { "line@1": "line" },
} as unknown as SpeechProject;
const installed = { revision: 7, project, current: () => true, sending: () => false };
const changed = vi.fn();

function Studio({ snapshot }: { snapshot: string }) {
  const session = useSession("book", installed);
  return createElement(context.Provider, { value: session?.context ?? null }, createElement(Compare, {
    pid: "book", chapter: "c", block: project.chapters[0].blocks[0], project, snapshot, onClose: vi.fn(), onChanged: changed,
  }));
}
const view = (snapshot = "one") => createElement(Studio, { snapshot });

class Player {
  static instances: Player[] = [];
  constructor() { Player.instances.push(this); }
  currentTime = 0;
  duration = 1;
  readyState = 1;
  pause = vi.fn();
  play = async () => {};
  load = vi.fn();
  removeAttribute = vi.fn();
}

beforeAll(async () => {
  vi.stubGlobal("fetch", request.mockResolvedValue(Response.json({})));
  vi.stubGlobal("Audio", Player);
  vi.stubGlobal("requestAnimationFrame", () => 1);
  vi.stubGlobal("cancelAnimationFrame", vi.fn());
  i18n = (await import("../src/lib/i18n")).default;
  await i18n.changeLanguage("en");
  Compare = (await import("../src/components/speech/DirectorCompare")).default;
  context = (await import("../src/lib/performance/editor")).ActingContext;
  useSession = (await import("../src/lib/performance/session")).useActingSession;
  review = await import("../src/lib/directorReview");
  const { connectPerformance } = await import("../src/lib/performance/transport");
  connectPerformance({
    open: async (pid, _editor, rev) => ({ pid, rev, ttl_seconds: 600, m1: true, m2: false, capture: false,
      roles: ["actor"], blocks: [{ id: "line", role_id: "actor" }] }),
    close: async () => {}, unlink: vi.fn(), stylePlan: vi.fn(), audition,
  }, () => true);
});
afterAll(() => { vi.unstubAllGlobals(); });

function wave() {
  const buffer = new ArrayBuffer(48044);
  const header = new DataView(buffer);
  [0x46464952, 48036, 0x45564157, 0x20746d66, 16, 65537, 24000, 48000, 1048578, 0x61746164, 48000]
    .forEach((value, index) => header.setUint32(index * 4, value, true));
  return buffer;
}

let budget: number;
let corrupt: boolean;
let reveal: (value: unknown) => void;
beforeEach(() => {
  Player.instances = [];
  budget = 2;
  corrupt = false;
  request.mockImplementation(async () => Response.json({ snapshot: "one", baselines: [], engines: [] }));
  audition.mockClear().mockImplementation(async (_, _editor, revision, op, body) => {
    const { candidate, request_id } = body as { candidate: { request_id: string }; request_id: string };
    switch (op) {
      case "plan": return { ready: true, request_id: candidate.request_id, losses: [], constraints: [], budget };
      case "request": return { submitted: true, request_id };
      case "status": return { rev: revision, status: "done", sides: ids };
      case "audio": return corrupt ? new ArrayBuffer(44) : wave();
      case "recheck": return new Promise(resolve => { reveal = resolve; });
      default: throw Error(op);
    }
  });
});

const button = (label: string) => {
  const element = [...document.querySelectorAll("button")].find(item => item.textContent === label);
  if (!element) throw Error(label + ": " + document.body.innerHTML);
  return element;
};
const click = async (label: string) => act(async () => button(label).click());
async function begin() {
  const ui = await mount(view());
  await click(i18n.t("fk041.open"));
  await click(i18n.t("fk040.plan"));
  if (budget === 2) await click(i18n.t("fk041.start", { n: "2" }));
  return ui;
}

it("keeps a private pair blind across renders and a delayed preference; never adopts", async () => {
  const ui = await begin();
  const calls = audition.mock.calls;
  const { request_id } = (calls[0][4] as { candidate: { request_id: string } }).candidate;
  expect(calls[0][4]).toStrictEqual({
    candidate: { request_id, expected_revision: 7, check: true,
      performance: { plan_id: request_id, route: "tts_style", variant: "pair", budget: 2 } },
    block_id: "line", role_id: "actor", confirmed: { language: true, reading: true, protected: false },
  });
  expect(calls[1][4]).toStrictEqual({ request_id, accepted_budget: 2, accepted_losses: [] });
  const prefer = i18n.t("fk041.prefer", { side: "A" });
  expect(button(prefer).disabled).toBe(true);
  const range = ui.container.querySelector("input[type=range]")!;
  expect(range.getAttribute("aria-label")).toBe(i18n.t("directorCompareUi.sharedPosition"));
  const play = i18n.t("directorCompareUi.playSide", { side: "A" });
  expect(button(play).getAttribute("aria-label")).toBe(play);
  button(play).focus();
  expect(document.activeElement).toBe(button(play));
  await click(play);
  const [a, b] = Player.instances;
  a.currentTime = 0.4;
  await ui.rerender(view());
  await click(i18n.t("directorCompareUi.switchSide", { side: "B" }));
  expect(b.currentTime).toBe(0.4);
  b.pause.mockClear();
  await act(async () => { range.dispatchEvent(new KeyboardEvent("keydown", { key: " ", bubbles: true })); });
  expect(b.pause).toHaveBeenCalled();
  expect(button(i18n.t("common.pause")).disabled).toBe(true);
  expect(ui.container.querySelector("[title]")).toBeNull();
  expect(Player.instances).toHaveLength(2);
  expect(ui.container.innerHTML).not.toMatch(/00000000|control|attempt|passed|\.wav|blob:|×|test/i);
  expect(ui.container.innerHTML).not.toContain(i18n.t("pairChoice.manner"));
  await click(prefer);
  const preference = (calls[3][4] as { side: string }).side;
  expect(calls.at(-1)?.[4]).toMatchObject({ reveal: { preference, both_clear: false } });
  expect(ui.container.textContent).not.toContain("Trial");
  const check = { qc: "pending", listener: null, segments: [{ unavailable: "unverified" }] };
  const unavailable = { Err: { control: "insufficient", attempt: null } };
  await act(async () => reveal({ control: ids[1], attempt: ids[0], preference, report: {
    authorizes_adoption: false, outcome: "listen", mismatches: [], checks: { control: check, attempt: check },
    measurements: { active_per_s: unavailable, inner_fraction: { Ok: { control: 0.123, attempt: 0.356 } },
      span_st: unavailable, final_st_per_s: unavailable, contrast_db: unavailable, focus_db: null, cosine: { Err: "unverified" } },
  } }));
  expect(ui.container.textContent).toContain("0.123");
  const controlFirst = preference === ids[1];
  expect(ui.container.textContent).toContain(i18n.t("pairChoice.control", { side: controlFirst ? "A" : "B" }));
  expect(ui.container.textContent).toContain(i18n.t("pairChoice.attempt", { side: controlFirst ? "B" : "A" }));
  expect(ui.container.textContent).not.toContain("×");
  expect(ui.container.textContent).toContain(i18n.t("fk041.noText"));
  expect(ui.container.textContent).toContain(i18n.t("fk041.preferred"));
  expect(calls.map(call => call[3])).toEqual(["plan", "request", "status", "audio", "audio", "recheck"]);
  expect(calls.every(call => call[2] === 7)).toBe(true);
  expect(changed).not.toHaveBeenCalled();
  expect(request.mock.calls.some(([url]) => String(url).includes("/decision"))).toBe(false);
  await ui.rerender(view("two"));
  expect(ui.container.textContent).not.toContain("0.123");
});

it("suggests setting delivery after a rejected plan without retrying with tempo", async () => {
  const ui = await mount(view());
  await click(i18n.t("fk041.open"));
  expect(ui.container.textContent).toContain(i18n.t("pairChoice.manner"));
  audition.mockRejectedValueOnce(Error("400"));
  await click(i18n.t("fk040.plan"));
  expect(ui.container.querySelector("[role=alert]")?.textContent).toContain(i18n.t("pairChoice.advice"));
  expect(audition).toHaveBeenCalledTimes(1);
  expect(ui.container.querySelector("input")).toBeNull();
});

it("requires an explicit valid tempo, locks the plan and reveals the rate only after a tie", async () => {
  const ui = await mount(view());
  await click(i18n.t("fk041.open"));
  const radios = ui.container.querySelectorAll<HTMLInputElement>("input[type=radio]");
  expect(radios[0].checked).toBe(true);
  expect(radios[1].parentElement?.textContent).toContain(i18n.t("pairChoice.tempo"));
  await act(async () => radios[1].click());
  const input = ui.container.querySelector<HTMLInputElement>("input[type=text]")!;
  const enter = async (value: string) => act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  const plan = i18n.t("fk040.plan");
  expect(button(plan).disabled).toBe(true);
  for (const value of ["0.7", "1,3", "0.95"]) {
    await enter(value);
    expect(button(plan).disabled).toBe(false);
  }
  for (const value of ["1", "1,00", "0.69", "1,31", "NaN", "1.2x", ""]) {
    await enter(value);
    expect(input.value).toBe(value);
    expect(button(plan).disabled).toBe(true);
  }
  await enter("0,85");
  expect(audition).not.toHaveBeenCalled();
  await click(plan);
  expect(audition).toHaveBeenCalledTimes(1);
  const calls = audition.mock.calls;
  const { request_id } = (calls[0][4] as { candidate: { request_id: string } }).candidate;
  expect(calls[0][4]).toStrictEqual({
    candidate: { request_id, expected_revision: 7, check: true, rate: 0.85,
      performance: { plan_id: request_id, route: "tts_style", variant: "pair", budget: 2 } },
    block_id: "line", role_id: "actor", confirmed: { language: true, reading: true, protected: false },
  });
  expect(ui.container.querySelector("fieldset")?.disabled).toBe(true);
  await click(i18n.t("fk041.start", { n: "2" }));
  expect(calls[1][4]).toStrictEqual({ request_id, accepted_budget: 2, accepted_losses: [] });
  for (const side of ["A", "B"]) await click(i18n.t("directorCompareUi.playSide", { side }));
  expect(ui.container.innerHTML).not.toMatch(/0[.,]85|tempo|control|attempt|×|blob:/i);
  await click(i18n.t("ab.tie"));
  expect(ui.container.innerHTML).not.toMatch(/0[.,]85|×/);
  await act(async () => reveal({ control: ids[0], attempt: ids[1], preference: null, report: {
    authorizes_adoption: false, outcome: "excluded", mismatches: ["seed"], checks: null, measurements: null,
  } }));
  expect(ui.container.textContent).toContain("×0.85");
  expect(ui.container.textContent).toContain(i18n.t("fk041.reason.seed"));
  expect(changed).not.toHaveBeenCalled();
});

it("stops playback on a new comparison", async () => {
  const ui = await begin();
  await click(i18n.t("directorCompareUi.playSide", { side: "A" }));
  const audio = Player.instances[0];
  audio.pause.mockClear();
  await ui.rerender(view("other"));
  expect(audio.pause).toHaveBeenCalled();
  expect(audio.removeAttribute).toHaveBeenCalledWith("src");
});

it("rejects a damaged WAV before playback", async () => {
  corrupt = true;
  const ui = await begin();
  expect(ui.container.querySelector("[role=alert]")).toBeTruthy();
  expect(Player.instances).toHaveLength(0);
});

it("never submits a single-take budget", async () => {
  budget = 1;
  await begin();
  expect(audition).toHaveBeenCalledTimes(1);
});

it("rejects stale sides and never labels mismatched settings comparable", () => {
  const report = { authorizes_adoption: false, outcome: "comparable", mismatches: ["parameters"], checks: null, measurements: null };
  const data = { control: ids[0], attempt: ids[1], preference: null, report };
  expect(() => review.verifiedEvidence(data, ids, null, false)).toThrow();
  report.outcome = "excluded";
  expect(() => review.verifiedEvidence(data, [ids[0], "old"], null, false)).toThrow();
  expect(review.verifiedEvidence(data, ids, null, false).report.outcome).toBe("excluded");
});
