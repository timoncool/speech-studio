// @vitest-environment happy-dom
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterAll, afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { bundles } from "../src/locales/additions";
import pack from "../src/locales/additions/pr053.json";
import type { Block, SpeechProject } from "../src/lib/speech";

const languages = ["en", "ru", "zh", "es", "pt", "fr"] as const;
const fields = [
  "pronunciation", "audibleInterval", "checkedWords", "audioOnly", "partialCheck", "differences",
  "candidate", "speakingRate", "checkCandidate", "generateCandidate", "cancelGeneration", "generating",
  "comparisonSource", "currentTake", "approvedTake", "savedSnapshot", "unavailableSource", "blindComparison",
  "playSide", "switchSide", "sharedPosition", "acceptSide", "declinePair", "pairExpired", "refreshPair",
  "loadFailed", "playbackFailed", "generationFailed", "decisionFailed",
] as const;
const samples = { start: "101", end: "202", checked: "303", total: "404", side: "B" };
const params: Partial<Record<typeof fields[number], string[]>> = {
  audibleInterval: ["start", "end"], checkedWords: ["checked", "total"],
  playSide: ["side"], switchSide: ["side"], acceptSide: ["side"],
};
function validate(data: typeof pack) {
  for (const lang of languages) {
    const tree = data[lang].directorCompareUi;
    for (const field of fields) {
      const message = tree[field];
      const key = lang + ":directorCompareUi." + field;
      expect(message?.trim(), key).toBeTruthy();
      expect(message, key).not.toContain("directorCompareUi.");
      if (lang !== "en") expect(message, key).not.toBe(data.en.directorCompareUi[field]);
      if (lang === "ru") expect(message, key).toMatch(/[а-яё]/i);
      expect(Array.from(message.matchAll(/{{(.*?)}}/g), match => match[1]).sort(), key)
        .toEqual([...(params[field] || [])].sort());
    }
    expect(Object.keys(tree).sort()).toEqual([...fields].sort());
  }
}

let i18n: typeof import("../src/lib/i18n").default;
let Pronunciation: typeof import("../src/components/speech/DirectorPronunciation").default;
let Compare: typeof import("../src/components/speech/DirectorCompare").default;
let original: string;
let root: Root;
let host: HTMLDivElement;
let status = "listen";
let stale = false;
let gone = false;
let pending: Promise<Response> | undefined;
let job = 0;
let lengths: [number, number] = [4, 6];
const calls: { path: string; body: Record<string, unknown> }[] = [];
const clips: Player[] = [];
class Player {
  currentTime = 0;
  readyState = 0;
  duration = 12;
  paused = true;
  onended: (() => void) | null = null;
  onloadedmetadata: (() => void) | null = null;
  ontimeupdate: (() => void) | null = null;
  onerror: (() => void) | null = null;
  src: string;
  constructor(src: string) { this.src = src; clips.push(this); }
  play = vi.fn(async () => { this.paused = false; });
  pause() { this.paused = true; }
  load() {}
  removeAttribute() { this.src = ""; }
  ready() { this.readyState = 1; this.onloadedmetadata?.(); }
}

const prefix = "/projects/p/director/";
const preview = prefix + "previews/";
const baseline = { id: "private-reference", name: "Secret baseline", baseline_revision: 1, chapter: "chapter" };
async function http(input: string, init?: RequestInit) {
  const path = new URL(input, "http://localhost").pathname;
  const body = init?.body ? JSON.parse(String(init.body)) : {};
  calls.push({ path, body });
  if (path === "/settings/ui-lang") return Response.json({});
  if (path.startsWith(preview)) return new Response(null, { status: stale ? 409 : 404 });
  if (path === "/engines") return Response.json({ engines: [{ id: "secret-engine", clone: "none",
    presets: [{ id: "preset", name: "Secret voice" }], params: [{ key: "speed", min: 0.5, max: 2, step: 0.1 }] }] });
  if (path === prefix + "baselines") return Response.json({
    snapshot: "snap", revision: 1, baselines: gone ? [] : [baseline],
  });
  if (path === prefix + "pronunciation") return Response.json({
    ...body, status, start: 1500, end: 3250, sample_rate: 1000, url: preview + "pronunciation",
    coverage: { complete: false, timed: 2, heard: 5 }, spoken: "expected", heard: "transcript",
    diff: [{ op: "inserted", heard: "extra" }],
  });
  if (path === prefix + "candidates") return pending || Response.json({ job_id: "job" + job });
  if (path === "/jobs/late/cancel") return Response.json({ id: "late", status: "cancelled" });
  if (path === prefix + "compare/decision") return stale
    ? Response.json({ error: "snapshot_changed", detail: "private-reference" }, { status: 409 })
    : Response.json({ changed: body.choice !== "tie", active: 2 });
  if (path === prefix + "compare") {
    const side = (url: string, anchor: number, length: number) => ({
      url: preview + url, anchor, start: 9000, end: 9000 + length * 1000, length: anchor + length * 1000 + 500,
    });
    return Response.json({ comparison_token: "secret-token", sample_rate: 1000, lead_in: 1000,
      interval: [0, 1000 + Math.min(...lengths) * 1000],
      a: side("secret-engine", 2000, lengths[0]), b: side("private-reference", 1500, lengths[1]) });
  }
  throw new Error(path);
}

beforeAll(async () => {
  vi.stubGlobal("fetch", http);
  i18n = (await import("../src/lib/i18n")).default;
  original = i18n.language;
  Pronunciation = (await import("../src/components/speech/DirectorPronunciation")).default;
  Compare = (await import("../src/components/speech/DirectorCompare")).default;
  vi.stubGlobal("Audio", Player);
});
afterAll(async () => { await i18n.changeLanguage(original); vi.unstubAllGlobals(); });
beforeEach(async () => {
  await i18n.changeLanguage("en");
  calls.length = clips.length = 0;
  status = "listen";
  stale = gone = false;
  pending = undefined;
  lengths = [4, 6];
  job++;
  const { useStore } = await import("../src/store");
  useStore.getState().recordTerminal("job" + job, "done", { block_id: "line", take: 2 });
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); });

it("resolves each independent translation and its parameters without fallback", () => {
  validate(pack);
  for (const lang of languages) {
    const translate = i18n.getFixedT(lang, "t");
    for (const field of fields) {
      const key = `directorCompareUi.${field}` as const;
      const value = pack[lang].directorCompareUi[field];
      expect((bundles[lang] as unknown as typeof pack[typeof lang]).directorCompareUi[field]).toBe(value);
      expect(i18n.getResource(lang, "t", key)).toBe(value);
      const rendered = value.replace(/{{(.*?)}}/g, (_, name: keyof typeof samples) => samples[name]);
      expect(translate(key, { ...samples, returnDetails: true })).toMatchObject({ usedLng: lang, usedNS: "t", res: rendered });
    }
  }
});

it("detects missing local and global keys, wrong parameters and leaked keys", () => {
  const local = structuredClone(pack);
  Reflect.deleteProperty(local.zh.directorCompareUi, "pronunciation");
  expect(() => validate(local)).toThrow("zh:directorCompareUi.pronunciation");
  const global = structuredClone(pack);
  for (const lang of languages) Reflect.deleteProperty(global[lang].directorCompareUi, "pronunciation");
  expect(() => validate(global)).toThrow("en:directorCompareUi.pronunciation");
  const wrong = structuredClone(pack);
  wrong.fr.directorCompareUi.playSide = "Jouer {{other}}";
  expect(() => validate(wrong)).toThrow("fr:directorCompareUi.playSide");
  const raw = structuredClone(pack);
  raw.ru.directorCompareUi.pronunciation = "directorCompareUi.pronunciation";
  expect(() => validate(raw)).toThrow("ru:directorCompareUi.pronunciation");
});

const block = { id: "line", active: 1, takes: [{ n: 1, file: "secret.wav" }] } as Block;
const project = { settings: { engine: "secret-engine" } } as SpeechProject;
const props = { pid: "p", snapshot: "snap", chapter: "chapter", block, project, onChanged: vi.fn(),
  onClose: () => root.render(null) };
const render = async (ui: React.ReactElement) => act(async () => root.render(ui));
const button = (name: string) => {
  const found = [...host.querySelectorAll("button")].find(item => item.textContent === name);
  expect(found, name + " " + host.textContent).toBeDefined();
  return found!;
};
const click = async (name: string) => act(async () => button(name).click());
const decisions = () => calls.filter(call => call.path.endsWith("/decision"));
const labels = pack.en.directorCompareUi;
const start = async () => {
  await render(createElement(Compare, props));
  await click(labels.generateCandidate);
};

it.each(languages)("mounts saved evidence and neutral controls in %s", async lang => {
  await i18n.changeLanguage(lang);
  const messages = pack[lang].directorCompareUi;
  const listen = (take: number) => render(createElement(Pronunciation, { pid: "p", snapshot: "snap", blockId: "line", take }));
  await listen(1);
  expect(host.textContent).toContain(messages.audioOnly);
  expect(host.textContent).not.toMatch(/expected|transcript|extra/);
  await click(messages.pronunciation);
  expect(clips[0].paused).toBe(false);
  status = "partial";
  await listen(2);
  expect(clips[0].paused).toBe(true);
  expect(host.textContent).toContain(messages.partialCheck);
  expect(host.textContent).toContain(i18n.t("directorCompareUi.checkedWords", { checked: "2", total: "5" }));
  expect(host.textContent).toContain("extra");
  await render(createElement(Compare, props));
  await click(messages.generateCandidate);
  expect(decisions()).toHaveLength(0);
  for (const field of ["playSide", "switchSide", "acceptSide"] as const) {
    for (const side of ["A", "B"]) {
      const name = messages[field].replace("{{side}}", side);
      expect(button(name).getAttribute("aria-label")).toBe(name);
    }
  }
  expect(host.innerHTML).not.toMatch(/secret|private-reference|projects\/|baseline_id|candidate|against/i);
  for (const field of ["candidate", "currentTake", "approvedTake", "savedSnapshot"] as const) {
    expect(host.innerHTML).not.toContain(messages[field]);
  }
  stale = true;
  await click(messages.acceptSide.replace("{{side}}", "A"));
  expect(host.textContent).toContain(messages.pairExpired);
  expect(host.innerHTML).not.toContain("private-reference");
  await click(messages.refreshPair);
  expect(decisions().map(call => call.body)).toEqual([{ comparison_token: "secret-token", choice: "a" }]);
});

it.each([[4, 6], [6, 4]])("aligns unequal anchors and stops at the shorter remainder (%i, %i)", async (a, b) => {
  lengths = [a, b];
  await start();
  const [left, right] = clips;
  await click("Play A");
  const slider = host.querySelector("input[type=range]") as HTMLInputElement;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(slider, "2");
    slider.dispatchEvent(new Event("input", { bubbles: true }));
    left.ready();
  });
  expect(left.paused).toBe(true);
  await act(async () => right.ready());
  expect([left.currentTime, right.currentTime]).toEqual([3, 2.5]);
  left.currentTime = 4;
  await click("Switch to B");
  expect(left.paused).toBe(true);
  expect(right.currentTime).toBe(3.5);
  expect(right.paused).toBe(false);
  right.currentTime = 5.5;
  await act(async () => right.ontimeupdate!());
  expect(clips.every(item => item.paused)).toBe(true);
  await click("Play B");
  expect(right.currentTime).toBe(0.5);
  await act(async () => right.onended!());
  expect(clips.every(item => item.paused)).toBe(true);
  await click("Play A");
  await click(labels.declinePair);
  expect(decisions()).toHaveLength(0);
  expect(clips.every(item => item.paused && !item.onended && !item.onloadedmetadata && !item.onerror && !item.ontimeupdate)).toBe(true);
});

it("clears both sides on playback rejection and on load failure", async () => {
  await start();
  await act(async () => clips.forEach(item => item.ready()));
  clips[0].play.mockRejectedValueOnce(new Error("secret-engine"));
  await click("Play A");
  expect(host.textContent).toContain(labels.playbackFailed);
  expect(clips.every(item => item.paused && !item.onerror)).toBe(true);
  await click(labels.refreshPair);
  await act(async () => clips[2].onerror!());
  expect(host.textContent).toContain(labels.loadFailed);
  expect(decisions()).toHaveLength(0);
});

it("does not substitute current when the chosen baseline disappears", async () => {
  await render(createElement(Compare, props));
  await act(async () => host.querySelectorAll<HTMLInputElement>("input[type=radio]")[2].click());
  gone = true;
  await click(labels.generateCandidate);
  expect(host.textContent).toContain(labels.unavailableSource);
  expect(calls.some(call => call.path.endsWith("/compare"))).toBe(false);
  expect(decisions()).toHaveLength(0);
});

it("invalidates both choices before acceptance when a preview expires", async () => {
  await start();
  stale = true;
  await act(async () => clips[1].onerror!());
  expect(host.textContent).toContain(labels.pairExpired);
  expect(host.textContent).not.toContain("Accept A");
  expect(clips.every(item => item.paused && !item.onended)).toBe(true);
  await click(labels.refreshPair);
  expect(decisions()).toHaveLength(0);
});

it("requests a local check and a preset without activating the candidate, then records a tie", async () => {
  await render(createElement(Compare, props));
  const select = host.querySelector("select")!;
  await act(async () => {
    select.value = "preset";
    select.dispatchEvent(new Event("change", { bubbles: true }));
    host.querySelector<HTMLInputElement>("input[type=checkbox]")!.click();
  });
  await click(labels.generateCandidate);
  expect(calls.find(call => call.path.endsWith("/candidates"))?.body).toEqual({
    snapshot: "snap", block_id: "line", voice: "preset", check: true,
  });
  expect(decisions()).toHaveLength(0);
  await click(i18n.t("ab.tie"));
  expect(decisions().map(call => call.body)).toEqual([{ comparison_token: "secret-token", choice: "tie" }]);
});

it.each(["cancel", "change"])("cancels a late job after %s and never picks a take", async action => {
  let resolve!: (response: Response) => void;
  pending = new Promise(done => { resolve = done; });
  await start();
  if (action === "cancel") await click(labels.cancelGeneration);
  else await render(createElement(Compare, { ...props, block: { ...block, id: "next" } }));
  await act(async () => resolve(Response.json({ job_id: "late" })));
  expect(calls.some(call => call.path === "/jobs/late/cancel")).toBe(true);
  expect(calls.some(call => call.path.endsWith("/compare"))).toBe(false);
  expect(decisions()).toHaveLength(0);
});

it("submits only an explicit blind choice", async () => {
  await start();
  expect(decisions()).toHaveLength(0);
  await click("Accept B");
  expect(decisions().map(call => call.body)).toEqual([{ comparison_token: "secret-token", choice: "b" }]);
  expect(host.textContent).toBe("");
});
