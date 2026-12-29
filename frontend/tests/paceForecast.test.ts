import { act, createElement } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import ProjectTimeline from "../src/components/speech/ProjectTimeline";
import { FLAT_MIX, speechApi, type TimelineBlock } from "../src/lib/speech";
import { mount } from "./support/mounted";

vi.mock("react-i18next", async (importOriginal) => ({ ...await importOriginal<typeof import("react-i18next")>(), useTranslation: () => ({ t: (key: string, values?: Record<string, unknown>) => `${key}${values ? ` ${JSON.stringify(values)}` : ""}`, i18n: { resolvedLanguage: "en" } }) }));

const row = (block: string, forecast?: TimelineBlock["forecast"]): TimelineBlock => ({
  block, speaker: "A", start: 0, end: 2, voiced: false, overlap: null, cut_previous: false,
  prev: null, take: null, take_secs: null, cut: null, mix: FLAT_MIX, forecast,
});
const deferred = () => {
  let resolve!: (value: { blocks: TimelineBlock[] }) => void;
  const promise = new Promise<{ blocks: TimelineBlock[] }>(done => { resolve = done; });
  return { promise, resolve };
};
afterEach(() => vi.restoreAllMocks());

describe("timeline speech forecasts", () => {
  it("shows voice estimates and windows, and jumps without changing the project", async () => {
    const data = [row("fast", { source: "voice", seconds: 1, samples: 4, available: 0, overflow: true }), row("slow", { source: "table", seconds: 3, samples: 0 }), row("none")];
    const snapshot = structuredClone(data);
    vi.spyOn(speechApi, "timeline").mockResolvedValue({ blocks: data });
    const jump = vi.fn();
    const mutate = vi.fn();
    const props = { pid: "p", speakers: ["A"], tintOf: () => "red", textOf: () => "same text", refresh: {}, cueTimed: true, tracks: [], onChoose: mutate, onJump: jump, onMontage: mutate, onPlay: mutate, onTrackClip: mutate, onTrack: mutate, onAddFiles: mutate, onMusic: mutate, onPlayMedia: mutate, onClose: mutate };
    const { container } = await mount(createElement(ProjectTimeline, props));
    const group = container.querySelector('[aria-label="idea03.title"]')!;
    const buttons = group.querySelectorAll("button");
    expect(buttons).toHaveLength(2);
    expect(buttons[0].textContent).toContain('"seconds":"0"');
    expect(buttons[0].textContent).toContain("idea03.overflow");
    expect(buttons[1].textContent).toContain("idea03.table");
    expect(buttons[1].textContent).toContain("idea03.unknownWindow");
    expect(buttons[1].textContent).not.toContain("idea03.spread");
    await act(async () => buttons[1].click());
    expect(jump).toHaveBeenCalledWith("slow");
    expect(mutate).not.toHaveBeenCalled();
    expect(data).toEqual(snapshot);
  });

  it("hides stale forecasts during saving and ignores out-of-order project responses", async () => {
    const first = deferred();
    const second = deferred();
    vi.spyOn(speechApi, "timeline").mockReturnValueOnce(first.promise).mockReturnValueOnce(second.promise);
    const noop = vi.fn();
    const props = { pid: "p", speakers: ["A"], tintOf: () => "red", textOf: (id: string) => id, refresh: {}, cueTimed: true, tracks: [], onChoose: noop, onJump: noop, onMontage: noop, onPlay: noop, onTrackClip: noop, onTrack: noop, onAddFiles: noop, onMusic: noop, onPlayMedia: noop, onClose: noop };
    const { container, rerender } = await mount(createElement(ProjectTimeline, props));
    await rerender(createElement(ProjectTimeline, { ...props, refresh: undefined }));
    expect(container.querySelector('[aria-label="idea03.title"]')).toBeNull();
    await rerender(createElement(ProjectTimeline, { ...props, pid: "q", refresh: {} }));
    await act(async () => second.resolve({ blocks: [row("new", { source: "voice", seconds: 2, samples: 1, spread: 0.2 })] }));
    await act(async () => first.resolve({ blocks: [row("old", { source: "voice", seconds: 9, samples: 1 })] }));
    expect(container.querySelector('[aria-label="idea03.title"]')?.textContent).toContain("new");
    expect(container.querySelector('[aria-label="idea03.title"]')?.textContent).not.toContain("old");
  });

  it("replaces a forecast after a same-project refresh and accepts no forecasts", async () => {
    const next = deferred();
    vi.spyOn(speechApi, "timeline").mockResolvedValueOnce({ blocks: [row("old", { source: "voice", seconds: 1, samples: 2 })] }).mockReturnValueOnce(next.promise);
    const noop = vi.fn();
    const props = { pid: "p", speakers: ["A"], tintOf: () => "red", textOf: (id: string) => id, refresh: {}, cueTimed: true, tracks: [], onChoose: noop, onJump: noop, onMontage: noop, onPlay: noop, onTrackClip: noop, onTrack: noop, onAddFiles: noop, onMusic: noop, onPlayMedia: noop, onClose: noop };
    const { container, rerender } = await mount(createElement(ProjectTimeline, props));
    expect(container.querySelector('[aria-label="idea03.title"]')).not.toBeNull();
    await rerender(createElement(ProjectTimeline, { ...props, refresh: {} }));
    expect(container.querySelector('[aria-label="idea03.title"]')).toBeNull();
    await act(async () => next.resolve({ blocks: [row("new")] }));
    expect(container.querySelector('[aria-label="idea03.title"]')).toBeNull();
  });
});
