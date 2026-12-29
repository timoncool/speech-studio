import { act } from "react";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import VoxTrainingClips from "../src/components/voices/VoxTrainingClips";
import { checkVoxClips, newVoxClip, type VoxTrainingBatch } from "../src/lib/voxTrainingClips";
import type {} from "../src/locales/additions/voxclips";
import { mount } from "./support/mounted";

// FieldDictation imports i18n through the API before beforeAll runs.
const languageRequest = vi.hoisted(() => {
  const fetch = vi.fn(async (url: string, init?: RequestInit) => {
    if (url !== "/settings/ui-lang" || init?.method !== "PUT") {
      throw new Error(`Unexpected request: ${init?.method} ${url}`);
    }
    return new Response();
  });
  vi.stubGlobal("fetch", fetch);
  return fetch;
});
const request = vi.fn(async (url: string) => {
  throw new Error(`Unexpected editor request: ${url}`);
});
const microphone = vi.fn();
const urls = new Map<string, Blob>();
const players: TestAudio[] = [];

class TestAudio {
  src = "";
  duration = NaN;
  onloadedmetadata: (() => void) | null = null;
  onended: (() => void) | null = null;
  onerror: (() => void) | null = null;
  play = vi.fn(async () => {});
  pause = vi.fn();
  constructor() { players.push(this); }
}

beforeAll(async () => {
  try {
    const { default: i18n } = await import("../src/lib/i18n");
    await i18n.changeLanguage("en");
    expect(languageRequest.mock.calls.map(([url, init]) => [url, init?.method])).toEqual([
      ["/settings/ui-lang", "PUT"],
      ["/settings/ui-lang", "PUT"],
    ]);
  } finally {
    vi.unstubAllGlobals();
  }
});

beforeEach(() => {
  vi.stubGlobal("fetch", request.mockClear());
  vi.stubGlobal("Audio", TestAudio);
  vi.stubGlobal("navigator", { mediaDevices: { getUserMedia: microphone.mockClear() } });
  urls.clear();
  players.length = 0;
  let count = 0;
  vi.spyOn(URL, "createObjectURL").mockImplementation(blob => {
    const url = `blob:test-${++count}`;
    urls.set(url, blob as Blob);
    return url;
  });
  vi.spyOn(URL, "revokeObjectURL").mockImplementation(url => { urls.delete(url); });
});

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  expect(request).not.toHaveBeenCalled();
  expect(microphone).not.toHaveBeenCalled();
});

const wav = (stem: string) => new File(["RIFF", new Uint8Array(4), "WAVEfmt ", new Uint8Array(32)], stem + ".wav", { type: "audio/wav" });
const txt = (stem: string, value: string) => new File([value], stem + ".txt", { type: "text/plain" });
const click = async (control: HTMLElement) => act(async () => { control.click(); });
const write = async (field: HTMLTextAreaElement, value: string) => act(async () => {
  Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(field, value);
  field.dispatchEvent(new Event("input", { bubbles: true }));
});

async function editor() {
  const onSubmit = vi.fn<(batch: VoxTrainingBatch) => Promise<void>>().mockResolvedValue(undefined);
  const onDirtyChange = vi.fn();
  const render = (disabled: boolean) => <VoxTrainingClips {...{ disabled, onSubmit, onDirtyChange }} />;
  const view = await mount(render(false));
  const host = view.container;
  const input = host.querySelector<HTMLInputElement>('input[type="file"]')!;
  const select = async (...files: File[]) => act(async () => {
    const transfer = new DataTransfer();
    for (const file of files) transfer.items.add(file);
    input.files = transfer.files;
    input.dispatchEvent(new Event("change", { bubbles: true }));
    expect(input.value).toBe("");
  });
  const drop = async (...files: File[]) => act(async () => {
    const dataTransfer = new DataTransfer();
    for (const file of files) dataTransfer.items.add(file);
    const event = new Event("drop", { bubbles: true, cancelable: true });
    Object.defineProperty(event, "dataTransfer", { value: dataTransfer });
    input.parentElement!.dispatchEvent(event);
  });
  const button = (name: string, scope: Element = host) => [...scope.querySelectorAll("button")].find(
    item => item.textContent === name || item.getAttribute("aria-label") === name,
  )!;
  const rows = () => [...host.querySelectorAll("li")];
  const fields = () => [...host.querySelectorAll("textarea")];
  const boxes = () => host.querySelectorAll<HTMLInputElement>('input[type="checkbox"]');
  const consent = () => boxes()[1];
  const submit = () => button("Submit set");
  return { ...view, host, select, drop, button, rows, fields, boxes, consent, submit, onSubmit, onDirtyChange, render };
}

it.each(["один\tдва", "one\ntwo", "one\rtwo", "один\0два", "", " \r\n\t ", "\u0085"])(
  "blocks invalid transcript %j even with consent", text => {
    const row = { ...newVoxClip(wav("clip")), audio: "checked" as const };
    for (const clip of [{ ...row, original: text }, { ...row, original: "valid", edit: text }]) {
      const result = checkVoxClips([clip], true);
      expect(result.reason).toBe("incomplete");
      expect(result.batch).toBeNull();
    }
  },
);

it.each(["one\ttwo", "один\nдва", "one\0two"])("keeps invalid TXT %j editable until corrected and confirmed", async original => {
  const { select, rows, fields, consent, button, submit, onSubmit } = await editor();
  await select(wav("clip"), txt("clip", original));
  expect(fields()[0].value).toBe(original);
  expect(rows()[0].textContent).toContain("Remove line breaks");
  expect(consent().disabled).toBe(true);
  await click(button("Exclude"));
  await click(button("Include again"));
  await write(fields()[0], "one two");
  await click(consent());
  await write(fields()[0], "one\ttwo");
  expect(consent().checked).toBe(false);
  expect(submit().disabled).toBe(true);
  await click(button("Restore original text"));
  expect(fields()[0].value).toBe(original);
  await click(submit());
  await write(fields()[0], "\t Привет,  world! \n");
  await click(submit());
  expect(onSubmit).not.toHaveBeenCalled();
  await click(consent());
  await click(submit());
  expect(onSubmit).toHaveBeenCalledOnce();
  expect(onSubmit.mock.calls[0][0].pairs[0].text).toBe("Привет,  world!");
});

it("matches", async () => {
  const { host, select, drop, fields, consent, submit, onSubmit, onDirtyChange, button } = await editor();
  expect(host.textContent).toContain("No files selected");
  expect(submit().disabled).toBe(true);
  const first = wav("Моя речь.1");
  const second = wav("two");
  await select(txt("TWO", "second"), first, second, txt("Моя речь.1", "\uFEFFпервая"));
  expect(fields().map(field => field.value)).toEqual(["первая", "second"]);
  expect(consent().checked).toBe(false);
  expect(host.textContent).toContain("Confirm your rights");
  await click(submit());
  expect(onSubmit).not.toHaveBeenCalled();
  await click(consent());
  await select();
  expect(consent().checked).toBe(true);
  await drop(wav("third"));
  expect(consent().checked).toBe(false);
  await click(button("Exclude", host.querySelectorAll("li")[2]));
  expect(host.textContent).toContain("Excluded: 1");
  await click(consent());
  await click(submit());
  const [batch] = onSubmit.mock.calls[0];
  expect(batch).toEqual({ consent: true, pairs: [
    { id: expect.any(String), file: first, text: "первая" },
    { id: expect.any(String), file: second, text: "second" },
  ] });
  expect(batch.pairs[0].file).toBe(first);
  expect(batch.pairs[1].file).toBe(second);
  expect(fields()).toHaveLength(0);
  expect(host.textContent).toContain("Training has not started");
  expect(onDirtyChange.mock.calls).toEqual([[false], [true], [false]]);
});

it("duplicates", async () => {
  const { select, drop, fields, rows, button, boxes, consent, submit, onSubmit } = await editor();
  const first = wav("same");
  const second = wav("same");
  await select(first);
  await write(fields()[0], "one");
  await drop(second, txt("same", "uncertain"));
  expect(rows()[2].textContent).toContain("Several files");
  await click(button("Show newest first"));
  await click(boxes()[0]);
  expect(fields()).toHaveLength(1);
  await write(fields()[0], "two");
  expect(submit().disabled).toBe(true);
  await click(button("Exclude", rows()[0]));
  await click(boxes()[0]);
  expect(fields().map(field => field.value)).toEqual(["two", "one"]);
  await click(consent());
  await click(submit());
  const { pairs } = onSubmit.mock.calls[0][0];
  expect(pairs.map(pair => pair.text)).toEqual(["one", "two"]);
  expect(pairs[0].file).toBe(first);
  expect(pairs[1].file).toBe(second);
  expect(pairs[0].id).not.toBe(pairs[1].id);
});

it("late text", async () => {
  const { select, fields, consent, button, submit, onSubmit } = await editor();
  const sidecar = txt("late", "original");
  const bytes = await sidecar.arrayBuffer();
  let finish!: (value: ArrayBuffer) => void;
  vi.spyOn(sidecar, "arrayBuffer").mockReturnValue(new Promise(resolve => { finish = resolve; }));
  await select(sidecar);
  expect(button("Exclude")).toBeDefined();
  await select(wav("late"));
  await write(fields()[0], "manual");
  expect(submit().disabled).toBe(true);
  await act(async () => finish(bytes));
  expect(fields()[0].value).toBe("manual");
  await click(consent());
  await click(button("Restore original text"));
  expect(fields()[0].value).toBe("original");
  expect(consent().checked).toBe(false);
  await click(consent());
  await write(fields()[0], "   ");
  expect(consent().checked).toBe(false);
  await click(submit());
  expect(onSubmit).not.toHaveBeenCalled();
});

it("conflicting texts", async () => {
  const { select, rows, fields, button, consent, submit, onSubmit } = await editor();
  const source = wav("take");
  await select(txt("take", "one"), source, txt("TAKE", "two"));
  expect(rows()).toHaveLength(3);
  expect(fields()[0].value).toBe("");
  await write(fields()[0], "manual");
  await click(button("Exclude", rows()[0]));
  expect(rows()[2].textContent).toContain("Several files");
  await click(submit());
  expect(onSubmit).not.toHaveBeenCalled();
  await click(button("Exclude", rows()[2]));
  await click(consent());
  await click(submit());
  const { pairs } = onSubmit.mock.calls[0][0];
  expect(pairs).toHaveLength(1);
  expect(pairs[0].file).toBe(source);
  expect(pairs[0].text).toBe("manual");
});

it("pagination", async () => {
  const { host, select, button, fields, boxes, submit, consent, onSubmit } = await editor();
  const ready = Array.from({ length: 8 }, (_, index) => [wav(String(index)), txt(String(index), String(index))]).flat();
  await select(...ready, wav("last"));
  expect(host.textContent).toContain("Page 1 of 2");
  expect(host.textContent).not.toContain("last.wav");
  expect(host.textContent).toContain("Incomplete rows: 1");
  expect(submit().disabled).toBe(true);
  await click(button("Next"));
  expect(fields()[0].getAttribute("aria-label")).toContain("last.wav");
  await click(button("Previous"));
  await click(boxes()[0]);
  expect(fields()).toHaveLength(1);
  await write(fields()[0], "last");
  await click(consent());
  await click(submit());
  expect(onSubmit.mock.calls[0][0].pairs.map(pair => pair.text)).toEqual(["0", "1", "2", "3", "4", "5", "6", "7", "last"]);
});

it("invalid files", async () => {
  const { host, drop, rows, fields, button, submit, consent, onSubmit } = await editor();
  await drop(new File(["not audio but long enough"], "bad.wav"), new File(["other"], "bad.mp3"),
    txt("extra", "orphan"), wav("fix"), new File([new Uint8Array([0xff])], "fix.txt"));
  expect(rows().map(row => row.textContent)).toEqual([
    expect.stringContaining("Cannot read this WAV"), expect.stringContaining("Unsupported file"),
    expect.stringContaining("same name"), expect.stringContaining("Cannot read the UTF-8"),
  ]);
  await click(submit());
  expect(onSubmit).not.toHaveBeenCalled();
  for (const row of rows()) await click(button("Exclude", row));
  expect(host.textContent).toContain("All rows are excluded");
  expect(submit().disabled).toBe(true);
  await click(button("Include again", rows()[3]));
  await write(fields()[0], "repaired");
  await click(consent());
  await click(button("Exclude", rows()[3]));
  await click(button("Include again", rows()[3]));
  expect(fields()[0].value).toBe("repaired");
  expect(consent().checked).toBe(false);
  await click(consent());
  await click(submit());
  expect(onSubmit.mock.calls[0][0].pairs.map(pair => pair.text)).toEqual(["repaired"]);
});

it("preview", async () => {
  const { host, select, button, unmount } = await editor();
  const first = wav("a");
  const second = wav("b");
  await select(first, second);
  expect(host.textContent).toContain("Duration unknown");
  expect(players.every(audio => !audio.play.mock.calls.length)).toBe(true);
  await act(async () => {
    players.forEach((audio, i) => {
      audio.duration = i + 1.25;
      audio.onloadedmetadata!();
    });
  });
  expect(host.textContent).toContain("3.5 s");
  expect(urls.size).toBe(0);
  await click(button("Play a.wav"));
  const a = players.at(-1)!;
  expect(a.play).toHaveBeenCalledOnce();
  expect(urls.get(a.src)).toBe(first);
  await click(button("Play b.wav"));
  const b = players.at(-1)!;
  expect(a.pause).toHaveBeenCalledOnce();
  expect(urls.has(a.src)).toBe(false);
  expect(urls.get(b.src)).toBe(second);
  expect(b.play).toHaveBeenCalledOnce();
  await unmount();
  expect(b.pause).toHaveBeenCalledOnce();
  expect(urls.size).toBe(0);
});

it("retry", async () => {
  const { host, select, drop, button, fields, consent, submit, onSubmit, render, rerender } = await editor();
  const source = wav("voice");
  await rerender(render(true));
  await drop(source);
  expect(fields()).toHaveLength(0);
  await rerender(render(false));
  await select(source, txt("voice", "original"));
  await write(fields()[0], "corrected");
  await click(consent());
  let reject!: (reason: Error) => void;
  onSubmit.mockImplementationOnce(() => new Promise((_, fail) => { reject = fail; }));
  await act(async () => {
    submit().click();
    submit().click();
    submit().dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
  });
  expect(host.querySelector("fieldset")!.disabled).toBe(true);
  await click(submit());
  await drop(wav("extra"));
  await select(wav("other"));
  await write(fields()[0], "blocked");
  expect(onSubmit).toHaveBeenCalledOnce();
  await act(async () => reject(new Error("C:\\private\\secret.wav")));
  expect(host.querySelector('[role="alert"]')!.textContent).toContain("Could not submit");
  expect(host.textContent).not.toContain("secret");
  expect(fields().map(field => field.value)).toEqual(["corrected"]);
  expect(button("Restore original text")).toBeDefined();
  await click(submit());
  expect(onSubmit).toHaveBeenCalledTimes(2);
  expect(onSubmit.mock.calls[1]).toEqual(onSubmit.mock.calls[0]);
  expect(onSubmit.mock.calls[1][0].pairs[0].file).toBe(source);
  expect(onSubmit.mock.calls[1][0].pairs[0].text).toBe("corrected");
});

it("discard", async () => {
  const { select, button, fields, onDirtyChange } = await editor();
  const source = wav("again");
  await select(source);
  await write(fields()[0], "edit");
  await click(button("Play again.wav"));
  const audio = players.at(-1)!;
  await click(button("Clear list"));
  expect(fields()[0].value).toBe("edit");
  await click(button("Discard all files and edits"));
  expect(audio.pause).toHaveBeenCalledOnce();
  expect(urls.size).toBe(0);
  expect(onDirtyChange).toHaveBeenLastCalledWith(false);
  await select(source);
  expect(fields()[0].value).toBe("");
});

it("unmount read", async () => {
  const { select, unmount, onDirtyChange, onSubmit } = await editor();
  const file = txt("wait", "late");
  let resolve!: (bytes: ArrayBuffer) => void;
  const read = vi.spyOn(file, "arrayBuffer").mockReturnValue(new Promise(done => { resolve = done; }));
  await select(wav("wait"), file);
  expect(read).toHaveBeenCalledOnce();
  await unmount();
  await act(async () => resolve(new ArrayBuffer(0)));
  expect(onDirtyChange.mock.calls).toEqual([[false], [true]]);
  expect(onSubmit).not.toHaveBeenCalled();
  expect(urls.size).toBe(0);
});

it("unmount submit", async () => {
  const { select, consent, submit, unmount, onDirtyChange, onSubmit } = await editor();
  let resolve!: () => void;
  onSubmit.mockImplementationOnce(() => new Promise(done => { resolve = done; }));
  await select(wav("wait"), txt("wait", "line"));
  await click(consent());
  await click(submit());
  await unmount();
  await act(async () => resolve());
  expect(onSubmit).toHaveBeenCalledOnce();
  expect(onDirtyChange.mock.calls).toEqual([[false], [true]]);
});
