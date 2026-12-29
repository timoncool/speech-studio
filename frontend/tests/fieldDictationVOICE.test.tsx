import { act } from "react";
import { afterEach, expect, it, onTestFinished, vi } from "vitest";
import VoiceDesigner from "../src/components/voices/VoiceDesigner";
import VoiceEditor from "../src/components/voices/VoiceEditor";
import VoiceTransfer from "../src/components/voices/VoiceTransfer";
import VoxTrainingClips from "../src/components/voices/VoxTrainingClips";
import { api, type VoiceEntry } from "../src/lib/api";
import * as person from "../src/lib/person";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key } }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({
  t: (key: string, args?: { name?: string }) => key === "voxclips.text" ? key + " " + args?.name : key,
  i18n: { language: "en" },
}) }));

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const reply = (body: unknown) => new Response(JSON.stringify(body), { headers: { "Content-Type": "application/json" } });
const click = (button: HTMLButtonElement) => act(async () => button.click());

function recorder() {
  // happy-dom reports insertText support but does not perform the WebView2 edit.
  const previous = Object.getOwnPropertyDescriptor(document, "execCommand");
  const insert = vi.fn((command: string, _show: boolean, phrase: string) => {
    const field = document.activeElement;
    if (command !== "insertText" || !(field instanceof HTMLTextAreaElement)) return false;
    field.setRangeText(phrase, field.selectionStart, field.selectionEnd, "end");
    field.dispatchEvent(new Event("input", { bubbles: true }));
    return true;
  });
  Object.defineProperty(document, "execCommand", { configurable: true, value: insert });
  onTestFinished(() => {
    if (previous) Object.defineProperty(document, "execCommand", previous);
    else Reflect.deleteProperty(document, "execCommand");
  });
  const calls: string[] = [];
  const network = vi.fn(async (url: string, init: RequestInit) => {
    if (!url.endsWith("/record/dictation")) throw new Error(url);
    const { op } = JSON.parse(String(init.body));
    calls.push(op);
    switch (op) {
      case "start": return reply({ session: "voice" });
      case "finish": return reply({ text: "новое", final: true });
      case "cancel": return reply({ ok: true });
      default: throw new Error(op);
    }
  });
  vi.stubGlobal("fetch", network);
  vi.spyOn(person, "byPerson").mockReturnValue(true);
  return { network, calls, insert };
}

it("discards a late description after focus moves to the sample and edits only the selected words", async () => {
  const { network, calls, insert } = recorder();
  const { container } = await mount(<VoiceDesigner onClose={vi.fn()} onKept={vi.fn()} />);
  const [description, sample] = container.querySelectorAll("textarea");
  const microphones = container.querySelectorAll<HTMLButtonElement>('button[aria-label="fieldDictation.start"]');
  expect(microphones).toHaveLength(2);
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(sample, "A\n\u{1f600}cat!");
    sample.dispatchEvent(new Event("input", { bubbles: true }));
    description.focus();
  });
  await click(microphones[0]);
  let resolve!: (response: Response) => void;
  network.mockReturnValueOnce(new Promise(done => { resolve = done; }));
  await click(microphones[0]);
  await act(async () => {
    sample.focus();
    sample.setSelectionRange(4, 7);
  });
  await click(microphones[1]);
  await act(async () => resolve(reply({ text: "late", final: true })));
  expect(description.value).toBe("");
  expect(sample.value).toBe("A\n\u{1f600}cat!");
  await click(microphones[1]);
  expect(sample.value).toBe("A\n\u{1f600}новое!");
  expect(insert).toHaveBeenCalledTimes(1);
  expect(document.activeElement).toBe(sample);
  await click(microphones[0]);
  await click(microphones[0]);
  expect(description.value).toBe("новое");
  expect(calls).toEqual(["start", "cancel", "start", "finish", "start", "finish"]);
  expect(network).toHaveBeenCalledTimes(7);
});

it("edits the comparison draft without generating audio or changing the protected transfer sample", async () => {
  const { calls, network } = recorder();
  const source = { name: "speaker", card: { lang: "en" } } as VoiceEntry;
  const { container } = await mount(<VoiceTransfer source={source} onClose={vi.fn()} onKept={vi.fn()} />);
  const sample = container.querySelector("textarea")!;
  const original = sample.value;
  await click(Array.from(container.querySelectorAll("button")).find(button => button.textContent === "clipCompare.add")!);
  const draft = container.querySelector<HTMLTextAreaElement>("section textarea")!;
  draft.focus();
  const mic = container.querySelector<HTMLButtonElement>('section button[aria-label="fieldDictation.start"]')!;
  expect(mic).toBeTruthy();
  await click(mic);
  await click(mic);
  expect(draft.value).toBe("новое");
  expect(sample.value).toBe(original);
  expect(sample.hasAttribute("data-mcp-secret")).toBe(true);
  expect(container.querySelectorAll('button[aria-label="fieldDictation.start"]')).toHaveLength(2);
  expect(calls).toEqual(["start", "finish"]);
  expect(network).toHaveBeenCalledTimes(2);
});

it("keeps transfer text redacted, requires a human and enforces the sample limit", async () => {
  const { calls, network } = recorder();
  const source = { name: "speaker", card: { lang: "en" } } as VoiceEntry;
  const { container } = await mount(<VoiceTransfer source={source} onClose={vi.fn()} onKept={vi.fn()} />);
  const sample = container.querySelector("textarea")!;
  const mic = container.querySelector<HTMLButtonElement>('button[aria-label="fieldDictation.start"]')!;
  expect(mic.hasAttribute("data-person-only")).toBe(true);
  sample.focus();
  sample.select();
  vi.mocked(person.byPerson).mockRestore();
  await click(mic);
  expect(network).not.toHaveBeenCalled();
  vi.spyOn(person, "byPerson").mockReturnValue(true);
  await click(mic);
  await click(mic);
  expect(sample.value).toBe("новое");
  expect(container.textContent).toContain("voices.draftWindow");
  expect(sample.maxLength).toBe(240);
  await click(mic);
  network.mockResolvedValueOnce(reply({ text: "x".repeat(241), final: true }));
  await click(mic);
  expect(container.textContent).toContain("fieldDictation.limit");
  expect(sample.value).toBe("новое");
  expect(sample.hasAttribute("data-mcp-secret")).toBe(true);
  expect(calls).toEqual(["start", "finish", "start"]);
  expect(network).toHaveBeenCalledTimes(4);
});

it.each(["last.wav", "secretary.wav", "token.wav"])("dictates into the labelled training transcript for %s", async name => {
  const { calls } = recorder();
  const submit = vi.fn();
  const { container } = await mount(<VoxTrainingClips onSubmit={submit} />);
  const picker = container.querySelector<HTMLInputElement>('input[type="file"]')!;
  Object.defineProperty(picker, "files", { configurable: true, value: [new File([], name)] });
  await act(async () => { picker.dispatchEvent(new Event("change", { bubbles: true })); });
  const input = container.querySelector("textarea")!;
  input.focus();
  const mic = container.querySelector<HTMLButtonElement>('button[aria-label="fieldDictation.start"]')!;
  await click(mic);
  await click(mic);
  expect(input.value).toBe("новое");
  expect(input.getAttribute("aria-label")).toContain(name);
  expect(container.textContent).toContain("voxclips.restore");
  expect(calls).toEqual(["start", "finish"]);
  expect(submit).not.toHaveBeenCalled();
});

it.each(["pairing", "read"])("cancels pending training dictation on TXT %s under a local draft", async stage => {
  const { network, calls, insert } = recorder();
  const { container } = await mount(<VoxTrainingClips onSubmit={vi.fn()} />);
  const picker = container.querySelector<HTMLInputElement>('input[type="file"]')!;
  const select = (files: File[]) => act(async () => {
    Object.defineProperty(picker, "files", { configurable: true, value: files });
    picker.dispatchEvent(new Event("change", { bubbles: true }));
  });
  const wav = new File([], "clip.wav");
  const txt = new File(["original"], "clip.txt");
  let finishRead!: (bytes: ArrayBuffer) => void;
  const read = vi.spyOn(txt, "arrayBuffer").mockReturnValue(new Promise(resolve => { finishRead = resolve; }));
  await select(stage === "pairing" ? [wav] : [wav, txt]);
  const input = container.querySelector("textarea")!;
  await act(async () => {
    input.focus();
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(input, "local draft");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  const mic = container.querySelector<HTMLButtonElement>('button[aria-label="fieldDictation.start"]')!;
  await click(mic);
  let finishRecognition!: (response: Response) => void;
  network.mockReturnValueOnce(new Promise(resolve => { finishRecognition = resolve; }));
  await click(mic);
  expect(mic.disabled).toBe(true);
  expect(calls).toEqual(["start"]);
  if (stage === "pairing") {
    await select([txt]);
    expect(calls).toEqual(["start", "cancel"]);
  }
  expect(read).toHaveBeenCalledOnce();
  await act(async () => finishRead(new TextEncoder().encode("original").buffer));
  expect(calls).toEqual(["start", "cancel"]);
  await act(async () => finishRecognition(reply({ text: "late", final: true })));
  expect(container.querySelector("textarea")).toBe(input);
  expect(input.value).toBe("local draft");
  expect(insert).not.toHaveBeenCalled();
  await click(Array.from(container.querySelectorAll("button")).find(button => button.textContent === "voxclips.restore")!);
  expect(input.value).toBe("original");
});

it("still blocks credential labels outside the training filename", async () => {
  const { network } = recorder();
  const { container } = await mount(<VoxTrainingClips onSubmit={vi.fn()} />);
  const picker = container.querySelector<HTMLInputElement>('input[type="file"]')!;
  Object.defineProperty(picker, "files", { configurable: true, value: [new File([], "token.wav")] });
  await act(async () => { picker.dispatchEvent(new Event("change", { bubbles: true })); });
  const input = container.querySelector("textarea")!;
  input.setAttribute("aria-label", "API key token.wav");
  await click(container.querySelector<HTMLButtonElement>('button[aria-label="fieldDictation.start"]')!);
  expect(network).not.toHaveBeenCalled();
});

it.each([["old", "updated"], [null, ""]] as const)(
  "cancels a pending finish when an unversioned saved transcript changes from %s to %s under a draft", async (before, after) => {
    const { network, calls, insert } = recorder();
    vi.spyOn(api, "capabilities").mockResolvedValue({ selection: {} } as Awaited<ReturnType<typeof api.capabilities>>);
    const changed = vi.fn();
    const editor = (transcript: string | null) => {
      const voice: VoiceEntry = {
        name: "speaker", audio: "wav", size: 100, transcript, photo: null, original: false,
        card: { gender: "", age: "", lang: "", tags: [], source: "", consent: "", favorite: false, kind: "clone",
          transcript_auto: false, cleaned: false, variant_of: "", variant: "", license: "", rotate: false, lufs: -16 },
      };
      return <VoiceEditor voice={voice} all={[voice]} onChanged={changed} onClose={vi.fn()} onRenamed={vi.fn()} onDeleted={vi.fn()} />;
    };
    const view = await mount(editor(before));
    const input = view.container.querySelector<HTMLTextAreaElement>("#ve-text")!;
    await act(async () => {
      input.focus();
      Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(input, "local draft");
      input.dispatchEvent(new Event("input", { bubbles: true }));
    });
    const mic = view.container.querySelector<HTMLButtonElement>('button[aria-label="fieldDictation.start"]')!;
    await click(mic);
    let resolve!: (response: Response) => void;
    network.mockReturnValueOnce(new Promise(done => { resolve = done; }));
    await click(mic);
    expect(mic.disabled).toBe(true);
    await view.rerender(editor(after));
    expect(calls).toEqual(["start", "cancel"]);
    await act(async () => resolve(reply({ text: "late", final: true })));
    expect(view.container.querySelector("#ve-text")).toBe(input);
    expect(input.value).toBe("local draft");
    expect(insert).not.toHaveBeenCalled();
    expect(changed).not.toHaveBeenCalled();
  });
