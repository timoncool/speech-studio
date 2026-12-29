// @vitest-environment happy-dom
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import Transcript from "../src/components/listening/Transcript";
import { activeToken, mergeNext, splitLine, toggleCut, tokensOf, type ListenLine } from "../src/lib/listen";
import { findTranscriptWordMatches } from "../src/lib/transcriptFuzzy";

vi.hoisted(() => {
  vi.stubGlobal("fetch", async (url: string, init: RequestInit) => {
    if (url !== "/settings/ui-lang" || init.method !== "PUT") throw new Error(`Unexpected fetch: ${url}`);
    return new Response(null, { status: 204 });
  });
});
vi.mock("react-i18next", async importOriginal => ({
  ...await importOriginal<typeof import("react-i18next")>(),
  useTranslation: () => ({ t: (key: string) => key }),
}));
vi.mock("../src/lib/api", () => ({ BASE: "" }));
vi.mock("../src/components/Hint", () => ({ Tip: () => null }));

function line(text: string, words = [...text]): ListenLine {
  return {
    id: "l0", speaker: "2", start: 1, end: words.length + 1, text,
    words: words.map((text, index) => ({ text, start: index + 1, end: index + 2, cut: false })),
    approx: false, hidden: false, flag: null, evidence: null,
  };
}

let container: HTMLElement;
let root: Root;
beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  container = document.createElement("div");
  document.body.appendChild(container);
  root = createRoot(container);
});

afterEach(() => {
  act(() => root.unmount());
  container.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function mount(row: ListenLine, query = "图") {
  const lines = [{ ...line("隐藏"), hidden: true, id: "hidden" }, row];
  const tokens = tokensOf(lines);
  const matches = findTranscriptWordMatches(tokens.map(token => token.text), query).spans;
  const onSelection = vi.fn();
  const onSeek = vi.fn();
  act(() => root.render(createElement(Transcript, {
    lines, tokens, speakers: { "2": "Speaker" }, hiddenSpeakers: new Set<string>(),
    time: 6, playing: false, activeIndex: activeToken(tokens, 6),
    selection: { anchor: 1, focus: 1 }, onSelection, matches, currentMatch: 0, onSeek,
    onPlayLine: vi.fn(), onSpeaker: vi.fn(), onText: vi.fn(), onHide: vi.fn(),
    onMerge: vi.fn(), onToggleCut: vi.fn(), onSplit: vi.fn(), newSpeakerLabel: "New",
  })));
  const paragraph = container.querySelector("p")!;
  const nodes = Array.from(paragraph.querySelectorAll<HTMLElement>("[data-token]"));
  return { paragraph, nodes, onSelection, onSeek };
}

function render(row: ListenLine) {
  const { paragraph, nodes, onSelection, onSeek } = mount(row);
  expect(nodes.map(node => Number(node.dataset.token))).toEqual(row.words.map((_, i) => i));
  expect(nodes.map(node => node.textContent)).toEqual(row.words.map(word => word.text));
  return { paragraph, nodes, onSelection, onSeek };
}

it.each([
  ["going", "go"], ["дача", "да"], ["图书", "图"], ["Go", "Go"], ["да", "да"], ["图", "图"],
].flatMap(([note, word]) => [true, false].map(prefix => ({ note, word, prefix }))))(
  "targets only the timed $word beside $note (prefix: $prefix)", ({ note, word, prefix }) => {
    const plain = { ...line(note, []), id: "plain" };
    const timed = line(word, [word]);
    timed.words[0].cut = true;
    const merged = mergeNext(prefix ? [plain, timed] : [timed, plain], 0);
    const { paragraph, nodes, onSelection, onSeek } = mount(merged[0], word);
    expect(nodes).toHaveLength(1);
    const node = nodes[0];
    expect(node.dataset.token).toBe("0");
    expect(node.textContent).toBe(word);
    expect(node.className).toContain("line-through");
    expect(node.className).toContain("warn)_45%");
    expect(paragraph.textContent).toBe(merged[0].text);
    expect(node.previousSibling?.textContent ?? "").toBe(prefix ? merged[0].text.slice(0, -word.length) : "");
    const hit = vi.spyOn(document, "elementFromPoint").mockReturnValue(node.parentElement);
    paragraph.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, button: 0 }));
    expect(onSeek).not.toHaveBeenCalled();
    hit.mockReturnValue(node);
    node.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, button: 0 }));
    expect(onSelection).toHaveBeenCalledWith({ anchor: 0, focus: 0 });
    expect(onSeek).toHaveBeenCalledWith(timed.words[0].start);
    const reopened = mount(JSON.parse(JSON.stringify(merged[0])), word);
    expect(reopened.paragraph.textContent).toBe(merged[0].text);
    if (note === word || word === "图") {
      expect(reopened.nodes).toHaveLength(0);
      expect(reopened.paragraph.querySelector(".line-through")).toBeNull();
      hit.mockReturnValue(reopened.paragraph);
      reopened.paragraph.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, button: 0 }));
      expect(reopened.onSeek).not.toHaveBeenCalled();
      expect(reopened.onSelection).not.toHaveBeenCalled();
    } else {
      expect(reopened.nodes).toHaveLength(1);
      expect(reopened.nodes[0].previousSibling?.textContent ?? "").toBe(prefix ? note + " " : "");
      expect(reopened.nodes[0].className).toContain("line-through");
      expect(reopened.nodes[0].className).toContain("warn)_45%");
      hit.mockReturnValue(reopened.nodes[0]);
      reopened.nodes[0].dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, button: 0 }));
      expect(reopened.onSeek).toHaveBeenCalledWith(timed.words[0].start);
    }
  },
);

it("keeps Han tokens adjacent and interactive after a hidden row", () => {
  const row = line("河边的图书馆");
  row.words[2].cut = true;
  const { paragraph, nodes, onSelection, onSeek } = render(row);
  expect(paragraph.textContent).toBe("河边的图书馆");
  expect(nodes[0].parentElement!.nextSibling).toBe(nodes[1].parentElement);
  for (const node of nodes.slice(0, 2)) {
    for (const element of [node, node.parentElement!]) {
      expect(element.className).not.toMatch(/(?:^|\s)(?:[pm][xlrse]?|gap-x|space-x)-/);
      expect(element.style.cssText).not.toMatch(/padding|margin|gap/);
    }
  }
  expect(nodes[1].className).toContain("accent)_28%");
  expect(nodes[2].classList.contains("line-through")).toBe(true);
  expect(nodes[3].className).toContain("warn)_45%");
  expect(nodes[4].className).not.toContain("warn");
  expect(nodes[5].className).toContain("color-on-accent");

  vi.spyOn(document, "elementFromPoint").mockReturnValue(nodes[4]);
  nodes[4].dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, button: 0 }));
  expect(onSelection).toHaveBeenCalledWith({ anchor: 4, focus: 4 });
  expect(onSeek).toHaveBeenCalledWith(row.words[4].start);
  nodes[4].dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, button: 0, shiftKey: true }));
  expect(onSelection).toHaveBeenLastCalledWith({ anchor: 1, focus: 4 });
  expect(onSeek).toHaveBeenCalledTimes(1);
  paragraph.dispatchEvent(new KeyboardEvent("keydown", { bubbles: true, key: "ArrowRight" }));
  expect(onSeek).toHaveBeenLastCalledWith(row.words[2].start);
});

it.each([
  { text: "𠀀「カレー、かな。」", words: [..."𠀀「カレー、かな。」"] },
  { text: "你好Open Studio 你好", words: ["你", "好", "Open", "Studio", "你", "好"] },
  { text: "看GoGo Go 3.14!", words: ["看", "Go", "Go", "Go", "3", ".", "14", "!"] },
  { text: "Привет, мир!", words: ["Привет", ",", "мир", "!"] },
  { text: "Hello (New York).", words: ["Hello", "(", "New", "York", ")", "."] },
  { text: "河", words: ["河"] },
  { text: "", words: [] },
])("renders and reconstructs $text", ({ text, words }) => {
  const row = line(text, words);
  expect(render(row).paragraph.textContent).toBe(text);
  const split = splitLine([row], 0, 1);
  if (words.length <= 1) {
    expect(split).toEqual([row]);
    return;
  }
  expect(split.map(part => part.text)).toEqual([words[0], text.slice(words[0].length).trimStart()]);
  expect(mergeNext(split, 0)[0].text).toBe(text);
});

it("repairs spaced Han and punctuation without changing word data or timing", () => {
  const row = line("河 边 的 图 书 馆 。", [..."河边的图书馆。"]);
  row.words[3].cut = true;
  const original = structuredClone(row);
  expect(render(row).paragraph.textContent).toBe("河边的图书馆。");
  const split = splitLine([row], 0, 3);
  expect(split.map(({ text, start, end, speaker }) => ({ text, start, end, speaker }))).toEqual([
    { text: "河边的", start: 1, end: 4, speaker: "2" },
    { text: "图书馆。", start: 4, end: 8, speaker: "2" },
  ]);
  expect(split.flatMap(part => part.words)).toEqual(original.words);
  expect(mergeNext(split, 0)).toEqual([{ ...original, text: "河边的图书馆。" }]);
  expect(row).toEqual(original);
});

it.each([
  { text: "你好Open Studio 你好", words: ["你", "好", "Open", "Studio", "你", "好"] },
  { text: "看GoGo Go 3.14!", words: ["看", "Go", "Go", "Go", "3", ".", "14", "!"] },
  { text: "GoGo", words: ["Go", "Go"] },
  { text: "Go Go", words: ["Go", "Go"] },
].flatMap(({ text, words }) => words.slice(1).map((_, i) => ({ text, words, at: i + 1 }))))(
  "restores $text after splitting at $at", ({ text, words, at }) => {
    const row = line(text, words);
    const original = structuredClone(row);
    const split = splitLine([row], 0, at);
    expect(split).toHaveLength(2);
    expect(mergeNext(split, 0)).toEqual([original]);
    expect(mergeNext(structuredClone(split), 0)).toEqual([original]);
  },
);

it("joins independently timed decimal fragments", () => {
  expect(mergeNext([line("3."), line("14")], 0)[0].text).toBe("3.14");
});

it("shows untimed text without inventing tokens", () => {
  expect(render(line("hello", [])).paragraph.textContent).toBe("hello");
});

it("joins untimed text without creating tokens", () => {
  expect(mergeNext([line("河", []), line("边", [])], 0)[0]).toMatchObject({ text: "河边", words: [] });
  expect(mergeNext([line("Hello", []), line("world", [])], 0)[0].text).toBe("Hello world");
});

it.each([
  { prefix: true, note: "你好", word: "world", pair: "你好world", full: "你好world world" },
  { prefix: false, note: "你好", word: "world", pair: "world你好", full: "world你好world" },
  { prefix: true, note: "Привет", word: "мир", pair: "Привет мир", full: "Привет мир мир" },
  { prefix: false, note: "New York", word: "Hello", pair: "Hello New York", full: "Hello New York Hello" },
])("keeps untimed text in $full across edits and reload", ({ prefix, note, word, pair, full }) => {
  const plain = { ...line(note, []), id: "plain" };
  const timed = line(word, [word]);
  timed.words[0].cut = true;
  const last = { ...line(word, [word]), id: "last", start: 4, end: 5,
    words: [{ text: word, start: 4, end: 5, cut: false }] };
  const rows = prefix ? [plain, timed, last] : [timed, plain, last];
  const original = structuredClone(rows);
  const once = mergeNext(rows, 0);
  expect(render(once[0]).paragraph.textContent).toBe(pair);
  const twice = mergeNext(JSON.parse(JSON.stringify(once)), 0);
  const reopened = JSON.parse(JSON.stringify(twice));
  expect(reopened[0]).toMatchObject({ text: full, words: original.flatMap(row => row.words), speaker: rows[0].speaker });
  expect(render(reopened[0]).paragraph.textContent).toBe(full);
  const split = splitLine(reopened, 0, 1);
  expect(split).toHaveLength(2);
  expect(mergeNext(structuredClone(split), 0)).toEqual(twice);
  expect(rows).toEqual(original);
});

it("keeps search and clicks on timed words only across an untimed gap", () => {
  const rows = mergeNext(mergeNext([line("河边"), line("说明", []), line("图")], 0), 0);
  const { paragraph, nodes, onSeek, onSelection } = render(rows[0]);
  expect(paragraph.textContent).toBe("河边说明图");
  expect(nodes).toHaveLength(3);
  expect(nodes[2].className).toContain("warn)_45%");
  const hit = vi.spyOn(document, "elementFromPoint").mockReturnValue(paragraph);
  paragraph.dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, button: 0 }));
  expect(onSeek).not.toHaveBeenCalled();
  hit.mockReturnValue(nodes[2]);
  nodes[2].dispatchEvent(new PointerEvent("pointerdown", { bubbles: true, button: 0 }));
  expect(onSelection).toHaveBeenCalledWith({ anchor: 2, focus: 2 });
  expect(onSeek).toHaveBeenCalledWith(rows[0].words[2].start);
});

it("preserves every occurrence when untimed text repeats a timed word", () => {
  const once = mergeNext([line("Go", []), line("Go", ["Go"]), line("Go", ["Go"])], 0);
  const live = mergeNext(once, 0);
  const split = splitLine(live, 0, 1);
  expect(split.map(row => row.text)).toEqual(["Go Go", "Go"]);
  expect(render(split[0]).nodes[0].previousSibling?.textContent).toBe("Go ");
  expect(render(mergeNext(split, 0)[0]).nodes[0].previousSibling?.textContent).toBe("Go ");
  const twice = mergeNext(JSON.parse(JSON.stringify(once)), 0);
  const { paragraph, nodes } = mount(twice[0], "Go");
  expect(paragraph.textContent).toBe("Go Go Go");
  expect(nodes).toHaveLength(1);
  expect(nodes[0].parentElement?.previousSibling?.textContent).toBe("Go Go");
  expect(tokensOf(twice).map(token => token.word)).toEqual([1]);
  expect(toggleCut(twice, tokensOf(twice), 0, 0)[0].words.map(word => word.cut)).toEqual([false, true]);
  expect(mergeNext(splitLine(twice, 0, 1), 0)).toEqual(twice);
});
