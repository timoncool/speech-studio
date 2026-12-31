import { act } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ProjectTimeline from "../src/components/speech/ProjectTimeline";
import { FLAT_MIX, speechApi, type TimelineBlock } from "../src/lib/speech";
import { mount } from "./support/mounted";

vi.mock("react-i18next", async original => ({
  ...await original<typeof import("react-i18next")>(),
  useTranslation: () => ({ t: (key: string) => key, i18n: { resolvedLanguage: "en" } }),
}));

const row = (block: string, start: number, end: number): TimelineBlock => ({
  block, start, end, speaker: "Ann", voiced: false, overlap: null, cut_previous: false,
  prev: null, take: null, take_secs: null, cut: null, mix: FLAT_MIX,
  forecast: { source: "table", seconds: end - start, samples: 0 },
});
const jump = vi.fn();
const change = vi.fn();
function timeline(refresh = 1, pid = "p") {
  return <ProjectTimeline pid={pid} refresh={refresh} tracks={[]} speakers={["Ann"]} cueTimed
    tintOf={() => "blue"} textOf={id => id} onChoose={vi.fn()} onJump={jump} onMontage={change}
    onPlay={vi.fn()} onTrackClip={vi.fn()} onTrack={vi.fn()} onAddFiles={vi.fn()} onMusic={vi.fn()}
    onPlayMedia={vi.fn()} onClose={vi.fn()} />;
}

let viewport: HTMLElement;
let resize: (width: number) => Promise<void>;
beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class {
    callback: ResizeObserverCallback;
    constructor(callback: ResizeObserverCallback) { this.callback = callback; }
    observe(element: HTMLElement) {
      viewport = element;
      resize = async width => {
        await act(async () => this.callback([{
          target: element, contentRect: new DOMRect(0, 0, width, 100),
          borderBoxSize: [], contentBoxSize: [], devicePixelContentBoxSize: [],
        }], this));
      };
    }
    unobserve() {}
    disconnect() {}
  });
  vi.spyOn(speechApi, "timeline").mockResolvedValue({ blocks: [row("one", 0, 2), row("two", 2, 4)] });
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.clearAllMocks();
});

const clip = (id: string) => viewport.querySelector<HTMLButtonElement>(`button[aria-label$="${id}"]`)!;
const click = (button: HTMLButtonElement) => act(async () => button.click());

it("fits two replies, keeps manual scale, focus and scroll across resizes and saves, and resets on demand or project change", async () => {
  const { container, rerender } = await mount(timeline());
  await resize(840);
  expect(clip("one").style.width).toBe("400px");
  expect(clip("two").style.left).toBe("400px");
  await resize(1040);
  await resize(1040);
  expect(clip("one").style.width).toBe("500px");
  const plus = container.querySelector<HTMLButtonElement>('[aria-label="timeline.zoomIn"]')!;
  plus.focus();
  await click(plus);
  viewport.scrollLeft = 280;
  await resize(840);
  vi.mocked(speechApi.timeline).mockResolvedValue({ blocks: [row("one", 0, 2), row("two", 2, 8)] });
  await rerender(timeline(2));
  expect(clip("two").style.left).toBe("1000px");
  expect(viewport.scrollLeft).toBe(280);
  expect(document.activeElement).toBe(plus);
  await click(Array.from(container.querySelectorAll("button")).find(button => button.textContent === "uxtimeline.fit")!);
  expect(viewport.scrollLeft).toBe(0);
  expect(clip("two").style.left).toBe("200px");
  await click(plus);
  await rerender(timeline(3, "next"));
  await resize(840);
  expect(clip("two").style.left).toBe("200px");
});

it("anchors wheel zoom to the time under the cursor including scroll and the lane offset", async () => {
  await mount(timeline());
  await resize(840);
  vi.spyOn(viewport, "getBoundingClientRect").mockReturnValue(new DOMRect(150, 0, 840, 100));
  for (const x of [200, 300]) {
    const seconds = (viewport.scrollLeft + x) / (parseFloat(clip("two").style.left) / 2);
    const event = Object.assign(new MouseEvent("wheel", { ctrlKey: true, clientX: 150 + x, cancelable: true }), { deltaY: -1 });
    await act(async () => { viewport.dispatchEvent(event); });
    expect(event.defaultPrevented).toBe(true);
    expect((viewport.scrollLeft + x) / (parseFloat(clip("two").style.left) / 2)).toBeCloseTo(seconds);
  }
  expect(clip("two").style.left).toBe("1600px");
});

it("keeps zero duration finite with no zoom or invented time", async () => {
  vi.mocked(speechApi.timeline).mockResolvedValue({ blocks: [] });
  const { container } = await mount(timeline());
  await resize(840);
  expect(viewport.textContent).toBe("0:00");
  expect(container.querySelector<HTMLButtonElement>('[aria-label="timeline.zoomIn"]')!.disabled).toBe(true);
});

it("bounds the canvas, visible ruler and waveform for a very long take", async () => {
  const end = 360000;
  vi.mocked(speechApi.timeline).mockResolvedValue({ blocks: [{ ...row("long", 0, end), voiced: true, take: "long.wav", take_secs: end }] });
  vi.spyOn(speechApi, "takePeaks").mockResolvedValue({ secs: end, per_second: 1, peaks: Array(end).fill(0.5) });
  const { container } = await mount(timeline());
  await resize(1040);
  expect(viewport.firstElementChild).toHaveProperty("style.width", "1040px");
  await click(Array.from(container.querySelectorAll("button")).find(button => button.textContent === "timeline.montage")!);
  expect(viewport.querySelectorAll("rect").length).toBe(1000);
  const plus = container.querySelector<HTMLButtonElement>('[aria-label="timeline.zoomIn"]')!;
  for (let i = 0; i < 15 && !plus.disabled; i++) await click(plus);
  expect(plus.disabled).toBe(true);
  expect(parseFloat((viewport.firstElementChild as HTMLElement).style.width)).toBeLessThanOrEqual(1_000_040);
  expect(viewport.querySelectorAll("span").length).toBeLessThan(30);
  expect(viewport.querySelectorAll("rect").length).toBeLessThanOrEqual(2048);
});

it("keeps forecasts outlined, labelled and jumpable without audio or editing handles", async () => {
  const peaks = vi.spyOn(speechApi, "takePeaks");
  const { container } = await mount(timeline());
  await resize(840);
  await click(Array.from(container.querySelectorAll("button")).find(button => button.textContent === "timeline.montage")!);
  expect(container.querySelector('[role="button"][aria-label="timeline.montageHelp"]')).not.toBeNull();
  expect(clip("two").getAttribute("aria-label")).toContain("timeline.estimate");
  expect(clip("two").classList.contains("border-dashed")).toBe(true);
  expect(viewport.querySelector('svg, [role="slider"]')).toBeNull();
  await click(clip("two"));
  expect(jump).toHaveBeenCalledWith("two");
  expect(peaks).not.toHaveBeenCalled();
  expect(change).not.toHaveBeenCalled();
});
