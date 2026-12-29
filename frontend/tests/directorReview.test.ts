// @vitest-environment happy-dom
import { act, createElement } from "react";
import { afterAll, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import { bundles, LANGS } from "../src/locales/additions";
import pack from "../src/locales/additions/pr050.json";

const fields = {
  open: [], report: [], wholeBook: [], selection: [], thresholdPercent: [], run: [], recalculate: [],
  invalidSelection: [], invalidThreshold: [], loading: [], noAudio: [], noTimings: [], tooFewWords: [],
  noPeers: [], staleReport: [], requestFailed: [], playbackFailed: [], coverage: ["checked", "total"],
  tempoWithPauses: ["wpm"], tempoWithoutLongPauses: ["wpm"], neighborDelta: ["percent"], approvedDelta: ["percent"],
  jumpToBlock: ["block"], signalAt: ["time"], listenJoin: ["from", "to"], seekJoin: [], morePreviews: ["remaining"],
};
function validate(data: typeof pack) {
  for (const lang of LANGS) {
    const messages = data[lang].directorReviewUi;
    for (const key of Object.keys(fields) as (keyof typeof fields)[]) {
      const value = messages[key];
      const path = `${lang}:directorReviewUi.${key}`;
      expect(value, path).toBeTruthy();
      expect(value, path).not.toContain("directorReviewUi.");
      if (lang !== "en") expect(value, path).not.toBe(data.en.directorReviewUi[key]);
      expect([...value.matchAll(/{{(\w+)}}/g)].map(m => m[1]).sort(), path).toEqual([...fields[key]].sort());
    }
  }
}

let i18n: typeof import("../src/lib/i18n").default;
let Timeline: typeof import("../src/components/speech/ProjectTimeline").default;
let initial: string;
const htmlLang = document.documentElement.lang;
const request = vi.fn<typeof fetch>();
class Player {
  static all: Player[] = [];
  src: string;
  constructor(src: string) { this.src = src; Player.all.push(this); }
  duration = 4;
  currentTime = 0;
  onloadedmetadata?: () => void;
  play = async () => { this.onloadedmetadata?.(); };
  pause = vi.fn();
  removeAttribute = vi.fn();
  load = vi.fn();
}
beforeAll(async () => {
  vi.stubGlobal("fetch", request.mockResolvedValue(Response.json({})));
  vi.stubGlobal("Audio", Player);
  i18n = (await import("../src/lib/i18n")).default;
  initial = i18n.language;
  Timeline = (await import("../src/components/speech/ProjectTimeline")).default;
});
afterAll(async () => {
  await i18n.changeLanguage(initial);
  document.documentElement.lang = htmlLang;
  vi.unstubAllGlobals();
});

it("resolves every translated field with its own parameters and namespace", () => {
  validate(pack);
  for (const lang of LANGS) {
    const t = i18n.getFixedT(lang, "t");
    for (const key of Object.keys(fields) as (keyof typeof fields)[]) {
      const path = `directorReviewUi.${key}` as const;
      const value = pack[lang].directorReviewUi[key];
      expect(bundles[lang]).toHaveProperty(path, value);
      expect(i18n.getResource(lang, "t", path)).toBe(value);
      const args = Object.fromEntries(fields[key].map((name, i) => [name, `test-${name}-${i}`]));
      expect(t(path, { ...args, returnDetails: true })).toMatchObject({
        usedLng: lang, usedNS: "t", res: value.replace(/{{(\w+)}}/g, (_, name) => args[name]),
      });
    }
  }
});

it("detects local and global omissions, wrong placeholders and raw keys", () => {
  const local = structuredClone(pack);
  Reflect.deleteProperty(local.zh.directorReviewUi, "open");
  expect(() => validate(local)).toThrow("zh:directorReviewUi.open");
  const global = structuredClone(pack);
  for (const lang of LANGS) Reflect.deleteProperty(global[lang].directorReviewUi, "run");
  expect(() => validate(global)).toThrow("en:directorReviewUi.run");
  const param = structuredClone(pack);
  param.fr.directorReviewUi.listenJoin = "{{from}} {{wrong}}";
  expect(() => validate(param)).toThrow("fr:directorReviewUi.listenJoin");
  const raw = structuredClone(pack);
  raw.ru.directorReviewUi.open = "directorReviewUi.open";
  expect(() => validate(raw)).toThrow("ru:directorReviewUi.open");
});

const comparison = { delta_pct: null, reason: "no_reference" };
function report(n = 17) {
  return {
    snapshot: "snap", revision: 77, coverage: { selected: n, measured: 3, audible: n, words: 9, sample_rate: 24000, threshold_pct: 20 },
    signals: [{ id: "b1", kind: "next", delta_pct: 30 }],
    blocks: Array.from({ length: n }, (_, i) => ({
      id: "b" + i, status: i === 5 ? "hidden" : "ready", start: i * 48000, end: i * 48000 + 24000,
      wpm: i > 0 && i <= 3 ? 120 : null, active_wpm: i > 0 && i <= 3 ? 150 : null,
      reason: i > 0 && i <= 3 ? null : "no_timings",
      comparisons: { previous: comparison, next: { delta_pct: 30 }, approved: comparison },
    })),
    joins: Array.from({ length: n - 1 }, (_, i) => ({
      join_id: "j" + i, left: "b" + i, right: "b" + (i + 1), gap_samples: 24000, cut_previous: false, reason: null,
    })),
  };
}
const batches: string[][] = [];
const jump = vi.fn();
const result = vi.fn<() => Promise<Response>>();
const batch = vi.fn<(ids: string[]) => Promise<Response>>();
const stale = () => Response.json({ error: "snapshot_changed", detail: "secret" }, { status: 409 });
beforeEach(() => {
  batches.length = 0;
  Player.all = [];
  result.mockReset().mockImplementation(async () => Response.json(report()));
  batch.mockReset().mockImplementation(async ids => Response.json({
    snapshot: "snap", previews: ids.map(join_id => ({ join_id, url: "/projects/p/director/previews/token" + join_id })),
  }));
  request.mockReset().mockImplementation(async (url, init) => {
    const path = String(url);
    if (path.endsWith("/settings/ui-lang")) return Response.json({});
    if (path.endsWith("/timeline")) return Response.json({ blocks: [] });
    if (path.endsWith("/review")) return result();
    if (path.endsWith("/previews")) {
      const body = JSON.parse(String(init?.body));
      expect(body.snapshot).toBe("snap");
      batches.push(body.join_ids);
      return batch(body.join_ids);
    }
    throw Error(path);
  });
});
const noop = () => {};
const timeline = (refresh: unknown, pid = "p") => createElement(Timeline, {
  pid, refresh, textOf: id => "Line " + id, tintOf: () => "red", speakers: [], tracks: [], cueTimed: false,
  onJump: jump, onChoose: noop, onMontage: noop, onPlay: noop, onTrackClip: noop, onTrack: noop,
  onAddFiles: noop, onMusic: noop, onPlayMedia: noop, onClose: noop,
});
function button(name: string) {
  const found = Array.from(document.querySelectorAll("button")).find(el => (el.ariaLabel || el.getAttribute("aria-label") || el.textContent) === name);
  if (!found) throw Error(name);
  return found;
}
const click = async (name: string) => act(async () => button(name).click());
async function open(refresh: unknown = 1) {
  const ui = await mount(timeline(refresh));
  await click(i18n.t("directorReviewUi.open"));
  expect(result).not.toHaveBeenCalled();
  return ui;
}
const run = () => click(i18n.t("directorReviewUi.run"));
const more = (remaining: number) => click(i18n.t("directorReviewUi.morePreviews", { remaining }));
const listen = (i: number) => click(i18n.t("directorReviewUi.listenJoin", { from: "Line b" + i, to: "Line b" + (i + 1) }));

it.each(LANGS)("mounts localized timeline, report and stale recovery in %s", async lang => {
  await i18n.changeLanguage(lang);
  const t = i18n.getFixedT(lang, "t");
  const { container } = await open();
  await run();
  expect(container.textContent).toContain(t("directorReviewUi.coverage", { checked: 3, total: 17 }));
  expect(container.textContent).toContain(t("directorReviewUi.noTimings"));
  expect(container.textContent).not.toContain(t("directorReviewUi.tempoWithPauses", { wpm: 0 }));
  expect(container.textContent).not.toContain("Line b5");
  await click(t("directorReviewUi.jumpToBlock", { block: "Line b0" }));
  expect(jump).toHaveBeenLastCalledWith("b0");
  const marker = button(t("directorReviewUi.signalAt", { time: new Intl.NumberFormat(lang, { style: "unit", unit: "second" }).format(2) }));
  expect(marker.style.left).toBe("32px");
  await act(async () => marker.click());
  expect(jump).toHaveBeenLastCalledWith("b1");
  await more(16);
  await listen(0);
  expect(Player.all[0].src).toMatch(/previews\/tokenj0$/);
  result.mockResolvedValueOnce(stale());
  await click(t("directorReviewUi.recalculate"));
  expect(container.querySelector("[role=alert]")?.textContent).toBe(t("directorReviewUi.staleReport"));
  expect(button(t("directorReviewUi.recalculate")).disabled).toBe(false);
  expect(Player.all[0].load).toHaveBeenCalled();
});

it("pages 16+1, seeks only the requested join and releases audio on unmount", async () => {
  result.mockResolvedValueOnce(Response.json(report(18)));
  const ui = await open();
  await run();
  await more(17);
  await more(1);
  expect(batches).toEqual([report(18).joins.slice(0, 16).map(j => j.join_id), ["j16"]]);
  expect(Player.all).toHaveLength(0);
  await listen(16);
  const player = Player.all[0];
  expect(player.src).toMatch(/previews\/tokenj16$/);
  const slider = ui.container.querySelector<HTMLInputElement>("input[type=range]")!;
  expect(slider.max).toBe("4");
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(slider, "2");
    slider.dispatchEvent(new Event("input", { bubbles: true }));
  });
  expect(player.currentTime).toBe(2);
  await ui.unmount();
  expect(player.pause).toHaveBeenCalled();
  expect(player.removeAttribute).toHaveBeenCalledWith("src");
  expect(player.load).toHaveBeenCalled();
});

function deferredResponse() {
  let resolve!: (response: Response) => void;
  const promise = new Promise<Response>(complete => { resolve = complete; });
  return { promise, resolve };
}

it("ignores older reviews and previews arriving during a save", async () => {
  const older = deferredResponse();
  result.mockReturnValueOnce(older.promise);
  const ui = await open();
  await run();
  await run();
  await act(async () => older.resolve(Response.json(report(18))));
  const pending = deferredResponse();
  batch.mockReturnValueOnce(pending.promise);
  await more(16);
  await ui.rerender(timeline(undefined));
  await act(async () => pending.resolve(Response.json({ snapshot: "snap", previews: [] })));
  expect(ui.container.querySelector("[role=alert]")?.textContent).toBe(i18n.t("directorReviewUi.staleReport"));
  expect(button(i18n.t("directorReviewUi.recalculate")).disabled).toBe(true);
  await ui.rerender(timeline(2));
  await click(i18n.t("directorReviewUi.recalculate"));
  batch.mockResolvedValueOnce(Response.json({ snapshot: "other", previews: [] }));
  await more(16);
  expect(ui.container.textContent).toContain(i18n.t("directorReviewUi.staleReport"));
});

it("rejects foreign preview URLs and server conflicts", async () => {
  const ui = await open();
  await run();
  batch.mockResolvedValueOnce(Response.json({ snapshot: "snap", previews: [{ join_id: "j0", url: "https://invalid.example" }] }));
  await more(16);
  expect(ui.container.textContent).toContain(i18n.t("directorReviewUi.requestFailed"));
  batch.mockResolvedValueOnce(stale());
  await more(16);
  expect(ui.container.textContent).toContain(i18n.t("directorReviewUi.staleReport"));
  expect(Player.all).toHaveLength(0);
});
