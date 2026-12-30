import { act, createElement, type ComponentType } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api, JobCancelledError, type VoiceEntry } from "../src/lib/api";
import { followJob } from "../src/lib/followJob";

const progress = vi.hoisted(() => vi.fn());
vi.mock("../src/store", () => ({ useStore: { getState: () => ({ setProgress: progress }) } }));
vi.mock("../src/lib/sfx", () => ({ playSfx: vi.fn() }));
vi.mock("../src/lib/i18n", () => ({ default: {
  t: (key: string, params?: Record<string, string>) => [key, ...Object.values(params || {})].join(" "),
}, DUB_LANGS: [] }));
vi.mock("../src/lib/mcpBridge", () => ({ VOICES_CHANGED: "voices", useChanged: vi.fn() }));
vi.mock("../src/lib/engines", () => ({ useEngines: () => null }));
vi.mock("../src/lib/followJob", () => ({ followJob: vi.fn() }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({
  i18n: { language: "en" },
  t: (key: string, params?: Record<string, string>) => [key, ...Object.values(params || {})].join(" "),
}) }));

type EditorProps = {
  voice: VoiceEntry; all: VoiceEntry[]; onClose: () => void; onChanged: (v: VoiceEntry) => void;
  onRenamed: (name: string) => void; onDeleted: () => void;
};
const { default: Editor } = await vi.importActual<{ default: ComponentType<EditorProps> }>("../src/components/voices/VoiceEditor.tsx");

const name = "声 & #?";
const voice: VoiceEntry = {
  name, audio: "wav", size: 42, original: true, photo: null, transcript: "whole",
  revision: "a".repeat(64), audio_revision: "b".repeat(64),
  card: {
    gender: "", age: "", lang: "RU", tags: [], source: "", consent: "", favorite: false, kind: "clone",
    transcript_auto: true, cleaned: true, variant_of: "", variant: "", license: "", rotate: false, lufs: -20,
  },
};
const clip = {
  start: 1.125, end: 5.625, duration: 4.5, max_pause: 0.2, snr_db: 20,
  clipping: 0, score: 8, text: "first piece", issues: ["noisy"],
};
const current = {
  name, source: "current", revision: "c".repeat(64), target_revision: voice.revision, audio_revision: voice.audio_revision,
  duration: 20, max_len: 12, candidates: [clip, { ...clip, start: 6, end: 10.5, text: "second piece", score: 10 }],
};
const original = {
  ...current, source: "original", revision: "d".repeat(64), audio_revision: "e".repeat(64),
  candidates: [{ ...clip, text: "original piece" }],
};
const applied = { ...voice, revision: "f".repeat(64), audio_revision: voice.audio_revision, transcript: "cut" };
const conflict = () => Response.json({ error: "voice_source_changed" }, { status: 409 });

const changed = vi.fn();
const close = vi.fn();
let container: HTMLElement;
let root: Root;
const calls: { path: string; body: unknown; signal?: AbortSignal | null }[] = [];
const ru = { language: "ru", models: [{ id: "nemotron", label: "N" }, { id: "gigaam-v4", label: "G" }], preferred: "gigaam-v4" };
const zh = { language: "zh", models: [{ id: "crisperwhisper-turbo", label: "W" }], preferred: "crisperwhisper-turbo" };
const receipt = { id: "nemotron", label: "Actual model", language: "ru" };
const transcription = { name, transcript: applied.transcript, revision: applied.revision, asr: receipt };
const options = vi.fn();
const listing = vi.fn();
const candidates = vi.fn();
const cancel = vi.fn();
const follow = vi.mocked(followJob);
const posts = () => calls.filter(c => c.body !== undefined);

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((success, fail) => { resolve = success; reject = fail; });
  return { promise, resolve, reject };
}

beforeEach(() => {
  vi.clearAllMocks();
  follow.mockReset();
  options.mockReset().mockResolvedValue(ru);
  listing.mockReset().mockResolvedValue({ voices: [applied] });
  candidates.mockReset().mockImplementation(() => Response.json(current));
  cancel.mockReset().mockResolvedValue({ id: "job", status: "cancelling" });
  calls.length = 0;
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
    const { pathname: path, search } = new URL(url, "http://localhost");
    if (path === "/engine/capabilities") return Response.json({ selection: { higgs_ref_secs: "12" } });
    calls.push({ path: path + search, signal: init?.signal, body: init?.body && JSON.parse(String(init.body)) });
    if (path === "/voices/asr-options") return Response.json(await options());
    if (path === "/voices/sample") return new Response(new ArrayBuffer(8));
    if (path === "/voices/ref-candidates") return candidates();
    if (path === "/voices/ref-apply") return conflict();
    if (path === "/voices") return Response.json(await listing());
    if (["/voices/transcribe", "/voices/ref-select", "/voices/clean", "/voices/denoise"].includes(path)) return Response.json({ job_id: "job" });
    if (path === "/jobs/job/cancel") return Response.json(await cancel());
    throw new Error(path);
  });
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(async () => {
  await act(async () => root.unmount());
  container.remove();
  vi.unstubAllGlobals();
});

async function render(entry = voice) {
  await act(async () => root.render(createElement(Editor, {
    voice: entry, all: [entry], onChanged: changed, onClose: close, onDeleted: vi.fn(), onRenamed: vi.fn(),
  })));
}

function button(key: string) {
  return Array.from(container.querySelectorAll("button")).find(b => b.textContent === key)!;
}
const click = (key: string) => act(async () => button(key).click());
const area = () => container.querySelector("textarea")!;
const alert = () => container.querySelector('[role="alert"]')?.textContent;
const source = () => container.querySelector<HTMLSelectElement>("#ve-piece-source")!;

const model = () => container.querySelector<HTMLSelectElement>("#ve-asr")!;
function choose(field: HTMLSelectElement, value: string) {
  act(() => {
    field.value = value;
    field.dispatchEvent(new Event("change", { bubbles: true }));
  });
}
function fill(selector: string, value: string) {
  const field = container.querySelector(selector)!;
  const proto = field instanceof HTMLTextAreaElement ? HTMLTextAreaElement.prototype : HTMLInputElement.prototype;
  act(() => {
    Object.getOwnPropertyDescriptor(proto, "value")!.set!.call(field, value);
    field.dispatchEvent(new Event("input", { bubbles: true }));
  });
}

it("aborts stale A-B-A options and never replaces a missing manual choice with preferred", async () => {
  const delayed = deferred<typeof ru>();
  options.mockReturnValueOnce(delayed.promise);
  await render();
  expect(calls[0].path).toBe("/voices/asr-options?name=" + encodeURIComponent(name));
  options.mockResolvedValueOnce(zh);
  await render({ ...voice, revision: "zh", card: { ...voice.card, lang: "zh-CN" } });
  expect(calls[0].signal?.aborted).toBe(true);
  expect(model().textContent).toContain("W");
  await render();
  expect(model().value).toBe("auto");
  choose(model(), "nemotron");
  await act(async () => delayed.resolve({ ...ru, models: [] }));
  expect(model().value).toBe("nemotron");
  options.mockResolvedValueOnce({ ...ru, models: [ru.models[1]] });
  await render({ ...voice, revision: "other" });
  expect(model().value).toBe("nemotron");
  expect(model().selectedOptions[0].disabled).toBe(true);
  expect(button("voices.transcribe").disabled).toBe(true);
  expect(button("voices.asrAnalyze").disabled).toBe(true);
  choose(model(), "auto");
  fill("#ve-lang", "zh");
  expect(button("voices.transcribe").disabled).toBe(true);
  expect(posts()).toHaveLength(0);
});

it.each(["voices.transcribe", "voices.asrAnalyze"])("rechecks a missing manual recognizer once after %s without retrying", async key => {
  await render();
  choose(model(), "nemotron");
  fill("textarea", "manual draft");
  const discovery = deferred<typeof ru>();
  options.mockReturnValueOnce(discovery.promise);
  follow.mockRejectedValueOnce(new Error("model uninstalled"));
  await click(key);
  expect(options).toHaveBeenCalledTimes(2);
  expect(button("voices.transcribe").disabled).toBe(true);
  expect(button("voices.asrAnalyze").disabled).toBe(true);
  await act(async () => discovery.resolve({ ...ru, models: [ru.models[1]] }));
  expect(model().value).toBe("nemotron");
  expect(model().selectedOptions[0].disabled).toBe(true);
  expect(button("voices.transcribe").disabled).toBe(true);
  expect(button("voices.asrAnalyze").disabled).toBe(true);
  expect(area().value).toBe("manual draft");
  expect(alert()).toContain("model uninstalled");
  expect(options).toHaveBeenCalledTimes(2);
  expect(follow).toHaveBeenCalledOnce();
  expect(posts()).toHaveLength(1);
  expect(changed).not.toHaveBeenCalled();
});

it("allows another manual attempt only after discovery confirms the model is still installed", async () => {
  await render();
  choose(model(), "nemotron");
  follow.mockRejectedValueOnce(new Error("decoding failed"));
  await click("voices.asrAnalyze");
  expect(options).toHaveBeenCalledTimes(2);
  expect(alert()).toContain("decoding failed");
  expect(model().value).toBe("nemotron");
  expect(button("voices.transcribe").disabled).toBe(false);
  expect(button("voices.asrAnalyze").disabled).toBe(false);
  expect(posts()).toHaveLength(1);
  follow.mockResolvedValueOnce({ ...current, asr: receipt });
  await click("voices.asrAnalyze");
  expect(posts().map(c => c.body)).toEqual(Array(2).fill({ name, source: "current", asr: "nemotron" }));
  expect(options).toHaveBeenCalledTimes(2);
  expect(alert()).toBeUndefined();
  expect(button("voices.usePiece")).toBeDefined();
});

it("ignores failure-triggered discovery that returns after an A-B-A switch", async () => {
  await render();
  choose(model(), "nemotron");
  const discovery = deferred<typeof ru>();
  options.mockReturnValueOnce(discovery.promise);
  follow.mockRejectedValueOnce(new Error("recognition failed"));
  await click("voices.transcribe");
  expect(options).toHaveBeenCalledTimes(2);
  const pending = calls.at(-1)?.signal;
  await render(replacement);
  await render();
  expect(pending?.aborted).toBe(true);
  await act(async () => discovery.resolve({ ...ru, models: [] }));
  expect(model().value).toBe("nemotron");
  expect(button("voices.transcribe").disabled).toBe(false);
  expect(button("voices.asrAnalyze").disabled).toBe(false);
  expect(alert()).toBeUndefined();
  expect(posts()).toHaveLength(1);
});

it("localizes an options language mismatch and permits a manual refresh without submitting", async () => {
  options.mockResolvedValueOnce(zh);
  await render();
  expect(alert()).toBe("voices.editConflict");
  expect(container.textContent).not.toContain("voice_source_changed");
  expect(button("voices.transcribe").disabled).toBe(true);
  expect(button("voices.asrAnalyze").disabled).toBe(true);
  expect(model().textContent).not.toContain("W");
  await click("voices.asrRefresh");
  expect(alert()).toBeUndefined();
  expect(button("voices.transcribe").disabled).toBe(false);
  expect(posts()).toHaveLength(0);
});

it("reloads the saved language on conflict, preserving a draft and an unavailable manual choice", async () => {
  await render();
  choose(model(), "nemotron");
  fill("textarea", "draft");
  const fresh = { ...voice, revision: "new language", card: { ...voice.card, lang: "zh-CN" } };
  options.mockResolvedValue(zh);
  await click("voices.asrRefresh");
  expect(alert()).toBe("voices.editConflict");
  listing.mockRejectedValueOnce(new Error("listing unavailable")).mockResolvedValueOnce({ voices: [fresh] });
  await click("voices.asrRefresh");
  expect(alert()).toContain("listing unavailable");
  await click("voices.asrRefresh");
  expect(changed.mock.calls).toEqual([[fresh]]);
  expect(alert()).toBeUndefined();
  expect(model().textContent).toContain("W");
  expect(model().value).toBe("nemotron");
  expect(model().selectedOptions[0].disabled).toBe(true);
  expect(button("voices.transcribe").disabled).toBe(true);
  expect(area().value).toBe("draft");
  expect(posts()).toHaveLength(0);
});

it("ignores a late language recovery listing across A-B-A", async () => {
  options.mockResolvedValueOnce(zh);
  await render();
  const delayed = deferred<unknown>();
  listing.mockReturnValueOnce(delayed.promise);
  await click("voices.asrRefresh");
  expect(listing).toHaveBeenCalledOnce();
  await render({ ...voice, revision: "other" });
  await render();
  choose(model(), "nemotron");
  await act(async () => delayed.resolve({ voices: [applied] }));
  expect(changed).not.toHaveBeenCalled();
  expect(model().value).toBe("nemotron");
  expect(area().value).toBe(voice.transcript);
});

it("does not start options discovery between card and transcript commits", async () => {
  const updated = { ...voice, revision: "card", card: { ...voice.card, lang: "zh" } };
  const saved = { ...updated, revision: "text", transcript: "draft" };
  const pending = deferred<{ voice: VoiceEntry }>();
  const card = vi.spyOn(api, "voiceSetCard").mockResolvedValue({ voice: updated });
  const transcript = vi.spyOn(api, "voiceSetTranscript").mockReturnValue(pending.promise);
  try {
    await render();
    fill("#ve-lang", "zh");
    fill("textarea", "draft");
    options.mockResolvedValue(zh);
    await click("voices.save");
    expect(transcript).toHaveBeenCalledWith(name, "draft", "card");
    expect(options).toHaveBeenCalledOnce();
    await act(async () => pending.resolve({ voice: saved }));
    expect(changed).toHaveBeenLastCalledWith(saved);
    expect(options).toHaveBeenCalledTimes(2);
    expect(model().textContent).toContain("W");
  } finally {
    card.mockRestore();
    transcript.mockRestore();
  }
});

it.each([
  ["analyze", "voices.piecesChanged"],
  ["voice_transcript", "voices.editConflict"],
  ["voice_clean", "voices.editConflict"],
] as const)("localizes %s conflicts before followJob writes the journal and keeps the recovery code", async (kind, message) => {
  const real = await vi.importActual<typeof import("../src/lib/followJob")>("../src/lib/followJob");
  let receive!: (event: { data: string }) => void;
  let disconnected!: () => void;
  vi.stubGlobal("EventSource", class {
    set onmessage(handler: typeof receive) { receive = handler; }
    set onerror(handler: typeof disconnected) { disconnected = handler; }
    close = vi.fn();
  });
  for (const transport of ["stream", "poll"]) {
    const watched = real.followJob("job", kind);
    if (transport === "stream") {
      receive({ data: JSON.stringify({ type: "error", kind, error: "voice_source_changed" }) });
    } else {
      vi.stubGlobal("fetch", async () => Response.json({ status: "error", kind, error: "voice_source_changed" }));
      disconnected();
    }
    await expect(watched).rejects.toMatchObject({ code: "voice_source_changed", message });
    expect(progress).toHaveBeenLastCalledWith("error", `bridge.jobFailed jobs.kind.${kind} ${message}`, null);
  }
});

it("distinguishes no installed models from an unknown language and sends only explicit auto", async () => {
  options.mockResolvedValueOnce({ language: "ru", models: [], preferred: null });
  await render();
  expect(container.textContent).toContain("voices.asrNone");
  expect(button("voices.transcribe").disabled).toBe(true);
  await render({ ...voice, revision: "unknown", card: { ...voice.card, lang: "" } });
  expect(container.textContent).toContain("voices.asrUnknown");
  follow.mockRejectedValueOnce(new Error("ambiguous language"));
  await click("voices.transcribe");
  expect(posts().map(c => c.body)).toEqual([{ name, asr: "auto" }]);
  expect(alert()).toContain("ambiguous language");
  expect(changed).not.toHaveBeenCalled();
});

it("reports the executed recognizer and preserves text edited while transcribing", async () => {
  await render();
  choose(model(), "nemotron");
  const pending = deferred<unknown>();
  follow.mockReturnValueOnce(pending.promise);
  await click("voices.transcribe");
  await click("voices.transcribe");
  expect(follow).toHaveBeenCalledWith("job", "voice_transcript");
  expect(posts().map(c => c.body)).toEqual([{ name, asr: "nemotron" }]);
  fill("textarea", "my correction");
  await act(async () => pending.resolve(transcription));
  expect(area().value).toBe("my correction");
  expect(container.textContent).toContain("voices.asrUsed Actual model ru");
  expect(changed).toHaveBeenCalledWith(applied);
});

it.each([true, false])("uses the listing for revisionless jobs (receipt: %s) and preserves drafts", async withReceipt => {
  await render();
  const watched = deferred<unknown>();
  follow.mockReturnValueOnce(watched.promise);
  await click("voices.transcribe");
  expect(posts().map(c => c.body)).toEqual([{ name, asr: "auto" }]);
  fill("textarea", "draft");
  await act(async () => watched.resolve({
    name, transcript: applied.transcript, ...(withReceipt ? { asr: receipt } : {}),
  }));
  expect(listing).toHaveBeenCalledOnce();
  expect(changed.mock.calls).toEqual([[applied]]);
  expect(area().value).toBe("draft");
  expect(container.textContent?.includes("voices.asrUsed Actual model ru")).toBe(withReceipt);
  expect(alert()).toBeUndefined();
});

it("updates the saved text for a revisionless receipt but ignores a later parent edit", async () => {
  await render();
  const result = { name, transcript: applied.transcript, asr: receipt };
  follow.mockResolvedValueOnce(result);
  await click("voices.transcribe");
  expect(area().value).toBe(applied.transcript);
  expect(container.textContent).toContain("voices.asrUsed Actual model ru");
  await render(applied);
  const refreshed = deferred<unknown>();
  listing.mockReturnValueOnce(refreshed.promise);
  follow.mockResolvedValueOnce(result);
  await click("voices.transcribe");
  await render({ ...applied, revision: "later", transcript: "newer" });
  await act(async () => refreshed.resolve({ voices: [applied] }));
  expect(area().value).toBe("newer");
  expect(changed).toHaveBeenCalledOnce();
  expect(container.textContent).not.toContain("voices.asrUsed");
});

it.each(["watch", "listing"])("retains the receipt when the library reloads during %s", async phase => {
  await render();
  const watched = deferred<unknown>();
  const refreshed = deferred<unknown>();
  follow.mockReturnValueOnce(watched.promise);
  listing.mockReturnValueOnce(refreshed.promise);
  await click("voices.transcribe");
  fill("textarea", "still editing");
  const complete = () => act(async () => watched.resolve(transcription));
  if (phase === "listing") {
    await complete();
    expect(listing).toHaveBeenCalledOnce();
  }
  await render(applied);
  expect(button("voices.transcribe").disabled).toBe(true);
  if (phase === "watch") await complete();
  await act(async () => refreshed.resolve({ voices: [applied] }));
  expect(container.textContent).toContain("voices.asrUsed Actual model ru");
  expect(area().value).toBe("still editing");
  expect(changed).not.toHaveBeenCalled();
  expect(button("voices.transcribe").disabled).toBe(false);
});

it.each(["different text", applied.transcript])("ignores an unrelated automatic refresh with %s", async transcript => {
  await render();
  const watched = deferred<unknown>();
  follow.mockReturnValueOnce(watched.promise);
  await click("voices.transcribe");
  fill("textarea", "draft");
  await render({ ...applied, transcript, revision: "new timings" });
  await act(async () => watched.resolve(transcription));
  expect(listing).not.toHaveBeenCalled();
  expect(container.textContent).not.toContain("voices.asrUsed");
  expect(changed).not.toHaveBeenCalled();
  expect(alert()).toBeUndefined();
  expect(area().value).toBe("draft");
  expect(button("voices.transcribe").disabled).toBe(false);
});

it("ignores another revision with identical text in the post-job listing", async () => {
  await render();
  follow.mockResolvedValueOnce(transcription);
  listing.mockResolvedValueOnce({ voices: [{ ...applied, revision: "changed words" }] });
  await click("voices.transcribe");
  expect(listing).toHaveBeenCalledOnce();
  expect(container.textContent).not.toContain("voices.asrUsed");
  expect(changed).not.toHaveBeenCalled();
  expect(alert()).toBeUndefined();
});

it("never attaches an old receipt after replacing and restoring the recording", async () => {
  await render();
  const watched = deferred<unknown>();
  follow.mockReturnValueOnce(watched.promise);
  await click("voices.transcribe");
  await render({ ...applied, audio_revision: "other" });
  await render(voice);
  await act(async () => watched.resolve(transcription));
  expect(listing).not.toHaveBeenCalled();
  expect(container.textContent).not.toContain("voices.asrUsed");
  expect(changed).not.toHaveBeenCalled();
});

it.each(["failed", "cancelling"])("waits for successful transcription even when cancellation is %s", async status => {
  await render();
  const watched = deferred<unknown>();
  follow.mockReturnValueOnce(watched.promise);
  if (status === "failed") cancel.mockRejectedValueOnce(new Error("too late"));
  await click("voices.transcribe");
  await click("voices.asrCancel");
  expect(button("voices.transcribe").disabled).toBe(true);
  expect(container.textContent).not.toContain("voices.asrCancelled");
  if (status === "failed") expect(alert()).toContain("too late");
  else expect(button("jobs.cancelling").disabled).toBe(true);
  await act(async () => watched.resolve(transcription));
  expect(container.textContent).toContain("voices.asrUsed Actual model ru");
  expect(changed).toHaveBeenCalledWith(applied);
  expect(alert()).toBeUndefined();
});

it("waits for terminal cancellation and ignores a late cancel response", async () => {
  await render();
  const watched = deferred<unknown>();
  const response = deferred<unknown>();
  cancel.mockReturnValueOnce(response.promise);
  follow.mockReturnValueOnce(watched.promise);
  await click("voices.transcribe");
  await click("voices.asrCancel");
  expect(button("voices.transcribe").disabled).toBe(true);
  expect(alert()).toBeUndefined();
  await act(async () => watched.reject(new JobCancelledError()));
  expect(alert()).toBe("voices.asrCancelled");
  expect(button("voices.transcribe").disabled).toBe(false);
  await act(async () => response.reject(new Error("late failure")));
  expect(alert()).toBe("voices.asrCancelled");
  expect(changed).not.toHaveBeenCalled();
});

it.each(["voices.cleanAgain", "voices.denoise"])("names the cleaning job on cancellation of %s", async key => {
  await render();
  follow.mockRejectedValueOnce(new JobCancelledError());
  await click(key);
  expect(follow).toHaveBeenCalledWith("job", "voice_clean");
  expect(alert()).toBe("jobs.cancelledKind jobs.kind.voice_clean");
});

it.each(["current","original"])("keeps server indices after ranking %s and does not retry a rejected apply", async actual => {
  await render();
  choose(source(), "auto");
  const result = { ...(actual === "original" ? original : current), candidates: current.candidates, asr: receipt };
  follow.mockResolvedValueOnce(result);
  await click("voices.asrAnalyze");
  expect(follow).toHaveBeenCalledWith("job","analyze");
  expect(container.textContent).toContain("voices.asrUsed Actual model ru");
  expect(container.querySelector("li")?.textContent).toContain("second piece");
  fill("textarea","draft");
  await click("voices.usePiece");
  expect(posts().map(c => [c.path,c.body])).toEqual([
    ["/voices/ref-select",{ name, source:"auto", asr:"auto" }],
    ["/voices/ref-apply",{ name, source:actual, expected_revision:result.revision, job_id:"job", index:1, start:6, end:10.5 }],
  ]);
  expect(area().value).toBe("draft");
  expect(alert()).toBe("voices.piecesChanged");
  expect(button("voices.usePiece")).toBeUndefined();
  expect(changed).not.toHaveBeenCalled();
});

const replacement = { ...voice, revision: "1".repeat(64), audio_revision: "2".repeat(64) };
const replacedPieces = { ...current, target_revision: replacement.revision, audio_revision: replacement.audio_revision, revision: "3".repeat(64) };

it.each(["voices.asrAnalyze", "voices.findPieces"])("rejects an unchanged original pinned to an unseen target during %s", async key => {
  await render();
  choose(source(), "original");
  fill("textarea", "manual draft");
  const found = { ...original, target_revision: replacement.revision };
  listing.mockResolvedValueOnce({ voices: [replacement] });
  follow.mockResolvedValue({ ...found, asr: receipt });
  candidates.mockImplementation(() => Response.json(found));
  await click(key);
  expect(changed.mock.calls).toEqual([[replacement]]);
  expect(area().value).toBe("manual draft");
  expect(alert()).toBe("voices.piecesChanged");
  expect(button("voices.usePiece")).toBeUndefined();
  expect(button("voices.pieceKeep")).toBeUndefined();
  expect(posts().some(c => c.path === "/voices/ref-apply")).toBe(false);
  expect(follow.mock.calls.length + candidates.mock.calls.length).toBe(1);
  await click(key);
  expect(button("voices.usePiece")).toBeDefined();
  expect(container.textContent).toContain("original piece");
  expect(listing).toHaveBeenCalledOnce();
});

it("refuses an Auto analysis with no identity for the target of an original clip", async () => {
  await render();
  choose(source(), "auto");
  follow.mockResolvedValueOnce({ ...original, target_revision: undefined, asr: receipt });
  listing.mockResolvedValueOnce({ voices: [voice] });
  await click("voices.asrAnalyze");
  expect(alert()).toBe("voices.piecesChanged");
  expect(button("voices.usePiece")).toBeUndefined();
  expect(follow).toHaveBeenCalledOnce();
});

it("checks the current audio independently of the target revision", async () => {
  await render();
  follow.mockResolvedValueOnce({ ...current, audio_revision: replacement.audio_revision, asr: receipt });
  listing.mockResolvedValueOnce({ voices: [replacement] });
  await click("voices.asrAnalyze");
  expect(alert()).toBe("voices.piecesChanged");
  expect(button("voices.usePiece")).toBeUndefined();
  expect(changed.mock.calls).toEqual([[replacement]]);
});

it.each([false, true])("ignores a late manual trim after a library refresh (return to A: %s)", async back => {
  vi.stubGlobal("AudioContext", class {
    async decodeAudioData() { return { duration: 20, getChannelData: () => new Float32Array(160) }; }
    async close() {}
  });
  const pending = deferred<{ voice: VoiceEntry }>();
  const trim = vi.spyOn(api, "voiceRefApply").mockReturnValueOnce(pending.promise);
  try {
    await render();
    await click("voices.trimOpen");
    await click("voices.trimApply");
    expect(trim).toHaveBeenCalledWith(name, 0, 12, { expected_voice_revision: voice.revision });
    await render(replacement);
    if (back) await render(voice);
    expect(button("voices.trimApply")).toBeUndefined();
    await click("voices.trimOpen");
    fill("textarea", "new edit");
    expect(button("voices.trimApply").disabled).toBe(false);
    await act(async () => pending.resolve({ voice: replacement }));
    expect(changed).not.toHaveBeenCalled();
    expect(area().value).toBe("new edit");
    expect(button("voices.trimApply").disabled).toBe(false);
    expect(container.querySelector("audio")?.src).toContain("rev=" + (back ? voice : replacement).audio_revision);
  } finally {
    trim.mockRestore();
  }
});

it.each(["voices.asrAnalyze", "voices.findPieces"])("refreshes a same-size replacement and requires a new %s", async key => {
  await render();
  fill("textarea", "manual draft");
  choose(model(), "nemotron");
  listing.mockResolvedValueOnce({ voices: [replacement] });
  follow.mockResolvedValue({ ...replacedPieces, asr: receipt });
  candidates.mockImplementation(() => Response.json(replacedPieces));
  await click(key);
  expect(listing).toHaveBeenCalledOnce();
  expect(changed.mock.calls).toEqual([[replacement]]);
  expect(model().value).toBe("nemotron");
  expect(area().value).toBe("manual draft");
  expect(alert()).toBe("voices.piecesChanged");
  expect(button("voices.usePiece")).toBeUndefined();
  expect(container.textContent).not.toContain("voices.asrUsed");
  expect(follow.mock.calls.length + candidates.mock.calls.length).toBe(1);
  await click(key);
  expect(button("voices.usePiece")).toBeDefined();
  expect(follow.mock.calls.length + candidates.mock.calls.length).toBe(2);
  expect(listing).toHaveBeenCalledOnce();
  expect(alert()).toBeUndefined();
});

it.each(["voices.asrAnalyze", "voices.findPieces"])("keeps the fresh replacement choice after a late %s across A-B-A", async key => {
  const analyze = key === "voices.asrAnalyze";
  const oldJob = deferred<unknown>();
  const oldResponse = deferred<Response>();
  const fresh = { ...replacedPieces, candidates: [{ ...clip, text: "fresh choice" }] };
  if (analyze) {
    follow.mockReturnValueOnce(oldJob.promise).mockResolvedValueOnce({ ...fresh, asr: receipt });
  } else {
    candidates.mockReturnValueOnce(oldResponse.promise).mockImplementationOnce(() => Response.json(fresh));
  }
  await render(replacement);
  await click(key);
  await render(voice);
  await render(replacement);
  fill("textarea", "replacement draft");
  await click(key);
  expect(container.textContent).toContain("fresh choice");
  await act(async () => {
    if (analyze) oldJob.resolve({ ...current, asr: { ...receipt, label: "obsolete model" } });
    else oldResponse.resolve(Response.json(current));
  });
  expect(listing).not.toHaveBeenCalled();
  expect(changed).not.toHaveBeenCalled();
  expect(alert()).toBeUndefined();
  expect(container.textContent).toContain("fresh choice");
  expect(container.textContent).not.toContain("obsolete model");
  expect(container.textContent?.includes("voices.asrUsed Actual model ru")).toBe(analyze);
  expect(area().value).toBe("replacement draft");
  await click("voices.usePiece");
  expect(posts().at(-1)?.body).toEqual({
    name, source: "current", expected_revision: fresh.revision, start: clip.start, end: clip.end,
    ...(analyze ? { job_id: "job", index: 0 } : {}),
  });
});

it.each(["job", "http"])("localizes the source conflict from %s and refreshes the saved entry", async transport => {
  await render();
  listing.mockResolvedValueOnce({ voices: [replacement] });
  if (transport === "job") {
    follow.mockRejectedValueOnce(new Error("voice_source_changed"));
    await click("voices.asrAnalyze");
  } else {
    candidates.mockReturnValueOnce(conflict());
    await click("voices.findPieces");
  }
  expect(changed.mock.calls).toEqual([[replacement]]);
  expect(alert()).toBe("voices.piecesChanged");
  follow.mockRejectedValueOnce(new Error("unrelated failure"));
  const discoveries = options.mock.calls.length;
  await click("voices.asrAnalyze");
  expect(alert()).toContain("unrelated failure");
  expect(options).toHaveBeenCalledTimes(discoveries);
  expect(listing).toHaveBeenCalledOnce();
});

it("keeps the conflict visible when refresh fails and localizes a queued transcription conflict", async () => {
  await render();
  listing.mockRejectedValueOnce(new Error("listing unavailable"));
  follow.mockRejectedValueOnce(new Error("voice_source_changed"));
  await click("voices.asrAnalyze");
  expect(alert()).toContain("voices.piecesChanged");
  expect(alert()).toContain("listing unavailable");
  expect(button("voices.usePiece")).toBeUndefined();
  follow.mockRejectedValueOnce(new Error("voice_source_changed"));
  await click("voices.transcribe");
  expect(alert()).toBe("voices.editConflict");
  expect(changed).not.toHaveBeenCalled();
});

it.each(["source", "voice", "cancel", "close"])("ignores a late listing after %s during stale search recovery", async action => {
  await render();
  const delayed = deferred<unknown>();
  listing.mockReturnValueOnce(delayed.promise);
  follow.mockResolvedValueOnce({ ...replacedPieces, asr: receipt });
  await click("voices.asrAnalyze");
  expect(listing).toHaveBeenCalledOnce();
  if (action === "source") {
    choose(source(), "original");
    choose(source(), "current");
  } else if (action === "voice") {
    await render({ ...voice, name: "other" });
    await render();
  } else if (action === "cancel") {
    await click("voices.asrCancel");
  } else {
    await click("voices.close");
  }
  await act(async () => delayed.resolve({ voices: [replacement] }));
  expect(changed).not.toHaveBeenCalled();
  expect(button("voices.usePiece")).toBeUndefined();
  expect(follow).toHaveBeenCalledOnce();
});

it.each(["accepted", "failed"])("fences clips before a late %s cancellation response", async outcome => {
  await render();
  const watched = deferred<unknown>();
  const response = deferred<unknown>();
  follow.mockReturnValueOnce(watched.promise);
  cancel.mockReturnValueOnce(response.promise);
  await click("voices.asrAnalyze");
  await click("voices.asrCancel");
  await act(async () => watched.resolve({ ...current, asr: receipt }));
  expect(container.textContent).toContain("voices.asrUsed Actual model ru");
  expect(button("voices.usePiece")).toBeUndefined();
  expect(button("voices.pieceKeep")).toBeUndefined();
  await act(async () => {
    if (outcome === "accepted") response.resolve({ status: "cancelling" });
    else response.reject(new Error("too late"));
  });
  expect(button("voices.usePiece")).toBeUndefined();
  expect(alert()).toBeUndefined();
  expect(posts().some(c => c.path === "/voices/ref-apply")).toBe(false);
  follow.mockResolvedValueOnce({ ...current, asr: receipt });
  await click("voices.asrAnalyze");
  expect(button("voices.usePiece")).toBeDefined();
});

it("discards late analysis after changing source, cancellation or closing, and keeps saved timings separate", async () => {
  await render();
  const old = deferred<unknown>();
  follow.mockReturnValueOnce(old.promise);
  choose(model(),"nemotron");
  await click("voices.asrAnalyze");
  expect(posts()[0].body).toEqual({ name, source:"current", asr:"nemotron" });
  choose(source(),"original");
  choose(source(),"current");
  await click("voices.findPieces");
  await act(async () => old.resolve({ ...current, asr:receipt }));
  expect(container.textContent).not.toContain("voices.asrUsed");
  await click("voices.usePiece");
  expect(posts().at(-1)?.body).toEqual({ name, source:"current", expected_revision:current.revision, start:6, end:10.5 });
  follow.mockRejectedValueOnce(new JobCancelledError());
  await click("voices.asrAnalyze");
  expect(alert()).toBe("voices.asrCancelled");
  expect(options).toHaveBeenCalledOnce();
  const cancelled = deferred<unknown>();
  follow.mockReturnValueOnce(cancelled.promise);
  await click("voices.asrAnalyze");
  await click("voices.asrCancel");
  expect(button("voices.asrAnalyze").disabled).toBe(true);
  expect(alert()).toBeUndefined();
  await act(async () => cancelled.resolve({ ...current, asr:receipt }));
  expect(container.textContent).toContain("voices.asrUsed Actual model ru");
  expect(button("voices.usePiece")).toBeUndefined();
  const late = deferred<unknown>();
  follow.mockReturnValueOnce(late.promise);
  await click("voices.asrAnalyze");
  await click("voices.close");
  await act(async () => late.reject(new Error("stale")));
  expect(alert()).toBeUndefined();
  expect(options).toHaveBeenCalledOnce();
  expect(changed).not.toHaveBeenCalled();
});

it("keeps the original payloads without defaults and never sends client words", async () => {
  await api.voiceTranscribe(name);
  await api.voiceTranscribe(name, "auto");
  await api.voiceRefSelect(name,"original");
  await api.voiceRefSelect(name, "original", "auto");
  await api.voiceRefCandidates(name);
  await expect(api.voiceRefApply(name,1,2)).rejects.toThrow();
  const opts = { source:"original" as const, expected_revision:"rev", keep_as:"B", job_id:"old", index:0, words:["bad"], text:"bad" };
  await expect(api.voiceRefApply(name,1,2,opts)).rejects.toThrow();
  expect(posts().map(c => c.body)).toEqual([
    { name }, { name, asr: "auto" },
    { name, source:"original" }, { name, source:"original", asr: "auto" },
    { name }, { name, start:1, end:2 },
    { name, start:1, end:2, source:"original", expected_revision:"rev", keep_as:"B", job_id:"old", index:0 }]);
});
