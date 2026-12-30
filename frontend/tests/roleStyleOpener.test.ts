// @vitest-environment happy-dom
import { act, createElement as h, type ReactNode } from "react";
import { expect, it, vi } from "vitest";
import VoicePicker from "../src/components/speech/VoicePicker";
import { ActingContext, type ActingEditor } from "../src/lib/performance/editor";
import { mount } from "./support/mounted";
import { block, project, settings } from "./support/factories";
import { MannerHost } from "../src/components/performance/ActingHelp";
import RecastDialog from "../src/components/speech/RecastDialog";
import BlockRow, { type BlockActions } from "../src/components/speech/BlockRow";
import type { StyleRequest } from "../src/lib/performance/roleStyles";

vi.mock("../src/lib/voices", () => ({ useVoices: () => ({ listing: { voices: [] } }), recentVoices: () => [], prettyVoice: String }));
vi.mock("../src/lib/engines", () => ({
  useMatCam: () => undefined,
  useEngines: () => [{ id: "full", name: "Full", direction: true, presets: [], tags: [], glued_tags: [] }],
  voiceName: String, isCloudEngine: () => false,
}));
vi.mock("../src/components/speech/EngineSelect", () => ({ default: () => null }));
vi.mock("../src/components/speech/OwnParams", () => ({ default: () => null }));
vi.mock("../src/components/voices/RefTrim", () => ({ default: () => null }));
vi.mock("../src/components/speech/PrepareView", () => ({ default: () => null }));
vi.mock("../src/lib/i18n", () => ({ default: { language: "en" }, DUB_LANGS: [] }));
vi.mock("react-i18next", () => ({ useTranslation: () => ({ t: (key: string) => key, i18n: { language: "en" } }) }));

const rows = ["Ann", "Ben"].map(speaker => block(speaker, "text", [], { speaker }));
const book = project(rows, { cast: { Ann: "shared", Ben: "shared" } });
const change = vi.fn();
const picker = (speaker?: string) => h(VoicePicker, {
  key: speaker, value: "shared", label: "voice", onChange: change, mannerSpeaker: speaker,
});
const request = vi.fn(async ({ action }: StyleRequest): Promise<unknown> => {
  if (action === "list") return {
    rev: 2, roles: [{ character_id: "a", default: "s@1", moods: {} }, { character_id: "b", default: null, moods: { calm: "s@1" } }],
    styles: [{ style_rev: "s@1", axes: ["pace"], name: "slow", sample_lang: "en" }], undo_operation: null,
  };
  if ("preview" in action) return {
    rev: 2, proposal: action.preview, plan_id: null, losses: [], diagnostics: {}, frozen: [],
    scope: { changed: [], skipped: [], protected: ["Ann"], reasons: {}, languages: {}, sources: {}, constraints: [] },
  };
  throw Error("unexpected write");
});
const editor: ActingEditor = {
  pid: "p", revision: 2, style: { request, refresh: vi.fn(), current: () => true, styles: [{
    id: "s", rev: 1, name: "slow", purpose: "style", analyzerVersion: "1", sampleLang: "en",
    features: { pace: { low: 1, high: 1, origin: "user", observations: [], confidence: 0 } },
  }] },
  scopes: new Map(rows.map((row, i) => [row.id, { role: i ? "b" : "a", linkedTakes: [], actions: [], source: "inherit" as const }])),
};

function view(children: ReactNode, current = book, value = editor) {
  return h(ActingContext.Provider, { value }, h(MannerHost, { pid: "p", project: current }, children));
}

function button(label: string, root: ParentNode = document) {
  const found = Array.from(root.querySelectorAll("button")).find(item => item.textContent === label);
  expect(found, label).toBeDefined();
  return found!;
}

async function escape() {
  await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
}

it("opens distinct roles for a shared voice but not project or chapter pickers", async () => {
  const { container } = await mount(view(h("div", null, picker(), picker(), picker("Ann"), picker("Ben"))));
  const actions = container.querySelectorAll<HTMLButtonElement>('button[aria-haspopup="dialog"]');
  expect(actions).toHaveLength(2);
  for (const [index, role] of ["a", "b"].entries()) {
    await act(async () => actions[index].click());
    expect(document.querySelectorAll('[role="dialog"]')).toHaveLength(1);
    expect(document.querySelector('[role="dialog"] h2')?.textContent).toMatch(new RegExp(role + "$"));
    await escape();
    expect(document.activeElement).toBe(actions[index]);
  }
  expect(change).not.toHaveBeenCalled();
});

it("keeps the pending recast and isolates a mood copy from the original", async () => {
  const onApply = vi.fn();
  const onClose = vi.fn();
  await mount(view(h(RecastDialog, { speaker: "Ann", blocks: rows, from: "shared", to: "new", engine: "full", onApply, onClose })));
  const opener = button("fk038.role");
  await act(async () => opener.click());
  const copy = document.querySelector<HTMLSelectElement>('[aria-label="manner.copy"]')!;
  await act(async () => {
    copy.value = "1";
    copy.dispatchEvent(new Event("change", { bubbles: true }));
  });
  const pace = document.querySelector<HTMLInputElement>('input[inputmode="decimal"]')!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "value")!.set!.call(pace, "3");
    pace.dispatchEvent(new Event("input", { bubbles: true }));
  });
  await act(async () => button("manner.preview").click());
  expect(request.mock.calls.at(-1)![0].action).toMatchObject({
    preview: { character_id: "a", target: "default", change: { copy: { axes: { pace: 3 } } } },
  });
  expect(editor.style!.styles[0].features.pace.low).toBe(1);
  await escape();
  expect(document.activeElement).toBe(opener);
  expect(document.querySelector('[role="dialog"]')?.textContent).toContain("shared → new");
  expect(onApply).not.toHaveBeenCalled();
  expect(onClose).not.toHaveBeenCalled();
  await escape();
  expect(onClose).toHaveBeenCalledOnce();
});

it("opens a block preview from panel and Delivery without applying the draft", async () => {
  const patch = vi.fn();
  const a = { patch, focus: vi.fn(), release: vi.fn(), setText: vi.fn() } as unknown as BlockActions;
  const row = h(BlockRow, {
    pid: "p", block: rows[0], engine: "full", projectEngine: "full", projectLang: "en",
    speakerEngine: null, voice: "shared", selected: false, selecting: false, open: true, side: null,
    stressing: false, doubts: [], index: 0, state: "ready", rendering: false, playing: false,
    playingTake: null, simple: false, inheritedParams: settings().params, variants: null, tint: "blue", a,
  });
  const { container } = await mount(view(row));
  await act(async () => button("fk038.block", container).click());
  await act(async () => button("manner.preview").click());
  expect(request.mock.calls.at(-1)![0].action).toMatchObject({
    preview: { character_id: "a", target: { block: { block_id: "Ann" } } },
  });
  await act(async () => document.querySelector<HTMLInputElement>('[role="dialog"] input[type="checkbox"]')!.click());
  expect(button("recast.apply").disabled).toBe(true);
  await escape();
  await act(async () => button("speech.deliveryOpen").click());
  const delivery = document.querySelector("dialog")!;
  const draft = delivery.querySelector("textarea")!;
  await act(async () => {
    Object.getOwnPropertyDescriptor(HTMLTextAreaElement.prototype, "value")!.set!.call(draft, "draft");
    draft.dispatchEvent(new Event("input", { bubbles: true }));
  });
  const opener = button("fk038.block", delivery);
  await act(async () => opener.click());
  expect(delivery.querySelectorAll('[role="dialog"]')).toHaveLength(1);
  await escape();
  expect(document.activeElement).toBe(opener);
  expect(delivery.querySelector("textarea")?.value).toBe("draft");
  expect(patch).not.toHaveBeenCalled();
});

it.each(["cast", "protected"])("drops a pending preview when %s changes", async kind => {
  const { rerender } = await mount(view(picker("Ann")));
  await act(async () => button("fk038.role").click());
  const pending = Promise.withResolvers<unknown>();
  request.mockReturnValueOnce(pending.promise);
  await act(async () => button("manner.preview").click());
  const proposal = request.mock.calls.at(-1)![0].action;
  const changed = structuredClone(book);
  if (kind === "cast") changed.cast.Ann = "other";
  else changed.chapters[0].blocks[0].review = "approved";
  await rerender(view(picker("Ann"), changed));
  await act(async () => pending.resolve({
    rev: 2, proposal: proposal !== "list" && "preview" in proposal && proposal.preview,
    plan_id: "old", losses: [], frozen: [], diagnostics: {},
    scope: { changed: ["Ann"], skipped: [], protected: [], constraints: [], reasons: {}, languages: {}, sources: {} },
  }));
  expect(document.querySelector('[role="dialog"]')).toBeNull();
  expect(request.mock.calls.every(([{ action }]) => action === "list" || "preview" in action)).toBe(true);
});
