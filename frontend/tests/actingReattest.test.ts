import "./support/initialLanguage";
import { act, createElement } from "react";
import { afterEach, beforeAll, beforeEach, expect, it, vi } from "vitest";
import { mount } from "./support/mounted";
import { emptyBlock } from "../src/lib/blockEdits";
import { PROJECT_CHANGED } from "../src/lib/mcpBridge";
import i18n from "../src/lib/i18n";
import { speechApi, type SpeechProject } from "../src/lib/speech";
import { ActingContext } from "../src/lib/performance/editor";
import { useActingSession } from "../src/lib/performance/session";
import { connectPerformance, refreshPerformance, type PerformanceIPC } from "../src/lib/performance/transport";
import HistoryDialog from "../src/components/speech/HistoryDialog";
import DirectorCompare from "../src/components/speech/DirectorCompare";

vi.mock("../src/lib/engines", async original => ({
  ...await original<typeof import("../src/lib/engines")>(), useEngines: () => null,
}));

const audition = vi.fn<NonNullable<PerformanceIPC["audition"]>>();
const confirmation = "00000000-0000-4000-a000-000000000001";
const play = vi.fn(async () => {});
const open = vi.fn(async (pid: string, _editor: string, rev: number) => ({
  pid, rev, roles: ["reader"], blocks: [{ id: "b", role_id: "reader" }],
  ttl_seconds: 600, m1: true, m2: false, capture: false,
}));
beforeAll(() => {
  connectPerformance({ open, audition, stylePlan: vi.fn(), close: vi.fn(async () => {}), unlink: vi.fn() }, () => true);
});
beforeEach(() => {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", vi.fn(async () => Response.json({ revision: 1, snapshot: "saved", baselines: [] })));
  vi.spyOn(speechApi, "engines").mockResolvedValue({ engines: [
    { id: "higgs", clone: "none", presets: [], params: [] },
  ] } as unknown as Awaited<ReturnType<typeof speechApi.engines>>);
  vi.stubGlobal("Audio", class {
    play = play;
    pause = vi.fn();
    src: string;
    constructor(src: string) { this.src = src; }
  });
  vi.spyOn(URL, "createObjectURL").mockReturnValue("blob:private");
  vi.spyOn(URL, "revokeObjectURL").mockImplementation(() => {});
  refreshPerformance(true);
  play.mockClear();
  audition.mockReset().mockImplementation(async (_pid, _editor, rev, op, body) => {
    if (op === "audio") {
      return Uint8Array.from([82,73,70,70,38,0,0,0,87,65,86,69,102,109,116,32,16,0,0,0,1,0,1,0,
        192,93,0,0,128,187,0,0,2,0,16,0,100,97,116,97,2,0,0,0,0,0]).buffer;
    }
    if (op === "plan") return { ready: true, request_id: (body as { candidate: { request_id: string } }).candidate.request_id,
      constraints: [], losses: ["pitch"], target_key: "target", render_key: "render" };
    if (op === "recheck") return { confirmation };
    if (op === "accept") return { accepted: true };
    if (op === "cancel") return { status: "cancelled", rev };
    throw Error(op);
  });
});
afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

function snapshot(revision: number, imported = false) {
  const takes = [1, 2].map(n => ({ n, file: n + ".flac", created: n, source: "managed", duration: 1 / 24000,
    temperature: 1, top_p: 1, top_k: 1, rtf: 1, key: "render", qc: { passed: true, text_checked: true, wer: 0 } }));
  const block = { ...emptyBlock("b", "A", "hello"), takes, voice: revision === 2 ? "other" : null };
  const neighbor = { ...emptyBlock("a", "A", revision === 2 ? "changed" : "before"), hidden: true };
  const project = {
    settings: { engine: "higgs" }, chapters: [{ id: "c", blocks: [neighbor, block] }],
    _managed_takes: takes.map(({ n }) => ({ block_id: "b", take: n, plan_id: "old" + n, recipe_hash: "hash",
      managed: !imported, reason: imported ? "listen_only" : undefined })),
    performance: { bindings: [{ blockId: "b", reading: { approved: true, selected: { id: "b", rev: 1 } },
      languagePlan: { speechLang: { effective: "en" } } }] }, reading_revisions: { "b@1": "hello" },
  } as unknown as SpeechProject;
  return { project, revision, current: () => true, sending: () => false };
}

function Entry({ director, installed, pid }: { director: boolean; installed: ReturnType<typeof snapshot>; pid: string }) {
  const acting = useActingSession(pid, installed);
  const project = installed.project;
  const block = project.chapters[0].blocks[1];
  const dialog = director ? createElement(DirectorCompare, { pid, project, block, chapter: "c", snapshot: "saved",
    onClose: vi.fn(), onChanged: vi.fn() }) : createElement(HistoryDialog, { pid, level: "video", onClose: vi.fn(),
    canAssign: () => false, onRepeat: vi.fn(), access: () => ({ reason: "protected", managed: pid === "local" }) });
  return createElement(ActingContext.Provider, { value: acting?.context ?? null }, dialog);
}

async function start(director: boolean, imported = false) {
  const pid = imported ? "archive" : "local";
  const installed = snapshot(1, imported);
  const takes = installed.project.chapters[0].blocks[1].takes.map(item => ({ ...item, block: "b", pid,
    project: pid, speaker: "A", rtf: 1, top_k: 1, top_p: 1, max_tokens: 0, voice: "", engine: "higgs",
    active: false, first_ms: null, wer: 0 }));
  vi.spyOn(speechApi, "history").mockResolvedValue({ takes });
  const ui = (next = installed) => createElement(Entry, { director, installed: next, pid });
  const view = await mount(ui());
  type Action = "fk040.plan" | "fk040.accept" | "fk042.recheck" | "speech.play" | "common.cancel";
  function button(key: Action, index = 0) {
    return [...view.container.querySelectorAll<HTMLButtonElement>("section[data-author-unlink] button")]
      .filter(item => item.textContent === i18n.t(key))[index];
  }
  const click = (key: Action, index = 0) => act(async () => { button(key, index).click(); });
  return { ...view, button, click, ui, editor: open.mock.calls.at(-1)![1] };
}

for (const director of [false, true]) {
  const entry = director ? "director" : "history";
  it(entry + ": only a fresh preview and recheck can authorize acceptance", async () => {
    const { click, button, editor, container } = await start(director);
    await click("speech.play");
    expect(play).toHaveBeenCalledOnce();
    expect(button("fk040.accept").disabled).toBe(true);
    await click("fk040.plan");
    await click("fk042.recheck");
    expect(button("fk040.accept").disabled).toBe(false);
    await click("common.cancel");
    expect(button("fk040.accept").disabled).toBe(true);
    await click("fk040.plan");
    await click("fk042.recheck");
    expect(container.innerHTML).not.toContain(confirmation);
    const notice = vi.fn();
    window.addEventListener(PROJECT_CHANGED, notice, { once: true });
    await click("fk040.accept");
    expect(notice.mock.calls[0][0].detail).toEqual({ changed: "project", pid: "local", rev: 2 });
    const plan = (index: number) => (audition.mock.calls[index][4] as { candidate: { request_id: string } }).candidate.request_id;
    const first = plan(1);
    const second = plan(4);
    expect(first).not.toBe(second);
    const n = director ? 1 : 2;
    const preview = (request_id: string) => ["plan", { block_id: "b", role_id: "reader",
      confirmed: { language: true, reading: true, protected: false }, candidate: { request_id, expected_revision: 1,
        check: true, performance: { plan_id: request_id, route: "tts_style", variant: "style", budget: 1 } } }];
    const check = (request_id: string) => ["recheck", { request_id, accepted_losses: ["pitch"], take: n }];
    expect(audition.mock.calls).toEqual([
      ["audio", { block_id: "b", role_id: "reader", take: n, cut: [0, 1] }],
      preview(first), check(first), ["cancel", { request_id: first }], preview(second), check(second),
      ["accept", { request_id: second, confirmation }],
    ].map(args => ["local", editor, 1, ...args]));
  });

  it(entry + ": detached archive permits listening only", async () => {
    const { button, click, editor } = await start(director, true);
    await click("speech.play");
    expect(audition).toHaveBeenCalledExactlyOnceWith("archive", editor, 1, "audio",
      { block_id: "b", role_id: "reader", take: director ? 1 : 2, cut: [0, 1] });
    expect(button("fk040.plan")).toBeUndefined();
    expect(button("fk040.accept")).toBeUndefined();
  });

  it(entry + ": discards late checks, changed neighbors, revoked windows and closed dialogs", async () => {
    const { button, click, rerender, ui, container } = await start(director);
    await click("fk040.plan");
    let finish!: (result: unknown) => void;
    audition.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    await click("fk042.recheck");
    await click("fk040.plan", 1);
    await act(async () => finish({ confirmation }));
    expect(button("fk040.accept", 0).disabled).toBe(true);
    expect(button("fk040.accept", 1).disabled).toBe(true);
    audition.mockRejectedValueOnce(Error("unavailable"));
    await click("fk042.recheck");
    expect(container.querySelector("[role=alert]")).not.toBeNull();
    expect(button("fk040.accept", 1).disabled).toBe(true);
    await click("fk040.plan");
    await click("fk042.recheck");
    await rerender(ui(snapshot(2)));
    await rerender(ui(snapshot(3)));
    expect(button("fk040.accept").disabled).toBe(true);
    await click("fk040.plan");
    await click("fk042.recheck");
    const stale = button("fk040.accept");
    await act(async () => refreshPerformance(false));
    stale.click();
    expect(button("fk040.accept")).toBeUndefined();
    await act(async () => refreshPerformance(true));
    await click("fk040.plan");
    await click("fk042.recheck");
    await rerender(null);
    await rerender(ui());
    expect(button("fk040.accept").disabled).toBe(true);
    expect(audition.mock.calls.some(call => call[3] === "accept")).toBe(false);
  });
}
