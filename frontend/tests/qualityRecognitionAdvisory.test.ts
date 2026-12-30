import { createInstance } from "i18next";
import { act, createElement, type ComponentType } from "react";
import { createRoot, type Root } from "react-dom/client";
import { I18nextProvider } from "react-i18next";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Block, QcCheck, QualityReport as Report, SpeechProject, WordOp } from "../src/lib/speech";
import { bundles, LANGS } from "../src/locales/additions";

const requests = vi.hoisted(() => ({ get: vi.fn(), post: vi.fn(), send: vi.fn(), follow: vi.fn() }));
vi.mock("../src/lib/api", () => ({ getCoded: requests.get, postCoded: requests.post, sendCoded: requests.send }));
vi.mock("../src/lib/followJob", () => ({ followJob: requests.follow }));
vi.mock("../src/lib/voices", () => ({ errorText: (error: Error) => error.message }));
const i18n = createInstance();
await i18n.init({
  lng: "ru", fallbackLng: false,
  resources: {
    ru: { translation: { quality: { recognitionAdvisory: "Замены", recognitionAdvisoryJump: "Блок {{block}}, дубль {{take}}" } } },
    zh: { translation: { quality: { recognitionAdvisory: "替换", recognitionAdvisoryJump: "第{{block}}段，第{{take}}次" } } },
  },
});

function activity() {
  const listeners = new Set<() => void>();
  return {
    listeners, busy: false, revision: 1, failed: false,
    subscribe(listener: () => void) {
      listeners.add(listener);
      return () => { listeners.delete(listener); };
    },
    read() {
      if (this.failed) throw new Error("Read failed");
      return { busy: this.busy };
    },
    isBusy() { return this.busy; },
    notify() { act(() => { listeners.forEach((listener) => listener()); }); },
  };
}

type Props = {
  pid: string;
  blocks: Block[];
  onClose: () => void;
  onChanged: () => void;
  onJump: (id: string) => void;
  diagnosticStatus?: SpeechProject["status"];
  diagnosticActivity?: ReturnType<typeof activity>;
  isDiagnosticCurrent?: () => boolean;
};
const { default: QualityReport } = await vi.importActual<{ default: ComponentType<Props> }>(
  "../src/components/speech/QualityReport",
);
(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

const passed: Report = {
  total: 1, ready: 1, checked: 1, passed: 1, failed: 0, unchecked: [], worst: [], light: "green", green: 1, amber: 0.8,
};
const pair = (expected: string | null, heard: string | null): WordOp => ({ op: "substituted", expected, heard });
function block(id: string, changes: Partial<QcCheck> = {}): Block {
  const text = "Full script " + id;
  const qc: QcCheck = {
    text_checked: true, passed: true, similar: null, similarity: null, issues: [], wer: 0.05,
    words: 20, inserted: 0, deleted: 0, substituted: 1, heard: "Full transcript", off: [pair("лук", "луг")], ...changes,
  };
  return {
    id, speaker: "Speaker", voice: null, text, direction: "", pause_ms: null, hidden: false, active: 7, pinned: null,
    error: null, note: "", marker: "", start: null, end: null,
    takes: [{
      n: 7, file: "take.wav", duration: 2, seed: 1, temperature: 1, key: id, created: 1, source: "test", synth_secs: 1,
      retried: [], qc, cost: null, estimate: null, text, direction: "", fit_stretch: 1, fit_lead: 0, fit_over: false,
    }],
  };
}
const ready = (blocks: Block[]): SpeechProject["status"] =>
  Object.fromEntries(blocks.map(({ id }) => [id, { state: "ready" as const, key: id }]));

describe("saved recognition substitutions in the quality report", () => {
  let root: Root;
  let container: HTMLElement;
  let props: Props;
  let store: ReturnType<typeof activity>;
  const renderReport = async (reportProps: Props, instance = i18n) => {
    await act(async () => {
      root.render(createElement(I18nextProvider, { i18n: instance }, createElement(QualityReport, reportProps)));
    });
  };
  const render = async (changes: Partial<Props> = {}) => {
    props = { ...props, ...changes };
    await renderReport(props);
  };
  const toggle = () => container.querySelector<HTMLButtonElement>("button[aria-expanded]")!;
  const panel = () => document.getElementById(toggle().getAttribute("aria-controls")!)!;
  const jumps = () => panel().querySelectorAll("button");
  const click = async (button: HTMLButtonElement) => { await act(async () => { button.click(); }); };

  beforeEach(async () => {
    vi.resetAllMocks();
    requests.get.mockResolvedValue(passed);
    await i18n.changeLanguage("ru");
    container = document.createElement("div");
    document.body.appendChild(container);
    root = createRoot(container);
    store = activity();
    const blocks = [block("a")];
    props = {
      pid: "book", blocks, onClose: vi.fn(), onChanged: vi.fn(), onJump: vi.fn(),
      diagnosticStatus: ready(blocks), diagnosticActivity: store, isDiagnosticCurrent: () => store.revision === 1,
    };
  });

  afterEach(async () => {
    await act(async () => { root.unmount(); });
    expect(store.listeners.size).toBe(0);
    container.remove();
  });

  it("keeps the old call usable and distinguishes missing confirmation from no substitutions", async () => {
    const { pid, blocks, onClose, onChanged, onJump } = props;
    await renderReport({ pid, blocks, onClose, onChanged, onJump });
    expect(toggle()).toBeNull();
    expect(container.textContent).toContain("quality.allPassed");
    await render({ diagnosticStatus: undefined });
    await click(toggle());
    expect(panel().textContent).toContain("unavailable");
    expect(panel().textContent).not.toContain("No substitutions");
    await render({ diagnosticStatus: ready(blocks), blocks: [block("a", { substituted: 0 })] });
    expect(panel().textContent).toContain("No substitutions");
    expect(jumps()).toHaveLength(0);
  });

  it("opens lazily, uses the book index and current take, and never rechecks or changes the verdict", async () => {
    const active = block("active");
    const takes = vi.fn(() => active.takes);
    const blocks = [
      { ...block("hidden"), hidden: true }, block("failed", { passed: false }), block("unchecked", { text_checked: false }),
      block("voice", { similar: false }), block("noise", { issues: ["noise"] }), block("stale"), block("wrong-key"),
      block("   "), { ...block("edited"), text: "edited" }, { ...block("inactive"), active: 8 },
      { ...active, get takes() { return takes(); } },
    ];
    const diagnosticStatus = ready(blocks)!;
    diagnosticStatus.stale.state = "stale";
    diagnosticStatus["wrong-key"].key = "changed";
    await render({ blocks, diagnosticStatus });
    expect(toggle().getAttribute("aria-expanded")).toBe("false");
    expect(toggle().textContent).toContain("Замены");
    expect(panel().hidden).toBe(true);
    expect(takes).not.toHaveBeenCalled();
    expect(store.listeners.size).toBe(0);
    await click(toggle());
    expect(toggle().getAttribute("aria-expanded")).toBe("true");
    expect(panel().hidden).toBe(false);
    expect(store.listeners.size).toBe(1);
    expect(jumps()).toHaveLength(1);
    expect(jumps()[0].textContent).toBe("Блок 11, дубль 7");
    expect(panel().textContent).toContain("лук → луг");
    expect(panel().textContent).not.toContain("Full");
    expect(panel().textContent).toContain("tone, stress or pauses");
    await click(toggle());
    expect(panel().textContent).toBe("");
    expect(store.listeners.size).toBe(0);
    expect(container.textContent).toContain("quality.allPassed");
    expect(container.querySelector('[style*="--color-good"]')).not.toBeNull();
    expect(requests.get.mock.calls).toEqual([["/projects/book/quality"]]);
    expect(requests.post).not.toHaveBeenCalled();
    expect(requests.send).not.toHaveBeenCalled();
    expect(props.onChanged).not.toHaveBeenCalled();
  });

  it("reports counts without inventing examples and skips equal or incomplete words", async () => {
    const blocks = [
      block("empty", { substituted: 6, off: [] }), block("absent", { off: undefined }),
      block("invalid", { off: [
        pair(" word ", "word"), pair("one", "o\u200bne"), pair(null, "extra"), pair("bad", "\n "),
        { op: "inserted", expected: null, heard: "added" }, { op: "deleted", expected: "lost", heard: null },
      ] }),
    ];
    await render({ blocks, diagnosticStatus: ready(blocks) });
    await click(toggle());
    expect(jumps()).toHaveLength(3);
    expect(panel().textContent).toContain("(6)");
    expect(panel().textContent?.match(/No saved examples/g)).toHaveLength(3);
    expect(panel().textContent).not.toMatch(/→|extra|added|lost|Full/);
  });

  it("bounds rows, operations, pairs and Unicode excerpts without editing the stored QC", async () => {
    await i18n.changeLanguage("zh");
    const long = "𠀀".repeat(48);
    const same: WordOp = { op: "same", expected: "同", heard: "同" };
    const blocks = [
      block("first", { substituted: 4, off: [
        pair(" \u0001北\u202e京 ", " 北京市 "), pair(long + "尾", "字"), pair("甲", "乙"), pair("fourth", "skip"),
      ] }),
      block("second", { substituted: 2, off: [...Array<WordOp>(63).fill(same), pair("64", "末"), pair("65", "skip")] }),
      ...Array.from({ length: 20 }, (_, index) => block(String(index))),
    ];
    const original = structuredClone(blocks);
    await render({ blocks, diagnosticStatus: ready(blocks) });
    await click(toggle());
    expect(toggle().textContent).toContain("替换");
    expect(jumps()).toHaveLength(20);
    expect(jumps()[19].textContent).toBe("第20段，第7次");
    expect(panel().textContent).toContain("Additional takes not shown: 2");
    expect(panel().textContent).toContain("北京 → 北京市");
    expect(panel().textContent).toContain(long + "… → 字");
    expect(panel().textContent).toContain("甲 → 乙");
    expect(panel().textContent).toContain("64 → 末");
    expect(panel().textContent).not.toMatch(/skip|尾|\uFFFD/);
    expect(panel().textContent?.match(/Only part/g)).toHaveLength(2);
    expect(blocks).toEqual(original);
  });

  it.each(LANGS)("reports only omitted eligible takes in the assembled %s catalog", async (lang) => {
    const localized = createInstance();
    await localized.init({
      lng: lang, fallbackLng: false, defaultNS: "t",
      resources: { [lang]: { t: bundles[lang] } },
    });
    const eligible = Array.from({ length: 23 }, (_, index) => block(String(index), { substituted: 2 }));
    const excluded = [
      { ...block("hidden"), hidden: true }, block("failed", { passed: false }), block("unchanged", { substituted: 0 }),
    ];
    for (const [count, omitted] of [[20, 0], [21, 1], [23, 3]]) {
      const blocks = [...eligible.slice(0, 20), ...excluded, ...eligible.slice(20, count)];
      await renderReport({ ...props, blocks, diagnosticStatus: ready(blocks) }, localized);
      if (count === 20) await click(toggle());
      expect(jumps()).toHaveLength(20);
      const expected = {
        en: `Hidden takes with substitutions: ${omitted}.`,
        ru: `Скрыто дублей с заменами: ${omitted}.`,
        zh: `另有 ${omitted} 条存在词语替换的配音未显示。`,
        es: `Tomas ocultas con sustituciones: ${omitted}.`,
        pt: `Tomadas ocultas com substituições: ${omitted}.`,
        fr: `Prises masquées avec des substitutions : ${omitted}.`,
        tr: `Sözcük değişimi içeren gizli kayıt sayısı: ${omitted}.`,
      }[lang];
      const notices = Array.from(panel().querySelectorAll("ul ~ p"), (node) => node.textContent);
      expect.soft(notices, `${count} eligible takes`).toEqual(omitted ? [expected] : []);
    }
    expect(requests.get.mock.calls).toEqual([["/projects/book/quality"]]);
    expect(requests.post).not.toHaveBeenCalled();
    expect(requests.send).not.toHaveBeenCalled();
  });

  it("drops stale words on activity, failed reads, revision changes and reconnection; checks again at click", async () => {
    await render();
    await click(toggle());
    store.busy = true;
    await click(jumps()[0]);
    expect(props.onJump).not.toHaveBeenCalled();
    expect(props.onClose).not.toHaveBeenCalled();
    store.notify();
    expect(jumps()).toHaveLength(0);
    store.busy = false;
    store.failed = true;
    store.notify();
    expect(panel().textContent).toContain("Read failed");
    store.revision++;
    store.failed = false;
    store.notify();
    expect(panel().textContent).toContain("unavailable");
    expect(panel().textContent).not.toContain("лук");
    const next = activity();
    next.busy = true;
    await render({ diagnosticActivity: next, isDiagnosticCurrent: () => next.revision === 1 });
    expect(store.listeners.size).toBe(0);
    expect(next.listeners.size).toBe(1);
    expect(jumps()).toHaveLength(0);
    const blocks = [block("live", { off: [pair("лес", "лез")] })];
    await render({ blocks, diagnosticStatus: ready(blocks) });
    next.busy = false;
    next.notify();
    expect(panel().textContent).toContain("лес → лез");
    next.revision++;
    await click(jumps()[0]);
    expect(props.onJump).not.toHaveBeenCalled();
    expect(props.onClose).not.toHaveBeenCalled();
    await render({ isDiagnosticCurrent: () => next.revision === 2 });
    await click(jumps()[0]);
    expect(props.onJump).toHaveBeenCalledExactlyOnceWith("live");
    expect(props.onClose).toHaveBeenCalledTimes(1);
    await render({ diagnosticActivity: undefined });
    expect(next.listeners.size).toBe(0);
    expect(toggle()).toBeNull();
    expect(requests.get).toHaveBeenCalledTimes(1);
    expect(requests.post).not.toHaveBeenCalled();
  });

  it("recomputes on take, text and status changes and closes on a different project", async () => {
    await render();
    await click(toggle());
    const other = block("a", { off: [pair("сад", "сат")] }).takes[0];
    const updated = { ...props.blocks[0], active: 9, takes: [...props.blocks[0].takes, { ...other, n: 9 }] };
    await render({ blocks: [updated] });
    expect(panel().textContent).toContain("сад → сат");
    expect(panel().textContent).not.toContain("лук");
    await render({ blocks: [{ ...updated, text: "changed" }] });
    expect(jumps()).toHaveLength(0);
    await render({ blocks: [updated], diagnosticStatus: undefined });
    expect(panel().textContent).toContain("unavailable");
    await render({ pid: "other", diagnosticStatus: ready([updated]) });
    expect(toggle().getAttribute("aria-expanded")).toBe("false");
    expect(store.listeners.size).toBe(0);
    expect(requests.get.mock.calls).toEqual([["/projects/book/quality"], ["/projects/other/quality"]]);
  });

  it.each(["check", "fix"])("hides old results during %s and until a confirmed project replaces them", async (action) => {
    const report: Report = {
      ...passed, total: 2, ready: 2, unchecked: action === "check" ? ["bad"] : [],
      worst: action === "fix" ? [{
        block: "bad", chapter: "", speaker: "Reader", take: 1, text: "bad", heard: "", text_checked: true,
        wer: 1, passed: false, issues: [], notes: [], similarity: null, similar: null,
      }] : [],
    };
    requests.get.mockResolvedValueOnce(report);
    requests.post.mockResolvedValueOnce({ job_id: "job" });
    let finish!: (value: unknown) => void;
    requests.follow.mockReturnValueOnce(new Promise((resolve) => { finish = resolve; }));
    await render();
    await click(toggle());
    expect(jumps()).toHaveLength(1);
    const trigger = [...container.querySelectorAll("button")].find((button) => button.textContent === "quality." + action)!;
    await click(trigger);
    expect(jumps()).toHaveLength(0);
    expect(requests.follow).toHaveBeenCalledWith("job", "synth");
    await act(async () => { finish({ mode: "whole", passed: true, sentences: [], cuts: 0 }); });
    expect(props.onChanged).toHaveBeenCalledTimes(1);
    expect(panel().textContent).toContain("unavailable");
    await click(toggle());
    await click(toggle());
    expect(jumps()).toHaveLength(0);
    await render({ diagnosticStatus: ready(props.blocks) });
    expect(jumps()).toHaveLength(1);
    expect(requests.get).toHaveBeenCalledTimes(2);
    expect(requests.post).toHaveBeenCalledTimes(1);
  });
});
