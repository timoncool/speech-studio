import "./support/initialLanguage";
import { act, createElement, useLayoutEffect, useState } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import SpeakerBoundary from "../src/components/listening/SpeakerBoundary";
import idea09 from "../src/locales/additions/idea09.json";
import { resetProjectRevisions } from "../src/lib/api";
import i18n, { LANGS } from "../src/lib/i18n";
import { PROJECT_CHANGED } from "../src/lib/mcpBridge";
import {
  listenApi, mergeNext, splitLine, VAD_DEFAULTS,
  type ListenLine, type ListenProject, type ListenWord, type SpeakerMatch,
} from "../src/lib/listen";
import {
  boundaryContext, boundaryMark, boundaryAuditionRange, originalBoundaryRange,
  reconcileSpeakerMarks, setBoundaryMark, speakerBoundaries, transferBoundaryWord,
} from "../src/lib/speakerBoundary";
import { useListenProject } from "../src/lib/useSpeechProject";
import { mount, unmountAll } from "./support/mounted";

const EMPTY_HIDDEN = new Set<string>();
const word = (text: string, start: number, end: number, cut = false): ListenWord => ({ text, start, end, cut });

function line(id: string, speaker: string, words: ListenWord[], extra: Partial<ListenLine> = {}): ListenLine {
  return {
    id,
    speaker,
    start: words.length ? words[0].start : 0,
    end: words.length ? words[words.length - 1].end : 0,
    text: words.map((item) => item.text).join(" "),
    words,
    approx: false,
    flag: null,
    evidence: null,
    hidden: false,
    ...extra,
  };
}

function makeProject(overrides: Partial<ListenProject> = {}): ListenProject {
  return {
    kind: "listening",
    version: 1,
    name: "Boundary test",
    created: 2,
    duration: 20,
    source: "a.wav",
    origin: "a",
    settings: {
      engine: "whisper", lang: "en", cloud_model: "", speakers: 0, separate: false,
      filter: false, prompt: "", denoise: false, denoise_db: 18, vad: VAD_DEFAULTS,
    },
    recognition_generation: 3,
    speakers: { a: "Анна", b: "Борис", c: "Хлоя", d: "Дима" },
    reference: "",
    fixes: [{ heard: "old", say: "new" }],
    made: { at: 1, by: "test", lang: "en", separated: false, hidden: 0 },
    lines: [
      line("l0", "a", [word("Hello", 0, 0.4), word("there", 0.45, 0.9)]),
      line("l1", "b", [word("да", 0.95, 1.2)]),
      line("l2", "c", [word("No", 1.15, 1.4), word("wait", 1.45, 1.8)]),
      line("l3", "a", [word("Long", 5, 5.5), word("phrase", 5.55, 6.2), word("continues", 6.3, 7.2)]),
      line("l4", "d", [word("Another", 9, 9.5), word("long", 9.55, 10.2), word("line", 10.3, 11.0)]),
    ],
    ...overrides,
  };
}

const longLeft = () => line("long-a", "a", [word("This", 5, 5.5), word("is", 5.55, 6.2), word("lengthy", 6.3, 7.4)]);
const longRight = () => line("long-b", "b", [word("Another", 9.6, 10.2), word("full", 10.3, 10.9), word("sentence", 11, 12)]);

function misassigned(project: ListenProject, truth: Map<string, string>): number {
  let count = 0;
  for (const item of project.lines) {
    for (const token of item.words) {
      const expected = truth.get(`${token.text}@${token.start}-${token.end}`);
      if (expected !== undefined && expected !== item.speaker) count++;
    }
  }
  return count;
}

const reply = (rev: number, body: ListenProject = saved) =>
  Response.json(body, { headers: { "x-project-rev": String(rev) } });
const transport = vi.fn<(url: string, init: RequestInit) => Promise<Response>>();
let saved: ListenProject;
let revision = 7;
let writes: ListenProject[] = [];
let failWrites = 0;

beforeEach(async () => {
  vi.stubGlobal("__APP_VERSION__", "0.3.5");
  vi.spyOn(listenApi, "audioUrl").mockReturnValue("data:audio/wav;base64,UklGRg==");
  resetProjectRevisions();
  saved = makeProject();
  revision = 7;
  writes = [];
  failWrites = 0;
  transport.mockReset().mockImplementation(async (url, init) => {
    if (url.endsWith("/settings/ui-lang")) return Response.json({});
    if (url.endsWith("/listen/p") && init.method === "PUT") {
      if (failWrites > 0) {
        failWrites--;
        throw new Error("offline");
      }
      expect(new Headers(init.headers).get("x-project-rev")).toBe(String(revision));
      saved = JSON.parse(String(init.body)) as ListenProject;
      writes.push(structuredClone(saved));
      revision++;
    }
    return reply(revision);
  });
  vi.stubGlobal("fetch", transport);
  await i18n.changeLanguage("en");
});

afterEach(async () => {
  await unmountAll();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

function button(root: ParentNode, label: string): HTMLButtonElement | undefined {
  return Array.from(root.querySelectorAll("button")).find((node) =>
    node.getAttribute("aria-label") === label || node.textContent?.trim() === label);
}

function requiredButton(root: ParentNode, label: string): HTMLButtonElement {
  const found = button(root, label);
  expect(found, `button ${label}`).toBeDefined();
  return found!;
}

async function click(node: HTMLElement) {
  await act(async () => { node.click(); });
}

async function settle() {
  await act(async () => { await Promise.resolve(); });
}

type HostProps = {
  pid?: string;
  hidden?: ReadonlySet<string>;
  matches?: Record<string, SpeakerMatch> | null;
  threshold?: number;
  onClose: () => void;
  onEditor: (editor: ReturnType<typeof useListenProject>) => void;
};

function Host({ pid = "p", hidden = EMPTY_HIDDEN, matches, threshold, onClose, onEditor }: HostProps) {
  const editor = useListenProject(pid);
  useLayoutEffect(() => { onEditor(editor); });
  return createElement(SpeakerBoundary, { pid, editor, hiddenSpeakers: hidden, matches, threshold, onClose });
}

async function openDialog(options: Partial<HostProps> = {}) {
  let latest: ReturnType<typeof useListenProject> | null = null;
  const onClose = vi.fn();
  const mounted = await mount(createElement(Host, {
    ...options,
    onClose,
    onEditor: (editor) => { latest = editor; },
  }));
  for (let attempt = 0; attempt < 8 && !mounted.container.querySelector("dialog"); attempt++) await settle();
  const dialog = mounted.container.querySelector("dialog");
  expect(dialog).toBeTruthy();
  return {
    ...mounted,
    dialog: dialog!,
    onClose,
    editor: () => {
      expect(latest).toBeTruthy();
      return latest!;
    },
  };
}

describe("speaker boundary queue", () => {
  it("uses real adjacent visible lines, short turns, seams and overlap without treating a long pause as proof", () => {
    const base = makeProject();
    const queue = speakerBoundaries(base);
    expect(queue.map((item) => [item.left.id, item.right.id])).toEqual([["l0", "l1"], ["l1", "l2"], ["l2", "l3"]]);
    expect(queue[0].reasons).toContain("one_word");
    expect(queue[0].reasons).toContain("short");
    expect(queue[0].reasons).toContain("tight_gap");
    expect(queue[1].reasons).toContain("overlap");
    expect(queue[1].overlap).toBeCloseTo(0.05);
    expect(queue[1].leftWord.speakerName).toBe("Борис");
    expect(boundaryContext(base.lines[0], "left")).toBe("Hello there");

    const paused = makeProject({ lines: [longLeft(), longRight()] });
    expect(speakerBoundaries(paused)).toEqual([]);

    const withOneWord = makeProject({ lines: [longLeft(), line("short", "c", [word("yes", 8.5, 8.8)]), longRight()] });
    const shortQueue = speakerBoundaries(withOneWord);
    expect(shortQueue.map((item) => item.reasons.includes("one_word"))).toEqual([true, true]);

    const approximate = makeProject({ lines: [longLeft(), { ...longRight(), approx: true }] });
    expect(speakerBoundaries(approximate).map((item) => item.reasons)).toEqual([["approx"]]);

    const hidden = { ...line("hidden", "c", [word("yes", 8.4, 8.7)]), hidden: true };
    const blocked = makeProject({ lines: [longLeft(), hidden, longRight()] });
    expect(speakerBoundaries(blocked)).toEqual([]);

    const cut = makeProject();
    cut.lines[1].words[0].cut = true;
    expect(speakerBoundaries(cut).some((item) => item.left.id === "l1" || item.right.id === "l1")).toBe(false);

    expect(speakerBoundaries(base, { hiddenSpeakers: new Set(["b"]) })
      .some((item) => item.left.speaker === "b" || item.right.speaker === "b")).toBe(false);
    expect(speakerBoundaries(base, { hiddenSpeakers: new Set(["b"]) })
      .some((item) => item.left.id === "l0" && item.right.id === "l2")).toBe(false);
  });

  it("includes available dubious profile similarity, but does not turn it into identity", () => {
    const base = makeProject({ lines: [longLeft(), longRight()] });
    const matches: Record<string, SpeakerMatch> = {
      a: { speaker: "a", name: "Анна", best: { name: "Shared voice", kind: "voice", score: 0.72, same: false } },
      b: { speaker: "b", name: "Борис", best: { name: "Shared voice", kind: "voice", score: 0.74, same: false } },
    };
    expect(speakerBoundaries(base)).toEqual([]);
    const queue = speakerBoundaries(base, { matches, threshold: 0.75 });
    expect(queue).toHaveLength(1);
    expect(queue[0].reasons).toContain("similar_profile");
    expect(queue[0].profile).toEqual({
      name: "Shared voice", kind: "voice", leftScore: 0.72, rightScore: 0.74, threshold: 0.75,
    });
    expect(queue[0].left.speaker).toBe("a");
    expect(queue[0].right.speaker).toBe("b");
  });
});

describe("speaker boundary transformations", () => {
  it("marks one exact word, preserves other marks, and remaps only a proven identical word", () => {
    const base = makeProject();
    const first = speakerBoundaries(base)[0];
    const marked = setBoundaryMark(base, first, "left", "together");
    expect(marked).not.toBeNull();
    expect(marked!.lines).toEqual(base.lines);
    expect(marked!.speaker_marks).toEqual([{
      generation: 3, line_id: "l0", word_index: 1, start: 0.45, end: 0.9,
      kind: "together", other_speaker: "b",
    }]);
    expect(boundaryMark(marked!, first, "left")?.kind).toBe("together");

    const splitLines = splitLine(marked!.lines, 0, 1);
    const split = reconcileSpeakerMarks(marked!, { ...marked!, lines: splitLines });
    expect(split.speaker_marks?.[0]).toMatchObject({
      generation: 3,
      line_id: splitLines[1].id,
      word_index: 0,
      start: 0.45,
      end: 0.9,
      kind: "together",
      other_speaker: "b",
    });

    const mergedLines = mergeNext(splitLines, 0);
    const merged = reconcileSpeakerMarks(split, { ...split, lines: mergedLines });
    expect(merged.speaker_marks?.[0]).toMatchObject({ line_id: "l0", word_index: 1, start: 0.45, end: 0.9 });

    const cut = structuredClone(marked!);
    cut.lines[0].words[1].cut = true;
    expect(reconcileSpeakerMarks(marked!, cut).speaker_marks?.[0]).toMatchObject({ line_id: "l0", word_index: 1 });

    const similar = structuredClone(marked!);
    similar.lines[0].words[1].text = "There";
    similar.lines[0].text = "Hello There";
    expect(reconcileSpeakerMarks(marked!, similar).speaker_marks).toEqual([]);

    const ambiguous = structuredClone(marked!);
    ambiguous.lines = [
      line("dup1", "b", [word("there", 0.45, 0.9)]),
      line("dup2", "c", [word("there", 0.45, 0.9)]),
    ];
    expect(reconcileSpeakerMarks(marked!, ambiguous).speaker_marks).toEqual([]);

    const nextGeneration = reconcileSpeakerMarks(marked!, { ...marked!, recognition_generation: 4 });
    expect(nextGeneration.speaker_marks).toEqual([]);
  });

  it("moves only one edge word, preserves timing, cuts, hidden lines, fixes and all other speakers", () => {
    const base = makeProject();
    base.lines[0].words[0].cut = true;
    base.lines[3] = { ...base.lines[3], hidden: true };
    const original = structuredClone(base);
    const boundary = speakerBoundaries(base).find((item) => item.left.id === "l1" && item.right.id === "l2")!;
    expect(boundary).toBeTruthy();

    const toPrevious = transferBoundaryWord(base, boundary, "right");
    expect(toPrevious).not.toBeNull();
    expect(toPrevious!.lines[0]).toEqual(base.lines[0]);
    expect(toPrevious!.lines[1]).toMatchObject({
      id: "l1", speaker: "b", text: "да No", start: 0.95, end: 1.4,
    });
    expect(toPrevious!.lines[1].words).toEqual([
      { text: "да", start: 0.95, end: 1.2, cut: false },
      { text: "No", start: 1.15, end: 1.4, cut: false },
    ]);
    expect(toPrevious!.lines[2]).toMatchObject({ speaker: "c", text: "wait", start: 1.45, end: 1.8 });
    expect(toPrevious!.lines[2].id).not.toBe("l2");
    expect(toPrevious!.lines[3]).toEqual(base.lines[3]);
    expect(toPrevious!.lines[4]).toEqual(base.lines[4]);
    expect(toPrevious!.fixes).toEqual(base.fixes);
    expect(toPrevious!.speakers).toEqual(base.speakers);
    expect(base).toEqual(original);

    const toNext = transferBoundaryWord(base, boundary, "left");
    expect(toNext).not.toBeNull();
    expect(toNext!.lines).toHaveLength(base.lines.length - 1);
    expect(toNext!.lines[0]).toEqual(base.lines[0]);
    expect(toNext!.lines[1]).toMatchObject({ id: "l2", speaker: "c", text: "да No wait", start: 0.95, end: 1.8 });
    expect(toNext!.lines[1].words.map((item) => [item.text, item.start, item.end])).toEqual([
      ["да", 0.95, 1.2],
      ["No", 1.15, 1.4],
      ["wait", 1.45, 1.8],
    ]);
    expect(toNext!.lines[2]).toEqual(base.lines[3]);
    expect(toNext!.lines[3]).toEqual(base.lines[4]);
    expect(toNext!.fixes).toEqual(base.fixes);
  });

  it("keeps compact CJK text intact and leaves the clean-neighbour playback ranges exact", () => {
    const cjk = makeProject({
      lines: [
        line("cjk-a", "a", [word("河", 0, 0.5)], { text: "河" }),
        line("cjk-b", "b", [word("边", 0.5, 1)], { text: "边" }),
      ],
      fixes: [{ heard: "河 边", say: "河边" }],
    });
    const boundary = speakerBoundaries(cjk)[0];
    expect(boundary).toBeTruthy();
    const moved = transferBoundaryWord(cjk, boundary, "left");
    expect(moved!.lines).toHaveLength(1);
    expect(moved!.lines[0]).toMatchObject({ id: "cjk-b", speaker: "b", text: "河边" });
    expect(moved!.lines[0].words.map((item) => [item.text, item.start, item.end])).toEqual([
      ["河", 0, 0.5],
      ["边", 0.5, 1],
    ]);
    expect(moved!.fixes).toEqual(cjk.fixes);

    const base = makeProject();
    base.lines[0].words[0].cut = true;
    const first = speakerBoundaries(base)[0];
    expect(boundaryAuditionRange(base, first, "left")).toEqual({ start: 0.45, end: 1.2 });
    expect(originalBoundaryRange(base, first)).toEqual({ start: 0, end: 1.2 });
  });

  it("counts misassigned boundary words before and after one manual decision", () => {
    const base = makeProject();
    const truth = new Map<string, string>();
    base.lines.forEach((item) => item.words.forEach((token) => {
      const expected = item.id === "l1" ? "c" : item.speaker;
      truth.set(`${token.text}@${token.start}-${token.end}`, expected);
    }));
    expect(misassigned(base, truth)).toBe(1);
    const boundary = speakerBoundaries(base).find((item) => item.left.id === "l1" && item.right.id === "l2")!;
    const marked = setBoundaryMark(base, boundary, "left", "uncertain")!;
    expect(misassigned(marked, truth)).toBe(1);
    const moved = transferBoundaryWord(base, boundary, "left")!;
    expect(misassigned(moved, truth)).toBe(0);
  });
});

describe("speaker boundary dialog", () => {
  it("auditions clean neighbours, restores, skips and closes without hiding actions", async () => {
    const play = vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue();
    const pause = vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {});
    saved = makeProject();
    saved.lines[0].words[0].cut = true;
    const ui = await openDialog();
    const dialog = ui.dialog;
    expect(dialog.textContent).toContain(i18n.t("idea09.title"));
    expect(dialog.textContent).toContain("Анна");
    expect(dialog.textContent).toContain(i18n.t("idea09.queue", { current: "1", total: "3" }));
    expect(dialog.className).toContain("w-[min(96vw,920px)]");
    expect(dialog.className).toContain("max-h-[92dvh]");
    expect(dialog.className).toContain("overflow-auto");
    expect(requiredButton(dialog, i18n.t("idea09.markTogether", { word: "there" }))).toBeTruthy();

    await click(requiredButton(dialog, i18n.t("idea09.playWord", { word: "there" })));
    const audio = dialog.querySelector("audio")!;
    expect(audio.getAttribute("src")).toContain("data:audio/wav");
    expect(audio.currentTime).toBeCloseTo(0.45);
    expect(play).toHaveBeenCalled();
    pause.mockClear();
    audio.currentTime = 1.21;
    await act(async () => { audio.dispatchEvent(new Event("timeupdate")); });
    expect(pause).toHaveBeenCalled();

    await click(requiredButton(dialog, i18n.t("idea09.playOriginal")));
    expect(audio.currentTime).toBeCloseTo(0);

    await click(requiredButton(dialog, i18n.t("idea09.markTogether", { word: "there" })));
    expect(ui.editor().project?.speaker_marks).toEqual([{
      generation: 3, line_id: "l0", word_index: 1, start: 0.45, end: 0.9,
      kind: "together", other_speaker: "b",
    }]);
    expect(dialog.textContent).toContain(i18n.t("idea09.markedTogether"));

    await click(requiredButton(dialog, i18n.t("idea09.restoreOriginal")));
    expect(ui.editor().project?.speaker_marks).toEqual([]);
    expect(ui.editor().project?.lines[0].words[0].cut).toBe(true);

    await click(requiredButton(dialog, i18n.t("idea09.skip")));
    expect(dialog.textContent).toContain(i18n.t("idea09.queue", { current: "2", total: "3" }));
    await click(requiredButton(dialog, i18n.t("idea09.previous")));
    expect(dialog.textContent).toContain(i18n.t("idea09.skipped"));
    await click(requiredButton(dialog, i18n.t("idea09.close")));
    expect(ui.onClose).toHaveBeenCalledTimes(1);
  });

  it("saves together/uncertain without moving, reopens the saved mark and blocks a stale restore", async () => {
    const remember = vi.spyOn(listenApi, "speakerRemember");
    const ui = await openDialog();
    const dialog = ui.dialog;
    await click(requiredButton(dialog, i18n.t("idea09.markTogether", { word: "there" })));
    await act(async () => { await ui.editor().flush(); });
    expect(writes).toHaveLength(1);
    expect(writes[0].speaker_marks).toEqual([{
      generation: 3, line_id: "l0", word_index: 1, start: 0.45, end: 0.9,
      kind: "together", other_speaker: "b",
    }]);
    expect(writes[0].lines).toEqual(saved.lines);
    expect(remember).not.toHaveBeenCalled();

    await act(async () => { ui.editor().edit((draft) => ({ ...draft, name: "Later correction" })); });
    await click(requiredButton(dialog, i18n.t("idea09.restoreOriginal")));
    expect(dialog.querySelector('[role="alert"]')?.textContent).toContain(i18n.t("idea09.restoreBlocked"));
    expect(ui.editor().project?.name).toBe("Later correction");
    expect(ui.editor().project?.speaker_marks).toHaveLength(1);
    await act(async () => { await ui.editor().flush(); });

    await ui.unmount();
    const reopened = await openDialog();
    expect(reopened.dialog.textContent).toContain(i18n.t("idea09.markedTogether"));
    expect(reopened.editor().project?.speaker_marks?.[0]).toMatchObject({ kind: "together", line_id: "l0", word_index: 1 });

    const stale = structuredClone(reopened.editor().project!);
    stale.recognition_generation = 4;
    stale.lines[0].words[1] = word("here", 0.45, 0.9);
    stale.lines[0].text = "Hello here";
    stale.speaker_marks = [];
    saved = stale;
    revision++;
    await act(async () => {
      window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, {
        detail: { changed: "project", pid: "p", job: true },
      }));
      await Promise.resolve();
    });
    await settle();
    expect(reopened.editor().conflict?.kind).toBe("recognitionChanged");
    await act(async () => { await reopened.editor().resolveConflict("server"); });
    expect(reopened.dialog.textContent).toContain(i18n.t("idea09.stale"));
    expect(reopened.dialog.textContent).not.toContain(i18n.t("idea09.markedTogether"));
    expect(reopened.dialog.textContent).toContain("here");
    expect(reopened.dialog.textContent).toContain(i18n.t("idea09.queue", { current: "1", total: "3" }));
  });

  it("moves one word through edit, keeps prior corrections after failed save and undo, and retries", async () => {
    const ui = await openDialog();
    const dialog = ui.dialog;
    await act(async () => {
      ui.editor().edit((draft) => ({ ...draft, name: "Manual correction" }));
      await ui.editor().flush();
    });
    expect(ui.editor().project?.name).toBe("Manual correction");
    await click(requiredButton(dialog, i18n.t("idea09.skip")));
    await click(requiredButton(dialog, i18n.t("uxboundary.select", { word: "No", speaker: "Хлоя" })));
    const move = i18n.t("uxboundary.assign", { word: "No", speaker: "Борис" });
    failWrites = 1;
    await click(requiredButton(dialog, move));
    expect(ui.editor().project?.lines[1].words.map((item) => item.text)).toEqual(["да", "No"]);
    expect(ui.editor().project?.lines[2].text).toBe("wait");
    await act(async () => { await ui.editor().flush(); });
    expect(ui.editor().error).toContain("offline");
    expect(ui.editor().project?.name).toBe("Manual correction");
    expect(ui.editor().project?.fixes).toEqual(makeProject().fixes);
    expect(ui.editor().project?.lines[1].words.map((item) => item.text)).toEqual(["да", "No"]);

    await act(async () => { await ui.editor().flush(); });
    expect(ui.editor().error).toBeNull();
    expect(writes.at(-1)?.name).toBe("Manual correction");
    expect(writes.at(-1)?.lines[1].words.map((item) => item.text)).toEqual(["да", "No"]);

    await act(async () => {
      ui.editor().undo();
      await ui.editor().flush();
    });
    expect(ui.editor().project?.name).toBe("Manual correction");
    expect(ui.editor().project?.lines.map((item) => item.text)).toEqual(makeProject().lines.map((item) => item.text));
  });

  it.each([
    { lang: "en", yes: "yes", no: "No" },
    { lang: "ru", yes: "да", no: "нет" },
  ])("handles the yes/no transition in $lang through the mounted controls", async ({ lang, yes, no }) => {
    await i18n.changeLanguage(lang);
    saved = makeProject({
      lines: [
        line("l0", "a", [word("Hello", 0, 0.4), word("there", 0.45, 0.9)]),
        line("l1", "b", [word(yes, 0.95, 1.2)]),
        line("l2", "c", [word(no, 1.15, 1.4), word("wait", 1.45, 1.8)]),
        makeProject().lines[3],
        makeProject().lines[4],
      ],
    });
    const ui = await openDialog();
    expect(ui.dialog.textContent).toContain(i18n.t("idea09.title"));
    await click(requiredButton(ui.dialog, i18n.t("idea09.next")));
    expect(ui.dialog.textContent).toContain(i18n.t("idea09.reason_overlap"));
    await click(requiredButton(ui.dialog, i18n.t("uxboundary.select", { word: no, speaker: "Хлоя" })));
    await click(requiredButton(ui.dialog, i18n.t("uxboundary.assign", { word: no, speaker: "Борис" })));
    expect(ui.editor().project?.lines[1].speaker).toBe("b");
    expect(ui.editor().project?.lines[1].words.map((item) => item.text)).toEqual([yes, no]);
    expect(ui.editor().project?.lines[2].speaker).toBe("c");
    expect(ui.editor().project?.lines[2].words).toEqual([word("wait", 1.45, 1.8)]);
  });

  it("shows profile similarity as a lead only and never initiates profile saving", async () => {
    saved = makeProject({ lines: [longLeft(), longRight()] });
    const remember = vi.spyOn(listenApi, "speakerRemember");
    const matches: Record<string, SpeakerMatch> = {
      a: { speaker: "a", name: "Анна", best: { name: "Shared voice", kind: "voice", score: 0.72, same: false } },
      b: { speaker: "b", name: "Борис", best: { name: "Shared voice", kind: "voice", score: 0.74, same: false } },
    };
    const ui = await openDialog({ matches, threshold: 0.75 });
    expect(ui.dialog.textContent).toContain(i18n.t("idea09.reason_similar_profile"));
    expect(ui.dialog.textContent).toContain("Shared voice");
    expect(ui.dialog.textContent).toContain(i18n.t("idea09.profileNotProof"));
    await click(requiredButton(ui.dialog, i18n.t("idea09.markUncertain", { word: "lengthy" })));
    expect(ui.editor().project?.speakers).toEqual(saved.speakers);
    expect(remember).not.toHaveBeenCalled();
  });
});

function ToggleHost(props: { onEditor: (editor: ReturnType<typeof useListenProject>) => void; onClose: () => void }) {
  const editor = useListenProject("p");
  const [open, setOpen] = useState(false);
  useLayoutEffect(() => { props.onEditor(editor); });
  return createElement("div", null,
    createElement("button", {
      id: "boundary-opener",
      type: "button",
      onClick: () => setOpen(true),
    }, "open boundary dialog"),
    open && editor.project
      ? createElement(SpeakerBoundary, {
        pid: "p",
        editor,
        hiddenSpeakers: EMPTY_HIDDEN,
        onClose: () => { props.onClose(); setOpen(false); },
      })
      : null);
}

it("restores focus on close and closes the standard dialog with Escape", async () => {
  let latest: ReturnType<typeof useListenProject> | null = null;
  const onClose = vi.fn();
  const mounted = await mount(createElement(ToggleHost, {
    onEditor: (editor) => { latest = editor; },
    onClose,
  }));
  for (let attempt = 0; attempt < 8 && !(latest as ReturnType<typeof useListenProject> | null)?.project; attempt++) await settle();
  expect((latest as ReturnType<typeof useListenProject> | null)?.project).toBeTruthy();
  const opener = mounted.container.querySelector<HTMLButtonElement>("#boundary-opener")!;
  opener.focus();
  await click(opener);
  const dialog = mounted.container.querySelector("dialog");
  expect(dialog).toBeTruthy();
  await click(requiredButton(dialog!, i18n.t("idea09.close")));
  expect(onClose).toHaveBeenCalledTimes(1);
  expect(document.activeElement).toBe(opener);

  opener.focus();
  await click(opener);
  const reopened = mounted.container.querySelector("dialog")!;
  await act(async () => {
    window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  });
  expect(onClose).toHaveBeenCalledTimes(2);
  expect(reopened.isConnected).toBe(false);
  expect(document.activeElement).toBe(opener);
});

it("keeps a saved mark attached to the exact word through the real ListenEditor split action", async () => {
  saved = makeProject();
  saved.speaker_marks = [{
    generation: 3, line_id: "l0", word_index: 1, start: 0.45, end: 0.9,
    kind: "together", other_speaker: "b",
  }];
  const { default: ListenEditor } = await import("../src/components/listening/ListenEditor");
  const onBack = vi.fn();
  const mounted = await mount(createElement(ListenEditor, { pid: "p", onBack, onOpen: vi.fn() }));
  for (let attempt = 0; attempt < 8 && !mounted.container.querySelector('[data-token="1"]'); attempt++) await settle();
  const root = mounted.container;
  const token = root.querySelector<HTMLElement>('[data-token="1"]')!;
  expect(token).toBeTruthy();

  await click(requiredButton(root, i18n.t("idea09.title")));
  const dialog = root.querySelector("dialog")!;
  expect(dialog.textContent).toContain(i18n.t("idea09.title"));
  expect(dialog.textContent).toContain(i18n.t("idea09.markedTogether"));
  await click(requiredButton(dialog, i18n.t("idea09.close")));

  vi.spyOn(document, "elementFromPoint").mockReturnValue(token);
  await act(async () => {
    token.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, button: 0 }));
  });
  await click(requiredButton(root, i18n.t("listen.split")));
  const back = requiredButton(root, i18n.t("listen.back"));
  await act(async () => {
    back.click();
    await Promise.resolve();
    await Promise.resolve();
  });
  expect(onBack).toHaveBeenCalled();
  expect(writes).toHaveLength(1);
  expect(writes[0].lines[1].words[0]).toMatchObject({ text: "there", start: 0.45, end: 0.9 });
  expect(writes[0].speaker_marks).toEqual([{
    generation: 3,
    line_id: writes[0].lines[1].id,
    word_index: 0,
    start: 0.45,
    end: 0.9,
    kind: "together",
    other_speaker: "b",
  }]);
  expect(writes[0].fixes).toEqual(makeProject().fixes);
});

it("undoes a saved boundary mark in one command without losing other corrections", async () => {
  saved = makeProject();
  saved.lines[0].words[0].cut = true;
  const { default: ListenEditor } = await import("../src/components/listening/ListenEditor");
  const mounted = await mount(createElement(ListenEditor, { pid: "p", onBack: vi.fn(), onOpen: vi.fn() }));
  for (let attempt = 0; attempt < 8 && !mounted.container.querySelector('[data-token="1"]'); attempt++) await settle();
  const root = mounted.container;
  await click(requiredButton(root, i18n.t("idea09.title")));
  const dialog = root.querySelector("dialog")!;
  vi.useFakeTimers();
  await click(requiredButton(dialog, i18n.t("idea09.markTogether", { word: "there" })));
  await click(requiredButton(dialog, i18n.t("idea09.close")));
  await act(async () => { await vi.advanceTimersByTimeAsync(600); });
  vi.useRealTimers();
  expect(writes).toHaveLength(1);
  expect(writes[0].speaker_marks).toHaveLength(1);

  await click(requiredButton(root, i18n.t("speech.undo")));
  for (let attempt = 0; attempt < 8 && writes.length < 2; attempt++) await settle();
  expect(writes).toHaveLength(2);
  expect(writes[1].speaker_marks).toEqual([]);
  expect(writes[1].lines[0].words[0].cut).toBe(true);
  expect(writes[1].fixes).toEqual(makeProject().fixes);
});

describe("idea09 locale branch", () => {
  it("has the same keys and variables in all six languages", () => {
    const reference = idea09.en.idea09 as Record<string, string>;
    const keys = Object.keys(reference).sort();
    const variables = (value: string) => Array.from(value.matchAll(/\{\{([^}]+)\}\}/g), (match) => match[1]).sort();
    for (const lang of LANGS) {
      const tree = idea09[lang].idea09 as Record<string, string>;
      expect(Object.keys(tree).sort()).toEqual(keys);
      for (const key of keys) {
        expect(variables(tree[key]), `${lang}:${key}`).toEqual(variables(reference[key]));
      }
    }
    expect(idea09.en.idea09.title).not.toBe(idea09.ru.idea09.title);
    expect(i18n.getFixedT("fr")("idea09.title")).toBe(idea09.fr.idea09.title);
  });
});
