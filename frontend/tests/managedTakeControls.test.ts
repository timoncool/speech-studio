import "./support/initialLanguage";
import { act, createElement } from "react";
import { createRoot, type Root } from "react-dom/client";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import ProjectEditor, { type EditorModel } from "../src/components/speech/ProjectEditor";
import { ApiError, resetProjectRevisions } from "../src/lib/api";
import { emptyBlock } from "../src/lib/blockEdits";
import { PROJECT_CHANGED, readPage, startBridge } from "../src/lib/mcpBridge";
import { managedTakeState, type ManagedTakeState, type SpeechProject, type UnlinkTransport } from "../src/lib/speech";
import { useSpeechProject } from "../src/lib/useSpeechProject";

(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true;

let model: EditorModel;
vi.mock("../src/components/speech/EditorView", async importOriginal => {
  const original = await importOriginal<typeof import("../src/components/speech/EditorView")>();
  return { ...original, renderEditor(value: EditorModel) {
    model = value;
    return original.renderEditor(value);
  } };
});
vi.mock("../src/lib/simpleMode", () => ({ useSimpleMode: () => false }));
vi.mock("../src/components/voices/RefTrim", () => ({ default: () => null }));
vi.mock("../src/lib/engines", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/engines")>(), useEngines: () => null,
}));
vi.mock("../src/lib/voices", async importOriginal => ({
  ...await importOriginal<typeof import("../src/lib/voices")>(), useVoices: () => ({ listing: null }),
}));

const link: ManagedTakeState = { block_id: "a", take: 1, managed: true, plan_id: "plan", recipe_hash: "private-hash" };
const old = { ...link, take: 2, managed: false, reason: "history" };
const unlinked: ManagedTakeState = { ...link, managed: false, reason: "unlinked" };
const take = (n: number) => ({
  n, file: `take-${n}.wav`, duration: 2, seed: n, temperature: 1, key: `k${n}`, created: n, source: "synth",
  synth_secs: 1, retried: [], qc: null, cost: null, estimate: null, text: "one", direction: "", fit_stretch: 1,
  fit_lead: 0, fit_over: false,
});
function book(states: ManagedTakeState[] = [link, old]) {
  const blocks = ["a", "b"].map(id => ({ ...emptyBlock(id, "Anna", "one"), active: 1, takes: [take(1), take(2)] }));
  return {
    kind: "speech", version: 1, name: "Book", created: 0, _managed_takes: states,
    settings: { lang: "en", engine: "higgs", params: { temperature: 1, top_k: 50, top_p: 0.95, seed_mode: "dec", seed: 42, max_tokens: 0, steps: 8, speed: 1 },
      voice: null, pause_same_ms: 300, pause_switch_ms: 600, loudness: "video",
      qc: { takes: 1, heuristics: [], asr_check: false, strictness: "normal", similarity: false },
      auto_stress: false, normalize: true, timeline: false, max_stretch: 1, lead_into_silence: false,
      room_tone: false, breaths: false, continuation: false, tidy_pauses: false, level_pieces: false,
      normalize_off: [], cloud_model: "", cloud_voice: "", cloud_values: {}, lang_voices: {} },
    cast: {}, chapters: [{ id: "c", title: "", blocks }], dictionary: [],
    status: { a: { state: "ready", key: "k1" }, b: { state: "ready", key: "k1" } },
  } as SpeechProject;
}

const transport = vi.fn<UnlinkTransport>();
const answer = { unlinked: true, block_id: "a", take: 1 } as const;
const send = vi.fn<typeof fetch>();
let server: SpeechProject;
let revision: number;
let root: Root;
let host: HTMLElement;
let reads: number;
const reply = () => Response.json(server, { headers: { "x-project-rev": String(revision) } });
const writes = () => send.mock.calls.filter(([, init]) => ["PUT", "POST"].includes(init?.method || ""));
beforeEach(() => {
  resetProjectRevisions();
  vi.stubGlobal("__APP_VERSION__", "0.3.5");
  server = book();
  revision = 4;
  reads = 0;
  transport.mockReset().mockResolvedValue(answer);
  host = document.createElement("div");
  document.body.appendChild(host);
  root = createRoot(host);
  vi.stubGlobal("fetch", send.mockReset().mockImplementation(async url => {
    const path = new URL(String(url), "http://localhost").pathname;
    if (path.endsWith("/history")) return Response.json({ takes: server.chapters[0].blocks.flatMap(b => b.takes.map(t => ({
      ...t, block: b.id, pid: "p", top_p: 1, top_k: 2, rtf: 1, active: b.active === t.n, voice: "", engine: "higgs",
    }))) });
    if (/\/projects\/(p|other)$/.test(path)) { reads++; return reply(); }
    if (path.endsWith("/jobs")) return Response.json({ jobs: [] });
    throw new Error(`Unexpected request: ${path}`);
  }));
});
afterEach(async () => {
  await act(async () => root.unmount());
  host.remove();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function render(provider?: UnlinkTransport, pid = "p") {
  await act(async () => root.render(createElement(ProjectEditor, { pid, unlinkTransport: provider, onBack: vi.fn() })));
  expect(model.project).not.toBeNull();
}
const row = () => host.querySelector<HTMLElement>("#block-a")!;
const openPanel = () => act(async () => { model.actions(model.blocks[0]).panel(true); });
const opener = () => host.querySelector<HTMLButtonElement>("button[data-author-unlink]")!;
const confirmButton = () => host.querySelector<HTMLButtonElement>("[role=alertdialog] .confirm-danger")!;
const click = (button: HTMLButtonElement) => act(async () => { button.click(); });
const notify = () => window.dispatchEvent(new CustomEvent(PROJECT_CHANGED, { detail: { changed: "project", pid: "p", rev: revision, by: "agent" } }));

describe("managed take controls", () => {
  it("distinguishes exact pairs, ordinary books and absent performance projections", () => {
    expect(managedTakeState(server, "a", 1)).toEqual(link);
    expect(managedTakeState(server, "a", 2)).toEqual(old);
    expect(managedTakeState(server, "b", 1)).toBeNull();
    delete server._managed_takes;
    expect(managedTakeState(server, "a", 1)).toBeNull();
    server.performance = {} as NonNullable<SpeechProject["performance"]>;
    expect(managedTakeState(server, "a", 1)).toBeUndefined();
  });

  it("keeps playback, but no provider means no confirmation, patches or requests", async () => {
    await render();
    await openPanel();
    expect(opener().disabled).toBe(true);
    expect(host.innerHTML).not.toContain(link.recipe_hash);
    expect(row().querySelector<HTMLSelectElement>(`select[aria-label="${model.t("speech.takes")}"]`)!.disabled).toBe(true);
    expect(row().querySelector<HTMLButtonElement>(`button[aria-label="${model.t("speech.pinTake")}"]`)!.disabled).toBe(true);
    expect(row().querySelector<HTMLButtonElement>(`button[aria-label="${model.t("speech.play")}"]`)!.disabled).toBe(false);
    const count = send.mock.calls.length;
    await click(opener());
    expect(confirmButton()).toBeNull();
    const actions = model.actions(model.blocks[0]);
    await act(async () => {
      actions.patch({ active: 2 });
      actions.patch({ pinned: 1 });
      actions.patch({ review: "approved" });
      actions.patch({ takes: [] });
    });
    expect(model.canUndo).toBe(false);
    expect(send).toHaveBeenCalledTimes(count);
    expect(model.canAssign("b")).toBe(true);
    expect(model.canAssign("a")).toBe(false);
    expect(writes()).toHaveLength(0);
  });

  it("guards mixed approval and the keyboard menu without blocking ordinary notes", async () => {
    await render();
    await act(async () => model.setSelected(["a", "b"]));
    await act(async () => model.markReview(["a", "b"], "approved"));
    expect(model.canUndo).toBe(false);
    await act(async () => { row().dispatchEvent(new KeyboardEvent("keydown", { key: "F10", shiftKey: true, bubbles: true })); });
    const items = host.querySelectorAll<HTMLButtonElement>("[role=menuitem]");
    expect(items[0].disabled).toBe(false);
    for (const index of [1, 5, 6]) expect(items[index].disabled).toBe(true);
    await act(async () => model.actions(model.blocks[0]).patch({ note: "note" }));
    expect(model.blocks[0].note).toBe("note");
  });

  it("plays history WAVs without repeating protected seeds or assigning them", async () => {
    await render(transport);
    const play = vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue();
    await act(async () => model.setHistory(true));
    const rows = host.querySelectorAll("tbody tr");
    expect(rows).toHaveLength(4);
    for (const index of [0, 2]) {
      const controls = rows[index].querySelectorAll("button");
      expect(controls[controls.length - 1].disabled).toBe(true);
      await click(controls[0]);
    }
    expect(play).toHaveBeenCalledTimes(2);
    expect(rows[0].querySelector("[data-author-unlink]")).toBeNull();
    expect(rows[2].querySelector("[data-author-unlink]")).not.toBeNull();
    expect(rows[1].querySelector<HTMLButtonElement>("td:last-child button")!.disabled).toBe(false);
    expect(model.canUndo).toBe(false);
    expect(writes()).toHaveLength(0);
  });

  it("cancels with Escape and restores focus", async () => {
    await render(transport);
    await openPanel();
    const start = opener();
    await click(start);
    expect(document.activeElement).not.toBe(confirmButton());
    await act(async () => { document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true })); });
    expect(confirmButton()).toBeNull();
    expect(document.activeElement).toBe(start);
    expect(transport).not.toHaveBeenCalled();
  });

  it.each(["revoke", "replace", "pid", "plan", "take", "delete", "revision"])("invalidates confirmation: %s", async mode => {
    await render(transport);
    await openPanel();
    await click(opener());
    const button = confirmButton();
    const replacement = vi.fn<UnlinkTransport>();
    if (mode === "revoke") await render();
    else if (mode === "replace") await render(replacement);
    else if (mode === "pid") await render(transport, "other");
    else {
      if (mode === "plan") server = book([{ ...link, plan_id: "other" }]);
      if (mode === "take") server.chapters[0].blocks[0].active = 2;
      if (mode === "delete") server.chapters[0].blocks.shift();
      revision++;
      await act(async () => { notify(); });
    }
    await click(button);
    expect(transport).not.toHaveBeenCalled();
    expect(replacement).not.toHaveBeenCalled();
  });

  it("submits once, waits for a newer GET, preserves WAV history and leaves the historical take locked", async () => {
    await render(transport);
    await openPanel();
    await click(opener());
    const button = confirmButton();
    let finish!: (response: Response) => void;
    send.mockReturnValueOnce(new Promise(resolve => { finish = resolve; }));
    await act(async () => { button.click(); button.click(); });
    expect(transport).toHaveBeenCalledTimes(1);
    expect(transport).toHaveBeenCalledWith("p", "a", {
      request_id: expect.stringMatching(/.+/), expected_revision: 4, take: 1, plan_id: "plan", recipe_hash: link.recipe_hash, confirmed: true,
    });
    expect(model.canAssign("a")).toBe(false);
    const before = model.blocks[0].takes;
    server = book([unlinked, old]);
    revision++;
    await act(async () => finish(reply()));
    expect(model.blocks[0].takes).toEqual(before);
    expect(model.canAssign("a")).toBe(true);
    await act(async () => model.actions(model.blocks[0]).patch({ active: 2 }));
    expect(model.blocks[0].active).toBe(1);
    expect(model.canUndo).toBe(false);
    expect(writes()).toHaveLength(0);
  });

  it.each(["http_403", "http_404", "http_409", "lost", "stale", "failed read"])("does not replay after %s", async code => {
    await render(transport);
    await openPanel();
    await click(opener());
    if (code === "failed read") send.mockRejectedValueOnce(new Error("offline"));
    else if (code !== "stale") transport.mockRejectedValueOnce(code === "lost" ? new Error("offline") : new ApiError(code, code));
    await click(confirmButton());
    expect(transport).toHaveBeenCalledTimes(1);
    expect(model.blocks[0].active).toBe(1);
    expect(model.canAssign("a")).toBe(false);
    expect(model.jobError).toBeTruthy();
    expect(writes()).toHaveLength(0);
  });

  it("rejects agent clicks by ref, submit and keyboard on the confirmation", async () => {
    await render(transport);
    await openPanel();
    await click(opener());
    const button = confirmButton();
    button.focus();
    vi.spyOn(button, "getBoundingClientRect").mockReturnValue(new DOMRect(0, 0, 60, 30));
    const ref = readPage().match(/(e\d+) button/)![1];
    let deliver!: (message: { data: string }) => Promise<void>;
    vi.stubGlobal("EventSource", class {
      set onmessage(handler: typeof deliver) { deliver = handler; }
    });
    startBridge();
    await deliver({ data: JSON.stringify({ window: 1 }) });
    for (const command of ["click", "type", "press_key"]) {
      const args = command === "press_key" ? { key: "Enter" } : command === "type" ? { ref, value: "", submit: true } : { ref };
      send.mockResolvedValueOnce(Response.json({}));
      await deliver({ data: JSON.stringify({ window: 1, id: command, command, args }) });
      expect(String(send.mock.calls.at(-1)![1]!.body)).toContain("Only the author");
    }
    expect(transport).not.toHaveBeenCalled();
  });
});

it("two writers require their own current revision and refresh on the other window's notice", async () => {
  const tabs: ReturnType<typeof useSpeechProject>[] = [];
  function Tab({ index }: { index: number }) {
    tabs[index] = useSpeechProject("p");
    return null;
  }
  for (const indices of [[1], [1, 0]]) {
    await act(async () => root.render(indices.map(index => createElement(Tab, { key: index, index }))));
  }
  expect(reads).toBe(2);
  server = book([unlinked, old]);
  revision++;
  await act(async () => tabs[0].unlinkManaged(link, "request", transport));
  await expect(tabs[1].unlinkManaged(link, "stale", transport)).rejects.toThrow();
  expect(transport).toHaveBeenCalledTimes(1);
  await act(async () => { notify(); });
  expect(tabs[1].project).toEqual(tabs[0].project);
  expect(tabs[1].project?._managed_takes).toEqual([unlinked, old]);
  expect(writes()).toHaveLength(0);
});
