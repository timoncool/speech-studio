import { act, useState } from "react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import ProjectTimeline from "../src/components/speech/ProjectTimeline";
import MusicDialog from "../src/components/speech/MusicDialog";
import { FLAT_MIX, speechApi, type TimelineBlock } from "../src/lib/speech";
import { mount } from "./support/mounted";
import timing from "../src/locales/additions/r34timing.json";

vi.mock("../src/lib/umsDesktop", () => ({ umsDesktop: vi.fn().mockResolvedValue("missing") }));

vi.mock("react-i18next", async original => ({
  ...await original<typeof import("react-i18next")>(),
  useTranslation: () => ({
    t: (key: string, values?: { seconds: string }) => {
      if (!key.startsWith("r34timing.")) return key;
      const name = key.split(".")[1] as keyof typeof timing.ru.r34timing;
      return timing.ru.r34timing[name].replace("{{seconds}}", () => values!.seconds);
    },
    i18n: { resolvedLanguage: "ru" },
  }),
}));

const row = (block: string, start: number, end: number): TimelineBlock => ({
  block, start, end, speaker: "Ann", voiced: false, overlap: null, cut_previous: false,
  prev: null, take: null, take_secs: null, cut: null, mix: FLAT_MIX,
  forecast: { source: "table", seconds: end - start, samples: 0 },
});
const jump = vi.fn();
const change = vi.fn();
const music = vi.fn();
const play = vi.fn();
function timeline(refresh: number | undefined = 1, pid = "p", onMusic = music as () => void) {
  return <ProjectTimeline pid={pid} refresh={refresh} tracks={[]} speakers={["Ann"]} cueTimed
    tintOf={() => "blue"} textOf={id => id} onChoose={vi.fn()} onJump={jump} onMontage={change}
    onPlay={play} onTrackClip={vi.fn()} onTrack={vi.fn()} onAddFiles={vi.fn()} onMusic={onMusic}
    onPlayMedia={vi.fn()} onClose={vi.fn()} />;
}

function MusicTransition() {
  const [open, setOpen] = useState(false);
  return <>
    {timeline(1, "p", () => { music(); setOpen(true); })}
    {open && <MusicDialog pid="p" tracks={[]} flush={vi.fn()} onDone={change} onClose={() => setOpen(false)} />}
  </>;
}

let viewport: HTMLElement;
let resize: (width: number) => Promise<void>;
beforeEach(() => {
  vi.stubGlobal("ResizeObserver", class {
    callback: ResizeObserverCallback;
    constructor(callback: ResizeObserverCallback) { this.callback = callback; }
    observe(element: HTMLElement) {
      if (!element.classList.contains("overflow-x-auto")) return;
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

it("separates approximate, zero, missing and recorded durations and discloses the basis on request", async () => {
  vi.mocked(speechApi.timeline).mockResolvedValue({ blocks: [
    { ...row("long", 0, 3.34), forecast: { source: "table", seconds: 3.34, samples: 0, available: 2, overflow: true } },
    row("zero", 4, 4),
    { ...row("missing", 5, 6), forecast: undefined },
    { ...row("ready", 6, 7.25), voiced: true, take: "ready.wav", take_secs: 1.25 },
  ] });
  const { container } = await mount(timeline());
  await resize(840);
  const cards = container.querySelectorAll<HTMLButtonElement>('[aria-label="idea03.title"] button');
  expect(cards).toHaveLength(2);
  const visible = (card: HTMLElement) => Array.from(card.children)
    .filter(child => !child.hasAttribute("hidden")).map(child => child.textContent).join(" ");
  expect(visible(cards[0])).toBe("long Примерно 3,3 с Дольше на 1,3 с");
  expect(visible(cards[1])).toBe("zero Примерно 0 с");
  expect(clip("zero").getAttribute("aria-label")).toContain("Примерно 0 с");
  expect(clip("missing").textContent).not.toContain("Примерно");
  const ready = viewport.querySelector<HTMLButtonElement>('button[aria-label$="1,25 с"]')!;
  expect(ready.textContent).toContain("1,25 с");
  expect(ready.classList.contains("border-dashed")).toBe(false);
  const details = Array.from(container.querySelectorAll("button")).find(button => button.textContent === "Как рассчитана длительность")!;
  await click(details);
  expect(details.getAttribute("aria-expanded")).toBe("true");
  expect(visible(cards[1])).toContain("idea03.unknownWindow");
  await click(details);
  expect(visible(cards[1])).not.toContain("idea03.unknownWindow");
  expect(jump).not.toHaveBeenCalled();
  await click(cards[1]);
  expect(jump).toHaveBeenCalledExactlyOnceWith("zero");
  expect(change).not.toHaveBeenCalled();
  expect(play).not.toHaveBeenCalled();
});

it("reveals long replies in details and keeps media names first at fit and in montage", async () => {
  const prefix = "A very long opening shared by both replies. ".repeat(5);
  vi.spyOn(speechApi, "mediaPeaks").mockResolvedValue({ secs: 1, per_second: 1, peaks: [0.5] });
  const { container } = await mount(<ProjectTimeline {...timeline().props} textOf={id => prefix + id}
    tracks={[{ id: "ambient", name: "Room", muted: false, gain_db: 0,
      clips: [{ id: "sound", file: "rain.wav", label: "Rain", duration: 1, start: 59, cut: null }] }]} />);
  await resize(840);
  const media = viewport.querySelector<HTMLButtonElement>('button[title*="Rain"]')!;
  expect(media.textContent).toMatch(/^Rain.*1 с/);
  const button = (name: string) => Array.from(container.querySelectorAll("button")).find(item => item.textContent === name)!;
  await click(button("Как рассчитана длительность"));
  const replies = container.querySelectorAll('[aria-label="idea03.title"] button > span:first-child');
  expect(Array.from(replies, reply => reply.textContent)).toEqual([prefix + "one", prefix + "two"]);
  for (const reply of replies) {
    expect(reply.classList.contains("truncate")).toBe(false);
    expect(reply.classList.contains("whitespace-pre-wrap")).toBe(true);
  }
  await click(button("timeline.montage"));
  expect(viewport.querySelector('[role="group"]')?.textContent).toMatch(/^Rain.*1 с/);
  expect(jump).not.toHaveBeenCalled();
  expect(change).not.toHaveBeenCalled();
});

it("keeps a short recording readable at fit and hides stale durations through a failed refresh", async () => {
  vi.mocked(speechApi.timeline).mockResolvedValue({ blocks: [
    { ...row("short", 0, 1.25), voiced: true, take: "short.wav", take_secs: 1.25 },
    row("long", 2, 60),
  ] });
  vi.spyOn(speechApi, "takePeaks").mockResolvedValue({ secs: 1.25, per_second: 1, peaks: [0.5] });
  const { container, rerender } = await mount(timeline());
  await resize(840);
  const summary = () => Array.from(container.querySelectorAll("button")).find(item =>
    !viewport.contains(item) && item.textContent?.includes("short") && item.textContent.includes("1,25 с"));
  expect(summary()).toBeDefined();
  await click(Array.from(container.querySelectorAll("button")).find(item => item.textContent === "timeline.montage")!);
  expect(summary()).toBeDefined();
  expect(viewport.querySelector('[aria-label$="1,25 с"]')).not.toBeNull();
  await rerender(<ProjectTimeline {...timeline().props} refresh={undefined} />);
  expect(container.textContent).not.toContain("1,25 с");
  expect(viewport.querySelector('[aria-label$="1,25 с"]')).toBeNull();
  vi.mocked(speechApi.timeline).mockRejectedValueOnce(new Error("refresh failed"));
  await rerender(timeline(2));
  expect(container.querySelector('[role="alert"]')?.textContent).toContain("refresh failed");
  expect(container.textContent).not.toContain("1,25 с");
  expect(viewport.querySelector('[aria-label$="1,25 с"]')).toBeNull();
});

it.each(["mouse", "Enter"])("dismisses the music hint on %s activation and restores montage focus after dialog Escape", async method => {
  vi.spyOn(speechApi, "musicStudios").mockResolvedValue({ studios: [] });
  const { container } = await mount(<MusicTransition />);
  await resize(840);
  const button = (name: string) => Array.from(container.querySelectorAll("button")).find(item => item.textContent === name)!;
  await click(button("timeline.montage"));
  await click(container.querySelector<HTMLButtonElement>('[aria-label="timeline.zoomIn"]')!);
  viewport.scrollLeft = 120;
  const width = clip("one").style.width;
  const launch = button("tracks.music");
  const tooltip = () => document.querySelector('[role="tooltip"]');
  await act(async () => { button("timeline.montage").focus(); });
  expect(tooltip()?.textContent).toBe("timeline.montageHint");
  await act(async () => {
    if (method === "mouse") launch.dispatchEvent(new MouseEvent("mouseover", { bubbles: true }));
    else launch.focus();
  });
  expect(tooltip()?.textContent).toBe("tracks.musicHint");
  expect(document.querySelectorAll('[role="tooltip"]')).toHaveLength(1);
  expect(launch.closest("[aria-describedby]")?.getAttribute("aria-describedby")).toBe(tooltip()?.id);
  if (method === "mouse") {
    await act(async () => { launch.dispatchEvent(new MouseEvent("mouseout", { bubbles: true, relatedTarget: tooltip() })); });
    expect(tooltip()?.textContent).toBe("tracks.musicHint");
  }
  expect(music).not.toHaveBeenCalled();
  await act(async () => {
    // jsdom does not synthesize the native button click for Enter.
    if (method === "mouse" || launch.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true }))) launch.click();
  });
  expect(music).toHaveBeenCalledOnce();
  expect(tooltip()).toBeNull();
  const dialog = container.querySelector<HTMLElement>('[role="dialog"][aria-label="tracks.musicTitle"]')!;
  expect(dialog.contains(document.activeElement)).toBe(true);
  const first = document.activeElement;
  await act(async () => { first!.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", bubbles: true, cancelable: true })); });
  expect(dialog.contains(document.activeElement)).toBe(true);
  expect(document.activeElement).not.toBe(first);
  const refresh = button("tracks.refresh");
  let finish!: (value: { studios: [] }) => void;
  vi.mocked(speechApi.musicStudios).mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
  await act(async () => { refresh.focus(); refresh.click(); });
  expect(refresh.isConnected).toBe(false);
  expect(document.activeElement).toBe(document.body);
  const tab = new KeyboardEvent("keydown", { key: "Tab", shiftKey: method === "Enter", bubbles: true, cancelable: true });
  await act(async () => { document.body.dispatchEvent(tab); });
  expect(tab.defaultPrevented).toBe(true);
  expect(dialog.contains(document.activeElement)).toBe(true);
  await act(async () => { finish({ studios: [] }); });
  await act(async () => { document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })); });
  expect(container.querySelector('[role="dialog"]')).toBeNull();
  const restored = button("tracks.music");
  expect(document.activeElement).toBe(restored);
  expect(tooltip()).toBeNull();
  expect(restored.closest("[aria-describedby]")).toBeNull();
  await act(async () => { restored.dispatchEvent(new MouseEvent("mouseover", { bubbles: true })); });
  expect(tooltip()).toBeNull();
  if (method === "mouse") {
    await act(async () => { restored.dispatchEvent(new MouseEvent("mousemove", { bubbles: true, clientX: 10 })); });
    expect(tooltip()?.textContent).toBe("tracks.musicHint");
  }
  await act(async () => { button("tracks.addFolder").focus(); });
  await act(async () => { restored.focus(); });
  expect(tooltip()?.textContent).toBe("tracks.musicHint");
  await act(async () => { restored.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true })); });
  expect(tooltip()).toBeNull();
  expect(document.activeElement).toBe(restored);
  expect(button("timeline.montage").getAttribute("aria-pressed")).toBe("true");
  expect(viewport.scrollLeft).toBe(120);
  expect(clip("one").style.width).toBe(width);
  expect(music).toHaveBeenCalledOnce();
  expect(change).not.toHaveBeenCalled();
  expect(play).not.toHaveBeenCalled();
  expect(jump).not.toHaveBeenCalled();
});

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
