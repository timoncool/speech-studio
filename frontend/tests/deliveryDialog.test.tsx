// @vitest-environment happy-dom
import { act } from "react";
import { expect, it, vi } from "vitest";
import BlockRow, { type BlockActions } from "../src/components/speech/BlockRow";
import { patchReviewedBlock } from "../src/lib/blockEdits";
import type { Block } from "../src/lib/speech";
import { mount } from "./support/mounted";
import { block, project, settings, take } from "./support/factories";
import { createFakeStudio } from "./support/fakeStudio";

vi.mock("../src/lib/api", () => ({ api: {}, BASE: "" }));
vi.mock("../src/lib/voices", () => ({}));
vi.mock("../src/lib/i18n", () => ({ default: { language: "en" } }));
vi.mock("../src/components/speech/PrepareView", () => ({ default: () => null }));
vi.mock("../src/lib/cloudConsent", () => ({ askCloneTerms: vi.fn() }));
vi.mock("react-i18next", () => ({
  useTranslation: () => ({ t: (key: string) => key }),
}));
vi.mock("../src/components/speech/VoicePicker", () => ({ default: () => null }));
vi.mock("../src/components/speech/EngineSelect", () => ({ default: () => null }));
vi.mock("../src/components/speech/OwnParams", () => ({ default: () => null }));
vi.mock("../src/components/voices/RefTrim", () => ({ default: () => null }));
vi.mock("../src/lib/engines", () => ({
  useEngines: () => [
    { id: "full", name: "Full", direction: true, tags: [["scope", ["whisper"]], ["emotion", ["happy"]], ["sfx", ["laugh"]]],
      tag_format: "<|{category}:{value}|>", sentence_tags: ["emotion"], glued_tags: ["sfx"] },
    { id: "limited", name: "Limited", direction: true, direction_presets_only: true, presets: [], tags: [], glued_tags: [] },
  ],
}));

async function click(label: string) {
  const button = Array.from(document.querySelectorAll("button")).find(b => b.textContent === label || b.title === label);
  expect(button, label).toBeDefined();
  await act(async () => button!.click());
}

async function enter(field: HTMLInputElement | HTMLTextAreaElement | HTMLSelectElement, value: string) {
  await act(async () => {
    Object.getOwnPropertyDescriptor(Object.getPrototypeOf(field), "value")!.set!.call(field, value);
    field.dispatchEvent(new Event(field instanceof HTMLSelectElement ? "change" : "input", { bubbles: true }));
  });
}

async function editor(initial = block("a", "one", [take(1)]), engine = "full") {
  const studio = createFakeStudio({ p: project([initial]) });
  const current = (await studio.speechApi.get("p")).chapters[0].blocks[0];
  const history: Block[] = [];
  const patch = vi.fn((change: Partial<Block>) => {
    history.push(structuredClone(current));
    patchReviewedBlock(current, change);
  });
  const synth = vi.fn();
  const actions = { patch, synth, focus: vi.fn(), release: vi.fn(), setText: vi.fn() } as unknown as BlockActions;
  const row = (b: Block, pid = "p") => <BlockRow pid={pid} block={b} engine={engine} projectEngine={engine}
    projectLang="en" speakerEngine={null} voice="library" selected={false} selecting={false} open side={null}
    stressing={false} doubts={[]} index={0} state="ready" rendering={false} playing={false} playingTake={null}
    simple={false} inheritedParams={settings().params} variants={null} tint="blue" a={actions} />;
  const view = await mount(row(current));
  const source = view.container.querySelector("textarea")!;
  return { ...view, source, patch, synth, current, history, actions, row };
}

const draft = () => document.querySelector<HTMLTextAreaElement>("dialog textarea")!;
const fx = () => document.querySelector<HTMLSelectElement>("dialog select")!;
const direction = () => document.querySelector<HTMLInputElement>('dialog input[aria-label="speech.direction"]')!;

it("applies a selected rate, direction, pause and effect in one reversible row patch", async () => {
  const value = "😀 [rate:0.9]<whisper>one</whisper> two";
  const original = block("a", value);
  const { source, patch, current, history, synth, row, rerender } = await editor(original);
  const start = value.indexOf("one");
  source.setSelectionRange(start, start + 3);
  await click("speech.deliveryOpen");
  await click("[rate:1.25]");
  await enter(direction(), "soft");
  await enter(document.querySelector<HTMLInputElement>('dialog input[type="number"]')!, "350");
  await enter(fx(), "radio");
  expect(patch).not.toHaveBeenCalled();
  await click("speech.deliveryApply");
  expect(patch.mock.calls).toEqual([[{ text: value.replace("one", "[rate:1.25]one[rate:0.9]"), direction: "soft", pause_ms: 350, fx: "radio" }]]);
  expect(synth).not.toHaveBeenCalled();
  await rerender(row(current));
  expect(source.value).toContain("[rate:1.25]");
  await rerender(row(history.pop()!));
  expect(source.value).toBe(value);
  expect(history).toHaveLength(0);
});

it("discards on Escape, cancel and close; reopening and applying unchanged does nothing", async () => {
  const { patch, container } = await editor();
  const opener = Array.from(container.querySelectorAll("button")).find(b => b.textContent === "speech.deliveryOpen");
  await click("speech.deliveryOpen");
  await enter(draft(), "discard");
  await act(async () => { window.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape" })); });
  expect(document.activeElement).toBe(opener);
  for (const label of ["common.cancel", "a11y.close"]) {
    await click("speech.deliveryOpen");
    await enter(fx(), "phone");
    await act(async () => document.querySelector<HTMLButtonElement>(`dialog button[aria-label="${label}"]`)!.click());
  }
  await click("speech.deliveryOpen");
  expect(draft().value).toBe("one");
  expect(fx().value).toBe("");
  await click("speech.deliveryApply");
  expect(patch).not.toHaveBeenCalled();
});

it.each(["pid", "id", "text", "direction", "fx", "active", "recording", "pinned", "approved"])("rejects a stale draft: %s", async kind => {
  const { patch, current, rerender, row } = await editor();
  await click("speech.deliveryOpen");
  await enter(draft(), "new");
  const changed = structuredClone(current);
  if (kind === "recording") changed.takes[0].file = "other.flac";
  else if (kind === "approved") Object.assign(changed, { review: "approved", approved_take: 1 });
  else if (kind === "active") { changed.takes.push(take(2)); changed.active = 2; }
  else if (kind === "pinned") changed.pinned = 1;
  else if (kind !== "pid") Object.assign(changed, { [kind]: "other" });
  await rerender(row(changed, kind === "pid" ? "other" : "p"));
  expect(document.querySelector("dialog [role=alert]")?.textContent).toBe("speech.deliveryConflict");
  await click("speech.deliveryApply");
  expect(patch).not.toHaveBeenCalled();
});

it("keeps approved delivery locked", async () => {
  const { container } = await editor(block("a", "one", [take(1)], { review: "approved", approved_take: 1 }));
  expect(Array.from(container.querySelectorAll("button")).find(b => b.textContent === "speech.deliveryOpen")?.disabled).toBe(true);
});

it.each(["none", "phone", ""])("only patches FX (%s) on a preset-only engine", async effect => {
  const original = block("a", "one", [take(1)], { direction: "keep", fx: "radio" });
  const { patch, current, synth } = await editor(original, "limited");
  await click("speech.deliveryOpen");
  expect(document.querySelector("dialog")?.textContent).toContain("speech.directionPresetsOnly");
  expect(document.querySelector('dialog [title="<whisper>…</whisper>"]')).toBeNull();
  await enter(fx(), effect);
  await click("speech.deliveryApply");
  expect(patch.mock.calls).toEqual([[{ fx: effect }]]);
  expect(current).toEqual({ ...original, fx: effect });
  expect(synth).not.toHaveBeenCalled();
});

it("uses pending input, preserves sentence and glued placement and only changes text", async () => {
  const { source, patch, actions } = await editor();
  await enter(source, "First. 😀 Ha!");
  source.setSelectionRange(10, 10);
  await click("speech.deliveryOpen");
  await click("<|emotion:happy|>");
  await click("<|sfx:laugh|>");
  await click("speech.deliveryApply");
  expect(patch.mock.calls).toEqual([[{ text: "First. <|emotion:happy|>😀 <|sfx:laugh|>Ha!" }]]);
  expect(actions.setText).not.toHaveBeenCalled();
});
