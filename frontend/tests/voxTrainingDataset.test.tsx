import { act } from "react";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import VoiceLibrary from "../src/components/voices/VoiceLibrary";
import { WINDOW_ID } from "../src/lib/api";
import type { ClipEdit } from "../src/lib/voxTraining";
import { mount } from "./support/mounted";

vi.hoisted(() => vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
  if (url === "/settings/ui-lang" && init.method === "PUT") return new Response();
  throw new Error(url);
}));
beforeAll(async () => {
  const { default: i18n } = await import("../src/lib/i18n");
  await i18n.changeLanguage("en");
});

function wav(name: string, sample = 100) {
  const header = new Uint8Array(44);
  const view = new DataView(header.buffer);
  for (const [offset, word] of [[0, "RIFF"], [8, "WAVEfmt "], [36, "data"]] as const) header.set(new TextEncoder().encode(word), offset);
  for (const [offset, value] of [[4, 32036], [16, 16], [24, 16000], [28, 32000], [40, 32000]]) view.setUint32(offset, value, true);
  for (const [offset, value] of [[20, 1], [22, 1], [32, 2], [34, 16]]) view.setUint16(offset, value, true);
  const pcm = Int16Array.from({ length: 16000 }, (_, i) => sample * Math.sin(i / 10));
  return new File([header, pcm], name + ".wav", { type: "audio/wav" });
}
const json = (body: unknown, status = 200) => Response.json(body, { status });
const clips: ClipEdit[] = ["one", "two"].map(clip_id => ({ clip_id, enabled: true, text: clip_id, split: "train" }));
function dataset(dataset_id = "A", revision = 1, rows = clips, consent = true) {
  return { dataset_id, revision, consent, train_count: rows.filter(c => c.enabled && c.split === "train").length,
    holdout_count: rows.filter(c => c.enabled && c.split === "holdout").length,
    clips: rows.map(c => ({ ...c, sample_rate: 16000, frames: 16000, patches: 7, warnings: ["edge"] })) };
}
const requests: { route: string; init: RequestInit }[] = [];
let sets: ReturnType<typeof dataset>[];
const answer = vi.fn<(route: string, init: RequestInit) => Promise<Response>>();
const play = vi.fn(async () => {});
const pause = vi.fn();
const revoke = vi.fn();
const audios: HTMLAudioElement[] = [];
beforeEach(() => {
  requests.length = audios.length = 0;
  sets = [dataset(), dataset("B")];
  answer.mockReset().mockImplementation(async route => {
    if (route === "/status") return json({ profiles: [], devices: [], datasets: sets });
    const set = sets.find(s => route === "/datasets/" + s.dataset_id);
    if (set) return json(set);
    throw new Error(route);
  });
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    const path = new URL(url, location.href).pathname;
    if (path === "/voices") return json({ voices: [], broken: [] });
    if (path === "/engine/capabilities") return json({ selection: {} });
    const route = url.split("/voices/voxcpm")[1];
    requests.push({ route, init });
    return answer(route, init);
  });
  vi.stubGlobal("Audio", class {
    src = "";
    play = play;
    pause = pause;
    removeAttribute(name: string) { if (name === "src") this.src = ""; }
    constructor() { audios.push(this as unknown as HTMLAudioElement); }
  });
  vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:private");
  vi.spyOn(URL, "revokeObjectURL").mockImplementation(revoke);
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.clearAllMocks();
  vi.unstubAllGlobals();
  for (const { route, init } of requests) {
    expect(route).toBeDefined();
    const headers = new Headers(init.headers);
    expect(headers.get("x-speech-window")).toBe(WINDOW_ID);
    expect(headers.has("origin")).toBe(false);
    expect(init.method).toBe(init.body ? "POST" : "GET");
  }
});

const click = async (node: HTMLElement) => act(async () => node.click());
const escape = async () => act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
const button = (name: string) => [...document.querySelectorAll("button")].find(b => b.textContent === name || b.ariaLabel === name || b.getAttribute("aria-label") === name)!;
const fields = () => [...document.querySelectorAll("textarea")];
const box = () => [...document.querySelectorAll<HTMLInputElement>('fieldset input[type="checkbox"]')].at(-1)!;
const select = (n: number, value: string) => act(async () => {
  const node = document.querySelectorAll<HTMLSelectElement>("fieldset select")[n];
  node.value = value;
  node.dispatchEvent(new Event("change", { bubbles: true }));
});
const write = (value: string) => act(async () => {
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(fields()[0], value);
  fields()[0].dispatchEvent(new Event("input", { bubbles: true }));
});
const posts = () => requests.filter(r => r.init.method === "POST");
async function enter() {
  const close = vi.fn();
  const view = await mount(<VoiceLibrary onClose={close} />);
  const trigger = button("Train a VoxCPM2 voice");
  trigger.focus();
  await click(trigger);
  return { ...view, trigger, close };
}
async function files(...items: File[]) {
  const input = document.querySelector<HTMLInputElement>('input[accept=".wav,.txt"]')!;
  const transfer = new DataTransfer();
  items.forEach(item => transfer.items.add(item));
  await act(async () => {
    input.files = transfer.files;
    input.dispatchEvent(new Event("change", { bubbles: true }));
  });
}

it("catalog", async () => {
  sets = [];
  answer.mockResolvedValueOnce(json({ error: "storage_io" }, 500));
  const { trigger, close } = await enter();
  expect(document.body.textContent).not.toContain("No saved datasets");
  await click(button("Retry"));
  expect(document.body.textContent).toContain("No saved datasets");
  expect(document.body.textContent).toContain("Training unavailable");
  await files(wav("first"));
  await escape();
  await escape();
  expect(document.querySelector('[role="alertdialog"]')).toBeTruthy();
  await escape();
  expect(close).not.toHaveBeenCalled();
  await click(trigger);
  expect(document.activeElement).toBe(trigger);
  expect(fields()).toHaveLength(1);
  await escape();
  await escape();
  await click(button("Discard edits"));
  expect(document.activeElement?.id).toBe("tab-library");
  expect(close).toHaveBeenCalledOnce();
  expect(posts()).toHaveLength(0);
});

it("mounts one dataset-row dictation control only for the focused editable row", async () => {
  const { container } = await enter();
  await click(button("A · version 1"));
  expect(container.querySelectorAll(".dictation-field button[aria-label]")).toHaveLength(0);
  const [first, second] = container.querySelectorAll<HTMLTextAreaElement>("li textarea");
  await act(async () => first.focus());
  expect(container.querySelectorAll(".dictation-field button[aria-label]")).toHaveLength(1);
  await act(async () => second.focus());
  expect(container.querySelectorAll(".dictation-field button[aria-label]")).toHaveLength(1);
  expect(container.querySelector(".dictation-field button[aria-label]")?.closest("li")).toBe(second.closest("li"));
});

it("multipart", async () => {
  sets = [];
  const { unmount } = await enter();
  const first = wav("private");
  await files(new File(["second"], "two.txt"), first, wav("two", 200), new File(["first"], "private.txt"), wav("skip"));
  await click([...document.querySelectorAll("button")].filter(b => b.textContent === "Exclude")[2]);
  await click(box());
  answer.mockResolvedValueOnce(json({ error: "invalid_wav", detail: "invalid_wav" }, 400));
  await click(button("Submit set"));
  expect(document.body.textContent).toContain("invalid_wav");
  expect(fields().map(f => f.value)).toEqual(["first", "second"]);
  const form = posts()[0].init.body as FormData;
  expect(new Headers(posts()[0].init.headers).has("content-type")).toBe(false);
  expect([...form.keys()]).toEqual(["manifest", "clip_1", "clip_2"]);
  expect(await (form.get("clip_1") as File).arrayBuffer()).toEqual(await first.arrayBuffer());
  expect((form.get("clip_1") as File).name).toBe("clip_1.wav");
  const manifest = JSON.parse(String(form.get("manifest")));
  expect(manifest).toEqual({ request_id: expect.any(String), consent: true,
    clips: ["first", "second"].map((text, i) => ({ clip_id: "clip_" + (i + 1), enabled: true, text, split: "train" })) });
  answer.mockRejectedValueOnce(new Error("offline"));
  await click(button("Submit set"));
  expect((posts()[1].init.body as FormData).get("manifest")).toBe(form.get("manifest"));
  await write("updated");
  expect(box().checked).toBe(false);
  await click(box());
  manifest.clips[0].text = "updated";
  sets = [dataset("A", 1, manifest.clips)];
  answer.mockResolvedValueOnce(json(sets[0]));
  await click(button("Submit set"));
  expect(JSON.parse(String((posts()[2].init.body as FormData).get("manifest"))).request_id).not.toBe(manifest.request_id);
  expect(posts().map(p => p.route)).toEqual(["/datasets", "/datasets", "/datasets"]);
  await unmount();
  await enter();
  await click(button("A · version 1"));
  expect(requests.at(-1)?.route).toBe("/datasets/A");
  expect(fields()[0].value).toBe("updated");
  expect(posts()).toHaveLength(3);
});

it("single", async () => {
  await enter();
  await files(wav("solo"));
  await write("one");
  await click(box());
  sets = [dataset("A", 1, [{ ...clips[0], clip_id: "clip_1" }])];
  answer.mockResolvedValueOnce(json(sets[0]));
  await click(button("Submit set"));
  expect(document.body.textContent).toContain("No independent validation");
  await select(0, "holdout");
  expect(button("Save version").disabled).toBe(true);
  expect(posts()).toHaveLength(1);
});

it("revision", async () => {
  await enter();
  await click(button("A · version 1"));
  await select(1, "two");
  await select(2, "holdout");
  expect(button("Save version").disabled).toBe(true);
  await select(1, "");
  await click(button("Move two up"));
  await click(button("Exclude"));
  expect(document.body.textContent).toContain("excluded: 1 (1 s)");
  await click(button("Include again"));
  await write("edited");
  expect(box().checked).toBe(false);
  await click(box());
  const rows: ClipEdit[] = [{ ...clips[1], text: "edited", split: "holdout" }, clips[0]];
  sets = [dataset("A", 2, rows)];
  answer.mockResolvedValueOnce(json(sets[0]));
  await click(button("Save version"));
  expect(posts()[0].route).toBe("/datasets/A");
  expect(JSON.parse(String(posts()[0].init.body))).toEqual({ request_id: expect.any(String), expected_revision: 1, consent: true, clips: rows });
  await click(box());
  sets = [dataset("A", 3, rows, false)];
  answer.mockResolvedValueOnce(json(sets[0]));
  await click(button("Save version"));
  expect(JSON.parse(String(posts()[1].init.body))).toMatchObject({ consent: false, expected_revision: 2 });
  answer.mockResolvedValueOnce(json(dataset("A", 2, rows)));
  await click(button("Previous version"));
  expect(requests.at(-1)?.route).toBe("/datasets/A?revision=2");
  expect(button("Save version").disabled).toBe(true);
});

it("duplicate", async () => {
  await enter();
  await click(button("A · version 1"));
  await select(2, "holdout");
  await click(box());
  answer.mockResolvedValueOnce(json({ error: "split_duplicate", detail: "split_duplicate" }, 400));
  await click(button("Save version"));
  expect(document.body.textContent).toContain("The same recording occurs in both groups");
  await write("bad\ttext");
  expect(button("Save version").disabled).toBe(true);
  expect(fields()[0].value).toBe("bad\ttext");
  await write("corrected");
  await click(box());
  answer.mockRejectedValueOnce(new Error("offline"));
  await click(button("Save version"));
  expect(posts()[1].init.body).not.toBe(posts()[0].init.body);
  sets = [dataset("A", 2, [{ ...clips[0], text: "corrected" }, { ...clips[1], split: "holdout" }])];
  answer.mockResolvedValueOnce(json(sets[0]));
  await click(button("Save version"));
  expect(posts()[2].init.body).toBe(posts()[1].init.body);
  expect(button("A · version 2")).toBeTruthy();
});

it("conflict", async () => {
  await enter();
  await click(button("A · version 1"));
  await write("local");
  answer.mockRejectedValueOnce(new Error("offline"));
  await click(button("Refresh"));
  expect(fields()[0].value).toBe("local");
  answer.mockResolvedValueOnce(json({ error: "revision_conflict", current_revision: 2 }, 409));
  await click(button("Save version"));
  expect(fields()[0].value).toBe("local");
  expect(button("Save version").disabled).toBe(true);
  expect(document.body.textContent).toContain("A · version 2");
  await click(button("Reload latest"));
  answer.mockResolvedValueOnce(json({ error: "not_found" }, 404));
  await click(button("Discard edits"));
  expect(fields()[0].value).toBe("local");
  expect(document.body.textContent).toContain("not_found");
  sets = [dataset("A", 2, clips, false)];
  await click(button("Reload latest"));
  await click(button("Discard edits"));
  expect(fields()[0].value).toBe("one");
  expect(box().checked).toBe(false);
  expect(posts()).toHaveLength(1);
});

it("media", async () => {
  const { unmount } = await enter();
  let finish!: (r: Response) => void;
  const delay = () => answer.mockImplementationOnce(() => new Promise(resolve => { finish = resolve; }));
  delay();
  await click(button("A · version 1"));
  await click(button("B · version 1"));
  await act(async () => finish(json(dataset())));
  const listen = () => click(button("Play one"));
  answer.mockResolvedValueOnce(json({ error: "not_found" }, 404));
  await listen();
  expect(requests.at(-1)?.route).toBe("/datasets/B/clips/one?revision=1");
  answer.mockResolvedValueOnce(new Response("wrong"));
  await listen();
  expect(play).not.toHaveBeenCalled();
  expect(URL.createObjectURL).not.toHaveBeenCalled();
  const audio = () => new Response(wav("sample"), { headers: { "Content-Type": "audio/wav" } });
  delay();
  await listen();
  await click(button("A · version 1"));
  answer.mockResolvedValueOnce(audio());
  await listen();
  await act(async () => finish(audio()));
  expect(play).toHaveBeenCalledOnce();
  const active = audios.at(-1)!;
  expect(active.src).toBe("blob:private");
  await click(button("B · version 1"));
  expect(active.src).toBe("");
  expect(revoke).toHaveBeenCalledOnce();
  answer.mockResolvedValueOnce(audio());
  await listen();
  pause.mockClear();
  await unmount();
  expect(pause).toHaveBeenCalledOnce();
  expect(revoke).toHaveBeenCalledTimes(2);
});
