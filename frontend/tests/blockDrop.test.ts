import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { applyBlockDrop, currentPointerDrop } from "../src/components/speech/blockDrop";
import { rowId, SCROLLER } from "../src/components/speech/blockRows";
import { emptyBlock } from "../src/lib/blockEdits";
import type { SpeechProject } from "../src/lib/speech";

vi.mock("../src/lib/mcpBridge", () => ({ flash: vi.fn() }));
vi.mock("../src/lib/engines", () => ({ isCloudEngine: vi.fn() }));
vi.mock("../src/lib/api", () => ({ api: {} }));

function book(...chapters: string[][]): SpeechProject {
  return {
    kind: "speech", version: 1, name: "Book", created: 0, cast: {}, dictionary: [],
    settings: {
      engine: "higgs", lang: "ru", voice: null,
      params: { temperature: 1, top_k: 50, top_p: 0.95, seed_mode: "fixed", seed: 1, max_tokens: 0, steps: 8, speed: 1 },
      pause_same_ms: 300, pause_switch_ms: 600, loudness: "video",
      qc: { asr_check: false, strictness: "normal", takes: 1, similarity: false },
      auto_stress: true, normalize: true, normalize_off: [], timeline: false, max_stretch: 1.25,
      lead_into_silence: true, room_tone: false, breaths: false, continuation: false, tidy_pauses: true,
      level_pieces: true, cloud_model: "", cloud_voice: "", cloud_values: {},
    },
    chapters: chapters.map((ids, i) => ({
      id: String(i), title: String(i), blocks: ids.map((id) => emptyBlock(id, "Narrator", "Same text")),
    })),
  };
}

const order = (project: SpeechProject) => project.chapters.map((chapter) => chapter.blocks.map((block) => block.id));

describe("applying a drop to the current project", () => {
  it("moves the full selection down in book order, including filtered blocks, without copying takes", () => {
    const project = book(["a", "b"], ["c", "d", "e"], ["f", "g"]);
    const [first, second, third] = project.chapters;
    const [a, b] = first.blocks;
    const d = second.blocks[1];
    b.hidden = true;
    b.active = 7;
    b.takes.push({
      n: 7, file: "b.wav", duration: 3, seed: 1, temperature: 1, key: "take", created: 1, source: "higgs",
      synth_secs: 1, retried: [], qc: null, cost: null, estimate: null, text: b.text, direction: "",
      fit_stretch: 1, fit_lead: 0, fit_over: false,
    });
    const take = b.takes[0];
    const original = structuredClone([a, b, d]);
    expect(applyBlockDrop(project, "a", "f", ["d", "b", "removed", "a", "b"])).toBe(project);
    expect(order(project)).toEqual([[], ["c", "e"], ["f", "a", "b", "d", "g"]]);
    expect(project.chapters[0]).toBe(first);
    expect(third.blocks.slice(1, 4)).toEqual(original);
    expect(third.blocks[1]).toBe(a);
    expect(third.blocks[2]).toBe(b);
    expect(third.blocks[3]).toBe(d);
    expect(b.takes[0]).toBe(take);
  });

  it("inserts before the target going up even when the selection straddles it", () => {
    const project = book(["a", "b", "c"], ["d", "e", "f"]);
    expect(applyBlockDrop(project, "e", "c", ["e", "a", "d"])).toBe(project);
    expect(order(project)).toEqual([["b", "a", "d", "e", "c"], ["f"]]);
  });

  it("moves only the unselected active row past the selected target", () => {
    const project = book(["a", "b", "c", "d"]);
    expect(applyBlockDrop(project, "b", "c", ["a", "c"])).toBe(project);
    expect(order(project)).toEqual([["a", "c", "b", "d"]]);
  });

  it.each([
    { active: "a", target: "lost", selected: ["a", "c"] },
    { active: "lost", target: "b", selected: ["lost", "c"] },
    { active: "c", target: "c", selected: [] },
    { active: "a", target: "c", selected: ["c", "a"] },
  ])("leaves every array intact on a stale or no-op drop $active -> $target", ({ active, target, selected }) => {
    const project = book(["a", "b"], ["c", "lost"]);
    project.chapters[1].blocks.pop();
    const before = structuredClone(project);
    const chapters = project.chapters;
    const arrays = chapters.map((chapter) => chapter.blocks);
    expect(applyBlockDrop(project, active, target, selected)).toBeNull();
    expect(project).toEqual(before);
    expect(project.chapters).toBe(chapters);
    arrays.forEach((blocks, i) => expect(project.chapters[i].blocks).toBe(blocks));
  });
});

describe("the final pointer collision", () => {
  let host: HTMLElement;
  let list: HTMLElement;
  let source: HTMLElement;
  let target: HTMLElement;
  const hits = vi.fn<(x: number, y: number) => Element[]>();
  const originalHits = Object.getOwnPropertyDescriptor(document, "elementsFromPoint");
  const drop = (y: number, intendedY = y, x = 100) =>
    currentPointerDrop(document, "active", "target", { x, y }, intendedY);

  function row(parent: HTMLElement, id: string) {
    const element = document.createElement("div");
    element.id = rowId(id);
    parent.appendChild(element);
    return element;
  }

  beforeEach(() => {
    host = document.body.appendChild(document.createElement("div"));
    list = host.appendChild(document.createElement("div"));
    list.setAttribute(SCROLLER, "");
    source = row(list, "active");
    target = row(list, "target");
    vi.spyOn(list, "getBoundingClientRect").mockReturnValue(new DOMRect(20, 50, 400, 400));
    vi.spyOn(source, "getBoundingClientRect").mockReturnValue(new DOMRect(20, 100, 400, 60));
    vi.spyOn(target, "getBoundingClientRect").mockReturnValue(new DOMRect(20, 200, 400, 60));
    hits.mockReturnValue([target, list]);
    Object.defineProperty(document, "elementsFromPoint", { configurable: true, value: hits });
  });

  afterEach(() => {
    host.remove();
    vi.restoreAllMocks();
    hits.mockReset();
    if (originalHits) Object.defineProperty(document, "elementsFromPoint", originalHits);
    else Reflect.deleteProperty(document, "elementsFromPoint");
  });

  it("rejects a placeholder, a detached target and a target outside the list", () => {
    target.setAttribute("data-cold-block", "");
    expect(drop(220)).toBe(false);
    target.removeAttribute("data-cold-block");
    target.remove();
    expect(drop(220)).toBe(false);
    host.appendChild(target);
    expect(drop(220)).toBe(false);
  });

  it("bounds the pointer by the list and window and rejects non-finite input", () => {
    expect(drop(220, 220, 19)).toBe(false);
    expect(drop(220, 220, 420)).toBe(false);
    expect(drop(49, 220)).toBe(false);
    expect(drop(450, 220)).toBe(false);
    expect(drop(NaN, 220)).toBe(false);
    expect(drop(220, NaN)).toBe(false);
    expect(drop(220, 220, NaN)).toBe(false);
    vi.mocked(list.getBoundingClientRect).mockReturnValue(new DOMRect(-100, -100, window.innerWidth + 200, window.innerHeight + 200));
    expect(drop(-1, 220)).toBe(false);
    expect(drop(window.innerHeight, 220)).toBe(false);
    expect(drop(220, 220, window.innerWidth)).toBe(false);
  });

  it("rechecks the visible slot after scroll, even within tolerance of the viewport edge", () => {
    expect(currentPointerDrop(document, "active", "target", { x: 100, y: 220 })).toBe(true);
    vi.mocked(target.getBoundingClientRect).mockReturnValue(new DOMRect(20, 350, 400, 60));
    expect(drop(220)).toBe(false);
    expect(drop(380)).toBe(true);
    vi.mocked(target.getBoundingClientRect).mockReturnValue(new DOMRect(20, 450, 400, 60));
    expect(drop(449)).toBe(false);
    vi.mocked(target.getBoundingClientRect).mockReturnValue(new DOMRect(20, -10, 400, 60));
    expect(drop(51)).toBe(false);
    vi.mocked(target.getBoundingClientRect).mockReturnValue(new DOMRect(420, 200, 400, 60));
    expect(drop(220)).toBe(false);
  });

  it("uses the original grab offset and ignores the sortable transform, not the pointer hit coordinates", () => {
    target.style.transformOrigin = "0px 0px";
    target.style.transform = "matrix(1, 0, 0, 1, 0, 100)";
    vi.mocked(target.getBoundingClientRect).mockReturnValue(new DOMRect(20, 300, 400, 60));
    expect(drop(310)).toBe(false);
    expect(drop(310, 210)).toBe(true);
    expect(hits).toHaveBeenCalledWith(100, 310);
    vi.mocked(source.getBoundingClientRect).mockReturnValue(new DOMRect(20, -700, 400, 1000));
    expect(drop(310, 210)).toBe(true);
    expect(drop(210, 310)).toBe(false);
  });

  it("allows a nearby chapter gap with a tolerance of one third of the slot, clamped to 12–40px", () => {
    hits.mockReturnValue([list]);
    expect(drop(180)).toBe(true);
    expect(drop(179)).toBe(false);
    expect(drop(280)).toBe(true);
    expect(drop(281)).toBe(false);
    vi.mocked(target.getBoundingClientRect).mockReturnValue(new DOMRect(20, 200, 400, 18));
    expect(drop(188)).toBe(true);
    expect(drop(187)).toBe(false);
    vi.mocked(target.getBoundingClientRect).mockReturnValue(new DOMRect(20, 200, 400, 900));
    expect(drop(440)).toBe(true);
    expect(drop(160)).toBe(true);
    expect(drop(159)).toBe(false);
  });

  it("checks the first other row under the active row, ignoring decoration and foreign lists", () => {
    const overlay = source.appendChild(document.createElement("span"));
    const decoration = list.appendChild(document.createElement("div"));
    const other = host.appendChild(document.createElement("div"));
    other.setAttribute(SCROLLER, "");
    const foreign = row(other, "foreign");
    foreign.setAttribute("data-cold-block", "");
    const cold = row(list, "cold");
    cold.setAttribute("data-cold-block", "");
    const placeholder = cold.appendChild(document.createElement("div"));
    const neighbor = row(list, "neighbor");
    hits.mockReturnValue([overlay, source, decoration, foreign, placeholder, target, list]);
    expect(drop(220)).toBe(false);
    hits.mockReturnValue([overlay, source, decoration, foreign, neighbor, placeholder, list]);
    expect(drop(190)).toBe(true);
  });
});
