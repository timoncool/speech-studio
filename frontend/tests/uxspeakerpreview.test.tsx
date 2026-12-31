import "./support/initialLanguage";
import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import ListenEditor from "../src/components/listening/ListenEditor";
import { listenApi, type ListenLine } from "../src/lib/listen";
import { mount } from "./support/mounted";

const editor = vi.hoisted(() => vi.fn());
vi.mock("../src/lib/useSpeechProject", () => ({ useListenProject: editor }));

afterEach(() => { vi.restoreAllMocks(); });

function line(speaker: string, start: number, text: string, hidden = false): ListenLine {
  return {
    id: String(start), speaker, start, end: start + 1, hidden, text,
    words: [{ text, start, end: start + 1, cut: false }],
    approx: false, flag: null, evidence: null,
  };
}

async function open(source = "sample.wav") {
  const edit = vi.fn();
  editor.mockReturnValue({
    edit, isDiagnosticCurrent: () => true,
    project: {
      kind: "listening", name: "Test", source, created: 1, duration: 12, settings: {},
      speakers: { "2": "Alex", "7": "Alex", "9": "Kim" },
      lines: [line("7", 0, "hidden", true), line("2", 2, "two"), line("7", 4, "  "),
        line("7", 6, "seven"), line("7", 8, "later")],
    },
  });
  vi.spyOn(listenApi, "stats").mockResolvedValue({
    duration: 12, talk_seconds: 3,
    speakers: ["7", "2", "9"].map(speaker => ({
      speaker, name: "Old", seconds: 1, share: 33, lines: 1, words: 1, wpm: 60, longest: 1,
    })),
  });
  const play = vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue(undefined);
  const pause = vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {});
  const { container } = await mount(<ListenEditor pid="p" onBack={vi.fn()} onOpen={vi.fn()} />);
  await act(async () => container.querySelector(".lucide-chart-pie")!.closest("button")!.click());
  const dialog = container.querySelector('[role="dialog"]')!;
  const buttons = [...dialog.querySelectorAll<HTMLButtonElement>("tbody button")];
  const close = () => act(async () => dialog.querySelector("button")!.click());
  pause.mockClear();
  return { container, dialog, buttons, edit, play, pause, close, audio: container.querySelector("audio")! };
}

it("previews the first visible nonblank line by ID, switches and stops on close without renaming", async () => {
  const { buttons, dialog, audio, edit, play, pause, close, container } = await open();
  expect(play).not.toHaveBeenCalled();
  expect(container.querySelectorAll("audio")).toHaveLength(1);
  expect(buttons).toHaveLength(2);
  const [seven, two] = buttons;
  expect(seven.getAttribute("aria-label")).toContain("Alex (7)");
  expect(two.getAttribute("aria-label")).toContain("Alex (2)");
  await act(async () => dialog.querySelector("input")!.focus());
  await act(async () => { seven.focus(); seven.click(); });
  expect(audio.currentTime).toBe(6);
  expect(pause).not.toHaveBeenCalled();
  await act(async () => two.click());
  expect(pause).toHaveBeenCalledTimes(1);
  expect(audio.currentTime).toBe(2);
  expect(play).toHaveBeenCalledTimes(2);
  await close();
  expect(pause).toHaveBeenCalledTimes(2);
  expect(edit).not.toHaveBeenCalled();
});

it("keeps names editable without a source and leaves unrelated playback alone on close", async () => {
  const { buttons, dialog, close, play, pause } = await open("");
  expect(buttons).toHaveLength(0);
  expect(dialog.querySelector("tbody td span")!.textContent).toBeTruthy();
  const input = dialog.querySelector("input")!;
  await act(async () => input.focus());
  expect(document.activeElement).toBe(input);
  await close();
  expect(play).not.toHaveBeenCalled();
  expect(pause).not.toHaveBeenCalled();
});

it("reports failed playback in the dialog and releases ownership", async () => {
  const { buttons, dialog, play, pause, close } = await open();
  play.mockRejectedValueOnce(new Error("decode"));
  await act(async () => buttons[0].click());
  expect(dialog.querySelector('[role="alert"]')?.textContent).toBeTruthy();
  expect(dialog.querySelector("input")!.disabled).toBe(false);
  await close();
  expect(pause).not.toHaveBeenCalled();
});
