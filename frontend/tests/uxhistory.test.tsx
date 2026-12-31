// @vitest-environment happy-dom
import { act } from "react";
import { afterEach, expect, it, vi } from "vitest";
import HistoryDialog from "../src/components/speech/HistoryDialog";
import { speechApi, type HistoryTake } from "../src/lib/speech";
import { block } from "./support/factories";
import { mount } from "./support/mounted";

vi.mock("../src/lib/i18n", () => ({ DUB_LANGS: [] }));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (key: string) => key, i18n: { language: "ru" } }),
}));
vi.mock("../src/lib/engines", () => ({ useEngines: () => [] }));
vi.mock("../src/lib/voices", () => ({ errorText: String }));
vi.mock("../src/components/Hint", () => ({ Tip: () => null }));
vi.mock("../src/lib/performance/useHistoricalTakes", () => ({
  useHistoricalTakes: () => ({ controls: () => null }),
}));

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

const takes: HistoryTake[] = ["first", "second", "other"].map((text, index) => ({
  pid: "p", project: "Book", block: index === 2 ? "b" : "a", speaker: "Reader", text,
  n: index + 1, file: text, created: 3 - index, active: index !== 0,
  duration: 1, synth_secs: 1, rtf: 1, seed: 1, temperature: 1, top_k: 1, top_p: 1,
  max_tokens: 10, voice: "", engine: "test", source: "", wer: null, first_ms: null,
}));

async function openHistory(protectedTake = false) {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.spyOn(speechApi, "history").mockResolvedValue({ takes });
  const blocks = [block("a", "unsaved", [], { note: "private" }), block("b", "unchanged")];
  const write = vi.fn();
  const onRepeat = vi.fn();
  const onClose = vi.fn();
  const { container } = await mount(<HistoryDialog pid="p" level="video" onClose={onClose}
    onRepeat={onRepeat} canAssign={() => true} access={() => protectedTake ? { reason: "locked" } : null}
    editor={{ pid: "p", blocks, conflict: null, actions: item => ({
      setText: (text: string) => { write(item.id, text); item.text = text; },
    }) }} />);
  const choose = async (index: number) => {
    await act(async () => container.querySelectorAll<HTMLButtonElement>("tbody button[aria-pressed]")[index].click());
    return container.querySelector("section")!;
  };
  return { blocks, write, onRepeat, onClose, choose };
}

it("keeps drafts and notes intact while switching takes and escaping", async () => {
  const { blocks, choose, write, onClose, onRepeat } = await openHistory();
  expect(write).not.toHaveBeenCalled();
  const preview = await choose(0);
  expect(preview.textContent).toContain("unsaved");
  expect(preview.textContent).toContain("first");
  expect(preview.querySelector("details")!.open).toBe(false);
  expect((await choose(1)).textContent).toContain("second");
  expect((await choose(2)).textContent).toContain("unchanged");
  expect((await choose(0)).textContent).toContain("unsaved");
  window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" }));
  expect(onClose).toHaveBeenCalledOnce();
  expect(write).not.toHaveBeenCalled();
  expect(onRepeat).not.toHaveBeenCalled();
  expect(blocks[0]).toMatchObject({ text: "unsaved", note: "private" });
});

it("restores only the explicitly selected line without repeating synthesis", async () => {
  const { choose, write, blocks, onRepeat } = await openHistory();
  await choose(2);
  const preview = await choose(0);
  expect(preview.querySelector("#hist-risk")!.textContent).toBe("uxhistory.risk");
  await act(async () => preview.querySelector("button")!.click());
  expect(write).toHaveBeenCalledExactlyOnceWith("a", "first");
  expect(blocks[1].text).toBe("unchanged");
  expect(blocks[0].note).toBe("private");
  expect(onRepeat).not.toHaveBeenCalled();
});

it("allows reading protected text but not applying it", async () => {
  const { choose, write } = await openHistory(true);
  const preview = await choose(0);
  expect(preview.textContent).toContain("first");
  expect(preview.querySelector("button")!.disabled).toBe(true);
  expect(write).not.toHaveBeenCalled();
});

it("distinguishes the active recording from a draft when opened without an editor", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.spyOn(speechApi, "history").mockResolvedValue({ takes });
  const repeat = vi.fn();
  const { container } = await mount(<HistoryDialog pid="p" level="video" onClose={vi.fn()}
    onRepeat={repeat} canAssign={() => true} access={() => null} />);
  const row = container.querySelector<HTMLButtonElement>("tbody button[aria-pressed]")!;
  await act(async () => row.click());
  const preview = container.querySelector("section")!;
  expect(preview.textContent).toContain("uxhistory.active");
  expect(preview.textContent).not.toContain("uxhistory.current");
  expect([...preview.querySelectorAll("p")].map(p => p.textContent)).toEqual(["second", "first"]);
  expect(preview.querySelector("button")).toBeNull();
  const close = container.querySelector<HTMLButtonElement>('button[aria-label="a11y.close"]')!;
  close.focus();
  window.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab" }));
  expect(document.activeElement).toBe(preview.querySelector('[tabindex="0"]'));
  expect(repeat).not.toHaveBeenCalled();
});

it("shows the history read error instead of leaving a loading indicator", async () => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.spyOn(speechApi, "history").mockRejectedValue(new Error("read failed"));
  const { container } = await mount(<HistoryDialog pid="p" level="video" onClose={vi.fn()}
    onRepeat={vi.fn()} canAssign={() => true} access={() => null} />);
  expect(container.querySelector('[role="alert"]')!.textContent).toContain("read failed");
  expect(container.querySelector(".animate-spin")).toBeNull();
});
