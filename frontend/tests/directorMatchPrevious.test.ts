// @vitest-environment happy-dom
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterAll, afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { bundles } from "../src/locales/additions";
import pack from "../src/locales/additions/pr054.json";
import type { Block, SpeechProject } from "../src/lib/speech";

const languages = ["en", "ru", "zh", "es", "pt", "fr"] as const;
const keys = [
  "matchPrevious", "tryMatch", "acceptLink", "unlink", "linked", "readyToTry", "sourceDetails",
  "factorRange", "appliedFactor", "differentChapter", "differentRole", "differentLanguage", "unknownLanguage",
  "noPrevious", "noAudio", "hiddenSource", "trimmedSource", "linkedSource", "failedCheck", "inactiveSource",
  "changedSource", "unavailable", "retryMatch", "linkFailed", "unlinkFailed",
] as const;
const parameters: Partial<Record<typeof keys[number], string[]>> = {
  sourceDetails: ["block", "role", "language", "take"], factorRange: ["min", "max"], appliedFactor: ["factor"],
};
const values = { block: "Z11", role: "Z22", language: "Z33", take: "Z44", min: "Z55", max: "Z66", factor: "Z77" };
function validate(copy: typeof pack) {
  for (const lang of languages) {
    const tree = copy[lang].directorPreviousUi;
    expect(Object.keys(tree).sort()).toEqual([...keys].sort());
    for (const key of keys) {
      const message = tree[key];
      expect(message.trim()).toBeTruthy();
      expect(message).not.toContain("directorPreviousUi.");
      if (lang !== "en") expect(message).not.toBe(copy.en.directorPreviousUi[key]);
      if (lang === "ru") expect(message).toMatch(/[а-яё]/i);
      expect(Array.from(message.matchAll(/{{(.*?)}}/g), match => match[1]).sort())
        .toEqual([...(parameters[key] || [])].sort());
    }
  }
}

let i18n: typeof import("../src/lib/i18n").default;
let Compare: typeof import("../src/components/speech/DirectorCompare").default;
let original: string;
let host: HTMLElement;
let root: Root;
let project: SpeechProject;
let reason: string;
let conflict: boolean;
let targetStatus: string;
let sourceStatus: string;
let snapshot: string;
let job = 0;
let enable = true;
const requests: { path: string; body: Record<string, unknown> }[] = [];
const changed = vi.fn();
const close = vi.fn();
const prefix = "/projects/p/director/";
const source = () => project.chapters[0].blocks[0];
const line = () => project.chapters[0].blocks[1];
async function http(input: string, init?: RequestInit) {
  const path = new URL(input, "http://localhost").pathname;
  const body = init?.body ? JSON.parse(String(init.body)) : {};
  requests.push({ path, body });
  if (path === "/settings/ui-lang") return Response.json({});
  if (path === "/projects/copy" || path === "/projects/removed") {
    if (init?.method === "PUT") {
      const revision = new Headers(init.headers).get("x-project-rev");
      if (revision !== String(project.version)) return Response.json({ error: "project_changed" }, { status: 409 });
      const previous = new Set(project.chapters[0].blocks.map(block => block.id));
      project = body;
      project.version++;
      for (const block of project.chapters[0].blocks) if (!previous.has(block.id)) delete block.own_ref;
    }
    return Response.json(project, { headers: { "x-project-rev": String(project.version) } });
  }
  if (path === "/projects/p") return Response.json(project);
  if (path === "/engines") return Response.json({ engines: [{ id: "drama3", presets: [], params: [], clone: "none" }] });
  if (path === prefix + "baselines") return Response.json({ snapshot, revision: 1, baselines: [] });
  if (path === prefix + "review") return Response.json({ snapshot, blocks: [
    { id: source().id, chapter: "c", status: sourceStatus, speaker: source().speaker, lang: source().lang, take: source().active },
    { id: line().id, chapter: "c", status: targetStatus, take: line().active, linked_to: line().match_previous?.source ?? null,
      match_previous: reason ? { reason } : { block_id: source().id, take: source().active, correction: 1.05 } },
  ] });
  if (path === prefix + "candidates") {
    enable = body.match_previous;
    return Response.json({ job_id: "previous" + job });
  }
  if (path === prefix + "compare") {
    const side = (id: string) => ({ url: prefix + "previews/" + id, anchor: 0, start: 0, end: 200, length: 200 });
    return Response.json({ comparison_token: "token", sample_rate: 100, lead_in: 0, interval: [0, 200],
      a: side("a"), b: side("b") });
  }
  if (path === prefix + "compare/decision") {
    if (conflict) return Response.json({ error: "snapshot_changed", detail: "private" }, { status: 409 });
    if (body.choice !== "a") return Response.json({ changed: false, active: line().active });
    const target = line();
    if (enable) target.match_previous = { source: source().id, target: target.id, baseline_wpm: 100 };
    else delete target.match_previous;
    target.active = job;
    target.takes.push({ n: job, file: job + ".wav" } as never);
    return Response.json({ changed: true, active: job });
  }
  throw Error(path);
}

beforeAll(async () => {
  vi.stubGlobal("fetch", http);
  i18n = (await import("../src/lib/i18n")).default;
  original = i18n.language;
  Compare = (await import("../src/components/speech/DirectorCompare")).default;
});
afterAll(async () => { await i18n.changeLanguage(original); vi.unstubAllGlobals(); });

async function nextJob() {
  job++;
  const { useStore } = await import("../src/store");
  useStore.getState().recordTerminal("previous" + job, "done", { block_id: "line", take: job });
}
beforeEach(async () => {
  await i18n.changeLanguage("en");
  requests.length = 0;
  changed.mockClear();
  close.mockClear();
  reason = "";
  conflict = false;
  targetStatus = "ready";
  sourceStatus = "ready";
  snapshot = "s";
  const block = (id: string, active: number): Block => ({
    id, active, speaker: "Ana", lang: "ru", text: "Привет", takes: [{ n: active, file: id + ".wav" }],
  } as Block);
  project = { settings: { engine: "drama3", lang: "ru", continuation: true }, cast: {},
    chapters: [{ id: "c", blocks: [block("prev", 12345), block("line", 0)] }] } as SpeechProject;
  line().own_ref = { file: "own.wav", text: "Hi", whole: false };
  await nextJob();
  host = document.body.appendChild(document.createElement("div"));
  root = createRoot(host);
});
afterEach(async () => { await act(async () => root.unmount()); host.remove(); });

async function mount(reload?: () => void) {
  const book = structuredClone(project);
  const comparison = createElement(Compare, {
    key: job, pid: "p", project: book, chapter: "c", block: book.chapters[0].blocks[1], snapshot: "s",
    onChanged: changed, onClose: close,
  });
  const { TimelineDecisionReload } = await import("../src/lib/directorMatchPrevious");
  await act(async () => root.render(reload
    ? createElement(TimelineDecisionReload.Provider, { value: reload }, comparison) : comparison));
}
function button(name: string) {
  const item = Array.from(host.querySelectorAll("button")).find(b => (b.ariaLabel || b.textContent) === name);
  expect(item, name + ": " + host.textContent).toBeDefined();
  return item!;
}
async function click(name: string) { await act(async () => button(name).click()); }
const side = () => i18n.t("directorCompareUi.acceptSide", { side: "A" });

it("validates the exact language, namespace and rendered parameters in every resource", () => {
  validate(pack);
  for (const lang of languages) for (const field of keys) {
    const key = `directorPreviousUi.${field}` as const;
    const message = pack[lang].directorPreviousUi[field];
    expect(bundles[lang].directorPreviousUi).toEqual(pack[lang].directorPreviousUi);
    expect(i18n.getResource(lang, "t", key)).toBe(message);
    const details = i18n.getFixedT(lang, "t")(key, { ...values, returnDetails: true });
    expect(details).toMatchObject({ usedLng: lang, usedNS: "t",
      res: message.replace(/{{(.*?)}}/g, (_, name: keyof typeof values) => values[name]) });
  }
  for (const corrupt of [
    (copy: typeof pack) => Reflect.deleteProperty(copy.zh.directorPreviousUi, "matchPrevious"),
    (copy: typeof pack) => languages.forEach(lang => Reflect.deleteProperty(copy[lang].directorPreviousUi, "tryMatch")),
    (copy: typeof pack) => copy.fr.directorPreviousUi.factorRange = "{{min}} {{other}}",
    (copy: typeof pack) => copy.ru.directorPreviousUi.unlink = "directorPreviousUi.unlink",
  ]) {
    const copy = structuredClone(pack);
    corrupt(copy);
    expect(() => validate(copy)).toThrow();
  }
});

it.each(languages)("reviews, confirms, reopens and unlinks only the selected take in %s", async lang => {
  await i18n.changeLanguage(lang);
  const labels = pack[lang].directorPreviousUi;
  const format = new Intl.NumberFormat(lang);
  const before = structuredClone(source());
  const reference = structuredClone(line().own_ref);
  await mount();
  expect(host.querySelector("fieldset")?.getAttribute("aria-label")).toBe(labels.matchPrevious);
  expect(host.textContent).toContain(i18n.t("directorPreviousUi.sourceDetails", {
    block: "prev", role: "Ana", language: "ru", take: format.format(12345),
  }));
  expect(host.textContent).toContain(i18n.t("directorPreviousUi.factorRange", {
    min: format.format(0.92), max: format.format(1.08),
  }));
  expect(host.textContent).toContain(i18n.t("directorPreviousUi.appliedFactor", { factor: format.format(1.05) }));
  expect(new Set([labels.tryMatch, labels.acceptLink, labels.unlink]).size).toBe(3);
  await click(labels.tryMatch);
  expect(requests.find(r => r.path.endsWith("/candidates"))?.body)
    .toEqual({ snapshot: "s", block_id: "line", check: false, match_previous: true });
  await click(side());
  expect(requests.some(r => r.path.endsWith("/decision"))).toBe(false);
  expect(line().match_previous).toBeUndefined();
  await click(labels.acceptLink);
  expect(changed).toHaveBeenCalledOnce();
  expect(close).toHaveBeenCalledOnce();
  expect(line().active).toBe(job);
  await nextJob();
  await mount();
  expect(host.textContent).toContain(labels.linked);
  await click(labels.unlink);
  expect(enable).toBe(false);
  await click(side());
  expect(line().match_previous?.source).toBe("prev");
  await click(labels.unlink);
  expect(line().active).toBe(job);
  expect(line().match_previous).toBeUndefined();
  expect(line().own_ref).toEqual(reference);
  expect(source()).toEqual(before);
  expect(project.settings.continuation).toBe(true);
  expect(changed).toHaveBeenCalledTimes(2);
});

it.each(languages)("distinguishes language refusals and drops a conflicted pair in %s", async lang => {
  await i18n.changeLanguage(lang);
  const labels = pack[lang].directorPreviousUi;
  expect(labels.differentLanguage).not.toBe(labels.unknownLanguage);
  reason = "language";
  await mount();
  expect(host.querySelector('[role="alert"]')?.textContent).toBe(labels.differentLanguage);
  reason = "unknown_language";
  await click(labels.retryMatch);
  expect(host.querySelector('[role="alert"]')?.textContent).toBe(labels.unknownLanguage);
  reason = "";
  await click(labels.retryMatch);
  await click(labels.tryMatch);
  await click(side());
  conflict = true;
  await click(labels.acceptLink);
  expect(host.textContent).toContain(labels.changedSource);
  expect(host.textContent).not.toContain("private");
  expect(host.textContent).not.toContain(labels.acceptLink);
  expect(changed).not.toHaveBeenCalled();
  source().active = 7;
  source().takes.push({ n: 7, file: "new.wav" } as never);
  await click(labels.retryMatch);
  expect(host.textContent).toContain(i18n.t("directorPreviousUi.sourceDetails", {
    block: "prev", role: "Ana", language: "ru", take: "7",
  }));
  expect(requests.filter(r => r.path.endsWith("/candidates"))).toHaveLength(1);
});

it.each([
  ["ru", "uk", "Привет", "language", "differentLanguage"],
  ["en", "es", "Hello", "language", "differentLanguage"],
  ["auto", "auto", "Hello мир", "unknown_language", "unknownLanguage"],
  ["auto", "auto", "漢字", "unknown_language", "unknownLanguage"],
  ["ja", "ja", "漢字かな", "", "readyToTry"],
  ["ru", "ru", "Привет", "hidden", "hiddenSource"],
  ["ru", "ru", "Привет", "cut", "trimmedSource"],
  ["ru", "ru", "Привет", "chain", "linkedSource"],
  ["ru", "ru", "Привет", "private", "unavailable"],
] as const)("uses server eligibility for %s/%s %s %s", async (from, to, text, code, label) => {
  source().lang = from;
  line().lang = to;
  source().text = text;
  reason = code;
  await mount();
  expect(host.textContent).toContain(pack.en.directorPreviousUi[label]);
  if (code) expect(host.textContent).not.toContain(pack.en.directorPreviousUi.tryMatch);
});

it("assigns the reference to an existing duplicate at the creation revision and reopens it", async () => {
  const { duplicateBlocks } = await import("../src/lib/blockEdits");
  const { speechApi } = await import("../src/lib/speech");
  project.version = 1;
  line().match_previous = { source: "prev", target: "line", baseline_wpm: 100 };
  const original = structuredClone(line());
  const draft = structuredClone(project);
  duplicateBlocks(draft, ["line"], () => "copyline");
  const saved = await speechApi.put("copy", draft, 1);
  expect(saved.chapters[0].blocks[2].own_ref).toEqual(original.own_ref);
  const reopened = await speechApi.get("copy");
  expect(reopened.chapters[0].blocks[1]).toEqual(original);
  const copy = reopened.chapters[0].blocks[2];
  expect(copy.own_ref).toEqual(original.own_ref);
  expect(copy.match_previous).toBeUndefined();
  expect(copy.takes).toEqual([]);
});

it("keeps the duplicate reference when its original is removed before autosave", async () => {
  const { cloneProject, duplicateBlocks, removeBlocks } = await import("../src/lib/blockEdits");
  const { speechApi } = await import("../src/lib/speech");
  project.version = 1;
  Object.assign(project.settings, { qc: {}, normalize_off: [], params: {}, cloud_values: {} });
  line().match_previous = { source: "prev", target: "line", baseline_wpm: 100 };
  const reference = structuredClone(line().own_ref);
  const draft = cloneProject(project);
  duplicateBlocks(draft, ["line"], () => "copyline");
  const edited = cloneProject(draft);
  removeBlocks(edited, ["line"]);
  await speechApi.put("removed", edited, 1);
  const reopened = await speechApi.get("removed");
  expect(reopened.chapters[0].blocks.map(block => block.id)).toEqual(["prev", "copyline"]);
  expect(reopened.chapters[0].blocks[1].own_ref).toEqual(reference);
  expect(reopened.chapters[0].blocks[1].match_previous).toBeUndefined();
});

it.each([false, true])("blocks comparisons without target audio (linked: %s)", async linked => {
  targetStatus = "missing";
  if (linked) line().match_previous = { source: "prev", target: "line", baseline_wpm: 100 };
  const labels = pack.en.directorPreviousUi;
  await mount();
  expect(host.querySelector('[role="alert"]')?.textContent).toBe(labels.noAudio);
  expect(host.textContent).not.toContain(labels.readyToTry);
  expect(host.textContent).not.toContain(labels.tryMatch);
  if (linked) expect(button(labels.unlink).disabled).toBe(true);
  expect(requests.some(request => request.path.endsWith("/candidates"))).toBe(false);
});

it.each(["missing", "modified"])("rejects %s source audio but keeps unlink available", async status => {
  sourceStatus = status;
  const labels = pack.en.directorPreviousUi;
  await mount();
  expect(host.textContent).not.toContain(labels.tryMatch);
  expect(host.textContent).not.toContain(labels.readyToTry);
  expect(host.textContent).toContain(status === "missing" ? labels.noAudio : labels.changedSource);
  line().match_previous = { source: "prev", target: "line", baseline_wpm: 100 };
  await nextJob();
  await mount();
  expect(host.textContent).not.toContain(labels.tryMatch);
  expect(button(labels.unlink).disabled).toBe(false);
});

it("reloads the timeline editor only after accepted link and unlink decisions", async () => {
  const labels = pack.en.directorPreviousUi;
  const reload = vi.fn(() => ({ active: line().active, linked: line().match_previous?.source }));
  await mount(reload);
  await click(labels.tryMatch);
  await click(side());
  expect(reload).not.toHaveBeenCalled();
  await click(labels.acceptLink);
  expect(reload).toHaveReturnedWith({ active: job, linked: "prev" });
  await nextJob();
  await mount(reload);
  await click(labels.unlink);
  await click(side());
  await click(labels.unlink);
  expect(reload).toHaveBeenCalledTimes(2);
  expect(reload).toHaveLastReturnedWith({ active: job, linked: undefined });
});

it.each(["duration", "modified"])("preserves link details for target audio status %s", async status => {
  const labels = pack.en.directorPreviousUi;
  targetStatus = status;
  line().match_previous = { source: "prev", target: "line", baseline_wpm: 100 };
  await mount();
  expect(host.textContent).toContain(labels.linked);
  expect(host.textContent).toContain(i18n.t("directorPreviousUi.appliedFactor", { factor: "1.05" }));
  expect(host.textContent).not.toContain(labels.changedSource);
  expect(host.textContent).not.toContain(labels.tryMatch);
});

it.each(["hidden", "silent"])("blocks unlink only when the target itself is %s", async code => {
  reason = code;
  line().match_previous = { source: "prev", target: "line", baseline_wpm: 100 };
  source().hidden = code === "hidden";
  await mount();
  expect(button(pack.en.directorPreviousUi.unlink).disabled).toBe(false);
  targetStatus = "skipped";
  line().hidden = code === "hidden";
  await nextJob();
  await mount();
  expect(button(pack.en.directorPreviousUi.unlink).disabled).toBe(true);
});

it("offers a fresh trial, not a claim that the stale recording used the new take", async () => {
  const labels = pack.en.directorPreviousUi;
  line().match_previous = { source: "prev", target: "line", baseline_wpm: 100 };
  source().active = 42;
  source().takes.push({ n: 42, file: "replacement.wav" } as never);
  targetStatus = "stale";
  await mount();
  expect(host.textContent).toContain(labels.changedSource);
  expect(host.textContent).not.toContain(labels.linked);
  expect(host.textContent).not.toContain(labels.readyToTry);
  expect(host.textContent).not.toContain(i18n.t("directorPreviousUi.appliedFactor", { factor: "1.05" }));
  expect(host.textContent).toContain(i18n.t("directorPreviousUi.sourceDetails", {
    block: "prev", role: "Ana", language: "ru", take: "42",
  }));
  expect(button(labels.unlink).disabled).toBe(false);
  await click(labels.tryMatch);
  expect(requests.find(r => r.path.endsWith("/candidates"))?.body.match_previous).toBe(true);
  expect(changed).not.toHaveBeenCalled();
});

it("retries against the latest active target and reference in an unchanged panel session", async () => {
  const labels = pack.en.directorPreviousUi;
  await mount();
  await click(labels.tryMatch);
  await click(side());
  conflict = true;
  await click(labels.acceptLink);
  expect(host.textContent).toContain(labels.changedSource);
  conflict = false;
  snapshot = "new";
  line().active = 1000;
  line().takes.push({ n: 1000, file: "latest.wav" } as never);
  line().own_ref = { file: "latest-ref.wav", text: "Updated", whole: true };
  await nextJob();
  await click(labels.retryMatch);
  await click(labels.tryMatch);
  expect(requests.filter(r => r.path.endsWith("/candidates")).at(-1)?.body.snapshot).toBe("new");
  expect(requests.filter(r => r.path.endsWith("/compare")).at(-1)?.body).toMatchObject({
    snapshot: "new", against: "current", candidate: job,
  });
  await click(side());
  await click(labels.acceptLink);
  expect(close).toHaveBeenCalledOnce();
  expect(line().active).toBe(job);
});

it("explains that unlink did not happen when the existing recording wins", async () => {
  const labels = pack.en.directorPreviousUi;
  line().match_previous = { source: "prev", target: "line", baseline_wpm: 100 };
  await mount();
  await click(labels.unlink);
  await click(i18n.t("directorCompareUi.acceptSide", { side: "B" }));
  await click(labels.unlink);
  expect(host.querySelector('[role="alert"]')?.textContent).toBe(labels.unlinkFailed);
  expect(button(labels.retryMatch).disabled).toBe(false);
  expect(close).not.toHaveBeenCalled();
  expect(changed).not.toHaveBeenCalled();
  expect(line().match_previous?.source).toBe("prev");
});

it("keeps the current recording when that side wins", async () => {
  await mount();
  const before = structuredClone(project);
  await click(pack.en.directorPreviousUi.tryMatch);
  await click(i18n.t("directorCompareUi.acceptSide", { side: "B" }));
  await click(pack.en.directorPreviousUi.acceptLink);
  expect(project).toEqual(before);
  expect(changed).not.toHaveBeenCalled();
  expect(close).toHaveBeenCalledOnce();
});

it.each(["language", "failed_qc"])("keeps verified source details on %s refusal without offering a trial", async code => {
  reason = code;
  if (code === "failed_qc") line().match_previous = { target: "line", source: "prev", baseline_wpm: null };
  else line().lang = "uk";
  await mount();
  expect(host.textContent).toContain(i18n.t("directorPreviousUi.sourceDetails", {
    block: "prev", role: "Ana", language: "ru", take: new Intl.NumberFormat("en").format(12345),
  }));
  expect(host.textContent).not.toContain(pack.en.directorPreviousUi.tryMatch);
  expect(host.textContent).not.toContain(pack.en.directorPreviousUi.readyToTry);
});

it("allows only unlinking a displaced link without substituting the new neighbor", async () => {
  line().match_previous = { target: "line", source: "removed", baseline_wpm: null };
  reason = "previous_changed";
  await mount();
  expect(host.textContent).toContain("removed");
  expect(host.textContent).not.toContain("Ana");
  expect(host.textContent).toContain(pack.en.directorPreviousUi.changedSource);
  expect(host.textContent).not.toContain(pack.en.directorPreviousUi.tryMatch);
  expect(host.textContent).not.toContain(pack.en.directorPreviousUi.readyToTry);
  await click(pack.en.directorPreviousUi.unlink);
  expect(enable).toBe(false);
  expect(line().match_previous?.source).toBe("removed");
});

it("does not request eligibility for another engine", async () => {
  project.settings.engine = "higgs";
  await mount();
  expect(requests.some(request => request.path.endsWith("/review"))).toBe(false);
  expect(host.textContent).not.toContain(pack.en.directorPreviousUi.matchPrevious);
});

it("keeps A/B on a note edit but requires an explicit retry after the active source changes", async () => {
  const labels = pack.en.directorPreviousUi;
  await mount();
  await click(labels.tryMatch);
  source().note = "Editorial note";
  await mount();
  expect(host.textContent).toContain(side());
  source().active = 2;
  source().takes.push({ n: 2, file: "replacement.wav" } as never);
  await mount();
  expect(host.textContent).toContain(labels.changedSource);
  expect(host.textContent).not.toContain(side());
  expect(host.textContent).not.toContain(labels.tryMatch);
  await click(labels.retryMatch);
  expect(host.textContent).toContain(labels.tryMatch);
  expect(requests.filter(r => r.path.endsWith("/candidates"))).toHaveLength(1);
});

it("drops the pair on cancellation or a change of neighbor without adopting a trial", async () => {
  await mount();
  await click(pack.en.directorPreviousUi.tryMatch);
  await click(i18n.t("directorCompareUi.declinePair"));
  expect(close).toHaveBeenCalledOnce();
  source().id = "another";
  await mount();
  expect(host.textContent).toContain("another");
  await click(pack.en.directorPreviousUi.tryMatch);
  source().id = "renamed";
  await mount();
  expect(host.textContent).toContain(pack.en.directorPreviousUi.changedSource);
  expect(host.textContent).not.toContain(pack.en.directorPreviousUi.readyToTry);
  expect(host.textContent).not.toContain(side());
  expect(requests.some(r => r.path.endsWith("/decision"))).toBe(false);
  expect(line().match_previous).toBeUndefined();
});
