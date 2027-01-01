// @vitest-environment happy-dom
import "./support/initialLanguage";
import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import SubtitleBounds from "../src/components/listening/SubtitleBounds";
import { resetProjectRevisions } from "../src/lib/api";
import i18n from "../src/lib/i18n";
import { listenApi, VAD_DEFAULTS, type ListenProject } from "../src/lib/listen";
import { useListenProject } from "../src/lib/useSpeechProject";
import { mount, unmountAll } from "./support/mounted";

const project: ListenProject = {
  kind: "listening", version: 1, created: 1, name: "test", duration: 6, origin: "", source: "a.wav",
  settings: { engine: "", lang: "auto", cloud_model: "", speakers: 0, separate: false, filter: false,
    prompt: "", denoise: false, denoise_db: 18, vad: VAD_DEFAULTS },
  speakers: {}, reference: "", fixes: [], made: null, lines: [], recognition_generation: 2,
};
const subtitles = new File(["1\n00:00:01,000 --> 00:00:02,000\nHello"], "first.srt");
const fetchMock = vi.fn();
const close = vi.fn();
const edit = vi.fn();

function Recording({ conflict = false }) {
  const editor = useListenProject("p");
  const conflictState = conflict ? {} as NonNullable<typeof editor.conflict> : editor.conflict;
  return <SubtitleBounds pid="p" editor={{ ...editor, edit, conflict: conflictState }} onClose={close} />;
}

beforeEach(() => {
  resetProjectRevisions();
  vi.clearAllMocks();
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", fetchMock.mockResolvedValueOnce(Response.json(project, { headers: { "x-project-rev": "7" } })));
});

afterEach(async () => {
  await unmountAll();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function open() {
  const { container, rerender } = await mount(<Recording />);
  const inputs = container.querySelectorAll<HTMLInputElement>('input[type="file"]');
  expect(inputs).toHaveLength(1);
  const input = inputs[0];
  const analyze = Array.from(container.querySelectorAll("button")).find(b => b.textContent === i18n.t("idea08.analyze"))!;
  async function select(file: File) {
    const transfer = new DataTransfer();
    transfer.items.add(file);
    input.files = transfer.files;
    await act(async () => { input.dispatchEvent(new Event("change", { bubbles: true })); });
    expect(input.files).toHaveLength(1);
    expect(input.files[0]).toBe(file);
    expect(input.value.endsWith(file.name)).toBe(true);
  }
  return { container, input, analyze, select, rerender };
}

it("names and focuses the picker, keeps the file on cancel and checks only on request", async () => {
  const { container, input, analyze, select } = await open();
  const dialog = container.querySelector("dialog")!;
  expect(document.getElementById(dialog.getAttribute("aria-labelledby")!)?.textContent).toBe(i18n.t("r34checksub.title"));
  expect(document.activeElement).toBe(input);
  expect(input.labels![0].textContent).toBe(i18n.t("r34checksub.choose"));
  expect(input.accept).toBe(".srt,.ass");
  const status = document.getElementById(input.getAttribute("aria-describedby")!)!;
  expect(status.textContent).toMatch(/SRT.*ASS.*UTF-8/);
  expect(analyze.disabled).toBe(true);
  await select(subtitles);
  expect(input.labels![0].textContent).toBe(i18n.t("r34checksub.replace"));
  await act(async () => { input.dispatchEvent(new Event("cancel", { bubbles: true })); });
  expect(close).not.toHaveBeenCalled();
  expect(dialog.open).toBe(true);
  expect(document.activeElement).toBe(input);
  expect(input.files?.[0]).toBe(subtitles);
  expect(input.value.endsWith(subtitles.name)).toBe(true);
  expect(status.textContent).toContain(subtitles.name);
  expect(status.textContent).toContain(subtitles.size.toLocaleString(i18n.language, { style: "unit", unit: "byte" }));
  expect(analyze.disabled).toBe(false);
  expect(fetchMock).toHaveBeenCalledTimes(1);
  const check = vi.spyOn(listenApi, "cueBounds").mockResolvedValue({
    rev: 7, recognition_generation: 2,
    cues: [{ id: "1", before: [1, 2], state: "ready", reason: "words_and_pause", suggested: [1.1, 2.1] }],
  });
  await act(async () => analyze.click());
  expect(check).toHaveBeenCalledExactlyOnceWith("p", { rev: 7, recognition_generation: 2 },
    [{ id: "1", start: 1, end: 2, text: "Hello" }]);
  expect(container.textContent).toContain(i18n.t("idea08.accept"));
  expect(edit).not.toHaveBeenCalled();
  expect(fetchMock).toHaveBeenCalledTimes(1);
  window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
  expect(close).toHaveBeenCalledTimes(1);
});

it("handles a cancel request from the dialog itself exactly once", async () => {
  const { container } = await open();
  const cancel = new Event("cancel", { cancelable: true });
  await act(async () => { container.querySelector("dialog")!.dispatchEvent(cancel); });
  expect(cancel.defaultPrevented).toBe(true);
  expect(close).toHaveBeenCalledTimes(1);
});

it("focuses the UTF-8 error and prevents checks or edits on invalid input and conflict", async () => {
  const { container, select, analyze, rerender } = await open();
  await select(subtitles);
  await select(new File([new Uint8Array([255])], "broken.srt"));
  const alert = container.querySelector("[role=alert]")!;
  expect(alert.textContent).toBe(i18n.t("idea08.format"));
  expect(document.activeElement).toBe(alert);
  expect(container.textContent).toContain("broken.srt");
  expect(analyze.disabled).toBe(true);
  await select(subtitles);
  expect(container.querySelector("[role=alert]")).toBeNull();
  await rerender(<Recording conflict />);
  expect(container.querySelector("[role=alert]")?.textContent).toBe(i18n.t("idea08.stale"));
  expect(analyze.disabled).toBe(true);
  await act(async () => analyze.click());
  expect(fetchMock).toHaveBeenCalledTimes(1);
  expect(edit).not.toHaveBeenCalled();
});

it("allows replacement while busy and ignores the old result", async () => {
  const { container, input, select, analyze } = await open();
  await select(subtitles);
  let finish!: (response: Response) => void;
  fetchMock.mockReturnValueOnce(new Promise<Response>(resolve => { finish = resolve; }));
  await act(async () => analyze.click());
  expect(analyze.disabled).toBe(true);
  expect(analyze.getAttribute("aria-busy")).toBe("true");
  expect(analyze.textContent).toBe(i18n.t("idea08.wait"));
  expect(input.disabled).toBe(false);
  await select(new File(["[Events]\nFormat: Start, End, Text\nDialogue: 0:00:01.00,0:00:02.00,World"], "second.ass"));
  expect(analyze.disabled).toBe(false);
  expect(analyze.getAttribute("aria-busy")).toBe("false");
  await act(async () => finish(Response.json({ rev: 7, recognition_generation: 2,
    cues: [{ id: "1", before: [1, 2], state: "unsupported", reason: "no_exact_match" }] })));
  expect(container.textContent).toContain("second.ass");
  expect(container.textContent).not.toContain(subtitles.name);
  expect(container.querySelector("ol, [role=alert]")).toBeNull();
  expect(fetchMock).toHaveBeenCalledTimes(2);
  expect(edit).not.toHaveBeenCalled();
});
