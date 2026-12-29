// @vitest-environment happy-dom
import { act, createElement } from "react";
import { afterEach, expect, it, vi } from "vitest";
import type { VoiceEntry } from "../src/lib/api";
import type { TransferDrafts } from "../src/components/voices/transferDraft";
import { mount } from "./support/mounted";

vi.mock("../src/lib/sfx", () => ({ playSfx: vi.fn() }));

afterEach(() => {
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

async function setup() {
  vi.stubGlobal("IS_REACT_ACT_ENVIRONMENT", true);
  vi.stubGlobal("fetch", async (url: string) => {
    const path = new URL(url, location.href).pathname;
    if (path === "/settings/ui-lang" || path === "/journal") return Response.json({});
    throw new Error(path);
  });
  const { api } = await import("../src/lib/api");
  const { default: VoiceTransfer } = await import("../src/components/voices/VoiceTransfer");
  const { default: i18n } = await import("../src/lib/i18n");
  const t = i18n.t.bind(i18n);
  const drafts: TransferDrafts = new Map();
  const screen = (name = "PrivateVoice") => createElement(VoiceTransfer, {
    source: { name, card: { lang: "zh", variant_of: "" } } as VoiceEntry,
    drafts, onClose: vi.fn(), onKept: vi.fn(),
  });
  const view = await mount(screen());
  const { container } = view;
  const button = (label: string) => [...container.querySelectorAll("button")].find(b => b.textContent === label);
  const click = async (label: string) => {
    expect(button(label)?.disabled, label).toBe(false);
    await act(async () => button(label)!.click());
  };
  let count = 0;
  vi.spyOn(api, "voiceTransfer").mockImplementation(async () => ({ job_id: "job" + ++count }));
  vi.spyOn(api, "watchJob").mockImplementation(async id => ({ id: "Secret" + id }));
  vi.spyOn(api, "voiceTransferAudio").mockImplementation(async id => new Blob([id], { type: "audio/wav" }));
  const keep = vi.spyOn(api, "voiceTransferKeep").mockRejectedValue(new Error("Taken"));
  const start = () => click(t("trialComparison.start"));
  await click(t("voices.transferGenerate"));
  expect(button(t("trialComparison.start"))).toBeUndefined();
  await click(t("voices.designAgain"));
  await start();
  const radios = () => [...container.querySelectorAll<HTMLInputElement>('input[type="radio"]')];
  const choose = (index: number) => act(async () => radios()[index].click());
  return { ...view, screen, button, click, start, keep, radios, choose, t, i18n };
}

it("keeps shuffled players stable through reveal and applies only the final choice without saving", async () => {
  const { container, keep, click, choose, t, button } = await setup();
  const players = [...container.querySelectorAll("audio")];
  const sources = players.map(player => player.src);
  expect(new Set(sources).size).toBe(2);
  expect(container.innerHTML).not.toMatch(/Secret|PrivateVoice|Qwen|WeSpeaker/);
  expect(button(t("voices.designKeep"))).toBeUndefined();
  const pause = vi.spyOn(players[0], "pause");
  await act(async () => { players[1].dispatchEvent(new Event("play")); });
  expect(pause).toHaveBeenCalled();
  await choose(0);
  await click(t("clipCompare.reveal"));
  expect([...container.querySelectorAll("audio")].map(player => player.src)).toEqual(sources);
  await choose(1);
  const second = players[1].parentElement!.textContent!;
  const firstLabel = t("voices.transferPreview") + " " + (1).toLocaleString();
  const expected = second.includes(firstLabel) ? "Secretjob1" : "Secretjob2";
  await click(t("trialComparison.apply"));
  expect(keep).not.toHaveBeenCalled();
  await click(t("voices.designKeep"));
  expect(keep.mock.calls[0][0]).toBe(expected);
});

it("discards a cancelled choice and restores the draft without a group selection", async () => {
  const { choose, click, start, radios, rerender, screen, container, t } = await setup();
  await choose(0);
  await click(t("trialComparison.cancel"));
  await start();
  expect(radios().some(input => input.checked)).toBe(false);
  await choose(1);
  await rerender(screen("Other"));
  expect(container.querySelector("audio")).toBeNull();
  await rerender(screen());
  await start();
  expect(radios().some(input => input.checked)).toBe(false);
});

it("removes failed audio even after reveal and never offers it for saving", async () => {
  const { choose, click, container, button, keep, t, i18n } = await setup();
  await choose(0);
  await click(t("clipCompare.reveal"));
  const preview = t("voices.transferPreview");
  const trialLabels = [1, 2].map(n => preview + " " + n.toLocaleString(i18n.language));
  const failed = container.querySelector("audio")!;
  const failedIndex = trialLabels.findIndex(label => failed.parentElement!.textContent!.includes(label));
  expect(failedIndex).not.toBe(-1);
  await act(async () => { failed.dispatchEvent(new Event("error")); });
  expect(container.querySelector("audio")).toBeNull();
  expect(container.querySelector('[role="alert"]')?.textContent).toContain(t("voices.transferPlaybackError"));
  expect(button(t("trialComparison.start"))).toBeUndefined();
  expect(button(t("trialComparison.apply"))).toBeUndefined();
  const trials = [...container.querySelectorAll("button")].filter(control =>
    trialLabels.includes(control.textContent!));
  expect(trials).toHaveLength(1);
  expect(trials[0].getAttribute("aria-pressed")).toBe("false");
  expect(button(t("voices.designKeep"))).toBeUndefined();
  expect(keep).not.toHaveBeenCalled();
  await click(trialLabels[0]);
  expect(container.querySelector("audio")?.getAttribute("aria-label")).toBe(preview);
  expect(button(t("trialComparison.start"))).toBeUndefined();
  await click(t("voices.designKeep"));
  expect(keep).toHaveBeenCalledTimes(1);
  expect(keep.mock.calls[0][0]).toBe(failedIndex === 0 ? "Secretjob2" : "Secretjob1");
});
