import { act, createElement, StrictMode } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterAll, afterEach, beforeEach, expect, it, vi } from "vitest";
import { ApiError, JobCancelledError } from "../src/lib/api";
import { followJob } from "../src/lib/followJob";
import i18n from "../src/lib/i18n";
import { speechApi, type Block, type QcCheck, type QualityReport, type SpeechProject } from "../src/lib/speech";
import { block, take } from "./support/factories";

const request = vi.hoisted(() => {
  const fetch = vi.fn<(url: string, init: RequestInit) => Promise<Response>>(async () => Response.json({}));
  vi.stubGlobal("fetch", fetch);
  return fetch;
});
vi.mock("../src/lib/followJob", () => ({ followJob: vi.fn() }));
const { default: Report } = await vi.importActual<typeof import("../src/components/speech/QualityReport")>(
  "../src/components/speech/QualityReport",
);

const qc: QcCheck = { text_checked: true, passed: true, heard: "one", words: 1, wer: 0, inserted: 0,
  deleted: 0, substituted: 0, issues: [], similar: null, similarity: null };
const initial: QualityReport = { total: 8, ready: 3, checked: 3, passed: 3, failed: 0, unchecked: [],
  worst: [], light: "green", green: 0.9, amber: 0.7 };
const updated: QualityReport = { ...initial, passed: 2, failed: 1, worst: [
  { ...qc, passed: false, block: "a", chapter: "", take: 1, speaker: "A", text: "one", notes: [] },
] };
const flushStrict = vi.fn<() => Promise<void>>();
const onChanged = vi.fn();
const onJump = vi.fn();
const isDiagnosticCurrent = vi.fn(() => true);
let host: HTMLDivElement;
let root: Root;
let blocks: Block[];
let status: NonNullable<SpeechProject["status"]>;
let report: QualityReport;
let queued: unknown;
const checks = () => request.mock.calls.filter(([url]) => url.endsWith("/check"));
function deferred<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>(done => { resolve = done; });
  return { promise, resolve };
}
const button = (prefix = "Recheck voiced") => [...host.querySelectorAll("button")].find(b => b.textContent.startsWith(prefix))!;
const click = (prefix?: string) => act(async () => { button(prefix).click(); });
const render = (pid = "p", strict = false, strictness: SpeechProject["settings"]["qc"]["strictness"] = "strict") => act(async () => {
  const dialog = createElement(Report, { pid, blocks, diagnosticStatus: status, isDiagnosticCurrent,
    strictness, flushStrict, onJump, onChanged, onClose: vi.fn() });
  root.render(strict ? createElement(StrictMode, null, dialog) : dialog);
});

beforeEach(async () => {
  await i18n.changeLanguage("en");
  vi.clearAllMocks();
  host = document.createElement("div");
  document.body.append(host);
  root = createRoot(host);
  report = initial;
  queued = { job_id: "j" };
  const approved = { review: "approved", approved_take: 1, approved_take_inferred: true } as const;
  blocks = [
    block("z", "one", [take(1, { qc, cut: [0.1, 1] })], approved),
    block("a", "one", [take(1, { qc })]),
    block("b", "one", [take(1, { qc }), take(2)]),
    block("hidden", "one", [take(1)], { hidden: true }),
    block("failed", "one", [take(1)]),
    block("stale", "one", [take(1)]),
    block("old", "one", [take(1, { key: "old" })], approved),
    block("edited", "two", [take(1)]),
    block("missing", "one", [take(1, { file: "" })]),
    block("inactive", "one", [take(1)], { active: 2 }),
  ];
  status = Object.fromEntries(blocks.map(b => [b.id, { state: "ready", key: "k1" }]));
  status.failed.state = "failed";
  status.stale.state = "stale";
  request.mockImplementation(async url => {
    if (url.endsWith("/quality")) return Response.json(report);
    if (url.endsWith("/check")) return Response.json(queued);
    throw new Error(url);
  });
  flushStrict.mockResolvedValue(undefined);
  vi.mocked(followJob).mockResolvedValue({ checked: 2, failed: ["a"] });
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.restoreAllMocks();
});
afterAll(() => { vi.unstubAllGlobals(); });

it("rechecks all eligible takes once, preserves approval and trim and reports only accepted checks", async () => {
  const job = deferred<unknown>();
  vi.mocked(followJob).mockReturnValueOnce(job.promise);
  const before = structuredClone(blocks);
  await render();
  expect(button("Check takes")).toBeUndefined();
  expect(button().textContent).toContain("(3)");
  expect(host.textContent).toContain("Strictness: Strict");
  expect(checks()).toHaveLength(0);
  report = updated;
  await act(async () => { button().click(); button().click(); });
  expect(flushStrict).toHaveBeenCalledTimes(1);
  expect(checks()).toHaveLength(1);
  expect(checks()[0][0]).toMatch(/\/projects\/p\/check$/);
  expect(checks()[0][1].method).toBe("POST");
  expect(JSON.parse(String(checks()[0][1].body))).toEqual({ ids: ["z", "a", "b"] });
  expect(followJob).toHaveBeenCalledWith("j", "synth");
  expect(onChanged).not.toHaveBeenCalled();
  expect(host.textContent).not.toContain("Checked:");
  await act(async () => job.resolve({ checked: 2, failed: ["a"] }));
  expect(onChanged).toHaveBeenCalledTimes(1);
  expect(host.textContent).toContain("Checked: 2. Failed: 1.");
  expect(host.textContent).toContain("2 of 3 passed");
  expect(blocks).toEqual(before);
  expect(request.mock.calls.some(([url]) => url.endsWith("/synth"))).toBe(false);
  await act(async () => host.querySelector<HTMLButtonElement>("[data-mcp-row]")!.click());
  expect(onJump).toHaveBeenCalledWith("a");
});

it("rechecks a failed approved take alongside ready takes after relaxing strictness without voicing again", async () => {
  const rejected = { ...qc, passed: false };
  const recorded = take(1, { qc: rejected });
  blocks = [
    block("ready", "one", [take(1)]),
    block("a", "one", [recorded], { review: "approved", approved_take: 1, pinned: 1 }),
    block("synth-error", "one", [take(1), take(2, { qc: rejected })]),
    block("hidden", "one", [recorded], { hidden: true }),
    block("empty", " ", [take(1, { text: " ", qc: rejected })]),
    block("edited", "two", [recorded]),
    block("old", "one", [take(1, { key: "old", qc: rejected })]),
    block("missing", "one", [take(1, { file: " ", qc: rejected })]),
    block("inactive", "one", [recorded], { active: null }),
    block("ambiguous", "one", [recorded, recorded]),
    block("stale", "one", [recorded]),
    block("unconfirmed", "one", [recorded]),
  ];
  status = Object.fromEntries(blocks.map(b => [b.id, { state: "failed", key: "k1" }]));
  status.ready.state = "ready";
  status.stale.state = "stale";
  delete status.unconfirmed;
  const before = structuredClone(blocks);
  report = { ...updated, ready: 2, checked: 1, passed: 0, unchecked: ["ready"] };
  await render();
  report = { ...updated, ready: 2, checked: 2, passed: 1 };
  await click();
  expect(host.textContent).toContain("Checked: 2. Failed: 1.");
  await render("p", false, "lenient");
  expect(host.textContent).toContain(i18n.t("speech.strictness_lenient"));
  expect(button().textContent).toContain("(2)");
  expect(checks()).toHaveLength(1);
  report = { ...initial, ready: 2, checked: 2, passed: 2 };
  vi.mocked(followJob).mockResolvedValueOnce({ checked: 2, failed: [] });
  await click();
  expect(flushStrict).toHaveBeenCalledTimes(2);
  expect(checks()).toHaveLength(2);
  for (const [, init] of checks()) {
    expect(init.method).toBe("POST");
    expect(JSON.parse(String(init.body))).toEqual({ ids: ["ready", "a"] });
  }
  expect(request.mock.calls.some(([url]) => /\/(synth|fix)$/.test(url))).toBe(false);
  expect(host.textContent).toContain("Checked: 2. Failed: 0.");
  expect(host.textContent).toContain("2 of 2 passed");
  expect(blocks).toEqual(before);
});

it("keeps the unchecked path without ids, including listen-only takes", async () => {
  blocks[1].takes[0].qc = { ...qc, text_checked: false, notes: ["listen"] };
  report = { ...initial, checked: 2, unchecked: ["a"] };
  const check = vi.spyOn(speechApi, "check");
  await render();
  await click("Check takes");
  expect(check).toHaveBeenCalledExactlyOnceWith("p");
  expect(JSON.parse(String(checks()[0][1].body))).toEqual({});
  expect(followJob).toHaveBeenCalledWith("j", "synth");
});

it("uses the committed active take after flush and does not count skipped results", async () => {
  const save = deferred<void>();
  flushStrict.mockReturnValueOnce(save.promise);
  vi.mocked(followJob).mockResolvedValueOnce({ checked: 0, failed: [] });
  await render();
  await click();
  expect(checks()).toHaveLength(0);
  blocks = [...blocks, blocks[0]];
  blocks[2] = { ...blocks[2], active: 2 };
  await render();
  await act(async () => save.resolve());
  expect(JSON.parse(String(checks()[0][1].body))).toEqual({ ids: ["z", "a"] });
  expect(host.textContent).toContain("Checked: 0. Failed: 0.");
});

it("does not submit an empty set before or after saving", async () => {
  const save = deferred<void>();
  flushStrict.mockReturnValueOnce(save.promise);
  await render();
  await click();
  status = {};
  await render();
  await act(async () => save.resolve());
  expect(button().disabled).toBe(true);
  await click();
  expect(checks()).toHaveLength(0);
});

it("does not submit after a save conflict or an obsolete revision", async () => {
  flushStrict.mockRejectedValueOnce(new ApiError("http_409", "conflict"));
  await render();
  await click();
  expect(host.querySelector('[role="alert"]')?.textContent).toContain("conflict");
  isDiagnosticCurrent.mockReturnValueOnce(false);
  await click();
  expect(checks()).toHaveLength(0);
  expect(followJob).not.toHaveBeenCalled();
});

it.each(["save", "job"] as const)("ignores a previous project during %s", async stage => {
  const wait = deferred<void>();
  if (stage === "save") flushStrict.mockReturnValueOnce(wait.promise);
  else vi.mocked(followJob).mockReturnValueOnce(wait.promise);
  await render();
  await click();
  await render("other");
  await act(async () => wait.resolve());
  expect(checks()).toHaveLength(stage === "save" ? 0 : 1);
  expect(onChanged).not.toHaveBeenCalled();
  expect(host.querySelector('[role="alert"]')).toBeNull();
});

it("ignores an older report arriving after refresh and prevents repair during recheck", async () => {
  const old = deferred<Response>();
  const job = deferred<unknown>();
  vi.mocked(followJob).mockReturnValueOnce(job.promise);
  request.mockReturnValueOnce(old.promise);
  report = updated;
  await render("p", true);
  await act(async () => { button().click(); button("Mend").click(); });
  expect(request.mock.calls.some(([url]) => url.endsWith("/fix"))).toBe(false);
  report = initial;
  await act(async () => job.resolve({ checked: 3, failed: [] }));
  await act(async () => old.resolve(Response.json(updated)));
  expect(host.textContent).toContain("3 of 3 passed");
});

it.each(["404", "queue", "missing job", "cancel", "job error", "refresh"])("retains the previous report on %s", async problem => {
  await render();
  if (problem === "404") request.mockResolvedValueOnce(Response.json({ code: "no_project" }, { status: 404 }));
  if (problem === "queue") request.mockRejectedValueOnce(new Error("offline"));
  if (problem === "missing job") queued = {};
  if (problem === "cancel") vi.mocked(followJob).mockRejectedValueOnce(new JobCancelledError());
  if (problem === "job error") vi.mocked(followJob).mockRejectedValueOnce(new Error("failed"));
  if (problem === "refresh") vi.spyOn(speechApi, "quality").mockRejectedValueOnce(new Error("offline"));
  await click();
  expect(checks()).toHaveLength(1);
  expect(host.querySelector('[role="alert"]')?.textContent).toContain("previous report");
  expect(host.textContent).toContain("3 of 3 passed");
  expect(host.textContent).not.toContain("Checked:");
  expect(onChanged).toHaveBeenCalledTimes(problem === "refresh" ? 1 : 0);
  expect(button().disabled).toBe(false);
});

it.each([{ failed: [] }, { checked: -1, failed: [] }, { checked: 1.5, failed: [] }, { checked: 2, failed: 1 },
  { checked: 2, failed: [1] }, { checked: 2, failed: ["a", "a"] }, { checked: 4, failed: [] }])(
  "rejects invalid job results: %o", async value => {
    vi.mocked(followJob).mockResolvedValueOnce(value);
    await render();
    await click();
    expect(host.querySelector('[role="alert"]')).not.toBeNull();
    expect(onChanged).not.toHaveBeenCalled();
    expect(host.textContent).not.toContain("Checked:");
  });
