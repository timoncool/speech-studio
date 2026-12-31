// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import VoiceEditor from "../src/components/voices/VoiceEditor";
import VoiceRecorder from "../src/components/voices/VoiceRecorder";
import { api, type VoiceEntry } from "../src/lib/api";
import { mount, unmountAll } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ default: {}, DUB_LANGS: [] }));
vi.mock("../src/lib/mcpBridge", () => ({ VOICES_CHANGED: "voices", useChanged: vi.fn() }));
vi.mock("../src/lib/engines", () => ({ useEngines: () => null }));
vi.mock("../src/lib/cloudConsent", () => ({ askCloneTerms: async () => true }));
vi.mock("../src/lib/person", () => ({ PERSON_ONLY: {}, byPerson: () => true }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({
  t: (key: string) => key, i18n: { language: "en" },
}) }));

const voice: VoiceEntry = {
  name: "One", audio: "wav", size: 42, original: true, photo: null, transcript: "whole",
  revision: "a".repeat(64), audio_revision: "b".repeat(64),
  card: {
    gender: "", age: "", lang: "", tags: [], source: "", consent: "", favorite: false, kind: "clone",
    transcript_auto: true, cleaned: true, variant_of: "", variant: "", license: "", rotate: false, lufs: -20,
  },
};
const changed = vi.fn();
const open = vi.fn();
const revoke = vi.fn();
const renderEditor = (entry = voice) => <VoiceEditor voice={entry} all={[entry]} onChanged={changed}
  onRenamed={open} onClose={vi.fn()} onDeleted={vi.fn()} />;
const button = (key: string) => Array.from(document.querySelectorAll("button")).find(b => b.textContent === key)!;
const click = (key: string) => act(async () => button(key).click());
const input = (selector: string, value: string) => act(async () => {
  const element = document.querySelector<HTMLInputElement>(selector)!;
  Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(element, value);
  element.dispatchEvent(new Event("input", { bubbles: true }));
});

beforeEach(() => {
  vi.clearAllMocks();
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", vi.fn(async () => Response.json({ selection: { higgs_ref_secs: "12" } })));
  vi.stubGlobal("AudioContext", class {
    async decodeAudioData() {
      return { duration: 4, numberOfChannels: 1, sampleRate: 8000, length: 32000,
        getChannelData: () => new Float32Array(32000) };
    }
    async close() {}
  });
  vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:draft");
  vi.spyOn(URL, "revokeObjectURL").mockImplementation(revoke);
});
afterEach(async () => {
  await unmountAll();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function draft() {
  const editor = await mount(renderEditor());
  expect(editor.container.querySelector("details")!.open).toBe(false);
  const picker = editor.container.querySelector<HTMLInputElement>('input[accept*=".wav"]')!;
  const file = new File(["audio"], "draft.wav");
  Object.defineProperty(picker, "files", { value: [file] });
  await act(async () => { picker.dispatchEvent(new Event("change", { bubbles: true })); });
  expect(editor.container.querySelector("audio")!.getAttribute("src")).toBe("blob:draft");
  expect(button("voices.save").disabled).toBe(true);
  await input("#ve-name", "Two");
  return editor;
}

it("discards the draft without writing or changing the original", async () => {
  const write = vi.spyOn(api, "voiceImport");
  const { container } = await draft();
  await click("uxvoiceedit.cancel");
  expect(write).not.toHaveBeenCalled();
  expect(changed).not.toHaveBeenCalled();
  expect(container.querySelector("audio")!.src).toContain("name=One");
  expect(container.querySelector<HTMLInputElement>("#ve-name")!.value).toBe("One");
  expect(revoke).toHaveBeenCalledWith("blob:draft");
});

it("retains the selection on error and saves only the chosen audio as a new voice on retry", async () => {
  const write = vi.spyOn(api, "voiceImport").mockRejectedValueOnce(new Error("write failed"))
    .mockResolvedValueOnce({ names: ["Two"], jobs: [] });
  await draft();
  await input('input[type="range"]', "1");
  expect(write).not.toHaveBeenCalled();
  await click("voices.save");
  expect(document.querySelector('[role="alert"]')!.textContent).toContain("write failed");
  expect(revoke).not.toHaveBeenCalled();
  expect(open).not.toHaveBeenCalled();
  await click("voices.save");
  expect(write).toHaveBeenCalledTimes(2);
  expect(write.mock.calls[1][0][0].size).toBe(44 + 3 * 8000 * 2);
  expect(write.mock.calls[1][1]).toEqual({ name: "Two", clean: false, transcribe: false });
  expect(open).toHaveBeenCalledWith("Two");
  expect(changed).not.toHaveBeenCalled();
  expect(revoke).toHaveBeenCalledTimes(1);
});

it("releases the draft on card switch and ignores a late import", async () => {
  let resolve!: (result: { names: string[]; jobs: [] }) => void;
  const write = vi.spyOn(api, "voiceImport").mockReturnValue(new Promise(done => { resolve = done; }));
  const editor = await draft();
  await click("voices.save");
  expect(write).toHaveBeenCalledOnce();
  await editor.rerender(renderEditor({ ...voice, name: "Three" }));
  expect(revoke).toHaveBeenCalledWith("blob:draft");
  await act(async () => resolve({ names: ["Two"], jobs: [] }));
  expect(open).not.toHaveBeenCalled();
  expect(changed).not.toHaveBeenCalled();
  expect(editor.container.querySelector("audio")!.src).toContain("name=Three");
});

it("stops only the owned microphone session when removed during recording", async () => {
  vi.spyOn(api, "recordDevices").mockResolvedValue({ devices: ["Mic"] });
  vi.spyOn(api, "recordStart").mockResolvedValue({ ok: true, name: "Take", session_id: "mine" });
  const stop = vi.spyOn(api, "recordStop").mockReturnValue(new Promise(() => {}));
  const recorder = await mount(<VoiceRecorder clean onRecorded={changed} onClose={open} />);
  await click("voices.recordStart");
  await recorder.unmount();
  expect(stop.mock.calls).toEqual([[{ session_id: "mine", clean: false, transcribe: false }]]);
  expect(changed).not.toHaveBeenCalled();
});
