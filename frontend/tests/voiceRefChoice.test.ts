import { act, createElement, type ComponentType } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { api, type VoiceEntry } from "../src/lib/api";
import messages from "../src/locales/additions/pr066.json";

vi.mock("../src/lib/i18n", () => ({ default: {}, DUB_LANGS: [] }));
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

const name = "A & B";
const voice: VoiceEntry = {
  name, audio: "wav", size: 42, original: true, photo: null, transcript: "whole",
  revision: "a".repeat(64), audio_revision: "b".repeat(64),
  card: {
    gender: "", age: "", lang: "", tags: [], source: "", consent: "", favorite: false, kind: "clone",
    transcript_auto: true, cleaned: true, variant_of: "", variant: "", license: "", rotate: false, lufs: -20,
  },
};
const clip = {
  start: 1.125, end: 5.625, duration: 4.5, max_pause: 0.2, snr_db: 20,
  clipping: 0, score: 8, text: "first piece", issues: ["noisy"],
};
const current = {
  name, source: "current", revision: "c".repeat(64), audio_revision: voice.audio_revision,
  duration: 20, max_len: 12, candidates: [clip, { ...clip, start: 6, end: 10.5, text: "second piece" }],
};
const original = {
  ...current, source: "original", revision: "d".repeat(64), audio_revision: "e".repeat(64),
  candidates: [{ ...clip, text: "original piece" }],
};
const applied = { ...voice, revision: "f".repeat(64), audio_revision: "1".repeat(64), transcript: "cut" };
const conflict = () => Response.json({ error: "voice_source_changed" }, { status: 409 });
const request = vi.fn();
const changed = vi.fn();
const close = vi.fn();
let container: HTMLElement;
let root: Root;

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((success, fail) => { resolve = success; reject = fail; });
  return { promise, resolve, reject };
}

const players: Player[] = [];
class Player {
  url: URL;
  currentTime = 0;
  ontimeupdate: (() => void) | null = null;
  onended: (() => void) | null = null;
  onerror: (() => void) | null = null;
  pending = deferred<void>();
  play = vi.fn(() => this.pending.promise);
  pause = vi.fn();
  constructor(src: string) {
    this.url = new URL(src, "http://localhost");
    players.push(this);
  }
}

beforeEach(() => {
  vi.clearAllMocks();
  request.mockReset();
  players.length = 0;
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("Audio", Player);
  vi.stubGlobal("AudioContext", class {
    async decodeAudioData() {
      return { duration: 20, getChannelData: () => new Float32Array(160) };
    }
    async close() {}
  });
  vi.stubGlobal("fetch", async (url: string, init?: RequestInit) => {
    const path = new URL(url, "http://localhost").pathname;
    if (path === "/engine/capabilities") return Response.json({ selection: { higgs_ref_secs: "12" } });
    if (path === "/voices/sample") return new Response(new ArrayBuffer(16));
    return request(path, init?.method, init?.body && JSON.parse(String(init.body)));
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

function choose(value: string) {
  act(() => {
    source().value = value;
    source().dispatchEvent(new Event("change", { bubbles: true }));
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

async function find(result: unknown = current) {
  request.mockResolvedValueOnce(Response.json(result));
  await click("voices.findPieces");
}

function play(index = 0) {
  act(() => container.querySelectorAll<HTMLButtonElement>('button[aria-label="voice.preview"]')[index].click());
  return players[players.length - 1];
}

function stopped(player: Player) {
  expect(player.pause).toHaveBeenCalledTimes(1);
  expect(player.ontimeupdate).toBeNull();
  expect(player.onended).toBeNull();
  expect(player.onerror).toBeNull();
}

it("drops old clips on revision change and rejects a delayed search even after switching back", async () => {
  await render();
  await find();
  const player = play();
  await render(applied);
  stopped(player);
  expect(container.textContent).not.toContain(clip.text);
  const delayed = deferred<Response>();
  request.mockReturnValueOnce(delayed.promise);
  await click("voices.findPieces");
  expect(button("voices.findPieces").disabled).toBe(true);
  await render(voice);
  await render(applied);
  expect(button("voices.findPieces").disabled).toBe(false);
  await find({ ...current, audio_revision: applied.audio_revision, candidates: [{ ...clip, text: "fresh choice" }] });
  await act(async () => delayed.resolve(Response.json(current)));
  expect(container.textContent).toContain("fresh choice");
  expect(container.textContent).not.toContain(clip.text);
  expect(play().url.searchParams.get("rev")).toBe(applied.audio_revision);
  expect(changed).not.toHaveBeenCalled();
});

it.each(["current", "auto", "original"])("previews only the resolved recording and its bounded clip for %s", async selection => {
  const found = selection === "current" ? current : original;
  await render(selection === "current" ? voice : { ...voice, transcript: null });
  choose(selection);
  await find(found);
  expect(request.mock.calls).toEqual([["/voices/ref-candidates", "POST", { name, source: selection }]]);
  expect(container.textContent).toContain("voices.originalAvailable");
  expect(container.textContent).toContain(found.source === "current" ? "voices.pieceResult voices.pieceCurrent 20.0" : "voices.pieceResult voices.pieceOriginal 20.0");
  expect(container.textContent).toContain(found.candidates[0].text);
  expect(container.textContent).toContain("voices.issue_noisy");
  expect(players).toHaveLength(0);
  const player = play();
  expect(player.url.pathname).toBe("/voices/sample");
  expect(Object.fromEntries(player.url.searchParams)).toEqual({
    name, rev: found.audio_revision, ...(selection !== "current" && { original: "1" }),
  });
  expect(player.play).toHaveBeenCalledTimes(1);
  expect(player.currentTime).toBe(clip.start);
  player.currentTime = clip.end - 0.01;
  player.ontimeupdate!();
  expect(player.pause).not.toHaveBeenCalled();
  player.currentTime = clip.end;
  act(() => player.ontimeupdate!());
  stopped(player);
});

it("preserves numeric sample URLs and encodes revision and name independently", () => {
  expect(api.voiceSampleUrl(name, false, 42)).toContain("?name=A%20%26%20B&rev=42");
  expect(api.voiceSampleUrl(name, true, "a+b&x")).toContain("?name=A%20%26%20B&original=1&rev=a%2Bb%26x");
});

it("detaches old listeners and ignores late ended and play rejection during fast changes", async () => {
  await render();
  await find();
  const first = play();
  const lateEnd = first.onended!;
  const second = play();
  stopped(first);
  expect(second.currentTime).toBe(6);
  await act(async () => {
    lateEnd();
    first.pending.reject(new Error("aborted"));
  });
  expect(alert()).toBeUndefined();
  expect(second.pause).not.toHaveBeenCalled();
  expect(container.querySelector('button[aria-label="voices.stop"]')).not.toBeNull();
  await click("voices.close");
  stopped(second);
  expect(close).toHaveBeenCalledTimes(1);
});

it.each(["source", "revision", "voice", "unmount", "search"])("stops playback and discards the set on %s", async action => {
  await render();
  await find();
  const player = play();
  if (action === "source") choose("original");
  if (action === "revision") await render({ ...voice, revision: applied.revision });
  if (action === "voice") await render({ ...voice, name: "C" });
  if (action === "unmount") await act(async () => root.render(null));
  if (action === "search") await find({ ...current, candidates: [] });
  stopped(player);
  expect(container.textContent).not.toContain(clip.text);
});

it.each(["success", "failure"])("does not replace a newer search with late %s", async outcome => {
  await render();
  const pending = deferred<Response>();
  request.mockReturnValueOnce(pending.promise);
  await click("voices.findPieces");
  choose("auto");
  await find(original);
  await act(async () => pending.resolve(outcome === "success" ? Response.json(current) : conflict()));
  expect(container.textContent).toContain("original piece");
  expect(container.textContent).not.toContain(clip.text);
  expect(alert()).toBeUndefined();
  expect(request).toHaveBeenCalledTimes(2);
});

it("applies the exact returned original window and uses the resulting voice revision", async () => {
  await render();
  choose("auto");
  await find(original);
  const player = play();
  request.mockResolvedValueOnce(Response.json({ voice: applied }));
  await click("voices.usePiece");
  stopped(player);
  expect(changed.mock.calls).toEqual([[applied]]);
  expect(area().value).toBe("cut");
  expect(container.querySelector("audio")?.src).toContain("rev=" + applied.audio_revision);
  expect(container.textContent).not.toContain("original piece");
  fill("textarea", "manual");
  request.mockResolvedValueOnce(Response.json({ voice: { ...applied, transcript: "manual" } }));
  await click("voices.save");
  expect(request.mock.calls).toEqual([
    ["/voices/ref-candidates", "POST", { name, source: "auto" }],
    ["/voices/ref-apply", "POST", { name, start: clip.start, end: clip.end, source: "original", expected_revision: original.revision }],
    ["/voices/transcript", "POST", { name, text: "manual", expected_revision: applied.revision }],
  ]);
});

it("keeps a separate named copy without patching the source or replacing its draft", async () => {
  await render();
  await find();
  fill("textarea", "my draft");
  fill("#ve-keep-as", "  ");
  expect(button("voices.pieceKeep").disabled).toBe(true);
  fill("#ve-keep-as", "  Copy  ");
  request.mockResolvedValueOnce(Response.json({ voice: { ...applied, name: "Copy 2" } }));
  await click("voices.pieceKeep");
  expect(request.mock.calls).toEqual([
    ["/voices/ref-candidates", "POST", { name, source: "current" }],
    ["/voices/ref-apply", "POST", { name, start: clip.start, end: clip.end, source: "current", expected_revision: current.revision, keep_as: "Copy" }],
  ]);
  expect(changed).not.toHaveBeenCalled();
  expect(container.textContent).toContain("voices.pieceSaved Copy 2");
  expect(container.textContent).toContain(clip.text);
  expect(area().value).toBe("my draft");
  expect(container.querySelector<HTMLInputElement>("#ve-name")!.value).toBe(name);
});

it.each(["voices.usePiece", "voices.pieceKeep"])("discards stale choices without retry after 409 on %s", async key => {
  await render();
  await find();
  fill("textarea", "");
  fill("#ve-keep-as", "Copy");
  request.mockResolvedValueOnce(conflict());
  await click(key);
  expect(alert()).toBe("voices.piecesChanged");
  expect(area().value).toBe("");
  expect(changed).not.toHaveBeenCalled();
  expect(button("voices.usePiece")).toBeUndefined();
  expect(button("voices.findPieces").disabled).toBe(false);
  expect(request).toHaveBeenCalledTimes(2);
});

it("does not commit a late apply over a newer listing", async () => {
  await render();
  await find();
  const pending = deferred<Response>();
  request.mockReturnValueOnce(pending.promise);
  await click("voices.usePiece");
  await render({ ...voice, revision: "2".repeat(64), transcript: "newer" });
  await act(async () => pending.resolve(Response.json({ voice: applied })));
  expect(area().value).toBe("newer");
  expect(changed).not.toHaveBeenCalled();
});

it("preserves text typed during apply and can preview the first clip again on the new revision", async () => {
  await render();
  await find();
  const first = play();
  const pending = deferred<Response>();
  request.mockReturnValueOnce(pending.promise);
  await click("voices.usePiece");
  fill("textarea", "manual correction");
  await act(async () => pending.resolve(Response.json({ voice: applied })));
  expect(area().value).toBe("manual correction");
  stopped(first);
  await find({ ...current, audio_revision: applied.audio_revision, revision: "2".repeat(64) });
  const second = play();
  expect(second.url.searchParams.get("rev")).toBe(applied.audio_revision);
  expect(second.play).toHaveBeenCalledTimes(1);
});

it("shows unavailable original, empty selection and missing source timings distinctly", async () => {
  await render({ ...voice, original: false });
  expect(source().querySelector<HTMLOptionElement>('[value="original"]')!.disabled).toBe(true);
  expect(container.textContent).toContain("voices.originalUnavailable");
  await find({ ...current, candidates: [] });
  expect(container.textContent).toContain("voices.noPieces");
  expect(button("voices.usePiece")).toBeUndefined();
  request.mockResolvedValueOnce(Response.json({ error: "no_candidates", detail: "missing words" }, { status: 409 }));
  await click("voices.findPieces");
  expect(alert()).toBe("voices.piecesTimings missing words");
  expect(container.textContent).not.toContain("voices.noPieces");
});

it("keeps a manual draft through real waveform trim and restore, without candidate constraints", async () => {
  await render();
  fill("textarea", "edited by hand");
  await click("voices.trimOpen");
  fill('input[type="range"]', "1.5");
  request.mockResolvedValueOnce(Response.json({ voice: applied }));
  await click("voices.trimApply");
  expect(request.mock.calls).toEqual([["/voices/ref-apply", "POST", {
    name, start: 1.5, end: 12, expected_voice_revision: voice.revision,
  }]]);
  expect(area().value).toBe("edited by hand");
  request.mockResolvedValueOnce(Response.json({ voice }));
  await click("voices.restore");
  expect(changed.mock.calls).toEqual([[applied], [voice]]);
  expect(area().value).toBe("edited by hand");
});

it.each(["revision", "audio_revision"])("explains why manual trim cannot open without %s", async key => {
  await render({ ...voice, [key]: undefined });
  await click("voices.trimOpen");
  expect(alert()).toBe("voices.editConflict");
  expect(button("voices.trimApply")).toBeUndefined();
  expect(request).not.toHaveBeenCalled();
});

it("does not let manual revision options replace the target or window", async () => {
  const options = { expected_voice_revision: applied.revision, name: "other", start: 0, end: 20 };
  request.mockResolvedValueOnce(Response.json({ voice: applied }));
  await api.voiceRefApply(name, 1, 5, options);
  expect(request.mock.calls).toEqual([["/voices/ref-apply", "POST", {
    name, start: 1, end: 5, expected_voice_revision: applied.revision,
  }]]);
});

it("drops a manual window on source or metadata change and requires a new choice after conflict", async () => {
  await render();
  fill("textarea", "my draft");
  await click("voices.trimOpen");
  fill('input[type="range"]', "1.5");
  choose("original");
  expect(button("voices.trimApply")).toBeUndefined();
  await click("voices.trimOpen");
  expect(source().value).toBe("current");
  fill('input[type="range"]', "2");
  await render({ ...voice, revision: "3".repeat(64) });
  expect(button("voices.trimApply")).toBeUndefined();
  expect(request).not.toHaveBeenCalled();
  await click("voices.trimOpen");
  fill('input[type="range"]', "3");
  request.mockResolvedValueOnce(conflict());
  await click("voices.trimApply");
  expect(alert()).toBe("voices.piecesChanged");
  expect(button("voices.trimApply")).toBeUndefined();
  expect(changed).not.toHaveBeenCalled();
  expect(request).toHaveBeenCalledTimes(1);
  await render(applied);
  await click("voices.trimOpen");
  fill('input[type="range"]', "4");
  request.mockResolvedValueOnce(Response.json({ voice }));
  await click("voices.trimApply");
  expect(request.mock.calls).toEqual([
    ["/voices/ref-apply", "POST", { name, start: 3, end: 12, expected_voice_revision: "3".repeat(64) }],
    ["/voices/ref-apply", "POST", { name, start: 4, end: 12, expected_voice_revision: applied.revision }],
  ]);
  expect(changed.mock.calls).toEqual([[voice]]);
  expect(area().value).toBe("my draft");
});

it("ignores a late manual trim even after returning to the same revision", async () => {
  await render();
  await click("voices.trimOpen");
  const pending = deferred<Response>();
  request.mockReturnValueOnce(pending.promise);
  await click("voices.trimApply");
  await render(applied);
  await render(voice);
  await click("voices.trimOpen");
  fill('input[type="range"]', "2.5");
  await act(async () => pending.resolve(Response.json({ voice: applied })));
  expect(changed).not.toHaveBeenCalled();
  expect(container.querySelector<HTMLInputElement>('input[type="range"]')?.value).toBe("2.5");
  expect(button("voices.trimApply").disabled).toBe(false);
});

it.each(["en", "ru", "zh", "es", "pt", "fr"] as const)("supplies localized reference messages in %s", lang => {
  const labels = messages[lang].voices;
  expect(Object.keys(labels)).toEqual(Object.keys(messages.en.voices));
  for (const key of Object.keys(labels) as (keyof typeof labels)[]) {
    expect(labels[key].trim()).not.toBe("");
    const placeholders = (s: string) => Array.from(s.matchAll(/{{[^}]+}}/g), m => m[0]).sort();
    expect(placeholders(labels[key])).toEqual(placeholders(messages.en.voices[key]));
  }
});
