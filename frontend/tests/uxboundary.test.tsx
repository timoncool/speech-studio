import "./support/initialLanguage";
import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import SpeakerBoundary from "../src/components/listening/SpeakerBoundary";
import { resetProjectRevisions } from "../src/lib/api";
import i18n from "../src/lib/i18n";
import { listenApi, VAD_DEFAULTS, type ListenLine, type ListenProject } from "../src/lib/listen";
import { useListenProject } from "../src/lib/useSpeechProject";
import { mount, unmountAll } from "./support/mounted";

function line(speaker: string, start: number, ...tokens: string[]): ListenLine {
  return {
    id: "line-" + speaker, speaker, start, end: start + tokens.length / 2, text: tokens.join(" "),
    words: tokens.map((text, index) => ({
      text, start: start + index / 2, end: start + (index + 1) / 2, cut: false,
    })),
    approx: false, flag: null, evidence: null, hidden: false,
  };
}

async function open(lines: ListenLine[]) {
  const project: ListenProject = {
    kind: "listening", version: 1, name: "Test", created: 1, source: "test.wav", origin: "test",
    duration: lines[lines.length - 1].end, recognition_generation: 1,
    settings: {
      engine: "whisper", lang: "en", cloud_model: "", speakers: 0, separate: false,
      filter: false, prompt: "", denoise: false, denoise_db: 18, vad: VAD_DEFAULTS,
    },
    speakers: { a: "Alex", b: "Alex", c: "Sam" }, lines, fixes: [], reference: "", made: null,
  };
  resetProjectRevisions();
  vi.stubGlobal("__APP_VERSION__", "0.7");
  vi.spyOn(listenApi, "audioUrl").mockReturnValue("data:audio/wav;base64,UklGRg==");
  vi.stubGlobal("fetch", vi.fn(async (url: string, init: RequestInit) => {
    if (url.endsWith("/settings/ui-lang")) return Response.json({});
    expect(url.endsWith("/listen/boundary")).toBe(true);
    return init.method === "PUT"
      ? Response.json(JSON.parse(String(init.body)), { headers: { "x-project-rev": "2" } })
      : Response.json(project, { headers: { "x-project-rev": "1" } });
  }));
  await i18n.changeLanguage("en");
  let editor: ReturnType<typeof useListenProject>;
  function Host() {
    editor = useListenProject("boundary");
    return <SpeakerBoundary pid="boundary" editor={editor} hiddenSpeakers={new Set()} onClose={vi.fn()} />;
  }
  const { container } = await mount(<Host />);
  const dialog = container.querySelector("dialog")!;
  expect(dialog).toBeTruthy();
  function button(label: string) {
    const found = Array.from(dialog.querySelectorAll("button")).find(node =>
      node.getAttribute("aria-label") === label || node.textContent === label);
    expect(found, label).toBeDefined();
    return found!;
  }
  return { dialog, button, editor: () => editor };
}

afterEach(async () => {
  await unmountAll();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function click(button: HTMLButtonElement) {
  await act(async () => { button.click(); });
}

it.each([
  { word: "two", current: "Alex (a)", target: "Alex (b)", expected: ["one", "two three four"] },
  { word: "three", current: "Alex (b)", target: "Alex (a)", expected: ["one two three", "four"] },
])("moves only $word between namesakes without audio and undoes it", async ({ word, current, target, expected }) => {
  const lines = [line("a", 0, "one", "two"), line("b", 1, "three", "four")];
  const { dialog, button, editor } = await open(lines);
  await act(async () => { dialog.querySelector("audio")!.dispatchEvent(new Event("error")); });
  expect(dialog.querySelector('[role="alert"]')?.textContent).toBe(i18n.t("idea09.audioFailed"));
  await click(button(word));
  expect(button(word).getAttribute("aria-pressed")).toBe("true");
  expect(dialog.textContent).toContain(i18n.t("uxboundary.who", { word }));
  expect(dialog.textContent).toContain(word === "two" ? "0.5" : "1.5");
  expect(button(current).getAttribute("aria-pressed")).toBe("true");
  await click(button(current));
  expect(editor().canUndo).toBe(false);
  expect(editor().project?.lines).toEqual(lines);
  await click(button(target));
  expect(editor().project?.lines.map(item => item.text)).toEqual(expected);
  expect(editor().project?.lines.map(item => item.speaker)).toEqual(["a", "b"]);
  expect(editor().project?.lines.flatMap(item => item.words)).toEqual(lines.flatMap(item => item.words));
  await click(button(i18n.t("speech.undo")));
  expect(editor().project?.lines).toEqual(lines);
});

it("bounds playback and navigation and marks the final word without moving it", async () => {
  vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue();
  const pause = vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {});
  const lines = [line("a", 0, "one"), line("b", 0.5, "two"), line("c", 1, "three")];
  const { dialog, button, editor } = await open(lines);
  const audio = dialog.querySelector("audio")!;
  expect(button(i18n.t("idea09.previous")).disabled).toBe(true);
  await click(button(i18n.t("idea09.listen")));
  expect(audio.currentTime).toBe(0);
  await click(button(i18n.t("idea09.skip")));
  expect(button(i18n.t("idea09.next")).disabled).toBe(true);
  await click(button("three"));
  await click(button(i18n.t("idea09.listen")));
  expect(audio.currentTime).toBe(0.5);
  pause.mockClear();
  audio.currentTime = 1.5;
  await act(async () => { audio.dispatchEvent(new Event("timeupdate")); });
  expect(pause).toHaveBeenCalledOnce();
  for (const kind of ["uncertain", "together"] as const) {
    await click(button(i18n.t(`idea09.${kind}`)));
    expect(editor().project?.speaker_marks).toMatchObject([{ line_id: "line-c", word_index: 0, kind }]);
    expect(editor().project?.lines).toEqual(lines);
  }
  await click(button(i18n.t("speech.undo")));
  expect(editor().project?.speaker_marks).toMatchObject([{ kind: "uncertain" }]);
});
