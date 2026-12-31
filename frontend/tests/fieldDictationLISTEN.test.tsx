import { act } from "react";
import { afterEach, expect, it, onTestFinished, vi } from "vitest";
import { mount } from "./support/mounted";
import Transcript from "../src/components/listening/Transcript";
import ReferenceCheck from "../src/components/listening/ReferenceCheck";
import ListenSettings from "../src/components/listening/ListenSettings";
import { FishBatchTool } from "../src/components/setup/AudioTools";
import * as audioTools from "../src/lib/audioTools";
import { api, type Capabilities } from "../src/lib/api";
import { VAD_DEFAULTS, type ListenProject } from "../src/lib/listen";
import * as person from "../src/lib/person";

vi.mock("../src/lib/i18n", () => ({ default: { t: (key: string) => key } }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "ru" } }) }));

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function microphone(container: HTMLElement, phrase = "слово") {
  vi.spyOn(person, "byPerson").mockReturnValue(true);
  // Happy DOM reports insertText support without implementing execCommand.
  const original = Object.getOwnPropertyDescriptor(document, "execCommand");
  Object.defineProperty(document, "execCommand", {
    configurable: true,
    value: (command: string, _showUI: boolean, phrase: string) => {
      const input = document.activeElement;
      if (command !== "insertText" || !(input instanceof HTMLTextAreaElement)) return false;
      input.setRangeText(phrase, input.selectionStart, input.selectionEnd, "end");
      input.dispatchEvent(new Event("input", { bubbles: true }));
      return true;
    },
  });
  onTestFinished(() => {
    if (original) Object.defineProperty(document, "execCommand", original);
    else Reflect.deleteProperty(document, "execCommand");
  });
  let finish!: () => void;
  const calls: string[] = [];
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    const { op } = JSON.parse(String(init.body));
    calls.push(op);
    if (!url.endsWith("/record/dictation")) throw new Error(url);
    if (op === "start") return Response.json({ session: "local" });
    if (op === "cancel") return Response.json({ ok: true });
    if (op !== "finish") throw new Error(op);
    await new Promise<void>(resolve => { finish = resolve; });
    return Response.json({ final: true, text: phrase });
  });
  const toggle = async () => {
    const button = container.querySelector<HTMLButtonElement>("button[data-person-only]")!;
    expect(button.type).toBe("button");
    await act(async () => button.click());
  };
  return { calls, toggle, deliver: () => act(async () => finish()), dictate: async () => {
    await toggle();
    await toggle();
    expect(calls).toEqual(["start", "finish"]);
  } };
}

it("inserts a Fish phrase without generating audio until explicit Start", async () => {
  vi.spyOn(api, "voices").mockResolvedValue({ voices: [], broken: [] });
  const batch = vi.spyOn(audioTools, "fishBatch").mockResolvedValue(undefined);
  const capabilities: Capabilities = {
    device: "cuda", tts_quant: "Q8_0", asr_model: "parakeet", asr_label: "Parakeet",
    ffmpeg: true, languages: ["ru"], voice_modes: [], selection: {},
  };
  const { container } = await mount(<FishBatchTool installed cudaBuild="cuda12" capabilities={capabilities} loadError={null} />);
  await act(async () => container.querySelector("button")!.click());
  const start = Array.from(container.querySelectorAll("button")).find(b => b.textContent === "settings.fishBatch.start")!;
  const input = container.querySelector("textarea")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(input, "до  после");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  input.focus();
  input.setSelectionRange(3, 3);
  expect(start.disabled).toBe(false);
  const mic = microphone(container);
  await mic.dictate();
  await mic.deliver();
  expect(input.value).toBe("до слово после");
  expect(batch).not.toHaveBeenCalled();
  await act(async () => start.click());
  expect(batch).toHaveBeenCalledTimes(1);
  expect(batch.mock.calls[0][0]).toEqual([{ text: "до слово после" }]);
});

it("cancels a pending Fish phrase on switching rows", async () => {
  vi.spyOn(api, "voices").mockResolvedValue({ voices: [], broken: [] });
  const { container } = await mount(<FishBatchTool installed cudaBuild="cuda12" capabilities={null} loadError={null} />);
  await act(async () => container.querySelector("button")!.click());
  const add = Array.from(container.querySelectorAll("button")).find(b => b.textContent === "settings.fishBatch.add")!;
  await act(async () => add.click());
  const [first, second] = container.querySelectorAll("textarea");
  first.focus();
  const mic = microphone(container);
  await mic.dictate();
  await act(async () => second.focus());
  await mic.deliver();
  expect(mic.calls).toEqual(["start", "finish", "cancel"]);
  expect([first.value, second.value]).toEqual(["", ""]);
  expect(document.activeElement).toBe(second);
});

it("keeps the reference local until explicit comparison", async () => {
  const save = vi.fn();
  const { container } = await mount(<ReferenceCheck pid="p" reference={"A\n\u{1f600} cat"} onReference={save} onAlign={vi.fn()} onClose={vi.fn()} />);
  const input = container.querySelector("textarea")!;
  input.focus();
  input.setSelectionRange(5, 8);
  const mic = microphone(container);
  await mic.dictate();
  await mic.deliver();
  expect(input.value).toBe("A\n\u{1f600} слово");
  expect(save).not.toHaveBeenCalled();
  expect(mic.calls).toEqual(["start", "finish"]);
});

async function editLine() {
  const onText = vi.fn();
  const split = vi.fn();
  const line = { id: "l", speaker: "a", start: 0, end: 1, text: "cat", words: [], hidden: false, approx: false, flag: null, evidence: null };
  const { container } = await mount(<Transcript lines={[line, { ...line, id: "next" }]} speakers={{ a: "A" }} tokens={[]} hiddenSpeakers={new Set()}
    time={0} playing={false} selection={{ anchor: 0, focus: 0 }} matches={[]} currentMatch={-1} activeIndex={-1}
    onSelection={vi.fn()} onSeek={vi.fn()} onPlayLine={vi.fn()} onSpeaker={vi.fn()} onText={onText}
    onHide={vi.fn()} onMerge={vi.fn()} onToggleCut={vi.fn()} onSplit={split} newSpeakerLabel="new" />);
  await act(async () => { container.querySelector("p")!.dispatchEvent(new MouseEvent("dblclick", { bubbles: true })); });
  const input = container.querySelector("textarea")!;
  return { container, input, onText, split };
}

it("lets the editor window handle search while editing a line", async () => {
  const { input } = await editLine();
  const search = vi.fn();
  window.addEventListener("keydown", search);
  try {
    const event = new KeyboardEvent("keydown", { key: "f", ctrlKey: true, bubbles: true });
    input.dispatchEvent(event);
    expect(search).toHaveBeenCalledWith(event);
  } finally {
    window.removeEventListener("keydown", search);
  }
});

it.each(["empty", "cancel", "focused-empty", "focused-unchanged"])("commits manual edits on leaving the row after keyboard dictation: %s", async outcome => {
  const { container, input, onText } = await editLine();
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(input, "manual");
    input.dispatchEvent(new Event("input", { bubbles: true }));
  });
  input.select();
  const mic = microphone(container, outcome === "focused-unchanged" ? "manual" : "");
  await act(async () => container.querySelector<HTMLButtonElement>("button[data-person-only]")!.focus());
  if (outcome === "cancel") {
    await mic.toggle();
    expect(container.querySelector('button[aria-label="idea15.cancel"]')).toBeNull();
    await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
    expect(mic.calls).toEqual(["start", "cancel"]);
  } else {
    await mic.dictate();
    if (outcome.startsWith("focused-")) {
      expect(container.querySelector('button[aria-label="idea15.finishing"]')?.matches(":disabled")).toBe(true);
      expect(document.activeElement).toBe(input);
    }
    await mic.deliver();
    if (outcome === "focused-unchanged") expect(container.querySelector('[role="alert"]')).toBeNull();
    else expect(container.querySelector('[role="alert"]')?.textContent).toBe("fieldDictation.empty");
  }
  await vi.waitFor(() => expect(document.activeElement).toBe(input));
  expect(input.value).toBe("manual");
  expect(onText).not.toHaveBeenCalled();
  await act(async () => container.querySelectorAll("select")[1].focus());
  expect(onText).toHaveBeenCalledExactlyOnceWith(0, "manual");
  expect(container.querySelector("textarea")).toBeNull();
});

it("keeps keyboard dictation in the line draft until Enter without splitting tokens", async () => {
  const { container, input, onText, split } = await editLine();
  input.select();
  const mic = microphone(container);
  await act(async () => container.querySelector<HTMLButtonElement>("button[data-person-only]")!.focus());
  await mic.dictate();
  await mic.deliver();
  expect(document.activeElement).toBe(input);
  expect(onText).not.toHaveBeenCalled();
  await act(async () => { input.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true })); });
  expect(onText).toHaveBeenCalledWith(0, "слово");
  expect(split).not.toHaveBeenCalled();
});

it("updates only the Whisper hint through settings", async () => {
  vi.spyOn(api, "capabilities").mockResolvedValue({ selection: {} } as Capabilities);
  const project: ListenProject = {
    kind: "listening", version: 1, name: "test", created: 1, source: "local", origin: "", duration: 1,
    speakers: {}, lines: [], fixes: [], made: null, reference: "",
    settings: { engine: "whisper", lang: "ru", cloud_model: "", speakers: 1, separate: false, filter: false,
      prompt: "", denoise: false, denoise_db: 18, vad: VAD_DEFAULTS },
  };
  const change = vi.fn();
  const { container } = await mount(<ListenSettings project={project} onChange={change} onClose={vi.fn()} />);
  const mic = microphone(container);
  await mic.dictate();
  await mic.deliver();
  expect(change).toHaveBeenCalledExactlyOnceWith({ ...project, settings: { ...project.settings, prompt: "слово" } });
});
