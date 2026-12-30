import { act, createElement, useState, type ComponentType } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import type { VoiceEntry } from "../src/lib/api";
import * as voices from "../src/lib/voices";
import { followJob } from "../src/lib/followJob";
import messages from "../src/locales/additions/pr067.json";

vi.mock("../src/lib/i18n", () => ({ default: {}, DUB_LANGS: [{ code: "en" }] }));
vi.mock("../src/lib/mcpBridge", () => ({ VOICES_CHANGED: "voices", useChanged: vi.fn() }));
vi.mock("../src/lib/engines", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/engines")>(),
  useEngines: () => [{ id: "local", name: "Local", presets: [], clone: "voice", ref_text_required: true }],
}));
vi.mock("../src/lib/followJob", () => ({ followJob: vi.fn() }));
vi.mock("../src/lib/cloudConsent", () => ({ askCloneTerms: async () => true }));
vi.mock("../src/lib/person", () => ({ PERSON_ONLY: {}, byPerson: () => true }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({
  i18n: { language: "en" },
  t: (key: string, params?: Record<string, string>) => [key, ...Object.values(params || {})].join(" "),
}) }));

type Module<P> = { default: ComponentType<P> };
type EditorProps = {
  voice: VoiceEntry; all: VoiceEntry[]; onClose: () => void; onChanged: (v: VoiceEntry) => void;
  onRenamed: (name: string) => void; onDeleted: () => void;
};
const { default: Editor } = await vi.importActual<Module<EditorProps>>("../src/components/voices/VoiceEditor.tsx");
const { default: Recorder } = await vi.importActual<Module<{
  clean: boolean; onRecorded: (name: string) => void; onClose: () => void;
}>>("../src/components/voices/VoiceRecorder.tsx");
const { default: Picker } = await vi.importActual<Module<{
  label: string; engine: string; value: string | null; onChange: (name: string | null) => void;
  block?: { voice: string | null; lang: string; ownRef: { file: string; text: string }; variants: null };
}>>("../src/components/speech/VoicePicker.tsx");

const initial: VoiceEntry = {
  name: "Anna", audio: "wav", original: true, size: 500, photo: null, transcript: "old",
  revision: "A".repeat(64), audio_revision: "b".repeat(64),
  card: {
    gender: "", age: "", lang: "", tags: [], source: "", consent: "", favorite: false, kind: "clone",
    transcript_auto: true, cleaned: false, variant_of: "", variant: "", license: "", rotate: false, lufs: -20,
  },
};
const next = { ...initial, revision: "c".repeat(64), transcript: "recognized" };
const conflict = () => Response.json({ error: "voice_source_changed" }, { status: 409 });
const job = vi.mocked(followJob);
const request = vi.fn();
const changed = vi.fn();
const close = vi.fn();
const renamed = vi.fn();
const recorded = vi.fn();
let clean: boolean;
let root: Root;
let container: HTMLElement;

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((success, fail) => { resolve = success; reject = fail; });
  return { promise, resolve, reject };
}

beforeEach(() => {
  vi.clearAllMocks();
  request.mockReset();
  job.mockReset();
  clean = true;
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    const path = new URL(url, "http://localhost").pathname;
    if (path === "/engine/capabilities") return Response.json({ selection: { voice_clean: clean ? "1" : "0" } });
    if (path === "/record/devices") return Response.json({ devices: ["virtual"] });
    if (path === "/record/level") return Response.json({ level: 0 });
    return request(path, init.method, init.body && JSON.parse(String(init.body)));
  });
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function edit(voice = initial) {
  await act(async () => root.render(createElement(Editor, {
    voice, all: [voice], onChanged: changed, onClose: close, onDeleted: vi.fn(), onRenamed: renamed,
  })));
}

function button(key: string) {
  return Array.from(document.body.querySelectorAll("button")).find(b => b.textContent === key)!;
}

const click = (key: string) => act(async () => button(key).click());
const area = () => container.querySelector("textarea")!;
const dialog = () => document.body.querySelector('[role="dialog"]');
const warning = () => dialog()?.querySelector('[role="alert"]')?.textContent;

function fill(selector: string, value: string) {
  const input = document.body.querySelector(selector)!;
  const proto = input instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
  act(() => {
    Object.getOwnPropertyDescriptor(proto, "value")!.set!.call(input, value);
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

async function recognize() {
  const task = deferred<unknown>();
  request.mockResolvedValueOnce(Response.json({ job_id: "asr" }));
  job.mockReturnValueOnce(task.promise);
  await click("voices.transcribe");
  expect(job).toHaveBeenCalledWith("asr", "voice_transcript");
  return task;
}

it.each(["typed", "", "   ", "old"])("keeps an edit during recognition (%j) through a listing update", async text => {
  await edit();
  const task = await recognize();
  fill("textarea", "intermediate");
  fill("textarea", text);
  await edit(next);
  await act(async () => task.resolve({ name: initial.name, transcript: "late" }));
  expect(area().value).toBe(text);
  expect(changed).not.toHaveBeenCalled();
  request.mockResolvedValueOnce(Response.json({ voice: { ...next, transcript: text.trim() || null, revision: "d".repeat(64) } }));
  await click("voices.save");
  expect(request.mock.calls).toEqual([
    ["/voices/transcribe", "POST", { name: "Anna", asr: "auto" }],
    ["/voices/transcript", "POST", { name: "Anna", text: text.trim(), expected_revision: next.revision }],
  ]);
  expect(area().value).toBe(text.trim());
});

it("takes the revision from the listing, never from the text-only job", async () => {
  await edit();
  fill("textarea", "mine");
  const task = await recognize();
  request.mockResolvedValueOnce(Response.json({ voices: [next], broken: [] }));
  await act(async () => task.resolve({ name: initial.name, transcript: next.transcript }));
  expect(area().value).toBe("mine");
  expect(changed).toHaveBeenCalledWith(next);
  request.mockResolvedValueOnce(conflict());
  await click("voices.save");
  expect(request).toHaveBeenLastCalledWith("/voices/transcript", "POST", {
    name: "Anna", text: "mine", expected_revision: next.revision,
  });
  expect(request).toHaveBeenCalledTimes(3);
  expect(warning()).toBe("voices.editConflict");
  expect(area().value).toBe("mine");
});

it.each(["handwritten", ""])("protects %j entered after clicking ASR even without a parent refresh", async text => {
  await edit();
  const task = await recognize();
  fill("textarea", text);
  request.mockResolvedValueOnce(Response.json({ voices: [next], broken: [] }));
  await act(async () => task.resolve({ name: initial.name, transcript: next.transcript }));
  expect(area().value).toBe(text);
  expect(button("voices.save").disabled).toBe(false);
  expect(changed.mock.calls).toEqual([[next]]);
  expect(request).toHaveBeenCalledTimes(2);
});

it("keeps the newer parent when the post-ASR read finishes late", async () => {
  await edit();
  const task = await recognize();
  const listing = deferred<Response>();
  request.mockReturnValueOnce(listing.promise);
  await act(async () => task.resolve({ name: initial.name, transcript: next.transcript }));
  await edit({ ...next, revision: "d".repeat(64), transcript: "later edit" });
  await act(async () => listing.resolve(Response.json({ voices: [next], broken: [] })));
  expect(area().value).toBe("later edit");
  expect(changed).not.toHaveBeenCalled();
});

it("does not clear a transcript that arrived after opening an empty card", async () => {
  await edit({ ...initial, transcript: null });
  await edit(next);
  expect(area().value).toBe("recognized");
  fill("#ve-tags", "warm");
  request.mockResolvedValueOnce(Response.json({ voice: { ...next, card: { ...next.card, tags: ["warm"] } } }));
  await click("voices.save");
  expect(request.mock.calls).toEqual([["/voices/card", "POST", { name: "Anna", card: { tags: ["warm"] }, expected_revision: next.revision }]]);
});

it.each([true, false])("chains card then transcript, versioned=%s", async versioned => {
  const voice = versioned ? initial : { ...initial, revision: undefined, audio_revision: undefined };
  const card = { ...voice, revision: versioned ? next.revision : undefined, card: { ...initial.card, source: "mic" } };
  const updated = { ...card, transcript: "manual", revision: versioned ? "d".repeat(64) : undefined };
  const reply = deferred<Response>();
  request.mockReturnValueOnce(reply.promise).mockResolvedValueOnce(Response.json({ voice: updated }));
  await edit(voice);
  fill("#ve-source", "mic");
  fill("textarea", "manual");
  const save = button("voices.save");
  await act(async () => { save.click(); save.click(); });
  expect(request).toHaveBeenCalledTimes(1);
  await act(async () => reply.resolve(Response.json({ voice: card })));
  expect(request.mock.calls).toEqual([
    ["/voices/card", "POST", { name: "Anna", card: { source: "mic" }, ...(versioned && { expected_revision: initial.revision }) }],
    ["/voices/transcript", "POST", { name: "Anna", text: "manual", ...(versioned && { expected_revision: next.revision }) }],
  ]);
  expect(changed).toHaveBeenCalledTimes(2);
  expect(changed).toHaveBeenLastCalledWith(updated);
  expect(button("voices.save").disabled).toBe(true);
});

it.each(["success", "conflict"])("preserves the newer draft on late save %s", async outcome => {
  const reply = deferred<Response>();
  request.mockReturnValueOnce(reply.promise);
  await edit();
  fill("textarea", "first");
  fill("#ve-name", "New");
  await click("voices.save");
  fill("textarea", "");
  await act(async () => reply.resolve(outcome === "conflict" ? conflict() : Response.json({ voice: { ...next, transcript: "first" } })));
  expect(area().value).toBe("");
  expect(renamed).not.toHaveBeenCalled();
  expect(request).toHaveBeenCalledTimes(1);
  expect(warning()).toBe(outcome === "conflict" ? "voices.editConflict" : undefined);
  expect(button("voices.save").disabled).toBe(false);
});

it("does not continue a superseded card save or publish over a newer parent", async () => {
  const reply = deferred<Response>();
  request.mockReturnValueOnce(reply.promise);
  await edit();
  fill("#ve-tags", "warm");
  fill("textarea", "manual");
  await click("voices.save");
  await edit(next);
  await act(async () => reply.resolve(Response.json({ voice: initial })));
  expect(request).toHaveBeenCalledTimes(1);
  expect(changed).not.toHaveBeenCalled();
  expect(area().value).toBe("manual");
});

it("reports a card conflict without retrying or sending the transcript", async () => {
  request.mockResolvedValueOnce(conflict());
  await edit();
  fill("#ve-tags", "warm");
  fill("textarea", "manual");
  await click("voices.save");
  expect(warning()).toBe("voices.editConflict");
  expect(area().value).toBe("manual");
  expect(request).toHaveBeenCalledTimes(1);
  expect(changed).not.toHaveBeenCalled();
});

it.each(["switch", "unmount", "close"])("ignores late results after %s", async action => {
  await edit();
  const task = await recognize();
  if (action === "switch") await edit({ ...initial, name: "Bob", transcript: "other" });
  if (action === "unmount") await act(async () => root.render(null));
  if (action === "close") await click("voices.close");
  await act(async () => task.resolve({ name: "Anna", transcript: "late" }));
  expect(request).toHaveBeenCalledTimes(1);
  expect(changed).not.toHaveBeenCalled();
  if (action === "switch") expect(area().value).toBe("other");
  if (action === "close") expect(close).toHaveBeenCalledTimes(1);
});

const take = { name: "Anna 2", job_id: "abc012345def", processing_problem: null, level_problem: null };
async function start() {
  fill('[role="dialog"] input', "Anna");
  request.mockResolvedValueOnce(Response.json({ ok: true, name: "Anna", session_id: "Anna-take-1" }));
  await click("voices.recordStart");
  expect(request).toHaveBeenCalledWith("/record/start", "POST", { name: "Anna", device: "virtual" });
}

async function record() {
  await act(async () => root.render(createElement(Recorder, { clean, onRecorded: recorded, onClose: close })));
  await start();
}

it.each([
  ["low volume", null], [null, "not queued"], ["low volume", "not queued"],
])("keeps a single saved take with warnings: %s, %s", async (level_problem, processing_problem) => {
  await record();
  const reply = deferred<Response>();
  request.mockReturnValueOnce(reply.promise);
  const stop = button("voices.recordStop");
  await act(async () => { stop.click(); stop.click(); });
  expect(request).toHaveBeenCalledTimes(2);
  expect(recorded).not.toHaveBeenCalled();
  await act(async () => reply.resolve(Response.json({ ...take, job_id: null, level_problem, processing_problem })));
  expect(recorded.mock.calls).toEqual([["Anna 2"]]);
  expect(dialog()?.textContent).toContain("voices.recordSaved Anna 2");
  if (level_problem) expect(warning()).toContain(level_problem);
  if (processing_problem) expect(warning()).toContain("voices.recordProcessingProblem " + processing_problem);
  expect(job).not.toHaveBeenCalled();
  expect(close).not.toHaveBeenCalled();
  expect(button("voices.recordStart")).toBeUndefined();
  await click("voices.close");
  expect(close).toHaveBeenCalledTimes(1);
  expect(request).toHaveBeenCalledTimes(2);
});

it("distinguishes a recording failure from a saved take", async () => {
  await record();
  request.mockResolvedValueOnce(Response.json({ error: "record_silent", detail: "silent" }, { status: 400 }));
  await click("voices.recordStop");
  expect(warning()).toBe("silent");
  expect(recorded).not.toHaveBeenCalled();
  expect(job).not.toHaveBeenCalled();
  expect(close).not.toHaveBeenCalled();
  expect(button("voices.recordStart").disabled).toBe(false);
});

it("closes once for an older successful stop response without optional fields", async () => {
  await record();
  request.mockResolvedValueOnce(Response.json({ name: take.name, job_id: null }));
  await click("voices.recordStop");
  expect(recorded.mock.calls).toEqual([[take.name]]);
  expect(close).toHaveBeenCalledTimes(1);
  expect(job).not.toHaveBeenCalled();
});

it.each(["success", "error"])("never closes twice or selects again on late processing %s", async result => {
  await record();
  const task = deferred<unknown>();
  job.mockReturnValueOnce(task.promise);
  request.mockResolvedValueOnce(Response.json(take));
  await click("voices.recordStop");
  expect(close).not.toHaveBeenCalled();
  await click("voices.close");
  await act(async () => root.render(null));
  await act(async () => {
    if (result === "success") task.resolve({});
    else task.reject(new Error("failed"));
  });
  expect(recorded.mock.calls).toEqual([[take.name]]);
  expect(close).toHaveBeenCalledTimes(1);
  expect(request).toHaveBeenCalledTimes(2);
  expect(job).toHaveBeenCalledTimes(1);
});

it("reports late processing failure alongside the level warning", async () => {
  await record();
  const task = deferred<unknown>();
  job.mockReturnValueOnce(task.promise);
  request.mockResolvedValueOnce(Response.json({ ...take, level_problem: "not levelled" }));
  await click("voices.recordStop");
  expect(recorded.mock.calls).toEqual([["Anna 2"]]);
  expect(warning()).toContain("not levelled");
  expect(job.mock.calls).toEqual([[take.job_id, "voice_clean"]]);
  await act(async () => task.reject(new Error("clean failed")));
  expect(warning()).toContain("clean failed");
  expect(warning()).toContain("not levelled");
  expect(close).not.toHaveBeenCalled();
  await click("voices.close");
  expect(close).toHaveBeenCalledTimes(1);
});

it("observes the job but never selects a voice after closing during stop", async () => {
  await record();
  const reply = deferred<Response>();
  request.mockReturnValueOnce(reply.promise);
  await click("voices.recordStop");
  act(() => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
  await act(async () => root.render(null));
  await act(async () => reply.resolve(Response.json(take)));
  expect(close).toHaveBeenCalledTimes(1);
  expect(recorded).not.toHaveBeenCalled();
  expect(job).toHaveBeenCalledTimes(1);
});

function Parent({ block }: { block: boolean }) {
  const [value, setValue] = useState<string | null>(null);
  return createElement(Picker, {
    value, label: "Voice", engine: "local",
    onChange: name => { recorded(name); setValue(name); },
    block: block ? { voice: value, lang: "en", ownRef: { file: "reference.wav", text: "own" }, variants: null } : undefined,
  });
}

it.each([
  { block: true, warn: true }, { block: false, warn: true },
  { block: true, warn: false }, { block: false, warn: false },
])("keeps picker selection separate from closing: block=$block warn=$warn", async ({ block, warn }) => {
  clean = !block;
  const reload = vi.fn();
  const remember = vi.spyOn(voices, "rememberVoice").mockImplementation(() => {});
  const library = { listing: { voices: [initial], broken: [] }, error: null, reload, patch: vi.fn() };
  vi.spyOn(voices, "useVoices").mockReturnValue(library);
  const render = () => act(async () => root.render(createElement(Parent, { block })));
  await render();
  act(() => container.querySelector<HTMLInputElement>('[role="combobox"]')!.click());
  const recordOption = Array.from(document.body.querySelectorAll<HTMLElement>('[role="option"]')).find(o => o.textContent === "speech.recordVoice")!;
  await act(async () => recordOption.click());
  expect(dialog()).not.toBeNull();
  expect(container.querySelector('[role="dialog"]')).toBeNull();
  await start();
  const task = deferred<unknown>();
  job.mockReturnValueOnce(task.promise);
  request.mockResolvedValueOnce(Response.json({ ...take, level_problem: warn ? "low volume" : null }));
  await click("voices.recordStop");
  expect(request).toHaveBeenLastCalledWith("/record/stop", "POST", { session_id: "Anna-take-1", clean, transcribe: true });
  expect(job.mock.calls).toEqual([[take.job_id, clean ? "voice_clean" : "voice_transcript"]]);
  expect(recorded.mock.calls).toEqual([[take.name]]);
  library.listing.voices.push({ ...initial, name: take.name });
  await render();
  expect(dialog()?.textContent).toContain("voices.recordSaved Anna 2");
  if (block) {
    expect(container.textContent).toContain("reference.wav");
    expect(container.textContent).toContain("speech.blockRefPriority");
  }
  await act(async () => task.resolve({}));
  if (warn) {
    expect(warning()).toContain("low volume");
    if (block) act(() => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
    else await click("voices.close");
  }
  expect(dialog()).toBeNull();
  expect(recorded.mock.calls).toEqual([[take.name]]);
  expect(remember.mock.calls).toEqual([[take.name]]);
  expect(reload).toHaveBeenCalledTimes(1);
  expect(request).toHaveBeenCalledTimes(2);
});

it.each(["en", "ru", "zh", "es", "pt", "fr"] as const)("defines recording and conflict messages in %s", lang => {
  const keys = { editConflict: [], recordSaved: ["{{name}}"], recordProcessingProblem: ["{{error}}"] };
  const strings = messages[lang].voices;
  expect(Object.keys(strings).sort()).toEqual(Object.keys(keys).sort());
  for (const key of Object.keys(keys) as (keyof typeof keys)[]) {
    expect(strings[key].trim()).not.toBe("");
    expect(Array.from(strings[key].matchAll(/{{[^}]+}}/g), m => m[0])).toEqual(keys[key]);
  }
});
